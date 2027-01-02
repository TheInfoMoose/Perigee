//! End-to-end loopback integration test between the real `perigee-host` daemon
//! and the real `perigee-client` connect API (`CLI-06`, `REPO-05`).

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use perigee_cli::{
    ClientPairArgs, ClientPairMethod, ConnectArgs, client_auth_for, run_client_pair,
    run_client_pair_with_prompts,
};
#[cfg(target_os = "linux")]
use perigee_client::{ClientVideoDecoder, SessionConfig, VideoDecoder};
use perigee_client::{
    ClipboardChannelHandler, ClipboardImage, ConnectOptions, MemoryClipboardHandle,
    ReconnectPolicy, SessionState, VirtualChannelManager, connect_with_channel_manager,
    connect_with_reconnect_using,
};
use perigee_common::ProfileStore;
#[cfg(target_os = "linux")]
use perigee_host::HostCodec;
use perigee_host::{HostOptions, MediaMode, bind_host, run_host};
use perigee_net::{
    ClientAuth, IDENTITY_FILE_NAME, KNOWN_HOSTS_FILE_NAME, NODE_KEY_LEN, NodeIdentity,
    OsAuthenticator, PakeTicketStatus, TRUSTED_CLIENTS_FILE_NAME, TrustedKeys, host_sas,
    read_pake_ticket_status, write_pake_ticket_file,
};
#[cfg(target_os = "linux")]
use perigee_net::{QuicClientTransport, QuicTransportConfig};
#[cfg(target_os = "linux")]
use perigee_protocol::{HandshakeMessage, VideoCodec, WireMessage};
use perigee_protocol::{InputEvent, PixelFormat};
use tokio::sync::{oneshot, watch};
use zeroize::Zeroizing;

fn trusted_options(
    addr: &SocketAddr,
    client: &Arc<NodeIdentity>,
    host_key: [u8; NODE_KEY_LEN],
) -> ConnectOptions {
    ConnectOptions::new(
        addr.to_string(),
        ClientAuth {
            identity: client.clone(),
            host_key,
        },
    )
}

#[tokio::test]
async fn test_real_host_and_client_full_lifecycle() {
    // a. Bind real host on loopback ephemeral port and spawn run_host with oneshot shutdown.
    let config_dir = std::env::temp_dir().join(format!("perigee-loopback-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&config_dir);
    let client = Arc::new(NodeIdentity::generate().expect("client identity"));
    TrustedKeys::load(config_dir.join(TRUSTED_CLIENTS_FILE_NAME))
        .expect("load trust file")
        .add(client.public_key(), "loopback-client")
        .expect("trust the loopback client");

    let host_opts = HostOptions {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        config_dir: Some(config_dir.clone()),
        ..Default::default()
    };
    let (daemon, listener) = bind_host(&host_opts).expect("bind_host should succeed");
    let addr = listener
        .local_addr()
        .expect("listener.local_addr should succeed");
    let host_key = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))
        .expect("host identity")
        .public_key();

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_for_host = daemon.clone();
    let host_task = tokio::spawn(async move {
        run_host(daemon_for_host, listener, async {
            let _ = shutdown_rx.await;
        })
        .await
    });

    // b. Connect first client session and confirm Active state and daemon session count == 1.
    let mut session = tokio::time::timeout(
        Duration::from_secs(5),
        connect_with_channel_manager(
            trusted_options(&addr, &client, host_key),
            Arc::new(VirtualChannelManager::new_in_memory()),
        ),
    )
    .await
    .expect("connect timed out")
    .expect("connect should succeed");

    assert_eq!(session.state(), SessionState::Active);
    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for active_session_count == 1");
    assert_eq!(daemon.active_session_count().await, 1);

    // c. take_video_rx() yields at least one valid full-frame DecodedFrameSurface and zero unsolicited audio.
    let mut video_rx = session
        .take_video_rx()
        .expect("video_rx should be available");
    let frame = tokio::time::timeout(Duration::from_secs(5), video_rx.recv())
        .await
        .expect("timed out waiting for DecodedFrameSurface")
        .expect("video_rx closed before yielding a frame");
    let validation = frame.validate();
    validation.expect("default StandIn+Raw frame must be a valid full BGRA8 buffer");
    assert_eq!(frame.width, perigee_host::STANDIN_FRAME_WIDTH);
    assert_eq!(frame.height, perigee_host::STANDIN_FRAME_HEIGHT);
    assert_eq!(frame.data.len(), (frame.width * frame.height * 4) as usize);
    assert!(
        session.bridge.pipeline.audio_buffer.lock().await.is_empty(),
        "no fake stand-in Opus frames should be pushed over QUIC"
    );

    // d. Send a MouseMove input event over the session input channel.
    tokio::time::timeout(
        Duration::from_secs(5),
        session.input_tx.send(InputEvent::MouseMove {
            monitor_id: 1,
            x: 10.0,
            y: 20.0,
            is_absolute: true,
        }),
    )
    .await
    .expect("input_tx.send timed out")
    .expect("input_tx.send should succeed");

    // e. Disconnect cleanly, verify tasks finished, and poll until active_session_count == 0.
    tokio::time::timeout(Duration::from_secs(5), session.disconnect("test done"))
        .await
        .expect("session.disconnect timed out");
    assert!(session.bridge.tasks_finished());

    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for active_session_count == 0 after disconnect");
    assert_eq!(daemon.active_session_count().await, 0);

    // f. Reconnect a second session to the same host address -> Active, count back to 1.
    let mut session2 = tokio::time::timeout(
        Duration::from_secs(5),
        connect_with_channel_manager(
            trusted_options(&addr, &client, host_key),
            Arc::new(VirtualChannelManager::new_in_memory()),
        ),
    )
    .await
    .expect("second connect timed out")
    .expect("second connect should succeed");

    assert_eq!(session2.state(), SessionState::Active);
    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for active_session_count == 1 after reconnect");
    assert_eq!(daemon.active_session_count().await, 1);

    // g. Trigger host shutdown via oneshot; second session transitions to Terminated,
    //    run_host returns Ok(()), and active_session_count is 0.
    let _ = shutdown_tx.send(());

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(session2.state(), SessionState::Terminated { .. }) {
                break;
            }
            if session2.state_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .expect("timed out waiting for second session to become Terminated on host shutdown");
    assert!(matches!(session2.state(), SessionState::Terminated { .. }));

    let host_result = tokio::time::timeout(Duration::from_secs(5), host_task)
        .await
        .expect("run_host timed out on shutdown")
        .expect("run_host task panicked");
    assert!(host_result.is_ok());
    assert_eq!(daemon.active_session_count().await, 0);

    tokio::time::timeout(Duration::from_secs(5), session2.disconnect("cleanup"))
        .await
        .expect("session2 cleanup timed out");
    assert_eq!(session2.peer_node_key(), Some(host_key));
    let _ = std::fs::remove_dir_all(&config_dir);
}

