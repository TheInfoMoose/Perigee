# Phase 21b review

Range: `f36fe3441a4eaf6d154e4617a5a0790398a04d37..a58e597ff952eafb9b151451d61370a625a639ee`

## Independent pass

### Findings

1. **`crates/perigee-client/src/decode.rs:731-764` (interaction with `crates/perigee-client/src/session.rs:556-606`) — Software fallback on cached initial keyframe suppresses `LossReport` and leaves DPB desynchronized**
   - **Class:** `regression`
   - **Trigger:** Hardware decoder (`vah264dec` / `vaav1dec`) has not yet decoded a frame (`has_decoded_frame == false`), receives a valid initial keyframe (Frame 1) that buffers (`pending_initial_keyframe = Some(frame1)`), and then receives `MAX_GST_CONSECUTIVE_BUFFERED_FRAMES` (6) non-keyframe P-frames (Frames 2..7) triggering `TearDownAndFallbackToSoftware` (or hits `DecodeError::Pipeline` on a later non-keyframe).
   - **Effect:** `try_software_fallback_probe` creates a fresh software decoder, decodes the cached Frame 1, swaps `*self = sw_decoder`, and returns `Ok(Some(surface_for_frame_1))` for Frame 7. Unlike `<base>` (which returned `Err` on non-keyframe stall overflow so `ClientSessionPipeline` immediately emitted `ControlMessage::LossReport`), `ClientSessionPipeline::run` (`crates/perigee-client/src/session.rs:556-606`) treats `Ok(Some(_))` as a successful decode of Frame 7 and sends `FrameAck { frame_id: 7 }` with no `LossReport`. Because frames 2..7 were never fed to the new software decoder, its DPB contains only Frame 1 while subsequent P-frames (8..60) reference Frame 7, causing reference-chain mismatch (visual corruption or subsequent decode errors) until the next periodic `keyframe_interval = 60` IDR.

2. **`crates/perigee-client/src/decode.rs:680-688` — `cached_keyframe` shadows `pending_initial_keyframe` on subsequent keyframes and eagerly clones on happy path**
   - **Class:** `new defect`
   - **Trigger:** Before any frame decodes (`!self.has_decoded_frame`), Frame 1 (`is_keyframe = true`, valid) stalls on a broken hardware decoder (`pending_initial_keyframe = Some(frame1)`), and a later frame (before or at stall overflow / pipeline error) arrives with `is_keyframe = true` and a corrupt or slice-less payload (Frame 2).
   - **Effect:** Line 681 assigns `cached_keyframe = Some(frame.clone())` instead of taking `self.pending_initial_keyframe`, so Frame 1 is ignored during `try_software_fallback_probe(frame, cached_keyframe.as_ref(), ...)` and `candidates` deduplicates `[frame2, frame2]` to a single entry (rendering the 2-candidate logic in `try_software_fallback_probe` unreachable). Additionally, `frame.clone()` allocates and copies the entire compressed keyframe payload on every initial keyframe before attempting decode, even on the common happy path where the first keyframe decodes immediately.

3. **`crates/perigee-host/src/backends/windows_worker.rs:611-616, 757-762` — Late or stale `ResizeResult(Applied)` discards updated monitor layout**
   - **Class:** `new defect`
   - **Trigger:** `WindowsWorkerCapturer::apply_resize_request` exceeds `WINDOWS_WORKER_RESIZE_MAX_DRAIN_MESSAGES` (128) and returns `ResizeOutcome::Unsupported`, and the worker's `WorkerMessage::ResizeResult(Applied(monitors))` arrives later during `capture_next_frame()` (`windows_worker.rs:611`) or as a non-matching `_stale` reply during a subsequent `apply_resize_request` (`windows_worker.rs:757`).
   - **Effect:** Both match arms discard the `ResizeResult` payload without calling `self.update_monitors_and_notify(monitors)`. Because `capture-worker` (`crates/perigee-host/src/host.rs:1246-1262`) only sends `PRR1` (`ResizeResult`) after `apply_pending_resize` and does not emit a separate `TopologyMessage::DisplayLayout`, `WindowsWorkerCapturer::enumerate_monitors()` (polled by `HostSessionEngine` in `crates/perigee-host/src/daemon.rs:926,961-975`) stays stale until worker reconnect or another resize.

