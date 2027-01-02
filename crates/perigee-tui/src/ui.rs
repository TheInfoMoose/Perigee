//! Top-down Phosphor Black / CRT Amber `ratatui` renderer for Perigee TUI.
//!
//! Enforces a strict top-down container tree down to `60x18` (`MIN_TUI_WIDTH` x `MIN_TUI_HEIGHT`),
//! adapts between narrow stacked and wide split layouts at `WIDE_LAYOUT_BREAKPOINT` (`84` cols),
//! pairs every semantic status with an explicit text badge (`[OK]`, `[ERR]`, `[WARN]`, `[INFO]`,
//! `[★]`, `[PINNED]`, `[UNPINNED]`), and renders all modals cleanly clamped inside `frame.area()`.

use perigee_common::ScalingMode;
use perigee_net::node_key_to_hex;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{FocusArea, StatusKind, TuiApp};
use crate::forms::{
    ModalState, PairFormField, PairFormState, PairMethod, ProfileFormField, ProfileFormState,
    SasConfirmState, TrustManagerFocus, TrustManagerState,
};
use crate::theme;

/// Minimum supported terminal width in columns.
pub const MIN_TUI_WIDTH: u16 = 60;
/// Minimum supported terminal height in rows.
pub const MIN_TUI_HEIGHT: u16 = 18;
/// Terminal width breakpoint switching between narrow stacked and wide side-by-side layouts.
pub const WIDE_LAYOUT_BREAKPOINT: u16 = 84;

/// Renders the full Perigee TUI frame using a top-down container tree.
pub fn render(frame: &mut Frame<'_>, app: &TuiApp) {
    let area = frame.area();

    // Paint the entire canvas in Phosphor Black before laying out containers.
    frame.render_widget(Block::default().style(theme::style_base()), area);

    let root = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Min(6),
        Constraint::Length(3),
    ])
    .split(area);

    render_header(frame, root[0], app);
    render_search(frame, root[1], app);
    render_body(frame, root[2], app);
    render_footer(frame, root[3], app);

    match app.modal() {
        ModalState::None => {}
        ModalState::ProfileForm(form) => render_profile_form_modal(frame, area, form),
        ModalState::ConfirmDelete {
            friendly_name,
            host_address,
            ..
        } => render_confirm_delete_modal(frame, area, friendly_name, host_address),
        ModalState::PairForm(form) => render_pair_form_modal(frame, area, form),
        ModalState::SasConfirm(sas) => render_sas_confirm_modal(frame, area, sas),
        ModalState::TrustManager(state) => render_trust_manager_modal(frame, area, state),
    }
}

fn render_header(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let short_key = short_hex(app.local_node_key_hex(), 12);
    let filter_badge = if app.favorites_only() {
        "[FAV]"
    } else {
        "[ALL]"
    };
    let total = app.total_profile_count();

    let header_line = Line::from(vec![
        Span::styled("PERIGEE", theme::style_title()),
        Span::styled(" | ", theme::style_muted()),
        Span::styled("Key: ", theme::style_muted()),
        Span::styled(short_key, theme::style_base()),
        Span::styled(" | ", theme::style_muted()),
        Span::styled(filter_badge, theme::style_title()),
        Span::styled(format!(" {total} saved"), theme::style_muted()),
    ]);

    let block = Block::bordered()
        .title(Span::styled(" Perigee TUI ", theme::style_title()))
        .border_style(theme::style_border_inactive())
        .style(theme::style_base());

    frame.render_widget(Paragraph::new(header_line).block(block), area);
}

fn render_search(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let is_focused = app.focus() == FocusArea::Search && matches!(app.modal(), ModalState::None);
    let border_style = if is_focused {
        theme::style_border_active()
    } else {
        theme::style_border_inactive()
    };

    let visible_count = app.visible_profiles().len();
    let total_count = app.total_profile_count();
    let fav_suffix = if app.favorites_only() { " [FAV]" } else { "" };
    let title = format!(" Search [/] ({visible_count}/{total_count}){fav_suffix} ");

    let block = Block::bordered()
        .title(Span::styled(title, theme::style_title()))
        .border_style(border_style)
        .style(theme::style_base());
    let inner_width = usize::from(block.inner(area).width);

    let content = if app.search_query().is_empty() && !is_focused {
        let placeholder = window_single_line(
            "Type / or Tab to filter by name, host, or group...",
            inner_width,
            false,
        );
        Line::from(Span::styled(placeholder, theme::style_muted()))
    } else if is_focused {
        let avail_cols = inner_width.saturating_sub(3);
        let windowed = window_single_line(app.search_query(), avail_cols, true);
        Line::from(vec![
            Span::styled("> ", theme::style_title()),
            Span::styled(windowed, theme::style_base()),
            Span::styled("_", theme::style_title()),
        ])
    } else {
        let avail_cols = inner_width.saturating_sub(2);
        let windowed = window_single_line(app.search_query(), avail_cols, false);
        Line::from(vec![
            Span::styled("> ", theme::style_muted()),
            Span::styled(windowed, theme::style_base()),
        ])
    };

    frame.render_widget(Paragraph::new(content).block(block), area);
}

fn render_body(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    if area.width >= WIDE_LAYOUT_BREAKPOINT {
        let panes = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(area);
        render_profile_list(frame, panes[0], app);
        render_details_wide(frame, panes[1], app);
    } else {
        let details_height = if area.height >= 10 { 5 } else { 4 };
        let panes =
            Layout::vertical([Constraint::Min(5), Constraint::Length(details_height)]).split(area);
        render_profile_list(frame, panes[0], app);
        render_details_narrow(frame, panes[1], app);
    }
}

fn render_profile_list(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let is_focused =
        app.focus() == FocusArea::ProfileList && matches!(app.modal(), ModalState::None);
    let border_style = if is_focused {
        theme::style_border_active()
    } else {
        theme::style_border_inactive()
    };

    let title = if app.favorites_only() {
        " Saved Connections [FAV] "
    } else {
        " Saved Connections "
    };
    let block = Block::bordered()
        .title(Span::styled(title, theme::style_title()))
        .border_style(border_style)
        .style(theme::style_base());

    let visible = app.visible_profiles();
    if visible.is_empty() {
        let empty_msg = if app.total_profile_count() == 0 {
            "No saved connections. Press N to add one."
        } else {
            "No connections match the active filter."
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(empty_msg, theme::style_muted())))
                .block(block)
                .wrap(Wrap { trim: true }),
            area,
        );
        return;
    }

    let items: Vec<ListItem<'_>> = visible
        .iter()
        .map(|profile| {
            let fav_badge = if app.is_favorite(&profile.id) {
                "[★] "
            } else {
                "    "
            };
            let line = Line::from(vec![
                Span::styled(fav_badge, theme::style_title()),
                Span::styled(profile.friendly_name.as_str(), theme::style_base()),
                Span::styled(format!(" ({})", profile.host_address), theme::style_muted()),
            ]);
            ListItem::new(line)
        })
        .collect();

    let mut list_state = ListState::default();
    list_state.select(Some(app.selected_index().min(visible.len() - 1)));

    let list = List::new(items)
        .block(block)
        .highlight_style(theme::style_selection())
        .highlight_symbol("> ");

    frame.render_stateful_widget(list, area, &mut list_state);
}

