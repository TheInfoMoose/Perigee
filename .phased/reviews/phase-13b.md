# Phase 13b review

Range: `63280d03f5d4488d07f5f99c37879a4b447a5f30..080e33b805a9eb082577c666a11ebde2875f9a78` (`63280d0..080e33b`)

## Independent pass

### Traced changes
- GStreamer `#[cfg(target_os = "linux")]` gating across `crates/perigee-host/Cargo.toml`, `crates/perigee-host/src/{lib.rs,encoder.rs,daemon.rs}`, `crates/perigee-client/Cargo.toml`, `crates/perigee-client/src/decode.rs`, and `crates/perigee-cli/tests/loopback.rs`.
- Outbound `WireMessage::Channel` non-fatal local wire-encode error handling in `crates/perigee-host/src/daemon.rs` (`send_outbound_channel_message`) and `crates/perigee-client/src/bridge.rs` (`QuicSessionBridge::dispatch_outbound`).
- Clipboard size limits (`MAX_CLIPBOARD_TEXT_BYTES`), oversized image poll backoff (`OVERSIZED_IMAGE_POLL_SKIP_TICKS`), pre-existing clipboard seeding (`seed_local_clipboard`), `spawn_blocking` offload, and `interval_at` startup delay in `crates/perigee-channels/src/clipboard.rs`.
- Client inbound virtual-channel decoupling (`INBOUND_CHANNEL_QUEUE_CAPACITY = 16` worker), premature `WireMessage::Channel` gating before `SessionState::Active`, and `seed_local_clipboard` on `AuthResponse { success: true }` in `crates/perigee-client/src/session.rs`.
- Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked` all exit `0` on `x86_64-unknown-linux-gnu`.
- Checked all 10 changed files for sensitive data (none found) and checked all modified/added tests for weakened assertions (only behavioral update is `test_client_pipeline_clipboard_sync_and_lifecycle` now asserting pre-existing clipboard is seeded rather than emitted on `Active`, matching the new seeding behavior).

### Findings

1. **`crates/perigee-channels/src/clipboard.rs:449-455` and `crates/perigee-channels/src/clipboard.rs:516-523` — `std::sync::Mutex` locked synchronously on Tokio async worker threads**
   - **Class:** `new defect`
   - **Trigger:** `ClipboardChannelHandler::state` was changed from `tokio::sync::Mutex` to `std::sync::Mutex` so `spawn_blocking` tasks (`seed_local_clipboard`, `start_clipboard_monitor`, `handle_remote_clipboard` for `Text`/`Image`) can hold the lock across blocking OS clipboard I/O (`get_text`, `get_image`, `set_text`, `set_image`). While any blocking clipboard call holds `self.state`, an async caller invokes `last_content().await` or `handle_remote_clipboard(ClipboardPayload::Files(_)).await`.
   - **Effect:** `self.state.lock()` synchronously blocks the Tokio async worker thread for the full duration of the slow OS clipboard I/O, stalling sibling async tasks on that worker (and freezing a `current_thread` runtime). Sibling paths (`seed_local_clipboard`, `start_clipboard_monitor`, `Text`, `Image`) all acquire `self.state` inside `spawn_blocking`; only `last_content()` and `ClipboardPayload::Files` lock it directly on the async thread.

2. **`crates/perigee-channels/src/clipboard.rs:531-544` — Oversized local clipboard text (>12 MiB) has no poll backoff**
   - **Class:** `new defect`
   - **Trigger:** The local OS clipboard holds text larger than `MAX_CLIPBOARD_TEXT_BYTES` (12 MiB) while the monitor is active at `DEFAULT_CLIPBOARD_POLL_INTERVAL` (200 ms).
   - **Effect:** Unlike oversized local images (which throttle `backend.get_image()` for `OVERSIZED_IMAGE_POLL_SKIP_TICKS = 10` ticks), oversized text only deduplicates the `warn!` log via `skipped_text_hash`. Every 200 ms tick still calls `guard.backend.get_text()` (pulling and allocating >12 MiB over OS clipboard IPC) and runs `calculate_image_hash(text.as_bytes())` over the full >12 MiB buffer — >60 MiB/s of sustained IPC, allocation, and hashing until the clipboard changes.

3. **`crates/perigee-client/src/session.rs:405-413` (sibling: `crates/perigee-host/src/daemon.rs:530-533`) — `seed_local_clipboard().await` stalls handshake/session startup if OS clipboard reads block**
   - **Class:** `new defect`
   - **Trigger:** `enable_clipboard` is true and the local OS clipboard backend's `get_text()` or `get_image()` is slow/stalled at connect time (e.g., an unresponsive X11/Wayland selection owner).
   - **Effect:** In `perigee-client/src/session.rs:405-413`, `demux_loop` awaits `seed_local_clipboard()` inline inside the `AuthResponse { success: true }` arm before transitioning to `SessionState::Active` or processing any subsequent video/audio/control frames from `wire_rx`. In `perigee-host/src/daemon.rs:530-533`, `run_capture_loop_with_video` awaits `seed_local_clipboard()` before spawning the capture loop and before `PerigeeHostDaemon::handle_connection` (`daemon.rs:1148-1309`) spawns the outbound pump and inbound datagram/stream tasks. (`test_demux_loop_not_stalled_by_slow_clipboard_backend` at `session.rs:1399-1422` only injects delay into `SlowClipboardBackend::set_text`, not `get_text`.)

4. **`crates/perigee-host/src/daemon.rs:1223-1231` and `crates/perigee-host/src/daemon.rs:1273-1281` — Host inbound datagram and uni-stream loops await `route_channel_message` inline**
   - **Class:** `old bug`
   - **Trigger:** A peer sends `WireMessage::Channel(Clipboard(...))` over a QUIC datagram (Task 2) or unidirectional stream (Task 3) while the host OS clipboard backend is slow.
   - **Effect:** Although `handle_remote_clipboard` runs on `spawn_blocking`, awaiting `route_channel_message(vc).await` inline stalls Task 2 (all inbound `InputEvent` and `FrameAck` datagrams) or Task 3 (all inbound `LossReport` / `Disconnect` control messages) until the clipboard write completes. (Normal peers use bidirectional streams in Task 4, which only delays subsequent bi-streams.)

### What I did not check
- Actual cross-compilation and tests for non-Linux targets (`aarch64-apple-darwin`, `x86_64-pc-windows-msvc`) — only `x86_64-unknown-linux-gnu` is installed in `rustup`, so non-Linux `#[cfg(not(target_os = "linux"))]` paths were verified by static code inspection only.
- Live Wayland/X11/macOS/Windows OS clipboard IPC behavior with `arboard::Clipboard` under real hung clipboard owners (tests use `MemoryClipboardBackend` and synthetic `SlowClipboardBackend`).

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step verification
All 5 automated steps (`STEP 13BA`–`STEP 13BE`, `TASK-0189`–`TASK-0193`) completed on round 1 with zero deferrals, zero amendments, and zero scope-lock violations. `[USER] 13BF` (out-of-band CI/audit/`Cargo.toml`/`Cargo.lock`) and `[USER] 13BG` (live COSMIC Wayland verification) remain pending operator execution.

