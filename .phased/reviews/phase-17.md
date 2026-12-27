# Phase 17 review

Range: `77f9f7f43836751868aea5a301a911b5ae20c141..7f056d01110b436264a77ae05490d1903b0c4a67`

## Independent pass

Verified locally on Linux (`x86_64-unknown-linux-gnu`): `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked` all exited `0`. Audited every changed code hunk in full (`Cargo.toml`, `Cargo.lock`, `perigee-protocol`, `perigee-host`, `perigee-client`, `perigee-cli`) and cross-checked Windows FFI calls against the locked `windows = "0.62.2"` crate source and `rustc --edition=2024`. No sensitive data found in the diff.

### Findings

1. **Windows compile error (`E0061`): `crate::encode_ppm(&frame)` called with 1 argument instead of 5**
   - **Location:** `crates/perigee-host/src/host.rs:912`
   - **Class:** `new defect`
   - **Trigger:** Compiling `perigee-host` on `target_os = "windows"` (any Windows build or `windows-latest` CI job).
   - **Effect:** Fails to compile. `crate::encode_ppm` (`crates/perigee-host/src/ppm.rs:9-15`) takes `(width: u32, height: u32, stride: u32, format: PixelFormat, data: &[u8])` (as called on Linux at `crates/perigee-host/src/host.rs:779-785`), not `&CapturedFrame`.

2. **Windows compile error (`E0508`): moving `ManuallyDrop` fields out of non-`Copy` `[MFT_OUTPUT_DATA_BUFFER; 1]`**
   - **Location:** `crates/perigee-host/src/encoder_mf.rs:685-686` and sibling `crates/perigee-client/src/decode_mf.rs:757-758`
   - **Class:** `new defect`
   - **Trigger:** Compiling `perigee-host` or `perigee-client` on `target_os = "windows"`.
   - **Effect:** Fails to compile with `error[E0508]: cannot move out of type [MFT_OUTPUT_DATA_BUFFER; 1], a non-copy array` (reproduced with `rustc --edition=2024`; `MFT_OUTPUT_DATA_BUFFER` in `windows-0.62.2` derives `Clone`, not `Copy`). Both sites must destructure `let [out_buf] = out_buffers;` or use `ManuallyDrop::take(&mut out_buffers[0].pSample)`.

3. **Windows unit test failure on non-1920x1080 desktops: `virtual_desktop_bounds()` queries live `GetSystemMetrics` for headless `WindowsSendInputInjector::new`**
   - **Location:** `crates/perigee-host/src/backends/windows.rs:2275-2322` and `crates/perigee-host/src/backends/windows.rs:3426-3437`
   - **Class:** `new defect`
   - **Trigger:** Running `cargo test -p perigee-host` on any Windows machine or `windows-latest` CI runner whose virtual desktop is not `0,0 1920x1080`.
   - **Effect:** `WindowsSendInputInjector::new(1280, 720)` + `set_screen_size(1920, 1080)` leaves `output_layout.virtual_desktop == None`. On Windows, `virtual_desktop_bounds()` ignores `self.live_injection_enabled == false` and calls live `GetSystemMetrics(SM_*VIRTUALSCREEN)`, returning the runner/host desktop bounds (e.g., `1024x768`) instead of `1920x1080` and failing the test assertion at `windows.rs:3429-3437`.

4. **Media Foundation async MFTs (`MFT_ENUM_FLAG_HARDWARE` / `MFT_ENUM_FLAG_ASYNCMFT`) unlocked but driven synchronously without `IMFMediaEventGenerator`**
   - **Location:** `crates/perigee-host/src/encoder_mf.rs:335-338, 491-497, 636-684` and sibling `crates/perigee-client/src/decode_mf.rs:368-371, 599-605, 707-756`
   - **Class:** `new defect`
   - **Trigger:** Activating any hardware MFT (`MFT_ENUM_FLAG_HARDWARE` — NVENC/QSV/AMF/DXVA) or async software MFT (`MFT_ENUM_FLAG_ASYNCMFT`) on Windows and encoding or decoding frames.
   - **Effect:** Both encoder and decoder set `MF_TRANSFORM_ASYNC_UNLOCK = 1` on async MFTs, then invoke `ProcessInput` and `ProcessOutput` directly without polling `IMFMediaEventGenerator::GetEvent` for `METransformNeedInput` / `METransformHaveOutput`. Under the Windows Media Foundation Async MFT contract, synchronous `ProcessInput`/`ProcessOutput` returns `MF_E_NOTACCEPTING` / `E_UNEXPECTED`, preventing hardware encode/decode (and any async software MFT) from functioning.