#[tokio::test]
async fn test_pake_pairing_then_connect() {
    let root = std::env::temp_dir().join(format!("perigee-loopback-pake-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let host_dir = root.join("host");
    let client_dir = root.join("client");

    let host_opts = HostOptions {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        config_dir: Some(host_dir.clone()),
        ..Default::default()
    };
    let (daemon, listener) = bind_host(&host_opts).expect("bind_host should succeed");
    let addr = listener.local_addr().expect("listener addr");
    let pair_port = daemon
        .pairing_addr()
        .expect("embedded pairing listener should be bound")
        .port();
    let host_key = NodeIdentity::load_or_create(&host_dir.join(IDENTITY_FILE_NAME))
        .expect("host identity")
        .public_key();

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let host_task = tokio::spawn(async move {
        run_host(daemon, listener, async {
            let _ = shutdown_rx.await;
        })
        .await
    });

    // Issue a 6-digit PAKE ticket via pairing_ticket.json handoff to the live running host.
    let ticket = write_pake_ticket_file(&host_dir, Duration::from_secs(30))
        .expect("write_pake_ticket_file should succeed");

    let pair_args = ClientPairArgs {
        target: addr.to_string(),
        method: ClientPairMethod::Code(ticket.code.clone()),
        label: "testuser-laptop".to_string(),
        pair_port,
        save_profile: Some("office".to_string()),
        config_dir: Some(client_dir.clone()),
    };
    let printed = tokio::time::timeout(Duration::from_secs(10), run_client_pair(&pair_args))
        .await
        .expect("PAKE pairing timed out")
        .expect("PAKE pairing should succeed");
    assert!(printed.contains("pinned"), "got: {printed}");
    assert!(printed.contains("saved profile 'office'"), "got: {printed}");

    // Verify known_hosts pinned, profiles.json contains "office", and ticket was consumed.
    let known =
        TrustedKeys::load(client_dir.join(KNOWN_HOSTS_FILE_NAME)).expect("load known_hosts");
    let pinned = known
        .find_by_label(&addr.to_string())
        .expect("host key should be pinned in known_hosts");
    assert_eq!(pinned.key, host_key);

    let store = ProfileStore::in_config_dir(&client_dir);
    let saved_profile = store
        .find_by_id_or_name("office")
        .expect("read profiles.json")
        .expect("profile 'office' should be saved");
    assert_eq!(saved_profile.host_address, addr.to_string());

    let client_key = NodeIdentity::load_or_create(&client_dir.join(IDENTITY_FILE_NAME))
        .expect("client identity")
        .public_key();
    let ticket_status =
        read_pake_ticket_status(&ticket.path, &ticket.ticket_id).expect("read ticket status");
    match ticket_status {
        PakeTicketStatus::Consumed(client) => {
            assert_eq!(client.key, client_key);
            assert_eq!(client.label, "testuser-laptop");
        }
        other => panic!("expected Consumed ticket status, got {other:?}"),
    }

    // Immediate mTLS QUIC connection succeeds without restarting the host.
    let connect_args = ConnectArgs {
        target: addr.to_string(),
        interface: None,
        run_for: None,
        handshake_timeout: perigee_client::DEFAULT_HANDSHAKE_TIMEOUT,
        host_key: None,
        config_dir: Some(client_dir.clone()),
        dump_frame: None,
        window: false,
        auto_reconnect: None,
        scaling_mode: None,
    };
    let auth = client_auth_for(&connect_args).expect("auth from the pins pairing wrote");
    let session = tokio::time::timeout(
        Duration::from_secs(5),
        connect_with_channel_manager(
            ConnectOptions::new(addr.to_string(), auth),
            Arc::new(VirtualChannelManager::new_in_memory()),
        ),
    )
    .await
    .expect("connect timed out")
    .expect("connect should succeed without host restart");
    assert_eq!(session.state(), SessionState::Active);
    session.disconnect("pake pairing test done").await;

    let _ = shutdown_tx.send(());
    host_task
        .await
        .expect("host task panicked")
        .expect("host exits cleanly");
    let _ = std::fs::remove_dir_all(&root);
}

struct MockOsAuth {
    expected_user: &'static str,
    expected_pass: &'static str,
    calls: Arc<AtomicUsize>,
}

impl OsAuthenticator for MockOsAuth {
    fn verify(&self, username: &str, password: &str) -> anyhow::Result<bool> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(username == self.expected_user && password == self.expected_pass)
    }
}

#[tokio::test]
async fn test_os_login_enrollment_sas_then_connect() {
    let root =
        std::env::temp_dir().join(format!("perigee-loopback-os-login-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let host_dir = root.join("host");
    let client_dir = root.join("client");

    let auth_calls = Arc::new(AtomicUsize::new(0));
    let mock_auth = Arc::new(MockOsAuth {
        expected_user: "testuser",
        expected_pass: "correct-pass",
        calls: Arc::clone(&auth_calls),
    });

    let host_opts = HostOptions {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        config_dir: Some(host_dir.clone()),
        ..Default::default()
    };
    let (daemon, listener) = bind_host(&host_opts).expect("bind_host should succeed");
    daemon.set_os_authenticator(Some(mock_auth));
    let addr = listener.local_addr().expect("listener addr");
    let pair_port = daemon
        .pairing_addr()
        .expect("embedded pairing listener should be bound")
        .port();
    let host_key = NodeIdentity::load_or_create(&host_dir.join(IDENTITY_FILE_NAME))
        .expect("host identity")
        .public_key();
    let expected_sas = host_sas(&host_key);

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let host_task = tokio::spawn(async move {
        run_host(daemon, listener, async {
            let _ = shutdown_rx.await;
        })
        .await
    });

    // (a) Wrong --yes-sas aborts BEFORE calling the password callback or OsAuthenticator.
    let wrong_sas = if expected_sas == "AAAA-BBBB-CCCC" {
        "DDDD-EEEE-FFFF"
    } else {
        "AAAA-BBBB-CCCC"
    };
    let pw_calls = Arc::new(AtomicUsize::new(0));
    let pw_calls_a = Arc::clone(&pw_calls);
    let wrong_sas_args = ClientPairArgs {
        target: addr.to_string(),
        method: ClientPairMethod::OsLogin {
            username: Some("testuser".to_string()),
            yes_sas: Some(wrong_sas.to_string()),
        },
        label: "testuser-workstation".to_string(),
        pair_port,
        save_profile: None,
        config_dir: Some(client_dir.clone()),
    };
    let err_a = tokio::time::timeout(
        Duration::from_secs(10),
        run_client_pair_with_prompts(
            &wrong_sas_args,
            |_sas| Ok(true),
            || Ok("testuser".to_string()),
            move |_user| {
                pw_calls_a.fetch_add(1, Ordering::SeqCst);
                Ok(Zeroizing::new("correct-pass".to_string()))
            },
        ),
    )
    .await
    .expect("wrong-sas test timed out")
    .expect_err("wrong --yes-sas must abort");
    assert!(
        err_a.to_string().contains("SAS"),
        "expected SAS mismatch error, got: {err_a}"
    );
    assert_eq!(
        pw_calls.load(Ordering::SeqCst),
        0,
        "password callback must not be invoked on SAS mismatch"
    );
    assert_eq!(
        auth_calls.load(Ordering::SeqCst),
        0,
        "OsAuthenticator must not be invoked on SAS mismatch"
    );
    assert!(
        TrustedKeys::load(client_dir.join(KNOWN_HOSTS_FILE_NAME))
            .expect("load known_hosts")
            .find_by_label(&addr.to_string())
            .is_none(),
        "known_hosts must not be pinned on SAS mismatch"
    );

    // (b) Valid SAS + wrong password fails without pinning known_hosts.
    let expected_sas_b = expected_sas.clone();
    let bad_pass_args = ClientPairArgs {
        target: addr.to_string(),
        method: ClientPairMethod::OsLogin {
            username: Some("testuser".to_string()),
            yes_sas: None,
        },
        label: "testuser-workstation".to_string(),
        pair_port,
        save_profile: None,
        config_dir: Some(client_dir.clone()),
    };
    let err_b = tokio::time::timeout(
        Duration::from_secs(10),
        run_client_pair_with_prompts(
            &bad_pass_args,
            move |observed_sas| {
                assert_eq!(observed_sas, expected_sas_b);
                Ok(true)
            },
            || unreachable!("username was supplied via --user"),
            |_user| Ok(Zeroizing::new("wrong-pass".to_string())),
        ),
    )
    .await
    .expect("wrong-password test timed out")
    .expect_err("wrong password must fail");
    assert!(
        err_b.to_string().contains("OS-login enrollment failed")
            || err_b.to_string().contains("auth"),
        "unexpected wrong-password error: {err_b}"
    );
    assert_eq!(auth_calls.load(Ordering::SeqCst), 1);
    assert!(
        TrustedKeys::load(client_dir.join(KNOWN_HOSTS_FILE_NAME))
            .expect("load known_hosts")
            .find_by_label(&addr.to_string())
            .is_none(),
        "known_hosts must not be pinned on invalid password"
    );

    // (c) Valid SAS (case/hyphen-insensitive --yes-sas) + valid password enrolls, pins
    //     known_hosts, and immediately connects over mTLS QUIC without restarting the host.
    let normalized_sas_variant = expected_sas.replace('-', "").to_ascii_lowercase();
    let ok_args = ClientPairArgs {
        target: addr.to_string(),
        method: ClientPairMethod::OsLogin {
            username: Some("testuser".to_string()),
            yes_sas: Some(normalized_sas_variant),
        },
        label: "testuser-workstation".to_string(),
        pair_port,
        save_profile: None,
        config_dir: Some(client_dir.clone()),
    };
    let printed = tokio::time::timeout(
        Duration::from_secs(10),
        run_client_pair_with_prompts(
            &ok_args,
            |_sas| unreachable!("--yes-sas skips interactive SAS prompt"),
            || unreachable!("--user skips interactive username prompt"),
            |user| {
                assert_eq!(user, "testuser");
                Ok(Zeroizing::new("correct-pass".to_string()))
            },
        ),
    )
    .await
    .expect("valid os-login enrollment timed out")
    .expect("valid os-login enrollment should succeed");
    assert!(printed.contains("pinned"), "got: {printed}");
    assert_eq!(auth_calls.load(Ordering::SeqCst), 2);

    let pinned = TrustedKeys::load(client_dir.join(KNOWN_HOSTS_FILE_NAME))
        .expect("load known_hosts")
        .find_by_label(&addr.to_string())
        .expect("host key should be pinned in known_hosts");
    assert_eq!(pinned.key, host_key);

    let connect_args = ConnectArgs {
        target: addr.to_string(),
        interface: None,
        run_for: None,
        handshake_timeout: perigee_client::DEFAULT_HANDSHAKE_TIMEOUT,
        host_key: None,
        config_dir: Some(client_dir.clone()),
        dump_frame: None,
        window: false,
        auto_reconnect: None,
        scaling_mode: None,
    };
    let auth = client_auth_for(&connect_args).expect("auth from OS-login enrollment pin");
    let session = tokio::time::timeout(
        Duration::from_secs(5),
        connect_with_channel_manager(
            ConnectOptions::new(addr.to_string(), auth),
            Arc::new(VirtualChannelManager::new_in_memory()),
        ),
    )
    .await
    .expect("connect timed out")
    .expect("connect should succeed immediately without host restart");
    assert_eq!(session.state(), SessionState::Active);
    session.disconnect("os-login enrollment test done").await;

    let _ = shutdown_tx.send(());
    host_task
        .await
        .expect("host task panicked")
        .expect("host exits cleanly");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn test_real_host_and_client_av1_roundtrip() {
    let config_dir =
        std::env::temp_dir().join(format!("perigee-loopback-av1-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&config_dir);
    let client = Arc::new(NodeIdentity::generate().expect("client identity"));
    TrustedKeys::load(config_dir.join(TRUSTED_CLIENTS_FILE_NAME))
        .expect("load trust file")
        .add(client.public_key(), "loopback-av1-client")
        .expect("trust the loopback client");

    let host_opts = HostOptions {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        config_dir: Some(config_dir.clone()),
        media: MediaMode::StandIn,
        codec: HostCodec::Av1,
        ..Default::default()
    };
    let (daemon, listener) = bind_host(&host_opts).expect("bind_host should succeed");
    let addr = listener
        .local_addr()
        .expect("listener.local_addr should succeed");
    let host_key = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))
        .expect("host identity")
        .public_key();

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_for_host = daemon.clone();
    let host_task = tokio::spawn(async move {
        run_host(daemon_for_host, listener, async {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let mut session = tokio::time::timeout(
        Duration::from_secs(5),
        connect_with_channel_manager(
            trusted_options(&addr, &client, host_key),
            Arc::new(VirtualChannelManager::new_in_memory()),
        ),
    )
    .await
    .expect("connect timed out")
    .expect("connect should succeed");

    assert_eq!(session.state(), SessionState::Active);

    let mut video_rx = session
        .take_video_rx()
        .expect("video_rx should be available");

    for frame_num in 1..=2 {
        let frame = tokio::time::timeout(Duration::from_secs(10), video_rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for decoded AV1 frame {frame_num}"))
            .unwrap_or_else(|| {
                panic!("video_rx closed before yielding decoded AV1 frame {frame_num}")
            });
        assert_eq!(frame.format, PixelFormat::Rgba8);
        assert!(frame.width > 0);
        assert!(frame.height > 0);
        assert_eq!(frame.data.len(), (frame.width * frame.height * 4) as usize);
    }

    tokio::time::timeout(Duration::from_secs(5), session.disconnect("av1 test done"))
        .await
        .expect("session.disconnect timed out");
    assert!(session.bridge.tasks_finished());

    let _ = shutdown_tx.send(());
    let host_result = tokio::time::timeout(Duration::from_secs(5), host_task)
        .await
        .expect("run_host timed out on shutdown")
        .expect("run_host task panicked");
    assert!(host_result.is_ok());
    assert_eq!(daemon.active_session_count().await, 0);

    let _ = std::fs::remove_dir_all(&config_dir);
}

#[tokio::test]
async fn test_real_host_and_client_bidirectional_clipboard_sync() {
    let config_dir =
        std::env::temp_dir().join(format!("perigee-loopback-clipboard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&config_dir);
    let client = Arc::new(NodeIdentity::generate().expect("client identity"));
    TrustedKeys::load(config_dir.join(TRUSTED_CLIENTS_FILE_NAME))
        .expect("load trust file")
        .add(client.public_key(), "loopback-clipboard-client")
        .expect("trust the loopback client");

    let host_opts = HostOptions {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        config_dir: Some(config_dir.clone()),
        media: MediaMode::StandIn,
        ..Default::default()
    };
    let (daemon, listener) = bind_host(&host_opts).expect("bind_host should succeed");
    let addr = listener
        .local_addr()
        .expect("listener.local_addr should succeed");
    let host_key = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))
        .expect("host identity")
        .public_key();

    let host_clip = MemoryClipboardHandle::new();
    let host_clip_factory = host_clip.clone();
    daemon.set_channel_manager_factory(move || {
        let handler = ClipboardChannelHandler::with_backend(Box::new(host_clip_factory.backend()))
            .with_poll_interval(Duration::from_millis(20));
        Arc::new(VirtualChannelManager::with_clipboard_handler(handler))
    });

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_for_host = daemon.clone();
    let host_task = tokio::spawn(async move {
        run_host(daemon_for_host, listener, async {
            let _ = shutdown_rx.await;
        })
        .await
    });

    // 1. Connect real client with an isolated in-memory clipboard backend (20 ms poll interval).
    let client_clip = MemoryClipboardHandle::new();
    let client_handler = ClipboardChannelHandler::with_backend(Box::new(client_clip.backend()))
        .with_poll_interval(Duration::from_millis(20));
    let client_vcm = Arc::new(VirtualChannelManager::with_clipboard_handler(
        client_handler,
    ));

    let session = tokio::time::timeout(
        Duration::from_secs(5),
        connect_with_channel_manager(trusted_options(&addr, &client, host_key), client_vcm),
    )
    .await
    .expect("connect timed out")
    .expect("connect should succeed");

    assert_eq!(session.state(), SessionState::Active);
    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for active_session_count == 1");

    // 2. Client -> host text sync with zero echo.
    client_clip.set_text("hello-from-client");
    tokio::time::timeout(Duration::from_secs(2), async {
        while host_clip.get_text().as_deref() != Some("hello-from-client") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for client -> host clipboard text sync");
    assert_eq!(host_clip.get_text().as_deref(), Some("hello-from-client"));
    assert_eq!(host_clip.write_count(), 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        client_clip.write_count(),
        0,
        "client -> host text update must not echo back to client"
    );

    // 3. Host -> client text sync with zero echo.
    host_clip.set_text("hello-from-host");
    tokio::time::timeout(Duration::from_secs(2), async {
        while client_clip.get_text().as_deref() != Some("hello-from-host") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for host -> client clipboard text sync");
    assert_eq!(client_clip.get_text().as_deref(), Some("hello-from-host"));
    assert_eq!(client_clip.write_count(), 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        host_clip.write_count(),
        1,
        "host -> client text update must not echo back to host"
    );

    // 4. Host -> client RGBA8 image sync with zero echo.
    let expected_image = ClipboardImage {
        width: 2,
        height: 2,
        data: vec![0x5A; 16],
    };
    host_clip.set_image(expected_image.clone());
    tokio::time::timeout(Duration::from_secs(2), async {
        while client_clip.get_image().as_ref() != Some(&expected_image) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for host -> client clipboard RGBA8 image sync");
    assert_eq!(client_clip.get_image(), Some(expected_image));
    assert_eq!(client_clip.write_count(), 2);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        host_clip.write_count(),
        1,
        "host -> client image update must not echo back to host"
    );

    // 5. Disconnect cleanly and confirm all bridge/pipeline tasks and host session drained.
    tokio::time::timeout(
        Duration::from_secs(5),
        session.disconnect("clipboard test done"),
    )
    .await
    .expect("session.disconnect timed out");
    assert!(session.bridge.tasks_finished());

    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for active_session_count == 0 after disconnect");
    assert_eq!(daemon.active_session_count().await, 0);

    // 6. Connect a second session with enable_clipboard = false and fresh MemoryClipboardHandles:
    //    verify neither side syncs over 100 ms.
    let host_clip_disabled = MemoryClipboardHandle::new();
    let host_clip_disabled_factory = host_clip_disabled.clone();
    daemon.set_channel_manager_factory(move || {
        let handler =
            ClipboardChannelHandler::with_backend(Box::new(host_clip_disabled_factory.backend()))
                .with_poll_interval(Duration::from_millis(20));
        Arc::new(VirtualChannelManager::with_clipboard_handler(handler))
    });

    let client_clip_disabled = MemoryClipboardHandle::new();
    let client_handler_disabled =
        ClipboardChannelHandler::with_backend(Box::new(client_clip_disabled.backend()))
            .with_poll_interval(Duration::from_millis(20));
    let client_vcm_disabled = Arc::new(VirtualChannelManager::with_clipboard_handler(
        client_handler_disabled,
    ));

    let mut disabled_opts = trusted_options(&addr, &client, host_key);
    disabled_opts.session.enable_clipboard = false;

    let session_disabled = tokio::time::timeout(
        Duration::from_secs(5),
        connect_with_channel_manager(disabled_opts, client_vcm_disabled),
    )
    .await
    .expect("second connect timed out")
    .expect("second connect should succeed");
    assert_eq!(session_disabled.state(), SessionState::Active);

    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for active_session_count == 1 for disabled session");

    client_clip_disabled.set_text("client-disabled-text");
    host_clip_disabled.set_text("host-disabled-text");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        host_clip_disabled.get_text().as_deref(),
        Some("host-disabled-text")
    );
    assert_eq!(
        host_clip_disabled.write_count(),
        0,
        "client must not push clipboard updates when enable_clipboard is false"
    );
    assert_eq!(
        client_clip_disabled.get_text().as_deref(),
        Some("client-disabled-text")
    );
    assert_eq!(
        client_clip_disabled.write_count(),
        0,
        "client must not apply remote clipboard updates when enable_clipboard is false"
    );

    tokio::time::timeout(
        Duration::from_secs(5),
        session_disabled.disconnect("clipboard disabled test done"),
    )
    .await
    .expect("session_disabled.disconnect timed out");
    assert!(session_disabled.bridge.tasks_finished());

    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for active_session_count == 0 after second disconnect");

    let _ = shutdown_tx.send(());
    let host_result = tokio::time::timeout(Duration::from_secs(5), host_task)
        .await
        .expect("run_host timed out on shutdown")
        .expect("run_host task panicked");
    assert!(host_result.is_ok());
    assert_eq!(daemon.active_session_count().await, 0);

    let _ = std::fs::remove_dir_all(&config_dir);
}

#[tokio::test]
async fn test_real_host_restart_auto_reconnect_resumes_video() {
    let config_dir =
        std::env::temp_dir().join(format!("perigee-loopback-reconnect-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&config_dir);

    let client = Arc::new(NodeIdentity::generate().expect("client identity"));
    TrustedKeys::load(config_dir.join(TRUSTED_CLIENTS_FILE_NAME))
        .expect("load trust file")
        .add(client.public_key(), "loopback-reconnect-client")
        .expect("trust the loopback client");

    // 1. Boot first real host instance on an ephemeral loopback address.
    let host_opts_1 = HostOptions {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        config_dir: Some(config_dir.clone()),
        media: MediaMode::StandIn,
        ..Default::default()
    };
    let (daemon1, listener1) = bind_host(&host_opts_1).expect("first bind_host should succeed");
    let addr = listener1
        .local_addr()
        .expect("listener1.local_addr should succeed");
    let host_key = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))
        .expect("host identity")
        .public_key();

    let (shutdown1_tx, shutdown1_rx) = oneshot::channel::<()>();
    let daemon1_for_host = daemon1.clone();
    let host_task1 = tokio::spawn(async move {
        run_host(daemon1_for_host, listener1, async {
            let _ = shutdown1_rx.await;
        })
        .await
    });

    // 2. Connect initial client session and verify RawBgra video frame receipt.
    let opts = trusted_options(&addr, &client, host_key);
    let mut session1 = tokio::time::timeout(
        Duration::from_secs(5),
        connect_with_channel_manager(
            opts.clone(),
            Arc::new(VirtualChannelManager::new_in_memory()),
        ),
    )
    .await
    .expect("initial connect timed out")
    .expect("initial connect should succeed");
    assert_eq!(session1.state(), SessionState::Active);

    let mut video_rx1 = session1
        .take_video_rx()
        .expect("initial video_rx should be available");
    let frame1 = tokio::time::timeout(Duration::from_secs(5), video_rx1.recv())
        .await
        .expect("timed out waiting for initial RawBgra frame")
        .expect("initial video_rx closed before yielding a frame");
    frame1
        .validate()
        .expect("initial StandIn+Raw frame must be a valid BGRA8 buffer");
    assert_eq!(frame1.format, PixelFormat::Bgra8);
    assert_eq!(frame1.width, perigee_host::STANDIN_FRAME_WIDTH);
    assert_eq!(frame1.height, perigee_host::STANDIN_FRAME_HEIGHT);

    // 3. Shut down first host instance and observe Terminated on session1.state_rx.
    let _ = shutdown1_tx.send(());

    let terminated_reason = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let SessionState::Terminated { reason } =
                session1.state_rx.borrow_and_update().clone()
            {
                return reason;
            }
            if session1.state_rx.changed().await.is_err() {
                return String::from("session state channel closed");
            }
        }
    })
    .await
    .expect("timed out waiting for session1 to transition to Terminated");

    let host1_result = tokio::time::timeout(Duration::from_secs(5), host_task1)
        .await
        .expect("first run_host timed out on shutdown")
        .expect("first run_host task panicked");
    assert!(host1_result.is_ok());
    assert_eq!(daemon1.active_session_count().await, 0);

    tokio::time::timeout(
        Duration::from_secs(5),
        session1.disconnect("host restarted"),
    )
    .await
    .expect("session1 disconnect timed out");
    assert!(session1.bridge.tasks_finished());

    // 4. Start connect_with_reconnect_using while addr is still unbound/down and wait for
    // attempt >= 2 to prove attempt 1 failed and backoff retried across real host downtime.
    let mut reconnect_opts = opts;
    reconnect_opts.handshake_timeout = Duration::from_millis(250);
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let (status_tx, mut status_rx) = watch::channel(SessionState::Terminated {
        reason: terminated_reason.clone(),
    });
    let policy = ReconnectPolicy {
        initial_backoff: Duration::from_millis(50),
        max_backoff: Duration::from_millis(150),
        max_attempts: Some(15),
    };
    let reconnect_reason = terminated_reason.clone();
    let reconnect_task = tokio::spawn(async move {
        connect_with_reconnect_using(
            reconnect_opts,
            policy,
            reconnect_reason,
            cancel_rx,
            Some(&status_tx),
            || Arc::new(VirtualChannelManager::new_in_memory()),
        )
        .await
    });

    let max_reconnect_attempt = tokio::time::timeout(Duration::from_secs(5), async {
        let mut max_attempt = 0u32;
        loop {
            if let SessionState::Reconnecting { attempt, .. } =
                status_rx.borrow_and_update().clone()
            {
                max_attempt = max_attempt.max(attempt);
                if max_attempt >= 2 {
                    return max_attempt;
                }
            }
            if status_rx.changed().await.is_err() {
                return max_attempt;
            }
        }
    })
    .await
    .expect("timed out waiting for reconnect attempt >= 2 while host port was unbound");
    assert!(
        max_reconnect_attempt >= 2,
        "expected SessionState::Reconnecting attempt >= 2 while host was down, got {max_reconnect_attempt}"
    );

    // 5. Bind and spawn the second host instance on the exact same SocketAddr with the same NodeIdentity.
    let host_opts_2 = HostOptions {
        bind_addr: addr,
        config_dir: Some(config_dir.clone()),
        media: MediaMode::StandIn,
        ..Default::default()
    };
    let (daemon2, listener2) = bind_host(&host_opts_2).expect("second bind_host should succeed");
    assert_eq!(
        listener2
            .local_addr()
            .expect("listener2.local_addr should succeed"),
        addr
    );
    let (shutdown2_tx, shutdown2_rx) = oneshot::channel::<()>();
    let daemon2_for_host = daemon2.clone();
    let host_task2 = tokio::spawn(async move {
        run_host(daemon2_for_host, listener2, async {
            let _ = shutdown2_rx.await;
        })
        .await
    });

    let mut session2 = tokio::time::timeout(Duration::from_secs(10), reconnect_task)
        .await
        .expect("reconnect timed out")
        .expect("reconnect task panicked")
        .expect("reconnect should succeed after host restart");
    assert_eq!(session2.state(), SessionState::Active);
    assert_eq!(session2.peer_node_key(), Some(host_key));

    let mut video_rx2 = session2
        .take_video_rx()
        .expect("reconnected video_rx should be available");
    let frame2 = tokio::time::timeout(Duration::from_secs(5), video_rx2.recv())
        .await
        .expect("timed out waiting for resumed RawBgra frame")
        .expect("reconnected video_rx closed before yielding a frame");
    frame2
        .validate()
        .expect("resumed StandIn+Raw frame must be a valid BGRA8 buffer");
    assert_eq!(frame2.format, PixelFormat::Bgra8);
    assert_eq!(frame2.width, perigee_host::STANDIN_FRAME_WIDTH);
    assert_eq!(frame2.height, perigee_host::STANDIN_FRAME_HEIGHT);

    // 6. Clean teardown with zero hung tasks.
    tokio::time::timeout(
        Duration::from_secs(5),
        session2.disconnect("reconnect test done"),
    )
    .await
    .expect("session2 disconnect timed out");
    assert!(session2.bridge.tasks_finished());

    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon2.active_session_count().await != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for daemon2 active_session_count == 0");

    let _ = shutdown2_tx.send(());
    let host2_result = tokio::time::timeout(Duration::from_secs(5), host_task2)
        .await
        .expect("second run_host timed out on shutdown")
        .expect("second run_host task panicked");
    assert!(host2_result.is_ok());
    assert_eq!(daemon2.active_session_count().await, 0);

    let _ = std::fs::remove_dir_all(&config_dir);
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_real_host_and_client_h264_roundtrip() {
    let config_dir =
        std::env::temp_dir().join(format!("perigee-loopback-h264-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&config_dir);
    let client = Arc::new(NodeIdentity::generate().expect("client identity"));
    TrustedKeys::load(config_dir.join(TRUSTED_CLIENTS_FILE_NAME))
        .expect("load trust file")
        .add(client.public_key(), "loopback-h264-client")
        .expect("trust the loopback client");

    let host_opts = HostOptions {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        config_dir: Some(config_dir.clone()),
        media: MediaMode::StandIn,
        codec: HostCodec::H264,
        ..Default::default()
    };
    let (daemon, listener) = bind_host(&host_opts).expect("bind_host should succeed");
    let addr = listener
        .local_addr()
        .expect("listener.local_addr should succeed");
    let host_key = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))
        .expect("host identity")
        .public_key();

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_for_host = daemon.clone();
    let host_task = tokio::spawn(async move {
        run_host(daemon_for_host, listener, async {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let mut connect_opts = trusted_options(&addr, &client, host_key);
    connect_opts.session = SessionConfig {
        host_address: addr.to_string(),
        preferred_video_codec: VideoCodec::H264,
        ..Default::default()
    };

    let mut session = tokio::time::timeout(
        Duration::from_secs(5),
        connect_with_channel_manager(
            connect_opts,
            Arc::new(VirtualChannelManager::new_in_memory()),
        ),
    )
    .await
    .expect("connect timed out")
    .expect("connect should succeed");

    assert_eq!(session.state(), SessionState::Active);

    let mut video_rx = session
        .take_video_rx()
        .expect("video_rx should be available");

    for frame_num in 1..=2 {
        let frame = tokio::time::timeout(Duration::from_secs(10), video_rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for decoded H.264 frame {frame_num}"))
            .unwrap_or_else(|| {
                panic!("video_rx closed before yielding decoded H.264 frame {frame_num}")
            });
        frame
            .validate()
            .unwrap_or_else(|e| panic!("decoded H.264 frame {frame_num} invalid: {e}"));
        assert_eq!(frame.format, PixelFormat::Rgba8);
        assert!(frame.width > 0);
        assert!(frame.height > 0);
        assert_eq!(frame.data.len(), (frame.width * frame.height * 4) as usize);
    }

    tokio::time::timeout(Duration::from_secs(5), session.disconnect("h264 test done"))
        .await
        .expect("session.disconnect timed out");
    assert!(session.bridge.tasks_finished());

    let _ = shutdown_tx.send(());
    let host_result = tokio::time::timeout(Duration::from_secs(5), host_task)
        .await
        .expect("run_host timed out on shutdown")
        .expect("run_host task panicked");
    assert!(host_result.is_ok());
    assert_eq!(daemon.active_session_count().await, 0);

    let _ = std::fs::remove_dir_all(&config_dir);
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_host_av1_negotiates_h264_fallback_and_rejects_disjoint_client() {
    let config_dir =
        std::env::temp_dir().join(format!("perigee-loopback-negotiate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&config_dir);
    let client = Arc::new(NodeIdentity::generate().expect("client identity"));
    TrustedKeys::load(config_dir.join(TRUSTED_CLIENTS_FILE_NAME))
        .expect("load trust file")
        .add(client.public_key(), "loopback-negotiate-client")
        .expect("trust the loopback client");

    let host_opts = HostOptions {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        config_dir: Some(config_dir.clone()),
        media: MediaMode::StandIn,
        codec: HostCodec::Av1,
        ..Default::default()
    };
    let (daemon, listener) = bind_host(&host_opts).expect("bind_host should succeed");
    let addr = listener
        .local_addr()
        .expect("listener.local_addr should succeed");
    let host_key = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))
        .expect("host identity")
        .public_key();

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_for_host = daemon.clone();
    let host_task = tokio::spawn(async move {
        run_host(daemon_for_host, listener, async {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let auth = ClientAuth {
        identity: client.clone(),
        host_key,
    };
    let transport = QuicClientTransport::new(QuicTransportConfig::default());

    // 1. H.264-only client negotiates down from HostCodec::Av1 to H.264 and decodes a valid Rgba8 frame.
    let conn_h264 = tokio::time::timeout(
        Duration::from_secs(5),
        transport.connect_mtls(addr, auth.clone()),
    )
    .await
    .expect("H.264 fallback connect_mtls timed out")
    .expect("H.264 fallback connect_mtls should succeed");

    tokio::time::timeout(
        Duration::from_secs(5),
        conn_h264.send_uni_message(&WireMessage::Handshake(HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: String::from("testuser-h264-only"),
            client_name: String::from("testuser-h264-client"),
            supported_codecs: vec![VideoCodec::H264],
        })),
    )
    .await
    .expect("sending H.264-only ClientHello timed out")
    .expect("sending H.264-only ClientHello should succeed");

    let auth_resp = tokio::time::timeout(Duration::from_secs(5), conn_h264.recv_uni_message())
        .await
        .expect("receiving H.264 fallback AuthResponse timed out")
        .expect("receiving H.264 fallback AuthResponse should succeed");
    match auth_resp {
        WireMessage::Handshake(HandshakeMessage::AuthResponse { success, .. }) => {
            assert!(
                success,
                "expected AuthResponse success=true for [H264] client"
            );
        }
        other => panic!("expected AuthResponse for [H264] client, got {other:?}"),
    }

    let video_frame = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let msg = conn_h264
                .recv_uni_message()
                .await
                .expect("receiving stream message during H.264 fallback should succeed");
            if let WireMessage::Video(frame) = msg {
                return frame;
            }
        }
    })
    .await
    .expect("timed out waiting for negotiated H.264 VideoFrameMessage");

    assert_eq!(video_frame.codec, VideoCodec::H264);

    let mut decoder = ClientVideoDecoder::new();
    let decoded = decoder
        .decode(&video_frame)
        .expect("ClientVideoDecoder should decode negotiated H.264 frame");
    decoded
        .validate()
        .expect("decoded negotiated H.264 surface must be valid");
    assert_eq!(decoded.format, PixelFormat::Rgba8);
    assert!(decoded.width > 0);
    assert!(decoded.height > 0);
    assert_eq!(
        decoded.data.len(),
        (decoded.width * decoded.height * 4) as usize
    );

    conn_h264
        .connection
        .close(0u32.into(), b"h264 fallback verified");
    drop(conn_h264);

    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for H.264 fallback session to drain");

    // 2. Disjoint [RawBgra] client is rejected cleanly with AuthResponse { success: false }.
    let conn_raw = tokio::time::timeout(Duration::from_secs(5), transport.connect_mtls(addr, auth))
        .await
        .expect("disjoint codec connect_mtls timed out")
        .expect("disjoint codec connect_mtls should succeed");

    tokio::time::timeout(
        Duration::from_secs(5),
        conn_raw.send_uni_message(&WireMessage::Handshake(HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: String::from("testuser-raw-only"),
            client_name: String::from("testuser-raw-client"),
            supported_codecs: vec![VideoCodec::RawBgra],
        })),
    )
    .await
    .expect("sending RawBgra-only ClientHello timed out")
    .expect("sending RawBgra-only ClientHello should succeed");

    let reject_resp = tokio::time::timeout(Duration::from_secs(5), conn_raw.recv_uni_message())
        .await
        .expect("receiving disjoint-codec AuthResponse timed out")
        .expect("receiving disjoint-codec AuthResponse should succeed");
    match reject_resp {
        WireMessage::Handshake(HandshakeMessage::AuthResponse {
            success,
            session_token,
            error_message,
        }) => {
            assert!(
                !success,
                "expected AuthResponse success=false for disjoint [RawBgra] client"
            );
            assert!(
                session_token.is_none(),
                "rejected AuthResponse must not issue a session_token"
            );
            assert!(
                error_message.is_some(),
                "rejected AuthResponse must include an error_message"
            );
        }
        other => panic!("expected AuthResponse rejection for [RawBgra] client, got {other:?}"),
    }

    conn_raw
        .connection
        .close(0u32.into(), b"disjoint codec rejection verified");
    drop(conn_raw);

    let _ = shutdown_tx.send(());
    let host_result = tokio::time::timeout(Duration::from_secs(5), host_task)
        .await
        .expect("run_host timed out on shutdown")
        .expect("run_host task panicked");
    assert!(host_result.is_ok());
    assert_eq!(daemon.active_session_count().await, 0);

    let _ = std::fs::remove_dir_all(&config_dir);
}

#[tokio::test]
async fn test_loopback_topology_layout_and_dynamic_resize() {
    let config_dir = std::env::temp_dir().join(format!(
        "perigee-loopback-topology-resize-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&config_dir);
    let client = Arc::new(NodeIdentity::generate().expect("client identity"));
    TrustedKeys::load(config_dir.join(TRUSTED_CLIENTS_FILE_NAME))
        .expect("load trust file")
        .add(client.public_key(), "loopback-topology-client")
        .expect("trust the loopback client");

    let host_opts = HostOptions {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        config_dir: Some(config_dir.clone()),
        media: MediaMode::StandIn,
        ..Default::default()
    };
    let (daemon, listener) = bind_host(&host_opts).expect("bind_host should succeed");
    let addr = listener
        .local_addr()
        .expect("listener.local_addr should succeed");
    let host_key = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))
        .expect("host identity")
        .public_key();

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_for_host = daemon.clone();
    let host_task = tokio::spawn(async move {
        run_host(daemon_for_host, listener, async {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let mut connect_opts = trusted_options(&addr, &client, host_key);
    connect_opts.session.enable_clipboard = false;
    let mut session = tokio::time::timeout(
        Duration::from_secs(5),
        perigee_client::connect(connect_opts),
    )
    .await
    .expect("connect timed out")
    .expect("connect should succeed");

    assert_eq!(session.state(), SessionState::Active);
    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for active_session_count == 1");

    let mut topology_rx = session.subscribe_topology();
    let mut video_rx = session
        .take_video_rx()
        .expect("video_rx should be available");

    // 1. Verify initial DisplayLayout (320x180 stand-in).
    let initial_monitors = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let monitors = topology_rx.borrow_and_update().clone();
            if !monitors.is_empty() {
                return monitors;
            }
            topology_rx
                .changed()
                .await
                .expect("topology watch closed before initial DisplayLayout");
        }
    })
    .await
    .expect("timed out waiting for initial DisplayLayout");
    assert_eq!(initial_monitors.len(), 1);
    assert_eq!(initial_monitors[0].monitor_id, 1);
    assert_eq!(initial_monitors[0].width, perigee_host::STANDIN_FRAME_WIDTH);
    assert_eq!(
        initial_monitors[0].height,
        perigee_host::STANDIN_FRAME_HEIGHT
    );

    // 2. Send ResizeRequest(1, 640, 480, 1.5) and verify updated DisplayLayout.
    tokio::time::timeout(
        Duration::from_secs(5),
        session.send_resize_request(1, 640, 480, 1.5),
    )
    .await
    .expect("send_resize_request timed out")
    .expect("send_resize_request should succeed");

    let resized_monitors = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let monitors = topology_rx.borrow_and_update().clone();
            if monitors.len() == 1
                && monitors[0].monitor_id == 1
                && monitors[0].width == 640
                && monitors[0].height == 480
                && (monitors[0].scale_factor - 1.5).abs() < f32::EPSILON
            {
                return monitors;
            }
            topology_rx
                .changed()
                .await
                .expect("topology watch closed before resized DisplayLayout");
        }
    })
    .await
    .expect("timed out waiting for updated DisplayLayout (640x480 @ 1.5)");
    assert_eq!(resized_monitors[0].width, 640);
    assert_eq!(resized_monitors[0].height, 480);
    assert!((resized_monitors[0].scale_factor - 1.5).abs() < f32::EPSILON);

    // 3. Verify decoded video frames arrive at the new 640x480 geometry.
    let resized_frame = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = video_rx
                .recv()
                .await
                .expect("video_rx closed before delivering resized 640x480 frame");
            frame
                .validate()
                .expect("decoded frame surface must remain valid across resize");
            if frame.width == 640 && frame.height == 480 {
                return frame;
            }
        }
    })
    .await
    .expect("timed out waiting for decoded 640x480 frame after ResizeRequest");
    assert_eq!(resized_frame.width, 640);
    assert_eq!(resized_frame.height, 480);
    assert_eq!(resized_frame.data.len(), (640 * 480 * 4) as usize);

    // 4. Clean disconnect and host teardown.
    tokio::time::timeout(
        Duration::from_secs(5),
        session.disconnect("topology resize test done"),
    )
    .await
    .expect("session.disconnect timed out");
    assert!(session.bridge.tasks_finished());

    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for active_session_count == 0 after disconnect");
    assert_eq!(daemon.active_session_count().await, 0);

    let _ = shutdown_tx.send(());
    let host_result = tokio::time::timeout(Duration::from_secs(5), host_task)
        .await
        .expect("run_host timed out on shutdown")
        .expect("run_host task panicked");
    assert!(host_result.is_ok());
    assert_eq!(daemon.active_session_count().await, 0);

    let _ = std::fs::remove_dir_all(&config_dir);
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_real_host_and_client_h264_sustained_and_resize_roundtrip() {
    let config_dir = std::env::temp_dir().join(format!(
        "perigee-loopback-h264-resize-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&config_dir);
    let client = Arc::new(NodeIdentity::generate().expect("client identity"));
    TrustedKeys::load(config_dir.join(TRUSTED_CLIENTS_FILE_NAME))
        .expect("load trust file")
        .add(client.public_key(), "loopback-h264-resize-client")
        .expect("trust the loopback client");

    let host_opts = HostOptions {
        bind_addr: "127.0.0.1:0".parse().expect("valid loopback addr"),
        config_dir: Some(config_dir.clone()),
        media: MediaMode::StandIn,
        codec: HostCodec::H264,
        ..Default::default()
    };
    let (daemon, listener) = bind_host(&host_opts).expect("bind_host should succeed");
    let addr = listener
        .local_addr()
        .expect("listener.local_addr should succeed");
    let host_key = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))
        .expect("host identity")
        .public_key();

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_for_host = daemon.clone();
    let host_task = tokio::spawn(async move {
        run_host(daemon_for_host, listener, async {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let mut connect_opts = trusted_options(&addr, &client, host_key);
    connect_opts.session = SessionConfig {
        host_address: addr.to_string(),
        preferred_video_codec: VideoCodec::H264,
        enable_clipboard: false,
        ..Default::default()
    };

    let mut session = tokio::time::timeout(
        Duration::from_secs(5),
        connect_with_channel_manager(
            connect_opts,
            Arc::new(VirtualChannelManager::new_in_memory()),
        ),
    )
    .await
    .expect("connect timed out")
    .expect("connect should succeed");

    assert_eq!(session.state(), SessionState::Active);

    let mut video_rx = session
        .take_video_rx()
        .expect("video_rx should be available");

    // 1. Verify >= 5 sustained initial 320x180 H.264 decoded Rgba8 frames arrive.
    let mut initial_frames = 0usize;
    tokio::time::timeout(Duration::from_secs(15), async {
        while initial_frames < 5 {
            let frame = video_rx
                .recv()
                .await
                .expect("video_rx closed before delivering 5 initial H.264 frames");
            frame
                .validate()
                .expect("initial decoded H.264 frame must be valid");
            assert_eq!(frame.format, PixelFormat::Rgba8);
            assert_eq!(frame.width, perigee_host::STANDIN_FRAME_WIDTH);
            assert_eq!(frame.height, perigee_host::STANDIN_FRAME_HEIGHT);
            assert_eq!(
                frame.data.len(),
                (perigee_host::STANDIN_FRAME_WIDTH * perigee_host::STANDIN_FRAME_HEIGHT * 4)
                    as usize
            );
            initial_frames += 1;
        }
    })
    .await
    .expect("timed out waiting for 5 initial 320x180 H.264 frames");
    assert!(initial_frames >= 5);

    // 2. Request dynamic resize to 640x360 and verify >= 5 post-resize H.264 decoded frames arrive.
    tokio::time::timeout(
        Duration::from_secs(5),
        session.send_resize_request(1, 640, 360, 1.0),
    )
    .await
    .expect("send_resize_request timed out")
    .expect("send_resize_request should succeed");

    let mut resized_frames = 0usize;
    tokio::time::timeout(Duration::from_secs(15), async {
        while resized_frames < 5 {
            let frame = video_rx
                .recv()
                .await
                .expect("video_rx closed before delivering 5 resized H.264 frames");
            frame
                .validate()
                .expect("post-resize decoded H.264 frame must be valid");
            assert_eq!(frame.format, PixelFormat::Rgba8);
            if frame.width == 640 && frame.height == 360 {
                assert_eq!(frame.data.len(), (640 * 360 * 4) as usize);
                resized_frames += 1;
            }
        }
    })
    .await
    .expect("timed out waiting for 5 post-resize 640x360 H.264 frames");
    assert!(resized_frames >= 5);

    // 3. Clean disconnect and zero leaked sessions.
    tokio::time::timeout(
        Duration::from_secs(5),
        session.disconnect("h264 sustained resize test done"),
    )
    .await
    .expect("session.disconnect timed out");
    assert!(session.bridge.tasks_finished());

    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon.active_session_count().await != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for active_session_count == 0 after disconnect");
    assert_eq!(daemon.active_session_count().await, 0);

    let _ = shutdown_tx.send(());
    let host_result = tokio::time::timeout(Duration::from_secs(5), host_task)
        .await
        .expect("run_host timed out on shutdown")
        .expect("run_host task panicked");
    assert!(host_result.is_ok());
    assert_eq!(daemon.active_session_count().await, 0);

    let _ = std::fs::remove_dir_all(&config_dir);
}