- **STEP 13BA (`TASK-0189`, `perigee-host` GStreamer Linux gating — `BUG-0065`):** Met. `gstreamer*` moved to `[target.'cfg(target_os = "linux")'.dependencies]`, `encoder_gst`/`GstreamerAv1Encoder` gated in `lib.rs`/`encoder.rs`/`daemon.rs`, non-Linux `StandIn` + `HostCodec::Av1` bails with Linux/GStreamer message, `test_standin_raw_codec_does_not_require_gstreamer` added, and `test_standin_raw_and_av1_emit_valid_full_frames_across_all_backends` split across Linux/non-Linux (plan called it `test_standin_uses_non_live_input_and_compact_frames`; coder updated the actual test name cleanly).
- **STEP 13BB (`TASK-0190`, `perigee-client` & `perigee-cli` GStreamer Linux gating — `BUG-0065`):** Met. `gstreamer*` moved to Linux target deps, `decode.rs` gates all GStreamer types/tests while keeping `VideoDecoder`/`ClientVideoDecoder` cross-platform with non-Linux AV1 `Err`, `test_client_video_decoder_raw_bgra_and_unsupported_codecs` added, and `loopback.rs` gates `test_real_host_and_client_av1_roundtrip`, `HostCodec`, and `PixelFormat`.
- **STEP 13BC (`TASK-0191`, `ClipboardChannelHandler` hardening — `BUG-0078`, `BUG-0080`, `BUG-0081`, `BUG-0082`):** Met with findings #1 and #2. `MAX_CLIPBOARD_TEXT_BYTES` and `OVERSIZED_IMAGE_POLL_SKIP_TICKS` exported and re-exported via `pub use clipboard::*;`, `std::sync::Mutex` + `spawn_blocking` offload added for backend I/O, `seed_local_clipboard` + `interval_at` added, image backoff added, and all 4 tests added.
- **STEP 13BD (`TASK-0192`, non-fatal outbound channel drops & host clipboard seed — `BUG-0078`, `BUG-0081`):** Met. `send_outbound_channel_message` (`daemon.rs`) and `QuicSessionBridge::dispatch_outbound` (`bridge.rs`) log and drop `encode_length_prefixed` errors without opening a bi-stream while keeping QUIC transport errors fatal; host calls `seed_local_clipboard().await` before `start_clipboard_monitor`; all 3 tests added.
- **STEP 13BE (`TASK-0193`, client inbound channel worker, `Active` gating, client seed — `BUG-0080`, `BUG-0081`):** Met with finding #3. Bounded `INBOUND_CHANNEL_QUEUE_CAPACITY = 16` worker task tracked in `tasks`, `try_send` drop-on-full, `SessionState::Active` gating, `seed_local_clipboard().await` on `AuthResponse { success: true }`, and updated/new tests passing.

