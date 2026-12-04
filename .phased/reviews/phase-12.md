# Phase 12 review

Range: `91fa8a79d6a234ed7e193fafc660d927c30f17c3..b381ba4aa39d37325e04493027626754d56efd67`

## Independent pass

1. **`crates/perigee-host/src/lib.rs:275-291` (`test_forced_keyframe_on_packet_loss`)** — `test defect`:
   - **Trigger:** `SoftwareVideoEncoder` was removed from `crates/perigee-host/src/encoder.rs` and `crates/perigee-host/src/lib.rs`, and its `force_keyframe` / `keyframe_interval` assertions were deleted from `test_forced_keyframe_on_packet_loss`.
   - **Effect:** `test_forced_keyframe_on_packet_loss` now only checks that `ControlMessage::LossReport` sets `force_keyframe_flag` on `HostSessionEngine`; it no longer verifies encoder keyframe behavior (`GstreamerAv1Encoder` tests `force_keyframe` separately in `crates/perigee-host/src/encoder_gst.rs:671`).

2. **`crates/perigee-client/src/window.rs:913-989` (`ViewerApp::window_event` input dispatch)** — `test defect`:
   - **Trigger:** Pure helper functions (`map_surface_point_to_frame`, `is_viewer_exit_chord`, `map_winit_key_event`, `map_winit_mouse_button`, `map_winit_mouse_wheel`) are unit-tested, and `run_connect_window` / `ViewerApp::window_event` compile against `input_tx`, but no test exercises `ViewerApp::window_event` (e.g., `CursorMoved` updating `last_pointer_pos` for `MouseInput`, or `KeyboardInput` routing through `is_viewer_exit_chord` vs `input_tx`) or `run_connect_window` wiring `session.input_tx`.
   - **Effect:** Regressions in `ViewerApp::window_event` state updates (`last_frame_size`, `last_pointer_pos`, `modifiers`) or `run_connect_window` wiring would not be caught by automated tests.