fn render_details_wide(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let block = Block::bordered()
        .title(Span::styled(" Connection Details ", theme::style_title()))
        .border_style(theme::style_border_inactive())
        .style(theme::style_base());
    let inner = block.inner(area);
    let inner_width = usize::from(inner.width);

    let mut full_lines: Vec<Line<'_>> = Vec::new();
    if let Some(profile) = app.selected_profile() {
        let fav_suffix = if app.is_favorite(&profile.id) {
            " [★]"
        } else {
            ""
        };
        let pinned = app.pinned_key_for_host(&profile.host_address);
        let reconnect_badge = if profile.auto_reconnect {
            "[ON]"
        } else {
            "[OFF]"
        };
        let vpn_text = profile.vpn_binding.as_deref().unwrap_or("Default route");
        let scaling_text = match profile.scaling_mode {
            ScalingMode::Letterbox => "Letterbox",
            ScalingMode::Native => "Native",
        };

        let (trust_badge, trust_detail, trust_style) = match pinned.as_ref() {
            Some(entry) => (
                "[PINNED]",
                format!(" {}", node_key_to_hex(&entry.key)),
                theme::style_status(StatusKind::Ok),
            ),
            None => (
                "[UNPINNED]",
                String::from(" Press P to pair or T to pin"),
                theme::style_status(StatusKind::Warn),
            ),
        };

        full_lines.push(Line::from(vec![
            Span::styled("Name: ", theme::style_muted()),
            Span::styled(
                format!("{}{}", profile.friendly_name, fav_suffix),
                theme::style_title(),
            ),
        ]));
        full_lines.push(Line::from(vec![
            Span::styled("Host: ", theme::style_muted()),
            Span::styled(profile.host_address.as_str(), theme::style_base()),
        ]));
        full_lines.push(Line::from(vec![
            Span::styled("Group: ", theme::style_muted()),
            Span::styled(profile.group_name.as_str(), theme::style_base()),
        ]));
        full_lines.push(Line::from(vec![
            Span::styled("Trust: ", theme::style_muted()),
            Span::styled(trust_badge, trust_style),
            Span::styled(trust_detail, theme::style_base()),
        ]));
        full_lines.push(Line::from(vec![
            Span::styled("Auto-Reconnect: ", theme::style_muted()),
            Span::styled(reconnect_badge, theme::style_title()),
            Span::styled("  VPN: ", theme::style_muted()),
            Span::styled(vpn_text, theme::style_base()),
        ]));
        full_lines.push(Line::from(vec![
            Span::styled("Scaling: ", theme::style_muted()),
            Span::styled(scaling_text, theme::style_base()),
        ]));
        full_lines.push(Line::from(""));
        full_lines.push(Line::from(vec![
            Span::styled("Local Node Key: ", theme::style_muted()),
            Span::styled(app.local_node_key_hex(), theme::style_base()),
        ]));

        let compact = inner.width == 0
            || estimate_wrapped_rows(&full_lines, inner_width) > usize::from(inner.height);
        if !compact {
            frame.render_widget(
                Paragraph::new(full_lines)
                    .block(block)
                    .wrap(Wrap { trim: false }),
                area,
            );
            return;
        }

        let name_budget = inner_width.saturating_sub(6 + fav_suffix.chars().count());
        let clamped_name = window_single_line(&profile.friendly_name, name_budget, false);
        let clamped_host =
            window_single_line(&profile.host_address, inner_width.saturating_sub(6), false);
        let clamped_group =
            window_single_line(&profile.group_name, inner_width.saturating_sub(7), false);

        let (compact_trust_badge, compact_trust_detail, compact_trust_style) = match pinned.as_ref()
        {
            Some(entry) => {
                let key_short = short_hex(&node_key_to_hex(&entry.key), 16);
                let detail_budget = inner_width.saturating_sub(7 + "[PINNED]".len());
                let detail = window_single_line(&format!(" {key_short}"), detail_budget, false);
                ("[PINNED]", detail, theme::style_status(StatusKind::Ok))
            }
            None => {
                let detail_budget = inner_width.saturating_sub(7 + "[UNPINNED]".len());
                let detail = window_single_line(" P:pair / T:pin", detail_budget, false);
                ("[UNPINNED]", detail, theme::style_status(StatusKind::Warn))
            }
        };

        let vpn_budget = inner_width.saturating_sub(16 + reconnect_badge.len() + 7);
        let clamped_vpn = window_single_line(vpn_text, vpn_budget, false);
        let local_key = short_hex(app.local_node_key_hex(), 16);
        let clamped_local_key =
            window_single_line(&local_key, inner_width.saturating_sub(16), false);

        let compact_lines = vec![
            Line::from(vec![
                Span::styled("Name: ", theme::style_muted()),
                Span::styled(format!("{clamped_name}{fav_suffix}"), theme::style_title()),
            ]),
            Line::from(vec![
                Span::styled("Host: ", theme::style_muted()),
                Span::styled(clamped_host, theme::style_base()),
            ]),
            Line::from(vec![
                Span::styled("Group: ", theme::style_muted()),
                Span::styled(clamped_group, theme::style_base()),
            ]),
            Line::from(vec![
                Span::styled("Trust: ", theme::style_muted()),
                Span::styled(compact_trust_badge, compact_trust_style),
                Span::styled(compact_trust_detail, theme::style_base()),
            ]),
            Line::from(vec![
                Span::styled("Auto-Reconnect: ", theme::style_muted()),
                Span::styled(reconnect_badge, theme::style_title()),
                Span::styled("  VPN: ", theme::style_muted()),
                Span::styled(clamped_vpn, theme::style_base()),
            ]),
            Line::from(vec![
                Span::styled("Local Node Key: ", theme::style_muted()),
                Span::styled(clamped_local_key, theme::style_base()),
            ]),
        ];

        frame.render_widget(Paragraph::new(compact_lines).block(block), area);
    } else {
        full_lines.push(Line::from(Span::styled(
            "No connection selected.",
            theme::style_muted(),
        )));
        full_lines.push(Line::from(""));
        full_lines.push(Line::from(vec![
            Span::styled("Local Node Key: ", theme::style_muted()),
            Span::styled(app.local_node_key_hex(), theme::style_base()),
        ]));

        let compact = inner.width == 0
            || estimate_wrapped_rows(&full_lines, inner_width) > usize::from(inner.height);
        if !compact {
            frame.render_widget(
                Paragraph::new(full_lines)
                    .block(block)
                    .wrap(Wrap { trim: false }),
                area,
            );
            return;
        }

        let local_key = short_hex(app.local_node_key_hex(), 16);
        let clamped_local_key =
            window_single_line(&local_key, inner_width.saturating_sub(16), false);
        let compact_lines = vec![
            Line::from(Span::styled(
                "No connection selected.",
                theme::style_muted(),
            )),
            Line::from(vec![
                Span::styled("Local Node Key: ", theme::style_muted()),
                Span::styled(clamped_local_key, theme::style_base()),
            ]),
        ];
        frame.render_widget(Paragraph::new(compact_lines).block(block), area);
    }
}

