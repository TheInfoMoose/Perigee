# Phase 13 review

Range: `78f8680a6101ebf8ed6620b3997f99e17608fcba..4e03fee00e16d60e57ec19085bd8c8632f21d71b`

## Independent pass

Static and test checks run on HEAD:
- `cargo fmt --all -- --check`: pass
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: pass
- `cargo test --workspace --locked`: pass

### Findings

1. **Oversized local clipboard text kills the host session or client outbound pump**
   - Location: `crates/perigee-channels/src/clipboard.rs:449-460`, `crates/perigee-host/src/daemon.rs:1133-1144,1165-1172`, `crates/perigee-client/src/bridge.rs:64-65,149-154`
   - Trigger: The user copies text exceeding `MAX_WIRE_FRAME_BYTES` (16 MiB, or slightly under once `postcard` framing overhead is added) on either the host or client while a session is active.
   - Effect: `poll_local_clipboard` enforces `MAX_CLIPBOARD_IMAGE_BYTES` (12 MiB) for images via `ClipboardImage::validate()`, but applies no length cap to `ClipboardPayload::Text`. When the emitted `WireMessage::Channel` reaches `encode_length_prefixed`, `ProtocolError::FrameTooLarge` is returned. On the host, `pump_outbound_channels` returns `Err` and calls `session_outbound.stop()`, killing the entire session. On the client, `outbound_handle` breaks out of its loop and sets `running_outbound = false`, silently terminating all client-to-host outbound traffic (input, `FrameAck`, `LossReport`, clipboard) while leaving the QUIC connection open.
   - Class: `new defect`

2. **Host `follow-seat` mode runs `SystemClipboardBackend` in the headless daemon process**
   - Location: `crates/perigee-host/src/daemon.rs:336-339`, `crates/perigee-channels/src/clipboard.rs:94-106`
   - Trigger: Running `perigee-host` with `MediaMode::FollowSeat` (e.g., as a system/systemd service without `DISPLAY` or `WAYLAND_DISPLAY` in the daemon environment).
   - Effect: `HostSessionEngine::with_session_options` instantiates `VirtualChannelManager::new()` (`SystemClipboardBackend::new()`) inside the daemon process instead of proxying clipboard access through the active seat user session / capture worker. `arboard::Clipboard::new()` fails in the headless daemon environment, logs only at `debug!`, and stores `clipboard: None`, making host-side clipboard sync a silent no-op in `follow-seat` mode.
   - Class: `new defect`

3. **`arboard` lacks the `wayland-data-control` feature on Linux**
   - Location: `Cargo.toml:120`, `Cargo.lock` (`arboard 3.7.0`), `crates/perigee-channels/src/clipboard.rs:94-106`
   - Trigger: Running `perigee-client` or `perigee-host` (`MediaMode::Live`) in a pure Wayland session without XWayland / `DISPLAY`.
   - Effect: `arboard = "3.7.0"` is compiled with default features only (linking `x11rb`, without `wl-clipboard-rs` / `wayland-data-control`). On a Wayland session without `DISPLAY`, `Clipboard::new()` fails and `SystemClipboardBackend` silently degrades to `clipboard: None`, disabling live OS clipboard sync.
   - Class: `old bug` (exposed now that clipboard monitors are wired into live sessions)

4. **Synchronous `arboard` clipboard I/O blocks Tokio workers and stalls `ClientSessionPipeline::demux_loop`**
   - Location: `crates/perigee-channels/src/clipboard.rs:364-367,408-434,449-500`, `crates/perigee-client/src/session.rs:504-518`
   - Trigger: Receiving a remote clipboard update (especially a multi-megabyte RGBA8 image, which `arboard` PNG-encodes synchronously on Linux) or encountering slow X11/Wayland selection IPC while video frames are streaming.
   - Effect: `ClientSessionPipeline::demux_loop` now directly awaits `channel_manager.route_channel_message(vc_msg).await` inline on the same loop that decodes video frames and sends `FrameAck` / `LossReport`. Both `handle_remote_clipboard` and `poll_local_clipboard` perform synchronous `arboard` I/O and PNG encode/decode directly on Tokio worker threads while holding `self.state: Mutex<ClipboardState>`, stalling video delivery and frame acknowledgements (at `<base>`, `demux_loop` only logged clipboard messages and `UiSessionController` handled bi-streams in a separate task).
   - Class: `regression`

