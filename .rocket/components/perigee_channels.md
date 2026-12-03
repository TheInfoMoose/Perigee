# perigee-channels

## Integration
- Wraps `arboard` clipboard access and `VirtualChannelManager` routing.

## Current Gaps & Tracked Work
- **`FEAT-0006` (High):** `start_clipboard_monitor` has zero callers across the workspace, `perigee-client` drops incoming clipboard messages, Wayland service sessions lack `ext-data-control-v1` clipboard integration, and `ClipboardPayload::Files` is a no-op.
- **`BUG-0069` (Medium):** Parallel unit/loopback tests mutate the real host OS clipboard without mock isolation.
- **`BUG-0077` (Medium):** `ClipboardChannelHandler` holds async mutexes across `.send().await`, spawns an uncancellable loop, has a `100ms` vs `300ms` echo-suppression race, and discards `arboard` errors.