fn render_details_narrow(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let block = Block::bordered()
        .title(Span::styled(" Selected Details ", theme::style_title()))
        .border_style(theme::style_border_inactive())
        .style(theme::style_base());
    let inner = block.inner(area);
    let inner_width = usize::from(inner.width);

    let lines = if let Some(profile) = app.selected_profile() {
        let trust_badge = if app.pinned_key_for_host(&profile.host_address).is_some() {
            "[PINNED]"
        } else {
            "[UNPINNED]"
        };
        let trust_style = if trust_badge == "[PINNED]" {
            theme::style_status(StatusKind::Ok)
        } else {
            theme::style_status(StatusKind::Warn)
        };
        let reconnect_badge = if profile.auto_reconnect {
            "[ON]"
        } else {
            "[OFF]"
        };
        let fav_badge = if app.is_favorite(&profile.id) {
            "[★] "
        } else {
            ""
        };

        let fav_cols = fav_badge.chars().count();
        let (clamped_name, clamped_host_suffix) = clamp_name_and_host(
            &profile.friendly_name,
            &profile.host_address,
            inner_width.saturating_sub(fav_cols),
        );
        let name_host_line = Line::from(vec![
            Span::styled(fav_badge, theme::style_title()),
            Span::styled(clamped_name, theme::style_base()),
            Span::styled(clamped_host_suffix, theme::style_muted()),
        ]);

        if inner.height <= 2 {
            let prefix_cols = trust_badge.len() + 6 + reconnect_badge.len() + 5;
            let key_short = short_hex(app.local_node_key_hex(), 12);
            let clamped_key =
                window_single_line(&key_short, inner_width.saturating_sub(prefix_cols), false);
            vec![
                Line::from(vec![
                    Span::styled(trust_badge, trust_style),
                    Span::styled(" Auto:", theme::style_muted()),
                    Span::styled(reconnect_badge, theme::style_title()),
                    Span::styled(" Key:", theme::style_muted()),
                    Span::styled(clamped_key, theme::style_base()),
                ]),
                name_host_line,
            ]
        } else {
            let grp_prefix_cols = trust_badge.len() + 6 + reconnect_badge.len() + 5;
            let clamped_group = window_single_line(
                &profile.group_name,
                inner_width.saturating_sub(grp_prefix_cols),
                false,
            );
            let key_short = short_hex(app.local_node_key_hex(), 16);
            let clamped_key = window_single_line(&key_short, inner_width.saturating_sub(5), false);
            vec![
                Line::from(vec![
                    Span::styled(trust_badge, trust_style),
                    Span::styled(" Auto:", theme::style_muted()),
                    Span::styled(reconnect_badge, theme::style_title()),
                    Span::styled(format!(" Grp:{clamped_group}"), theme::style_muted()),
                ]),
                name_host_line,
                Line::from(vec![
                    Span::styled("Key: ", theme::style_muted()),
                    Span::styled(clamped_key, theme::style_base()),
                ]),
            ]
        }
    } else {
        let no_sel = window_single_line("No connection selected.", inner_width, false);
        let key_short = short_hex(app.local_node_key_hex(), 16);
        let clamped_key = window_single_line(&key_short, inner_width.saturating_sub(11), false);
        vec![
            Line::from(Span::styled(no_sel, theme::style_muted())),
            Line::from(vec![
                Span::styled("Local Key: ", theme::style_muted()),
                Span::styled(clamped_key, theme::style_base()),
            ]),
        ]
    };

    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(area);

    let status = app.status();
    let badge = status_badge(status.kind);
    let status_style = theme::style_status(status.kind);
    let status_line = Line::from(vec![
        Span::styled(format!(" {badge} "), status_style),
        Span::styled(status.message.as_str(), status_style),
    ]);
    frame.render_widget(Paragraph::new(status_line).style(status_style), rows[0]);

    let hints = match app.modal() {
        ModalState::None => match app.focus() {
            FocusArea::ProfileList => {
                "Up/Down:Select Enter:Connect /:Search Space/F:Fav S:Favs N:New E:Edit D:Del P:Pair T:Trust R:Reload Esc/Q:Quit"
            }
            FocusArea::Search => "Type:Filter Backspace:Erase Enter/Tab/Down:List Esc:Clear",
        },
        ModalState::ProfileForm(_) => {
            "Tab/Up/Down:Field Space:Toggle Ctrl+U:Clear Enter:Save Esc:Cancel"
        }
        ModalState::ConfirmDelete { .. } => "Enter/Y:Delete Esc/N:Cancel",
        ModalState::PairForm(_) => {
            "Left/Right:Method Tab/Up/Down:Field Ctrl+U:Clear Enter:Pair Esc:Cancel"
        }
        ModalState::SasConfirm(_) => "Enter:Trust & Enroll Esc:Cancel",
        ModalState::TrustManager(_) => {
            "Tab:Focus Up/Down:Select A:Pin Del/D:Remove Enter:Save Pin Esc:Close"
        }
    };

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(hints, theme::style_muted())))
            .style(theme::style_base())
            .wrap(Wrap { trim: true }),
        rows[1],
    );
}

fn render_profile_form_modal(frame: &mut Frame<'_>, area: Rect, form: &ProfileFormState) {
    let modal_area = centered_rect(area, 68, 15);
    frame.render_widget(Clear, modal_area);

    let title = if form.is_edit {
        " Edit Connection "
    } else {
        " Add Connection "
    };
    let block = Block::bordered()
        .title(Span::styled(title, theme::style_title()))
        .border_style(theme::style_border_active())
        .style(theme::style_base());
    let inner = block.inner(modal_area);
    let inner_width = usize::from(inner.width);
    let inner_height = usize::from(inner.height);

    let auto_value = if form.auto_reconnect { "[ON]" } else { "[OFF]" };
    let scaling_value = match form.scaling_mode {
        ScalingMode::Letterbox => "[LETTERBOX]",
        ScalingMode::Native => "[NATIVE]",
    };
    let mut lines = vec![
        form_field_line(
            "Friendly Name",
            &form.friendly_name,
            form.active_field == ProfileFormField::FriendlyName,
            inner_width,
        ),
        form_field_line(
            "Host Address",
            &form.host_address,
            form.active_field == ProfileFormField::HostAddress,
            inner_width,
        ),
        form_field_line(
            "Group",
            &form.group_name,
            form.active_field == ProfileFormField::GroupName,
            inner_width,
        ),
        form_field_line(
            "VPN Binding",
            &form.vpn_binding,
            form.active_field == ProfileFormField::VpnBinding,
            inner_width,
        ),
        form_field_line(
            "Auto-Reconnect",
            auto_value,
            form.active_field == ProfileFormField::AutoReconnect,
            inner_width,
        ),
        form_field_line(
            "Scaling",
            scaling_value,
            form.active_field == ProfileFormField::ScalingMode,
            inner_width,
        ),
    ];

    let hint = "Tab/Up/Down: Field | Space: Toggle | Enter: Save | Esc: Cancel";
    let hint_line = Line::from(Span::styled(hint, theme::style_muted()));
    let hint_rows = if inner_width == 0 {
        1
    } else {
        estimate_wrapped_rows(std::slice::from_ref(&hint_line), inner_width)
    };

    if let Some(ref err) = form.error {
        let max_err_rows = inner_height.saturating_sub(lines.len() + hint_rows).max(1);
        lines.push(fit_error_line(err, max_err_rows, inner_width));
    } else if lines.len() + 1 + hint_rows <= inner_height {
        lines.push(Line::from(""));
    }

    lines.push(hint_line);

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        modal_area,
    );
}

fn render_confirm_delete_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    friendly_name: &str,
    host_address: &str,
) {
    let modal_area = centered_rect(area, 60, 9);
    frame.render_widget(Clear, modal_area);

    let block = Block::bordered()
        .title(Span::styled(" Confirm Delete ", theme::style_title()))
        .border_style(theme::style_border_active())
        .style(theme::style_base());

    let lines = vec![
        Line::from(Span::styled(
            "[WARN] Delete this saved connection?",
            theme::style_status(StatusKind::Warn),
        )),
        Line::from(vec![
            Span::styled("Name: ", theme::style_muted()),
            Span::styled(friendly_name, theme::style_title()),
        ]),
        Line::from(vec![
            Span::styled("Host: ", theme::style_muted()),
            Span::styled(host_address, theme::style_base()),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Enter / Y: Confirm delete | Esc / N: Cancel",
            theme::style_muted(),
        )),
    ];

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        modal_area,
    );
}

