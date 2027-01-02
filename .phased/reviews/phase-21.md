# Phase 21 review

Range: `005b0695e95839a6868ddaab093b52f32a1395a7..390442f66c01ef412d936d84eca3bf1441e760bd`

Changed code files reviewed in full:
- `crates/perigee-host/src/encoder_mf.rs`
- `crates/perigee-client/src/decode.rs`
- `crates/perigee-client/src/session.rs`
- `crates/perigee-cli/tests/loopback.rs`

## Independent pass

### Findings

1. **`crates/perigee-client/src/decode.rs:677-702` — Corrupt or slice-less initial keyframe permanently downgrades VA-API hardware decoding to software**
   - **Class:** `regression`
   - **Trigger:** On Linux with a VA-API hardware decoder (`vah264dec` or `vaav1dec`), before any frame has decoded (`has_decoded_frame == false`), the decoder receives an initial frame marked `is_keyframe = true` that is corrupt or contains no decodable slice (e.g., damaged wire packet, corrupt AV1 payload as in `test_session_pipeline_handles_corrupt_av1_without_crashing`, or an SPS/PPS-only access unit), followed by `MAX_GST_CONSECUTIVE_BUFFERED_FRAMES` (6) non-outputting frames (either delta frames or additional corrupt keyframes).
   - **Effect:** On the 7th consecutive non-error empty pull, `GstDecodeBufferingState::on_non_error_timeout` returns `GstDecodeBufferingAction::TearDownAndFallbackToSoftware`. In `GstreamerVideoDecoder::decode_optional` (`decode.rs:683-701`), even when `frame.is_keyframe == true` and the software probe `sw_decoder.decode_once(frame)` **fails** (proving the input itself is un-decodable in software too), or when `frame.is_keyframe == false` and no software probe runs at all, control falls through unconditionally to `self.fallback_to_software(&stall_err)?` (`decode.rs:700`). This permanently switches `self.element_name` from `vah264dec`/`vaav1dec` to software for the rest of the session. At `<base>` (`005b0695`), `ClientVideoDecoder::decode_optional` delegated to `GstreamerVideoDecoder::decode()`, which on `TimeoutOrInput` (`decode.rs:594-616`) only switched to software when `sw_decoder.decode_once(frame)` succeeded, preserving VA-API hardware decoding on corrupt initial input (the invariant tested by `test_should_fallback_to_software_preserves_vaav1dec_on_corrupt_or_orphaned_frames`).
   - **Related test defect (`crates/perigee-client/src/decode.rs:1833-1865`):** Section 5 of `test_gstreamer_h264_decode_optional_preserves_sps_pps_and_recovers_bounded_stall` feeds an un-decodable `sps_pps_payload` (`is_keyframe = true`, no IDR slice) followed by 6 AUD NALs and asserts `!is_hardware_decoder_element(hw_stall.active_element_name())`, codifying HW→SW downgrade on input that software cannot decode either.

2. **`crates/perigee-host/src/encoder_mf.rs:267-274` — `H264AnnexBParamSetCache` inserts SPS/PPS before leading AUD when preceded by Annex-B `zero_byte` padding**
   - **Class:** `new defect`
   - **Trigger:** An H.264 Annex-B IDR access unit missing SPS/PPS that begins with one or more leading `0x00` padding bytes before an Access Unit Delimiter (e.g., `00 00 00 00 01 09 10 00 00 00 01 65 ...`, valid under ITU-T H.264 Annex B §B.2).
   - **Effect:** `parse_annex_b_nal_units` records the AUD NAL with `start == 1` (at `[0, 0, 0, 1]`). The AUD offset loop checks `nal.nal_type == H264_NAL_TYPE_AUD && nal.start == aud_insert_offset` starting from `aud_insert_offset = 0`, fails `1 == 0`, leaves `aud_insert_offset = 0`, and prepends cached SPS/PPS before the AUD (`[SPS][PPS][0x00][AUD][IDR]`), violating H.264 §7.4.1.2.3 ordering where AUD must be the first NAL unit of the access unit.

3. **`crates/perigee-cli/tests/loopback.rs:1267-1413` — H.264 sustained + dynamic resize loopback test does not assert absence of decode stalls or `LossReport` recovery loops**
   - **Class:** `test defect`
   - **Trigger:** A regression causing mid-stream or post-resize GStreamer `appsink` stalls, pipeline teardowns, or `LossReport` bursts that still manage to deliver 5 decoded frames within each 15-second timeout window.
   - **Effect:** `test_real_host_and_client_h264_sustained_and_resize_roundtrip` only checks frame count (`>= 5` initial and `>= 5` post-resize) within 15s timeouts and does not assert decode latency bounds or zero `LossReport`/stall events, so it could pass with a broken stall-avoidance path.