5. **Media Foundation `MF_E_TRANSFORM_NEED_MORE_INPUT` treated as fatal error and tears down active MFT (`*active = None`)**
   - **Location:** `crates/perigee-host/src/encoder_mf.rs:529-555, 709-713, 995-998` and sibling `crates/perigee-client/src/decode_mf.rs:789-793, 1013-1015`
   - **Class:** `new defect`
   - **Trigger:** Any MFT (such as Microsoft's `CMSH264EncoderMFT`, `CMSH264DecoderMFT`, or AV1 Video Extension) requiring >=1 buffered input frame before emitting its first output sample (also worsened in `encoder_mf.rs:552` because `CODECAPI_AVLowLatencyMode` is set *after* `SetOutputType`/`SetInputType`).
   - **Effect:** `pull_output` returns `Err` on `MF_E_TRANSFORM_NEED_MORE_INPUT`, and the worker drops `*active = None`. The next frame opens a fresh MFT without prior SPS/PPS/IDR or lookahead state, causing a permanent failure loop where frames never decode or encode.

6. **Media Foundation `activate_and_configure` leaks activated MFT on configuration failure, and encoder fabricates `is_keyframe: true`**
   - **Location:** `crates/perigee-host/src/encoder_mf.rs:486-563, 974, 993` and sibling `crates/perigee-client/src/decode_mf.rs:594-655`
   - **Class:** `new defect`
   - **Trigger:** (a) Any candidate whose `ActivateObject()` succeeds but `SetOutputType`/`SetInputType`/`select_nv12_output_type` fails; (b) an encoder MFT ignoring `CODECAPI_AVEncVideoForceKeyFrame`.
   - **Effect:** (a) Early `?` returns skip `item.activate.ShutdownObject()`, leaking COM/GPU encoder or decoder instances; (b) `encoder_mf.rs:974, 993` returns `is_keyframe || need_keyframe`, tagging delta frames as `is_keyframe: true` on the wire even when `MFSampleExtension_CleanPoint` is `0`.

7. **DXGI live capture ignores `tex_desc.Format` (hardcodes 4-bpp `PixelFormat::Bgra8`) and drops cached fallback frame on transient recovery failure**
   - **Location:** `crates/perigee-host/src/backends/windows.rs:1320-1373` and `crates/perigee-host/src/backends/windows.rs:1223-1238, 1410-1422`
   - **Class:** `new defect`
   - **Trigger:** (a) Capturing an `R8G8B8A8_UNORM` or HDR (`R16G16B16A16_FLOAT` / `R10G10B10A2_UNORM`) Windows output; (b) transient `DXGI_ERROR_ACCESS_LOST` (e.g., UAC/secure desktop) where recovery attempt 1 fails and attempt 2 succeeds.
   - **Effect:** (a) `capture_live_frame` copies `tex_desc.Width * 4` bytes and labels the frame `PixelFormat::Bgra8` without checking `map_dxgi_format_to_wire(tex_desc.Format.0 as u32)`, causing R/B channel swaps on RGBA outputs or corrupted half-width frames on 8-bpp HDR outputs; (b) `reinitialize_live_session(cached)` drops `cached` when attempt 1 fails, and subsequent retries in the `live_session.is_none()` branch pass `None`, losing cached-frame fallback on an idle desktop.

8. **Off-by-one periodic keyframe check forces early keyframe / pipeline rebuild on frame `keyframe_interval` (e.g., frame 60 instead of 61)**
   - **Location:** `crates/perigee-host/src/encoder_gst.rs:474-478` and sibling `crates/perigee-host/src/encoder_mf.rs:943-947`
   - **Class:** `new defect`
   - **Trigger:** Encoding >= `keyframe_interval` (default 60) frames with `GstreamerVideoEncoder` or `MediaFoundationVideoEncoder`.
   - **Effect:** Frame 1 (`frame_idx == 0`) is a keyframe; `next_frame_number.is_multiple_of(keyframe_interval)` fires at frame 60 (`frame_idx == 59`), one frame before the encoder's configured GOP (`key-int-max` / `gop-size` / `kf-max-dist` = 60, which emits naturally on frame 61). On GStreamer encoders that ignore `GstForceKeyUnit` (e.g., older `av1enc`), `encode_with_keyframe_retry` tears down and rebuilds the entire pipeline every 59 frames. Should be `(next_frame_number - 1).is_multiple_of(keyframe_interval)`.

### Not Checked
- Live compilation or test execution on a `windows-latest` or `macos-latest` toolchain/host (only `x86_64-unknown-linux-gnu` target is installed locally).
- Live end-to-end streaming against real Windows DXGI Desktop Duplication, Windows Media Foundation HW/SW MFTs, Win32 `SendInput`, or DX12 `wgpu` presentation.
- Live Wayland VA-API hardware encode/decode (`vaav1enc`, `vah264enc`, `vaav1dec`, `vah264dec`) under a real compositor session.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step & Interface Compliance (`.phased/interfaces/phase-17.md`, `STEP 17A`–`17G`)
- **STEP 17A (`TASK-0215` — closed):** Met. `Cargo.toml` features, `crates/perigee-client/Cargo.toml` Windows-only `windows` dep (keeping `gstreamer*` Linux-only), offline `Cargo.lock` sync, and `perigee_protocol::negotiate_video_codec` + tests match `§1.1`, `§1.2`, `§2.1`, and `§4`.
- **STEP 17B (`TASK-0216` — closed):** Structurally met (`connect_live`, pitch-copy/monitor-list helpers, re-exports, cross-platform tests), with **Finding #7** (`origin: coder`): `capture_live_frame` ignores `tex_desc.Format` instead of mapping via `map_dxgi_format_to_wire`, and drops the cached fallback frame on transient recovery failure.
- **STEP 17C (`TASK-0217` — closed):** Keyboard translation and multi-monitor math met, with **Finding #3** (`origin: plan` + `coder`): `§2.3` / `STEP 17C` required `virtual_desktop_bounds()` to fall back to `GetSystemMetrics` when no layout is set without gating on `live_injection_enabled`, causing the new test at `windows.rs:3426-3437` to fail on any Windows runner/host whose desktop is not `1920x1080`.
- **STEP 17D (`TASK-0218` — closed):** `bgra_or_rgba_to_nv12`, Linux `GstreamerVideoEncoder` H.264/AV1, `.rocket/components/perigee_host.toml`, and cross-platform tests met; Windows `encoder_mf.rs` has **Findings #2, #4, #5, #6** (`origin: coder`; #4 also `plan` gap for not specifying `IMFMediaEventGenerator` alongside `MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT`), plus **Finding #8** (`origin: plan` — `§2.4` and `STEP 17D` explicitly specified `frame_counter.is_multiple_of(keyframe_interval as u64)`).
- **STEP 17E (`TASK-0219` — closed):** `nv12_to_bgra8`, Linux `GstreamerVideoDecoder`, `ClientVideoDecoder::supported_codecs`, `SessionConfig::resolved_supported_codecs`, `.rocket/components/perigee_client.toml`, and tests met; Windows `decode_mf.rs` shares **Findings #2, #4, #5, #6** (`origin: coder`; #4 also `plan`).
- **STEP 17F (`TASK-0220` — closed):** `HostCodec::H264`, `host_offered_video_codecs`, `serve_connection` negotiation, worker/broker plumbing, and Windows `build_live_media`/`outputs` met; **Finding #1** (`origin: coder`): `crates/perigee-host/src/host.rs:912` calls `crate::encode_ppm(&frame)?` with 1 argument instead of 5 (guaranteed Windows compile error `E0061`).
- **STEP 17G (`TASK-0221` — closed):** Met. CLI `--codec` help updated and both Linux H.264 roundtrip and AV1→H.264 negotiation/rejection loopback tests pass.
- **`[USER] 17H`:** Not yet executed; blocked on fixing Windows compile/test blockers (#1–#3) and Media Foundation runtime blockers (#4–#5) in a `Phase 17b` fix pass before pushing for Windows CI and live Windows↔Linux testing.
- **Deferrals / Amendments:** Zero Phase 17 steps deferred; zero amendments recorded.
- **Uncommitted deliverables:** None (`git status --short` was clean before creating this review file).

### Origin Assignment for Independent Findings
| Finding | Origin | Notes |
| :---: | :---: | :--- |
| #1 | `coder` | Wrong `encode_ppm` arity in `#[cfg(target_os = "windows")]` arm (`host.rs:912`) |
| #2 | `coder` | `E0508` move out of `[MFT_OUTPUT_DATA_BUFFER; 1]` in `encoder_mf.rs` & `decode_mf.rs` |
| #3 | `plan` + `coder` | `§2.3` specified unconditional `GetSystemMetrics` fallback; test asserts `1920x1080` on `WindowsSendInputInjector::new` |
| #4 | `plan` + `coder` | `STEP 17D`/`17E` specified `MFT_ENUM_FLAG_HARDWARE` + `MFT_ENUM_FLAG_ASYNCMFT` without specifying async `IMFMediaEventGenerator` loop; coder unlocked async MFTs but drove them synchronously |
| #5 | `coder` | `MF_E_TRANSFORM_NEED_MORE_INPUT` bails & drops `*active = None` (`encoder_mf.rs` & `decode_mf.rs`); `CODECAPI_AVLowLatencyMode` set after `SetOutputType`/`SetInputType` in `encoder_mf.rs` |
| #6 | `coder` | Missing `ShutdownObject()` on `activate_and_configure` error paths; `is_keyframe || need_keyframe` fabricates keyframes in `encoder_mf.rs` |
| #7 | `coder` | `capture_live_frame` ignores `tex_desc.Format` and drops cached frame on transient recovery failure |
| #8 | `plan` | `§2.4` / `STEP 17D` explicitly specified `frame_counter.is_multiple_of(keyframe_interval as u64)` (1-based off-by-one); not withdrawn |

### Nebulous Lifecycle Stage Check
- `.tracker/project.toml` `active_phase`: `production` (matches plan header `**Nebulous stage:** production`).
- Roadmap exit criterion (`production → post_production`): requires Phases 15–18 complete and user-verified (Phase 17 Windows path still needs `17b` + `[USER] 17H`; Phase 18 TUI not started; git tag `v0.0.3-rc1`).
- **Stage transition proposed:** None — remain in `production`.

### Rocket Bench Hierarchy Check
- Ran `rktb --path /srv/devshare/Perigee audit --strict`: exited `0`, **zero `[ERROR]`**, **zero `[WARN] HierarchyDrift`**.
- `.rocket/components/perigee_host.toml` and `.rocket/components/perigee_client.toml` cleanly include `encoder_mf.rs` and `decode_mf.rs`; `.rocket/project.toml` containment/dependency edges intact.

### `Advances:` Items Proposed to Close
- **None.** Keep `FEAT-0010`, `BUG-0097`, `BUG-0098`, and `TASK-0067` open until `Phase 17b` fixes the Windows compile/test/MF blockers and `[USER] 17H` confirms green cross-platform CI + live Windows↔Linux verification.

---

## Finding Triage Cards

### Card 1 — Windows compile error (`E0061`): `encode_ppm(&frame)` wrong arity in `HostTool::Snapshot`
- **Class:** `new defect` | **Severity:** `critical` | **Origin:** `coder`
- **Location:** `perigee_host` (`crates/perigee-host/src/host.rs:912`)
- **Impact:** Runtime/build blocker — `perigee-host` fails to compile on Windows (`windows-latest` CI and any Windows host).
- **Fix sketch:** Pass all 5 arguments matching the Linux arm (`host.rs:779-785`): `crate::encode_ppm(frame.width, frame.height, frame.stride, frame.pixel_format, &frame.data)?`. Blast radius: 1 file (`host.rs`).
- **Recommended disposition:** `[next-phase]` (scope `perigee_host`) — immediate Windows CI blocker.

### Card 2 — Windows compile error (`E0508`): moving `ManuallyDrop` fields out of `[MFT_OUTPUT_DATA_BUFFER; 1]`
- **Class:** `new defect` | **Severity:** `critical` | **Origin:** `coder`
- **Location:** `perigee_host` (`crates/perigee-host/src/encoder_mf.rs:685-686`) & `perigee_client` (`crates/perigee-client/src/decode_mf.rs:757-758`)
- **Impact:** Runtime/build blocker — both `perigee-host` and `perigee-client` fail to compile on Windows (`windows-latest` CI).
- **Fix sketch:** Destructure `let [out_buf] = out_buffers;` before `ManuallyDrop::into_inner(out_buf.pSample)` / `out_buf.pEvents` (or use `ManuallyDrop::take`). Blast radius: 2 files (`encoder_mf.rs`, `decode_mf.rs`).
- **Recommended disposition:** `[next-phase]` (scope `perigee_host`, referencing sibling `decode_mf.rs`) — immediate Windows CI blocker.

### Card 3 — Windows unit test failure on non-1920x1080 desktops (`virtual_desktop_bounds()` calls live `GetSystemMetrics` in non-live test mode)
- **Class:** `new defect` | **Severity:** `high` | **Origin:** `plan` + `coder`
- **Location:** `perigee_host` (`crates/perigee-host/src/backends/windows.rs:2275-2322, 3426-3437`)
- **Impact:** CI/test blocker — `test_win32_multimonitor_normalized_and_negative_origin_pointer_mapping` fails on `windows-latest` (1024x768) and any Windows machine not at `0,0 1920x1080`; non-live `WindowsSendInputInjector::new` also leaks host screen metrics into unit tests.
- **Fix sketch:** Gate the `GetSystemMetrics(SM_*VIRTUALSCREEN)` fallback in `virtual_desktop_bounds()` on `self.live_injection_enabled` so `WindowsSendInputInjector::new` deterministically uses `screen_width`/`screen_height` unless `set_output_layout` is called. Blast radius: 1 file (`windows.rs`).
- **Recommended disposition:** `[next-phase]` (scope `perigee_host`) — guaranteed `windows-latest` CI test failure.

### Card 4 — Media Foundation async MFTs unlocked but driven synchronously without `IMFMediaEventGenerator`
- **Class:** `new defect` | **Severity:** `high` | **Origin:** `plan` + `coder`
- **Location:** `perigee_host` (`crates/perigee-host/src/encoder_mf.rs:335-338, 491-497, 636-684`) & `perigee_client` (`crates/perigee-client/src/decode_mf.rs:368-371, 599-605, 707-756`)
- **Impact:** Concrete Windows runtime failure — all Windows HW MFTs (`MFT_ENUM_FLAG_HARDWARE`) and async SW MFTs fail (`MF_E_NOTACCEPTING`/`E_UNEXPECTED`) when `ProcessInput`/`ProcessOutput` is called without draining `METransformNeedInput`/`METransformHaveOutput` via `IMFMediaEventGenerator`.
- **Fix sketch:** Detect `is_async` from `MF_TRANSFORM_ASYNC`; either implement the `IMFMediaEventGenerator` event-driven loop (`METransformNeedInput`/`METransformHaveOutput`/`METransformDrainComplete`) for async MFTs (required for HW MFTs) or restrict synchronous mode strictly to `MFT_ENUM_FLAG_SYNCMFT` when `IMFMediaEventGenerator` is unavailable. Blast radius: 2 files (`encoder_mf.rs`, `decode_mf.rs`).
- **Recommended disposition:** `[next-phase]` (scope `perigee_host`, covering sibling `decode_mf.rs`) — required for real Windows HW/SW Media Foundation streaming in `[USER] 17H`.

### Card 5 — Media Foundation `MF_E_TRANSFORM_NEED_MORE_INPUT` bails and tears down active MFT (`*active = None`)
- **Class:** `new defect` | **Severity:** `high` | **Origin:** `coder`
- **Location:** `perigee_host` (`crates/perigee-host/src/encoder_mf.rs:529-555, 709-713, 995-998`) & `perigee_client` (`crates/perigee-client/src/decode_mf.rs:789-793, 1013-1015`)
- **Impact:** Concrete Windows runtime failure — buffered MFTs (`CMSH264EncoderMFT`, `CMSH264DecoderMFT`, AV1 Video Extension) returning `MF_E_TRANSFORM_NEED_MORE_INPUT` on initial frame(s) have their MFT destroyed (`*active = None`), preventing decode/encode from ever starting.
- **Fix sketch:** Set `CODECAPI_AVLowLatencyMode` before `SetOutputType`/`SetInputType` (plus `MFT_MESSAGE_COMMAND_DRAIN` or bounded prime/retry on initial frames without destroying `*active`), and never drop `*active` on `MF_E_TRANSFORM_NEED_MORE_INPUT`. Blast radius: 2 files (`encoder_mf.rs`, `decode_mf.rs`).
- **Recommended disposition:** `[next-phase]` (scope `perigee_host`, covering sibling `decode_mf.rs`) — required for real Windows H.264/AV1 encode/decode in `[USER] 17H`.

### Card 6 — Media Foundation `activate_and_configure` leaks activated MFT on error, and encoder fabricates `is_keyframe: true`
- **Class:** `new defect` | **Severity:** `medium` | **Origin:** `coder`
- **Location:** `perigee_host` (`crates/perigee-host/src/encoder_mf.rs:486-563, 974, 993`) & `perigee_client` (`crates/perigee-client/src/decode_mf.rs:594-655`)
- **Impact:** Concrete Windows runtime risk — failed candidate probes leak GPU/COM MFT handles (missing `ShutdownObject()`), and `is_keyframe || need_keyframe` falsely marks delta frames as keyframes when an encoder ignores `CODECAPI_AVEncVideoForceKeyFrame`, causing client decode stalls/corruption after packet loss.
- **Fix sketch:** Wrap `item.activate` in a drop guard during `activate_and_configure` that calls `ShutdownObject()` unless disarmed on `Ok`; report actual `MFSampleExtension_CleanPoint` (rebuilding/re-priming on forced-keyframe miss rather than OR-ing `need_keyframe`). Blast radius: 2 files (`encoder_mf.rs`, `decode_mf.rs`).
- **Recommended disposition:** `[next-phase]` (scope `perigee_host`, covering sibling `decode_mf.rs`) — cheap fix inside the same files already modified for Cards #2/#4/#5.

### Card 7 — DXGI live capture ignores `tex_desc.Format` and drops cached fallback frame on transient recovery failure
- **Class:** `new defect` | **Severity:** `medium` | **Origin:** `coder`
- **Location:** `perigee_host` (`crates/perigee-host/src/backends/windows.rs:1223-1238, 1320-1373, 1410-1422`)
- **Impact:** Concrete Windows runtime bug on RGBA/HDR monitors (R/B swap or corrupted 8-bpp half-width frames) and during transient UAC/secure-desktop `ACCESS_LOST` recovery (loses cached frame after attempt 1 fails).
- **Fix sketch:** Validate `tex_desc.Format` via `map_dxgi_format_to_wire` (rejecting unsupported >4-bpp HDR formats explicitly with a clear error instead of corrupting pixels, and tagging `Rgba8` vs `Bgra8` accurately), and preserve `cached` across `reinitialize_live_session` retries. Blast radius: 1 file (`windows.rs`).
- **Recommended disposition:** `[backlog]` (scope `perigee_host`) — SDR `B8G8R8A8_UNORM` works without it, though easy to fold into `next-phase` (`windows.rs` is already edited for Card #3).

### Card 8 — Off-by-one periodic keyframe check forces early keyframe / pipeline rebuild on frame `keyframe_interval` (frame 60 instead of 61)
- **Class:** `new defect` | **Severity:** `low` | **Origin:** `plan`
- **Location:** `perigee_host` (`crates/perigee-host/src/encoder_gst.rs:474-478`, `crates/perigee-host/src/encoder_mf.rs:943-947`)
- **Impact:** Concrete runtime overhead — on Linux software `av1enc` (which ignores `GstForceKeyUnit`), triggers a full GStreamer pipeline teardown/rebuild every 59 frames (1 frame before GOP=60 naturally emits a keyframe).
- **Fix sketch:** Use `(next_frame_number - 1).is_multiple_of(keyframe_interval)` (frames 1, 61, 121, ... matching 0-based GOP `frame_idx % 60 == 0`). Blast radius: 2 files (`encoder_gst.rs`, `encoder_mf.rs`).
- **Recommended disposition:** `[backlog]` (scope `perigee_host`) — low-severity performance/churn defect, non-blocking for CI or live verification.

### Operator Windows CI Log Addendum (Post-Approval)
- Windows CI confirmed `E0061` (Card 1 → `BUG-0104`), `E0508` (Card 2 → `BUG-0105`), and reported one additional Windows compile error filed as `BUG-0106` (`critical`, `next-phase`):
  - `error[E0502]` at `crates/perigee-host/src/backends/windows.rs:1272,1293,1338`: `DxgiFrameGuard { duplication: &session.duplication }` holds an immutable borrow of `*session` across `session.ensure_staging_texture(&tex_desc)?` and `session.last_frame = Some(...)`. Fix by storing an owned cloned `IDXGIOutputDuplication` handle inside `DxgiFrameGuard` (or split-borrowing fields).
- Non-blocking pre-existing Windows manifest warnings observed in CI log: `cargo::unused_dependencies` for `zeroize` in `crates/perigee-common/Cargo.toml:16` and `tracing` in `crates/perigee-snapshots/Cargo.toml:13`.

---

## Handoff

- **Verdict:** FAIL — needs `Phase 17b` fix pass before `[USER] 17H` Windows CI & live Windows↔Linux verification.
- **Nebulous stage:** `production` (no transition executed; `production → post_production` waits on Phases 15–18).
- **Deferred steps to re-split:** None (`STEP 17A`–`17G` all closed; `[USER] 17H` still pending).
- **Advances items kept open:** `FEAT-0010`, `BUG-0097`, `BUG-0098`, `TASK-0067` (re-verify in `[USER] 17H` after `17b`).
- **Next-phase (`production`, `pending`):**
  - `BUG-0104` [critical, `perigee_host`]: Windows `E0061` in `host.rs:912` (`encode_ppm(&frame)` wrong arity).
  - `BUG-0105` [critical, `perigee_host`]: Windows `E0508` moving `ManuallyDrop` out of `[MFT_OUTPUT_DATA_BUFFER; 1]` (`encoder_mf.rs:685-686`, `decode_mf.rs:757-758`).
  - `BUG-0106` [critical, `perigee_host`]: Windows `E0502` (`DxgiFrameGuard` borrows `&session.duplication` across `ensure_staging_texture`/`last_frame`, `windows.rs:1272,1293,1338`).
  - `BUG-0107` [high, `perigee_host`]: Windows test fails on non-1920x1080 desktops (`virtual_desktop_bounds()` calls live `GetSystemMetrics` when `!live_injection_enabled`, `windows.rs:2275-2322,3426-3437`).
  - `BUG-0108` [high, `perigee_host`]: MF async MFTs unlocked but driven synchronously without `IMFMediaEventGenerator` (`encoder_mf.rs`, `decode_mf.rs`).
  - `BUG-0109` [high, `perigee_host`]: MF `MF_E_TRANSFORM_NEED_MORE_INPUT` bails & tears down `*active = None`; encoder sets `CODECAPI_AVLowLatencyMode` after media types (`encoder_mf.rs`, `decode_mf.rs`).
  - `BUG-0110` [medium, `perigee_host`]: MF `activate_and_configure` leaks MFT on error (no `ShutdownObject`); `encoder_mf.rs` fabricates `is_keyframe: true` via `|| need_keyframe`.
- **Backlog (`backlog`, `pending`):**
  - `BUG-0111` [medium, `perigee_host`]: DXGI `capture_live_frame` ignores `tex_desc.Format` and drops cached frame on transient recovery failure (`windows.rs`).
  - `BUG-0112` [low, `perigee_host`]: Off-by-one periodic keyframe interval fires at frame 60 instead of 61 (`encoder_gst.rs:474-478`, `encoder_mf.rs:943-947`).
- **CI note:** Windows CI also emitted 2 pre-existing `cargo::unused_dependencies` warnings (`zeroize` in `perigee-common/Cargo.toml`, `tracing` in `perigee-snapshots/Cargo.toml`).
- **Decisions for user:** None pending; open a fresh `Neon High` session with `/phase-plan` for `Phase 17b` (flag `Carbon` for MF async `IMFMediaEventGenerator` FFI if desired).
