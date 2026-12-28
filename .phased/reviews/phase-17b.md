# Phase 17b review

Range: `a966c1ce253452af3decb7ba1a27c7ba32bdce1d..619d929dc2a07055f9cd7e2d05075ad5cde3a579`

## Independent pass

### Findings

1. **`crates/perigee-host/src/encoder_mf.rs:1318-1346` (`new defect`) — Pipelined MFT keyframe mismatch destroys active MFT, bypasses software fallback, and can livelock**
   - **Trigger:**
     1. A sync or async Media Foundation encoder MFT with >= 1 frame of internal buffering latency (the exact buffering model introduced in this phase) reaches a periodic `keyframe_interval` or a client `LossReport` (`need_keyframe == true`). `ProcessOutput` emits an earlier buffered P-frame (`MFSampleExtension_CleanPoint == 0`, so `is_keyframe == false`) while the newly forced keyframe is still in the MFT pipeline.
     2. An MFT buffers >= 1 initial frame (`NeedMoreInput`) and emits a first output sample without `MFSampleExtension_CleanPoint` set.
     3. The reopened MFT at line 1331 is hardware-backed and returns `Err` from `reopened.encode_nv12(...)`.
   - **Effect:**
     1. `if need_keyframe && !is_keyframe` destroys `*active = None` (dropping the queued forced keyframe and in-flight frames) and reopens a brand-new MFT from scratch on every keyframe interval and every `LossReport`.
     2. In Trigger 2, reopening clears the pipeline so `retry` returns `NeedMoreInput`, line 1339 sets `*pending_keyframe = true` and returns `Ok(None)`, and the next frame hits `need_keyframe && !is_keyframe` again — permanently livelocking with zero emitted frames.
     3. In Trigger 3, line 1331 propagates `Err` with `?`, bypassing hardware-to-software fallback (`*allow_hardware` remains `true`, `*active` remains `None`).

2. **`crates/perigee-client/src/decode_mf.rs:1297-1350` (`new defect`) — Hardware decoder buffering keyframe 1 prevents software fallback when frame 2 fails**
   - **Trigger:** A hardware Media Foundation decoder MFT accepts keyframe 1 (`frame.is_keyframe == true`) and returns `Ok(MfDecodeStepOutcome::NeedMoreInput)` (`*has_decoded_frame` remains `false`), then fails (`Err(err)`) when frame 2 (`frame.is_keyframe == false`) is submitted.
   - **Effect:** `classify_mf_decode_error(*allow_hardware, *has_decoded_frame, frame.is_keyframe, active_is_hardware, false)` returns `MfDecoderWorkerDisposition::ResetActive` because `frame.is_keyframe` is `false`. `*active` is reset while `*allow_hardware` remains `true`, so after `LossReport` triggers a fresh keyframe, the worker reopens the same failing hardware MFT, buffers the keyframe again, and loops forever without falling back to software.

3. **`crates/perigee-client/src/decode_mf.rs:915-925, 1040-1047, 1085-1088` and `crates/perigee-host/src/encoder_mf.rs:839-851, 1020-1026, 1387-1398` (`new defect`) — Buffered `pending_outputs` stamps incoming frame metadata onto earlier frames and never drains bursts**
   - **Trigger:** An async MFT emits one or more `METransformHaveOutput` events during `wait_for_async_input_slot` (or emits delayed outputs after buffering).
   - **Effect:**
     1. `decode_mf.rs:916` calls `pull_output_once(frame)`, stamping earlier decoded frames with the *newly arriving* `frame.frame_id` and `frame.timestamp_us` (duplicate IDs/timestamps if multiple outputs drain during one wait, rather than reading `IMFSample::GetSampleTime` / tracking a submitted-frame metadata queue). Likewise, `encoder_mf.rs:1387-1398` stamps the incoming `frame`'s `timestamp_us`, `display_id`, `width`, and `height` onto an earlier buffered payload popped from `pending_outputs`.
     2. In both `pull_output_async` implementations (`decode_mf.rs:1086-1088`, `encoder_mf.rs:1021-1026`), popping one item from `pending_outputs` returns immediately without draining new async events; because `encode_optional` / `decode_optional` yield at most one frame per call, any burst pushing > 1 entry into `pending_outputs` leaves permanent queued latency and unbounded growth if bursts recur.

