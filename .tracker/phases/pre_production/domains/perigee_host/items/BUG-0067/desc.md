## Problem Description
`MediaMode::StandIn` (`crates/perigee-host/src/lib.rs:114-116`) is documented as *"synthetic frames, logged input ... so tests and dev runs never touch a real screen or pointer"*.

However, `HostSessionEngine::with_session_options` (`crates/perigee-host/src/daemon.rs:250-251`) constructs `NativeInputInjector::new(backend)` (`crates/perigee-host/src/lib.rs:166-189`), which unconditionally calls:
- `MacOsCgEventInjector::new_live(2560, 1440)` on `MacOsScreenCaptureKit` (`live_posting_enabled: true` on macOS, `crates/perigee-host/src/backends/macos.rs:648-655`)
- `WindowsSendInputInjector::new_live(2560, 1440)` on `WindowsDxgi` (`crates/perigee-host/src/backends/windows.rs:974-982`)

When `crates/perigee-cli/tests/loopback.rs:97-105` sends `InputEvent::MouseMove` during `cargo test`, macOS executes real `CGEventPost(K_CG_HID_EVENT_TAP, ev)` (`macos.rs:729`, triggering `tccd` Accessibility prompts or WindowServer stalls on unsigned CI binaries) and Windows executes real Win32 `SendInput` (`windows.rs:1049`, moving the runner cursor or failing in headless Session-0). `MediaMode::StandIn` must use non-live (`MacOsCgEventInjector::new` / `WindowsSendInputInjector::new`) injectors and avoid probing live OS displays (`CGMainDisplayID` / `EnumOutputs` — see also `BUG-0028`).

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
