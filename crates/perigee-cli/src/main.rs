//! `perigee` Command-Line Client and Embedded Host Entrypoint.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use perigee_cli::{
    CliCommand, ConnectArgs, USAGE, client_auth_for_target, client_config_dir,
    resolve_cli_command_with_tty, resolve_connect_args, run_client_admin, run_client_pair,
    run_profile_command,
};
use perigee_client::{
    ClientSession, ConnectOptions, DecodedFrameSurface, QuicSessionBridge, ReconnectPolicy,
    SessionState, ViewerConnectionState, ViewerResizeCommand, ViewerScalingMode,
    ViewerSessionChannels, ViewerWindowConfig, connect, connect_with_reconnect,
    run_viewer_window_with_channels,
};
use perigee_common::ScalingMode;
use perigee_host::{
    HOST_USAGE, HostCommand, bind_host, run_host, run_host_admin, run_host_pair, run_host_tool,
    shutdown_signal,
};
use perigee_net::node_key_to_hex;
use perigee_protocol::{InputEvent, MonitorInfo};

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let is_interactive_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let command =
        resolve_cli_command_with_tty(&args, |k| std::env::var(k).ok(), is_interactive_tty)?;

    if !matches!(command, CliCommand::Tui(_)) {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
            )
            .with_writer(std::io::stderr)
            .init();
    }

    match command {
        CliCommand::Tui(args) => {
            let config_dir = client_config_dir(&args.config_dir)?;
            perigee_tui::run_tui(config_dir).await
        }
        CliCommand::Help => {
            println!("{USAGE}");
            Ok(())
        }
        CliCommand::Host(HostCommand::Help) => {
            println!("{HOST_USAGE}");
            Ok(())
        }
        CliCommand::Version | CliCommand::Host(HostCommand::Version) => {
            println!("perigee {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        CliCommand::Admin(admin) => {
            println!("{}", run_client_admin(&admin)?);
            Ok(())
        }
        CliCommand::Profile(cmd) => {
            println!("{}", run_profile_command(&cmd)?);
            Ok(())
        }
        CliCommand::Pair(args) => {
            println!("{}", run_client_pair(&args).await?);
            Ok(())
        }
        CliCommand::Host(HostCommand::Admin(admin)) => {
            println!("{}", run_host_admin(&admin)?);
            Ok(())
        }
        CliCommand::Host(HostCommand::Pair(args)) => {
            let done = run_host_pair(&args, |text| println!("{text}")).await?;
            println!("{done}");
            Ok(())
        }
        CliCommand::Host(HostCommand::Tool(tool)) => {
            println!("{}", run_host_tool(&tool)?);
            Ok(())
        }
        CliCommand::Host(HostCommand::Run(opts)) => {
            let (daemon, listener) = bind_host(&opts)?;

            if std::env::var("PERIGEE_SMOKE_TEST").is_ok() {
                return Ok(());
            }

            run_host(daemon, listener, shutdown_signal()).await
        }
        CliCommand::Connect(args) => run_connect(args).await,
    }
}

fn spawn_headless_video_consumer(
    session: &mut ClientSession,
    frame_count: Arc<AtomicU64>,
    dump_path: Arc<Mutex<Option<PathBuf>>>,
) -> Option<tokio::task::JoinHandle<()>> {
    let mut video_rx = session.take_video_rx()?;
    Some(tokio::spawn(async move {
        let mut dump_error_reported = false;
        while let Some(frame) = video_rx.recv().await {
            frame_count.fetch_add(1, Ordering::Relaxed);
            let maybe_path = dump_path.lock().ok().and_then(|guard| guard.clone());
            if let Some(path) = maybe_path {
                let written = perigee_host::encode_ppm(
                    frame.width,
                    frame.height,
                    frame.width.saturating_mul(4),
                    frame.format,
                    &frame.data,
                )
                .and_then(|ppm| std::fs::write(&path, ppm).map_err(anyhow::Error::from));
                match written {
                    Ok(()) => {
                        println!(
                            "wrote {}x{} frame to {}",
                            frame.width,
                            frame.height,
                            path.display()
                        );
                        if let Ok(mut guard) = dump_path.lock() {
                            *guard = None;
                        }
                    }
                    Err(e) if !dump_error_reported => {
                        eprintln!(
                            "could not write {} yet: {e:#} (will retry on the next frame)",
                            path.display()
                        );
                        dump_error_reported = true;
                    }
                    Err(_) => {}
                }
            }
        }
    }))
}