4. **`crates/perigee-host/src/encoder_mf.rs:819-821` and `crates/perigee-client/src/decode_mf.rs:895-897` (`new defect`) — Unbounded blocking `IMFMediaEventGenerator::GetEvent(0)` can deadlock worker teardown**
   - **Trigger:** An async MFT stalls or fails to emit a subsequent event while the MF worker thread is inside `wait_next_async_event` (`event_gen.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS::default())`), and the session stops (`stop_rx` exits the Tokio loop and drops the encoder/decoder).
   - **Effect:** `GetEvent(0)` blocks indefinitely with no timeout or cancellation mechanism; `Drop` calls `worker.shutdown()` -> `handle.join()`, deadlocking session teardown.

5. **`crates/perigee-host/src/encoder_mf.rs:1348, 1514-1535` and `crates/perigee-client/src/decode_mf.rs:1314, 1525-1565` (`test defect`) — `classify_mf_*_error` `is_need_more_input == true` branch is dead in production**
   - **Trigger:** Production worker calls `classify_mf_encode_error(..., false)` (`encoder_mf.rs:1348`) and `classify_mf_decode_error(..., false)` (`decode_mf.rs:1314`) with `is_need_more_input` hardcoded to `false`.
   - **Effect:** `MfWorkerDisposition::KeepActive` / `MfDecoderWorkerDisposition::KeepActive` are unreachable in production (`NeedMoreInput` is handled via `Ok(Mf*StepOutcome::NeedMoreInput)` before the `Err` arm). The unit tests `test_mf_encode_error_disposition_preserves_active_on_need_more_input` and `test_mf_decode_error_disposition_preserves_active_on_need_more_input` would still pass even if the production `Ok(NeedMoreInput)` arms were broken to reset `*active = None`.

### Traced & verified clean

- **Linux host quality gate:** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked` all exited `0`.
- **Windows `windows 0.62.2` API bindings:** Verified `IMFMediaEventGenerator::GetEvent`, `MF_EVENT_FLAG_NO_WAIT`, `MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS::default()`, `IMFMediaEvent::{GetStatus, GetType}`, `MF_E_NO_EVENTS_AVAILABLE` (`0xC00D3E80`), and `METransform*` constants (`601..=604`) against the cached `windows-0.62.2` crate source on disk.
- **COM drop ordering (`ActivateShutdownGuard`):** Verified in both `encoder_mf.rs` and `decode_mf.rs` that local early-return drop order and struct field drop order release `codec_api`, `event_gen`, and `transform` strictly before `IMFActivate::ShutdownObject()`.
- **DXGI / Win32 fixes (`backends/windows.rs`, `host.rs`):** Verified `DxgiFrameGuard` owns cloned `IDXGIOutputDuplication`, `_map_guard` unmaps staging before `session.last_frame` mutation and before `ReleaseFrame()`, `GetSystemMetrics` is gated on `live_injection_enabled`, and `encode_captured_frame_ppm(&frame)` fixes the 1-arg vs 5-arg `encode_ppm` call in Windows `HostTool::Snapshot`.
- **Session & daemon `Ok(None)` routing (`daemon.rs`, `session.rs`, `decode.rs`, `encoder.rs`):** Verified `session.rs` avoids false `LossReport` / `FrameAck` on buffered `Ok(None)` while advancing `expected_frame_id`, and `daemon.rs` continues capturing on `Ok(None)` without logging errors or stopping the session.
- **Sensitive data & test integrity:** No real hosts/IPs/credentials/internal paths introduced; no existing assertions weakened or removed.

### Not checked

- Native Windows compilation (`x86_64-pc-windows-msvc` target is not installed locally) and live Windows Media Foundation hardware/software MFT execution.
- macOS compilation/test execution and GitHub Actions CI logs (deferred until post-seal).

<!-- SEALED: Independent pass locked -->

## Contract pass

### CI & macOS Runner Status Verification

- GitHub Actions run [`52185187787`](https://github.com/TheInfoMoose/Perigee/actions/runs/52185187787) on `HEAD` (`619d929dc2a07055f9cd7e2d05075ad5cde3a579`, `[TASK-0224](perigee_client) tracker: close STEP 17BC`) **passed across all 5 jobs**:
  - `Security & Dependency Audit`: passed (24s)
  - `Code Quality & Clippy`: passed (32s)
  - `Test (ubuntu-latest)`: passed (2m17s)
  - `Test (windows-latest)`: passed (7m28s) — confirms Windows `E0061`/`E0502`/`E0508` compile fixes and deterministic `virtual_desktop_bounds()` unit tests pass on `windows-latest`
  - `Test (macos-latest)`: passed (3m7s) — annotated by GitHub Actions: `Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times.` (the reported macOS runner timeout was transient GitHub macOS runner capacity contention, not a code regression; `Test (macos-latest)` succeeded cleanly on `HEAD` `619d929`).

### Contract & Invariant Compliance

- **STEP 17BA (`76f2aa3`, `host.rs`, `backends/windows.rs`):** All contract items met (`encode_captured_frame_ppm` wired into Linux & Windows `HostTool::Snapshot`, owned `DxgiFrameGuard`, inner-scoped `D3d11MapGuard`, `live_injection_enabled`-gated `GetSystemMetrics`, both required unit tests). No contract gaps or unrequested changes.
- **STEP 17BB (`6bb1579`, `encoder.rs`, `encoder_mf.rs`, `daemon.rs`):** All contract items implemented as specified in `.phased/interfaces/phase-17b.md` (`§1.1`, `§1.2`, `§2.2`, `§2.3`, `§3`, `§4`). However, Independent Findings 1, 3, 4, and 5 identify real runtime/test defects in the specified Media Foundation async/buffering/keyframe mechanics (never withdrawn because the plan asked for them).
- **STEP 17BC (`37ca93e`, `decode.rs`, `decode_mf.rs`, `session.rs`):** All contract items implemented as specified in `.phased/interfaces/phase-17b.md` (`§1.1`, `§1.3`, `§2.2`, `§2.4`, `§3`, `§4`). However, Independent Findings 2, 3, 4, and 5 identify real runtime/test defects in the specified Media Foundation async/buffering/fallback mechanics.
- **Cross-step invariants (`§4`):**
  - Zero `Cargo.toml` / `Cargo.lock` drift.
  - Zero `.rocket/` changes; `rktb --path /srv/devshare/Perigee audit --strict` exited `0` with zero `[ERROR]` and zero `[WARN] HierarchyDrift`.
  - Every `unsafe` block carries a `// SAFETY:` comment; `ActivateShutdownGuard` COM drop order holds on both error and success paths.
  - Backlog boundary respected (`BUG-0111`, `BUG-0112` untouched).
  - Zero deferrals, zero amendments.

