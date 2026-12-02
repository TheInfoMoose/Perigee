//! Windows Service Control Manager (SCM) integration with console fallback.
//!
//! When `perigee-host.exe` is started by Windows SCM as the `PerigeeHost` service,
//! [`try_run_windows_service`] runs the `StartServiceCtrlDispatcherW` /
//! `RegisterServiceCtrlHandlerExW` / `SetServiceStatus` lifecycle handshake around
//! [`crate::bind_host`] and [`crate::run_host`]. When launched interactively from a
//! console (`ERROR_FAILED_SERVICE_CONTROLLER_CONNECT`, code 1063) or on non-Windows
//! platforms, it returns [`ServiceRunOutcome::RunAsConsole`] so the caller proceeds
//! with standard foreground execution.

use std::future::Future;

use anyhow::{Result, bail};

/// Registered Windows service name matching `packaging/windows/perigee.wxs`.
pub const WINDOWS_SERVICE_NAME: &str = "PerigeeHost";

/// Win32 error returned by `StartServiceCtrlDispatcherW` when the process was not
/// started by the Windows Service Control Manager (i.e. interactive console launch).
pub const ERROR_FAILED_SERVICE_CONTROLLER_CONNECT: u32 = 1063;

/// Win32 `SERVICE_CONTROL_STOP` control code.
pub const SERVICE_CONTROL_STOP_CODE: u32 = 1;

/// Win32 `SERVICE_CONTROL_INTERROGATE` control code.
pub const SERVICE_CONTROL_INTERROGATE_CODE: u32 = 4;

/// Win32 `SERVICE_CONTROL_SHUTDOWN` control code.
pub const SERVICE_CONTROL_SHUTDOWN_CODE: u32 = 5;

/// Result of attempting to hand off execution to the Windows Service Control Manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceRunOutcome {
    /// Execution was driven to completion by Windows SCM.
    HandledByScm,
    /// Process was not started by SCM (or is running on a non-Windows OS); run in console mode.
    RunAsConsole,
}

/// Platform-independent service lifecycle state transitions reported to SCM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceLifecycleState {
    StartPending,
    Running,
    StopPending,
    Stopped { exit_code: u32 },
}

/// Action to take in response to an incoming SCM control code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceControlAction {
    Stop,
    Ignore,
}

/// Result of applying a [`ServiceLifecycleState`] transition to [`ScmStatusTracker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScmStatusTransition {
    /// Lifecycle state to report to Windows SCM.
    pub state: ServiceLifecycleState,
    /// Monotonic checkpoint for pending states, or `0` for `Running` / `Stopped`.
    pub checkpoint: u32,
}

/// Platform-independent state tracker for Windows SCM status reporting.
///
/// Once [`ServiceLifecycleState::Stopped`] has been reported, every subsequent
/// transition (including a racing `StopPending` from the control handler) is
/// suppressed. Once [`ServiceLifecycleState::StopPending`] has been reported,
/// backward `StartPending` / `Running` transitions and duplicate `StopPending`
/// reports are suppressed until the terminal `Stopped` transition.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScmStatusTracker {
    checkpoint: u32,
    stop_pending_reported: bool,
    stopped_reported: bool,
}

impl ScmStatusTracker {
    /// Creates a new tracker with zeroed checkpoint and no states reported yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates whether `state` should be reported to SCM and returns the
    /// transition (including its checkpoint) if so, or `None` if suppressed.
    pub fn transition(&mut self, state: ServiceLifecycleState) -> Option<ScmStatusTransition> {
        if self.stopped_reported {
            return None;
        }

        match state {
            ServiceLifecycleState::StartPending => {
                if self.stop_pending_reported {
                    return None;
                }
                self.checkpoint = self.checkpoint.saturating_add(1);
                Some(ScmStatusTransition {
                    state,
                    checkpoint: self.checkpoint,
                })
            }
            ServiceLifecycleState::Running => {
                if self.stop_pending_reported {
                    return None;
                }
                Some(ScmStatusTransition {
                    state,
                    checkpoint: 0,
                })
            }
            ServiceLifecycleState::StopPending => {
                if self.stop_pending_reported {
                    return None;
                }
                self.stop_pending_reported = true;
                self.checkpoint = self.checkpoint.saturating_add(1);
                Some(ScmStatusTransition {
                    state,
                    checkpoint: self.checkpoint,
                })
            }
            ServiceLifecycleState::Stopped { exit_code } => {
                self.stopped_reported = true;
                self.stop_pending_reported = true;
                Some(ScmStatusTransition {
                    state: ServiceLifecycleState::Stopped { exit_code },
                    checkpoint: 0,
                })
            }
        }
    }
}