fn render_pair_form_modal(frame: &mut Frame<'_>, area: Rect, form: &PairFormState) {
    let modal_area = centered_rect(
        area,
        70u16.min(area.width.saturating_sub(2)),
        16u16.min(area.height.saturating_sub(2)),
    );
    frame.render_widget(Clear, modal_area);

    let block = Block::bordered()
        .title(Span::styled(" Pair With Host ", theme::style_title()))
        .border_style(theme::style_border_active())
        .style(theme::style_base());
    let inner = block.inner(modal_area);
    let inner_width = usize::from(inner.width);
    let inner_height = usize::from(inner.height);

    let method_value = match form.method {
        PairMethod::Code => "< 6-Digit Code >",
        PairMethod::OsLogin => "< OS Login >",
    };

    let mut lines = vec![
        form_field_line(
            "Method",
            method_value,
            form.active_field == PairFormField::Method,
            inner_width,
        ),
        form_field_line(
            "Target",
            &form.target,
            form.active_field == PairFormField::Target,
            inner_width,
        ),
        form_field_line(
            "Pairing Port",
            &form.pairing_port,
            form.active_field == PairFormField::PairingPort,
            inner_width,
        ),
    ];

    match form.method {
        PairMethod::Code => {
            lines.push(form_field_line(
                "6-Digit Code",
                form.code.as_str(),
                form.active_field == PairFormField::Code,
                inner_width,
            ));
        }
        PairMethod::OsLogin => {
            let masked_password = form.password_masked();
            lines.push(form_field_line(
                "Username",
                &form.username,
                form.active_field == PairFormField::Username,
                inner_width,
            ));
            lines.push(form_field_line(
                "Password",
                &masked_password,
                form.active_field == PairFormField::Password,
                inner_width,
            ));
        }
    }

    lines.push(form_field_line(
        "Client Label",
        &form.label,
        form.active_field == PairFormField::Label,
        inner_width,
    ));

    let hint = "Left/Right: Method | Tab: Field | Enter: Pair | Esc: Cancel";
    let hint_line = Line::from(Span::styled(hint, theme::style_muted()));
    let hint_rows = if inner_width == 0 {
        1
    } else {
        estimate_wrapped_rows(std::slice::from_ref(&hint_line), inner_width)
    };

    if let Some(ref err) = form.error {
        let max_err_rows = inner_height.saturating_sub(lines.len() + hint_rows).max(1);
        lines.push(fit_error_line(err, max_err_rows, inner_width));
    } else if lines.len() + 1 + hint_rows <= inner_height {
        lines.push(Line::from(""));
    }

    lines.push(hint_line);

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        modal_area,
    );
}

fn render_sas_confirm_modal(frame: &mut Frame<'_>, area: Rect, sas: &SasConfirmState) {
    let modal_area = centered_rect(
        area,
        64u16.min(area.width.saturating_sub(2)),
        13u16.min(area.height.saturating_sub(2)),
    );
    frame.render_widget(Clear, modal_area);

    let block = Block::bordered()
        .title(Span::styled(" Verify Host SAS ", theme::style_title()))
        .border_style(theme::style_border_active())
        .style(theme::style_base());
    let inner = block.inner(modal_area);
    let inner_width = usize::from(inner.width);
    let inner_height = usize::from(inner.height);

    let target_avail = inner_width.saturating_sub("Target: ".len());
    let user_avail = inner_width.saturating_sub("Username: ".len());

    let mut lines = vec![
        Line::from(Span::styled(
            "[SAS] Verify Host Before Sending Password",
            theme::style_status(StatusKind::Warn),
        )),
        Line::from(vec![
            Span::styled("Target: ", theme::style_muted()),
            Span::styled(
                window_single_line(&sas.canonical_target, target_avail, false),
                theme::style_base(),
            ),
        ]),
        Line::from(vec![
            Span::styled("Username: ", theme::style_muted()),
            Span::styled(
                window_single_line(&sas.username, user_avail, false),
                theme::style_base(),
            ),
        ]),
        Line::from(vec![
            Span::styled("Host Verification Code:  ", theme::style_muted()),
            Span::styled(sas.host_sas.as_str(), theme::style_selection()),
        ]),
    ];

    let footer = "[Enter] Trust & Enroll   [Esc] Cancel";
    let footer_line = Line::from(Span::styled(footer, theme::style_muted()));
    let footer_rows = if inner_width == 0 {
        1
    } else {
        estimate_wrapped_rows(std::slice::from_ref(&footer_line), inner_width)
    };
    let header_rows = if inner_width == 0 {
        lines.len()
    } else {
        estimate_wrapped_rows(&lines, inner_width)
    };

    if let Some(ref err) = sas.error {
        let max_err_rows = inner_height
            .saturating_sub(header_rows + footer_rows)
            .max(1);
        lines.push(fit_error_line(err, max_err_rows, inner_width));
    } else if header_rows + 1 + footer_rows <= inner_height {
        lines.push(Line::from(""));
    }

    lines.push(footer_line);

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        modal_area,
    );
}

fn render_trust_manager_modal(frame: &mut Frame<'_>, area: Rect, state: &TrustManagerState) {
    let modal_area = centered_rect(area, 76, 16);
    frame.render_widget(Clear, modal_area);

    let outer_block = Block::bordered()
        .title(Span::styled(
            " Known Hosts Trust Manager ",
            theme::style_title(),
        ))
        .border_style(theme::style_border_active())
        .style(theme::style_base());
    let inner = outer_block.inner(modal_area);
    frame.render_widget(outer_block, modal_area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let form_height = if inner.height >= 10 { 6 } else { 5 }.min(inner.height);
    let sections =
        Layout::vertical([Constraint::Min(3), Constraint::Length(form_height)]).split(inner);

    let list_border = if state.focus == TrustManagerFocus::List {
        theme::style_border_active()
    } else {
        theme::style_border_inactive()
    };
    let list_block = Block::bordered()
        .title(Span::styled(" Pinned Hosts ", theme::style_title()))
        .border_style(list_border)
        .style(theme::style_base());

    if state.entries.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "No pinned hosts yet. Press A or Tab to pin a host key.",
                theme::style_muted(),
            )))
            .block(list_block)
            .wrap(Wrap { trim: true }),
            sections[0],
        );
    } else {
        let list_inner_width = usize::from(sections[0].width.saturating_sub(2));
        let items: Vec<ListItem<'_>> = state
            .entries
            .iter()
            .map(|entry| {
                let key_hex = node_key_to_hex(&entry.key);
                let full_len = "> [PINNED] ".chars().count()
                    + entry.label.chars().count()
                    + 2
                    + key_hex.chars().count();
                let display_key = if full_len <= list_inner_width {
                    key_hex
                } else {
                    short_hex(&key_hex, 16)
                };
                ListItem::new(Line::from(vec![
                    Span::styled("[PINNED] ", theme::style_status(StatusKind::Ok)),
                    Span::styled(entry.label.as_str(), theme::style_base()),
                    Span::styled(format!("  {display_key}"), theme::style_muted()),
                ]))
            })
            .collect();

        let mut list_state = ListState::default();
        list_state.select(Some(state.selected_index.min(state.entries.len() - 1)));
        let list = List::new(items)
            .block(list_block)
            .highlight_style(theme::style_selection())
            .highlight_symbol("> ");
        frame.render_stateful_widget(list, sections[0], &mut list_state);
    }

    let pin_border = if matches!(
        state.focus,
        TrustManagerFocus::PinTarget | TrustManagerFocus::PinHostKeyHex
    ) {
        theme::style_border_active()
    } else {
        theme::style_border_inactive()
    };
    let pin_block = Block::bordered()
        .title(Span::styled(" Pin Host Key ", theme::style_title()))
        .border_style(pin_border)
        .style(theme::style_base());
    let pin_inner = pin_block.inner(sections[1]);
    let pin_inner_width = usize::from(pin_inner.width);
    let pin_inner_height = usize::from(pin_inner.height);

    let mut pin_lines = vec![
        form_field_line(
            "Target",
            &state.pin_target,
            state.focus == TrustManagerFocus::PinTarget,
            pin_inner_width,
        ),
        form_field_line(
            "Host Key",
            &state.pin_host_key_hex,
            state.focus == TrustManagerFocus::PinHostKeyHex,
            pin_inner_width,
        ),
    ];
    if let Some(ref err) = state.error {
        let max_err_rows = pin_inner_height.saturating_sub(pin_lines.len()).max(1);
        pin_lines.push(fit_error_line(err, max_err_rows, pin_inner_width));
    } else {
        pin_lines.push(Line::from(Span::styled(
            "Tab: Focus | Del/D: Remove | Enter: Pin | Esc: Close",
            theme::style_muted(),
        )));
    }

    frame.render_widget(
        Paragraph::new(pin_lines)
            .block(pin_block)
            .wrap(Wrap { trim: false }),
        sections[1],
    );
}

