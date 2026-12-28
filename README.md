# Perigee

<p align="center">
  <img src="packaging/icons/perigee.png" alt="Perigee Logo" width="160" height="160" />
</p>

**Perigee** is a direct point-to-point remote desktop application written in Rust over QUIC (`quinn` + `rustls`). It is designed for VPN-only reach with fail-closed interface binding and a CLI-first, headless-first architecture targeting Linux Wayland (tested on COSMIC as a Wayland test ground, including unattended access across the greeter and user sessions), Windows, and macOS, with an interactive `wgpu` + `winit` viewport and a cross-platform terminal UI (`perigee-tui`).

---

## Workspace Crates

Perigee is organized as a 10-crate Rust workspace (`edition = "2024"`, `resolver = "3"`):

| Crate | Role |
| :--- | :--- |
| `perigee-common` | Shared configuration types, atomic `ProfileStore` (`profiles.json`), and OS path/permission helpers. |
| `perigee-protocol` | `postcard` wire framing (`MAX_WIRE_FRAME_BYTES` = 16 MiB), control/input/video/clipboard message schemas. |
| `perigee-snapshots` | Perigee-owned snapshot diffing and integrity metadata primitives for future file transfer. |
| `perigee-link` | Perigee-owned SSH transport and one-time pairing primitives (`russh`). |
| `perigee-net` | Ed25519 `NodeIdentity`, mutual TLS 1.3 (`quinn` + `rustls`), `TrustedKeys`, and fail-closed `VpnSocketFactory`. |
| `perigee-channels` | Bidirectional clipboard channel (`arboard` with `wayland-data-control`) and echo suppression. |
| `perigee-client` | Session demuxing, auto-reconnect backoff, Linux GStreamer / Windows Media Foundation decode, and reusable `wgpu` + `winit` viewer. |
| `perigee-host` | Linux Wayland DMA-BUF/SHM & Windows DXGI capture, GStreamer/Media Foundation AV1/H.264 encode, `/dev/uinput` & Win32 `SendInput` injection, `capture-broker`, and host daemon. |
| `perigee-tui` | Cross-platform `ratatui` + `crossterm` terminal UI for saved connections, pairing/trust management, and launching the `wgpu` viewer. |
| `perigee-cli` | `perigee` CLI entrypoint (interactive TUI default on TTY, `tui`, `connect`, `host`, `pair`, `trust`, `identity`, `profile`). |

---

## Status