/// Classifies a Win32 error code returned by `StartServiceCtrlDispatcherW`.
///
/// Returns `Ok(ServiceRunOutcome::RunAsConsole)` for
/// [`ERROR_FAILED_SERVICE_CONTROLLER_CONNECT`] (`1063`), and an error including the
/// numeric code for all other Win32 errors.
pub fn classify_dispatcher_error(win32_code: u32) -> Result<ServiceRunOutcome> {
    if win32_code == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT {
        Ok(ServiceRunOutcome::RunAsConsole)
    } else {
        bail!("StartServiceCtrlDispatcherW failed with Win32 error {win32_code}")
    }
}

/// Classifies an SCM service control code into a lifecycle action.
pub fn classify_service_control(control_code: u32) -> ServiceControlAction {
    match control_code {
        SERVICE_CONTROL_STOP_CODE | SERVICE_CONTROL_SHUTDOWN_CODE => ServiceControlAction::Stop,
        _ => ServiceControlAction::Ignore,
    }
}

/// Drives the service lifecycle state machine around `bind` and `run`, invoking
/// `report_state` for every SCM state transition.
///
/// While `run` is executing, `shutdown_rx` is observed concurrently so that
/// [`ServiceLifecycleState::StopPending`] is reported immediately upon receiving
/// a stop signal—before `run` finishes teardown—and at most once.
pub async fn run_service_lifecycle<B, R, Fut, S, T>(
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    mut report_state: S,
    bind: B,
    run: R,
) -> Result<()>
where
    S: FnMut(ServiceLifecycleState),
    B: FnOnce() -> Result<T>,
    R: FnOnce(T) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    report_state(ServiceLifecycleState::StartPending);

    let bound = match bind() {
        Ok(bound) => bound,
        Err(err) => {
            report_state(ServiceLifecycleState::Stopped { exit_code: 1 });
            return Err(err);
        }
    };

    report_state(ServiceLifecycleState::Running);

    let run_fut = run(bound);
    tokio::pin!(run_fut);

    let mut stop_pending_reported = false;
    if *shutdown_rx.borrow() {
        report_state(ServiceLifecycleState::StopPending);
        stop_pending_reported = true;
    }

    let res = loop {
        tokio::select! {
            biased;
            stop_res = shutdown_rx.wait_for(|&stopped| stopped), if !stop_pending_reported => {
                if stop_res.is_ok() {
                    report_state(ServiceLifecycleState::StopPending);
                }
                stop_pending_reported = true;
            }
            res = &mut run_fut => break res,
        }
    };

    report_state(ServiceLifecycleState::Stopped {
        exit_code: if res.is_ok() { 0 } else { 1 },
    });

    res
}

/// Attempts to connect to the Windows Service Control Manager and run the host daemon
/// as the `PerigeeHost` service.
///
/// On non-Windows platforms, or when started interactively from a Windows console,
/// returns `Ok(ServiceRunOutcome::RunAsConsole)`.
#[cfg(not(target_os = "windows"))]
pub fn try_run_windows_service(
    _opts: crate::HostOptions,
    _rt_handle: tokio::runtime::Handle,
) -> Result<ServiceRunOutcome> {
    Ok(ServiceRunOutcome::RunAsConsole)
}

#[cfg(target_os = "windows")]
mod win_scm {
    use std::ffi::c_void;
    use std::sync::Mutex;

