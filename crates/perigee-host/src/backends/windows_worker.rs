//! Cross-platform Windows WTS Session-0 capture/input worker broker state machine and
//! Windows-specific `CreateProcessAsUserW` / `OpenInputDesktop` FFI backend.
//!
//! When `perigee-host` runs as a `LocalSystem` Windows service in Session 0, DXGI Desktop
//! Duplication and `SendInput` cannot access the interactive console desktop directly.
//! [`WindowsWorkerCapturer`] monitors the active WTS console session (`WTSGetActiveConsoleSessionId`)
//! and spawns a `capture-worker` subprocess in the active console session (`>= 1`) while keeping
//! the broker core, session state machine, Win32 command-line quoting, input forwarding, and pipe
//! lifecycle unconditionally compiled and unit-tested on Linux, macOS, and Windows.

use std::io::{BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use tracing::{debug, info, warn};

use perigee_protocol::{InputEvent, MonitorInfo, PixelFormat};

use super::worker_pipe::{
    LayoutSink, WorkerMessage, WorkerResizeRequest, read_worker_message, write_worker_input_event,
    write_worker_resize_request,
};
use super::{FrameCapturer, ResizeOutcome, validate_and_normalize_resize_request};
use crate::{CaptureBackendType, CapturedFrame, HostCodec, HostInputInjector};

/// Win32 `WTSGetActiveConsoleSessionId` sentinel indicating no physical console session is attached.
pub const WINDOWS_NO_CONSOLE_SESSION: u32 = u32::MAX;

/// How often [`WindowsWorkerCapturer`] polls the active WTS console session ID.
pub const WINDOWS_SESSION_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Maximum time to wait for a Windows capture worker to exit politely after closing its stdin pipe.
pub const WINDOWS_WORKER_EXIT_TIMEOUT: Duration = Duration::from_secs(2);

/// Maximum consecutive DXGI connect failures tolerated by a Windows `capture-worker` before
/// exiting so the Session-0 broker can respawn a fresh worker.
pub const WINDOWS_WORKER_MAX_CONNECT_RETRIES: u32 = 20;

/// Maximum interleaved non-matching stdout messages (`Frame`, `DisplayLayout`, stale `ResizeResult`)
/// drained by `WindowsWorkerCapturer::apply_resize_request` before returning `ResizeOutcome::Unsupported`.
pub const WINDOWS_WORKER_RESIZE_MAX_DRAIN_MESSAGES: usize = 128;

/// Action for synchronizing a Windows thread to the active input desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopSyncAction {
    /// Keep the thread's currently attached cached desktop handle and close the newly opened probe.
    KeepExisting,
    /// Attach the thread to the newly opened desktop handle and replace any previously cached handle.
    SwitchAndReplace,
}

/// Decides whether the calling thread can reuse its cached input desktop handle or must switch.
///
/// Returns [`DesktopSyncAction::KeepExisting`] only when both desktop names are present, non-empty,
/// and match case-insensitively.
pub fn decide_desktop_sync_action(
    current_desktop_name: Option<&str>,
    input_desktop_name: Option<&str>,
) -> DesktopSyncAction {
    match (current_desktop_name, input_desktop_name) {
        (Some(current), Some(input))
            if !current.is_empty() && !input.is_empty() && current.eq_ignore_ascii_case(input) =>
        {
            DesktopSyncAction::KeepExisting
        }
        _ => DesktopSyncAction::SwitchAndReplace,
    }
}

/// Recovery decision for a Windows `capture-worker` after a capture or connect failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsWorkerRecoveryAction {
    /// Stay alive and retry connecting within the current active console session.
    Retry,
    /// Exit immediately because the active console session moved away or detached.
    ExitSessionChanged,
    /// Exit because consecutive connect failures reached [`WINDOWS_WORKER_MAX_CONNECT_RETRIES`].
    ExitRetryLimitExceeded,
}

/// Decides whether a Windows `capture-worker` should retry or exit after a DXGI failure.
///
/// Always exits with [`WindowsWorkerRecoveryAction::ExitSessionChanged`] when the active console
/// session is Session `0`, [`WINDOWS_NO_CONSOLE_SESSION`], or no longer matches `worker_session_id`.
pub fn decide_windows_worker_recovery(
    worker_session_id: u32,
    active_console_session_id: u32,
    consecutive_connect_failures: u32,
) -> WindowsWorkerRecoveryAction {
    if active_console_session_id == 0
        || active_console_session_id == WINDOWS_NO_CONSOLE_SESSION
        || active_console_session_id != worker_session_id
    {
        return WindowsWorkerRecoveryAction::ExitSessionChanged;
    }
    if consecutive_connect_failures >= WINDOWS_WORKER_MAX_CONNECT_RETRIES {
        return WindowsWorkerRecoveryAction::ExitRetryLimitExceeded;
    }
    WindowsWorkerRecoveryAction::Retry
}

/// Action to take for the current Windows WTS console session state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsSessionDecision {
    /// Keep the currently running capture worker for the unchanged active console session.
    KeepCurrent,
    /// Tear down any previous worker and spawn a new capture worker in the given WTS session ID.
    Spawn(u32),
    /// Tear down any running worker and hold the last captured frame (no interactive session).
    HoldIdle,
}

/// Decides whether the Windows WTS broker should keep, spawn, or idle its `capture-worker`.
///
/// Never spawns a worker in Session `0` (services) or [`WINDOWS_NO_CONSOLE_SESSION`].
pub fn decide_windows_session_action(
    current_session: Option<u32>,
    active_console_session: u32,
) -> WindowsSessionDecision {
    if active_console_session == 0 || active_console_session == WINDOWS_NO_CONSOLE_SESSION {
        return WindowsSessionDecision::HoldIdle;
    }
    if current_session == Some(active_console_session) {
        return WindowsSessionDecision::KeepCurrent;
    }
    WindowsSessionDecision::Spawn(active_console_session)
}

/// Quotes a single command-line argument according to Windows `CommandLineToArgvW` rules.
fn quote_win32_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty() || arg.chars().any(|c| matches!(c, ' ' | '\t' | '"'));
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            other => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                out.push(other);
                backslashes = 0;
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Program path and optional prefix arguments used to launch a Windows `capture-worker`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsWorkerCommand {
    pub program: PathBuf,
    pub prefix_args: Vec<String>,
}

impl WindowsWorkerCommand {
    /// Resolves the currently running executable.
    ///
    /// When invoked through the unified `perigee` / `perigee.exe` CLI binary (case-insensitive file
    /// stem `"perigee"`), prepends `"host"` before `"capture-worker"`.
    pub fn current() -> Result<Self> {
        let program = std::env::current_exe().context("failed to find the running executable")?;
        let is_cli = program
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem.eq_ignore_ascii_case("perigee"));
        let prefix_args = if is_cli {
            vec!["host".to_string()]
        } else {
            Vec::new()
        };
        Ok(Self {
            program,
            prefix_args,
        })
    }

    /// Builds the worker argument vector: `[prefix_args..., "capture-worker", "--output", N, "--codec", codec]`.
    pub fn worker_args(&self, output: usize, codec: HostCodec) -> Vec<String> {
        let codec_str = match codec {
            HostCodec::Raw => "raw",
            HostCodec::Av1 => "av1",
            HostCodec::H264 => "h264",
        };
        let mut args = Vec::with_capacity(self.prefix_args.len() + 5);
        args.extend(self.prefix_args.iter().cloned());
        args.push("capture-worker".to_string());
        args.push("--output".to_string());
        args.push(output.to_string());
        args.push("--codec".to_string());
        args.push(codec_str.to_string());
        args
    }

    /// Formats a full Win32 command line suitable for `CreateProcessAsUserW` following
    /// `CommandLineToArgvW` quoting rules.
    pub fn format_win32_command_line(&self, output: usize, codec: HostCodec) -> String {
        let program_str = self.program.to_string_lossy();
        let mut parts = Vec::with_capacity(self.prefix_args.len() + 6);
        parts.push(quote_win32_arg(&program_str));
        for arg in self.worker_args(output, codec) {
            parts.push(quote_win32_arg(&arg));
        }
        parts.join(" ")
    }
}

/// Pipe handles and shutdown hook for a running Windows capture worker process.
pub struct SpawnedWindowsWorker {
    pub session_id: u32,
    pub stdin: Box<dyn Write + Send>,
    pub stdout: Box<dyn Read + Send>,
    pub terminator: Box<dyn FnOnce(Duration) + Send>,
}

/// Abstracts WTS session discovery and per-session worker spawning so the broker state machine can
/// be unit-tested on every OS without Win32 privileges.
pub trait WindowsWorkerSpawner: Send {
    /// Returns the active physical console WTS session ID, or [`WINDOWS_NO_CONSOLE_SESSION`].
    fn active_console_session_id(&mut self) -> Result<u32>;

    /// Spawns a `capture-worker` subprocess attached to `session_id`.
    fn spawn_worker(
        &mut self,
        session_id: u32,
        command: &WindowsWorkerCommand,
        output: usize,
        codec: HostCodec,
    ) -> Result<SpawnedWindowsWorker>;
}