| Capability | Status | Current Implementation |
| :--- | :---: | :--- |
| **Transport** | **Works** | `perigee-net` runs QUIC streams and datagrams over `quinn`, `VpnSocketFactory` binds to a named VPN interface or specific IP and fails closed if missing, and the host accept loop skips failed handshakes and shuts down cleanly on `SIGINT`/`SIGTERM`. |
| **CLI & Profiles** | **Works** | `perigee-host` takes `--bind` / `--interface` / `--name` / `--media` / `--codec` / `--output` / `--capture-mode`; `perigee` manages saved connection profiles (`ProfileStore` in `profiles.json`), opens sessions with `perigee connect <profile-or-host> --window --reconnect`, and supports bounded exponential-backoff auto-reconnect. |
| **Auth & Pairing** | **Works** | Every session uses mutual TLS 1.3 over QUIC. Each node has a persistent Ed25519 key (`identity.key`, mode 0600); the client pins the host's key (`known_hosts`) and the host admits only client keys listed in `trusted_clients`, so an untrusted peer fails the TLS handshake. Keys can be exchanged by hand or paired in one step over SSH via `perigee-link` (`perigee-host pair` / `perigee pair`). |
| **Capture** | **Works (Linux); CI-tested (Windows)** | With `--media live` or `--media follow-seat`, Linux `perigee-host` captures Wayland outputs via `ext-image-copy-capture-v1` using DMA-BUF (`zwp_linux_dmabuf_v1` + `gbm`) with automatic `wl_shm` fallback, multi-output `xdg-output-unstable-v1` geometry (`perigee-host outputs`, `--output <INDEX>`), and greeter/session following via the privilege-separated `capture-broker`. Windows `perigee-host --media live` implements DXGI Desktop Duplication (`IDXGIOutput1::DuplicateOutput`) with multi-output enumeration and access-lost recovery (CI-compiled and unit-tested, pending live hardware verification). `MediaMode::StandIn` provides an offline test fixture; macOS capture is planned. |
| **Encode / Decode** | **Works (Linux); CI-tested (Windows)** | Live and follow-seat sessions negotiate compressed video (`AV1` primary, `H.264` baseline) and reject `--codec raw`. Linux uses GStreamer (`vaav1enc`/`av1enc` and H.264 fallback on host; `vaav1dec`/`av1dec`/H.264 on client); Windows uses native Windows Media Foundation hardware/software MFTs with automatic HW-to-SW fallback (CI-compiled and unit-tested, pending live hardware verification). `RawVideoEncoder` is restricted to offline `MediaMode::StandIn` test fixtures. |
| **Input** | **Works (Linux); CI-tested (Windows)** | Input events travel over QUIC datagrams. Linux injects keyboard, five-button mouse, scroll wheel, relative motion (`EV_REL`), and multi-monitor absolute pointer mapping (`EV_ABS`) through `/dev/uinput`. Windows injects virtual-desktop multi-monitor pointer and full evdev-to-Set-1 keyboard input via Win32 `SendInput` (CI-compiled and unit-tested, pending live hardware verification). macOS `CGEventPost` translation is planned. |
| **Viewer** | **Works** | `perigee connect --window` and `perigee tui` launch an interactive `wgpu` + `winit` viewport (with reusable multi-session `ViewerEventLoop`) supporting keyboard/pointer/scroll forwarding, `Ctrl+Alt+Shift+Q` clean local exit, resize/minimize/DPI surface recovery, focus-loss modifier reset, and `[Reconnecting #N]` / `[Disconnected]` window title status. |
| **Clipboard** | **Works** | Bidirectional clipboard sync (text and RGBA images) runs over QUIC bi-streams via `perigee-channels` (`arboard` with `wayland-data-control`) with loopback echo suppression and size limits. File-list clipboard sync is not yet implemented. |
| **File transfer** | **Planned** | Built on Perigee-owned `perigee-link` and `perigee-snapshots`; end-to-end verified file transfer is planned next. |
| **Audio** | **Stand-in** | Host audio stand-in emission is disabled during live sessions and the client audio buffer remains an in-memory stand-in; real OS audio capture, Opus encoding, and playback are deferred until after video and input. |
| **TUI** | **Works** | `crates/perigee-tui` (`ratatui` + `crossterm`, standard arrow/Tab/Enter/Esc bindings) opens by default when running `perigee` in an interactive terminal or explicitly via `perigee tui [--config-dir DIR]`, supporting saved connection CRUD, favorites/search filtering, SSH pairing, host-key trust management, and live `wgpu` + `winit` viewer launch. |
| **Packaging** | **Works** | Linux (`.deb`, `.rpm`, AppImage), macOS (`launchd`), and Windows (WiX + SCM service) packaging ships `perigee` and `perigee-host` with hardened non-root service units (`perigee-host.service` + `perigee-capture-broker.{service,socket}` on Linux). |

---

## Build and test

Requires Rust `1.93+` (`edition = "2024"`).

On Linux (Debian/Ubuntu), install the build headers and runtime GStreamer / Wayland packages matching `.github/workflows/ci.yml`:

```bash
# Build dependencies
sudo apt-get install -y \
  pkg-config \
  libwayland-dev \
  libdrm-dev \
  libgbm-dev \
  libxkbcommon-dev \
  libgstreamer1.0-dev \
  libgstreamer-plugins-base1.0-dev

# Runtime dependencies (GStreamer AV1 plugins + winit keyboard support)
sudo apt-get install -y \
  gstreamer1.0-plugins-base \
  gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad \
  libxkbcommon0
```