### Nebulous Lifecycle Stage Check

- `neb --root /srv/devshare/Perigee stage --json`: `active_phase = "production"` (`production`: 50/77 completed; `pre_production`: 257/257; `post_production`: 0/1; `backlog`: 0/13).
- Plan header: `**Nebulous stage:** production`; latest git tag: `v0.0.3-rc1`.
- `production -> post_production` exit criteria require Phases 15–18 (including Phase 18 cross-platform TUI `crates/perigee-tui` and live Windows↔Linux verification `[USER] 17BD`) to complete. **Stage verdict: remain in `production` (no stage transition).**

### Finding Origins

- **Finding 1 (`encoder_mf.rs:1318-1346`):** Origin = `plan` + `coder` (plan `§2.3` item 7 mandated reopen-on-`need_keyframe && !is_keyframe` and `*pending_keyframe = true` on `NeedMoreInput`; coder additionally used `?` at line 1331 bypassing HW→SW fallback on reopen failure).
- **Finding 2 (`decode_mf.rs:1297-1350`):** Origin = `plan` (plan `§2.4` preserved `frame_is_keyframe` gate in `classify_mf_decode_error` without accounting for deferred HW failure on frame 2 after keyframe 1 returned `NeedMoreInput`).
- **Finding 3 (`decode_mf.rs:915-925, 1040-1047, 1085-1088`; `encoder_mf.rs:839-851, 1020-1026, 1387-1398`):** Origin = `plan` (plan `§2.3` item 5 & `§2.4` item 4 specified `pending_outputs: VecDeque` without input metadata queues and immediate `pop_front()` return).
- **Finding 4 (`encoder_mf.rs:819-821`; `decode_mf.rs:895-897`):** Origin = `plan` (plan `§2.3` item 5 & `§2.4` item 4 specified blocking `GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS::default())` without timeout/cancellation).
- **Finding 5 (`encoder_mf.rs:1348, 1514-1535`; `decode_mf.rs:1314, 1525-1565`):** Origin = `plan` (plan `§2.3` & `§2.4` specified `is_need_more_input: bool` on `classify_mf_*_error` while handling `NeedMoreInput` via `Ok(Mf*StepOutcome::NeedMoreInput)`).

## Finding Triage Cards