5. **Simultaneous initial clipboard poll at `t = 0` swaps pre-existing clipboards on connect and can arrive before `SessionState::Active`**
   - Location: `crates/perigee-channels/src/clipboard.rs:317,352`, `crates/perigee-host/src/daemon.rs:520-523`, `crates/perigee-client/src/session.rs:238-274,504-518`
   - Trigger: Both client and host already have different non-empty clipboard contents (`"A"` on client, `"B"` on host) when a session connects.
   - Effect: `ClipboardState::last_content` starts as `Empty` and `tokio::time::interval` fires its first tick immediately at `t = 0`. Both monitors immediately transmit their pre-existing clipboards in flight; each peer receives and applies the other's content, swapping their clipboards (`client = "B"`, `host = "A"`) so the two peers end up diverged instead of synchronized. In addition, because QUIC does not order uni-streams (`AuthResponse`) against bi-streams (`Clipboard`), the host's `t = 0` clipboard bi-stream can be routed by `demux_loop` (`session.rs:504`) before `AuthResponse` moves the client to `SessionState::Active`.
   - Class: `new defect`

6. **Oversized local clipboard image triggers repeated full-image reads every 200 ms**
   - Location: `crates/perigee-channels/src/clipboard.rs:467-478`
   - Trigger: The local OS clipboard holds an image larger than `MAX_CLIPBOARD_IMAGE_BYTES` (12 MiB, e.g., a 3840x2160 screenshot at ~33.2 MiB RGBA8).
   - Effect: `poll_local_clipboard` fetches the full RGBA8 buffer via `backend.get_image()`, fails `image.validate()`, logs at `debug!`, and returns `None` without recording a hash or sentinel in `last_content`. Every 200 ms (5x/sec), it re-reads, PNG-decodes, and allocates the full image buffer for as long as the oversized image remains on the clipboard.
   - Class: `new defect`

7. **Remote `ClipboardPayload::Image` ignores the `format` field**
   - Location: `crates/perigee-channels/src/clipboard.rs:412-424`
   - Trigger: A remote peer sends `ClipboardPayload::Image` with a non-`"raw/rgba8"` format string (e.g., `"raw/bgra8"`) whose byte length matches `width * height * 4`.
   - Effect: `handle_remote_clipboard` binds `format: _` without checking `format == "raw/rgba8"`, so non-RGBA8 4-bpp buffers pass `ClipboardImage::validate()` and are injected into `arboard` as RGBA8 with incorrect pixel channels.
   - Class: `new defect`

8. **`UiSessionController::telemetry_for` no longer receives live `channel_messages_routed` pushes**
   - Location: `crates/perigee-ui/src/session_controller.rs:426-497,633-638`
   - Trigger: A caller reads `UiSessionController::telemetry_for(&profile_id)` after inbound virtual channel messages arrive without first calling `refresh_telemetry(&profile_id)`.
   - Effect: At `<base>`, Background Task 2 updated `entry.channel_messages_routed` in `self.telemetry` immediately upon routing each bi-stream message (matching Background Task 1 updating `frames_presented` and the RTT task updating `active_rtt_ms`). Removing Task 2 leaves `self.telemetry[id].channel_messages_routed` stale until `refresh_telemetry` (`session_controller.rs:656`, called by `app.rs:691`) runs.
   - Class: `regression`