    use anyhow::{Result, anyhow};
    use tokio::sync::watch;
    use tracing::{error, warn};
    use windows::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, NO_ERROR};
    use windows::Win32::System::Services::{
        RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
        SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE,
        SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
        SetServiceStatus, StartServiceCtrlDispatcherW,
    };
    use windows::core::{PCWSTR, PWSTR};

    use super::{
        SERVICE_CONTROL_INTERROGATE_CODE, ScmStatusTracker, ServiceControlAction,
        ServiceLifecycleState, ServiceRunOutcome, WINDOWS_SERVICE_NAME, classify_dispatcher_error,
        classify_service_control, run_service_lifecycle,
    };

    struct ServiceRunContext {
        opts: crate::HostOptions,
        rt_handle: tokio::runtime::Handle,
    }

    struct ScmStatusState {
        handle: SERVICE_STATUS_HANDLE,
        tracker: ScmStatusTracker,
    }

    // SAFETY: `SERVICE_STATUS_HANDLE` is an opaque Win32 SCM handle that Windows
    // permits calling `SetServiceStatus` with from both `service_main` and
    // `service_control_handler` while the service is active. All accesses are
    // serialized by `SCM_STATUS_STATE` and cleared before `service_main` returns.
    unsafe impl Send for ScmStatusState {}

    struct ServiceStateCleanup;

    impl Drop for ServiceStateCleanup {
        fn drop(&mut self) {
            if let Ok(mut guard) = SCM_STATUS_STATE.lock() {
                *guard = None;
            }
            if let Ok(mut guard) = SHUTDOWN_TX.lock() {
                *guard = None;
            }
        }
    }

    static SERVICE_CONTEXT: Mutex<Option<ServiceRunContext>> = Mutex::new(None);
    static SERVICE_RESULT: Mutex<Option<Result<()>>> = Mutex::new(None);
    static SHUTDOWN_TX: Mutex<Option<watch::Sender<bool>>> = Mutex::new(None);
    static SCM_STATUS_STATE: Mutex<Option<ScmStatusState>> = Mutex::new(None);

    fn win32_code_from_error(err: &windows::core::Error) -> u32 {
        let raw_hresult = err.code().0 as u32;
        if (raw_hresult & 0xFFFF_0000) == 0x8007_0000 {
            raw_hresult & 0xFFFF
        } else {
            raw_hresult
        }
    }

    fn report_scm_status(state: ServiceLifecycleState) {
        let Ok(mut guard) = SCM_STATUS_STATE.lock() else {
            return;
        };
        let Some(scm) = guard.as_mut() else {
            return;
        };
        let Some(transition) = scm.tracker.transition(state) else {
            return;
        };
        let handle = scm.handle;

        let (current_state, controls_accepted, win32_exit_code, wait_hint) = match transition.state
        {
            ServiceLifecycleState::StartPending => (SERVICE_START_PENDING, 0, NO_ERROR.0, 5_000),
            ServiceLifecycleState::Running => (
                SERVICE_RUNNING,
                SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
                NO_ERROR.0,
                0,
            ),
            ServiceLifecycleState::StopPending => (SERVICE_STOP_PENDING, 0, NO_ERROR.0, 5_000),
            ServiceLifecycleState::Stopped { exit_code } => (SERVICE_STOPPED, 0, exit_code, 0),
        };

        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: current_state,
            dwControlsAccepted: controls_accepted,
            dwWin32ExitCode: win32_exit_code,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: transition.checkpoint,
            dwWaitHint: wait_hint,
        };

        // SAFETY: `handle` was obtained from `RegisterServiceCtrlHandlerExW`
        // for this active service instance (cleared on `Stopped` or before
        // `service_main` returns), and `status` is a valid initialized struct
        // on the stack for the duration of the FFI call.
        if let Err(err) = unsafe { SetServiceStatus(handle, &status) } {
            warn!(error = %err, state = ?transition.state, "SetServiceStatus failed");
        }

        if matches!(transition.state, ServiceLifecycleState::Stopped { .. }) {
            *guard = None;
        }
    }

    unsafe extern "system" fn service_control_handler(
        control: u32,
        _event_type: u32,
        _event_data: *mut c_void,
        _context: *mut c_void,
    ) -> u32 {
        match classify_service_control(control) {
            ServiceControlAction::Stop => {
                report_scm_status(ServiceLifecycleState::StopPending);
                if let Ok(guard) = SHUTDOWN_TX.lock()
                    && let Some(tx) = guard.as_ref()
                {
                    let _ = tx.send(true);
                }
                NO_ERROR.0
            }
            ServiceControlAction::Ignore => {
                if control == SERVICE_CONTROL_INTERROGATE_CODE {
                    NO_ERROR.0
                } else {
                    ERROR_CALL_NOT_IMPLEMENTED.0
                }
            }
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
        let Some(ctx) = SERVICE_CONTEXT.lock().ok().and_then(|mut g| g.take()) else {
            error!("Windows SCM invoked service_main without a registered ServiceRunContext");
            return;
        };

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        if let Ok(mut guard) = SHUTDOWN_TX.lock() {
            *guard = Some(shutdown_tx);
        }
        let _cleanup = ServiceStateCleanup;

        let service_name_wide: Vec<u16> = WINDOWS_SERVICE_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `service_name_wide` is a valid NUL-terminated UTF-16 buffer for the
        // duration of this call, and `service_control_handler` matches the exact
        // `LPHANDLER_FUNCTION_EX` calling convention and signature.
        let status_handle = match unsafe {
            RegisterServiceCtrlHandlerExW(
                PCWSTR(service_name_wide.as_ptr()),
                Some(service_control_handler),
                None,
            )
        } {
            Ok(handle) => handle,
            Err(err) => {
                error!(error = %err, "RegisterServiceCtrlHandlerExW failed");
                if let Ok(mut slot) = SERVICE_RESULT.lock() {
                    *slot = Some(Err(anyhow!("RegisterServiceCtrlHandlerExW failed: {err}")));
                }
                return;
            }
        };

        if let Ok(mut guard) = SCM_STATUS_STATE.lock() {
            *guard = Some(ScmStatusState {
                handle: status_handle,
                tracker: ScmStatusTracker::new(),
            });
        }

        let mut host_shutdown_rx = shutdown_rx.clone();
        let shutdown_fut = async move {
            if *host_shutdown_rx.borrow() {
                return;
            }
            let _ = host_shutdown_rx.wait_for(|&stopped| stopped).await;
        };

        let opts = ctx.opts;
        let res = ctx.rt_handle.block_on(run_service_lifecycle(
            shutdown_rx,
            report_scm_status,
            || crate::bind_host(&opts),
            |(daemon, listener)| crate::run_host(daemon, listener, shutdown_fut),
        ));

        if let Ok(mut slot) = SERVICE_RESULT.lock() {
            *slot = Some(res);
        }
    }

    pub fn try_run(
        opts: crate::HostOptions,
        rt_handle: tokio::runtime::Handle,
    ) -> Result<ServiceRunOutcome> {
        {
            let mut ctx_guard = SERVICE_CONTEXT
                .lock()
                .map_err(|_| anyhow!("Windows service context mutex poisoned"))?;
            *ctx_guard = Some(ServiceRunContext { opts, rt_handle });
        }
        if let Ok(mut res_guard) = SERVICE_RESULT.lock() {
            *res_guard = None;
        }

        let mut service_name_wide: Vec<u16> = WINDOWS_SERVICE_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let service_table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: PWSTR(service_name_wide.as_mut_ptr()),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW {
                lpServiceName: PWSTR::null(),
                lpServiceProc: None,
            },
        ];

        // SAFETY: `service_table` is a valid, NUL-terminated two-entry
        // `SERVICE_TABLE_ENTRYW` array whose first entry points to a valid
        // NUL-terminated UTF-16 service name buffer (`service_name_wide`) that
        // remains alive until `StartServiceCtrlDispatcherW` returns, and
        // `service_main` matches the `LPSERVICE_MAIN_FUNCTIONW` ABI.
        let dispatch_res = unsafe { StartServiceCtrlDispatcherW(service_table.as_ptr()) };

        match dispatch_res {
            Ok(()) => {
                if let Ok(mut res_guard) = SERVICE_RESULT.lock()
                    && let Some(res) = res_guard.take()
                {
                    res?;
                }
                Ok(ServiceRunOutcome::HandledByScm)
            }
            Err(err) => {
                if let Ok(mut ctx_guard) = SERVICE_CONTEXT.lock() {
                    *ctx_guard = None;
                }
                let win32_code = win32_code_from_error(&err);
                classify_dispatcher_error(win32_code)
            }
        }
    }
}

