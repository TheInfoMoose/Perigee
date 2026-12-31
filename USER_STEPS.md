# Perigee User Verification Steps

Dedicated operator runbook for privileged host-only and live physical hardware validation gates referenced by `**[USER] <ID>**` rows in `STEPPED_IMPLEMENTATION_PLAN.md`.

**Build & Test-Device Rules:**
- Only the **Primary Dev PC** (Linux builds) and **GitHub Actions** (cross-platform CI and Windows/macOS/Linux release artifacts via `.github/workflows/release.yml`) are used to build binaries or packages.
- Never install `git`, Rust/Cargo, WiX, or run `.ps1` build scripts on test devices. Test devices consume pre-built artifacts only.
- Never assume state on any device—each step verifies preconditions before acting.

---

## `[USER] 20BE` — Live Linux `vkms` + Windows Native-Scaling, `LocalSystem` WTS Service & Cross-OS Streaming Verification

**Covers:** `FEAT-0008` (`BUG-0134`, `BUG-0135`, `BUG-0137`) plus carried-over `[USER] 19BD` live Windows/Linux hardware checks (`BUG-0076`, `BUG-0113`, `BUG-0114`, `BUG-0118`, `BUG-0121`, `BUG-0129`, `BUG-0130`, `FEAT-0005`, `FEAT-0006`, `FEAT-0010`).

### Completed Agent-Domain Prerequisites (Already Verified)

- `main` (`3493303`) is pushed to `origin/main`.
- GitHub Actions CI run `52895629827` passed all 5 jobs (`Security & Dependency Audit`, `Code Quality & Clippy`, `Test (ubuntu-latest)`, `Test (windows-latest)`, `Test (macos-latest)`).
- Linux release binaries are pre-built on the Primary Dev PC in `/srv/devshare/Perigee/target/release/`: `perigee` and `perigee-host`.
- Local Linux kernel `7.2.15`, `vkms` module (`loaded`), and `/sys/kernel/config/vkms` (`available`) are verified on the Primary Dev PC.
- Windows `x86_64` portable archive (`perigee-0.1.0-rc1-dev-x86_64-pc-windows-msvc.zip`) and MSI installer (`perigee-0.1.0-rc1-dev-x86_64-pc-windows-msvc.msi`) are built on GitHub Actions (`release.yml` run `52902800093`, `publish_github_release=false`) and staged by the agent into `/srv/devshare/Perigee/dist/windows/` (accessible over SMB `devshare` once downloaded).

---

### Step 1: Verify Linux headless `vkms` virtual display creation & teardown (`BUG-0135`, `FEAT-0008`)

*Skip this step if you already verified `virtual-display create` and `remove` on `3493303` / `82f8159`.*

**Starting point:** Terminal on the Primary Dev PC in `/srv/devshare/Perigee`.

Confirm the pre-built binary and current `vkms` readiness (no root required):

```bash
./target/release/perigee-host headless-check
```

**Expected end state:** Output shows `vkms module: loaded` and `vkms configfs: available`. If `vkms module: not loaded`, run `sudo modprobe vkms` first.

Create a reversible `perigee0` virtual display via configfs:

```bash
sudo ./target/release/perigee-host virtual-display create --name perigee0 --width 1920 --height 1080 --refresh 60
```

**Validation:** Confirm the output truthfully reports either `(applied via configfs EDID: 1920x1080@60Hz)` or `(requested 1920x1080@60Hz not applied: ... drm_add_modes_noedid ...)` and confirm the new virtual connector appears in:

```bash
./target/release/perigee-host headless-check
```

Tear down `perigee0`:

```bash
sudo ./target/release/perigee-host virtual-display remove --name perigee0
```

**Validation:** Confirm `perigee-host virtual-display remove` prints `virtual-display removed: perigee0` and `perigee0` is gone from `/sys/kernel/config/vkms`:

```bash
ls -la /sys/kernel/config/vkms
```

---

### Step 2: Stage pre-built Windows artifacts on the Windows test host (no `git`, no build tools, no `.ps1` scripts)

**Expected end state of Step 1:** Agent has downloaded GitHub Actions run `52902800093` artifacts into `/srv/devshare/Perigee/dist/windows/` on the Primary Dev PC (`perigee-0.1.0-rc1-dev-x86_64-pc-windows-msvc.zip` and `.msi`).
**Context:** Standard (non-elevated) PowerShell terminal on the Windows 11 test host (e.g., Dell Precision 3460 booted into Windows 11 Pro). No `ExecutionPolicy` change is required because zero `.ps1` scripts are executed.

