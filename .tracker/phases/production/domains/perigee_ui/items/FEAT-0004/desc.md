## Problem Description
`vendor/libcosmic` (`8,555` LOC) is still an internal CPU software rasterizer (`taffy` + `tiny-skia` + `5x7` ASCII bitmap font) with no `Image`/`Canvas`/`VideoSurface` widget (`vendor/libcosmic/src/lib.rs:219-282`), spawning a new OS thread and Tokio runtime on every `Task::perform` (`runner.rs:604-621`). Meanwhile `PerigeeApp::view` (`crates/perigee-ui/src/app.rs:167-195`) only ever renders the launcher card grid — connected sessions decode frames into `ActiveUiSession.latest_aligned_plane0` (`session_controller.rs:437`) and never display a remote desktop or forward mouse/keyboard input.

Deliverables (`R10`):
1. Retire `vendor/libcosmic` and migrate `perigee-ui` onto real upstream System76 `pop-os/libcosmic` and `cosmic-config`.
2. Implement an interactive hardware-accelerated `wgpu` remote desktop session viewport inside `perigee-ui` supporting multi-monitor selection, fullscreen/scale modes, mouse/keyboard/scroll/touch forwarding, session toolbar, and clean `Disconnect`.
3. Wire one-step SSH pairing (`perigee_net::pair_with_host`) into the Add Desktop / Trust UI and implement the remaining Settings and Help drawer sections.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