/// Fits an `[ERR] <msg>` line within `max_err_rows` under `Wrap { trim: false }` using an
/// `estimate_wrapped_rows` shrink loop so multi-word error messages never clip past modal bounds.
fn fit_error_line(err: &str, max_err_rows: usize, inner_width: usize) -> Line<'static> {
    let mut err_budget = max_err_rows.saturating_mul(inner_width).saturating_sub(6);
    let mut err_line = Line::from(Span::styled(
        format!("[ERR] {}", window_single_line(err, err_budget, false)),
        theme::style_status(StatusKind::Error),
    ));
    while inner_width > 0
        && err_budget > 0
        && estimate_wrapped_rows(std::slice::from_ref(&err_line), inner_width) > max_err_rows
    {
        err_budget = err_budget.saturating_sub(1);
        err_line = Line::from(Span::styled(
            format!("[ERR] {}", window_single_line(err, err_budget, false)),
            theme::style_status(StatusKind::Error),
        ));
    }
    err_line
}

fn form_field_line(label: &str, value: &str, active: bool, inner_width: usize) -> Line<'static> {
    if active {
        let prefix = format!("> {label}: ");
        let avail_cols = inner_width.saturating_sub(prefix.chars().count() + 1);
        let display_value = window_single_line(value, avail_cols, true);
        Line::from(vec![
            Span::styled(prefix, theme::style_selection()),
            Span::styled(
                display_value,
                theme::style_selection().add_modifier(Modifier::BOLD),
            ),
            Span::styled("_", theme::style_title()),
        ])
    } else {
        let prefix = format!("  {label}: ");
        let avail_cols = inner_width.saturating_sub(prefix.chars().count());
        let display_value = window_single_line(value, avail_cols, false);
        Line::from(vec![
            Span::styled(prefix, theme::style_muted()),
            Span::styled(display_value, theme::style_base()),
        ])
    }
}

/// Windows or truncates a single-line string on UTF-8 `char` boundaries to fit within `avail_cols`.
fn window_single_line(value: &str, avail_cols: usize, active: bool) -> String {
    let char_count = value.chars().count();
    if char_count <= avail_cols {
        return value.to_string();
    }
    if active {
        if avail_cols > 2 {
            let keep = avail_cols - 2;
            let suffix: String = value.chars().skip(char_count - keep).collect();
            format!("..{suffix}")
        } else {
            value.chars().skip(char_count - avail_cols).collect()
        }
    } else if avail_cols > 2 {
        let keep = avail_cols - 2;
        let prefix: String = value.chars().take(keep).collect();
        format!("{prefix}..")
    } else {
        value.chars().take(avail_cols).collect()
    }
}

/// Clamps `name` and `" (" + host + ")"` so their combined character length fits within `avail_cols`.
fn clamp_name_and_host(name: &str, host: &str, avail_cols: usize) -> (String, String) {
    let name_len = name.chars().count();
    let host_len = host.chars().count();
    if name_len + 3 + host_len <= avail_cols {
        return (name.to_string(), format!(" ({host})"));
    }
    if avail_cols < 10 {
        let combined = format!("{name} ({host})");
        return (
            window_single_line(&combined, avail_cols, false),
            String::new(),
        );
    }
    let content_budget = avail_cols - 3;
    let half = content_budget / 2;
    let (name_budget, host_budget) = if host_len <= half {
        (content_budget - host_len, host_len)
    } else if name_len <= half {
        (name_len, content_budget - name_len)
    } else {
        (half, content_budget - half)
    };
    let clamped_name = window_single_line(name, name_budget, false);
    let clamped_host = window_single_line(host, host_budget, false);
    (clamped_name, format!(" ({clamped_host})"))
}

fn status_badge(kind: StatusKind) -> &'static str {
    match kind {
        StatusKind::Info => "[INFO]",
        StatusKind::Ok => "[OK]",
        StatusKind::Warn => "[WARN]",
        StatusKind::Error => "[ERR]",
    }
}