type SharedWorkerStdin = Arc<Mutex<Option<Box<dyn Write + Send>>>>;

/// Thread-safe handle that stops a [`WindowsWorkerCapturer`] and drops its active worker stdin
/// pipe immediately so blocked workers exit promptly.
#[derive(Clone)]
pub struct WindowsWorkerStopper {
    stopped: Arc<AtomicBool>,
    stdin: SharedWorkerStdin,
}

impl WindowsWorkerStopper {
    /// Marks the broker stopped (sticky) and immediately drops the active worker's stdin handle.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        let old_stdin = self.stdin.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(old_stdin);
    }

    /// Returns `true` if [`WindowsWorkerStopper::stop`] has been called.
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

/// Forwards remote [`InputEvent`]s to the active Windows capture worker's stdin pipe using the
/// length-prefixed `WireMessage::Input` framing protocol.
pub struct WindowsWorkerInputInjector {
    stdin: SharedWorkerStdin,
}

impl HostInputInjector for WindowsWorkerInputInjector {
    fn inject_input(&self, event: &InputEvent) -> Result<()> {
        let mut guard = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
        let Some(writer) = guard.as_mut() else {
            return Ok(());
        };
        if let Err(err) = write_worker_input_event(writer, event) {
            warn!(
                error = %format!("{err:#}"),
                "Failed to write input event to Windows capture worker stdin; clearing dead pipe"
            );
            *guard = None;
        }
        Ok(())
    }
}

/// Returns `true` on exponential backoff milestones (1, 2, 4, 8, ...) so repeated session-poll
/// failures warn without flooding logs.
fn should_warn_poll_failure(consecutive_failures: u32) -> bool {
    consecutive_failures > 0 && consecutive_failures.is_power_of_two()
}

struct RunningWindowsWorker {
    session_id: u32,
    reader: BufReader<Box<dyn Read + Send>>,
    terminator: Option<Box<dyn FnOnce(Duration) + Send>>,
}

struct CapturerState {
    spawner: Box<dyn WindowsWorkerSpawner>,
    current: Option<RunningWindowsWorker>,
    last_poll: Option<Instant>,
    consecutive_poll_failures: u32,
    last_frame: CapturedFrame,
    frame_counter: u64,
    next_resize_request_id: u64,
    start: Instant,
}

impl CapturerState {
    fn allocate_resize_request_id(&mut self) -> u64 {
        self.next_resize_request_id = self.next_resize_request_id.wrapping_add(1);
        if self.next_resize_request_id == 0 {
            self.next_resize_request_id = 1;
        }
        self.next_resize_request_id
    }

    fn repeat_last_frame(&mut self) -> CapturedFrame {
        self.frame_counter = self.frame_counter.saturating_add(1);
        let mut frame = self.last_frame.clone();
        frame.frame_index = self.frame_counter;
        frame.timestamp_us = self.start.elapsed().as_micros() as u64;
        frame
    }
}

/// [`FrameCapturer`] broker that follows the active Windows WTS console session by spawning a
/// `capture-worker` subprocess into that session, reading binary `PRF1` frames and `DisplayLayout`
/// updates from its stdout, and forwarding remote input over its stdin pipe.
pub struct WindowsWorkerCapturer {
    command: WindowsWorkerCommand,
    output: usize,
    codec: HostCodec,
    poll_interval: Duration,
    layout_sink: Option<LayoutSink>,
    stopper: WindowsWorkerStopper,
    stdin: SharedWorkerStdin,
    monitors: Mutex<Vec<MonitorInfo>>,
    state: Mutex<CapturerState>,
}

impl WindowsWorkerCapturer {
    /// Creates a new [`WindowsWorkerCapturer`] backed by the provided [`WindowsWorkerSpawner`].
    pub fn new_with_spawner(
        command: WindowsWorkerCommand,
        output: usize,
        spawner: Box<dyn WindowsWorkerSpawner>,
    ) -> Self {
        let stdin: SharedWorkerStdin = Arc::new(Mutex::new(None));
        let stopper = WindowsWorkerStopper {
            stopped: Arc::new(AtomicBool::new(false)),
            stdin: stdin.clone(),
        };
        let placeholder = CapturedFrame {
            frame_index: 0,
            timestamp_us: 0,
            display_id: 1,
            width: 64,
            height: 64,
            stride: 64 * 4,
            pixel_format: PixelFormat::Bgra8,
            data: vec![0; 64 * 64 * 4],
            is_dmabuf_or_metal_handle: false,
        };
        Self {
            command,
            output,
            codec: HostCodec::Av1,
            poll_interval: WINDOWS_SESSION_POLL_INTERVAL,
            layout_sink: None,
            stopper,
            stdin,
            monitors: Mutex::new(Vec::new()),
            state: Mutex::new(CapturerState {
                spawner,
                current: None,
                last_poll: None,
                consecutive_poll_failures: 0,
                last_frame: placeholder,
                frame_counter: 0,
                next_resize_request_id: 0,
                start: Instant::now(),
            }),
        }
    }

    /// Configures the host video codec passed to `capture-worker --codec`.
    pub fn with_codec(mut self, codec: HostCodec) -> Self {
        self.codec = codec;
        self
    }

    /// Configures a callback invoked whenever the active worker reports a non-empty display layout.
    pub fn with_layout_sink(mut self, sink: LayoutSink) -> Self {
        self.layout_sink = Some(sink);
        self
    }

    /// Returns a shared [`WindowsWorkerInputInjector`] wired to the active worker's stdin pipe.
    pub fn input_injector(&self) -> Arc<WindowsWorkerInputInjector> {
        Arc::new(WindowsWorkerInputInjector {
            stdin: self.stdin.clone(),
        })
    }

    /// Returns a cloneable [`WindowsWorkerStopper`] that shuts down the active worker from any thread.
    pub fn stopper(&self) -> WindowsWorkerStopper {
        self.stopper.clone()
    }

    #[cfg(test)]
    fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    fn update_monitors_and_notify(&self, monitors: Vec<MonitorInfo>) {
        if !monitors.is_empty() {
            let active_monitor_id = monitors
                .get(self.output)
                .map(|m| m.monitor_id)
                .unwrap_or((self.output as u32).saturating_add(1));
            *self.monitors.lock().unwrap_or_else(|e| e.into_inner()) = monitors.clone();
            if let Some(sink) = &self.layout_sink {
                sink(monitors, active_monitor_id);
            }
        }
    }

    fn teardown_worker(&self, state: &mut CapturerState) {
        self.monitors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let old_stdin = self.stdin.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(old_stdin);
        if let Some(mut running) = state.current.take() {
            drop(running.reader);
            if let Some(terminator) = running.terminator.take() {
                terminator(WINDOWS_WORKER_EXIT_TIMEOUT);
            }
        }
    }

    fn poll_session(&self, state: &mut CapturerState) -> Result<()> {
        if self.stopper.is_stopped() {
            self.teardown_worker(state);
            bail!("windows capture worker stopped");
        }
        state.last_poll = Some(Instant::now());
        let active_sid = match state.spawner.active_console_session_id() {
            Ok(sid) => {
                state.consecutive_poll_failures = 0;
                sid
            }
            Err(err) => {
                if self.stopper.is_stopped() {
                    self.teardown_worker(state);
                    bail!("windows capture worker stopped");
                }
                state.consecutive_poll_failures = state.consecutive_poll_failures.saturating_add(1);
                if should_warn_poll_failure(state.consecutive_poll_failures) {
                    warn!(
                        failures = state.consecutive_poll_failures,
                        error = %format!("{err:#}"),
                        "Windows WTS console session poll failed; retrying at next poll"
                    );
                } else {
                    debug!(
                        failures = state.consecutive_poll_failures,
                        error = %format!("{err:#}"),
                        "Windows WTS console session poll failed; retrying at next poll"
                    );
                }
                return Ok(());
            }
        };

        let current_sid = state.current.as_ref().map(|w| w.session_id);
        match decide_windows_session_action(current_sid, active_sid) {
            WindowsSessionDecision::KeepCurrent => Ok(()),
            WindowsSessionDecision::HoldIdle => {
                if state.current.is_some() {
                    info!(
                        previous_session = current_sid,
                        active_console_session = active_sid,
                        "No interactive Windows console session active; holding last frame"
                    );
                    self.teardown_worker(state);
                }
                Ok(())
            }
            WindowsSessionDecision::Spawn(target_sid) => {
                self.teardown_worker(state);
                if self.stopper.is_stopped() {
                    bail!("windows capture worker stopped");
                }
                info!(
                    session_id = target_sid,
                    output = self.output,
                    codec = ?self.codec,
                    "Spawning Windows capture worker for active console session"
                );
                let spawned = match state.spawner.spawn_worker(
                    target_sid,
                    &self.command,
                    self.output,
                    self.codec,
                ) {
                    Ok(worker) => worker,
                    Err(err) => {
                        warn!(
                            session_id = target_sid,
                            error = %format!("{err:#}"),
                            "Failed to spawn Windows capture worker; holding last frame until next poll"
                        );
                        return Ok(());
                    }
                };

                let rejected = {
                    let mut stdin_guard = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
                    if self.stopper.is_stopped() {
                        Some(spawned.stdin)
                    } else {
                        *stdin_guard = Some(spawned.stdin);
                        None
                    }
                };
                if let Some(rejected_stdin) = rejected {
                    drop(rejected_stdin);
                    drop(spawned.stdout);
                    (spawned.terminator)(WINDOWS_WORKER_EXIT_TIMEOUT);
                    bail!("windows capture worker stopped");
                }

                state.current = Some(RunningWindowsWorker {
                    session_id: spawned.session_id,
                    reader: BufReader::new(spawned.stdout),
                    terminator: Some(spawned.terminator),
                });
                Ok(())
            }
        }
    }
}

