# Phase 11b review

Range: `ffa8c53910df470e79b06a30a05b6dd5d91b3a38..a5c24b31debc98e4ba13fad91893ae761d9535ab`

## Independent pass

1. **`crates/perigee-ui/src/drawers.rs:141-229`** — `new defect`
   - **Trigger:** Open Settings drawer, select `Trust & Identity`, and view or add entries at any viewport width (e.g. `1440x900` or `800x600`).
   - **Effect:** `CLASS_SETTINGS_DRAWER` is right-anchored with `drawer_w = min(540, max(200, viewport_w - 24))` (`vendor/libcosmic/src/layout.rs:986-1005`), giving `CLASS_DRAWER_CONTENT` `296px` (`268px` inner width after `14px` padding) beside the `200px` `CLASS_DRAWER_NAV`. Because `WidgetNode::Text` and `WidgetNode::TextInput` lay out with `flex_shrink: 0.0` (`vendor/libcosmic/src/layout.rs:328-340, 420-435`):
     - The 64-char `node_key_hex` (`size(12)`) is `430.08px` wide, overflowing `detail_pane` by `162px` and clipping `132px` past the right edge of the viewport.
     - Each entry row (`drawers.rs:184-201`) places the 64-char `entry.key_hex` (`size(11)`, `394.24px` wide) beside `button("Remove")` (`75px` wide) in a `row(8, ...)`, positioning the `Remove` button at `detail_pane.x + 416.24px` (`viewport_w + 104.24px`) — completely off-screen and unclickable at every viewport width.
     - The `Known Hosts` (`117.5px`) + `Trusted Clients` (`151.5px`) segmented button row (`275px` total with `6px` gap) overflows `detail_pane`'s `268px` inner width by `7px`.
     - Typing a 64-char key into `key_input` expands the `TextInput` to `420px`, overflowing `detail_pane` by `152px` and clipping past the viewport right edge by `122px`.
     - Vertically, the entry list has no scroll container, so ~4+ entries at `600px` height (or ~10+ at `900px`) push the Add form and `Close` button below the viewport.

2. **`crates/perigee-ui/src/drawers.rs:635-691`** — `test defect`
   - **Trigger:** Running `test_settings_trust_section_narrow_viewport_and_long_text_layout`.
   - **Effect:** The test only asserts the bounding boxes of the outer `perigee-drawer-nav` and `perigee-drawer-content` containers against `800x600`, without asserting that child widgets (`Remove` button, 64-char hex text, `text_input`, segmented buttons) stay inside `perigee-drawer-content` or viewport bounds. It therefore passes while the `Remove` button and key fields overflow off-screen.

3. **`crates/perigee-ui/src/trust.rs:149-186` (and `crates/perigee-ui/src/drawers.rs:194-199`)** — `new defect`
   - **Trigger:** Pin the same host Ed25519 key under two different labels in `known_hosts` (supported by `TrustedKeys::pin` at `crates/perigee-net/src/trust.rs:139-156`, called by `TrustUiState::add_entry` at `trust.rs:125`), then click `Remove` on one row.
   - **Effect:** `Message::RemoveTrustedEntry` only carries `{ list, key_hex }` and `TrustUiState::remove_entry` calls `store.remove(&key)` instead of `store.remove_label(&label)` for `KnownHosts`. Clicking `Remove` on one pinned host label silently deletes every `known_hosts` entry sharing that host key.

4. **`crates/perigee-ui/src/app.rs:591-593`** — `new defect`
   - **Trigger:** Open Settings drawer -> select `Trust & Identity` -> close Settings drawer -> modify `known_hosts` or `trusted_clients` outside the drawer (e.g. via CLI or pairing) -> reopen Settings drawer (`Message::OpenSettingsDrawer`).
   - **Effect:** `active_settings_section` stays `SettingsSection::Trust`, but `Message::OpenSettingsDrawer` only flips `settings_drawer_open = true` without calling `trust_state.reload(&dir)`. The panel shows stale entries until `Refresh` is clicked or the user navigates away and back.

5. **`crates/perigee-host/src/windows_service.rs:102-108, 172-180`** — `new defect`
   - **Trigger:** Windows SCM sends `SERVICE_CONTROL_STOP` or `SERVICE_CONTROL_SHUTDOWN` to `PerigeeHost`.
   - **Effect:** `service_control_handler` (`windows_service.rs:172-180`) only signals `SHUTDOWN_TX` and never reports `SERVICE_STOP_PENDING`. `run_service_lifecycle` (`windows_service.rs:102-108`) reports `StopPending` only *after* `run(bound).await` has already finished, immediately before `Stopped`. While `run_host` is actually shutting down, SCM still sees `SERVICE_RUNNING` instead of `SERVICE_STOP_PENDING` with `dwWaitHint: 5_000`.