/// Conservatively estimates rendered terminal rows for `lines` under `Wrap { trim: false }`.
fn estimate_wrapped_rows(lines: &[Line<'_>], width: usize) -> usize {
    if width == 0 {
        return usize::MAX;
    }

    let mut total_rows: usize = 0;
    for line in lines {
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        if text.is_empty() {
            total_rows = total_rows.saturating_add(1);
            continue;
        }

        let mut rows: usize = 1;
        let mut col: usize = 0;
        let mut chars = text.char_indices().peekable();
        while let Some(&(start, first)) = chars.peek() {
            let is_ws = first.is_whitespace();
            let mut end = start + first.len_utf8();
            chars.next();
            while let Some(&(idx, ch)) = chars.peek() {
                if ch.is_whitespace() != is_ws {
                    break;
                }
                end = idx + ch.len_utf8();
                chars.next();
            }

            let token = &text[start..end];
            let token_width = Span::raw(token).width();
            if token_width == 0 {
                continue;
            }

            if is_ws {
                if col + token_width <= width {
                    col += token_width;
                } else {
                    let overflow = token_width - (width - col);
                    rows = rows.saturating_add(overflow.div_ceil(width));
                    let rem = overflow % width;
                    col = if rem == 0 { width } else { rem };
                }
            } else if col + token_width <= width {
                col += token_width;
            } else if token_width <= width {
                rows = rows.saturating_add(1);
                col = token_width;
            } else {
                if col > 0 {
                    rows = rows.saturating_add(1);
                }
                rows = rows.saturating_add(token_width.div_ceil(width).saturating_sub(1));
                let rem = token_width % width;
                col = if rem == 0 { width } else { rem };
            }
        }

        total_rows = total_rows.saturating_add(rows);
    }

    total_rows
}

fn short_hex(hex: &str, max_chars: usize) -> String {
    if hex.chars().count() <= max_chars {
        hex.to_string()
    } else {
        let prefix: String = hex.chars().take(max_chars).collect();
        format!("{prefix}..")
    }
}

fn centered_rect(area: Rect, desired_width: u16, desired_height: u16) -> Rect {
    let width = desired_width.min(area.width).max(1.min(area.width));
    let height = desired_height.min(area.height).max(1.min(area.height));
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use perigee_common::{ConnectionProfile, ProfileStore};
    use perigee_net::{KNOWN_HOSTS_FILE_NAME, TrustedKeys};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use tempfile::TempDir;

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn type_text(app: &mut TuiApp, text: &str) {
        for ch in text.chars() {
            let _ = app.handle_key(key(KeyCode::Char(ch)));
        }
    }

    fn buffer_to_text(terminal: &Terminal<TestBackend>) -> String {
        buffer_rect_to_text(terminal, terminal.backend().buffer().area)
    }

    fn buffer_rect_to_text(terminal: &Terminal<TestBackend>, rect: Rect) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in rect.y..rect.y.saturating_add(rect.height).min(buf.area.height) {
            for x in rect.x..rect.x.saturating_add(rect.width).min(buf.area.width) {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn details_pane_rect(width: u16, height: u16) -> Rect {
        let area = Rect::new(0, 0, width, height);
        let root = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(3),
        ])
        .split(area);
        if width >= WIDE_LAYOUT_BREAKPOINT {
            Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
                .split(root[2])[1]
        } else {
            let details_height = if root[2].height >= 10 { 5 } else { 4 };
            Layout::vertical([Constraint::Min(5), Constraint::Length(details_height)])
                .split(root[2])[1]
        }
    }

    #[test]
    fn test_ui_renders_narrow_and_wide_viewports_with_long_text_and_all_modals() {
        let tmp = TempDir::new().expect("tempdir");
        let store = ProfileStore::in_config_dir(tmp.path());

        let long_name = "W".repeat(80);
        let long_host = "very-long-workstation-name.subdomain.example.com:4433";
        let profile = ConnectionProfile {
            friendly_name: long_name.clone(),
            host_address: long_host.to_string(),
            group_name: String::from("Engineering"),
            auto_reconnect: true,
            ..Default::default()
        };
        let saved = store.upsert(profile).expect("save profile");
        store.set_favorite(&saved.id, true).expect("set favorite");

        let mut app = TuiApp::load(tmp.path().to_path_buf()).expect("load app");

        for (width, height) in [(MIN_TUI_WIDTH, MIN_TUI_HEIGHT), (120, 36)] {
            let mut terminal =
                Terminal::new(TestBackend::new(width, height)).expect("create test terminal");

            // 1. Main view (unpinned host)
            terminal
                .draw(|frame| render(frame, &app))
                .expect("render main view");
            let main_text = buffer_to_text(&terminal);
            assert!(
                main_text.contains("PERIGEE"),
                "header missing at {width}x{height}:\n{main_text}"
            );
            assert!(
                main_text.contains("Saved Connections"),
                "list title missing at {width}x{height}:\n{main_text}"
            );
            assert!(
                main_text.contains("[★]"),
                "favorite badge missing at {width}x{height}:\n{main_text}"
            );
            assert!(
                main_text.contains("[UNPINNED]"),
                "unpinned badge missing at {width}x{height}:\n{main_text}"
            );
            assert!(
                main_text.contains("[INFO]"),
                "footer status badge missing at {width}x{height}:\n{main_text}"
            );

            // 2. ProfileForm modal (edit long profile)
            let _ = app.handle_key(key(KeyCode::Char('e')));
            terminal
                .draw(|frame| render(frame, &app))
                .expect("render profile form");
            let profile_form_text = buffer_to_text(&terminal);
            assert!(
                profile_form_text.contains("Edit Connection"),
                "Edit Connection modal missing at {width}x{height}"
            );
            let _ = app.handle_key(key(KeyCode::Esc));

            // 3. ConfirmDelete modal
            let _ = app.handle_key(key(KeyCode::Char('d')));
            terminal
                .draw(|frame| render(frame, &app))
                .expect("render confirm delete");
            let delete_text = buffer_to_text(&terminal);
            assert!(
                delete_text.contains("Confirm Delete"),
                "Confirm Delete modal missing at {width}x{height}"
            );
            assert!(
                delete_text.contains("[WARN]"),
                "Confirm Delete warn badge missing at {width}x{height}"
            );
            let _ = app.handle_key(key(KeyCode::Esc));

            // 4. PairForm modal in OS-login mode with sensitive password that MUST NEVER appear in buffer
            let _ = app.handle_key(key(KeyCode::Char('p')));
            // Toggle Method -> OS Login, then Method -> Target -> PairingPort -> Username -> Password
            let _ = app.handle_key(key(KeyCode::Right));
            let _ = app.handle_key(key(KeyCode::Tab));
            let _ = app.handle_key(key(KeyCode::Tab));
            let _ = app.handle_key(key(KeyCode::Tab));
            let _ = app.handle_key(key(KeyCode::Tab));
            type_text(&mut app, "super-secret-value");
            terminal
                .draw(|frame| render(frame, &app))
                .expect("render pair form");
            let pair_text = buffer_to_text(&terminal);
            assert!(
                pair_text.contains("Pair With Host"),
                "Pair modal missing at {width}x{height}"
            );
            assert!(
                !pair_text.contains("super-secret-value"),
                "raw pairing secret leaked into rendered buffer at {width}x{height}!"
            );
            assert!(
                pair_text.contains("******************"),
                "masked pairing secret missing at {width}x{height}"
            );
            let _ = app.handle_key(key(KeyCode::Esc));

            // 5. TrustManager modal
            let _ = app.handle_key(key(KeyCode::Char('t')));
            terminal
                .draw(|frame| render(frame, &app))
                .expect("render trust manager");
            let trust_text = buffer_to_text(&terminal);
            assert!(
                trust_text.contains("Known Hosts Trust Manager"),
                "TrustManager modal missing at {width}x{height}"
            );
            let _ = app.handle_key(key(KeyCode::Esc));
        }

        // Pin the host key and confirm [PINNED] renders in both narrow and wide viewports.
        TrustedKeys::load(tmp.path().join(KNOWN_HOSTS_FILE_NAME))
            .expect("load known_hosts")
            .pin([0xAB; 32], long_host)
            .expect("pin host key");
        app.reload().expect("reload after pin");

        for (width, height) in [(MIN_TUI_WIDTH, MIN_TUI_HEIGHT), (120, 36)] {
            let mut terminal =
                Terminal::new(TestBackend::new(width, height)).expect("create test terminal");
            terminal
                .draw(|frame| render(frame, &app))
                .expect("render pinned main view");
            let text = buffer_to_text(&terminal);
            assert!(
                text.contains("[PINNED]"),
                "pinned badge missing at {width}x{height}:\n{text}"
            );
        }
    }

    #[test]
    fn test_ui_narrow_and_wide_minimum_viewports_show_all_detail_fields() {
        let tmp = TempDir::new().expect("tempdir");
        let store = ProfileStore::in_config_dir(tmp.path());

        let long_name = "Workstation-Alpha-".to_string() + &"W".repeat(64);
        let long_host = "very-long-workstation-name.subdomain.example.com:4433";
        let profile = ConnectionProfile {
            friendly_name: long_name,
            host_address: long_host.to_string(),
            group_name: String::from("Engineering"),
            auto_reconnect: true,
            ..Default::default()
        };
        let saved = store.upsert(profile).expect("save profile");
        store.set_favorite(&saved.id, true).expect("set favorite");

        let mut app = TuiApp::load(tmp.path().to_path_buf()).expect("load app");

        for pinned in [false, true] {
            let expected_trust = if pinned { "[PINNED]" } else { "[UNPINNED]" };
            if pinned {
                TrustedKeys::load(tmp.path().join(KNOWN_HOSTS_FILE_NAME))
                    .expect("load known_hosts")
                    .pin([0xAB; 32], long_host)
                    .expect("pin host key");
                app.reload().expect("reload after pin");
            }

            // Narrow minimum viewport (60x18): assert inside Selected Details pane rows only.
            let mut narrow =
                Terminal::new(TestBackend::new(MIN_TUI_WIDTH, MIN_TUI_HEIGHT)).expect("terminal");
            narrow
                .draw(|frame| render(frame, &app))
                .expect("render narrow");
            let narrow_details =
                buffer_rect_to_text(&narrow, details_pane_rect(MIN_TUI_WIDTH, MIN_TUI_HEIGHT));
            assert!(
                narrow_details.contains("Selected Details"),
                "Selected Details title missing:\n{narrow_details}"
            );
            assert!(
                narrow_details.contains(expected_trust),
                "{expected_trust} missing in narrow Selected Details:\n{narrow_details}"
            );
            assert!(
                narrow_details.contains("Auto:"),
                "Auto: missing in narrow Selected Details:\n{narrow_details}"
            );
            assert!(
                narrow_details.contains("Key:"),
                "Key: missing in narrow Selected Details:\n{narrow_details}"
            );
            assert!(
                narrow_details.contains("[★]"),
                "[★] missing in narrow Selected Details:\n{narrow_details}"
            );

            // Wide viewports across 84x18..24 and 120x36: assert inside Connection Details pane.
            for (width, height) in [
                (WIDE_LAYOUT_BREAKPOINT, MIN_TUI_HEIGHT),
                (84, 20),
                (84, 21),
                (84, 24),
                (120, 36),
            ] {
                let mut wide = Terminal::new(TestBackend::new(width, height)).expect("terminal");
                wide.draw(|frame| render(frame, &app)).expect("render wide");
                let wide_details = buffer_rect_to_text(&wide, details_pane_rect(width, height));
                for required in [
                    "Connection Details",
                    "Name:",
                    "Host:",
                    "Group:",
                    "Trust:",
                    expected_trust,
                    "Auto-Reconnect:",
                    "VPN:",
                    "Local Node Key:",
                    "[★]",
                ] {
                    assert!(
                        wide_details.contains(required),
                        "'{required}' missing in Connection Details at {width}x{height} (pinned={pinned}):\n{wide_details}"
                    );
                }
                if pinned && (width, height) == (120, 36) {
                    let full_key = node_key_to_hex(&[0xAB; 32]);
                    assert!(
                        wide_details.contains(&full_key[..32]),
                        "full pinned key prefix missing at {width}x{height}:\n{wide_details}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_estimate_wrapped_rows_and_wide_details_heights_20_to_24() {
        let full_key = node_key_to_hex(&[0xAB; 32]);
        assert_eq!(estimate_wrapped_rows(&[Line::from("abc")], 0), usize::MAX);
        assert_eq!(estimate_wrapped_rows(&[Line::from("")], 44), 1);
        assert!(
            estimate_wrapped_rows(&[Line::from(format!("Local Node Key: {full_key}"))], 44) >= 3
        );

        let tmp = TempDir::new().expect("tempdir");
        let store = ProfileStore::in_config_dir(tmp.path());
        let profile = ConnectionProfile {
            friendly_name: String::from("Lab"),
            host_address: String::from("192.0.2.10:4433"),
            group_name: String::from("Ops"),
            auto_reconnect: true,
            ..Default::default()
        };
        let _saved = store.upsert(profile).expect("save short profile");
        TrustedKeys::load(tmp.path().join(KNOWN_HOSTS_FILE_NAME))
            .expect("load known_hosts")
            .pin([0xAB; 32], "192.0.2.10:4433")
            .expect("pin host key");

        let app = TuiApp::load(tmp.path().to_path_buf()).expect("load app");

        for height in [20u16, 21, 24] {
            let mut wide = Terminal::new(TestBackend::new(84, height)).expect("terminal");
            wide.draw(|frame| render(frame, &app)).expect("render wide");
            let wide_details = buffer_rect_to_text(&wide, details_pane_rect(84, height));
            for required in [
                "Connection Details",
                "Name:",
                "Host:",
                "Group:",
                "Trust:",
                "[PINNED]",
                "Auto-Reconnect:",
                "VPN:",
                "Local Node Key:",
            ] {
                assert!(
                    wide_details.contains(required),
                    "'{required}' missing in Connection Details at 84x{height}:\n{wide_details}"
                );
            }
            if height == 24 {
                assert!(
                    wide_details.contains(&full_key[..32]),
                    "full pinned key prefix missing at 84x24:\n{wide_details}"
                );
            } else if height == 20 {
                assert!(
                    !wide_details.contains(&full_key[..32]),
                    "expected compact mode at 84x20:\n{wide_details}"
                );
            }
        }
    }

    #[test]
    fn test_ui_windows_long_search_and_64_hex_modal_inputs_without_clipping_errors() {
        let tmp = TempDir::new().expect("tempdir");
        let store = ProfileStore::in_config_dir(tmp.path());

        let host = "workstation.example.com:4433";
        let profile = ConnectionProfile {
            friendly_name: String::from("Alpha"),
            host_address: host.to_string(),
            group_name: String::from("Core"),
            auto_reconnect: true,
            ..Default::default()
        };
        store.upsert(profile).expect("save profile");
        TrustedKeys::load(tmp.path().join(KNOWN_HOSTS_FILE_NAME))
            .expect("load known_hosts")
            .pin([0xCD; 32], host)
            .expect("pin host key");

        let mut app = TuiApp::load(tmp.path().to_path_buf()).expect("load app");

        // (a) Focused Search at (60, 18) with >70-char multi-byte UTF-8 query.
        let _ = app.handle_key(key(KeyCode::Char('/')));
        let utf8_query = format!("café—{}—endmarker", "x".repeat(60));
        assert!(utf8_query.chars().count() > 70);
        type_text(&mut app, &utf8_query);

        let mut narrow =
            Terminal::new(TestBackend::new(MIN_TUI_WIDTH, MIN_TUI_HEIGHT)).expect("terminal");
        narrow
            .draw(|frame| render(frame, &app))
            .expect("render focused search");
        let search_text = buffer_rect_to_text(&narrow, Rect::new(0, 3, MIN_TUI_WIDTH, 3));
        assert!(
            search_text.contains(".."),
            "focused search ellipsis missing at 60x18:\n{search_text}"
        );
        assert!(
            search_text.contains("—endmarker_"),
            "focused search trailing suffix + cursor missing at 60x18:\n{search_text}"
        );
        let _ = app.handle_key(key(KeyCode::Esc));

        // (b) PairForm in OS-login mode with long target, masked password, and active [ERR] across all 3 viewports.
        let _ = app.handle_key(key(KeyCode::Char('p')));
        // Toggle Method -> OS Login
        let _ = app.handle_key(key(KeyCode::Right));
        // Method -> Target -> PairingPort
        let _ = app.handle_key(key(KeyCode::Tab));
        let _ = app.handle_key(key(KeyCode::Tab));
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        type_text(&mut app, "99999");
        // PairingPort -> Username -> Password
        let _ = app.handle_key(key(KeyCode::Tab));
        type_text(&mut app, "testuser");
        let _ = app.handle_key(key(KeyCode::Tab));
        type_text(&mut app, "super-secret-value");
        // Trigger validation error on Enter (invalid pairing port 99999).
        let _ = app.handle_key(key(KeyCode::Enter));

        for (width, height) in [
            (MIN_TUI_WIDTH, MIN_TUI_HEIGHT),
            (WIDE_LAYOUT_BREAKPOINT, MIN_TUI_HEIGHT),
            (120, 36),
        ] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            terminal
                .draw(|frame| render(frame, &app))
                .expect("render pair form with error");
            let text = buffer_to_text(&terminal);
            assert!(
                text.contains("< OS Login >"),
                "PairForm OS Login mode missing at {width}x{height}:\n{text}"
            );
            assert!(
                text.contains("[ERR]"),
                "PairForm [ERR] clipped at {width}x{height}:\n{text}"
            );
            assert!(
                text.contains("Enter: Pair"),
                "PairForm hint line clipped at {width}x{height}:\n{text}"
            );
            assert!(
                !text.contains("super-secret-value"),
                "raw OS password leaked at {width}x{height}!"
            );
        }
        let _ = app.handle_key(key(KeyCode::Esc));

        // (c) TrustManager with pinned entry, 64-char hex Host Key, and active [ERR].
        let _ = app.handle_key(key(KeyCode::Char('t')));
        // List -> PinTarget (leave empty) -> PinHostKeyHex
        let _ = app.handle_key(key(KeyCode::Tab));
        let _ = app.handle_key(key(KeyCode::Tab));
        let trust_hex = format!("{}cafebabe", "b".repeat(56));
        assert_eq!(trust_hex.len(), 64);
        type_text(&mut app, &trust_hex);
        // Trigger validation error (empty target) while PinHostKeyHex remains focused.
        let _ = app.handle_key(key(KeyCode::Enter));

        for (width, height) in [
            (MIN_TUI_WIDTH, MIN_TUI_HEIGHT),
            (WIDE_LAYOUT_BREAKPOINT, MIN_TUI_HEIGHT),
            (120, 36),
        ] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            terminal
                .draw(|frame| render(frame, &app))
                .expect("render trust manager with error");
            let text = buffer_to_text(&terminal);
            assert!(
                text.contains("[PINNED]"),
                "TrustManager pinned entry missing at {width}x{height}:\n{text}"
            );
            assert!(
                text.contains(".."),
                "TrustManager Host Key window ellipsis missing at {width}x{height}:\n{text}"
            );
            assert!(
                text.contains("cafebabe_"),
                "TrustManager Host Key trailing suffix + cursor missing at {width}x{height}:\n{text}"
            );
            assert!(
                text.contains("[ERR]"),
                "TrustManager [ERR] clipped at {width}x{height}:\n{text}"
            );
        }
        let _ = app.handle_key(key(KeyCode::Esc));
    }

    #[test]
    fn test_profile_form_modal_and_wide_details_scaling_fit_min_viewports() {
        let tmp = TempDir::new().expect("tempdir");
        let store = ProfileStore::in_config_dir(tmp.path());

        let long_name = format!("Native-Workstation-{}", "W".repeat(52));
        let profile = ConnectionProfile {
            friendly_name: long_name,
            host_address: String::from("192.0.2.30:4433"),
            group_name: String::from("Engineering"),
            auto_reconnect: true,
            scaling_mode: ScalingMode::Native,
            ..Default::default()
        };
        store.upsert(profile).expect("save profile");

        let app = TuiApp::load(tmp.path().to_path_buf()).expect("load app");

        // 1. Render ProfileFormState modal with active ScalingMode field and a long validation
        // error at minimum 60x18 viewport -> assert Scaling, [NATIVE], [ERR], and full hint text
        // remain visible with zero clipping.
        let mut form = ProfileFormState::new_create();
        form.active_field = ProfileFormField::ScalingMode;
        form.scaling_mode = ScalingMode::Native;
        form.error = Some(
            "Validation failed because the entered profile configuration contains multiple \
             long descriptive words that must wrap cleanly inside the 60x18 modal without \
             pushing the bottom keyboard hint line out of view even under word wrapping."
                .repeat(2),
        );

        let mut modal_term =
            Terminal::new(TestBackend::new(MIN_TUI_WIDTH, MIN_TUI_HEIGHT)).expect("terminal");
        modal_term
            .draw(|frame| render_profile_form_modal(frame, frame.area(), &form))
            .expect("render profile form modal");
        let modal_text = buffer_to_text(&modal_term);
        for required in [
            "Scaling",
            "[NATIVE]",
            "[ERR]",
            "Tab/Up/Down: Field",
            "Enter: Save",
            "Esc:",
            "Cancel",
        ] {
            assert!(
                modal_text.contains(required),
                "'{required}' missing in ProfileForm modal at 60x18:\n{modal_text}"
            );
        }

        // 2. Render wide Connection Details across 84x18..=24 and 100x28 -> Local Node Key:
        // must remain visible everywhere, and Scaling: Native must appear in full wide details
        // at 100x28.
        for height in 18u16..=24 {
            let mut wide = Terminal::new(TestBackend::new(84, height)).expect("terminal");
            wide.draw(|frame| render(frame, &app)).expect("render wide");
            let wide_details = buffer_rect_to_text(&wide, details_pane_rect(84, height));
            assert!(
                wide_details.contains("Local Node Key:"),
                "'Local Node Key:' missing in Connection Details at 84x{height}:\n{wide_details}"
            );
        }

        let mut full_wide = Terminal::new(TestBackend::new(100, 28)).expect("terminal");
        full_wide
            .draw(|frame| render(frame, &app))
            .expect("render 100x28");
        let full_wide_details = buffer_rect_to_text(&full_wide, details_pane_rect(100, 28));
        assert!(
            full_wide_details.contains("Local Node Key:"),
            "'Local Node Key:' missing in Connection Details at 100x28:\n{full_wide_details}"
        );
        assert!(
            full_wide_details.contains("Scaling: Native"),
            "'Scaling: Native' missing in full Connection Details at 100x28:\n{full_wide_details}"
        );
    }

    #[test]
    fn test_tui_pair_sas_and_trust_modals_no_clipping_at_min_viewports() {
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        use crate::forms::ZeroizingSecret;

        let long_multiword_err = "Authentication failed because the remote pairing service \
            rejected the supplied credentials after validating multiple cryptographic handshake \
            parameters across the transport boundary; verify the code or host SAS and retry."
            .repeat(2);

        let viewports = [
            (MIN_TUI_WIDTH, MIN_TUI_HEIGHT),
            (WIDE_LAYOUT_BREAKPOINT, MIN_TUI_HEIGHT),
            (120, 36),
        ];

        // 1. PairForm in Code mode with long multi-word [ERR].
        let mut code_form = PairFormState::for_profile(None);
        code_form.target = String::from("192.0.2.42:4433");
        code_form.code = ZeroizingSecret::new("123-456");
        code_form.active_field = PairFormField::Code;
        code_form.error = Some(long_multiword_err.clone());

        // 2. PairForm in OsLogin mode with masked password + long multi-word [ERR].
        let mut os_form = PairFormState::for_profile(None);
        os_form.toggle_method();
        os_form.target = String::from("host.example.com:4433");
        os_form.username = String::from("testuser");
        os_form.password = ZeroizingSecret::new("never-render-plaintext-pw");
        os_form.active_field = PairFormField::Password;
        os_form.error = Some(long_multiword_err.clone());

        // 3. SasConfirm modal with full XXXX-XXXX-XXXX SAS code + long multi-word [ERR].
        let expected_sas = perigee_net::host_sas(&[0x5Au8; 32]);
        let sas_state = SasConfirmState {
            target: String::from("host.example.com:4433"),
            canonical_target: String::from("host.example.com:4433"),
            pair_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 42)), 4434),
            username: String::from("testuser"),
            label: String::from("perigee-tui"),
            host_key: [0x5Au8; 32],
            host_sas: expected_sas.clone(),
            error: Some(long_multiword_err.clone()),
        };

        // 4. TrustManager with pinned entry, 64-char hex input, and long multi-word [ERR].
        let mut trust_state = TrustManagerState::from_entries(vec![perigee_net::TrustedKey {
            key: [0xCDu8; 32],
            label: String::from("workstation.example.com:4433"),
        }]);
        trust_state.focus = TrustManagerFocus::PinHostKeyHex;
        trust_state.pin_target = String::from("192.0.2.55:4433");
        trust_state.pin_host_key_hex = format!("{}cafebabe", "b".repeat(56));
        trust_state.error = Some(long_multiword_err);

        for (width, height) in viewports {
            // PairForm (Code)
            let mut term = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            term.draw(|frame| render_pair_form_modal(frame, frame.area(), &code_form))
                .expect("render PairForm Code");
            let text = buffer_to_text(&term);
            for required in [
                "< 6-Digit Code >",
                "192.0.2.42:4433",
                "123-456",
                "[ERR]",
                "Left/Right: Method",
                "Enter: Pair",
                "Esc:",
                "Cancel",
            ] {
                assert!(
                    text.contains(required),
                    "PairForm(Code) missing '{required}' at {width}x{height}:\n{text}"
                );
            }

            // PairForm (OsLogin)
            let mut term = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            term.draw(|frame| render_pair_form_modal(frame, frame.area(), &os_form))
                .expect("render PairForm OsLogin");
            let text = buffer_to_text(&term);
            for required in [
                "< OS Login >",
                "host.example.com:4433",
                "testuser",
                "****",
                "[ERR]",
                "Enter: Pair",
                "Esc:",
                "Cancel",
            ] {
                assert!(
                    text.contains(required),
                    "PairForm(OsLogin) missing '{required}' at {width}x{height}:\n{text}"
                );
            }
            assert!(
                !text.contains("never-render-plaintext-pw"),
                "PairForm(OsLogin) leaked raw password at {width}x{height}"
            );

            // SasConfirm
            let mut term = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            term.draw(|frame| render_sas_confirm_modal(frame, frame.area(), &sas_state))
                .expect("render SasConfirm");
            let text = buffer_to_text(&term);
            for required in [
                "[SAS]",
                "host.example.com:4433",
                "testuser",
                expected_sas.as_str(),
                "[ERR]",
                "[Enter] Trust & Enroll",
                "[Esc] Cancel",
            ] {
                assert!(
                    text.contains(required),
                    "SasConfirm missing '{required}' at {width}x{height}:\n{text}"
                );
            }

            // TrustManager
            let mut term = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            term.draw(|frame| render_trust_manager_modal(frame, frame.area(), &trust_state))
                .expect("render TrustManager");
            let text = buffer_to_text(&term);
            for required in ["[PINNED]", "192.0.2.55:4433", "..", "cafebabe_", "[ERR]"] {
                assert!(
                    text.contains(required),
                    "TrustManager missing '{required}' at {width}x{height}:\n{text}"
                );
            }
        }
    }
}