fn spawn_window_video_forwarder(
    mut session_video_rx: tokio::sync::mpsc::Receiver<DecodedFrameSurface>,
    window_video_tx: tokio::sync::mpsc::Sender<DecodedFrameSurface>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(frame) = session_video_rx.recv().await {
            if window_video_tx.send(frame).await.is_err() {
                break;
            }
        }
    })
}

fn spawn_window_topology_forwarder(
    mut session_topology_rx: tokio::sync::watch::Receiver<Vec<MonitorInfo>>,
    window_topology_tx: tokio::sync::watch::Sender<Vec<MonitorInfo>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let initial = session_topology_rx.borrow_and_update().clone();
        if !initial.is_empty() && window_topology_tx.send(initial).is_err() {
            return;
        }
        while session_topology_rx.changed().await.is_ok() {
            let monitors = session_topology_rx.borrow_and_update().clone();
            if window_topology_tx.send(monitors).is_err() {
                break;
            }
        }
    })
}

async fn run_connect(args: ConnectArgs) -> Result<()> {
    let resolved = resolve_connect_args(&args)?;
    let auth = client_auth_for_target(&args, &resolved.target)?;
    let mut opts = ConnectOptions::new(resolved.target.clone(), auth);
    opts.interface = resolved.interface.clone();
    opts.handshake_timeout = args.handshake_timeout;

    let mut session = connect(opts.clone()).await?;
    let host_key = session
        .peer_node_key()
        .map(|key| node_key_to_hex(&key))
        .unwrap_or_else(|| String::from("unknown"));
    println!(
        "connected to {}; host node key {}",
        session.target_addr, host_key
    );

    if args.window {
        let window_title = resolved
            .profile_name
            .unwrap_or_else(|| resolved.target.clone());
        return run_connect_window(
            session,
            opts,
            window_title,
            args.run_for,
            resolved.auto_reconnect,
            resolved.scaling_mode,
        )
        .await;
    }

    let frame_count = Arc::new(AtomicU64::new(0));
    let dump_path = Arc::new(Mutex::new(args.dump_frame.clone()));
    let mut video_task =
        spawn_headless_video_consumer(&mut session, frame_count.clone(), dump_path.clone());

    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    let run_for_deadline = args.run_for.map(|d| tokio::time::Instant::now() + d);

    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume the immediate first tick so status prints every 1 s.
    tick.tick().await;

    loop {
        let mut state_rx = session.state_rx.clone();

        let host_terminated: Option<String> = loop {
            if let SessionState::Terminated { reason } = state_rx.borrow_and_update().clone() {
                break Some(reason);
            }

            let sleep_until_for = async {
                match run_for_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };

            tokio::select! {
                biased;
                _ = &mut shutdown => break None,
                _ = sleep_until_for => break None,
                changed = state_rx.changed() => {
                    if changed.is_err() {
                        break Some(String::from("session state channel closed"));
                    }
                    if let SessionState::Terminated { reason } = state_rx.borrow_and_update().clone() {
                        break Some(reason);
                    }
                }
                _ = tick.tick() => {
                    let state = session.state();
                    let frames = frame_count.load(Ordering::Relaxed);
                    let (current_fps, rtt_ms) = {
                        let m = session.bridge.pipeline.metrics.lock().await;
                        (m.current_fps, m.rtt_ms)
                    };
                    println!(
                        "state={state:?} frames={frames} fps={current_fps:.1} rtt_ms={rtt_ms:.1}"
                    );
                }
            }
        };

        let Some(reason) = host_terminated else {
            if let Some(task) = video_task.take() {
                task.abort();
            }
            session.disconnect("user exit").await;
            println!("disconnected");
            return Ok(());
        };

        if let Some(task) = video_task.take() {
            task.abort();
        }
        session.disconnect("host ended session").await;

        if !resolved.auto_reconnect {
            println!("{reason}");
            std::process::exit(1);
        }

        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let (status_tx, mut status_rx) = tokio::sync::watch::channel(SessionState::Terminated {
            reason: reason.clone(),
        });
        let reconnect_fut = connect_with_reconnect(
            opts.clone(),
            ReconnectPolicy::default(),
            reason,
            cancel_rx,
            Some(&status_tx),
        );
        tokio::pin!(reconnect_fut);

        let reconnected = loop {
            let sleep_until_for = async {
                match run_for_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };

            tokio::select! {
                biased;
                _ = &mut shutdown => {
                    let _ = cancel_tx.send(true);
                    let _ = reconnect_fut.await;
                    break None;
                }
                _ = sleep_until_for => {
                    let _ = cancel_tx.send(true);
                    let _ = reconnect_fut.await;
                    break None;
                }
                res = &mut reconnect_fut => {
                    break Some(res);
                }
                changed = status_rx.changed() => {
                    if changed.is_ok() {
                        let state = status_rx.borrow_and_update().clone();
                        if matches!(state, SessionState::Reconnecting { .. }) {
                            println!("state={state:?}");
                        }
                    }
                }
            }
        };

        match reconnected {
            None => {
                println!("disconnected");
                return Ok(());
            }
            Some(Ok(new_session)) => {
                session = new_session;
                video_task = spawn_headless_video_consumer(
                    &mut session,
                    frame_count.clone(),
                    dump_path.clone(),
                );
                println!("reconnected to {}", session.target_addr);
            }
            Some(Err(err)) => {
                println!("{err:#}");
                std::process::exit(1);
            }
        }
    }
}

