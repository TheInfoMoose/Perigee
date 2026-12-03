# vendor/libcosmic (legacy stand-in)

## Interface
- Custom in-repo `taffy` + `tiny-skia` software rasterizer with a 5x7 ASCII bitmap font, no `Image`/`VideoSurface` widget, and per-task thread+runtime spawning (`runner.rs:604-621`).

## Current Gaps & Tracked Work
- **`FEAT-0004` (High):** Retire `vendor/libcosmic` completely and migrate `perigee-ui` onto real upstream System76 `pop-os/libcosmic` (`docs/audit/13-evaluation.md:30, 115`).
- **`BUG-0057` (Low):** Split drawer minimum widths overflow below `448px` while `vendor/libcosmic` remains active.