### Not checked (blind pass)
- Live interactive COSMIC Wayland desktop session testing (OS pasteboard round-trip with `arboard`, `perigee connect --window`, follow-seat AV1 capture at native resolution / 30 FPS).
- Windows (`Win32_Graphics_Direct3D` Cargo feature addition in `Cargo.toml` and `backends/windows.rs` docstring) and macOS compilation/runtime behavior (Linux host only).
- Direct end-to-end execution of `perigee_client::connect()` with `SystemClipboardBackend` (all updated loopback tests inject `VirtualChannelManager::new_in_memory()`).

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step verification (STEPS 13A–13F)
- **STEP 13A (`TASK-0182`, `8caa3c7`)**: Met. `"Win32_Graphics_Direct3D"` added to `[workspace.dependencies].windows.features` in `Cargo.toml`, documented in `crates/perigee-host/src/backends/windows.rs`, zero `Cargo.lock` changes.
- **STEP 13B (`TASK-0183`, `1c2e6b5`)**: Met. Bounded timeouts (`<= 5 s`) and datagram retry helpers added to `crates/perigee-net/src/manager.rs`, `crates/perigee-net/tests/quic_tests.rs`, and `crates/perigee-client/src/bridge.rs`; `test_bounded_datagram_retry_helper_succeeds_after_drop` added.
- **STEP 13C (`TASK-0184`, `f9ecef8`)**: Met. `ClipboardBackend`, `SystemClipboardBackend`, `MemoryClipboardHandle`/`MemoryClipboardBackend`, `ClipboardImage::validate`, single-mutex `ClipboardChannelHandler` with watch cancellation, `VirtualChannelManager::new_in_memory`, and all 3 required unit tests implemented cleanly.
- **STEP 13D (`TASK-0185`, `0925ede`)**: Met. `MediaMode::StandIn` uses `VirtualChannelManager::new_in_memory()`, `PerigeeHostDaemon::set_channel_manager_factory` added, `run_capture_loop_with_video` starts cancellable clipboard monitor, `serve_connection` routes outbound `WireMessage::Channel` over QUIC bi-streams with `bytes_sent` accounting, and `test_host_serve_connection_bidirectional_clipboard_over_bi_stream` passes.
- **STEP 13E (`TASK-0186`, `b099818`)**: Met. `ClientSessionPipeline` re-exports clipboard types, wires `channel_manager`/`channel_messages_routed`/`enable_clipboard` gating and `Active -> Terminated` monitor lifecycle, `QuicSessionBridge::dispatch_outbound` routes `WireMessage::Channel` over bi-streams, `connect_with_channel_manager` added, and all `perigee-client` tests are bounded and isolated.
- **STEP 13F (`TASK-0187`, `1f4b5c8`)**: Met. `QuicSessionBridge` Task 5 accepts inbound bi-streams, `UiSessionController` deduplicates bi-stream handling and adds `set_in_memory_clipboard`, and `crates/perigee-cli/tests/loopback.rs` isolates existing tests and adds `test_real_host_and_client_bidirectional_clipboard_sync`.
- **Deferrals / Amendments**: None. Zero unrequested file changes or validator escapes.
- **Pending user step**: `[USER] 13G` (live COSMIC Wayland verification folding `[USER] 12F` + Phase 13 clipboard) has not yet been executed.

