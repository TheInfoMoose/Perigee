# Perigee User Verification Steps

Dedicated operator runbook for host-only, CI, and live hardware verification gates referenced by `**[USER] <ID>**` rows in `STEPPED_IMPLEMENTATION_PLAN.md`.

---

## `[USER] 19BD` — Phase 19b Cross-Platform CI Confirmation & Live Windows/Linux Verification

**Covers:** `BUG-0076`, `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0119`, `BUG-0121`, `BUG-0124`, `BUG-0128`, `BUG-0129`, `BUG-0130`, `TASK-0175`, `TASK-0240`, `FEAT-0005`, `FEAT-0006`, `FEAT-0010` (folds carried-over `[USER] 19AF` / `[USER] 18CD` checks).

**Prerequisites:**
- Phase 19b automated steps (`STEP 19BA`, `STEP 19BB`, `STEP 19BC`) are committed on `main`.
- **Starting point:** A terminal on your Linux development workstation in the repository root `/srv/devshare/Perigee`.

### Step 1: Push Phase 19b commits to `origin/main`

Run from `/srv/devshare/Perigee`:

```bash
git push origin main
```

### Step 2: Validate GitHub Actions cross-platform CI

**Expected end state of Step 1:** `main` is pushed to `origin` and GitHub Actions has triggered `.github/workflows/ci.yml` on the new commit.
**Context:** GitHub Actions web UI (or `gh` CLI from `/srv/devshare/Perigee`).

Verify all 5 CI jobs pass green before proceeding to any live hardware test:
1. `Security & Dependency Audit` (`cargo audit --deny warnings` + `cargo deny check`).
2. `Code Quality & Clippy` (`ubuntu-latest`, enforcing `[workspace.lints.clippy]` `unwrap_used`/`expect_used` denials).
3. `Test` on `ubuntu-latest`, `windows-latest`, and `macos-latest` — confirming `Run Cross-Platform Clippy Linter` (`-D warnings`) passes with zero `unused_imports` (`BUG-0128`), zero `unused_assignments` (`BUG-0124`), and zero `cargo::unused_dependencies` warnings (`TASK-0240`).

### Step 3: Build the Windows MSI package

**Expected end state of Step 2:** All 5 GitHub Actions CI jobs are green on `main` (confirming Windows and macOS Clippy and tests pass cleanly).
**Context:** PowerShell terminal on your Windows test host in the Perigee repository root (after pulling the verified `main` commit).

```powershell
git pull --ff-only origin main
```

Next, build the release binaries and WiX v4 MSI installer from the same Windows PowerShell terminal in the repository root:

```powershell
.\packaging\windows\package-windows.ps1
```

### Step 4: Install and start `PerigeeHost` as `LocalSystem`

**Expected end state of Step 3:** The MSI installer has been generated under the packaging output directory and `PerigeeHost` binaries built cleanly.
**Context:** Elevated PowerShell terminal on the Windows test host in the Perigee repository root.

Install the generated `.msi` package (replace `<installer.msi>` with the built MSI filename from Step 3 output):

```powershell
msiexec /i <installer.msi>
```

Confirm the `PerigeeHost` service is registered as `LocalSystem` with `--media follow-seat --codec av1` and running:

```powershell
sc.exe qc PerigeeHost
```

Check the live service state:

```powershell
Get-Service PerigeeHost
```

### Step 5: Verify live Windows WTS Session-0 service (`WinSta0\Default`, `Winlogon`, Fast User Switching, and zero `HDESK` leak)

**Expected end state of Step 4:** `PerigeeHost` is running under `LocalSystem` on the Windows test host and paired/trusted with your Linux workstation.
**Context:** Terminal on your Linux workstation in `/srv/devshare/Perigee` (and observing the Windows test host).

Launch the Perigee TUI from `/srv/devshare/Perigee` (after building if needed):

```bash
cargo run --locked -p perigee-cli -- tui
```

Validate each behavior in sequence:
1. **Active user desktop (`WinSta0\Default`) & zero `HDESK` leak (`BUG-0129`):** Connect to the Windows host, move the mouse continuously for 30+ seconds and type keys across monitors, and verify smooth DXGI capture + `SendInput` and stable handle count on `perigee-host.exe` (no steady handle growth in Task Manager / Process Explorer).
2. **Secure desktop switch (`WinSta0\Winlogon`):** Press `Win+L` (lock screen) or trigger a UAC prompt; confirm the worker re-attaches via `sync_thread_to_input_desktop`, DXGI capture resumes, and input works on the lock/UAC desktop without dropping the session.
3. **Fast User Switching / console detach (`BUG-0130`):** Switch console users (or disconnect the active console session) and switch back; confirm the previous `capture-worker` exits cleanly and `WindowsWorkerCapturer` recovers and spawns a worker in the newly active console session rather than hanging.
4. **Clean teardown (`BUG-0076`, `FEAT-0010`):** Exit the viewer (`Ctrl+Alt+Shift+Q`) and stop `PerigeeHost`; confirm zero orphaned `perigee-host.exe` capture-worker processes remain on the Windows host.

### Step 6: Verify carried-over TUI & Windows client ↔ Linux host streaming checks

**Expected end state of Step 5:** Windows `PerigeeHost` service checks passed and zero orphaned worker processes remain.
**Context:** Terminal on your Linux workstation (host) and terminal on your Windows test host (client).

1. **Linux & Windows TUI layout & lifecycle (`BUG-0121`, `FEAT-0005`):** Exercise `perigee tui` at `60x18`, `84x18..24`, and larger terminal sizes: profile add/edit/delete, favorites toggle, long search scroll, Trust Manager 64-char hex keys, SSH pairing, and double-connect viewport handoff.
2. **Windows client ↔ Linux host (`BUG-0113`, `BUG-0114`, `BUG-0118`, `FEAT-0006`, `FEAT-0010`):** Connect from Windows (`perigee tui` or `perigee connect --window --reconnect`) to a Linux host running `perigee-host --media follow-seat` and verify DX12 `wgpu` rendering, Media Foundation HW/SW decode fallback, auto-reconnect on host restart, and bidirectional clipboard sync.

*(Note: `v0.1.0-rc1` release cut `TASK-0233` and Nebulous `production` → `post_production` transition remain deferred until client scaling and full headless access `FEAT-0008` are implemented and verified.)*

### Step 7: Hand off to Phase 19b Review

**Expected end state of Step 6:** All CI jobs and live verification checks have completed (or any failure logs have been captured).
**Context:** Fresh `Neon High` session in `/srv/devshare/Perigee`.

Run `/phase-review` in a fresh `Neon High` session to review Phase 19b and close verified items.
