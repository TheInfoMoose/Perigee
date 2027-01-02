//! Cross-platform Phosphor Black / CRT Amber terminal user interface for Perigee.
//!
//! Provides the theme palette, panic-safe RAII terminal suspend/restore guard for handing off
//! to the `wgpu` + `winit` viewport, and the non-blocking [`TuiApp`] state machine for managing
//! saved [`perigee_common::ConnectionProfile`] entries using strictly standard (non-Vim) bindings.

pub mod app;
pub mod forms;
pub mod runner;
pub mod terminal;
pub mod ui;

pub use app::{FocusArea, SessionOutcome, StatusBanner, StatusKind, TuiAction, TuiApp};
pub use forms::{
    ModalState, OsEnrollmentRequest, PairCodeSubmission, PairFormField, PairFormState, PairMethod,
    ProfileFormField, ProfileFormState, SasConfirmState, TrustManagerFocus, TrustManagerState,
    ZeroizingSecret,
};
pub use runner::{
    LiveSessionLauncher, SessionLaunchRequest, SessionLauncher, run_tui,
    run_tui_action_with_launcher,
};
pub use terminal::{CrosstermLifecycle, TerminalLifecycle, TerminalModeGuard};
pub use ui::{MIN_TUI_HEIGHT, MIN_TUI_WIDTH, WIDE_LAYOUT_BREAKPOINT, render};

/// Phosphor Black / CRT Amber palette and semantic style helpers.
///
/// Every semantic status pairs color with an explicit text badge (`[OK]`, `[ERR]`, `[WARN]`,
/// `[INFO]`, `[★]`, `[PINNED]`, `[UNPINNED]`) for color-blindness safety.
pub mod theme {
    use ratatui::style::{Color, Modifier, Style};

    use crate::app::StatusKind;

    /// Deep phosphor-black root canvas background.
    pub const BG_PHOSPHOR_BLACK: Color = Color::Rgb(10, 8, 4);
    /// Slightly elevated dark-amber surface for bars and panels.
    pub const BG_SURFACE: Color = Color::Rgb(20, 15, 6);
    /// Highlighted row background for the active selection.
    pub const BG_SELECTION: Color = Color::Rgb(64, 42, 8);

    /// Primary CRT amber foreground text.
    pub const FG_AMBER_PRIMARY: Color = Color::Rgb(255, 191, 71);
    /// High-emphasis bright amber foreground for titles, active borders, and selected rows.
    pub const FG_AMBER_BRIGHT: Color = Color::Rgb(255, 224, 130);
    /// Muted amber for secondary metadata and labels.
    pub const FG_AMBER_MUTED: Color = Color::Rgb(176, 126, 46);
    /// Dim amber for inactive borders and subtle dividers.
    pub const FG_AMBER_DIM: Color = Color::Rgb(115, 82, 30);

    /// Semantic success foreground (paired with `[OK]` badge).
    pub const FG_STATUS_OK: Color = Color::Rgb(255, 214, 102);
    /// Semantic warning foreground (paired with `[WARN]` badge).
    pub const FG_STATUS_WARN: Color = Color::Rgb(255, 176, 59);
    /// Semantic error foreground (paired with `[ERR]` badge).
    pub const FG_STATUS_ERROR: Color = Color::Rgb(255, 138, 76);

    /// Base canvas style (`FG_AMBER_PRIMARY` on `BG_PHOSPHOR_BLACK`).
    pub fn style_base() -> Style {
        Style::default().fg(FG_AMBER_PRIMARY).bg(BG_PHOSPHOR_BLACK)
    }

    /// Style for focused pane or modal borders.
    pub fn style_border_active() -> Style {
        Style::default().fg(FG_AMBER_BRIGHT).bg(BG_PHOSPHOR_BLACK)
    }

    /// Style for unfocused pane borders.
    pub fn style_border_inactive() -> Style {
        Style::default().fg(FG_AMBER_DIM).bg(BG_PHOSPHOR_BLACK)
    }

    /// Style for the currently selected list item.
    pub fn style_selection() -> Style {
        Style::default()
            .fg(FG_AMBER_BRIGHT)
            .bg(BG_SELECTION)
            .add_modifier(Modifier::BOLD)
    }

    /// Style for muted labels, key hints, and secondary fields.
    pub fn style_muted() -> Style {
        Style::default().fg(FG_AMBER_MUTED).bg(BG_PHOSPHOR_BLACK)
    }

    /// Style for bold section and application titles.
    pub fn style_title() -> Style {
        Style::default()
            .fg(FG_AMBER_BRIGHT)
            .bg(BG_PHOSPHOR_BLACK)
            .add_modifier(Modifier::BOLD)
    }

    /// Semantic style for a [`StatusKind`] banner.
    pub fn style_status(kind: StatusKind) -> Style {
        match kind {
            StatusKind::Info => Style::default().fg(FG_AMBER_PRIMARY).bg(BG_SURFACE),
            StatusKind::Ok => Style::default()
                .fg(FG_STATUS_OK)
                .bg(BG_SURFACE)
                .add_modifier(Modifier::BOLD),
            StatusKind::Warn => Style::default()
                .fg(FG_STATUS_WARN)
                .bg(BG_SURFACE)
                .add_modifier(Modifier::BOLD),
            StatusKind::Error => Style::default()
                .fg(FG_STATUS_ERROR)
                .bg(BG_SURFACE)
                .add_modifier(Modifier::BOLD),
        }
    }
}
