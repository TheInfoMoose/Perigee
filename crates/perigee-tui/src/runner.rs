//! Live TUI event loop, zero-hex PAKE / OS-login pairing execution, and reusable
//! `ViewerEventLoop` session handoff.
//!
//! Coordinates terminal suspend/restore via [`TerminalModeGuard`], executes 6-digit PAKE pairing
//! via `perigee_net::pair_with_code` and 2-step SAS-confirmed OS-login enrollment via
//! `perigee_net::begin_os_enrollment`, and drives `perigee_client::connect_with_reconnect`
//! alongside `perigee_client::ViewerEventLoop` so users can connect, disconnect, and reconnect
//! repeatedly within a single TUI session without writing raw output to stdout/stderr.

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::event::{self, Event};
use perigee_client::{
    ConnectOptions, DecodedFrameSurface, QuicSessionBridge, ReconnectPolicy, SessionState,
    ViewerConnectionState, ViewerEventLoop, ViewerResizeCommand, ViewerScalingMode,
    ViewerSessionChannels, ViewerWindowConfig, canonical_target, connect, connect_with_reconnect,
    load_client_auth, resolve_host_addr,
};
use perigee_common::{ConnectionProfile, ScalingMode};
use perigee_net::{
    IDENTITY_FILE_NAME, NodeIdentity, OsEnrollmentSession, PairedHost, begin_os_enrollment,
    pair_with_code,
};
use perigee_protocol::{InputEvent, MonitorInfo};
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};
use tokio::sync::{mpsc, watch};

use crate::app::{SessionOutcome, TuiAction, TuiApp};
use crate::forms::{ModalState, OsEnrollmentRequest, PairCodeSubmission, SasConfirmState};
use crate::terminal::{CrosstermLifecycle, TerminalLifecycle, TerminalModeGuard};
use crate::ui;

const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Parameters passed to a [`SessionLauncher`] when connecting to a saved profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLaunchRequest {
    pub profile: ConnectionProfile,
    pub config_dir: PathBuf,
}

/// Injectable viewport/session launcher so TUI event loops and reconnect/resume flows
/// are tested headlessly while production launches the real `wgpu` + `winit` viewer.
pub trait SessionLauncher {
    /// Runs a remote session for `request` and returns its [`SessionOutcome`] once closed.
    fn launch(&mut self, request: SessionLaunchRequest) -> SessionOutcome;
}

/// Production launcher backed by [`perigee_client::ViewerEventLoop`] and
/// [`perigee_client::connect_with_reconnect`].
pub struct LiveSessionLauncher {
    runtime_handle: tokio::runtime::Handle,
    event_loop: ViewerEventLoop,
}

impl LiveSessionLauncher {
    /// Creates a new live session launcher with a lazily initialized [`ViewerEventLoop`].
    pub fn new(runtime_handle: tokio::runtime::Handle) -> Self {
        Self {
            runtime_handle,
            event_loop: ViewerEventLoop::new(),
        }
    }

    /// Returns `true` once the underlying OS `winit` event loop has been initialized.
    pub fn is_event_loop_initialized(&self) -> bool {
        self.event_loop.is_initialized()
    }
}

