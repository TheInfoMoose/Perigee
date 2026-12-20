## Problem Description
`run_connect_window` (`crates/perigee-cli/src/main.rs:201-292`) passes only `video_rx` and `window_shutdown_tx` into `run_viewer_window` (`crates/perigee-client/src/window.rs:687-715`), never passing `session.input_tx`.

Inside `ViewerApp::window_event` (`crates/perigee-client/src/window.rs:615-669`):
- `CursorMoved`, `MouseInput`, `MouseWheel`, and all regular `KeyboardInput` events hit `_ => {}` (`window.rs:667`) and are discarded.
- Pressing `Escape` or `Ctrl+Q` (`window.rs:642-650`) unconditionally terminates the viewer window instead of sending `Escape` / `Ctrl+Q` to the remote desktop.

As a result, `perigee connect --window` is a read-only video monitor that cannot click, move the pointer, scroll, or type on the remote host, violating Requirement `R2` (*"CLI-first: connect, stream, interact with no GUI"*). Map `winit` pointer (inverting letterbox `ViewportRect` to remote monitor coordinates), mouse button, scroll wheel, and keyboard scancode/modifier events onto `session.input_tx`, and replace bare `Escape` exit with a dedicated non-conflicting host-escape chord or window close.

## Reproduction Steps
1. Inspect `crates/perigee-client`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-client`
