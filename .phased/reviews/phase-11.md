# Phase 11 review

Range: `fa69271b0ad0f8fe54c8668b61a4a38afe43186e..d90e1857429ca71b60a93a2fcaa52b8288a7caf7`

## Independent pass

### Findings

1. **`packaging/windows/perigee.wxs:48-63` — `new defect`**
   - **Trigger:** Installing the MSI on Windows and rebooting (due to `Start="auto"`) or manually starting the `PerigeeHost` service via `sc start PerigeeHost` / Services MMC.
   - **Effect:** `perigee.wxs` registers `perigee-host.exe` directly as a Windows Service (`Type="ownProcess"`, `Start="auto"`, `Account="NT AUTHORITY\LocalService"`), but `crates/perigee-host/src/main.rs` is a plain `#[tokio::main]` console executable with no Windows Service Control Manager (SCM) integration (`StartServiceCtrlDispatcherW` / `RegisterServiceCtrlHandlerExW` / `SetServiceStatus`). SCM will wait 30 seconds for `StartServiceCtrlDispatcher` and then terminate `perigee-host.exe` with Error 1053 ("The service did not respond to the start or control request in a timely fashion"), so the service can never reach `SERVICE_RUNNING` or stop cleanly via SCM.
   - **Sibling check:** Linux (`packaging/linux/perigee-host.service`) uses `Type=simple` and macOS (`packaging/macos/com.theinfomoose.perigee-host.plist`) uses `launchd` foreground execution, both of which match `perigee-host`'s foreground process model. Only Windows SCM requires an explicit dispatcher handshake.

2. **`packaging/windows/perigee.wxs:78-82` — `new defect`**
   - **Trigger:** Installing the MSI on Windows when Windows Installer processes the `LockPermissions` table for `PERIGEE_CONFIG_DIR` (`%ProgramData%\Perigee`).
   - **Effect:** `<Permission User="NT AUTHORITY\LocalService" GenericAll="yes" />` compiles to the MSI `LockPermissions` table with `User="NT AUTHORITY\LocalService"` and an empty `Domain` column. `LockPermissions` requires `Domain="NT AUTHORITY"` and `User="LocalService"` as separate attributes (and localized group names like `Administrators` also fail on non-English Windows unless resolved via `WixToolset.Util.wixext` / well-known SIDs). Putting `NT AUTHORITY\LocalService` in `User` causes MSI installation to fail with Error 1609 ("An error occurred while applying security settings").

3. **`packaging/macos/com.theinfomoose.perigee-host.plist:4-9` — `new defect`**
   - **Trigger:** Following the plist's setup comment to run `perigee-host trust add` (or `identity` / `pair`) against `/Library/Application Support/Perigee` (mode `0700`, owned by `_perigee:_perigee`) using `sudo` without `-u _perigee`.
   - **Effect:** `perigee_net::fsutil::write_private_file` (`crates/perigee-net/src/fsutil.rs:46-58`) creates temp files with mode `0600` owned by the invoking user and renames them into place. Running `sudo perigee-host trust add ...` as `root` leaves `trusted_clients` (or `identity.key`) owned by `root:wheel` with mode `0600`, making it unreadable (`EACCES`) to the `_perigee` daemon. The comment should explicitly instruct running admin commands as `_perigee` (e.g., `sudo -u _perigee ...`).

### What was traced
- Diffed and read in full all 6 changed files: `packaging/linux/AppRun`, `packaging/linux/package-linux.sh`, `packaging/macos/com.theinfomoose.perigee-host.plist`, `packaging/macos/package-macos.sh`, `packaging/windows/package-windows.ps1`, `packaging/windows/perigee.wxs`.
- Verified shell syntax (`bash -n`) on `AppRun`, `package-linux.sh`, and `package-macos.sh` — all passed.
- Verified XML well-formedness (`xml.etree.ElementTree.parse`) on `perigee.wxs` and `com.theinfomoose.perigee-host.plist` — both passed.
- Traced `perigee` binary name (`crates/perigee-cli/Cargo.toml`), `perigee-host` CLI/env config handling (`crates/perigee-host/src/main.rs`, `crates/perigee-host/src/host.rs`), `fsutil::write_private_file` (`crates/perigee-net/src/fsutil.rs`), and `.github/workflows/release.yml` build steps.
- Checked `packaging/linux/AppRun` dispatch (`ARGV0` basename `perigee` and `--cli` flag), `package-linux.sh` (tarball, `.deb`, `.rpm` + `Requires: acl`, `.AppImage`), `package-macos.sh` (tarball + `Perigee.app`), and `package-windows.ps1` (`.zip` + `.msi`). No regressions found in those paths.
- Checked all 6 changed files for sensitive data (hosts, IPs, emails, tokens, internal paths) — none found.