4. **`crates/perigee-client/src/decode.rs:627-659, 750-764` — `decode()` and `DecodeError::Pipeline` software-fallback probe paths lack unit test coverage (and `decode()` has a redundant match arm)**
   - **Class:** `test defect`
   - **Trigger:** Reviewing test coverage for all modified branches in `crates/perigee-client/src/decode.rs`.
   - **Effect:** Both `decode()` (lines 627-659, where the `should_fallback_to_software` arm is now an identical strict subset of the following arm) and the `Err(DecodeError::Pipeline(err))` arm in `decode_optional()` (lines 750-764) were switched from unconditional `fallback_to_software` to `try_software_fallback_probe`, but the unit tests only exercise `decode_optional` `TimeoutOrInput` overflow; no test exercises `decode()` or `DecodeError::Pipeline` verifying that a corrupt payload preserves the hardware element.

### What was traced
- Read full diffs of all 8 changed code files: `.github/workflows/release.yml`, `packaging/windows/package-windows.ps1`, `crates/perigee-client/src/decode.rs`, `crates/perigee-host/src/backends/mod.rs`, `crates/perigee-host/src/backends/windows_worker.rs`, `crates/perigee-host/src/backends/worker.rs`, `crates/perigee-host/src/backends/worker_pipe.rs`, and `crates/perigee-host/src/host.rs`.
- Verified PE32+ offsets, RVA resolution, null-terminated descriptor parsing, and CRT DLL regex patterns in `packaging/windows/package-windows.ps1` and per-target `CARGO_TARGET_*_WINDOWS_MSVC_RUSTFLAGS` scoping in `.github/workflows/release.yml`.
- Traced lock ordering (`state -> stdin`, `state -> monitors`), stop/shutdown unblocking, pipe magic separation (`PRQ1`/`PRR1` vs `PRF1` and `MAX_WIRE_FRAME_BYTES`), `WorkerResizeQueue` latest-wins and Condvar wakeup, and `HostSessionEngine` (`daemon.rs`) + `WindowsDxgiCapturer` (`windows.rs`) interactions.
- Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test -p perigee-host -p perigee-client --all-targets --locked` all pass on Linux (69 `perigee-client` + 179 `perigee-host` tests).
- Checked all changed files for sensitive data (none found).

### What was NOT checked
- Actual Windows MSVC (`x86_64-pc-windows-msvc` / `aarch64-pc-windows-msvc`) compilation with `-C target-feature=+crt-static` (including native C/C++ crates such as `aws-lc-sys`) and runtime execution of `packaging/windows/package-windows.ps1` against real PE32+ binaries (Linux host environment).
- Compilation and live runtime execution of `#[cfg(target_os = "windows")]` `HostTool::CaptureWorker` resize handling and `ChangeDisplaySettingsExW` + DXGI duplication reinitialization on a Windows host.
- Real VA-API hardware decoder (`vah264dec` / `vaav1dec`) stalling behavior against live GPU drivers on Linux.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step verification against `STEPPED_IMPLEMENTATION_PLAN.md` and `.phased/interfaces/phase-21b.md`

- **`STEP 21BA` (`TASK-0271`, `9f2af37`, `packaging` — `BUG-0143`):** **Met statically.**
  - `.github/workflows/release.yml` sets `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS` and `CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS` to `-C target-feature=+crt-static` on `Build LTO Optimized Release Binaries` with zero bare `RUSTFLAGS` and zero manifest/lockfile/CI drift.
  - `packaging/windows/package-windows.ps1` defines pure-PowerShell PE32+ `Assert-StaticCrtImports` (rejects zero parsed imports and all 5 forbidden CRT patterns) and invokes it for `perigee-host.exe` and `perigee.exe` before `.zip`/`.msi` staging.
  - Runtime verification on Windows MSVC (`x64`/`arm64`) CI and clean Windows 11 KVM VM remains gated on `[USER] 21BE`.