impl SessionLauncher for LiveSessionLauncher {
    fn launch(&mut self, request: SessionLaunchRequest) -> SessionOutcome {
        let target = match canonical_target(&request.profile.host_address) {
            Ok(label) => label,
            Err(err) => {
                return SessionOutcome::Failed {
                    error: format!("invalid target '{}': {err}", request.profile.host_address),
                };
            }
        };

        if let Err(err) = resolve_host_addr(&target) {
            return SessionOutcome::Failed {
                error: format!("failed to resolve '{target}': {err}"),
            };
        }

        let auth = match load_client_auth(&request.config_dir, &target, None) {
            Ok(auth) => auth,
            Err(err) => {
                return SessionOutcome::Failed {
                    error: format!(
                        "host '{target}' is not pinned ({err}). Press P to pair or T to pin the host key."
                    ),
                };
            }
        };

        let mut opts = ConnectOptions::new(target.clone(), auth);
        opts.interface = request.profile.vpn_binding.clone();
        let auto_reconnect = request.profile.auto_reconnect;
        let viewer_scaling_mode = match request.profile.scaling_mode {
            ScalingMode::Letterbox => ViewerScalingMode::Letterbox,
            ScalingMode::Native => ViewerScalingMode::Native,
        };
        let window_title = format!("Perigee - {} ({target})", request.profile.friendly_name);

        let runtime_handle = self.runtime_handle.clone();
        let event_loop = &mut self.event_loop;

        tokio::task::block_in_place(move || {
            let mut session = match runtime_handle.block_on(connect(opts.clone())) {
                Ok(session) => session,
                Err(err) => {
                    return SessionOutcome::Failed {
                        error: format!("{err:#}"),
                    };
                }
            };

            let Some(initial_video_rx) = session.take_video_rx() else {
                runtime_handle
                    .block_on(session.disconnect("client session video receiver is unavailable"));
                return SessionOutcome::Failed {
                    error: String::from("client session video receiver is unavailable"),
                };
            };

            let (window_video_tx, window_video_rx) = mpsc::channel::<DecodedFrameSurface>(16);
            let (window_input_tx, mut window_input_rx) = mpsc::channel::<InputEvent>(256);
            let (window_resize_tx, mut window_resize_rx) = mpsc::channel::<ViewerResizeCommand>(32);
            let (window_topology_tx, window_topology_rx) =
                watch::channel::<Vec<MonitorInfo>>(session.monitors());

            let mut video_forwarder = spawn_window_video_forwarder(
                &runtime_handle,
                initial_video_rx,
                window_video_tx.clone(),
            );
            let mut topology_forwarder = spawn_window_topology_forwarder(
                &runtime_handle,
                session.subscribe_topology(),
                window_topology_tx.clone(),
            );
            let (active_input_tx_sender, active_input_tx_rx) =
                watch::channel(Some(session.input_tx.clone()));
            let input_forwarder = runtime_handle.spawn(async move {
                while let Some(event) = window_input_rx.recv().await {
                    let target_tx = active_input_tx_rx.borrow().clone();
                    if let Some(tx) = target_tx {
                        let _ = tx.try_send(event);
                    }
                }
            });
            let (active_bridge_sender, active_bridge_rx) =
                watch::channel::<Option<Arc<QuicSessionBridge>>>(Some(session.bridge.clone()));
            let resize_forwarder = runtime_handle.spawn(async move {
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

            let (window_shutdown_tx, mut window_shutdown_rx) = watch::channel(false);
            let (viewer_status_tx, viewer_status_rx) =
                watch::channel(ViewerConnectionState::Connected);

            let task_handle = runtime_handle.clone();
            let lifecycle_task = runtime_handle.spawn(async move {
                let outcome = loop {
                    let mut state_rx = session.state_rx.clone();

                    let host_terminated: Option<String> = loop {
                        if *window_shutdown_rx.borrow() {
                            break None;
                        }
                        if let SessionState::Terminated { reason } =
                            state_rx.borrow_and_update().clone()
                        {
                            break Some(reason);
                        }

                        tokio::select! {
                            biased;
                            changed = window_shutdown_rx.changed() => {
                                if changed.is_err() || *window_shutdown_rx.borrow() {
                                    break None;
                                }
                            }
                            changed = state_rx.changed() => {
                                if changed.is_err() {
                                    break Some(String::from("session state channel closed"));
                                }
                                if let SessionState::Terminated { reason } =
                                    state_rx.borrow_and_update().clone()
                                {
                                    break Some(reason);
                                }
                            }
                        }
                    };

                    let Some(reason) = host_terminated else {
                        let _ = active_input_tx_sender.send(None);
                        let _ = active_bridge_sender.send(None);
                        video_forwarder.abort();
                        topology_forwarder.abort();
                        session.disconnect("user exit").await;
                        break SessionOutcome::DisconnectedByUser;
                    };

                    let _ = active_input_tx_sender.send(None);
                    let _ = active_bridge_sender.send(None);
                    video_forwarder.abort();
                    topology_forwarder.abort();
                    session.disconnect("host ended session").await;

                    if !auto_reconnect {
                        break SessionOutcome::HostDisconnected { reason };
                    }

                    if *window_shutdown_rx.borrow() {
                        break SessionOutcome::DisconnectedByUser;
                    }

                    let (cancel_tx, cancel_rx) = watch::channel(false);
                    let (status_tx, mut status_rx) = watch::channel(SessionState::Terminated {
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
                        tokio::select! {
                            biased;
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
                                        let _ = viewer_status_tx
                                            .send(ViewerConnectionState::Reconnecting { attempt });
                                    }
                                }
                            }
                        }
                    };

                    match reconnected {
                        None => break SessionOutcome::DisconnectedByUser,
                        Some(Ok(mut new_session)) => {
                            let Some(new_video_rx) = new_session.take_video_rx() else {
                                new_session
                                    .disconnect("client session video receiver is unavailable")
                                    .await;
                                break SessionOutcome::Failed {
                                    error: String::from(
                                        "client session video receiver is unavailable",
                                    ),
                                };
                            };
                            video_forwarder = spawn_window_video_forwarder(
                                &task_handle,
                                new_video_rx,
                                window_video_tx.clone(),
                            );
                            topology_forwarder = spawn_window_topology_forwarder(
                                &task_handle,
                                new_session.subscribe_topology(),
                                window_topology_tx.clone(),
                            );
                            let _ = active_input_tx_sender.send(Some(new_session.input_tx.clone()));
                            let _ = active_bridge_sender.send(Some(new_session.bridge.clone()));
                            let _ = viewer_status_tx.send(ViewerConnectionState::Connected);
                            session = new_session;
                        }
                        Some(Err(err)) => {
                            break SessionOutcome::HostDisconnected {
                                reason: format!("{err:#}"),
                            };
                        }
                    }
                };

                let disconnect_reason = match &outcome {
                    SessionOutcome::DisconnectedByUser => String::from("user exit"),
                    SessionOutcome::HostDisconnected { reason } => reason.clone(),
                    SessionOutcome::Failed { error } => error.clone(),
                };
                let _ = viewer_status_tx.send(ViewerConnectionState::Disconnected {
                    reason: disconnect_reason,
                });
                input_forwarder.abort();
                resize_forwarder.abort();
                drop(window_video_tx);
                outcome
            });

            let viewer_config = ViewerWindowConfig {
                title: window_title,
                scaling_mode: viewer_scaling_mode,
                ..Default::default()
            };
            let viewer_channels = ViewerSessionChannels {
                status_rx: Some(viewer_status_rx),
                resize_tx: Some(window_resize_tx),
                topology_rx: Some(window_topology_rx),
            };
            let window_result = event_loop.run_viewer_window_with_channels(
                viewer_config,
                window_video_rx,
                window_input_tx,
                window_shutdown_tx,
                viewer_channels,
            );
            let lifecycle_outcome = runtime_handle.block_on(lifecycle_task);

            if let Err(err) = window_result {
                return SessionOutcome::Failed {
                    error: format!("{err:#}"),
                };
            }

            match lifecycle_outcome {
                Ok(outcome) => outcome,
                Err(err) => SessionOutcome::Failed {
                    error: format!("session lifecycle task failed: {err}"),
                },
            }
        })
    }
}