### What was not checked
- End-to-end execution of `package-linux.sh` (`.tar.gz`, `.deb`, `.rpm`, `.AppImage` generation and runtime smoke tests), as release binaries were not built in this review.
- macOS packaging (`package-macos.sh`, `codesign`, `hdiutil`) and `launchd` loading (Linux host only).
- Windows packaging (`package-windows.ps1`, `wix build` with WiX v5) and MSI install/uninstall/service-start testing (Linux host only).

<!-- SEALED: Independent pass locked -->

## Contract pass

### Step-by-step contract assessment
- **STEP 11A (`TASK-0154`, `9c8cf96`) — Met:** `packaging/linux/package-linux.sh` adds `Requires: acl` to the RPM spec, installs `perigee` (`0755`) in tarball, `.deb`, `.rpm` (`%install` + `%files`), and AppImage, and updates `.deb`/`.rpm` descriptions. `packaging/linux/AppRun` adds `INVOKED_NAME == "perigee"` and `--cli` dispatch while preserving existing `perigee-host`/`perigee-ui` paths. No unrequested changes or deviations.
- **STEP 11B (`TASK-0155`, `2c2fffe`) — Met (with plan-origin finding #3):** `packaging/macos/com.theinfomoose.perigee-host.plist` adds `UserName`/`GroupName` (`_perigee`), `PERIGEE_CONFIG_DIR` (`/Library/Application Support/Perigee`), and the requested XML comment. `packaging/macos/package-macos.sh` ships `perigee` in tarball and `Perigee.app`. No deviations from the contract.
- **STEP 11C (`TASK-0156`, `0a2213f`) — Met per contract, blocked by plan-origin findings #1 and #2:** `packaging/windows/perigee.wxs` and `packaging/windows/package-windows.ps1` match every contract item and `POST_GATE` assertion exactly, including `<ServiceInstall Start="auto" ...>` and `<Permission User="NT AUTHORITY\LocalService" ...>` without `Domain`. Both defects originate in the STEP 11C specification itself.

### Deferrals & amendments
- None in Phase 11 (`.phased/deferred/` contains only prior phases `5A`, `5BH`, `8G`; no `.phased/amendments/`).

### Origin assignment for independent findings
- **Finding #1 (`BUG-0047`, high) — `plan`:** STEP 11C explicitly required registering `perigee-host.exe` as a `Start="auto"` `ownProcess` Windows Service even though `crates/perigee-host/src/main.rs` has no Windows SCM dispatcher (`StartServiceCtrlDispatcherW`).
- **Finding #2 (`BUG-0048`, high) — `plan`:** STEP 11C explicitly required `<Permission User="NT AUTHORITY\LocalService" GenericAll="yes" />` (and its `POST_GATE` asserted `p.attrib['User'] == 'NT AUTHORITY\\LocalService'`), omitting `Domain="NT AUTHORITY"` required by MSI `LockPermissions` (Error 1609).
- **Finding #3 (`BUG-0049`, low) — `plan`:** STEP 11B specified the plist comment without instructing operators to run `perigee-host trust add` as `_perigee` (`sudo -u _perigee`), risking `root:wheel` `0600` files unreadable by `_perigee`.

### `Advances:` items
- **`BUG-0017`** — Ready to close (fully met by STEP 11A).
- **`BUG-0010`** — Keep open until `BUG-0047`, `BUG-0048`, and `BUG-0049` are resolved.
- **`TASK-0067`** — Keep open (installer portion done; `.github/workflows/release.yml` workspace-test step remains out-of-band).

## Handoff

- **Verdict:** Needs follow-up (Phase 11b) before closing `BUG-0010`; Linux packaging (`STEP 11A` / `BUG-0017`) and CLI shipping across all platforms are clean, while Windows MSI service/ACL changes (`STEP 11C`) have two high-severity plan-origin defects.
- **High priority:**
  - `BUG-0047` (`perigee_host`, pending): `perigee-host.exe` lacks Windows SCM support (`StartServiceCtrlDispatcherW`), causing `PerigeeHost` `Start="auto"` service to fail with Error 1053 on boot/start.
  - `BUG-0048` (`packaging`, pending): `packaging/windows/perigee.wxs` `<Permission User="NT AUTHORITY\LocalService">` omits `Domain="NT AUTHORITY"` in MSI `LockPermissions`, causing install Error 1609 (and localized `Administrators` lookup failure).
- **Low priority:**
  - `BUG-0049` (`packaging`, pending): `packaging/macos/com.theinfomoose.perigee-host.plist` comment omits `sudo -u _perigee` for `perigee-host trust add`, risking `root:wheel` `0600` files unreadable by `_perigee`.
- **Deferred steps to re-split:** None.
- **Ready to close on approval:** `BUG-0017`. Keep `BUG-0010` and `TASK-0067` open.
- **User decision needed:** For `BUG-0047`, choose whether to (a) implement Windows SCM support in `perigee-host` (keeping `ServiceInstall`), or (b) remove `ServiceInstall` from `perigee.wxs` until Windows SCM + Session 0 capture architecture is implemented.