Run the workspace verification gates against the locked dependency graph:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
```

---

## Running the host (development)

> **Note:** Only clients whose node key is in the host's `trusted_clients` file can connect, and the client refuses a host whose key it has not pinned. Keep the host bound to loopback or a VPN interface anyway: handshakes are rate limited per source IP (20 per 60 s) and open connections are capped at 64, but the port still answers anyone who can reach it.

By default, `perigee-host` binds only to loopback (`127.0.0.1:4433`). Configure binding via CLI flags (`--bind`, `--interface`, `--name`, `--config-dir`) or environment variables (CLI flags override environment variables):

* `PERIGEE_BIND_ADDR`: Socket address and port to bind (default: `127.0.0.1:4433`).
* `PERIGEE_BIND_INTERFACE`: Optional network/VPN interface name (e.g., `wg0`, `tailscale0`, `utun3`). If set, `perigee-host` binds strictly to that interface and exits with an error if the interface cannot be found or has no matching address.
* `PERIGEE_CONFIG_DIR`: Directory holding `identity.key`, `trusted_clients`, `known_hosts`, and `profiles.json` (default: `$XDG_CONFIG_HOME/perigee`, else `~/.config/perigee`; `%APPDATA%\Perigee` on Windows).
* `PERIGEE_BROKER_SOCKET`: Unix socket path for the privilege-separated capture broker (default in systemd unit: `/run/perigee/capture-broker.sock`).

```bash
# Run offline stand-in host on loopback (default 127.0.0.1:4433)
cargo run -p perigee-host --locked

# Bind to a specific VPN interface via CLI flag or env vars (fails closed if wg0 is absent)
cargo run -p perigee-host --locked -- --interface wg0
PERIGEE_BIND_INTERFACE=wg0 PERIGEE_BIND_ADDR=0.0.0.0:4433 cargo run -p perigee-host --locked

# Connect with the CLI client for 10 seconds
cargo run -p perigee-cli --locked -- connect 127.0.0.1:4433 --for 10

# Launch the interactive TUI (default when running `perigee` on a TTY)
perigee
perigee tui --config-dir /path/to/config
```

Trust is set up once per pair of machines:

```bash
# On the host: print its node key and give it to the client
cargo run -p perigee-host --locked -- identity
# On the client: pin that key for the host's address
cargo run -p perigee-cli --locked -- trust add 127.0.0.1:4433 <HOST_KEY>
# On the client: print its node key and give it to the host
cargo run -p perigee-cli --locked -- identity
# On the host: allow that client (takes effect on the next connection)
cargo run -p perigee-host --locked -- trust add <CLIENT_KEY> laptop
```

### Live capture, AV1 streaming, and input (Linux)

Live media is opt-in (`--media live` or `--media follow-seat`) and defaults to compressed AV1 (`vaav1enc` hardware VA-API with automatic `av1enc` software fallback; `--codec raw` is rejected for live and follow-seat sessions). Inside a Wayland session (such as COSMIC or any compositor exposing `ext-image-copy-capture-v1`):

```bash
# Inspect outputs, capture one snapshot, and test /dev/uinput access
perigee-host outputs
perigee-host snapshot --out /tmp/frame.ppm
perigee-host input-test

# Serve this session with compressed AV1 (default for live/follow-seat)
perigee-host --media live --bind 192.0.2.10:4433