fn spawn_window_video_forwarder(
    handle: &tokio::runtime::Handle,
    mut src: mpsc::Receiver<DecodedFrameSurface>,
    dst: mpsc::Sender<DecodedFrameSurface>,
) -> tokio::task::JoinHandle<()> {
    handle.spawn(async move {
        while let Some(frame) = src.recv().await {
            if dst.send(frame).await.is_err() {
                break;
            }
        }
    })
}

fn spawn_window_topology_forwarder(
    handle: &tokio::runtime::Handle,
    mut src: watch::Receiver<Vec<MonitorInfo>>,
    dst: watch::Sender<Vec<MonitorInfo>>,
) -> tokio::task::JoinHandle<()> {
    handle.spawn(async move {
        let initial = src.borrow_and_update().clone();
        if !initial.is_empty() && dst.send(initial).is_err() {
            return;
        }
        while src.changed().await.is_ok() {
            let monitors = src.borrow_and_update().clone();
            if dst.send(monitors).is_err() {
                break;
            }
        }
    })
}

/// Live 2-step OS-login enrollment session held across [`ModalState::SasConfirm`] so
/// credentials are sent over the exact SSH connection whose Host SAS the user verified.
///
/// Dropping this struct closes the SSH channel and zeroizes `request.password`.
struct PendingOsEnrollment {
    session: OsEnrollmentSession,
    request: OsEnrollmentRequest,
}