### What was traced and verified
- Read every diff hunk across all 4 changed code files and traced against `<base>` (`005b0695`).
- Verified `H264AnnexBParamSetCache` handling of 3-byte/4-byte start codes, emulation-prevention `00 00 03`, SPS/PPS updates, AUD ordering, `MF_E_TRANSFORM_STREAM_CHANGE` cache clearing, and non-IDR passthrough.
- Verified Windows MF API symbols (`CODECAPI_AVEncMPVDefaultBPictureCount`, `MF_MT_MPEG2_PROFILE`, `eAVEncH264VProfile_Base`) against the locked `windows` crate sources in the local Cargo registry cache (`0.62.2` / `0.101.0`).
- Checked `GstreamerVideoDecoder::decode_optional` state transitions (`GstDecodeBufferingState`, `appsink` drain loop capped at `APPSINK_MAX_BUFFERS`, pipeline teardown/rebuild, `ClientVideoDecoder` Linux delegation) and `ClientSessionPipeline::demux_loop` interaction (`Ok(None)` skipping `FrameAck` and `LossReport`).
- Checked for sensitive data (hosts, IPs, emails, tokens, internal paths) across all diffs: none found.
- Ran `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and targeted unit/loopback tests (`perigee-host` `encoder_mf`, `perigee-client` `decode` + `test_session_pipeline_handles_corrupt_av1_without_crashing`, `perigee-cli` `test_real_host_and_client_h264_sustained_and_resize_roundtrip`): all exited 0.

### What was not checked
- Windows cross-compilation (`x86_64-pc-windows-msvc`) and live Windows Media Foundation (`win_mf`) execution on physical Windows hardware.
- Live Windows MF H.264 → Linux `vah264dec` streaming and dynamic resize (2560x1440 → 1280x720) across physical hosts.
- Full workspace `cargo test --workspace` (only targeted crate/loopback tests above were executed).
- Non-code artifacts (`STEPPED_IMPLEMENTATION_PLAN.md`, `.tracker/`, `.phased/`, `.orrery/`, docs, git commit messages — excluded during the blind pass).

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step & interface verification
- **STEP 21A (`TASK-0267`, closed; `crates/perigee-host/src/encoder_mf.rs`):** All items in `STEP 21A` and `.phased/interfaces/phase-21.md` §1.1 & §2.1 are met (`H264_BASELINE_PROFILE_ID`, `H264_ZERO_B_PICTURE_COUNT`, `mf_h264_zero_reorder_profile`, `H264AnnexBParamSetCache`, `win_mf` Baseline + zero B-picture wiring, H.264-only `pull_output_once` normalization, `MF_E_TRANSFORM_STREAM_CHANGE` cache clear, and unit test coverage). No `Cargo.toml`/`Cargo.lock`/`.rocket/` drift; `VideoCodec::AV1` untouched.
- **STEP 21B (`TASK-0268`, closed; restaged once via `TASK-0269`, closed; `crates/perigee-client/src/decode.rs`, `crates/perigee-client/src/session.rs`, `crates/perigee-cli/tests/loopback.rs`):**
  - **Deferral / restage audit:** Initially deferred on 2026-12-31 (`.phased/deferred/21B.md`, `TASK-0269`) due to an `L2` scope lapse where `session::tests::test_session_pipeline_handles_corrupt_av1_without_crashing` in `FORBIDDEN_SCOPE` expected immediate `LossReport` on frame 1. `/phase-issue` (`a5f9b56`) closed `TASK-0269`, expanded `STEP 21B` to permit test-only updates to `session.rs`, and restaged `STEP 21B` (`Restaged: 1`). Commit `3633377` passed with zero production edits to `session.rs` and zero amendments.
  - All contract items in `STEP 21B` and `.phased/interfaces/phase-21.md` §1.2, §2.2, §3, §4 are implemented as specified.
  - Minor doc drift (non-code): `.phased/interfaces/phase-21.md` §4 items 3 and 5 still state `session.rs` requires zero edits after the `/phase-issue` restage updated `STEP 21B` in `STEPPED_IMPLEMENTATION_PLAN.md` to allow the test-only `session.rs` update.
- **`[USER] 21C`:** Not yet executed (Windows CI build of `win_mf` changes and live Windows MF H.264 → Linux `vah264dec` streaming/resize verification remain pending).
- **`Advances:` closures:** None proposed. Both `FEAT-0010` and `FEAT-0008` remain open pending `[USER] 21C` live cross-platform verification.

### Origin attribution for independent findings
1. **Finding 1 (`crates/perigee-client/src/decode.rs:677-702`, `decode.rs:1833-1865`)** — Origin: **`plan`**. `.phased/interfaces/phase-21.md` §2.2 (line 146) explicitly specified calling `self.fallback_to_software(&err)?` on `TearDownAndFallbackToSoftware` even when `frame.is_keyframe == false` or when the immediate software keyframe retry fails. Not withdrawn or downgraded: this regresses pre-Phase-21 `BUG-0030` hardware VA-API preservation on corrupt initial input.
2. **Finding 2 (`crates/perigee-host/src/encoder_mf.rs:267-274`)** — Origin: **`coder`**. The AUD leading-offset check (`nal.start == aud_insert_offset`) missed ITU-T H.264 Annex B §B.2 leading `0x00` `zero_byte` padding before an initial AUD start code.
3. **Finding 3 (`crates/perigee-cli/tests/loopback.rs:1267-1413`)** — Origin: **`plan`**. `STEP 21B` Tests only specified verifying `>= 5` initial and `>= 5` resized frames within timeouts without asserting bounded decode latency or absence of decode stalls / `LossReport`s.

### Nebulous lifecycle stage check
- Active stage in `.tracker/project.toml`: `production` (matches `STEPPED_IMPLEMENTATION_PLAN.md` header `**Nebulous stage:** production`).
- Git tags: `v0.0.3-rc1` only (`v0.1.0-rc1` / `TASK-0233` not cut).
- `### Future phases` keeps `production` through Phases 21–23 until `v0.1.0-rc1` is published. **No stage transition proposed.**

