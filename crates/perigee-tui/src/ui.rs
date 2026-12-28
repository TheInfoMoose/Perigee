//! Top-down Phosphor Black / CRT Amber `ratatui` renderer for Perigee TUI.
//!
//! Enforces a strict top-down container tree down to `60x18` (`MIN_TUI_WIDTH` x `MIN_TUI_HEIGHT`),
//! adapts between narrow stacked and wide split layouts at `WIDE_LAYOUT_BREAKPOINT` (`84` cols),
//! pairs every semantic status with an explicit text badge (`[OK]`, `[ERR]`, `[WARN]`, `[INFO]`,
//! `[★]`, `[PINNED]`, `[UNPINNED]`), and renders all modals cleanly clamped inside `frame.area()`.

use perigee_net::node_key_to_hex;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{FocusArea, StatusKind, TuiApp};
use crate::forms::{
    ModalState, PairFormField, PairFormState, ProfileFormField, ProfileFormState,
    TrustManagerFocus, TrustManagerState,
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

    let content = if app.search_query().is_empty() && !is_focused {
        Line::from(Span::styled(
            "Type / or Tab to filter by name, host, or group...",
            theme::style_muted(),
        ))
    } else if is_focused {
        Line::from(vec![
            Span::styled("> ", theme::style_title()),
            Span::styled(app.search_query(), theme::style_base()),
            Span::styled("_", theme::style_title()),
        ])
    } else {
        Line::from(vec![
            Span::styled("> ", theme::style_muted()),
            Span::styled(app.search_query(), theme::style_base()),
        ])
    };

    let block = Block::bordered()
        .title(Span::styled(title, theme::style_title()))
        .border_style(border_style)
        .style(theme::style_base());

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

    let mut lines: Vec<Line<'_>> = Vec::new();
    if let Some(profile) = app.selected_profile() {
        let fav_suffix = if app.is_favorite(&profile.id) {
            " [★]"
        } else {
            ""
        };
        let pinned = app.pinned_key_for_host(&profile.host_address);
        let (trust_badge, trust_detail, trust_style) = match pinned {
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
        let reconnect_badge = if profile.auto_reconnect {
            "[ON]"
        } else {
            "[OFF]"
        };
        let vpn_text = profile.vpn_binding.as_deref().unwrap_or("Default route");

        lines.push(Line::from(vec![
            Span::styled("Name: ", theme::style_muted()),
            Span::styled(
                format!("{}{}", profile.friendly_name, fav_suffix),
                theme::style_title(),
            ),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Host: ", theme::style_muted()),
            Span::styled(profile.host_address.as_str(), theme::style_base()),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Group: ", theme::style_muted()),
            Span::styled(profile.group_name.as_str(), theme::style_base()),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Trust: ", theme::style_muted()),
            Span::styled(trust_badge, trust_style),
            Span::styled(trust_detail, theme::style_base()),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Auto-Reconnect: ", theme::style_muted()),
            Span::styled(reconnect_badge, theme::style_title()),
            Span::styled("  VPN: ", theme::style_muted()),
            Span::styled(vpn_text, theme::style_base()),
        ]));
        lines.push(Line::from(""));
    } else {
        lines.push(Line::from(Span::styled(
            "No connection selected.",
            theme::style_muted(),
        )));
        lines.push(Line::from(""));
    }

    lines.push(Line::from(vec![
        Span::styled("Local Node Key: ", theme::style_muted()),
        Span::styled(app.local_node_key_hex(), theme::style_base()),
    ]));

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn render_details_narrow(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let block = Block::bordered()
        .title(Span::styled(" Selected Details ", theme::style_title()))
        .border_style(theme::style_border_inactive())
        .style(theme::style_base());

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

        vec![
            Line::from(vec![
                Span::styled(trust_badge, trust_style),
                Span::styled(" Auto:", theme::style_muted()),
                Span::styled(reconnect_badge, theme::style_title()),
                Span::styled(format!(" Grp:{}", profile.group_name), theme::style_muted()),
            ]),
            Line::from(vec![
                Span::styled(fav_badge, theme::style_title()),
                Span::styled(profile.friendly_name.as_str(), theme::style_base()),
                Span::styled(format!(" ({})", profile.host_address), theme::style_muted()),
            ]),
            Line::from(vec![
                Span::styled("Key: ", theme::style_muted()),
                Span::styled(short_hex(app.local_node_key_hex(), 16), theme::style_base()),
            ]),
        ]
    } else {
        vec![
            Line::from(Span::styled(
                "No connection selected.",
                theme::style_muted(),
            )),
            Line::from(vec![
                Span::styled("Local Key: ", theme::style_muted()),
                Span::styled(short_hex(app.local_node_key_hex(), 16), theme::style_base()),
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
        ModalState::PairForm(_) => "Tab/Up/Down:Field Ctrl+U:Clear Enter:Pair Esc:Cancel",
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
    let modal_area = centered_rect(area, 68, 14);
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

    let auto_value = if form.auto_reconnect { "[ON]" } else { "[OFF]" };
    let mut lines = vec![
        form_field_line(
            "Friendly Name",
            &form.friendly_name,
            form.active_field == ProfileFormField::FriendlyName,
        ),
        form_field_line(
            "Host Address",
            &form.host_address,
            form.active_field == ProfileFormField::HostAddress,
        ),
        form_field_line(
            "Group",
            &form.group_name,
            form.active_field == ProfileFormField::GroupName,
        ),
        form_field_line(
            "VPN Binding",
            &form.vpn_binding,
            form.active_field == ProfileFormField::VpnBinding,
        ),
        form_field_line(
            "Auto-Reconnect",
            auto_value,
            form.active_field == ProfileFormField::AutoReconnect,
        ),
    ];

    if let Some(ref err) = form.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("[ERR] {err}"),
            theme::style_status(StatusKind::Error),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Tab/Up/Down: Field | Space: Toggle | Enter: Save | Esc: Cancel",
        theme::style_muted(),
    )));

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
    let modal_area = centered_rect(area, 70, 14);
    frame.render_widget(Clear, modal_area);

    let block = Block::bordered()
        .title(Span::styled(" Pair With Host (SSH) ", theme::style_title()))
        .border_style(theme::style_border_active())
        .style(theme::style_base());

    let masked_secret = form.secret_masked();
    let mut lines = vec![
        form_field_line(
            "Target",
            &form.target,
            form.active_field == PairFormField::Target,
        ),
        form_field_line(
            "Pairing Port",
            &form.pairing_port,
            form.active_field == PairFormField::PairingPort,
        ),
        form_field_line(
            "Host Key Hex",
            &form.host_key_hex,
            form.active_field == PairFormField::HostKeyHex,
        ),
        form_field_line(
            "Pairing Secret",
            &masked_secret,
            form.active_field == PairFormField::Secret,
        ),
        form_field_line(
            "Client Label",
            &form.label,
            form.active_field == PairFormField::Label,
        ),
    ];

    if let Some(ref err) = form.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("[ERR] {err}"),
            theme::style_status(StatusKind::Error),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Tab/Up/Down: Field | Enter: Pair | Esc: Cancel",
        theme::style_muted(),
    )));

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
        let items: Vec<ListItem<'_>> = state
            .entries
            .iter()
            .map(|entry| {
                let key_hex = node_key_to_hex(&entry.key);
                let display_key = if sections[0].width >= 72 {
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

    let mut pin_lines = vec![
        form_field_line(
            "Target",
            &state.pin_target,
            state.focus == TrustManagerFocus::PinTarget,
        ),
        form_field_line(
            "Host Key",
            &state.pin_host_key_hex,
            state.focus == TrustManagerFocus::PinHostKeyHex,
        ),
    ];
    if let Some(ref err) = state.error {
        pin_lines.push(Line::from(Span::styled(
            format!("[ERR] {err}"),
            theme::style_status(StatusKind::Error),
        )));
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

fn form_field_line<'a>(label: &'a str, value: &'a str, active: bool) -> Line<'a> {
    if active {
        Line::from(vec![
            Span::styled(format!("> {label}: "), theme::style_selection()),
            Span::styled(value, theme::style_selection().add_modifier(Modifier::BOLD)),
            Span::styled("_", theme::style_title()),
        ])
    } else {
        Line::from(vec![
            Span::styled(format!("  {label}: "), theme::style_muted()),
            Span::styled(value, theme::style_base()),
        ])
    }
}

fn status_badge(kind: StatusKind) -> &'static str {
    match kind {
        StatusKind::Info => "[INFO]",
        StatusKind::Ok => "[OK]",
        StatusKind::Warn => "[WARN]",
        StatusKind::Error => "[ERR]",
    }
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
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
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

            // 4. PairForm modal with sensitive secret that MUST NEVER appear in buffer
            let _ = app.handle_key(key(KeyCode::Char('p')));
            // Target -> PairingPort -> HostKeyHex -> Secret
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
}