### What was not checked
- Windows target compilation (`x86_64-pc-windows-msvc` / `gnu`) and live Windows SCM service start/stop/shutdown execution (Linux host only).
- WiX v4 MSI build (`wix build packaging/windows/perigee.wxs`) and macOS `launchd` runtime loading of `com.theinfomoose.perigee-host.plist`.
- Running the full workspace test suite / GPU visual rendering of the Settings drawer in a live `winit`/`wgpu` window.

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step compliance
- **STEP 11BA (`TASK-0157` — `BUG-0048`, `BUG-0049`):** Met. `packaging/windows/perigee.wxs` splits `Domain="NT AUTHORITY"` and `User="LocalService"` while preserving all components, GUIDs, `ServiceInstall`, `ServiceControl`, and `PerigeeCliExe`. `packaging/macos/com.theinfomoose.perigee-host.plist` adds the `sudo -u _perigee` admin guidance (appropriately avoiding `--` inside XML comments via `env PERIGEE_CONFIG_DIR=...`) and preserves all plist keys.
- **STEP 11BB (`TASK-0158` — `BUG-0047`):** Met literal contract (`Cargo.toml` feature, `windows_service.rs` types/functions/tests, `lib.rs` re-exports, `main.rs` wiring). However, Independent Finding #5 (`SERVICE_STOP_PENDING` timing) is a real lifecycle defect inherited from the step spec.
- **STEP 11BC (`TASK-0159` — `FEAT-0003`):** Met literal contract (`TrustUiState`, `TrustListKind`, `TrustEntryView`, `UiSessionController::config_dir`, `lib.rs` re-export, unit tests). Independent Finding #3 (multi-label `known_hosts` removal) was inherited from the step spec.
- **STEP 11BD (`TASK-0160` — `FEAT-0003`):** Met literal contract (`SettingsSection::Trust`, `view_trust_settings_panel`, `PerigeeApp` `Message` variants/handlers, unit tests). Independent Findings #1, #2, and #4 expose a major usability defect (`Remove` button off-screen at every viewport width) and a blind spot in the layout test.
- **Deferrals / Amendments:** None in Phase 11b.
- **Unrequested changes / validator slips:** None outside scope; the validator missed the child-widget layout overflow because the contract's own layout test only checked the outer `nav` and `content` containers.

### Finding origins & filed items
| # | Finding | Class | Origin | Filed Item |
| :-: | :--- | :--- | :--- | :--- |
| 1 | `drawers.rs:141-229` Trust panel overflows 268px pane; `Remove` button off-screen (`viewport_w + 104px`); no vertical scroll | `new defect` | `plan` + `coder` | `BUG-0050` (high) |
| 2 | `drawers.rs:635-691` Narrow layout test checks only outer containers, missing off-screen children | `test defect` | `plan` | `BUG-0050` (high) |
| 3 | `trust.rs:149-186` / `drawers.rs:194-199` `Remove` calls `TrustedKeys::remove(&key)`, deleting sibling `known_hosts` labels | `new defect` | `plan` | `BUG-0051` (medium) |
| 4 | `app.rs:591-593` `OpenSettingsDrawer` does not reload `trust_state` when `active_settings_section == Trust` | `new defect` | `plan` | `BUG-0052` (low) |
| 5 | `windows_service.rs:102-108, 172-180` `SERVICE_STOP_PENDING` reported after teardown instead of on stop control | `new defect` | `plan` | `BUG-0053` (medium) |

## Handoff

- **Verdict:** **PASS WITH FOLLOW-UPS** — all 4 steps (`11BA`–`11BD`) met their literal contracts with zero deferrals/amendments, but 4 filed bugs (1 high UI layout overflow putting `Remove` off-screen, 2 medium, 1 low) require a follow-up fix phase before closing `FEAT-0003`.
- **High:** `BUG-0050` — Trust & Identity drawer overflows 268px `perigee-drawer-content` (64-char hex keys/inputs clip off-screen, `Remove` button placed at `viewport_w + 104px`, no vertical scroll); tighten `test_settings_trust_section_narrow_viewport_and_long_text_layout` to assert child bounds.
- **Medium:**
  - `BUG-0051` — Removing a `known_hosts` entry calls `TrustedKeys::remove(&key)` instead of `remove_label(&label)`, deleting sibling labels sharing that host key.
  - `BUG-0053` — `windows_service.rs` reports `SERVICE_STOP_PENDING` after `run_host` finishes instead of when `SERVICE_CONTROL_STOP`/`SHUTDOWN` arrives.
- **Low:** `BUG-0052` — `Message::OpenSettingsDrawer` does not reload `trust_state` when reopening onto `SettingsSection::Trust`.
- **Deferred steps to re-split:** none.
- **Ready to close (pending approval):** `BUG-0047`, `BUG-0048`, `BUG-0049`, `BUG-0010` (keep `FEAT-0003` open until `BUG-0050`–`BUG-0052` are fixed).
- **Decisions for user:** Confirm closing `BUG-0047`, `BUG-0048`, `BUG-0049`, and `BUG-0010` now (while keeping `FEAT-0003` open for the follow-up fix phase).