### Rocket Bench hierarchy check
- `.rocket/` was not modified in Phase 21.
- `rktb --path /srv/devshare/Perigee audit --strict` exited `0` with zero `[ERROR]` and zero `[WARN] HierarchyDrift` findings (3 pre-existing unpushed-local-feature warnings on `perigee_core`, `perigee_snapshots`, `perigee_tui`).

## Finding Triage Cards

### Card 1 — Corrupt/slice-less initial keyframe permanently downgrades VA-API HW decoding to software
- **Class:** `regression`
- **Origin:** `plan`
- **Location:** `perigee_client` — `crates/perigee-client/src/decode.rs:677-702` (and test `decode.rs:1833-1865`)
- **Impact:** Runtime regression on Linux VA-API (`vah264dec` / `vaav1dec`): a corrupt or slice-less initial keyframe followed by 6 non-outputting frames (or 7 corrupt keyframes, even after `sw_decoder.decode_once` explicitly fails) permanently disables hardware decoding for the rest of the session instead of preserving VA-API and requesting a fresh IDR via `LossReport`.
- **Fix sketch:** Cache the first pre-decode keyframe payload on `GstreamerVideoDecoder` (cleared on first decoded frame or pipeline reset); on `TearDownAndFallbackToSoftware`, probe `sw_decoder.decode_once` with the current keyframe (if `frame.is_keyframe`) or cached initial keyframe, and only call `fallback_to_software` if software actually decodes it—otherwise tear down and preserve the HW decoder. Update `decode.rs` section 5 test to use a valid synthetic keyframe with a simulated stalled HW element so SW probe succeeds, and add a negative assertion that corrupt/slice-less initial input preserves `vah264dec`. Blast radius: `crates/perigee-client/src/decode.rs` (1 file).
- **Recommended disposition:** `[next-phase]` — genuine regression of `BUG-0030` VA-API preservation semantics with a narrow 1-file fix (see Decision Brief below for `[backlog]` tradeoff if you prefer running `[USER] 21C` immediately).

### Card 2 — `H264AnnexBParamSetCache` inserts SPS/PPS before AUD when preceded by leading `zero_byte` padding
- **Class:** `new defect`
- **Origin:** `coder`
- **Location:** `perigee_host` — `crates/perigee-host/src/encoder_mf.rs:267-274`
- **Impact:** Low-probability edge-case Annex-B ordering violation (`[SPS][PPS][0x00][AUD][IDR]` instead of `[0x00][AUD][SPS][PPS][IDR]`) only if an encoder emits leading `0x00` padding bytes before the first AUD start code. Windows MF H.264 MFTs emit `00 00 00 01` at offset 0.
- **Fix sketch:** Check `payload[aud_insert_offset..nal.start].iter().all(|&b| b == 0)` in the leading-AUD scan and add a unit test case. Blast radius: `crates/perigee-host/src/encoder_mf.rs` (1 file).
- **Recommended disposition:** `[backlog]` — low-severity edge-case non-regression with negligible live MF impact.