### Card 1 — Pipelined MF encoder keyframe check destroys active MFT, bypasses HW→SW fallback, and can livelock
- **Class:** `new defect`
- **Origin:** `plan` + `coder`
- **Severity:** `high`
- **Location:** `perigee_host` — `crates/perigee-host/src/encoder_mf.rs:1318-1346`
- **Impact:** Real Windows runtime impact: any pipelined/buffered MF encoder MFT emits an earlier P-frame (`CleanPoint == 0`) during a `keyframe_interval` / `LossReport` call, causing `need_keyframe && !is_keyframe` to destroy `*active`, drop in-flight frames (including the forced keyframe), and reopen the MFT every ~1s; if an MFT buffers >=1 frame and omits `CleanPoint` on its first output, `*pending_keyframe = true` + reopen causes a permanent 0-frame livelock; and `?` at line 1331 bypasses HW→SW fallback when a reopened HW MFT errors.
- **Fix sketch:** Track in-flight buffered frames / outstanding keyframe requests (only trigger single reopen if no `CleanPoint` arrives within the pipeline depth window, with a one-shot guard preventing repeated reopen loops), and route reopen errors through HW→SW fallback. Blast radius: `crates/perigee-host/src/encoder_mf.rs` (1 file).
- **Recommended disposition:** `[next-phase]` — High-severity live Windows streaming defect that directly breaks pipelined/async MF encoding on every keyframe interval and `LossReport`.

### Card 2 — Hardware MF decoder buffering keyframe 1 prevents software fallback when frame 2 fails
- **Class:** `new defect`
- **Origin:** `plan`
- **Severity:** `high`
- **Location:** `perigee_client` — `crates/perigee-client/src/decode_mf.rs:1297-1350`
- **Impact:** Real Windows runtime impact: when a failing hardware MF decoder buffers keyframe 1 (`NeedMoreInput`, leaving `has_decoded_frame == false`) and errors on P-frame 2 (`is_keyframe == false`), `classify_mf_decode_error` returns `ResetActive` instead of disabling hardware, causing an infinite HW reopen/fail loop across `LossReport` retries with zero frames decoded.
- **Fix sketch:** Track `saw_keyframe_since_open: bool` on the decoder worker; when `!has_decoded_frame && active_is_hardware && (frame.is_keyframe || saw_keyframe_since_open)` fails, disable `*allow_hardware = false` (retrying immediately on SW if `frame.is_keyframe`, or resetting `*active = None` so the next `LossReport` keyframe opens SW). Blast radius: `crates/perigee-client/src/decode_mf.rs` (1 file).
- **Recommended disposition:** `[next-phase]` — High-severity Windows client HW-fallback defect triggered specifically by the new `NeedMoreInput` buffering path.

### Card 3 — Async MF `pending_outputs` stamps incoming frame metadata onto earlier frames and never drains bursts > 1
- **Class:** `new defect`
- **Origin:** `plan`
- **Severity:** `medium`
- **Location:** `perigee_client` (`crates/perigee-client/src/decode_mf.rs:915-925, 1040-1047, 1085-1088`) and `perigee_host` (`crates/perigee-host/src/encoder_mf.rs:839-851, 1020-1026, 1387-1398`)
- **Impact:** Real Windows runtime impact (latency/telemetry): buffered async outputs pulled during `wait_for_async_input_slot` receive the newly arriving frame's `frame_id`/`timestamp_us`/`display_id`/`width`/`height` (duplicate IDs/timestamps on multi-frame bursts), and early-returning `pending_outputs.pop_front()` without draining new events leaves any >1-frame burst permanently queued.
- **Fix sketch:** Queue submitted input frame metadata (`VecDeque<(u64, u64, ...)>`) or read `IMFSample::GetSampleTime` to pair outputs with their true input metadata, and expose/drain all ready outputs per step (or keep `drain_async_events_no_wait` bounded with latest-frame drop policy). Blast radius: `crates/perigee-client/src/decode_mf.rs`, `crates/perigee-host/src/encoder_mf.rs` (2 files).
- **Recommended disposition:** `[backlog]` — Medium-severity non-regression; per sub-phase drift guardrails after `17b`, park in `backlog`.

### Card 4 — Unbounded blocking `IMFMediaEventGenerator::GetEvent(0)` can deadlock MF worker shutdown
- **Class:** `new defect`
- **Origin:** `plan`
- **Severity:** `medium`
- **Location:** `perigee_host` (`crates/perigee-host/src/encoder_mf.rs:819-821`) and `perigee_client` (`crates/perigee-client/src/decode_mf.rs:895-897`)
- **Impact:** Real Windows runtime impact (fault recovery): if an async MFT stalls and stops emitting events while the worker thread is blocked inside `GetEvent(0)`, session teardown drops `MediaFoundationVideoEncoder`/`MediaFoundationVideoDecoder` and blocks forever in `worker.shutdown()` -> `handle.join()`.
- **Fix sketch:** Poll `GetEvent(MF_EVENT_FLAG_NO_WAIT)` with bounded sleep + deadline (or `BeginGetEvent` + waitable event with timeout & shutdown signal) so a stalled MFT times out cleanly and falls back/exits without deadlocking `Drop`. Blast radius: `crates/perigee-host/src/encoder_mf.rs`, `crates/perigee-client/src/decode_mf.rs` (2 files).
- **Recommended disposition:** `[backlog]` — Medium-severity fault-handling non-regression; park in `backlog` after fix sub-phase `17b`.