First, verify 64-bit Windows and confirm the `devshare` SMB path is reachable (replace `<dev-pc-smb>` with your Primary Dev PC's LAN hostname or IP):

```powershell
[Environment]::Is64BitOperatingSystem; Test-Path "\\<dev-pc-smb>\devshare\Perigee\dist\windows\perigee-0.1.0-rc1-dev-x86_64-pc-windows-msvc.zip"
```

**Expected result:** Both lines print `True`. (If `Test-Path` returns `False`, confirm the `devshare` SMB share is mounted/reachable or copy the two files via USB into `C:\Temp\perigee-test\`.)

Create a local staging directory and copy both artifacts locally (avoiding running `.exe`/`.msi` directly off SMB):

```powershell
New-Item -ItemType Directory -Force -Path C:\Temp\perigee-test\bin | Out-Null; Copy-Item "\\<dev-pc-smb>\devshare\Perigee\dist\windows\perigee-0.1.0-rc1-dev-x86_64-pc-windows-msvc.*" -Destination C:\Temp\perigee-test\ -Force
```

Clear any network Zone.Identifier mark and extract the portable `.zip` into `C:\Temp\perigee-test\bin`:

```powershell
Get-ChildItem C:\Temp\perigee-test\perigee-0.1.0-rc1-dev-x86_64-pc-windows-msvc.* | Unblock-File; Expand-Archive -Path C:\Temp\perigee-test\perigee-0.1.0-rc1-dev-x86_64-pc-windows-msvc.zip -DestinationPath C:\Temp\perigee-test\bin -Force
```

**Validation:** Confirm both pre-built executables exist and no existing `PerigeeHost` service or process is active before interactive testing:

```powershell
Get-ChildItem C:\Temp\perigee-test\bin\perigee*.exe; Get-Service PerigeeHost -ErrorAction SilentlyContinue; Get-Process perigee-host -ErrorAction SilentlyContinue
```

---

### Step 3: Verify interactive Windows native-scaling resize (`BUG-0134`, `BUG-0137`, `FEAT-0008`)

**Expected end state of Step 2:** `C:\Temp\perigee-test\bin\perigee-host.exe` and `perigee.exe` exist locally, and no `PerigeeHost` service is running.
**Context:** Standard PowerShell terminal on the Windows test host in `C:\Temp\perigee-test\bin`, paired with a terminal on the Primary Dev PC in `/srv/devshare/Perigee`.

*(Note: If the Primary Dev PC has not yet paired/pinned this Windows host's node key, pair or pin it first using `.\perigee-host.exe pair` / `./target/release/perigee trust add`, and verify Windows Firewall permits UDP port `4433` on the Private/LAN profile.)*

On the Windows test host (`C:\Temp\perigee-test\bin`), start the interactive host bound to the test host's LAN/VPN IP (replace `<windows-lan-ip>` with the Windows host's LAN or WireGuard IP; uses non-persistent `CDS_TYPE(0)` mode switches that revert on reboot):

```powershell
cd C:\Temp\perigee-test\bin; .\perigee-host.exe --media live --codec av1 --bind <windows-lan-ip>:4433
```

**Expected end state:** `perigee-host.exe` stays running in this terminal listening on `<windows-lan-ip>:4433`.

**Context switch:** Terminal on the Primary Dev PC in `/srv/devshare/Perigee`. Connect with pre-built `perigee` using client-native dynamic scaling (replace `<windows-target>` with your saved profile name or `<windows-lan-ip>:4433`):

```bash
./target/release/perigee connect <windows-target> --window --scaling native
```

**Validation checklist:**
1. Initial desktop renders smoothly in the `wgpu` viewport.
2. Resize the viewer window to a standard supported mode (e.g., `1280x720` or `1920x1080`), wait ~250 ms after releasing the drag, and confirm Windows switches mode cleanly with no disconnect, no spurious `scale_factor` flip-flop (`BUG-0137`), and accurate pointer clicks.
3. If the Windows test host has multiple monitors, stop the host (`Ctrl+C`), restart with `--output 1`, reconnect with `--scaling native`, and confirm only monitor 2 resizes and pointer clicks stay aligned on monitor 2 (`BUG-0134`).
4. Resize to an unsupported arbitrary window size and confirm the session continues with aspect-preserving letterboxing.
5. Exit the viewer (`Ctrl+Alt+Shift+Q`) and stop interactive `perigee-host.exe` (`Ctrl+C`).

---

### Step 4: Install and verify `PerigeeHost` as `LocalSystem` WTS service (`BUG-0076`, `BUG-0129`, `BUG-0130`, `FEAT-0010`)

**Expected end state of Step 3:** Interactive `perigee-host.exe` has stopped cleanly.
**Context:** **Administrator PowerShell** terminal on the Windows test host (right-click PowerShell → *Run as administrator*).

First, verify the terminal is elevated (must print `True`):

```powershell
([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
```

Install the pre-built MSI (`C:\Program Files\Perigee\`; not added to `%PATH%` automatically):

```powershell
msiexec /i C:\Temp\perigee-test\perigee-0.1.0-rc1-dev-x86_64-pc-windows-msvc.msi
```

**Validation:** Confirm `PerigeeHost` is registered as `LocalSystem` with `--media follow-seat --codec av1`:

```powershell
sc.exe qc PerigeeHost
```

*(Note: By default `perigee-host.exe` binds `127.0.0.1:4433`. To accept LAN/VPN connections from the Linux Dev PC, set the machine-level `PERIGEE_BIND_ADDR` environment variable before starting the service, replacing `<windows-lan-ip>` with the Windows host's LAN/VPN IP:)*

```powershell
[Environment]::SetEnvironmentVariable("PERIGEE_BIND_ADDR", "<windows-lan-ip>:4433", "Machine")
```

Start the service (the MSI does not auto-start on install):

```powershell
Start-Service PerigeeHost
```

**Validation:** Confirm the service status is `Running`:

```powershell
Get-Service PerigeeHost
```

**Context switch:** Terminal on the Primary Dev PC in `/srv/devshare/Perigee`. Launch the pre-built Perigee TUI:

```bash
./target/release/perigee tui
```

**Validation checklist:**
1. **TUI scaling & layout (`FEAT-0008`, `BUG-0121`, `FEAT-0005`):** Resize terminal across `60x18`, `84x18..24`, and larger; add/edit a profile toggling `Scaling` (`[LETTERBOX]` / `[NATIVE]`); verify persistence, unclipped `Local Node Key:`, favorites toggle, long search scroll, Trust Manager 64-char hex keys, SSH pairing, and back-to-back viewport launch.
2. **Active desktop (`WinSta0\Default`) & zero `HDESK` leak (`BUG-0129`):** Connect to the Windows `PerigeeHost` service, move the mouse continuously for 30+ seconds and type keys, and verify smooth DXGI capture + `SendInput` and stable handle count on `perigee-host.exe`.
3. **Secure desktop switch (`WinSta0\Winlogon`):** Press `Win+L` or trigger a UAC prompt; confirm capture and input continue on the lock/UAC desktop without dropping the session.
4. **Fast User Switching / console detach (`BUG-0130`):** Switch console users (or lock/disconnect console) and switch back; confirm the previous `capture-worker` exits cleanly and a fresh worker spawns without hanging.
5. **Clean teardown (`BUG-0076`, `FEAT-0010`):** Exit the viewer (`Ctrl+Alt+Shift+Q`).

**Context switch:** Administrator PowerShell terminal on the Windows test host. Stop `PerigeeHost`:

```powershell
Stop-Service PerigeeHost
```

**Validation:** Confirm zero orphaned `perigee-host.exe` processes remain (must return no output):

```powershell
Get-Process perigee-host -ErrorAction SilentlyContinue
```

---

### Step 5: Verify Windows client ↔ Linux host streaming & clipboard (`BUG-0113`, `BUG-0114`, `BUG-0118`, `FEAT-0006`, `FEAT-0010`)

**Expected end state of Step 4:** `PerigeeHost` is stopped cleanly with zero orphaned processes.
**Context:** Terminal on the Primary Dev PC in `/srv/devshare/Perigee` (host) and standard PowerShell terminal on the Windows test host in `C:\Temp\perigee-test\bin` (or `C:\Program Files\Perigee`, which is not on `%PATH%` by default).

On the Primary Dev PC, confirm `perigee-host` is running (either `systemctl status perigee-host` or interactive `./target/release/perigee-host --media live --codec av1 --bind <linux-lan-ip>:4433`):

```bash
systemctl is-active perigee-host || echo "not running via systemd; start ./target/release/perigee-host --media live --codec av1 --bind <linux-lan-ip>:4433"
```

**Context switch:** Standard PowerShell terminal on the Windows test host in `C:\Temp\perigee-test\bin`. Launch the pre-built Windows client (replace `<linux-target>` with your Linux host profile or `<linux-lan-ip>:4433`):

```powershell
cd C:\Temp\perigee-test\bin; .\perigee.exe connect <linux-target> --window --reconnect
```

*(Or run `.\perigee.exe tui` to launch from the Windows TUI; to put the MSI-installed binary on your user `%PATH%`, add `C:\Program Files\Perigee` in System Environment Variables.)*

**Validation checklist:**
1. DX12 `wgpu` rendering and Media Foundation HW/SW decode work smoothly.
2. Restart the Linux host while connected and confirm the Windows viewer automatically reconnects and resumes streaming (re-syncing native scaling if `--scaling native` is used).
3. Copy/paste both text and an image bidirectionally between Linux host and Windows client (`FEAT-0006`).

---

### Next Step After Completing `[USER] 20BE`

Phase 20b code review is already committed at `3493303`. Report the live test outcomes (or any failure logs) in a fresh **Gemini Neon (High)** `/phase-plan` session to close verified items (`BUG-0134`, `BUG-0135`, `BUG-0137`, `FEAT-0008`, and carried-over `[USER] 19BD` items), cut `v0.1.0-rc1` (`TASK-0233`), and transition Nebulous `production` → `post_production`.