async fn run_connect_window(
    mut session: ClientSession,
    opts: ConnectOptions,
    target: String,
    run_for: Option<Duration>,
    auto_reconnect: bool,
    scaling_mode: ScalingMode,
) -> Result<()> {
    let initial_video_rx = session
        .take_video_rx()
        .ok_or_else(|| anyhow!("client session video receiver is unavailable"))?;

    let (window_video_tx, window_video_rx) = tokio::sync::mpsc::channel::<DecodedFrameSurface>(16);
    let (window_input_tx, mut window_input_rx) = tokio::sync::mpsc::channel::<InputEvent>(256);
    let (window_resize_tx, mut window_resize_rx) =
        tokio::sync::mpsc::channel::<ViewerResizeCommand>(32);
    let (window_topology_tx, window_topology_rx) =
        tokio::sync::watch::channel::<Vec<MonitorInfo>>(session.monitors());

    let mut video_forwarder =
        spawn_window_video_forwarder(initial_video_rx, window_video_tx.clone());
    let mut topology_forwarder =
        spawn_window_topology_forwarder(session.subscribe_topology(), window_topology_tx.clone());
    let (active_input_tx_sender, active_input_tx_rx) =
        tokio::sync::watch::channel(Some(session.input_tx.clone()));
    let input_forwarder = tokio::spawn(async move {
        while let Some(event) = window_input_rx.recv().await {
            let target_tx = active_input_tx_rx.borrow().clone();
            if let Some(tx) = target_tx {
                let _ = tx.try_send(event);
            }
        }
    });
    let (active_bridge_sender, active_bridge_rx) =
        tokio::sync::watch::channel::<Option<Arc<QuicSessionBridge>>>(Some(session.bridge.clone()));
    let resize_forwarder = tokio::spawn(async move {
        while let Some(cmd) = window_resize_rx.recv().await {
            let target_bridge = active_bridge_rx.borrow().clone();
            if let Some(bridge) = target_bridge {
                let _ = bridge.pipeline.try_send_resize_request(
                    cmd.monitor_id,
                    cmd.width,
                    cmd.height,
                    cmd.scale_factor,
                );
            }
        }
    });

    let (window_shutdown_tx, mut window_shutdown_rx) = tokio::sync::watch::channel(false);
    let (viewer_status_tx, viewer_status_rx) =
        tokio::sync::watch::channel(ViewerConnectionState::Connected);

    let lifecycle_task = tokio::spawn(async move {
        let shutdown = shutdown_signal();
        tokio::pin!(shutdown);

        let run_for_deadline = run_for.map(|d| tokio::time::Instant::now() + d);

        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;

        let result: Option<String> = loop {
            let mut state_rx = session.state_rx.clone();

            let host_terminated: Option<String> = loop {
                if *window_shutdown_rx.borrow() {
                    break None;
                }
                if let SessionState::Terminated { reason } = state_rx.borrow_and_update().clone() {
                    break Some(reason);
                }

                let sleep_until_for = async {
                    match run_for_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                };

                tokio::select! {
                    biased;
                    _ = &mut shutdown => break None,
                    _ = sleep_until_for => break None,
                    changed = window_shutdown_rx.changed() => {
                        if changed.is_err() || *window_shutdown_rx.borrow() {
                            break None;
                        }
                    }
                    changed = state_rx.changed() => {
                        if changed.is_err() {
                            break Some(String::from("session state channel closed"));
                        }
                        if let SessionState::Terminated { reason } = state_rx.borrow_and_update().clone() {
                            break Some(reason);
                        }
                    }
                    _ = tick.tick() => {
                        let state = session.state();
                        let (current_fps, rtt_ms) = {
                            let m = session.bridge.pipeline.metrics.lock().await;
                            (m.current_fps, m.rtt_ms)
                        };
                        println!(
                            "state={state:?} fps={current_fps:.1} rtt_ms={rtt_ms:.1}"
                        );
                    }
                }
            };

            let Some(reason) = host_terminated else {
                let _ = active_input_tx_sender.send(None);
                let _ = active_bridge_sender.send(None);
                video_forwarder.abort();
                topology_forwarder.abort();
                session.disconnect("user exit").await;
                println!("disconnected");
                break None;
            };

            let _ = active_input_tx_sender.send(None);
            let _ = active_bridge_sender.send(None);
            video_forwarder.abort();
            topology_forwarder.abort();
            session.disconnect("host ended session").await;

            if !auto_reconnect {
                println!("{reason}");
                break Some(reason);
            }

            if *window_shutdown_rx.borrow() {
                println!("disconnected");
                break None;
            }

            let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
            let (status_tx, mut status_rx) =
                tokio::sync::watch::channel(SessionState::Terminated {
                    reason: reason.clone(),
                });
            let reconnect_fut = connect_with_reconnect(
                opts.clone(),
                ReconnectPolicy::default(),
                reason,
                cancel_rx,
                Some(&status_tx),
            );
            tokio::pin!(reconnect_fut);

            let reconnected = loop {
                let sleep_until_for = async {
                    match run_for_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                };

                tokio::select! {
                    biased;
                    _ = &mut shutdown => {
                        let _ = cancel_tx.send(true);
                        let _ = reconnect_fut.await;
                        break None;
                    }
                    _ = sleep_until_for => {
                        let _ = cancel_tx.send(true);
                        let _ = reconnect_fut.await;
                        break None;
                    }
                    changed = window_shutdown_rx.changed() => {
                        if changed.is_err() || *window_shutdown_rx.borrow() {
                            let _ = cancel_tx.send(true);
                            let _ = reconnect_fut.await;
                            break None;
                        }
                    }
                    res = &mut reconnect_fut => {
                        break Some(res);
                    }
                    changed = status_rx.changed() => {
                        if changed.is_ok() {
                            let state = status_rx.borrow_and_update().clone();
                            if let SessionState::Reconnecting { attempt, .. } = state {
                                println!("state={state:?}");
                                let _ = viewer_status_tx
                                    .send(ViewerConnectionState::Reconnecting { attempt });
                            }
                        }
                    }
                }
            };

            match reconnected {
                None => {
                    println!("disconnected");
                    break None;
                }
                Some(Ok(mut new_session)) => {
                    let Some(new_video_rx) = new_session.take_video_rx() else {
                        new_session
                            .disconnect("client session video receiver is unavailable")
                            .await;
                        let msg = String::from("client session video receiver is unavailable");
                        println!("{msg}");
                        break Some(msg);
                    };
                    video_forwarder =
                        spawn_window_video_forwarder(new_video_rx, window_video_tx.clone());
                    topology_forwarder = spawn_window_topology_forwarder(
                        new_session.subscribe_topology(),
                        window_topology_tx.clone(),
                    );
                    let _ = active_input_tx_sender.send(Some(new_session.input_tx.clone()));
                    let _ = active_bridge_sender.send(Some(new_session.bridge.clone()));
                    let _ = viewer_status_tx.send(ViewerConnectionState::Connected);
                    println!("reconnected to {}", new_session.target_addr);
                    session = new_session;
                }
                Some(Err(err)) => {
                    let msg = format!("{err:#}");
                    println!("{msg}");
                    break Some(msg);
                }
            }
        };

        let disconnect_reason = result.clone().unwrap_or_else(|| String::from("user exit"));
        let _ = viewer_status_tx.send(ViewerConnectionState::Disconnected {
            reason: disconnect_reason,
        });
        input_forwarder.abort();
        resize_forwarder.abort();
        drop(window_video_tx);
        result
    });

    let viewer_scaling_mode = match scaling_mode {
        ScalingMode::Letterbox => ViewerScalingMode::Letterbox,
        ScalingMode::Native => ViewerScalingMode::Native,
    };
    let viewer_config = ViewerWindowConfig {
        title: format!("Perigee - {target}"),
        scaling_mode: viewer_scaling_mode,
        ..Default::default()
    };
    let viewer_channels = ViewerSessionChannels {
        status_rx: Some(viewer_status_rx),
        resize_tx: Some(window_resize_tx),
        topology_rx: Some(window_topology_rx),
    };
    let window_result = tokio::task::block_in_place(|| {
        run_viewer_window_with_channels(
            viewer_config,
            window_video_rx,
            window_input_tx,
            window_shutdown_tx,
            viewer_channels,
        )
    });
    let host_terminated = lifecycle_task.await?;
    window_result?;

    if host_terminated.is_some() {
        std::process::exit(1);
    }

    Ok(())
}