### Card 3 — H.264 sustained + dynamic-resize loopback test does not assert absence of decode stalls
- **Class:** `test defect`
- **Origin:** `plan`
- **Location:** `perigee_cli` — `crates/perigee-cli/tests/loopback.rs:1267-1413`
- **Impact:** `synthetic/test-only` — `test_real_host_and_client_h264_sustained_and_resize_roundtrip` waits up to 15s for 5 initial and 5 resized frames without checking per-frame latency bounds or zero decode stalls/`LossReport`s, so a regression back to 2s timeout stalls could still pass.
- **Fix sketch:** Assert bounded per-frame decode/receive timing well below the 2s stall window (and/or inspect client metrics for bounded `decode_latency_us`) across initial and post-resize frames. Blast radius: `crates/perigee-cli/tests/loopback.rs` (1 file).
- **Recommended disposition:** `[backlog]` — test-hardening non-regression; live `[USER] 21C` still verifies stall-free Windows↔Linux streaming.


### Card 4 — Windows release binaries dynamically link `VCRUNTIME140.dll`, failing (`0xC0000135`) on clean Windows installs
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `packaging` — `.github/workflows/release.yml:190-194`
- **Impact:** High runtime impact: on a clean Windows 11 Pro installation without VC++ Redistributable pre-installed, both `perigee-host.exe` and `perigee.exe` exit immediately with `0xC0000135` (`STATUS_DLL_NOT_FOUND` for `VCRUNTIME140.dll`), and the MSI `PerigeeHost` service fails to start (SCM Event 7009/7000). Verified via PE import table (`objdump -p`) and clean Windows 11 KVM VM execution.
- **Fix sketch:** Set `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"` and `CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"` in `.github/workflows/release.yml` (and verify `VCRUNTIME140.dll` is absent from PE imports). Blast radius: `.github/workflows/release.yml` (1 file).
- **Recommended disposition:** `[next-phase]` — blocks clean-install Windows MSI / portable `.zip` execution and `v0.1.0-rc1` readiness.

### Card 5 — Windows `LocalSystem` WTS service (`WindowsWorkerCapturer`) does not forward `apply_resize_request`
- **Class:** `old bug`
- **Origin:** `pre-existing`
- **Location:** `perigee_host` — `crates/perigee-host/src/backends/windows_worker.rs` (missing `FrameCapturer::apply_resize_request` override; inherits default `ResizeOutcome::Unsupported`)
- **Impact:** High runtime impact: the default Windows MSI installation runs `perigee-host.exe --media follow-seat` (`WindowsWorkerCapturer`), so `--scaling native` / `TopologyMessage::ResizeRequest` silently does nothing against the installed Windows service (verified live in Windows 11 VM; dynamic resize only works under interactive `--media live`).
- **Fix sketch:** Add a resize request message over the worker pipe (`worker_pipe.rs` / `WindowsWorkerCommand`), forward `WindowsWorkerCapturer::apply_resize_request` to the Session-1 `capture-worker`, call `WindowsDxgiCapturer::apply_resize_request`, and return the updated layout. Blast radius: `crates/perigee-host/src/backends/{worker_pipe.rs,windows_worker.rs}`, `crates/perigee-host/src/host.rs` (3 files).
- **Recommended disposition:** `[next-phase]` — required so `FEAT-0008` dynamic scaling works with the default Windows MSI service (`FEAT-0010`).