/// Executes a single [`TuiAction`] emitted by [`TuiApp::handle_key`], suspending and restoring
/// terminal raw mode around viewer sessions and routing pairing errors back into `app` inline.
///
/// Returns `Ok(true)` when the event loop should exit (`TuiAction::Quit`), or `Ok(false)` to
/// keep the TUI running.
pub async fn run_tui_action_with_launcher<B, L, S>(
    action: TuiAction,
    app: &mut TuiApp,
    terminal: &mut Terminal<B>,
    terminal_guard: &mut TerminalModeGuard<L>,
    launcher: &mut S,
) -> Result<bool>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    L: TerminalLifecycle,
    S: SessionLauncher,
{
    let mut pending = None;
    run_tui_action_with_enrollment(
        action,
        app,
        terminal,
        terminal_guard,
        launcher,
        &mut pending,
    )
    .await
}

async fn run_tui_action_with_enrollment<B, L, S>(
    action: TuiAction,
    app: &mut TuiApp,
    terminal: &mut Terminal<B>,
    terminal_guard: &mut TerminalModeGuard<L>,
    launcher: &mut S,
    pending_os_enrollment: &mut Option<PendingOsEnrollment>,
) -> Result<bool>
where
    B: Backend,
    B::Error: std::error::Error + Send + Sync + 'static,
    L: TerminalLifecycle,
    S: SessionLauncher,
{
    if !matches!(app.modal(), ModalState::SasConfirm(_))
        && !matches!(action, TuiAction::BeginOsEnrollment(_))
    {
        *pending_os_enrollment = None;
    }

    let should_quit = match action {
        TuiAction::None => false,
        TuiAction::Quit => {
            *pending_os_enrollment = None;
            true
        }
        TuiAction::Connect(profile) => {
            *pending_os_enrollment = None;
            let profile_name = profile.friendly_name.clone();
            let request = SessionLaunchRequest {
                profile,
                config_dir: app.config_dir().to_path_buf(),
            };
            let outcome = terminal_guard
                .suspend_for(|| launcher.launch(request))
                .context("failed to suspend/restore terminal around viewer session")?;
            terminal
                .clear()
                .context("failed to clear terminal after viewer session")?;
            app.apply_session_outcome(&profile_name, outcome);
            false
        }
        TuiAction::PairWithCode(submission) => {
            *pending_os_enrollment = None;
            let pair_res = execute_pair_with_code(app.config_dir(), &submission).await;
            app.apply_pair_result(&submission.target, pair_res);
            false
        }
        TuiAction::BeginOsEnrollment(request) => {
            *pending_os_enrollment = None;
            let begin_res = begin_os_enrollment_for_request(&request).await;
            match begin_res {
                Ok((canonical, pair_addr, session)) => {
                    let sas_state = SasConfirmState {
                        target: request.target.clone(),
                        canonical_target: canonical,
                        pair_addr,
                        username: request.username.clone(),
                        label: request.label.clone(),
                        host_key: session.host_key(),
                        host_sas: session.host_sas(),
                        error: None,
                    };
                    *pending_os_enrollment = Some(PendingOsEnrollment { session, request });
                    app.open_sas_confirm(sas_state);
                }
                Err(err) => {
                    let target = request.target.clone();
                    drop(request);
                    app.apply_pair_result(&target, Err(err));
                }
            }
            false
        }
        TuiAction::ConfirmOsEnrollment => {
            if let Some(pending) = pending_os_enrollment.take() {
                let target = pending.request.target.clone();
                let enroll_res = execute_os_enrollment_completion(app.config_dir(), pending).await;
                app.apply_pair_result(&target, enroll_res);
            } else {
                app.apply_pair_result(
                    "host",
                    Err(anyhow::anyhow!(
                        "OS enrollment session expired or closed; press Esc and retry."
                    )),
                );
            }
            false
        }
        TuiAction::CancelOsEnrollment => {
            *pending_os_enrollment = None;
            false
        }
    };

    if !matches!(app.modal(), ModalState::SasConfirm(_)) {
        *pending_os_enrollment = None;
    }

    Ok(should_quit)
}

