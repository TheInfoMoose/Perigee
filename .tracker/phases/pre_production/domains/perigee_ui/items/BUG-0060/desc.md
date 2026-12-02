## Problem Description
crates/perigee-ui/src/drawers.rs:36-59,173-179,360-370: view_settings_drawer and view_help_drawer wrap prose headings via wrap_text_lines, which slices strictly by character count rather than word boundaries. Because trust_drawer_content_inner_width caps at 268px for vw >= 564 and trust_text_max_chars(vw, 16) = 29, 'Settings: Resolution | Scaling' (30 chars) splits into 'Settings: Resolution | Scalin' and an orphan 'g' at every desktop viewport >= 564px (including 1440x900). At 448..=563px, all wrapped Settings/Help headers split mid-word and can emit leading spaces on continuation lines (e.g. 'Help: Troubleshootin'/'g', 'Settings: Genera'/'l'). Use word-aware wrapping (with character-slice fallback only for tokens longer than max_chars) for prose headings and/or ensure desktop headers do not orphan single letters.

## Reproduction Steps
1. Inspect `crates/perigee-ui`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-ui`
