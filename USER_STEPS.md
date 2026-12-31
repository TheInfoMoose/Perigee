# Perigee User Verification Steps

Dedicated operator runbook for host-only, CI, and live hardware verification gates referenced by `**[USER] <ID>**` rows in `STEPPED_IMPLEMENTATION_PLAN.md`.

---

## `[USER] 20BE` — Phase 20 + Phase 20b Cross-Platform CI, Headless `vkms` / Client-Native Scaling & Carried-Over Live Windows/Linux Verification

**Covers:** `FEAT-0008` (Phase 20 + Phase 20b fixes `BUG-0134`, `BUG-0135`, `BUG-0136`, `BUG-0137`, `TASK-0262`) plus carried-over `[USER] 19BD` live Windows/Linux hardware checks (`BUG-0076`, `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0121`, `BUG-0129`, `BUG-0130`, `FEAT-0005`, `FEAT-0006`, `FEAT-0010`).

**Prerequisites:**
- Phase 20 (`STEP 20A`–`STEP 20G`) and Phase 20b (`STEP 20BA`–`STEP 20BD`) automated steps are committed on `main`.
- **Starting point:** A terminal on your Linux development workstation in the repository root `/srv/devshare/Perigee`.

### Step 1: Push Phase 20 and Phase 20b commits to `origin/main`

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
3. `Test` on `ubuntu-latest`, `windows-latest`, and `macos-latest` — confirming `Run Cross-Platform Clippy Linter` (`-D warnings`) and all unit/loopback tests (including `test_loopback_topology_layout_and_dynamic_resize`) pass cleanly.

### Step 3: Verify Linux headless `vkms` virtual display creation & removal (`FEAT-0008`)

**Expected end state of Step 2:** All 5 GitHub Actions CI jobs are green on `main`.
**Context:** Terminal on your Linux test machine (or disposable Linux VM) in `/srv/devshare/Perigee` running Linux kernel `>= 6.12` with `vkms` configfs support.

First, build the release `perigee-host` binary from `/srv/devshare/Perigee`:

```bash
cargo build --locked --release -p perigee-host
```

Probe current kernel/DRM/`vkms` status without root:

```bash
./target/release/perigee-host headless-check
```

If `vkms module: not loaded` or `vkms configfs: not available`, load `vkms` and ensure configfs is mounted (reversible; does not persist across reboot):

```bash
sudo modprobe vkms
```

Create a reversible `perigee0` virtual display via configfs and confirm the CLI output truthfully reports whether configfs EDID was applied or kernel default `drm_add_modes_noedid` modes remain active (`BUG-0135`):

```bash
sudo ./target/release/perigee-host virtual-display create --name perigee0 --width 1920 --height 1080 --refresh 60
```

Confirm the new virtual connector appears in `headless-check`:

```bash
./target/release/perigee-host headless-check
```

Cleanly tear down the virtual display and confirm removal:

```bash
sudo ./target/release/perigee-host virtual-display remove --name perigee0
```

### Step 4: Build the Windows MSI package

**Expected end state of Step 3:** Linux `vkms` create/check/remove passed cleanly and `perigee0` has been removed (or left active only if intentionally testing a headless Linux host).
**Context:** PowerShell terminal on your Windows test host in the Perigee repository root.

```powershell
git pull --ff-only origin main
```

Build the release binaries and WiX v4 MSI installer from the same Windows PowerShell terminal in the repository root:

```powershell
.\packaging\windows\package-windows.ps1
```

### Step 5: Verify interactive Windows native-scaling resize (`FEAT-0008`)

**Expected end state of Step 4:** Windows release binaries and MSI installer built cleanly.
**Context:** Interactive (non-service) PowerShell terminal on your Windows test host in the Perigee repository root, and a terminal on your Linux workstation in `/srv/devshare/Perigee`.

Start an interactive Windows host on the Windows test host (uses non-persistent `CDS_TYPE(0)` mode switches that revert cleanly on reboot):

```powershell
.\target\release\perigee-host.exe --media live --codec av1
```

From `/srv/devshare/Perigee` on your Linux workstation, connect with client-native dynamic scaling enabled (replace `<windows-target>` with your saved profile name or host address):

```bash
cargo run --locked -p perigee-cli -- connect <windows-target> --window --scaling native
```