fn resolve_pair_addr(target: &str, pairing_port: u16) -> Result<(String, SocketAddr)> {
    let canonical = canonical_target(target)?;
    let quic_addr = resolve_host_addr(&canonical)?;
    Ok((canonical, SocketAddr::new(quic_addr.ip(), pairing_port)))
}

async fn execute_pair_with_code(config_dir: &Path, sub: &PairCodeSubmission) -> Result<PairedHost> {
    let (_canonical, pair_addr) = resolve_pair_addr(&sub.target, sub.pairing_port)?;
    let identity = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))?;
    pair_with_code(&identity, pair_addr, sub.code.as_str(), &sub.label).await
}

async fn begin_os_enrollment_for_request(
    req: &OsEnrollmentRequest,
) -> Result<(String, SocketAddr, OsEnrollmentSession)> {
    let (canonical, pair_addr) = resolve_pair_addr(&req.target, req.pairing_port)?;
    let session = begin_os_enrollment(pair_addr).await?;
    Ok((canonical, pair_addr, session))
}

async fn execute_os_enrollment_completion(
    config_dir: &Path,
    pending: PendingOsEnrollment,
) -> Result<PairedHost> {
    let identity = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))?;
    pending
        .session
        .complete(
            &identity,
            &pending.request.username,
            pending.request.password.as_str(),
            &pending.request.label,
        )
        .await
}

type BoxedPanicHook = Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync + 'static>;

/// Installs a panic hook that always leaves alternate screen and disables raw mode before
/// delegating to the previous panic hook, then restores the previous hook on normal drop.
struct PanicCleanupGuard {
    prev_hook: Arc<BoxedPanicHook>,
}

impl PanicCleanupGuard {
    fn install() -> Self {
        let prev_hook: Arc<BoxedPanicHook> = Arc::new(std::panic::take_hook());
        let hook_for_panic = Arc::clone(&prev_hook);
        std::panic::set_hook(Box::new(move |info| {
            let _ = CrosstermLifecycle.leave();
            hook_for_panic(info);
        }));
        Self { prev_hook }
    }
}

impl Drop for PanicCleanupGuard {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let restore = Arc::clone(&self.prev_hook);
            std::panic::set_hook(Box::new(move |info| {
                restore(info);
            }));
        }
    }
}