### What was traced
- `crates/perigee-cli/src/main.rs` & `crates/perigee-client/src/window.rs` & `crates/perigee-client/src/lib.rs`: `run_connect_window` passes `session.input_tx.clone()` to `run_viewer_window`; `map_surface_point_to_frame` inverts `compute_letterbox_viewport` and clamps letterbox/pillarbox coordinates to `[0, frame_w - 1] x [0, frame_h - 1]`; `is_viewer_exit_chord` requires `Pressed` + `Ctrl+Alt+Shift+Q` so `Escape` and `Ctrl+Q` forward to the remote host; `MouseMove`, `MouseButton`, `MouseWheel`, and `KeyEvent` map to `perigee_protocol::InputEvent`.
- `crates/perigee-host/src/backends/broker.rs`, `crates/perigee-host/src/backends/worker.rs`, `crates/perigee-host/src/host.rs`, `crates/perigee-host/src/daemon.rs`, `packaging/linux/perigee-host.service`: `HostCodec` (`--codec raw|av1`) propagates from `HostSessionEngine` -> `WorkerCapturer` -> `capture-broker` (`SPAWN <output> <mode> <codec>`) -> `WorkerCommand` (`capture-worker --codec <raw|av1>`); legacy 2-token `SPAWN` requests default to `HostCodec::Raw`; `write_worker_frame` / `read_worker_message` use `WORKER_RAW_FRAME_MAGIC` (`0x5052_4631`, above `MAX_WIRE_FRAME_BYTES`) and `WORKER_MAX_PIPE_FRAME_BYTES` (64 MiB) with geometry validation so 4K/full-res AV1 frames bypass the 16 MiB postcard limit and 30 fps pacing applies; `StandInCapturer` replaces live-display probing in `MediaMode::StandIn`, `RawVideoEncoder` replaces `SoftwareVideoEncoder` / `MacOsVideoToolboxEncoder`, `NativeInputInjector::new` defaults to `new_standin`, and stand-in audio loopback is disabled.
- `crates/perigee-cli/tests/loopback.rs`: verifies `StandIn+Raw` emits valid full `320x180` `BGRA8` frames and zero unsolicited audio.
- Static & test gates: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked` all passed.

### What was not checked
- Live Wayland/PipeWire/broker/uinput capture and input injection (`perigee-host --media follow-seat --codec av1`) on a real seat0 compositor session (no live Wayland/uinput hardware session in test sandbox).
- Live `winit` viewer window event loop (`run_viewer_window`) against a real display server.

<!-- SEALED: Independent pass locked -->

## Contract pass

- **STEP 12A (`TASK-0176`):** Met. `run_viewer_window` accepts `input_tx`, `map_surface_point_to_frame` is implemented and re-exported in `perigee-client`, `is_viewer_exit_chord` replaces `Escape`/`Ctrl+Q` with `Ctrl+Alt+Shift+Q`, `MouseMove`/`MouseButton`/`MouseWheel`/`KeyEvent` forward via non-blocking `try_send`, `run_connect_window` wires `session.input_tx`, and all 3 required unit tests pass.
- **STEP 12B (`TASK-0177`):** Met. `WORKER_MAX_PIPE_FRAME_BYTES` (64 MiB), `WORKER_RAW_FRAME_MAGIC`, `write_worker_frame`, `read_worker_message` binary fast-path + legacy `DisplayLayout` preservation, `WorkerCommand::build_with_options`, `capture-worker --codec <raw|av1>`, `prepare_worker_frame`, elapsed-compensated FPS pacing, `packaging/linux/perigee-host.service` `--codec av1` default, and all 3 required tests pass.
- **STEP 12C (`TASK-0178`):** Met. `BrokerSpawnRequest.codec`, 3-token `SPAWN <output> <mode> <codec>` with legacy 2-token `HostCodec::Raw` fallback, `WorkerCapturer::with_codec`, `CaptureBroker::handle_connection` calling `build_with_options`, `build_follow_seat_media` chaining `.with_codec(codec)`, and both required tests pass.
- **STEP 12D (`TASK-0179`):** Met. `NativeInputInjector::new_standin` (and `new` delegating to `new_standin`), `StandInCapturer` (`320x180`, `is_live_display() == false`), `RawVideoEncoder` in `MediaMode::StandIn`, removal of `SoftwareVideoEncoder` and `MacOsVideoToolboxEncoder`, and both required tests pass.
- **STEP 12E (`TASK-0180`):** Met. `HostSessionEngine::run_capture_loop_with_video` no longer starts stand-in `audio_capturer` loopback, `test_capture_loop_emits_no_standin_audio` and updated daemon/lib/loopback tests assert full `320x180` `RawBgra` frames and zero unsolicited `WireMessage::Audio`.
- **Deferrals / Amendments:** None in `.phased/deferred/` or `.phased/amendments/` for Phase 12.
- **Independent finding origins:**
  - Finding 1 (`test_forced_keyframe_on_packet_loss` in `crates/perigee-host/src/lib.rs:275-291`): `plan` (STEP 12D explicitly removed `SoftwareVideoEncoder` and updated this test to check `LossReport -> force_keyframe_flag`).
  - Finding 2 (`ViewerApp::window_event` input dispatch in `crates/perigee-client/src/window.rs:913-989`): `plan` (STEP 12A scoped tests to the pure mapping helpers because `winit::EventLoop` requires a live display server).

## Finding Triage Cards

### Card 1: `test_forced_keyframe_on_packet_loss` no longer exercises an encoder
- **Class:** `test defect`
- **Origin:** `plan`
- **Location:** `perigee_host` — `crates/perigee-host/src/lib.rs:275-291`
- **Impact:** `synthetic/test-only` (`GstreamerAv1Encoder` already tests `force_keyframe` at `crates/perigee-host/src/encoder_gst.rs:671`; `RawVideoEncoder` always emits keyframes).
- **Fix sketch:** No fix needed; `LossReport -> force_keyframe_flag` is tested here and encoder `force_keyframe` is tested in `encoder_gst.rs`.
- **Recommended disposition:** `[drop]` — Covered by `encoder_gst.rs:671` and STEP 12D contract.

### Card 2: `ViewerApp::window_event` input dispatch has no headless state-machine test
- **Class:** `test defect`
- **Origin:** `plan`
- **Location:** `perigee_client` — `crates/perigee-client/src/window.rs:913-989`
- **Impact:** `synthetic/test-only` (pure coordinate/key/mouse/wheel helpers are tested; only the `ViewerApp` glue between `WindowEvent` and `input_tx` lacks an automated test).
- **Fix sketch:** Extract a `ViewerInputState` helper or `handle_window_event` method decoupled from `ActiveEventLoop` and test `CursorMoved` -> `MouseInput` -> `input_tx` and `KeyboardInput` exit-chord gating (~30 lines in `crates/perigee-client/src/window.rs`).
- **Recommended disposition:** `[backlog]` — Low-risk testability improvement; does not block Phase 12 or live `[USER] 12F` verification.


## Handoff

- **Verdict:** PASS (all automated checks pass; `[USER] 12F` live COSMIC verification pending).
- **Closed:** `BUG-0028`, `BUG-0067`, `BUG-0072`.
- **Open pending `[USER] 12F`:** `BUG-0070` (critical), `BUG-0071` (high), `TASK-0103` (medium).
- **Open (remaining scope):** `BUG-0077` (host fake Opus spam fixed in 12E; `ClipboardChannelHandler` portion deferred to clipboard phase).
- **Filed (`next-phase`):** none.
- **Filed (`backlog` / `post_production`):** `TASK-0181` (low, `perigee_client`: headless state-machine test for `ViewerApp::window_event` input dispatch).
- **Deferred steps to re-split:** none.
- **Decisions / notes for user:** Run `[USER] 12F` on live COSMIC Wayland host to close `BUG-0070`, `BUG-0071`, and `TASK-0103`; run `rktb --path /srv/devshare/Perigee pull` on a host with `rktb-neb-adapter` installed (missing in this environment).