### Origin mapping for Independent Pass findings
1. **Oversized local clipboard text kills host session / client outbound pump** — Origin: `plan` (STEP 13C specified `MAX_CLIPBOARD_IMAGE_BYTES` for images only; STEPs 13D/13E specified `?` on `encode_length_prefixed` inside the fatal outbound pump).
2. **Host `follow-seat` mode runs `SystemClipboardBackend` in headless daemon process** — Origin: `plan` (STEP 13D explicitly specified `MediaMode::Live | MediaMode::FollowSeat => VirtualChannelManager::new()`, and `[USER] 13G` explicitly noted unattended `follow-seat` worker Wayland clipboard bridging as a follow-on `FEAT-0006` increment).
3. **`arboard` lacks `wayland-data-control` feature on Linux** — Origin: `pre-existing` (`Cargo.toml` pinned `arboard = "3.7.0"` with default X11-only Linux features before Phase 13; exposed now that live clipboard sync is wired).
4. **Synchronous `arboard` I/O blocks Tokio workers and stalls `ClientSessionPipeline::demux_loop`** — Origin: `plan` (STEP 13C put `Box<dyn ClipboardBackend>` directly in `tokio::sync::Mutex` and STEP 13E required awaiting `route_channel_message` inline in `demux_loop`).
5. **Simultaneous `t = 0` initial clipboard poll swaps pre-existing clipboards and host bi-stream can race `AuthResponse`** — Origin: `plan` (STEP 13C specified `tokio::time::interval` with `last_content = Empty`, and STEP 13E's test asserted pre-`Active` local text emits immediately upon `Active`).
6. **Oversized local clipboard image triggers repeated full-image reads every 200 ms** — Origin: `coder` (STEP 13C required skipping invalid/oversized local images without terminating the monitor; coder returned `None` without recording a digest/sentinel in `last_content`).
7. **Remote `ClipboardPayload::Image` ignores `format` field** — Origin: `plan` (STEP 13C literally specified `ClipboardPayload::Image { width, height, format: _, data }`).
8. **`UiSessionController::telemetry_for` no longer receives live `channel_messages_routed` pushes** — Origin: `plan` (STEP 13F explicitly removed Task 2 and designated `refresh_telemetry()` as the authoritative updater; `telemetry_for` has no production callers reading `channel_messages_routed`).

## Finding Triage Cards

### F1: Oversized local clipboard text kills host session / client outbound pump
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_channels` (`crates/perigee-channels/src/clipboard.rs:449-460`), `perigee_host` (`crates/perigee-host/src/daemon.rs:1133-1144,1165-1172`), `perigee_client` (`crates/perigee-client/src/bridge.rs:64-65,149-154`)
- **Impact:** Concrete runtime crash/hang — copying >16 MiB text on either peer causes `ProtocolError::FrameTooLarge`, stopping the entire host session or silently breaking all client-to-host outbound traffic (input, `FrameAck`, `LossReport`).
- **Fix sketch:** Add `MAX_CLIPBOARD_TEXT_BYTES` (e.g., 12 MiB, matching `MAX_CLIPBOARD_IMAGE_BYTES`) in `clipboard.rs` (skipping oversized local text with a recorded hash/sentinel so it does not re-trigger), and treat `WireMessage::Channel` encode errors in host/client outbound pumps as logged non-fatal drops rather than tearing down the session. Blast radius: 3 files (`clipboard.rs`, `daemon.rs`, `bridge.rs`).
- **Recommended disposition:** `[next-phase]` (severity: `high`) — prevents a routine large copy from crashing an active session.

### F2: `arboard` lacks `wayland-data-control` feature on Linux
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `perigee_channels` (`Cargo.toml:120`, `Cargo.lock`, `crates/perigee-channels/src/clipboard.rs:94-106`)
- **Impact:** Concrete runtime impact on Linux Wayland (`[USER] 13G` / COSMIC) — `arboard = "3.7.0"` links only `x11rb` on Linux; in pure Wayland sessions without `DISPLAY`/XWayland, `SystemClipboardBackend` silently degrades to `clipboard: None`, disabling live OS clipboard sync.
- **Fix sketch:** Enable `features = ["wayland-data-control"]` on `arboard` in root `Cargo.toml` and update `Cargo.lock` (requires explicit dependency/lockfile step). Blast radius: `Cargo.toml`, `Cargo.lock`.
- **Recommended disposition:** `[next-phase]` (severity: `high`) — directly needed for reliable COSMIC Wayland live clipboard verification (`FEAT-0006`).

### F3: Synchronous `arboard` I/O blocks Tokio workers and stalls `ClientSessionPipeline::demux_loop`
- **Class:** `regression`
- **Origin:** `plan`
- **Location:** `perigee_channels` (`crates/perigee-channels/src/clipboard.rs:364-367,408-434,449-500`), `perigee_client` (`crates/perigee-client/src/session.rs:504-518`)
- **Impact:** Concrete runtime stutter — `arboard::get_image`/`set_image` performs synchronous PNG encode/decode (up to 12 MiB RGBA8) and X11/Wayland selection IPC on Tokio worker threads; awaiting `route_channel_message` inline in `demux_loop` stalls video frame decoding and `FrameAck` delivery during clipboard transfers.
- **Fix sketch:** Run `ClipboardBackend` operations via a dedicated blocking worker / `spawn_blocking` (using `std::sync::Mutex` or a single-owner thread), and/or dispatch inbound clipboard routing asynchronously off `demux_loop` via a bounded channel. Blast radius: 2 files (`clipboard.rs`, `session.rs`).
- **Recommended disposition:** `[next-phase]` (severity: `medium`) — direct regression in `demux_loop` responsiveness under large/slow clipboard operations.

### F4: Simultaneous `t = 0` initial clipboard poll swaps pre-existing clipboards on connect and can route pre-`Active`
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_channels` (`crates/perigee-channels/src/clipboard.rs:317,352`), `perigee_host` (`crates/perigee-host/src/daemon.rs:520-523`), `perigee_client` (`crates/perigee-client/src/session.rs:238-274,504-518`)
- **Impact:** Concrete runtime data surprise — when both client (`"A"`) and host (`"B"`) already hold text at connect time, both fire immediately at `t = 0`, cross in flight, and swap clipboards (`client = "B"`, `host = "A"`); host's bi-stream can also be routed in `demux_loop` before `AuthResponse` moves the client to `Active`.
- **Fix sketch:** Seed `last_content` from the current local clipboard when starting the monitor (only syncing changes made *after* session start, with `interval_at(Instant::now() + poll_interval, poll_interval)`), and gate `WireMessage::Channel` routing in `demux_loop` on `SessionState::Active`. Blast radius: 2 files (`clipboard.rs`, `session.rs` + unit test updates).
- **Recommended disposition:** `[next-phase]` (severity: `medium`) — eliminates surprise clipboard clobbering/swapping on every connect.

### F5: Oversized local clipboard image triggers repeated full-image reads every 200 ms
- **Class:** `new defect`
- **Origin:** `coder`
- **Location:** `perigee_channels` (`crates/perigee-channels/src/clipboard.rs:467-478`)
- **Impact:** Concrete runtime CPU/memory churn — holding a >12 MiB RGBA8 screenshot (e.g., 4K display) on the clipboard causes `arboard::get_image()` to PNG-decode and allocate ~33 MiB 5 times per second indefinitely.
- **Fix sketch:** Compute and store `ClipboardContent::ImageHash(calculate_image_hash(&image.data))` (or a `SkippedImageHash(hash)` variant) before returning `None` when `image.validate()` rejects an oversized image, so the same oversized image is only logged once. Blast radius: 1 file (`clipboard.rs`).
- **Recommended disposition:** `[next-phase]` (severity: `medium`) — cheap, localized fix that pairs cleanly with F1 in `clipboard.rs`.

### F6: Host `follow-seat` mode runs `SystemClipboardBackend` in headless daemon process
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_host` (`crates/perigee-host/src/daemon.rs:336-339`, `crates/perigee-host/src/backends/worker.rs`, `crates/perigee-host/src/backends/broker.rs`)
- **Impact:** Concrete runtime limitation — in unattended `perigee-host.service` (`--media follow-seat`), the daemon has no `DISPLAY`/`WAYLAND_DISPLAY`, so `SystemClipboardBackend` initializes as `None` and host clipboard sync is a silent no-op. Already acknowledged in `[USER] 13G` as a follow-on `FEAT-0006` increment.
- **Fix sketch:** Proxy clipboard read/write over the per-seat capture worker / `capture-broker` (which runs inside the active user's Wayland session with `WAYLAND_DISPLAY`) using a `ClipboardBackend` implementation. Blast radius: 3–4 files (`daemon.rs`, `worker.rs`, `broker.rs`, `host.rs`).
- **Recommended disposition:** `[backlog]` (severity: `high`, tracked as follow-on work for `FEAT-0006`) — larger architectural feature work spanning the seat broker/worker protocol, distinct from Phase 13 hardening.

### F7: Remote `ClipboardPayload::Image` ignores the `format` field
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_channels` (`crates/perigee-channels/src/clipboard.rs:412-424`)
- **Impact:** Low runtime impact today — Perigee peers currently only emit `"raw/rgba8"`, but a peer sending `"raw/bgra8"` or another 4-bpp format would silently pass validation and inject swapped color channels.
- **Fix sketch:** Reject `format != "raw/rgba8"` inside `handle_remote_clipboard` before calling `backend.set_image()`. Blast radius: 1 file (`clipboard.rs`).
- **Recommended disposition:** `[backlog]` (severity: `low`) — trivial guard; safe to park in `backlog` unless folded into the `clipboard.rs` fix step.

### F8: `UiSessionController::telemetry_for` no longer receives live `channel_messages_routed` pushes
- **Class:** `regression`
- **Origin:** `plan`
- **Location:** `perigee_ui` (`crates/perigee-ui/src/session_controller.rs:426-497,633-638`)
- **Impact:** Minimal / API-only — `app.rs:691` calls `refresh_telemetry()`, which reads the live atomic `ActiveUiSession::channel_messages_routed()`; no production caller calls `telemetry_for()` expecting live channel counts.
- **Fix sketch:** Have `telemetry_for()` delegate to `refresh_telemetry()` or read live `channel_messages_routed` from `self.sessions`. Blast radius: 1 file (`session_controller.rs`).
- **Recommended disposition:** `[drop]` — `refresh_telemetry()` is the documented live refresh path and `telemetry_for()` is explicitly documented as returning the cached snapshot.

## Proposed `Advances:` Closures
- **Close `BUG-0068`** (fixed in STEP 13A: `Win32_Graphics_Direct3D` declared in root `Cargo.toml`, zero lockfile drift).
- **Close `BUG-0066`** (fixed in STEPS 13B/13E/13F: bounded timeouts and datagram retry across `perigee-net`, `perigee-client`, `perigee-ui`).
- **Close `BUG-0069`** (fixed in STEPS 13C/13D/13E/13F: zero workspace tests touch live OS clipboard).
- **Close `BUG-0077`** (audio spam fixed in Phase 12 STEP 12E; clipboard locking/cancellation/echo-race fixed in Phase 13 STEP 13C).
- **Keep `FEAT-0006` open** (advanced by Phase 13, pending `[USER] 13G` live COSMIC check, `wayland-data-control`, `follow-seat` worker clipboard bridge, and file-list pasteboard sync).

## Handoff

- **Verdict:** Phase 13 contracts (STEPS 13A–13F) **met**; all workspace fmt/clippy/tests pass (`--locked`). Closed `BUG-0068`, `BUG-0066`, `BUG-0069`, `BUG-0077`. `FEAT-0006` stays `open`.
- **Next-phase (`pre_production`, `pending`):**
  - `BUG-0078` (`high`, `perigee_channels`): cap local clipboard text (`MAX_CLIPBOARD_TEXT_BYTES`) and make outbound `WireMessage::Channel` encode errors non-fatal in host/client pumps.
  - `BUG-0079` (`high`, `perigee_channels`): enable `arboard` `wayland-data-control` feature in `Cargo.toml` + `Cargo.lock` for pure Wayland OS clipboard sync.
  - `BUG-0080` (`medium`, `perigee_channels`): offload blocking `arboard` I/O from Tokio workers and decouple inbound clipboard routing from `ClientSessionPipeline::demux_loop`.
  - `BUG-0081` (`medium`, `perigee_channels`): seed initial local clipboard on monitor start (avoid `t=0` swap) and gate inbound `WireMessage::Channel` routing on `SessionState::Active`.
  - `BUG-0082` (`medium`, `perigee_channels`): cache rejected oversized local image hash in `poll_local_clipboard` to stop 200 ms repeated reads.
- **Backlog (`backlog`, `pending`):**
  - `TASK-0188` (`high`, `perigee_host`): proxy host clipboard through per-seat `capture-worker`/`capture-broker` under `MediaMode::FollowSeat` (`FEAT-0006`).
  - `BUG-0083` (`low`, `perigee_channels`): validate `ClipboardPayload::Image.format == "raw/rgba8"` before injection.
- **Deferred steps to re-split:** None.
- **User actions / decisions:** `BUG-0079` requires a lockfile refresh (`Cargo.toml` + `Cargo.lock` `[USER]` prep or approved dep update). `[USER] 13G` live COSMIC check remains pending (can run after Phase 13b fixes `BUG-0078`–`BUG-0082`).