/// Entry point called by `perigee-cli` for `perigee tui` and interactive TTY launch.
pub async fn run_tui(config_dir: PathBuf) -> Result<()> {
    let mut app = TuiApp::load(config_dir)?;
    let _panic_guard = PanicCleanupGuard::install();
    let mut terminal_guard = TerminalModeGuard::enter(CrosstermLifecycle)?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend).context("failed to initialize ratatui terminal")?;
    terminal
        .clear()
        .context("failed to clear initial TUI frame")?;

    let mut launcher = LiveSessionLauncher::new(tokio::runtime::Handle::current());
    let mut pending_os_enrollment: Option<PendingOsEnrollment> = None;

    loop {
        if !matches!(app.modal(), ModalState::SasConfirm(_)) {
            pending_os_enrollment = None;
        }

        terminal
            .draw(|frame| ui::render(frame, &app))
            .context("failed to draw TUI frame")?;

        let has_event = tokio::task::block_in_place(|| event::poll(EVENT_POLL_INTERVAL))
            .context("failed to poll terminal input events")?;
        if !has_event {
            continue;
        }

        let ev = tokio::task::block_in_place(event::read)
            .context("failed to read terminal input event")?;
        if let Event::Key(key) = ev {
            let action = app.handle_key(key);
            let should_quit = run_tui_action_with_enrollment(
                action,
                &mut app,
                &mut terminal,
                &mut terminal_guard,
                &mut launcher,
                &mut pending_os_enrollment,
            )
            .await?;
            if should_quit {
                break;
            }
        }
    }

    drop(pending_os_enrollment);

    terminal_guard.restore()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use perigee_common::ProfileStore;
    use ratatui::backend::TestBackend;
    use tempfile::TempDir;

    use super::*;
    use crate::app::StatusKind;
    use crate::forms::ZeroizingSecret;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum LifecycleEvent {
        Enter,
        Leave,
    }

    #[derive(Clone, Default)]
    struct RecordingLifecycle {
        events: Rc<RefCell<Vec<LifecycleEvent>>>,
    }

    impl RecordingLifecycle {
        fn events(&self) -> Vec<LifecycleEvent> {
            self.events.borrow().clone()
        }
    }

    impl TerminalLifecycle for RecordingLifecycle {
        fn enter(&mut self) -> Result<()> {
            self.events.borrow_mut().push(LifecycleEvent::Enter);
            Ok(())
        }

        fn leave(&mut self) -> Result<()> {
            self.events.borrow_mut().push(LifecycleEvent::Leave);
            Ok(())
        }
    }

    struct ScriptedLauncher {
        outcomes: VecDeque<SessionOutcome>,
        requests: Vec<SessionLaunchRequest>,
    }

    impl ScriptedLauncher {
        fn new(outcomes: Vec<SessionOutcome>) -> Self {
            Self {
                outcomes: outcomes.into(),
                requests: Vec::new(),
            }
        }
    }

    impl SessionLauncher for ScriptedLauncher {
        fn launch(&mut self, request: SessionLaunchRequest) -> SessionOutcome {
            self.requests.push(request);
            self.outcomes
                .pop_front()
                .expect("scripted outcome available")
        }
    }

    #[tokio::test]
    async fn test_runner_suspends_and_restores_terminal_across_multiple_sessions() {
        let tmp = TempDir::new().expect("tempdir");
        let store = ProfileStore::in_config_dir(tmp.path());
        let profile_a = store
            .upsert(ConnectionProfile {
                friendly_name: String::from("Alpha"),
                host_address: String::from("192.0.2.10:4433"),
                ..Default::default()
            })
            .expect("save Alpha");
        let profile_b = store
            .upsert(ConnectionProfile {
                friendly_name: String::from("Beta"),
                host_address: String::from("192.0.2.11:4433"),
                ..Default::default()
            })
            .expect("save Beta");

        let mut app = TuiApp::load(tmp.path().to_path_buf()).expect("load app");
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("test terminal");
        let recorder = RecordingLifecycle::default();
        let mut guard = TerminalModeGuard::enter(recorder.clone()).expect("enter terminal");
        let mut launcher = ScriptedLauncher::new(vec![
            SessionOutcome::DisconnectedByUser,
            SessionOutcome::HostDisconnected {
                reason: String::from("peer closed"),
            },
        ]);

        let quit_1 = run_tui_action_with_launcher(
            TuiAction::Connect(profile_a.clone()),
            &mut app,
            &mut terminal,
            &mut guard,
            &mut launcher,
        )
        .await
        .expect("first session action");
        assert!(!quit_1);
        assert_eq!(app.status().kind, StatusKind::Info);
        assert!(app.status().message.contains("Alpha"));

        let quit_2 = run_tui_action_with_launcher(
            TuiAction::Connect(profile_b.clone()),
            &mut app,
            &mut terminal,
            &mut guard,
            &mut launcher,
        )
        .await
        .expect("second session action");
        assert!(!quit_2);
        assert_eq!(app.status().kind, StatusKind::Warn);
        assert!(app.status().message.contains("Beta"));
        assert!(app.status().message.contains("peer closed"));

        assert_eq!(
            recorder.events(),
            vec![
                LifecycleEvent::Enter,
                LifecycleEvent::Leave,
                LifecycleEvent::Enter,
                LifecycleEvent::Leave,
                LifecycleEvent::Enter,
            ]
        );
        assert_eq!(
            launcher.requests,
            vec![
                SessionLaunchRequest {
                    profile: profile_a,
                    config_dir: tmp.path().to_path_buf(),
                },
                SessionLaunchRequest {
                    profile: profile_b,
                    config_dir: tmp.path().to_path_buf(),
                },
            ]
        );

        // Verify PairWithCode with an invalid target keeps the TUI alive with an inline [ERR] banner.
        let quit_pair = run_tui_action_with_launcher(
            TuiAction::PairWithCode(PairCodeSubmission {
                target: String::new(),
                canonical_target: String::new(),
                pairing_port: 4434,
                code: ZeroizingSecret::new("123-456"),
                label: String::from("testuser"),
            }),
            &mut app,
            &mut terminal,
            &mut guard,
            &mut launcher,
        )
        .await
        .expect("pair action keeps TUI alive");
        assert!(!quit_pair);
        assert_eq!(app.status().kind, StatusKind::Error);

        // Verify live 6-digit PAKE pairing via TuiAction::PairWithCode pins host & saves profile.
        let host_dir = TempDir::new().expect("host tempdir");
        let host_identity = NodeIdentity::load_or_create(&host_dir.path().join(IDENTITY_FILE_NAME))
            .expect("host identity");
        let window = perigee_net::PakePairingWindow::bind(
            &host_identity,
            host_dir.path().join(perigee_net::TRUSTED_CLIENTS_FILE_NAME),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            Duration::from_secs(30),
        )
        .await
        .expect("bind PAKE pairing window");
        let pake_addr = window.local_addr().expect("local addr");
        let pake_code = window.code().to_string();
        let host_task = tokio::spawn(async move { window.run().await });

        let quit_pake = run_tui_action_with_launcher(
            TuiAction::PairWithCode(PairCodeSubmission {
                target: String::from("127.0.0.1:4433"),
                canonical_target: String::from("127.0.0.1:4433"),
                pairing_port: pake_addr.port(),
                code: ZeroizingSecret::new(pake_code),
                label: String::from("testuser"),
            }),
            &mut app,
            &mut terminal,
            &mut guard,
            &mut launcher,
        )
        .await
        .expect("PAKE pair action");
        assert!(!quit_pake);
        assert_eq!(app.status().kind, StatusKind::Ok);
        let paired_client = host_task
            .await
            .expect("host join")
            .expect("host window result")
            .expect("paired client");
        assert_eq!(paired_client.label, "testuser");
        assert_eq!(
            app.pinned_key_for_host("127.0.0.1:4433")
                .expect("pinned after PAKE")
                .key,
            host_identity.public_key()
        );

        // Verify 2-step BeginOsEnrollment -> ModalState::SasConfirm -> ConfirmOsEnrollment flow.
        struct StubOsAuth;
        impl perigee_net::OsAuthenticator for StubOsAuth {
            fn verify(&self, username: &str, password: &str) -> Result<bool> {
                Ok(username == "testuser" && password == "correct-test-pass")
            }
        }

        let os_host_dir = TempDir::new().expect("os host tempdir");
        let os_host_identity =
            NodeIdentity::load_or_create(&os_host_dir.path().join(IDENTITY_FILE_NAME))
                .expect("os host identity");
        let service = Arc::new(
            perigee_net::HostPairingService::new(
                &os_host_identity,
                os_host_dir.path().to_path_buf(),
                Some(Arc::new(StubOsAuth)),
            )
            .expect("create HostPairingService"),
        );
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .expect("bind os pairing listener");
        let os_pair_addr = listener.local_addr().expect("os pair addr");
        let service_task = {
            let svc = Arc::clone(&service);
            tokio::spawn(async move { svc.serve_on(listener).await })
        };

        let mut pending_enrollment = None;
        let quit_begin = run_tui_action_with_enrollment(
            TuiAction::BeginOsEnrollment(OsEnrollmentRequest {
                target: String::from("127.0.0.1:4435"),
                canonical_target: String::from("127.0.0.1:4435"),
                pairing_port: os_pair_addr.port(),
                username: String::from("testuser"),
                password: ZeroizingSecret::new("correct-test-pass"),
                label: String::from("tui-os"),
            }),
            &mut app,
            &mut terminal,
            &mut guard,
            &mut launcher,
            &mut pending_enrollment,
        )
        .await
        .expect("begin OS enrollment");
        assert!(!quit_begin);
        assert!(pending_enrollment.is_some());
        match app.modal() {
            ModalState::SasConfirm(sas) => {
                assert_eq!(sas.host_key, os_host_identity.public_key());
                assert_eq!(
                    sas.host_sas,
                    perigee_net::host_sas(&os_host_identity.public_key())
                );
                assert_eq!(sas.username, "testuser");
            }
            other => panic!("expected ModalState::SasConfirm, got {other:?}"),
        }

        let quit_confirm = run_tui_action_with_enrollment(
            TuiAction::ConfirmOsEnrollment,
            &mut app,
            &mut terminal,
            &mut guard,
            &mut launcher,
            &mut pending_enrollment,
        )
        .await
        .expect("confirm OS enrollment");
        assert!(!quit_confirm);
        assert!(pending_enrollment.is_none());
        assert_eq!(app.modal(), &ModalState::None);
        assert_eq!(app.status().kind, StatusKind::Ok);
        assert_eq!(
            app.pinned_key_for_host("127.0.0.1:4435")
                .expect("pinned after OS enrollment")
                .key,
            os_host_identity.public_key()
        );
        assert!(
            store
                .list()
                .expect("list profiles")
                .iter()
                .any(|p| p.host_address == "127.0.0.1:4435"),
            "expected OS-enrolled host to be auto-saved in ProfileStore"
        );
        service_task.abort();
    }

    #[tokio::test]
    async fn test_live_session_launcher_rejects_unpinned_host_before_window_launch() {
        let tmp = TempDir::new().expect("tempdir");
        let mut launcher = LiveSessionLauncher::new(tokio::runtime::Handle::current());
        assert!(!launcher.is_event_loop_initialized());

        let outcome = launcher.launch(SessionLaunchRequest {
            profile: ConnectionProfile {
                friendly_name: String::from("Unpinned Lab"),
                host_address: String::from("192.0.2.10:4433"),
                ..Default::default()
            },
            config_dir: tmp.path().to_path_buf(),
        });

        match outcome {
            SessionOutcome::Failed { error } => {
                let lower = error.to_lowercase();
                assert!(
                    lower.contains("pin") || lower.contains("pair"),
                    "expected error to mention pinning/pairing, got: {error}"
                );
            }
            other => panic!("expected SessionOutcome::Failed, got {other:?}"),
        }
        assert!(
            !launcher.is_event_loop_initialized(),
            "ViewerEventLoop must not initialize when host is unpinned"
        );
    }
}
