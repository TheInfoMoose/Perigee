# perigee-tui

## Overview
- Planned sub-component under `perigee_cli` implementing a cross-platform `ratatui` + `crossterm` terminal frontend (standard arrow/Tab/Enter/Esc bindings).
- Reads and mutates `ProfileStore` (`perigee-common`), manages node trust & SSH pairing (`perigee-net`), and launches the `wgpu` + `winit` remote desktop viewport (`perigee-client`).