### Live Windows 11 KVM VM & Multi-IP Verification (Post-Seal Addendum)
- **GitHub Actions CI & Release (`390442f`):** CI run `53232617698` passed all 5 jobs (`Security & Dependency Audit`, `Code Quality & Clippy`, `Test (ubuntu-latest)`, `Test (windows-latest)`, `Test (macos-latest)`); Release run `53232647092` passed all 7 jobs and built `perigee-0.1.0-rc1-p21-x86_64-pc-windows-msvc.{zip,msi}`.
- **Windows 11 KVM VM (`perigee-win11-vm` at `172.29.0.10` ↔ Linux host at `172.29.0.1` on isolated Docker bridge `perigee-test-net`):**
  1. **Clean Windows 11 MSI install + `LocalSystem` WTS service (`PerigeeHost`):** `msiexec` exited `0`; `sc.exe qc PerigeeHost` confirmed `LocalSystem` + `--media follow-seat --codec av1`. Initially failed with `0xC0000135` (`STATUS_DLL_NOT_FOUND` for `VCRUNTIME140.dll`, SCM Event 7009/7000 — Card 4). After installing `vc_redist.x64.exe` inside the VM, `PerigeeHost` started cleanly and bound `0.0.0.0:4433`.
  2. **Windows 11 `LocalSystem` WTS service → Linux AMD RX 9070 XT `vah264dec`:** Connected via Ed25519 mTLS QUIC (`172.29.0.1` → `172.29.0.10:4433`), negotiated `H264`, kept `vah264dec` alive across initial `frame_id=1` buffering (`buffered_frames=1`), and streamed **195 sustained hardware-decoded frames** over 10 s (~21–22 FPS, real 1280×800 Windows desktop visually verified, zero 2 s stalls, zero `LossReport`s, zero leaked Session 1 `capture-worker` processes on disconnect). Dynamic resize against `--media follow-seat` timed out because `WindowsWorkerCapturer` lacks `apply_resize_request` (Card 5).
  3. **Interactive Windows 11 `--media live --codec h264` → Linux `vah264dec` dynamic resize:** Completed `1280x800` → `1920x1080` → `1024x768` → `1280x800` live resize sequence across `H264 Encoder MFT` + `vah264dec` in 4.3 s total (`25` frames @ `1280x800` max gap `60 ms`, `25` @ `1920x1080` max gap `69 ms`, `25` @ `1024x768` max gap `64 ms`, `10` @ `1280x800` max gap `61 ms` — zero 2 s stalls, zero `LossReport`s, zero `scale_factor` flip-flop, clean disconnect).
  4. **Reverse direction (Windows 11 VM `perigee.exe` → Linux `perigee-host` at `172.29.0.1:4433`):** `Microsoft H264 Video Decoder MFT` buffered frames 1–18 cleanly via `decode_optional` and decoded **210 frames at ~56.6 FPS** with clean disconnect.

## Handoff
- **Verdict:** Phase 21 (`STEP 21A` `TASK-0267`, restaged `STEP 21B` `TASK-0268`/`TASK-0269`) passed code review, CI (`53232617698`), Release (`53232647092`), and live Windows 11 KVM VM ↔ Linux RX 9070 XT `vah264dec` streaming & interactive dynamic resize (`1280x800` → `1920x1080` → `1024x768` → `1280x800`, zero 2 s stalls).
- **Nebulous stage:** `production` (unchanged; `production -> post_production` and `TASK-0233` `v0.1.0-rc1` remain held through Phase 23).
- **Next-phase items (`production`, `pending` — plan Phase 21b):**
  - `BUG-0143` (High, `packaging`): Static CRT (`+crt-static`) for Windows release builds in `.github/workflows/release.yml` so clean Windows 11 installs do not fail with `0xC0000135` (`VCRUNTIME140.dll`).
  - `BUG-0144` (High, `perigee_host`): Forward `apply_resize_request` through `WindowsWorkerCapturer` (`worker_pipe.rs`, `windows_worker.rs`, `host.rs`) so `--scaling native` works on the default MSI `LocalSystem` `--media follow-seat` service.
  - `BUG-0145` (Medium, `perigee_client`): Probe software decode on current/cached initial keyframe before `TearDownAndFallbackToSoftware` in `decode.rs` so corrupt/slice-less initial input preserves Linux VA-API (`BUG-0030` regression).
- **Backlog items (`backlog`, `pending`):**
  - `BUG-0146` (Low, `perigee_host`): Accept Annex-B leading `0x00` `zero_byte` padding before AUD in `H264AnnexBParamSetCache`.
  - `TASK-0270` (Low, `perigee_cli`): Assert bounded per-frame latency / absence of decode stalls in `test_real_host_and_client_h264_sustained_and_resize_roundtrip`.
- **Deferred steps to re-split:** None (`STEP 21B` was restaged and closed).
- **Advances / live checks:** `FEAT-0010` and `FEAT-0008` remain open pending Phase 21b fixes and physical hardware confirmation; reusable Windows 11 KVM VM cached at `/home/infomoose/.cache/perigee-win-vm` (`perigee-win11-vm` on `perigee-test-net`) for Phase 21b/22/23 pre-user verification.