### Independent finding origins
- **Finding 1 (`clipboard.rs:449-455, 516-523`):** Origin `coder` (single `std::sync::Mutex` design came from the plan, which omitted specifying `spawn_blocking` or a separate snapshot lock for `last_content()` and `ClipboardPayload::Files`).
- **Finding 2 (`clipboard.rs:531-544`):** Origin `plan` (STEP 13BC specified `OVERSIZED_IMAGE_POLL_SKIP_TICKS` only for images and only hash-deduplicated `warn!` logging for oversized text; not withdrawn).
- **Finding 3 (`session.rs:405-413`, `daemon.rs:530-533`):** Origin `plan` (STEP 13BE and STEP 13BD explicitly required awaiting `seed_local_clipboard().await` before `SessionState::Active` / `start_clipboard_monitor`; not withdrawn).
- **Finding 4 (`daemon.rs:1223-1231, 1273-1281`):** Origin `pre-existing` (sibling of STEP 13BE's client `demux_loop` decoupling).

### `Advances:` items review (read-only duplicate & closure check)
- No duplicates exist in `.tracker/` for Findings 1–4.
- **Proposed to close:** `BUG-0078`, `BUG-0080`, `BUG-0081`, `BUG-0082` (all 4 code-side clipboard defects resolved and test-verified across STEPS 13BC–13BE).
- **Keep open:** `BUG-0064`, `BUG-0065`, `BUG-0079`, `TASK-0067`, `TASK-0171` (awaiting `[USER] 13BF` CI/audit/lockfile updates and cross-platform CI green run); `FEAT-0006`, `BUG-0070`, `BUG-0071`, `TASK-0103` (awaiting `[USER] 13BG` live COSMIC Wayland verification; `FEAT-0006` also has backlog `TASK-0188`).

## Finding Triage Cards

### Card 1 — `last_content()` and `ClipboardPayload::Files` lock `std::sync::Mutex` on Tokio async worker threads
- **Class:** `new defect`
- **Origin:** `coder`
- **Location:** `perigee_channels` — `crates/perigee-channels/src/clipboard.rs:449-455`, `crates/perigee-channels/src/clipboard.rs:516-523`
- **Impact:** Concrete runtime impact — if a remote peer sends `ClipboardPayload::Files` (or any async caller invokes `last_content()`) while a `spawn_blocking` clipboard read/write holds `self.state` across slow OS IPC, the Tokio async worker thread blocks synchronously (`last_content()` is currently test-only; no producer currently emits `ClipboardPayload::Files`).
- **Fix sketch:** Wrap `last_content()` and `ClipboardPayload::Files` in `tokio::task::spawn_blocking` (or store `last_content` in a separate short-lived lock outside the backend mutex). Blast radius: 1 file (`crates/perigee-channels/src/clipboard.rs`).
- **Recommended disposition:** `[backlog]` — low-probability edge case (non-regression; all `arboard` OS calls are already on `spawn_blocking`), and Phase 13b is already a fix sub-phase.

### Card 2 — Oversized local clipboard text (>12 MiB) lacks poll backoff
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_channels` — `crates/perigee-channels/src/clipboard.rs:531-544`
- **Impact:** Concrete runtime impact — leaving >12 MiB of text on the local clipboard triggers a >12 MiB OS clipboard read, heap allocation, and full-buffer hash every 200 ms (>60 MiB/s sustained churn), though the session stays alive and `warn!` logs once.
- **Fix sketch:** Add `text_backoff_ticks: u32` (matching `image_backoff_ticks` / `OVERSIZED_IMAGE_POLL_SKIP_TICKS`) when `text.len() > MAX_CLIPBOARD_TEXT_BYTES`, resetting on remote clipboard injection or valid/empty text read. Blast radius: 1 file (`crates/perigee-channels/src/clipboard.rs`).
- **Recommended disposition:** `[backlog]` — low-severity performance optimization; session stability (`BUG-0078`) is already enforced.

### Card 3 — `seed_local_clipboard().await` runs inline on handshake/session startup
- **Class:** `new defect`
- **Origin:** `plan`
- **Location:** `perigee_client` (`crates/perigee-client/src/session.rs:405-413`) and `perigee_host` (`crates/perigee-host/src/daemon.rs:530-533`)
- **Impact:** Concrete runtime impact — if the local OS clipboard selection owner is hung at connect time, client `AuthResponse -> Active` and initial video decoding/acks (and host capture-loop + QUIC loop startup) stall until `get_text()`/`get_image()` returns (still cancellable on `Terminated`).
- **Fix sketch:** Move `seed_local_clipboard().await` into the clipboard monitor task before `start_clipboard_monitor` (or bound initial seeding with a short timeout) so session activation and video startup never wait on a hung pasteboard. Blast radius: 2 files (`crates/perigee-client/src/session.rs`, `crates/perigee-host/src/daemon.rs`).
- **Recommended disposition:** `[backlog]` — deliberate plan tradeoff to avoid seed/activation races; only manifests when the OS pasteboard is already hung at connect time.

### Card 4 — Host inbound datagram and uni-stream loops await `route_channel_message` inline
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `perigee_host` — `crates/perigee-host/src/daemon.rs:1223-1231`, `crates/perigee-host/src/daemon.rs:1273-1281`
- **Impact:** Concrete runtime impact — a non-standard/malicious peer sending `WireMessage::Channel` over a QUIC datagram or uni-stream while the host clipboard blocks will stall host `InputEvent`/`FrameAck` (Task 2) or control/`Disconnect` (Task 3) processing (standard Perigee clients send `WireMessage::Channel` over bi-streams in Task 4).
- **Fix sketch:** Route host inbound `WireMessage::Channel` through a bounded `mpsc::channel` + dedicated worker task (mirroring `perigee-client/src/session.rs:160-204`), or reject `WireMessage::Channel` on datagrams/uni-streams. Blast radius: 1 file (`crates/perigee-host/src/daemon.rs`).
- **Recommended disposition:** `[backlog]` — pre-existing low-severity hardening item; standard client traffic uses bi-streams.

## Handoff

- **Verdict:** PASS (all 5 automated steps `STEP 13BA`–`STEP 13BE` met contract on round 1; fmt/clippy/tests green on Linux).
- **Closed:** `BUG-0078`, `BUG-0080`, `BUG-0081`, `BUG-0082`.
- **Next-phase findings:** none.
- **Backlog findings (pending, low):**
  - `BUG-0084` (`perigee_channels`): offload `last_content()` and `ClipboardPayload::Files` off direct async-thread `std::sync::Mutex::lock()`.
  - `BUG-0085` (`perigee_channels`): add poll backoff for oversized (>12 MiB) local clipboard text in `poll_local_clipboard`.
  - `BUG-0086` (`perigee_client`/`perigee_host`): move `seed_local_clipboard()` off inline handshake/session startup path.
  - `BUG-0087` (`perigee_host`): decouple host inbound datagram/uni-stream loops from inline `route_channel_message` awaits.
- **Deferred steps to re-split:** none.
- **Pending operator actions (before closing remaining items):**
  - `[USER] 13BF`: `.cargo/audit.toml`, `Cargo.toml`/`Cargo.lock` (`arboard` `wayland-data-control`, `curve25519-dalek`, `pin-project-lite`), and `.github/workflows/{ci,release}.yml` (`BUG-0064`, `BUG-0065`, `BUG-0079`, `TASK-0067`, `TASK-0171`).
  - `[USER] 13BG`: live COSMIC Wayland verification (`FEAT-0006`, `BUG-0070`, `BUG-0071`, `TASK-0103`).
- **Next step:** run `[USER] 13BF` and `[USER] 13BG`, then open a fresh `Neon High` session with `/phase-plan` for Phase 14.