- **`STEP 21BB` (`TASK-0272`, `128d35e`, `perigee_host` — `BUG-0144`, `FEAT-0008`, `FEAT-0010`):** **Met.**
  - `worker_pipe.rs`, `backends/mod.rs`, `backends/worker.rs`, and `backends/windows_worker.rs` implement all §1.1, §1.2, §2.2, and §2.3 types, framing bounds, re-exports, lock discipline (`self.stdin` dropped before stdout reads), and both required unit tests (`test_worker_pipe_resize_request_and_result_roundtrip`, `test_windows_worker_apply_resize_request_forwards_drains_and_handles_failures`).
  - Independent Finding 3 (`windows_worker.rs:611-616, 757-762`) traces to the locked interface spec §2.3 (origin: `plan`).
- **`STEP 21BC` (`TASK-0273`, `c1fd9b0`, `perigee_host` — `BUG-0144`, `FEAT-0008`, `FEAT-0010`):** **Met statically.**
  - `crates/perigee-host/src/host.rs` implements cross-platform `WorkerResizeQueue`, `handle_worker_resize_request`, `test_worker_resize_queue_latest_wins_wakeup_and_dispatch`, and Windows `HostTool::CaptureWorker` resize dispatch/reconnect handling while preserving `BUG-0129` and `BUG-0130`.
  - Runtime compilation and live DXGI resize execution on Windows remain gated on `[USER] 21BE`.
- **`STEP 21BD` (`TASK-0274`, `7b9f907`, `perigee_client` — `BUG-0145`, `FEAT-0010`):** **Met against contract; 3 independent findings surfaced.**
  - `crates/perigee-client/src/decode.rs` implements §1.3 and §2.5 literally and passes both required Linux unit tests (`test_gstreamer_h264_decode_optional_preserves_sps_pps_and_recovers_bounded_stall` section 5 and `test_gstreamer_h264_decode_optional_preserves_hw_on_corrupt_initial_keyframe`).
  - Independent Findings 1 & 2 (`decode.rs:731-764`, `680-688`) were directly specified in `.phased/interfaces/phase-21b.md` §2.5 (origin: `plan`, not withdrawn per review policy). Independent Finding 4 (`decode.rs:627-659, 750-764`) has origin `plan` (missing test requirements for `decode()` / `DecodeError::Pipeline`) + `coder` (duplicate match arm in `decode()`).

### Governance, Scope, Deferrals, Stage & Hierarchy Checks
- **Deferrals & Amendments:** None in Phase 21b (`TASK-0271`–`TASK-0274` all closed cleanly).
- **Uncommitted phase deliverables:** None (`git status --short` shows only this review file).
- **Nebulous lifecycle stage:** `active_phase = "production"` (113/142 completed) matches plan header `**Nebulous stage:** production`. Per `### Future phases`, `production -> post_production` and `TASK-0233` (`v0.1.0-rc1` cut) remain intentionally held through Phases 22–23 (only legacy tag `v0.0.3-rc1` exists). **No stage transition proposed.**
- **Rocket Bench hierarchy:** `.rocket/` unchanged in Phase 21b; `rktb --path /srv/devshare/Perigee audit --strict` exited `0` with zero `[ERROR]` and zero `[WARN] HierarchyDrift`.
- **Duplicate check:** Checked all 13 pending `production` items and 32 pending `backlog` items via `neb list --json` (read-only); none of Findings 1–4 duplicate an existing item.