/// Attempts to connect to the Windows Service Control Manager and run the host daemon
/// as the `PerigeeHost` service.
///
/// On non-Windows platforms, or when started interactively from a Windows console,
/// returns `Ok(ServiceRunOutcome::RunAsConsole)`.
#[cfg(target_os = "windows")]
pub fn try_run_windows_service(
    opts: crate::HostOptions,
    rt_handle: tokio::runtime::Handle,
) -> Result<ServiceRunOutcome> {
    win_scm::try_run(opts, rt_handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_dispatcher_error_console_fallback_vs_fatal() {
        assert_eq!(
            classify_dispatcher_error(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT)
                .expect("1063 should fall back to console"),
            ServiceRunOutcome::RunAsConsole
        );

        let err = classify_dispatcher_error(5).expect_err("error 5 should be fatal");
        assert!(
            err.to_string().contains('5'),
            "error message should include numeric Win32 code, got: {err}"
        );
    }

    #[test]
    fn test_classify_service_control_stop_shutdown_and_ignore() {
        assert_eq!(
            classify_service_control(SERVICE_CONTROL_STOP_CODE),
            ServiceControlAction::Stop
        );
        assert_eq!(
            classify_service_control(SERVICE_CONTROL_SHUTDOWN_CODE),
            ServiceControlAction::Stop
        );
        assert_eq!(
            classify_service_control(SERVICE_CONTROL_INTERROGATE_CODE),
            ServiceControlAction::Ignore
        );
        assert_eq!(classify_service_control(128), ServiceControlAction::Ignore);
    }

    #[tokio::test]
    async fn test_run_service_lifecycle_reports_states_on_clean_stop() {
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let mut run_shutdown_rx = shutdown_rx.clone();
        let mut states = Vec::new();
        let res = run_service_lifecycle(
            shutdown_rx,
            |state| states.push(state),
            || Ok("bound-host"),
            |bound| async move {
                assert_eq!(bound, "bound-host");
                let _ = shutdown_tx.send(true);
                let _ = run_shutdown_rx.wait_for(|&stopped| stopped).await;
                tokio::task::yield_now().await;
                Ok(())
            },
        )
        .await;

        assert!(res.is_ok());
        assert_eq!(
            states,
            vec![
                ServiceLifecycleState::StartPending,
                ServiceLifecycleState::Running,
                ServiceLifecycleState::StopPending,
                ServiceLifecycleState::Stopped { exit_code: 0 },
            ]
        );
    }

    #[tokio::test]
    async fn test_run_service_lifecycle_reports_stop_pending_before_teardown_finishes() {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum LifecycleEvent {
            State(ServiceLifecycleState),
            TeardownFinished,
        }

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let mut run_shutdown_rx = shutdown_rx.clone();
        let (running_tx, running_rx) = tokio::sync::oneshot::channel::<()>();
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let report_events = std::sync::Arc::clone(&events);
        let run_events = std::sync::Arc::clone(&events);

        let stopper = tokio::spawn(async move {
            let _ = running_rx.await;
            let _ = shutdown_tx.send(true);
        });

        let res = run_service_lifecycle(
            shutdown_rx,
            move |state| {
                report_events
                    .lock()
                    .expect("events mutex poisoned")
                    .push(LifecycleEvent::State(state));
            },
            || Ok("bound-host"),
            move |bound| async move {
                assert_eq!(bound, "bound-host");
                let _ = running_tx.send(());
                let _ = run_shutdown_rx.wait_for(|&stopped| stopped).await;
                tokio::task::yield_now().await;
                run_events
                    .lock()
                    .expect("events mutex poisoned")
                    .push(LifecycleEvent::TeardownFinished);
                Ok(())
            },
        )
        .await;

        stopper.await.expect("stopper task panicked");
        assert!(res.is_ok());

        let recorded = events.lock().expect("events mutex poisoned").clone();
        assert_eq!(
            recorded,
            vec![
                LifecycleEvent::State(ServiceLifecycleState::StartPending),
                LifecycleEvent::State(ServiceLifecycleState::Running),
                LifecycleEvent::State(ServiceLifecycleState::StopPending),
                LifecycleEvent::TeardownFinished,
                LifecycleEvent::State(ServiceLifecycleState::Stopped { exit_code: 0 }),
            ]
        );
    }

    #[tokio::test]
    async fn test_run_service_lifecycle_reports_stopped_nonzero_on_bind_error() {
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let mut states = Vec::new();
        let res = run_service_lifecycle(
            shutdown_rx,
            |state| states.push(state),
            || -> Result<()> { bail!("bind failed") },
            |()| async { Ok(()) },
        )
        .await;

        assert!(res.is_err());
        assert_eq!(
            states,
            vec![
                ServiceLifecycleState::StartPending,
                ServiceLifecycleState::Stopped { exit_code: 1 },
            ]
        );
    }

    #[tokio::test]
    async fn test_run_service_lifecycle_reports_stopped_nonzero_on_run_error() {
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let mut states = Vec::new();
        let res = run_service_lifecycle(
            shutdown_rx,
            |state| states.push(state),
            || Ok(()),
            |()| async { bail!("runtime failed") },
        )
        .await;

        assert!(res.is_err());
        assert_eq!(
            states,
            vec![
                ServiceLifecycleState::StartPending,
                ServiceLifecycleState::Running,
                ServiceLifecycleState::Stopped { exit_code: 1 },
            ]
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    async fn test_non_windows_try_run_returns_console_fallback() {
        let outcome = try_run_windows_service(
            crate::HostOptions::default(),
            tokio::runtime::Handle::current(),
        )
        .expect("non-Windows try_run_windows_service should succeed");
        assert_eq!(outcome, ServiceRunOutcome::RunAsConsole);
    }

    #[test]
    fn test_scm_status_tracker_blocks_stop_pending_after_stopped() {
        let mut bind_err_tracker = ScmStatusTracker::default();
        assert_eq!(
            bind_err_tracker.transition(ServiceLifecycleState::StartPending),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::StartPending,
                checkpoint: 1,
            })
        );
        assert_eq!(
            bind_err_tracker.transition(ServiceLifecycleState::Stopped { exit_code: 1 }),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::Stopped { exit_code: 1 },
                checkpoint: 0,
            })
        );
        assert_eq!(
            bind_err_tracker.transition(ServiceLifecycleState::StopPending),
            None
        );

        let mut run_err_tracker = ScmStatusTracker::default();
        assert_eq!(
            run_err_tracker.transition(ServiceLifecycleState::StartPending),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::StartPending,
                checkpoint: 1,
            })
        );
        assert_eq!(
            run_err_tracker.transition(ServiceLifecycleState::Running),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::Running,
                checkpoint: 0,
            })
        );
        assert_eq!(
            run_err_tracker.transition(ServiceLifecycleState::Stopped { exit_code: 1 }),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::Stopped { exit_code: 1 },
                checkpoint: 0,
            })
        );
        assert_eq!(
            run_err_tracker.transition(ServiceLifecycleState::StopPending),
            None
        );
        assert_eq!(
            run_err_tracker.transition(ServiceLifecycleState::Stopped { exit_code: 0 }),
            None
        );
    }

    #[test]
    fn test_scm_status_tracker_deduplicates_stop_pending_and_increments_checkpoints() {
        let mut tracker = ScmStatusTracker::default();
        assert_eq!(
            tracker.transition(ServiceLifecycleState::StartPending),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::StartPending,
                checkpoint: 1,
            })
        );
        assert_eq!(
            tracker.transition(ServiceLifecycleState::Running),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::Running,
                checkpoint: 0,
            })
        );
        assert_eq!(
            tracker.transition(ServiceLifecycleState::StopPending),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::StopPending,
                checkpoint: 2,
            })
        );
        assert_eq!(tracker.transition(ServiceLifecycleState::StopPending), None);
        assert_eq!(
            tracker.transition(ServiceLifecycleState::Stopped { exit_code: 0 }),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::Stopped { exit_code: 0 },
                checkpoint: 0,
            })
        );
        assert_eq!(tracker.transition(ServiceLifecycleState::StopPending), None);
    }

    #[test]
    fn test_scm_status_tracker_rejects_backward_transitions_after_stop_pending() {
        let mut tracker = ScmStatusTracker::default();
        assert_eq!(
            tracker.transition(ServiceLifecycleState::StartPending),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::StartPending,
                checkpoint: 1,
            })
        );
        assert_eq!(
            tracker.transition(ServiceLifecycleState::StopPending),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::StopPending,
                checkpoint: 2,
            })
        );
        assert_eq!(
            tracker.transition(ServiceLifecycleState::StartPending),
            None
        );
        assert_eq!(tracker.transition(ServiceLifecycleState::Running), None);
        assert_eq!(tracker.transition(ServiceLifecycleState::StopPending), None);
        assert_eq!(
            tracker.transition(ServiceLifecycleState::Stopped { exit_code: 0 }),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::Stopped { exit_code: 0 },
                checkpoint: 0,
            })
        );
        assert_eq!(tracker.transition(ServiceLifecycleState::Running), None);

        let mut running_tracker = ScmStatusTracker::default();
        assert_eq!(
            running_tracker.transition(ServiceLifecycleState::StartPending),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::StartPending,
                checkpoint: 1,
            })
        );
        assert_eq!(
            running_tracker.transition(ServiceLifecycleState::Running),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::Running,
                checkpoint: 0,
            })
        );
        assert_eq!(
            running_tracker.transition(ServiceLifecycleState::StopPending),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::StopPending,
                checkpoint: 2,
            })
        );
        assert_eq!(
            running_tracker.transition(ServiceLifecycleState::Running),
            None
        );
        assert_eq!(
            running_tracker.transition(ServiceLifecycleState::StartPending),
            None
        );
        assert_eq!(
            running_tracker.transition(ServiceLifecycleState::Stopped { exit_code: 1 }),
            Some(ScmStatusTransition {
                state: ServiceLifecycleState::Stopped { exit_code: 1 },
                checkpoint: 0,
            })
        );
    }
}