Validate:
1. Initial desktop renders smoothly in the `wgpu` viewport.
2. Resize the viewer window to a standard mode supported by the Windows display/virtual display (e.g., `1280x720` or `1920x1080`); wait ~250 ms after releasing the drag and confirm the Windows display switches mode cleanly without disconnecting or spurious `scale_factor` flip-flops (`BUG-0137`), and pointer clicks remain accurately aligned.
3. If your Windows host has multiple monitors, test starting `perigee-host.exe --media live --codec av1 --output 1` and verify `--scaling native` resizes only monitor 2 and keeps mouse clicks aligned on monitor 2 (`BUG-0134`).
4. Resize to an unsupported arbitrary window size and confirm the session continues seamlessly with aspect-preserving letterboxing.
5. Exit the viewer (`Ctrl+Alt+Shift+Q`) and stop the interactive `perigee-host.exe` (`Ctrl+C`).

### Step 6: Install and verify `PerigeeHost` as `LocalSystem` WTS service (`BUG-0076`, `BUG-0129`, `BUG-0130`, `FEAT-0010`)

**Expected end state of Step 5:** Interactive `perigee-host.exe` has stopped cleanly.
**Context:** Elevated PowerShell terminal on the Windows test host in the Perigee repository root.

Install the generated `.msi` package (replace `<installer.msi>` with the built MSI filename from Step 4 output):

```powershell
msiexec /i <installer.msi>
```

Confirm the `PerigeeHost` service is registered as `LocalSystem` with `--media follow-seat --codec av1`:

```powershell
sc.exe qc PerigeeHost
```

Confirm the service is running:

```powershell
Get-Service PerigeeHost
```

From `/srv/devshare/Perigee` on your Linux workstation, launch the Perigee TUI:

```bash
cargo run --locked -p perigee-cli -- tui
```

Validate in sequence:
1. **TUI scaling & layout (`FEAT-0008`, `BUG-0121`, `FEAT-0005`):** Exercise `perigee tui` at `60x18`, `84x18..24`, and larger sizes: add/edit a profile toggling `Scaling` (`[LETTERBOX]` / `[NATIVE]`), confirm persistence and unclipped `Local Node Key:`, favorites toggle, long search scroll, Trust Manager 64-char hex keys, SSH pairing, and double-connect viewport handoff.
2. **Active user desktop (`WinSta0\Default`) & zero `HDESK` leak (`BUG-0129`):** Connect to the Windows `PerigeeHost` service, move the mouse continuously for 30+ seconds and type keys across monitors, and verify smooth DXGI capture + `SendInput` and stable handle count on `perigee-host.exe`.
3. **Secure desktop switch (`WinSta0\Winlogon`):** Press `Win+L` (lock screen) or trigger a UAC prompt; confirm the worker re-attaches via `sync_thread_to_input_desktop`, DXGI capture resumes, and input works on the lock/UAC desktop without dropping the session.
4. **Fast User Switching / console detach (`BUG-0130`):** Switch console users (or disconnect the active console session) and switch back; confirm the previous `capture-worker` exits cleanly and `WindowsWorkerCapturer` spawns a fresh worker in the newly active console session rather than hanging.
5. **Clean teardown (`BUG-0076`, `FEAT-0010`):** Exit the viewer (`Ctrl+Alt+Shift+Q`) and stop `PerigeeHost`; confirm zero orphaned `perigee-host.exe` capture-worker processes remain on the Windows host.

### Step 7: Verify Windows client ↔ Linux host streaming & clipboard (`BUG-0113`, `BUG-0114`, `BUG-0118`, `FEAT-0006`, `FEAT-0010`)

**Expected end state of Step 6:** Windows `PerigeeHost` service checks passed and zero orphaned worker processes remain.
**Context:** Terminal on your Linux workstation (host) and terminal on your Windows test host (client).

Connect from Windows (`perigee tui` or `perigee connect --window --reconnect`) to your Linux host running `perigee-host --media follow-seat` and verify:
1. DX12 `wgpu` rendering and Media Foundation HW/SW decode fallback.
2. Auto-reconnect on Linux host restart (confirming viewer reconnects and re-syncs native scaling when `--scaling native` is active).
3. Bidirectional clipboard sync (text and image) between Linux host and Windows client.

*(Note: Once `[USER] 20BE` passes and Phase 20b review closes `FEAT-0008`, `BUG-0134`–`BUG-0137`, `TASK-0262`, and verified live items, `TASK-0233` `v0.1.0-rc1` cut and Nebulous `production` → `post_production` transition will be unblocked.)*

### Step 8: Hand off to Phase 20b Review

**Expected end state of Step 7:** All CI jobs and live verification checks have completed (or any failure logs have been captured).
**Context:** Fresh `Neon High` session in `/srv/devshare/Perigee`.

Run `/phase-review` in a fresh `Neon High` session to review Phase 20b and close verified items.