# Connect from a client with the interactive wgpu viewer and automatic reconnect
# (press Ctrl+Alt+Shift+Q to exit the viewer cleanly)
perigee connect 192.0.2.10 --window --reconnect
```

### Packaged systemd services (Linux)

The packaged Linux host uses two privilege-separated systemd units running as the unprivileged `perigee` user:

* **`perigee-host.service`**: runs `/usr/bin/perigee-host --media follow-seat --codec av1` with `PERIGEE_CONFIG_DIR=/var/lib/perigee`, `PERIGEE_BROKER_SOCKET=/run/perigee/capture-broker.sock`, and only `CAP_NET_RAW` (for `SO_BINDTODEVICE` VPN interface binding). It has direct `/dev/uinput` and DRM device access (`DevicePolicy=closed`) and never holds `CAP_SETUID`, `CAP_SETGID`, or `CAP_KILL`.
* **`perigee-capture-broker.socket` & `perigee-capture-broker.service`**: listens on `/run/perigee/capture-broker.sock` (`0660`, `perigee:perigee`) and runs `/usr/bin/perigee-host capture-broker --socket /run/perigee/capture-broker.sock` with `PrivateNetwork=yes` and only `CAP_SETUID`, `CAP_SETGID`, and `CAP_KILL` to spawn and reap per-session `capture-worker` processes as the active non-root `seat0` user (including the Wayland greeter and across login/logout).

```bash
sudo systemctl enable --now perigee-capture-broker.socket perigee-host.service
sudo -u perigee perigee-host identity --config-dir /var/lib/perigee
sudo -u perigee perigee-host trust add <CLIENT_KEY> laptop --config-dir /var/lib/perigee
# or pair once
sudo -u perigee perigee-host pair --bind 192.0.2.10:4434 --config-dir /var/lib/perigee
```

### Pairing (one copy)

Instead of copying keys both ways, the host can open a one-client pairing window over `perigee-link` (SSH). It listens on TCP only while the window is open (default `127.0.0.1:4434`, 10 minutes); bind it to the address the client can reach, such as a VPN IP.

```bash
# on the host
perigee-host pair --bind 192.0.2.10:4434
# prints the host key and a one-time secret
# on the client
perigee pair 192.0.2.10 <HOST_KEY> <SECRET> --label laptop
perigee connect 192.0.2.10 --window
```

`perigee pair` checks that the host proves it holds `HOST_KEY` before sending the secret, adds this machine to the host's `trusted_clients` as `laptop`, and pins the host in `known_hosts` for `192.0.2.10:4433`. Pins are stored per target, trimmed and lowercased with the default port added, so `host.example.com` and `192.0.2.10` are pinned separately. If the host fails to save the new trust entry, only the host's output shows it; run `perigee-host trust list` to check.

---

## Roadmap

1. **Phases 2–16 — Core Transport, Linux Media, Security & AV1 Hardening (Complete)**:
   - Fail-closed VPN QUIC transport (`perigee-net`), Ed25519 mutual TLS, and one-step SSH pairing via Perigee-owned `perigee-link`.
   - Wayland `ext-image-copy-capture-v1` DMA-BUF + SHM multi-output capture, mandatory compressed AV1 via GStreamer VA-API/SW, multi-monitor `/dev/uinput`, and privilege-separated `capture-broker` systemd units.
   - Interactive `wgpu` + `winit` viewer (`perigee connect --window`), bidirectional `arboard` clipboard sync, atomic `ProfileStore`, and automatic session reconnect.
   - Packaging for Linux (`.deb`, `.rpm`, AppImage), macOS (`launchd`), and Windows (WiX + SCM service).
2. **Phases 17 & 17b — Windows Host & Client Media Path (CI-tested; live hardware verification pending)**:
   - Interactive Windows DXGI Desktop Duplication multi-output capture, Win32 `SendInput` virtual-desktop pointer and keyboard injection, cross-platform AV1/H.264 codec negotiation, and native Windows Media Foundation HW/SW MFT encode/decode.
3. **Phase 18 — Cross-Platform Terminal UI (`perigee-tui`) & Media Foundation Hardening (Complete)**:
   - Media Foundation pipelined keyframe and buffered-keyframe HW-to-SW fallback hardening, reusable multi-session `ViewerEventLoop` in `perigee-client`, and `crates/perigee-tui` (`ratatui` + `crossterm`, standard arrow/Tab/Enter/Esc bindings) wired into `perigee` (`perigee` on TTY / `perigee tui`) for saved connections, pairing/trust management, and live viewer launch.
4. **Next Milestones (Planned)**:
   - macOS live capture, hardware video encode/decode, and `CGEventPost` input parity; end-to-end file transfer over `perigee-link` + `perigee-snapshots`; and real OS audio capture/playback.

---

## License

This project is licensed under the **GPL-3.0-only License**.