### Card 5 — `classify_mf_*_error` `is_need_more_input == true` (`KeepActive`) branch is unreachable dead code in production
- **Class:** `test defect`
- **Origin:** `plan`
- **Severity:** `low`
- **Location:** `perigee_host` (`crates/perigee-host/src/encoder_mf.rs:1348, 1514-1535`) and `perigee_client` (`crates/perigee-client/src/decode_mf.rs:1314, 1525-1565`)
- **Impact:** `synthetic/test-only` — both production worker loops hardcode `is_need_more_input = false` (handling `NeedMoreInput` via `Ok(Mf*StepOutcome::NeedMoreInput)` earlier), so the `KeepActive` tests do not catch regressions in the actual `Ok(NeedMoreInput)` worker path.
- **Fix sketch:** Remove the dead `is_need_more_input` parameter from `classify_mf_*_error` (or route `Mf*StepOutcome` through a unified pure worker-transition state machine helper tested directly). Blast radius: `crates/perigee-host/src/encoder_mf.rs`, `crates/perigee-client/src/decode_mf.rs` (2 files).
- **Recommended disposition:** `[backlog]` — Low-severity test-hygiene defect; park in `backlog` (or combine opportunistically when fixing Cards 1 & 2).

## Handoff

- **Verdict:** PASS WITH FOLLOW-UPS (`a966c1ce..619d929d`, STEPS `17BA`–`17BC` met).
- **CI status:** Run `52185187787` on `HEAD` (`619d929`) passed all 5 jobs (`security-audit`, `lint-and-fmt`, `ubuntu-latest`, `windows-latest`, `macos-latest`). Reported macOS timeout was transient GitHub macOS arm64 runner capacity contention, not a code regression.
- **Nebulous stage:** `production` (no stage transition; Phase 18 TUI and `[USER] 17BD` live Windows↔Linux checks remain before `post_production`).
- **Closed items:** `BUG-0097`, `BUG-0098`, `BUG-0104`, `BUG-0105`, `BUG-0106`, `BUG-0107`, `BUG-0108`, `BUG-0109`, `BUG-0110`, `TASK-0067` (`FEAT-0010` stays open pending live Windows verification + Phase 19 WTS broker).
- **Next-phase (`production`, `pending` — high priority; fold as opening step of Phase 18 before live Windows testing):**
  - `BUG-0113` (`perigee_host`, `high`): Pipelined MF encoder `need_keyframe && !is_keyframe` destroys active MFT every keyframe interval/`LossReport`, can livelock on buffered non-`CleanPoint` MFTs, and bypasses HW→SW fallback on reopen error (`crates/perigee-host/src/encoder_mf.rs:1318-1346`).
  - `BUG-0114` (`perigee_client`, `high`): HW MF decoder buffering keyframe 1 (`NeedMoreInput`) and failing on P-frame 2 hits `ResetActive` instead of disabling HW, looping forever without SW fallback (`crates/perigee-client/src/decode_mf.rs:1297-1350`).
- **Backlog (`backlog`, `pending`):**
  - `BUG-0115` (`perigee_host`, `medium`): Async MF `pending_outputs` stamps incoming frame metadata onto earlier buffered frames and never drains bursts > 1 (`encoder_mf.rs`, `decode_mf.rs`).
  - `BUG-0116` (`perigee_host`, `medium`): Unbounded blocking `IMFMediaEventGenerator::GetEvent(0)` can deadlock MF worker shutdown (`encoder_mf.rs`, `decode_mf.rs`).
  - `BUG-0117` (`perigee_host`, `low`): `classify_mf_*_error` `is_need_more_input` (`KeepActive`) branch is unreachable dead code in production (`encoder_mf.rs`, `decode_mf.rs`).
- **Deferred steps:** None.
- **Open user checks:** `[USER] 17BD` items 3–5 (live Windows↔Linux streaming/input/clipboard + carried-over Wayland verification).