### Origin Summary (Independent Findings)
1. Finding 1 (`decode.rs:731-764` + `session.rs:556-606`): **origin `plan`** (`.phased/interfaces/phase-21b.md` §2.5).
2. Finding 2 (`decode.rs:680-688`): **origin `plan`** (`.phased/interfaces/phase-21b.md` §2.5).
3. Finding 3 (`windows_worker.rs:611-616, 757-762`): **origin `plan`** (`.phased/interfaces/phase-21b.md` §2.3).
4. Finding 4 (`decode.rs:627-659, 750-764`): **origin `plan` / `coder`**.

---

## Finding Triage Cards

### Card 1 — Software fallback on cached initial keyframe suppresses `LossReport` and leaves DPB desynchronized
- **Class:** `regression`
- **Origin:** `plan`
- **Severity:** `medium`
- **Location:** `perigee_client` — `crates/perigee-client/src/decode.rs:731-764` (interaction with `crates/perigee-client/src/session.rs:556-606`)
- **Impact:** Runtime — when a Linux VA-API hardware decoder (`vah264dec`/`vaav1dec`) stalls after receiving Frame 1 (valid keyframe) and 6 subsequent P-frames (Frames 2..7), `try_software_fallback_probe` decodes cached Frame 1 on a fresh software decoder and returns `Ok(Some(surface))` for Frame 7. `ClientSessionPipeline` sends `FrameAck { frame_id: 7 }` instead of `ControlMessage::LossReport`, leaving the software decoder's DPB missing Frames 2..7 so P-frames 8..60 decode against a stale reference until the next periodic IDR (`keyframe_interval = 60`) or a downstream decode error.
- **Fix sketch:** When `try_software_fallback_probe` succeeds using `cached_keyframe` while `!current_frame.is_keyframe`, keep the switched software decoder (`*self = sw_decoder`) so HW→SW fallback sticks, but return `Err(...)` (or signal `ClientSessionPipeline` to emit `LossReport`) so the host immediately sends a fresh IDR rather than streaming desynchronized P-frames. Blast radius: 1–2 files (`crates/perigee-client/src/decode.rs`, optionally `crates/perigee-client/src/session.rs`).
- **Recommended disposition:** `[next-phase]` (medium-severity regression vs `<base>`; small self-contained fix that can be folded ahead of or into Phase 22 — see Decision Brief below for `[backlog]` alternative).