impl Drop for WindowsWorkerCapturer {
    fn drop(&mut self) {
        self.stopper.stop();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.teardown_worker(&mut state);
    }
}

impl FrameCapturer for WindowsWorkerCapturer {
    fn backend_type(&self) -> CaptureBackendType {
        CaptureBackendType::WindowsDxgi
    }

    fn is_live_display(&self) -> bool {
        true
    }

    fn enumerate_monitors(&self) -> Result<Vec<MonitorInfo>> {
        Ok(self
            .monitors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }

    fn capture_next_frame(&mut self) -> Result<CapturedFrame> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopper.is_stopped() {
            self.teardown_worker(&mut state);
            bail!("windows capture worker stopped");
        }

        if state
            .last_poll
            .is_none_or(|at| at.elapsed() >= self.poll_interval)
        {
            self.poll_session(&mut state)?;
        }

        let read_outcome = loop {
            let Some(running) = state.current.as_mut() else {
                break None;
            };
            let session_id = running.session_id;
            match read_worker_message(&mut running.reader) {
                Ok(WorkerMessage::DisplayLayout(monitors)) => {
                    self.update_monitors_and_notify(monitors);
                    if self.stopper.is_stopped() {
                        self.teardown_worker(&mut state);
                        bail!("windows capture worker stopped");
                    }
                }
                Ok(WorkerMessage::ResizeResult(_)) => {
                    if self.stopper.is_stopped() {
                        self.teardown_worker(&mut state);
                        bail!("windows capture worker stopped");
                    }
                }
                Ok(WorkerMessage::Frame(frame)) => break Some((session_id, Ok(frame))),
                Err(err) => break Some((session_id, Err(err))),
            }
        };

        match read_outcome {
            None => {
                let idle_sleep = Duration::from_millis(100).min(self.poll_interval);
                if !idle_sleep.is_zero() {
                    std::thread::sleep(idle_sleep);
                }
                if self.stopper.is_stopped() {
                    self.teardown_worker(&mut state);
                    bail!("windows capture worker stopped");
                }
                Ok(state.repeat_last_frame())
            }
            Some((_, Ok(mut frame))) => {
                if self.stopper.is_stopped() {
                    self.teardown_worker(&mut state);
                    bail!("windows capture worker stopped");
                }
                state.frame_counter = state.frame_counter.saturating_add(1);
                frame.frame_index = state.frame_counter;
                state.last_frame = frame.clone();
                Ok(frame)
            }
            Some((session_id, Err(err))) => {
                if self.stopper.is_stopped() {
                    self.teardown_worker(&mut state);
                    bail!("windows capture worker stopped");
                }
                warn!(
                    session_id,
                    error = %format!("{err:#}"),
                    "Windows capture worker stdout closed; tearing down and holding last frame"
                );
                self.teardown_worker(&mut state);
                Ok(state.repeat_last_frame())
            }
        }
    }