### Card 2 — `cached_keyframe` shadows `pending_initial_keyframe` on subsequent keyframes and eagerly clones on happy path
- **Class:** `new defect`
- **Origin:** `plan`
- **Severity:** `low`
- **Location:** `perigee_client` — `crates/perigee-client/src/decode.rs:680-688`
- **Impact:** Runtime edge case — if a valid initial keyframe stalls on HW (`pending_initial_keyframe = Some(kf1)`) and a subsequent keyframe arrives corrupt (`kf2`, `is_keyframe = true`), `cached_keyframe` overwrites with `kf2.clone()` so `kf1` is never probed (making `try_software_fallback_probe`'s 2-candidate logic unreachable). Also clones the full initial keyframe payload before attempting decode on every healthy session start.
- **Fix sketch:** Take `prev_cached = self.pending_initial_keyframe.take()` when `!self.has_decoded_frame`, pass `prev_cached.as_ref()` to `try_software_fallback_probe`, and clone `frame` only inside `BufferKeepPipeline` when `frame.is_keyframe`. Blast radius: 1 file (`crates/perigee-client/src/decode.rs`).
- **Recommended disposition:** `[backlog]` — low-severity non-regression; straightforward to fix opportunistically alongside Card 1 if Card 1 is taken in `next-phase`, or hold in `backlog`.

### Card 3 — Late or stale `ResizeResult(Applied)` discards updated monitor layout
- **Class:** `new defect`
- **Origin:** `plan`
- **Severity:** `low`
- **Location:** `perigee_host` — `crates/perigee-host/src/backends/windows_worker.rs:611-616, 757-762`
- **Impact:** Runtime edge case — if a Windows worker's `ResizeResult(Applied(monitors))` arrives after `apply_resize_request` exhausts its 128-message drain budget (or as a superseded stale reply), `capture_next_frame` and the stale-reply drain arm drop the payload without calling `update_monitors_and_notify`, leaving `WindowsWorkerCapturer::enumerate_monitors()` (and `daemon.rs` `DisplayLayout` diffing) stale until worker reconnect or another resize.
- **Fix sketch:** In both `windows_worker.rs:611` and `windows_worker.rs:757`, match `Ok(WorkerMessage::ResizeResult(res))` and call `self.update_monitors_and_notify(monitors)` when `res.outcome` is `ResizeOutcome::Applied(monitors)`. Blast radius: 1 file (`crates/perigee-host/src/backends/windows_worker.rs`).
- **Recommended disposition:** `[backlog]` — low-severity non-regression behind a generous 128-message drain budget.

### Card 4 — Missing corrupt-keyframe preservation tests for `decode()` and `DecodeError::Pipeline` (plus redundant match arm)
- **Class:** `test defect`
- **Origin:** `plan` / `coder`
- **Severity:** `low`
- **Location:** `perigee_client` — `crates/perigee-client/src/decode.rs:627-659, 750-764`
- **Impact:** `synthetic/test-only` — `decode()` (whose `should_fallback_to_software` match arm is now an identical subset of the following arm) and `decode_optional()`'s `DecodeError::Pipeline` arm were switched to `try_software_fallback_probe`, but tests only cover `decode_optional` `TimeoutOrInput` overflow.
- **Fix sketch:** Deduplicate the identical fallback match arms in `decode()` and add unit tests asserting HW element preservation on corrupt keyframes through `decode()` and `DecodeError::Pipeline`. Blast radius: 1 file (`crates/perigee-client/src/decode.rs`).
- **Recommended disposition:** `[backlog]` — low-severity test-only gap.

## Handoff

- **Verdict:** PASS WITH FOLLOW-UPS (`f36fe34..a58e597`, `STEP 21BA`–`21BD` all met; Linux fmt/clippy/unit tests green; Windows CI + clean Win11 KVM VM execution pending `[USER] 21BE`).
- **Nebulous stage:** `production` (unchanged; `production -> post_production` and `TASK-0233` `v0.1.0-rc1` cut remain held through Phases 22–23).
- **Closed:** `BUG-0145` (`7b9f907`, Linux corrupt-keyframe HW-preservation verified).
- **Held open for `[USER] 21BE` (CI + clean Win11 KVM VM / physical hardware):** `BUG-0143`, `BUG-0144`, `FEAT-0008`, `FEAT-0010` (plus carried-over live items).
- **Next-phase (`production`, `pending`):**
  - `BUG-0147` (`medium`, `perigee_client`, `crates/perigee-client/src/decode.rs:731-764`): SW fallback from `cached_keyframe` on non-keyframe stall overflow returns `Ok(Some(_))`, suppressing `LossReport` and leaving SW DPB desynchronized until next periodic IDR.
- **Backlog (`backlog`, `pending`):**
  - `BUG-0148` (`low`, `perigee_client`, `decode.rs:680-688`): `cached_keyframe` shadows `pending_initial_keyframe` on subsequent keyframes and eagerly clones on happy path.
  - `BUG-0149` (`low`, `perigee_host`, `windows_worker.rs:611-616,757-762`): late/stale `ResizeResult(Applied)` discards updated monitor layout.
  - `TASK-0275` (`low`, `perigee_client`, `decode.rs:627-659,750-764`): add corrupt-keyframe HW-preservation tests for `decode()` / `DecodeError::Pipeline` and deduplicate fallback match arm.
- **Deferred steps to re-split:** None.
- **Next actions / decisions:** Run `[USER] 21BE` agent pre-handoff gate (push, Windows CI + `Assert-StaticCrtImports`, clean Win11 KVM VM check for `BUG-0143`/`BUG-0144`) and fold `BUG-0147` ahead of or into Phase 22 (`phase-plan`).