    fn apply_resize_request(
        &mut self,
        monitor_id: u32,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Result<ResizeOutcome> {
        let (width, height, normalized_scale) =
            validate_and_normalize_resize_request(width, height, scale_factor)?;

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopper.is_stopped() {
            self.teardown_worker(&mut state);
            bail!("windows capture worker stopped");
        }
        if state.current.is_none() {
            return Ok(ResizeOutcome::Unsupported(
                "no active Windows capture worker".to_string(),
            ));
        }

        let request_id = state.allocate_resize_request_id();
        let request = WorkerResizeRequest {
            request_id,
            monitor_id,
            width,
            height,
            scale_factor: normalized_scale,
        };

        let write_status = {
            let mut stdin_guard = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
            match stdin_guard.as_mut() {
                None => None,
                Some(writer) => match write_worker_resize_request(writer, &request) {
                    Ok(()) => Some(Ok(())),
                    Err(err) => {
                        *stdin_guard = None;
                        Some(Err(err))
                    }
                },
            }
        };

        match write_status {
            None => {
                return Ok(ResizeOutcome::Unsupported(
                    "Windows capture worker stdin pipe is unavailable".to_string(),
                ));
            }
            Some(Err(err)) => {
                warn!(
                    request_id,
                    error = %format!("{err:#}"),
                    "Failed to write resize request to Windows capture worker stdin; tearing down worker"
                );
                self.teardown_worker(&mut state);
                return Ok(ResizeOutcome::Unsupported(format!(
                    "Windows capture worker stdin write failed: {err:#}"
                )));
            }
            Some(Ok(())) => {}
        }

        for _ in 0..=WINDOWS_WORKER_RESIZE_MAX_DRAIN_MESSAGES {
            let (session_id, read_res) = {
                let Some(running) = state.current.as_mut() else {
                    return Ok(ResizeOutcome::Unsupported(
                        "no active Windows capture worker".to_string(),
                    ));
                };
                (running.session_id, read_worker_message(&mut running.reader))
            };

            match read_res {
                Ok(WorkerMessage::Frame(mut frame)) => {
                    state.frame_counter = state.frame_counter.saturating_add(1);
                    frame.frame_index = state.frame_counter;
                    state.last_frame = frame;
                    if self.stopper.is_stopped() {
                        self.teardown_worker(&mut state);
                        bail!("windows capture worker stopped");
                    }
                }
                Ok(WorkerMessage::DisplayLayout(monitors)) => {
                    self.update_monitors_and_notify(monitors);
                    if self.stopper.is_stopped() {
                        self.teardown_worker(&mut state);
                        bail!("windows capture worker stopped");
                    }
                }
                Ok(WorkerMessage::ResizeResult(res)) if res.request_id == request_id => {
                    if let ResizeOutcome::Applied(ref monitors) = res.outcome {
                        self.update_monitors_and_notify(monitors.clone());
                    }
                    return Ok(res.outcome);
                }
                Ok(WorkerMessage::ResizeResult(_stale)) => {
                    if self.stopper.is_stopped() {
                        self.teardown_worker(&mut state);
                        bail!("windows capture worker stopped");
                    }
                }
                Err(err) => {
                    if self.stopper.is_stopped() {
                        self.teardown_worker(&mut state);
                        bail!("windows capture worker stopped");
                    }
                    warn!(
                        session_id,
                        request_id,
                        error = %format!("{err:#}"),
                        "Windows capture worker stdout closed while awaiting resize result; tearing down worker"
                    );
                    self.teardown_worker(&mut state);
                    return Ok(ResizeOutcome::Unsupported(format!(
                        "Windows capture worker closed before replying to resize request: {err:#}"
                    )));
                }
            }
        }

        warn!(
            request_id,
            max_drain_messages = WINDOWS_WORKER_RESIZE_MAX_DRAIN_MESSAGES,
            "Windows capture worker did not reply to resize request within drain budget; continuing session"
        );
        Ok(ResizeOutcome::Unsupported(format!(
            "Windows capture worker did not reply within {WINDOWS_WORKER_RESIZE_MAX_DRAIN_MESSAGES} messages"
        )))
    }
}

#[cfg(target_os = "windows")]
mod win32_wts {
    use std::cell::RefCell;
    use std::fs::File;
    use std::os::windows::io::FromRawHandle;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result};
    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation, TRUE,
        WAIT_OBJECT_0,
    };
    use windows::Win32::Security::{
        DuplicateTokenEx, SECURITY_ATTRIBUTES, SecurityIdentification, SetTokenInformation,
        TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
        TOKEN_QUERY, TokenPrimary, TokenSessionId,
    };
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::RemoteDesktop::{
        ProcessIdToSessionId, WTSGetActiveConsoleSessionId,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_CREATEWINDOW,
        DESKTOP_ENUMERATE, DESKTOP_HOOKCONTROL, DESKTOP_READOBJECTS, DESKTOP_SWITCHDESKTOP,
        DESKTOP_WRITEOBJECTS, GetThreadDesktop, GetUserObjectInformationW, HDESK, OpenInputDesktop,
        SetThreadDesktop, UOI_NAME,
    };
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcess, GetCurrentProcessId,
        GetCurrentThreadId, OpenProcessToken, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
        STARTUPINFOW, TerminateProcess, WaitForSingleObject,
    };
    use windows::core::{PCWSTR, PWSTR};

    use super::{
        DesktopSyncAction, SpawnedWindowsWorker, WindowsWorkerCommand, WindowsWorkerSpawner,
        decide_desktop_sync_action,
    };
    use crate::HostCodec;

    /// RAII wrapper around an owned Win32 kernel [`HANDLE`] ensuring zero handle leaks on error.
    struct OwnedHandle(HANDLE);

    // SAFETY: Win32 kernel object handles (process, thread, token, pipe) are process-wide opaque
    // identifiers that may be moved across threads and closed from any thread.
    unsafe impl Send for OwnedHandle {}

    impl OwnedHandle {
        fn raw(&self) -> HANDLE {
            self.0
        }

        fn into_raw(mut self) -> HANDLE {
            let h = self.0;
            self.0 = HANDLE::default();
            h
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an exclusively owned valid Win32 handle not yet closed or
                // transferred via `into_raw`.
                let _ = unsafe { CloseHandle(self.0) };
                self.0 = HANDLE::default();
            }
        }
    }

    /// RAII wrapper around an owned Win32 desktop handle [`HDESK`].
    struct OwnedDesktop(HDESK);

    impl OwnedDesktop {
        fn raw(&self) -> HDESK {
            self.0
        }
    }

    impl Drop for OwnedDesktop {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an exclusively owned valid desktop handle returned by
                // `OpenInputDesktop`.
                let _ = unsafe { CloseDesktop(self.0) };
                self.0 = HDESK::default();
            }
        }
    }

    /// Win32 WTS Session-0 → active console session worker spawner.
    ///
    /// Uses `std::process::Command` directly when already running inside the target session
    /// (enabling interactive testing without `LocalSystem`), and duplicates the `LocalSystem`
    /// primary token with `TokenSessionId` + `CreateProcessAsUserW` into `WinSta0\Default` when
    /// crossing from Session 0 into the active console session.
    pub struct Win32WtsSpawner;

    impl WindowsWorkerSpawner for Win32WtsSpawner {
        fn active_console_session_id(&mut self) -> Result<u32> {
            // SAFETY: `WTSGetActiveConsoleSessionId` takes no pointers and is thread-safe.
            Ok(unsafe { WTSGetActiveConsoleSessionId() })
        }

        fn spawn_worker(
            &mut self,
            session_id: u32,
            command: &WindowsWorkerCommand,
            output: usize,
            codec: HostCodec,
        ) -> Result<SpawnedWindowsWorker> {
            let mut current_sid: u32 = 0;
            // SAFETY: `GetCurrentProcessId` takes no pointers; `ProcessIdToSessionId` writes into
            // the valid stack-allocated `current_sid` out-pointer.
            unsafe {
                ProcessIdToSessionId(GetCurrentProcessId(), &mut current_sid)
                    .context("ProcessIdToSessionId failed for current process")?;
            }

            if current_sid == session_id {
                let mut child = Command::new(&command.program)
                    .args(command.worker_args(output, codec))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::inherit())
                    .spawn()
                    .context("failed to spawn same-session Windows capture worker")?;
                let stdin = child
                    .stdin
                    .take()
                    .context("same-session Windows capture worker has no stdin")?;
                let stdout = child
                    .stdout
                    .take()
                    .context("same-session Windows capture worker has no stdout")?;
                let terminator = Box::new(move |timeout: Duration| {
                    let deadline = Instant::now() + timeout;
                    loop {
                        match child.try_wait() {
                            Ok(Some(_)) => return,
                            Ok(None) => {
                                let now = Instant::now();
                                if now >= deadline {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                    return;
                                }
                                let remaining = deadline.saturating_duration_since(now);
                                std::thread::sleep(remaining.min(Duration::from_millis(10)));
                            }
                            Err(_) => {
                                let _ = child.kill();
                                let _ = child.wait();
                                return;
                            }
                        }
                    }
                });
                return Ok(SpawnedWindowsWorker {
                    session_id,
                    stdin: Box::new(stdin),
                    stdout: Box::new(stdout),
                    terminator,
                });
            }

            let token_rights = TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID;

            let mut process_token_raw = HANDLE::default();
            // SAFETY: `GetCurrentProcess` returns a pseudo-handle valid for the calling process;
            // `process_token_raw` is a valid mutable stack pointer receiving the new token handle.
            unsafe {
                OpenProcessToken(GetCurrentProcess(), token_rights, &mut process_token_raw)
                    .context("OpenProcessToken failed for Session-0 worker spawn")?;
            }
            let process_token = OwnedHandle(process_token_raw);

            let mut primary_token_raw = HANDLE::default();
            // SAFETY: `process_token.raw()` is a valid owned token handle; `primary_token_raw` is
            // a valid mutable stack pointer receiving the duplicated primary token.
            unsafe {
                DuplicateTokenEx(
                    process_token.raw(),
                    token_rights,
                    None,
                    SecurityIdentification,
                    TokenPrimary,
                    &mut primary_token_raw,
                )
                .context("DuplicateTokenEx failed for target WTS session")?;
            }
            let primary_token = OwnedHandle(primary_token_raw);

            let target_sid = session_id;
            // SAFETY: `primary_token.raw()` is a valid primary token with `TOKEN_ADJUST_SESSIONID`;
            // `&target_sid` points to a valid `u32` whose size matches `size_of::<u32>()`.
            unsafe {
                SetTokenInformation(
                    primary_token.raw(),
                    TokenSessionId,
                    (&target_sid as *const u32).cast::<core::ffi::c_void>(),
                    core::mem::size_of::<u32>() as u32,
                )
                .with_context(|| {
                    format!("SetTokenInformation(TokenSessionId={session_id}) failed")
                })?;
            }

            let pipe_sa = SECURITY_ATTRIBUTES {
                nLength: core::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: core::ptr::null_mut(),
                bInheritHandle: TRUE,
            };

            let mut child_stdin_read_raw = HANDLE::default();
            let mut parent_stdin_write_raw = HANDLE::default();
            // SAFETY: Output pointers and `pipe_sa` are valid stack references for `CreatePipe`.
            unsafe {
                CreatePipe(
                    &mut child_stdin_read_raw,
                    &mut parent_stdin_write_raw,
                    Some(&pipe_sa),
                    0,
                )
                .context("CreatePipe failed for worker stdin")?;
            }
            let child_stdin_read = OwnedHandle(child_stdin_read_raw);
            let parent_stdin_write = OwnedHandle(parent_stdin_write_raw);

            let mut parent_stdout_read_raw = HANDLE::default();
            let mut child_stdout_write_raw = HANDLE::default();
            // SAFETY: Output pointers and `pipe_sa` are valid stack references for `CreatePipe`.
            unsafe {
                CreatePipe(
                    &mut parent_stdout_read_raw,
                    &mut child_stdout_write_raw,
                    Some(&pipe_sa),
                    0,
                )
                .context("CreatePipe failed for worker stdout")?;
            }
            let parent_stdout_read = OwnedHandle(parent_stdout_read_raw);
            let child_stdout_write = OwnedHandle(child_stdout_write_raw);

            // SAFETY: `parent_stdin_write.raw()` and `parent_stdout_read.raw()` are valid owned
            // pipe handles; clearing `HANDLE_FLAG_INHERIT` prevents the child from inheriting the
            // parent ends of the pipes.
            unsafe {
                SetHandleInformation(
                    parent_stdin_write.raw(),
                    HANDLE_FLAG_INHERIT.0,
                    HANDLE_FLAGS(0),
                )
                .context("SetHandleInformation failed on worker stdin write handle")?;
                SetHandleInformation(
                    parent_stdout_read.raw(),
                    HANDLE_FLAG_INHERIT.0,
                    HANDLE_FLAGS(0),
                )
                .context("SetHandleInformation failed on worker stdout read handle")?;
            }

            let mut desktop_utf16: Vec<u16> = "WinSta0\\Default\0".encode_utf16().collect();
            let mut cmdline_utf16: Vec<u16> = command
                .format_win32_command_line(output, codec)
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            let startup_info = STARTUPINFOW {
                cb: core::mem::size_of::<STARTUPINFOW>() as u32,
                lpDesktop: PWSTR(desktop_utf16.as_mut_ptr()),
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: child_stdin_read.raw(),
                hStdOutput: child_stdout_write.raw(),
                hStdError: HANDLE::default(),
                ..Default::default()
            };
            let mut proc_info = PROCESS_INFORMATION::default();

            // SAFETY: `primary_token.raw()` is a valid primary token; `desktop_utf16` and
            // `cmdline_utf16` are NUL-terminated UTF-16 buffers valid across the call;
            // `startup_info` references valid inheritable child pipe handles; `proc_info` is a
            // valid mutable struct receiving the spawned process and thread handles.
            unsafe {
                CreateProcessAsUserW(
                    Some(primary_token.raw()),
                    PCWSTR::null(),
                    Some(PWSTR(cmdline_utf16.as_mut_ptr())),
                    None,
                    None,
                    true,
                    CREATE_NO_WINDOW,
                    None,
                    PCWSTR::null(),
                    &startup_info,
                    &mut proc_info,
                )
                .with_context(|| {
                    format!("CreateProcessAsUserW failed for WTS session {session_id}")
                })?;
            }

            let child_process = OwnedHandle(proc_info.hProcess);
            let child_thread = OwnedHandle(proc_info.hThread);
            drop(child_thread);
            drop(child_stdin_read);
            drop(child_stdout_write);

            // SAFETY: `parent_stdin_write.into_raw().0` transfers sole ownership of the valid
            // Win32 pipe handle into `std::fs::File`, avoiding double-close.
            let stdin_file = unsafe { File::from_raw_handle(parent_stdin_write.into_raw().0) };
            // SAFETY: `parent_stdout_read.into_raw().0` transfers sole ownership of the valid
            // Win32 pipe handle into `std::fs::File`, avoiding double-close.
            let stdout_file = unsafe { File::from_raw_handle(parent_stdout_read.into_raw().0) };

            let terminator = Box::new(move |timeout: Duration| {
                let wait_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
                // SAFETY: `child_process.raw()` is a valid owned Win32 process handle.
                let wait_status = unsafe { WaitForSingleObject(child_process.raw(), wait_ms) };
                if wait_status != WAIT_OBJECT_0 {
                    // SAFETY: `child_process.raw()` is still a valid owned Win32 process handle;
                    // `TerminateProcess` followed by a bounded wait ensures prompt cleanup.
                    unsafe {
                        let _ = TerminateProcess(child_process.raw(), 1);
                        let _ = WaitForSingleObject(child_process.raw(), 1_000);
                    }
                }
            });

            Ok(SpawnedWindowsWorker {
                session_id,
                stdin: Box::new(stdin_file),
                stdout: Box::new(stdout_file),
                terminator,
            })
        }
    }

    /// Per-thread cached Win32 input desktop handle so repeated `sync_thread_to_input_desktop`
    /// calls on the same desktop reuse the attached handle without leaking `HDESK` objects, while
    /// detaching and closing prior handles cleanly on desktop switch or thread exit.
    struct ThreadDesktopState {
        initial_desktop: Option<HDESK>,
        owned_desktop: Option<OwnedDesktop>,
        desktop_name: Option<String>,
    }

    impl ThreadDesktopState {
        fn new() -> Self {
            // SAFETY: `GetCurrentThreadId` takes no pointers and `GetThreadDesktop` returns the
            // calling thread's system-owned desktop handle without transferring ownership.
            let initial_desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) }.ok();
            Self {
                initial_desktop,
                owned_desktop: None,
                desktop_name: None,
            }
        }
    }

    impl Drop for ThreadDesktopState {
        fn drop(&mut self) {
            if let Some(owned) = self.owned_desktop.take() {
                if let Some(initial) = self.initial_desktop
                    && !initial.is_invalid()
                {
                    // SAFETY: `initial` is the calling thread's original system-owned desktop
                    // handle captured via `GetThreadDesktop`; reattaching it detaches `owned` so
                    // `CloseDesktop` succeeds without `ERROR_BUSY`. `initial` is never closed.
                    let _ = unsafe { SetThreadDesktop(initial) };
                }
                drop(owned);
            }
        }
    }

    thread_local! {
        static THREAD_DESKTOP: RefCell<ThreadDesktopState> = RefCell::new(ThreadDesktopState::new());
    }

    /// Queries the calling process's WTS session ID and the active physical console WTS session ID.
    pub fn query_worker_session_ids() -> Result<(u32, u32)> {
        let mut worker_sid: u32 = 0;
        // SAFETY: `GetCurrentProcessId` takes no pointers; `ProcessIdToSessionId` writes into the
        // valid stack-allocated `worker_sid` out-pointer.
        unsafe {
            ProcessIdToSessionId(GetCurrentProcessId(), &mut worker_sid)
                .context("ProcessIdToSessionId failed for current process")?;
        }
        // SAFETY: `WTSGetActiveConsoleSessionId` takes no pointers and is thread-safe.
        let active_console_sid = unsafe { WTSGetActiveConsoleSessionId() };
        Ok((worker_sid, active_console_sid))
    }

    /// Attaches the calling thread to the currently active Windows input desktop (such as
    /// `WinSta0\Default` or `WinSta0\Winlogon` for lock screen / UAC prompts) and returns its
    /// desktop name when available.
    ///
    /// Caches the attached `HDESK` handle per thread so repeated calls on the same desktop close
    /// the temporary probe handle immediately without calling `SetThreadDesktop` or leaking kernel
    /// handles.
    pub fn sync_thread_to_input_desktop() -> Result<Option<String>> {
        let access = DESKTOP_ACCESS_FLAGS(
            DESKTOP_READOBJECTS.0
                | DESKTOP_WRITEOBJECTS.0
                | DESKTOP_SWITCHDESKTOP.0
                | DESKTOP_CREATEWINDOW.0
                | DESKTOP_HOOKCONTROL.0
                | DESKTOP_ENUMERATE.0,
        );
        // SAFETY: `OpenInputDesktop` takes only value flags and returns a new desktop handle on
        // success, which is immediately wrapped in `OwnedDesktop` for RAII `CloseDesktop`.
        let new_hdesk = OwnedDesktop(
            unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, access) }
                .context("OpenInputDesktop failed")?,
        );

        let mut needed_bytes: u32 = 0;
        // SAFETY: `new_hdesk.raw()` is a valid owned desktop handle; passing `None` queries the
        // required byte size into `needed_bytes`.
        let _ = unsafe {
            GetUserObjectInformationW(
                HANDLE(new_hdesk.raw().0),
                UOI_NAME,
                None,
                0,
                Some(&mut needed_bytes),
            )
        };

        let desktop_name = if needed_bytes > 0 {
            let u16_len = (needed_bytes as usize).div_ceil(2);
            let mut name_buf = vec![0u16; u16_len];
            let mut written_bytes: u32 = 0;
            // SAFETY: `name_buf` is allocated with at least `needed_bytes` bytes and remains valid
            // across `GetUserObjectInformationW`.
            let info_res = unsafe {
                GetUserObjectInformationW(
                    HANDLE(new_hdesk.raw().0),
                    UOI_NAME,
                    Some(name_buf.as_mut_ptr().cast::<core::ffi::c_void>()),
                    (name_buf.len() * 2) as u32,
                    Some(&mut written_bytes),
                )
            };
            if info_res.is_ok() {
                let units = ((written_bytes as usize) / 2).min(name_buf.len());
                let trimmed = name_buf[..units]
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(units);
                Some(String::from_utf16_lossy(&name_buf[..trimmed]))
            } else {
                None
            }
        } else {
            None
        };

        let action = THREAD_DESKTOP.with(|cell| {
            let state = cell.borrow();
            decide_desktop_sync_action(state.desktop_name.as_deref(), desktop_name.as_deref())
        });

        match action {
            DesktopSyncAction::KeepExisting => {
                drop(new_hdesk);
                Ok(desktop_name)
            }
            DesktopSyncAction::SwitchAndReplace => {
                // SAFETY: `new_hdesk.raw()` is a valid desktop handle opened via
                // `OpenInputDesktop`. Calling `SetThreadDesktop` before mutating thread-local
                // state keeps prior state intact on error and detaches any previously attached
                // handle on success so closing it does not fail with `ERROR_BUSY`.
                unsafe { SetThreadDesktop(new_hdesk.raw()) }.context("SetThreadDesktop failed")?;
                let previous_desktop = THREAD_DESKTOP.with(|cell| {
                    let mut state = cell.borrow_mut();
                    state.desktop_name = desktop_name.clone();
                    state.owned_desktop.replace(new_hdesk)
                });
                drop(previous_desktop);
                Ok(desktop_name)
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use win32_wts::{Win32WtsSpawner, query_worker_session_ids, sync_thread_to_input_desktop};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::io;
    use std::sync::Condvar;
    use std::sync::atomic::AtomicU32;

    use perigee_protocol::{
        ElementState, KeyModifiers, TopologyMessage, WireMessage, encode_length_prefixed,
    };

    use crate::backends::worker_pipe::{
        WorkerResizeResult, WorkerStdinMessage, read_worker_input_event, read_worker_stdin_message,
        write_worker_frame, write_worker_resize_result,
    };

    struct PipeInner {
        buf: VecDeque<u8>,
        closed: bool,
    }

    struct InMemoryPipeReader(Arc<(Mutex<PipeInner>, Condvar)>);
    struct InMemoryPipeWriter(Arc<(Mutex<PipeInner>, Condvar)>);

    fn in_memory_pipe() -> (InMemoryPipeReader, InMemoryPipeWriter) {
        let shared = Arc::new((
            Mutex::new(PipeInner {
                buf: VecDeque::new(),
                closed: false,
            }),
            Condvar::new(),
        ));
        (
            InMemoryPipeReader(shared.clone()),
            InMemoryPipeWriter(shared),
        )
    }

    impl Read for InMemoryPipeReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let (lock, cvar) = &*self.0;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            while inner.buf.is_empty() && !inner.closed {
                inner = cvar.wait(inner).unwrap_or_else(|e| e.into_inner());
            }
            if inner.buf.is_empty() {
                return Ok(0);
            }
            let n = out.len().min(inner.buf.len());
            for slot in &mut out[..n] {
                if let Some(byte) = inner.buf.pop_front() {
                    *slot = byte;
                }
            }
            Ok(n)
        }
    }

    impl Write for InMemoryPipeWriter {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let (lock, cvar) = &*self.0;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
            }
            inner.buf.extend(data);
            cvar.notify_all();
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for InMemoryPipeWriter {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.0;
            let mut inner = lock.lock().unwrap_or_else(|e| e.into_inner());
            inner.closed = true;
            cvar.notify_all();
        }
    }

    #[test]
    fn test_decide_windows_session_action_and_command_line_quoting() {
        assert_eq!(
            decide_windows_session_action(None, 0),
            WindowsSessionDecision::HoldIdle
        );
        assert_eq!(
            decide_windows_session_action(Some(1), 0),
            WindowsSessionDecision::HoldIdle
        );
        assert_eq!(
            decide_windows_session_action(None, WINDOWS_NO_CONSOLE_SESSION),
            WindowsSessionDecision::HoldIdle
        );
        assert_eq!(
            decide_windows_session_action(Some(2), WINDOWS_NO_CONSOLE_SESSION),
            WindowsSessionDecision::HoldIdle
        );
        assert_eq!(
            decide_windows_session_action(Some(1), 1),
            WindowsSessionDecision::KeepCurrent
        );
        assert_eq!(
            decide_windows_session_action(None, 1),
            WindowsSessionDecision::Spawn(1)
        );
        assert_eq!(
            decide_windows_session_action(Some(1), 2),
            WindowsSessionDecision::Spawn(2)
        );

        let cmd_spaces = WindowsWorkerCommand {
            program: PathBuf::from(r"C:\Program Files\Perigee\perigee-host.exe"),
            prefix_args: Vec::new(),
        };
        assert_eq!(
            cmd_spaces.format_win32_command_line(0, HostCodec::Av1),
            r#""C:\Program Files\Perigee\perigee-host.exe" capture-worker --output 0 --codec av1"#
        );
        assert_eq!(
            cmd_spaces.format_win32_command_line(1, HostCodec::H264),
            r#""C:\Program Files\Perigee\perigee-host.exe" capture-worker --output 1 --codec h264"#
        );
        assert_eq!(
            cmd_spaces.format_win32_command_line(2, HostCodec::Raw),
            r#""C:\Program Files\Perigee\perigee-host.exe" capture-worker --output 2 --codec raw"#
        );

        // Trailing backslash in a quoted path with spaces must be doubled so it doesn't escape the
        // closing double quote.
        let cmd_trailing_slash = WindowsWorkerCommand {
            program: PathBuf::from(r"C:\Program Files\Perigee\"),
            prefix_args: vec!["host".to_string()],
        };
        assert_eq!(
            cmd_trailing_slash.format_win32_command_line(0, HostCodec::Av1),
            r#""C:\Program Files\Perigee\\" host capture-worker --output 0 --codec av1"#
        );
    }

    #[test]
    fn test_windows_worker_capturer_spawns_forwards_input_and_switches_sessions() {
        struct FakeSpawner {
            active_session: Arc<AtomicU32>,
            spawned_sessions: Arc<Mutex<Vec<u32>>>,
            terminated_sessions: Arc<Mutex<Vec<u32>>>,
            stdin_readers: Arc<Mutex<Vec<(u32, InMemoryPipeReader)>>>,
        }

        impl WindowsWorkerSpawner for FakeSpawner {
            fn active_console_session_id(&mut self) -> Result<u32> {
                Ok(self.active_session.load(Ordering::Acquire))
            }

            fn spawn_worker(
                &mut self,
                session_id: u32,
                _command: &WindowsWorkerCommand,
                _output: usize,
                _codec: HostCodec,
            ) -> Result<SpawnedWindowsWorker> {
                self.spawned_sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(session_id);

                let (stdin_reader, stdin_writer) = in_memory_pipe();
                self.stdin_readers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((session_id, stdin_reader));

                let (stdout_reader, mut stdout_writer) = in_memory_pipe();

                let monitors = vec![
                    MonitorInfo {
                        monitor_id: 1,
                        name: format!("DISPLAY_S{session_id}_1"),
                        x: 0,
                        y: 0,
                        width: 1920,
                        height: 1080,
                        scale_factor: 1.0,
                        refresh_rate_hz: 60,
                        is_primary: true,
                    },
                    MonitorInfo {
                        monitor_id: 2,
                        name: format!("DISPLAY_S{session_id}_2"),
                        x: 1920,
                        y: 0,
                        width: 2560,
                        height: 1440,
                        scale_factor: 1.25,
                        refresh_rate_hz: 144,
                        is_primary: false,
                    },
                ];
                let layout_bytes = encode_length_prefixed(&WireMessage::Topology(
                    TopologyMessage::DisplayLayout { monitors },
                ))
                .expect("encode display layout");
                stdout_writer
                    .write_all(&layout_bytes)
                    .expect("write display layout");

                let pixel_fill = (session_id as u8).saturating_mul(37);
                let frame = CapturedFrame {
                    frame_index: session_id as u64,
                    timestamp_us: 10_000 * session_id as u64,
                    display_id: 1,
                    width: 4,
                    height: 2,
                    stride: 16,
                    pixel_format: PixelFormat::Bgra8,
                    data: vec![pixel_fill; 32],
                    is_dmabuf_or_metal_handle: false,
                };
                write_worker_frame(&mut stdout_writer, &frame).expect("write frame 1");
                write_worker_frame(&mut stdout_writer, &frame).expect("write frame 2");
                drop(stdout_writer);

                let terminated_sessions = self.terminated_sessions.clone();
                let terminator = Box::new(move |_timeout: Duration| {
                    terminated_sessions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(session_id);
                });

                Ok(SpawnedWindowsWorker {
                    session_id,
                    stdin: Box::new(stdin_writer),
                    stdout: Box::new(stdout_reader),
                    terminator,
                })
            }
        }

        let active_session = Arc::new(AtomicU32::new(1));
        let spawned_sessions = Arc::new(Mutex::new(Vec::new()));
        let terminated_sessions = Arc::new(Mutex::new(Vec::new()));
        let stdin_readers = Arc::new(Mutex::new(Vec::new()));
        type LayoutLog = Arc<Mutex<Vec<(Vec<MonitorInfo>, u32)>>>;
        let observed_layouts: LayoutLog = Arc::new(Mutex::new(Vec::new()));

        let spawner = FakeSpawner {
            active_session: active_session.clone(),
            spawned_sessions: spawned_sessions.clone(),
            terminated_sessions: terminated_sessions.clone(),
            stdin_readers: stdin_readers.clone(),
        };
        let command = WindowsWorkerCommand {
            program: PathBuf::from(r"C:\Program Files\Perigee\perigee-host.exe"),
            prefix_args: Vec::new(),
        };
        let layout_sink_log = observed_layouts.clone();
        let mut capturer = WindowsWorkerCapturer::new_with_spawner(command, 0, Box::new(spawner))
            .with_codec(HostCodec::Av1)
            .with_layout_sink(Arc::new(move |monitors, active_id| {
                layout_sink_log
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((monitors, active_id));
            }))
            .with_poll_interval(Duration::ZERO);

        assert_eq!(capturer.backend_type(), CaptureBackendType::WindowsDxgi);
        assert!(capturer.is_live_display());
        assert!(capturer.enumerate_monitors().unwrap().is_empty());

        let injector = capturer.input_injector();
        let stopper = capturer.stopper();

        // 1. Session 1 spawns, reports DisplayLayout, and yields a PRF1 frame.
        let frame1 = capturer.capture_next_frame().unwrap();
        assert_eq!((frame1.width, frame1.height), (4, 2));
        assert_eq!(frame1.data, vec![37u8; 32]);
        assert_eq!(
            *spawned_sessions.lock().unwrap_or_else(|e| e.into_inner()),
            vec![1]
        );
        let monitors1 = capturer.enumerate_monitors().unwrap();
        assert_eq!(monitors1.len(), 2);
        assert_eq!(monitors1[0].name, "DISPLAY_S1_1");
        {
            let layouts = observed_layouts.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(layouts.len(), 1);
            assert_eq!(layouts[0].1, 1);
            assert_eq!(layouts[0].0[0].name, "DISPLAY_S1_1");
        }

        // 2. Forward an InputEvent through WindowsWorkerInputInjector into session 1's stdin.
        let key_event = InputEvent::KeyEvent {
            key_code: 30,
            scancode: 30,
            state: ElementState::Pressed,
            modifiers: KeyModifiers {
                shift: false,
                ctrl: true,
                alt: false,
                logo: false,
            },
        };
        injector.inject_input(&key_event).unwrap();

        // 3. Switch active console session from 1 -> 2: session 1 stdin closes, terminator runs,
        //    and session 2 spawns and yields its frame.
        active_session.store(2, Ordering::Release);
        let frame2 = capturer.capture_next_frame().unwrap();
        assert_eq!(frame2.data, vec![74u8; 32]);
        assert_eq!(frame2.frame_index, frame1.frame_index + 1);
        assert_eq!(
            *spawned_sessions.lock().unwrap_or_else(|e| e.into_inner()),
            vec![1, 2]
        );
        assert_eq!(
            *terminated_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            vec![1]
        );

        // Verify session 1's stdin received the exact length-prefixed InputEvent followed by clean EOF.
        {
            let mut readers = stdin_readers.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(readers[0].0, 1);
            assert_eq!(
                read_worker_input_event(&mut readers[0].1).unwrap(),
                Some(key_event.clone())
            );
            assert_eq!(read_worker_input_event(&mut readers[0].1).unwrap(), None);
        }

        // 4. Transition to WINDOWS_NO_CONSOLE_SESSION: tears down session 2, holds last frame,
        //    and inject_input returns Ok(()) without error.
        active_session.store(WINDOWS_NO_CONSOLE_SESSION, Ordering::Release);
        let held_frame = capturer.capture_next_frame().unwrap();
        assert_eq!(held_frame.data, frame2.data);
        assert_eq!(held_frame.frame_index, frame2.frame_index + 1);
        assert_eq!(
            *terminated_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            vec![1, 2]
        );
        assert!(injector.inject_input(&key_event).is_ok());

        // Verify session 2's stdin reached clean EOF upon teardown.
        {
            let mut readers = stdin_readers.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(readers[1].0, 2);
            assert_eq!(read_worker_input_event(&mut readers[1].1).unwrap(), None);
        }

        // 5. Stopper tears down cleanly and makes capture_next_frame return Err.
        assert!(!stopper.is_stopped());
        stopper.stop();
        assert!(stopper.is_stopped());
        assert!(capturer.capture_next_frame().is_err());
    }

    #[test]
    fn test_decide_desktop_sync_action_reuses_same_desktop_and_switches_on_change() {
        assert_eq!(
            decide_desktop_sync_action(None, Some("Default")),
            DesktopSyncAction::SwitchAndReplace
        );
        assert_eq!(
            decide_desktop_sync_action(Some("Default"), Some("Default")),
            DesktopSyncAction::KeepExisting
        );
        assert_eq!(
            decide_desktop_sync_action(Some("Default"), Some("default")),
            DesktopSyncAction::KeepExisting
        );
        assert_eq!(
            decide_desktop_sync_action(Some("Winlogon"), Some("WINLOGON")),
            DesktopSyncAction::KeepExisting
        );
        assert_eq!(
            decide_desktop_sync_action(Some("Default"), Some("Winlogon")),
            DesktopSyncAction::SwitchAndReplace
        );
        assert_eq!(
            decide_desktop_sync_action(Some("Winlogon"), Some("Default")),
            DesktopSyncAction::SwitchAndReplace
        );
        assert_eq!(
            decide_desktop_sync_action(None, None),
            DesktopSyncAction::SwitchAndReplace
        );
        assert_eq!(
            decide_desktop_sync_action(Some("Default"), None),
            DesktopSyncAction::SwitchAndReplace
        );
        assert_eq!(
            decide_desktop_sync_action(Some("Default"), Some("")),
            DesktopSyncAction::SwitchAndReplace
        );
        assert_eq!(
            decide_desktop_sync_action(Some(""), Some("")),
            DesktopSyncAction::SwitchAndReplace
        );
        assert_eq!(
            decide_desktop_sync_action(Some(""), Some("Default")),
            DesktopSyncAction::SwitchAndReplace
        );
    }

    #[test]
    fn test_decide_windows_worker_recovery_exits_on_session_mismatch_or_retry_cap() {
        assert_eq!(
            decide_windows_worker_recovery(1, 1, 0),
            WindowsWorkerRecoveryAction::Retry
        );
        assert_eq!(
            decide_windows_worker_recovery(1, 1, WINDOWS_WORKER_MAX_CONNECT_RETRIES - 1),
            WindowsWorkerRecoveryAction::Retry
        );
        assert_eq!(
            decide_windows_worker_recovery(1, 1, WINDOWS_WORKER_MAX_CONNECT_RETRIES),
            WindowsWorkerRecoveryAction::ExitRetryLimitExceeded
        );
        assert_eq!(
            decide_windows_worker_recovery(1, 1, WINDOWS_WORKER_MAX_CONNECT_RETRIES + 5),
            WindowsWorkerRecoveryAction::ExitRetryLimitExceeded
        );
        assert_eq!(
            decide_windows_worker_recovery(1, 0, 0),
            WindowsWorkerRecoveryAction::ExitSessionChanged
        );
        assert_eq!(
            decide_windows_worker_recovery(1, WINDOWS_NO_CONSOLE_SESSION, 0),
            WindowsWorkerRecoveryAction::ExitSessionChanged
        );
        assert_eq!(
            decide_windows_worker_recovery(1, 2, 0),
            WindowsWorkerRecoveryAction::ExitSessionChanged
        );
        assert_eq!(
            decide_windows_worker_recovery(1, 2, WINDOWS_WORKER_MAX_CONNECT_RETRIES),
            WindowsWorkerRecoveryAction::ExitSessionChanged
        );
    }

    #[test]
    fn test_windows_worker_capturer_recovers_from_blocking_worker_exit_on_session_switch() {
        struct BlockingFakeSpawner {
            active_session: Arc<AtomicU32>,
            spawned_sessions: Arc<Mutex<Vec<u32>>>,
            terminated_sessions: Arc<Mutex<Vec<u32>>>,
            session1_stdout_writer: Arc<Mutex<Option<InMemoryPipeWriter>>>,
        }

        impl WindowsWorkerSpawner for BlockingFakeSpawner {
            fn active_console_session_id(&mut self) -> Result<u32> {
                Ok(self.active_session.load(Ordering::Acquire))
            }

            fn spawn_worker(
                &mut self,
                session_id: u32,
                _command: &WindowsWorkerCommand,
                _output: usize,
                _codec: HostCodec,
            ) -> Result<SpawnedWindowsWorker> {
                self.spawned_sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(session_id);

                let (_stdin_reader, stdin_writer) = in_memory_pipe();
                let (stdout_reader, mut stdout_writer) = in_memory_pipe();

                let pixel_fill = (session_id as u8).saturating_mul(41);
                let frame = CapturedFrame {
                    frame_index: session_id as u64,
                    timestamp_us: 10_000 * session_id as u64,
                    display_id: 1,
                    width: 4,
                    height: 2,
                    stride: 16,
                    pixel_format: PixelFormat::Bgra8,
                    data: vec![pixel_fill; 32],
                    is_dmabuf_or_metal_handle: false,
                };
                write_worker_frame(&mut stdout_writer, &frame).expect("write worker frame");

                if session_id == 1 {
                    // Keep Session 1's stdout write end open so the second `capture_next_frame()`
                    // blocks in `read_worker_message` until the background thread simulates worker
                    // exit on `ExitSessionChanged`.
                    *self
                        .session1_stdout_writer
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(stdout_writer);
                } else {
                    drop(stdout_writer);
                }

                let terminated_sessions = self.terminated_sessions.clone();
                let terminator = Box::new(move |_timeout: Duration| {
                    terminated_sessions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(session_id);
                });

                Ok(SpawnedWindowsWorker {
                    session_id,
                    stdin: Box::new(stdin_writer),
                    stdout: Box::new(stdout_reader),
                    terminator,
                })
            }
        }

        let active_session = Arc::new(AtomicU32::new(1));
        let spawned_sessions = Arc::new(Mutex::new(Vec::new()));
        let terminated_sessions = Arc::new(Mutex::new(Vec::new()));
        let session1_stdout_writer = Arc::new(Mutex::new(None));

        let spawner = BlockingFakeSpawner {
            active_session: active_session.clone(),
            spawned_sessions: spawned_sessions.clone(),
            terminated_sessions: terminated_sessions.clone(),
            session1_stdout_writer: session1_stdout_writer.clone(),
        };
        let command = WindowsWorkerCommand {
            program: PathBuf::from(r"C:\Program Files\Perigee\perigee-host.exe"),
            prefix_args: Vec::new(),
        };
        let poll_interval = Duration::from_millis(150);
        let mut capturer = WindowsWorkerCapturer::new_with_spawner(command, 0, Box::new(spawner))
            .with_codec(HostCodec::Av1)
            .with_poll_interval(poll_interval);

        // 1. Session 1 spawns and emits its initial frame while leaving stdout open.
        let frame1 = capturer.capture_next_frame().unwrap();
        assert_eq!(frame1.data, vec![41u8; 32]);
        assert_eq!(
            *spawned_sessions.lock().unwrap_or_else(|e| e.into_inner()),
            vec![1]
        );

        // 2. Background thread waits briefly while capture_next_frame() #2 blocks on Session 1's
        //    open stdout pipe, then switches active_session 1 -> 2 and drops Session 1's stdout
        //    writer (simulating worker exit on ExitSessionChanged).
        let bg_active = active_session.clone();
        let bg_writer = session1_stdout_writer.clone();
        let switch_thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            bg_active.store(2, Ordering::Release);
            let writer = bg_writer.lock().unwrap_or_else(|e| e.into_inner()).take();
            drop(writer);
        });

        let unblock_start = Instant::now();
        let frame2 = capturer.capture_next_frame().unwrap();
        assert!(
            unblock_start.elapsed() < Duration::from_secs(2),
            "blocking capture_next_frame() did not unblock within 2s on worker stdout EOF"
        );
        switch_thread.join().expect("join session-switch thread");

        assert_eq!(frame2.data, frame1.data);
        assert_eq!(frame2.frame_index, frame1.frame_index + 1);
        assert_eq!(
            *terminated_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            vec![1]
        );

        // 3. After poll_interval elapses, the next capture_next_frame() spawns Session 2 and
        //    delivers Session 2's frame.
        std::thread::sleep(poll_interval + Duration::from_millis(10));
        let frame3 = capturer.capture_next_frame().unwrap();
        assert_eq!(frame3.data, vec![82u8; 32]);
        assert_eq!(
            *spawned_sessions.lock().unwrap_or_else(|e| e.into_inner()),
            vec![1, 2]
        );
    }

    #[test]
    fn test_windows_worker_apply_resize_request_forwards_drains_and_handles_failures() {
        struct ResizeFakeSpawner {
            active_session: Arc<AtomicU32>,
            terminated_sessions: Arc<Mutex<Vec<u32>>>,
            received_requests: Arc<Mutex<Vec<WorkerResizeRequest>>>,
            worker_threads: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
        }

        impl WindowsWorkerSpawner for ResizeFakeSpawner {
            fn active_console_session_id(&mut self) -> Result<u32> {
                Ok(self.active_session.load(Ordering::Acquire))
            }

            fn spawn_worker(
                &mut self,
                session_id: u32,
                _command: &WindowsWorkerCommand,
                _output: usize,
                _codec: HostCodec,
            ) -> Result<SpawnedWindowsWorker> {
                let (mut stdin_reader, stdin_writer) = in_memory_pipe();
                let (stdout_reader, mut stdout_writer) = in_memory_pipe();

                let initial_frame = CapturedFrame {
                    frame_index: 1,
                    timestamp_us: 1_000,
                    display_id: 1,
                    width: 4,
                    height: 2,
                    stride: 16,
                    pixel_format: PixelFormat::Bgra8,
                    data: vec![11u8; 32],
                    is_dmabuf_or_metal_handle: false,
                };
                write_worker_frame(&mut stdout_writer, &initial_frame)
                    .expect("write initial frame");

                let received_requests = self.received_requests.clone();
                let handle = std::thread::spawn(move || {
                    while let Ok(Some(msg)) = read_worker_stdin_message(&mut stdin_reader) {
                        let WorkerStdinMessage::ResizeRequest(req) = msg else {
                            continue;
                        };
                        received_requests
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(req);

                        match req.width {
                            2560 => {
                                // Emit interleaved PRF1 frame + stale ResizeResult + matching Applied.
                                let interleaved = CapturedFrame {
                                    frame_index: 2,
                                    timestamp_us: 2_000,
                                    display_id: 1,
                                    width: 4,
                                    height: 2,
                                    stride: 16,
                                    pixel_format: PixelFormat::Bgra8,
                                    data: vec![22u8; 32],
                                    is_dmabuf_or_metal_handle: false,
                                };
                                write_worker_frame(&mut stdout_writer, &interleaved)
                                    .expect("write interleaved frame");
                                write_worker_resize_result(
                                    &mut stdout_writer,
                                    &WorkerResizeResult {
                                        request_id: req.request_id.wrapping_add(999),
                                        outcome: ResizeOutcome::Unsupported(
                                            "stale reply".to_string(),
                                        ),
                                    },
                                )
                                .expect("write stale resize result");
                                let resized_monitors = vec![MonitorInfo {
                                    monitor_id: req.monitor_id,
                                    name: "DISPLAY1".to_string(),
                                    x: 0,
                                    y: 0,
                                    width: req.width,
                                    height: req.height,
                                    scale_factor: req.scale_factor,
                                    refresh_rate_hz: 120,
                                    is_primary: true,
                                }];
                                write_worker_resize_result(
                                    &mut stdout_writer,
                                    &WorkerResizeResult {
                                        request_id: req.request_id,
                                        outcome: ResizeOutcome::Applied(resized_monitors),
                                    },
                                )
                                .expect("write applied resize result");
                            }
                            1600 => {
                                write_worker_resize_result(
                                    &mut stdout_writer,
                                    &WorkerResizeResult {
                                        request_id: req.request_id,
                                        outcome: ResizeOutcome::Unsupported(
                                            "mode 1600x900 unsupported".to_string(),
                                        ),
                                    },
                                )
                                .expect("write unsupported resize result");
                            }
                            1280 => {
                                // Close stdout before replying to simulate worker exit/crash.
                                drop(stdout_writer);
                                return;
                            }
                            _ => {}
                        }
                    }
                });
                self.worker_threads
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(handle);

                let terminated_sessions = self.terminated_sessions.clone();
                let terminator = Box::new(move |_timeout: Duration| {
                    terminated_sessions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(session_id);
                });

                Ok(SpawnedWindowsWorker {
                    session_id,
                    stdin: Box::new(stdin_writer),
                    stdout: Box::new(stdout_reader),
                    terminator,
                })
            }
        }

        let active_session = Arc::new(AtomicU32::new(1));
        let terminated_sessions = Arc::new(Mutex::new(Vec::new()));
        let received_requests = Arc::new(Mutex::new(Vec::new()));
        let worker_threads = Arc::new(Mutex::new(Vec::new()));
        type LayoutLog = Arc<Mutex<Vec<(Vec<MonitorInfo>, u32)>>>;
        let observed_layouts: LayoutLog = Arc::new(Mutex::new(Vec::new()));

        let spawner = ResizeFakeSpawner {
            active_session: active_session.clone(),
            terminated_sessions: terminated_sessions.clone(),
            received_requests: received_requests.clone(),
            worker_threads: worker_threads.clone(),
        };
        let command = WindowsWorkerCommand {
            program: PathBuf::from(r"C:\Program Files\Perigee\perigee-host.exe"),
            prefix_args: Vec::new(),
        };
        let layout_sink_log = observed_layouts.clone();
        let mut capturer = WindowsWorkerCapturer::new_with_spawner(command, 0, Box::new(spawner))
            .with_codec(HostCodec::H264)
            .with_layout_sink(Arc::new(move |monitors, active_id| {
                layout_sink_log
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((monitors, active_id));
            }))
            .with_poll_interval(Duration::ZERO);
        let stopper = capturer.stopper();

        // (a) Invalid dimensions return Err.
        assert!(capturer.apply_resize_request(1, 100, 100, 1.0).is_err());

        // (b) Idle broker with no active worker returns Ok(ResizeOutcome::Unsupported(_)).
        match capturer.apply_resize_request(1, 2560, 1440, 1.5).unwrap() {
            ResizeOutcome::Unsupported(reason) => assert!(!reason.is_empty()),
            other => panic!("expected Unsupported when idle, got {other:?}"),
        }

        // Spawn the active worker by capturing its initial frame.
        let initial = capturer.capture_next_frame().unwrap();
        assert_eq!(initial.data, vec![11u8; 32]);

        // (c) Active worker receives PRQ1, emits interleaved PRF1 + stale ResizeResult + matching Applied.
        let expected_monitors = vec![MonitorInfo {
            monitor_id: 1,
            name: "DISPLAY1".to_string(),
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            scale_factor: 1.5,
            refresh_rate_hz: 120,
            is_primary: true,
        }];
        let outcome = capturer.apply_resize_request(1, 2560, 1440, 1.5).unwrap();
        assert_eq!(outcome, ResizeOutcome::Applied(expected_monitors.clone()));
        assert_eq!(capturer.enumerate_monitors().unwrap(), expected_monitors);
        {
            let layouts = observed_layouts.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(layouts.len(), 1);
            assert_eq!(layouts[0], (expected_monitors, 1));
        }

        // (d) Worker returning Unsupported propagates Ok(ResizeOutcome::Unsupported(reason)) without teardown.
        let unsupported = capturer.apply_resize_request(1, 1600, 900, 1.0).unwrap();
        assert_eq!(
            unsupported,
            ResizeOutcome::Unsupported("mode 1600x900 unsupported".to_string())
        );
        assert!(
            terminated_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
        );

        // (e) Worker closing stdout before replying tears down the worker and returns Ok(Unsupported).
        match capturer.apply_resize_request(1, 1280, 720, 1.0).unwrap() {
            ResizeOutcome::Unsupported(reason) => assert!(!reason.is_empty()),
            other => panic!("expected Unsupported on worker EOF, got {other:?}"),
        }
        assert_eq!(
            *terminated_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            vec![1]
        );
        {
            let reqs = received_requests.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(reqs.len(), 3);
            assert_eq!(reqs[0].request_id, 1);
            assert_eq!(reqs[1].request_id, 2);
            assert_eq!(reqs[2].request_id, 3);
        }

        // (f) Stopped broker returns Err.
        stopper.stop();
        assert!(capturer.apply_resize_request(1, 1920, 1080, 1.0).is_err());

        drop(capturer);
        for handle in worker_threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            handle.join().expect("join resize fake worker thread");
        }
    }
}
