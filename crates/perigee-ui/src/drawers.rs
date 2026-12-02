//! Settings and Help/Diagnostics Context Drawers
//!
//! Implements `SettingsSection`, `HelpSection`, `PerigeeApp::view_settings_drawer`,
//! and `PerigeeApp::view_help_drawer` matching the top-right Settings menu and
//! bottom-right Help menu from the visual layout mockup.

use cosmic::Element;
use cosmic::widget::{
    button, column, container, divider, nav_button, row, scrollable, segmented_button, text,
    text_input,
};

use crate::{Message, PerigeeApp, TrustListKind};

const TRUST_TEXT_MAX_CHARS: usize = 32;

fn trust_drawer_content_inner_width(viewport_width: u32) -> f32 {
    let vw = if viewport_width == 0 {
        1440.0
    } else {
        viewport_width as f32
    };
    let drawer_w = 540.0_f32.min((vw - 24.0).max(200.0));
    let nav_w = 200.0_f32.min(vw);
    let min_content_w = 180.0_f32.min(vw);
    let content_w = (drawer_w - 32.0 - 12.0 - nav_w).max(min_content_w);
    (content_w - 28.0).max(0.0)
}

fn trust_text_max_chars(viewport_width: u32, font_size: u16) -> usize {
    let inner_width = trust_drawer_content_inner_width(viewport_width);
    let char_width = f32::from(font_size.max(1)) * 0.56;
    ((inner_width / char_width).floor() as usize).clamp(1, TRUST_TEXT_MAX_CHARS)
}

fn wrap_text_lines(value: &str, max_chars: usize) -> Vec<String> {
    let limit = max_chars.max(1);
    let mut lines = Vec::new();
    for raw_line in value.split('\n') {
        if raw_line.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut count = 0usize;
        for ch in raw_line.chars() {
            current.push(ch);
            count += 1;
            if count == limit {
                lines.push(std::mem::take(&mut current));
                count = 0;
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    lines
}

fn wrapped_text(value: &str, font_size: u16, max_chars: usize) -> Element<'static, Message> {
    match <[String; 1]>::try_from(wrap_text_lines(value, max_chars)) {
        Ok([line]) => text(line).size(font_size).into(),
        Err(lines) => column(
            2,
            lines
                .into_iter()
                .map(|line| text(line).size(font_size).into())
                .collect(),
        ),
    }
}

fn wrap_prose_lines(value: &str, max_chars: usize) -> Vec<String> {
    let limit = max_chars.max(1);
    let mut lines = Vec::new();
    for raw_line in value.split('\n') {
        if raw_line.trim().is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut current_chars = 0usize;
        for token in raw_line.split_whitespace() {
            let token_chars = token.chars().count();
            if token_chars > limit {
                if !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                    current_chars = 0;
                }
                for chunk in wrap_text_lines(token, limit) {
                    let chunk_chars = chunk.chars().count();
                    if chunk_chars == limit {
                        lines.push(chunk);
                    } else {
                        current = chunk;
                        current_chars = chunk_chars;
                    }
                }
            } else if current.is_empty() {
                current.push_str(token);
                current_chars = token_chars;
            } else if current_chars + 1 + token_chars <= limit {
                current.push(' ');
                current.push_str(token);
                current_chars += 1 + token_chars;
            } else {
                lines.push(std::mem::take(&mut current));
                current.push_str(token);
                current_chars = token_chars;
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    lines
}

fn wrapped_prose_text(value: &str, font_size: u16, max_chars: usize) -> Element<'static, Message> {
    match <[String; 1]>::try_from(wrap_prose_lines(value, max_chars)) {
        Ok([line]) => text(line).size(font_size).into(),
        Err(lines) => column(
            2,
            lines
                .into_iter()
                .map(|line| text(line).size(font_size).into())
                .collect(),
        ),
    }
}

/// Settings Drawer Section (matching Mockup top-right Settings menu)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    #[default]
    General,
    Keyboard,
    ResolutionScaling,
    Groups,
    Profiles,
    Vpn,
    Trust,
}

impl SettingsSection {
    /// Human-readable label matching the Settings drawer button text.
    pub fn label(&self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Keyboard => "Keyboard",
            Self::ResolutionScaling => "Resolution | Scaling",
            Self::Groups => "Groups",
            Self::Profiles => "Profiles",
            Self::Vpn => "VPN",
            Self::Trust => "Trust & Identity",
        }
    }

    /// Freedesktop / COSMIC symbolic icon name matching `UI_Fix.md` and `PerigeeLayout-PNG.drawio.png`.
    pub fn icon_name(&self) -> &'static str {
        match self {
            Self::General => "preferences-system-symbolic",
            Self::Keyboard => "input-keyboard-symbolic",
            Self::ResolutionScaling => "video-display-symbolic",
            Self::Groups => "user-bookmarks-symbolic",
            Self::Profiles => "avatar-default-symbolic",
            Self::Vpn => "network-vpn-symbolic",
            Self::Trust => "security-high-symbolic",
        }
    }
}

/// Help / Diagnostics Drawer Section (matching Mockup bottom-right Help menu)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HelpSection {
    #[default]
    Documentation,
    Troubleshooting,
    ReportBug,
    FeatureRequest,
}

impl HelpSection {
    /// Human-readable label matching the Help drawer button text.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Documentation => "Documentation",
            Self::Troubleshooting => "Troubleshooting",
            Self::ReportBug => "Report Bug",
            Self::FeatureRequest => "Feature Request",
        }
    }

    /// Freedesktop / COSMIC symbolic icon name matching `UI_Fix.md` and `PerigeeLayout-PNG.drawio.png`.
    pub fn icon_name(&self) -> &'static str {
        match self {
            Self::Documentation => "document-open-symbolic",
            Self::Troubleshooting => "tools-symbolic",
            Self::ReportBug => "dialog-warning-symbolic",
            Self::FeatureRequest => "lab-symbolic",
        }
    }
}

impl PerigeeApp {
    /// Settings Context Drawer (`General`, `Keyboard`, `Resolution | Scaling`, `Groups`, `Profiles`, `VPN`, `Trust & Identity`)
    /// rendered as a two-pane split overlay (`perigee-drawer-nav` on the left with symbolic icons and
    /// `perigee-drawer-content` on the right).
    pub fn view_settings_drawer(&self) -> Element<'_, Message> {
        let nav_items = [
            SettingsSection::General,
            SettingsSection::Keyboard,
            SettingsSection::ResolutionScaling,
            SettingsSection::Groups,
            SettingsSection::Profiles,
            SettingsSection::Vpn,
            SettingsSection::Trust,
        ]
        .into_iter()
        .map(|sec| {
            nav_button(sec.label())
                .icon(sec.icon_name())
                .active(self.active_settings_section == sec)
                .on_press(Message::SelectSettingsSection(sec))
                .into()
        })
        .collect();

        let nav_pane = container(cosmic::CLASS_DRAWER_NAV, column(6, nav_items));

        let header_text = format!("Settings: {}", self.active_settings_section.label());
        let mut detail_items: Vec<Element<'_, Message>> = vec![
            wrapped_prose_text(
                &header_text,
                16,
                trust_text_max_chars(self.core.window_width, 16),
            ),
            divider(),
        ];

        if self.active_settings_section == SettingsSection::Trust {
            detail_items.push(scrollable(self.view_trust_settings_panel()));
        }

        detail_items.push(
            button("Close")
                .on_press(Message::CloseSettingsDrawer)
                .into(),
        );

        let detail_pane = container(cosmic::CLASS_DRAWER_CONTENT, column(10, detail_items));

        container(
            cosmic::CLASS_SETTINGS_DRAWER,
            row(12, vec![nav_pane, detail_pane]),
        )
    }

    fn view_trust_settings_panel(&self) -> Element<'_, Message> {
        let identity_header = if trust_drawer_content_inner_width(self.core.window_width) < 194.0 {
            column(
                4,
                vec![
                    wrapped_prose_text(
                        "Node Identity",
                        14,
                        trust_text_max_chars(self.core.window_width, 14),
                    ),
                    button("Refresh")
                        .on_press(Message::RefreshTrustState)
                        .into(),
                ],
            )
        } else {
            row(
                8,
                vec![
                    text("Node Identity").size(14).into(),
                    button("Refresh")
                        .on_press(Message::RefreshTrustState)
                        .into(),
                ],
            )
        };

        let mut items: Vec<Element<'_, Message>> = vec![
            // Local node identity header and public key
            identity_header,
            wrapped_text(
                self.trust_state
                    .node_key_hex
                    .as_deref()
                    .unwrap_or("Not loaded"),
                12,
                trust_text_max_chars(self.core.window_width, 12),
            ),
            divider(),
            // List switcher (Known Hosts / Trusted Clients)
            container(
                cosmic::CLASS_MODAL_TABS,
                row(
                    6,
                    vec![
                        segmented_button("Known Hosts")
                            .selected(self.trust_state.active_list == TrustListKind::KnownHosts)
                            .on_press(Message::SelectTrustList(TrustListKind::KnownHosts))
                            .into(),
                        segmented_button("Trusted Clients")
                            .selected(self.trust_state.active_list == TrustListKind::TrustedClients)
                            .on_press(Message::SelectTrustList(TrustListKind::TrustedClients))
                            .into(),
                    ],
                ),
            ),
        ];

        // Active trust list entries
        let active_entries = self.trust_state.active_entries();
        if active_entries.is_empty() {
            items.push(text("No trusted entries").size(13).into());
        } else {
            for entry in active_entries {
                items.push(column(
                    4,
                    vec![
                        wrapped_text(
                            &entry.label,
                            13,
                            trust_text_max_chars(self.core.window_width, 13),
                        ),
                        wrapped_text(
                            &entry.key_hex,
                            11,
                            trust_text_max_chars(self.core.window_width, 11),
                        ),
                        button("Remove")
                            .on_press(Message::RemoveTrustedEntry {
                                list: self.trust_state.active_list,
                                label: entry.label.clone(),
                                key_hex: entry.key_hex.clone(),
                            })
                            .into(),
                    ],
                ));
            }
        }

        items.push(divider());

        // Add new trust entry form
        items.push(container(
            cosmic::CLASS_FORM_ROW,
            row(
                6,
                vec![
                    text("Label:").size(12).into(),
                    text_input("Host address or label", &self.trust_state.label_input)
                        .on_input(Message::UpdateTrustLabelInput)
                        .into(),
                ],
            ),
        ));
        items.push(container(
            cosmic::CLASS_FORM_ROW,
            row(
                6,
                vec![
                    text("Key:").size(12).into(),
                    text_input("64-char hex public key", &self.trust_state.key_input)
                        .on_input(Message::UpdateTrustKeyInput)
                        .into(),
                ],
            ),
        ));
        items.push(button("Add").on_press(Message::AddTrustedEntry).into());

        // Status and error feedback
        if let Some(ref status) = self.trust_state.status_message {
            items.push(wrapped_prose_text(
                status,
                12,
                trust_text_max_chars(self.core.window_width, 12),
            ));
        }
        if let Some(ref error) = self.trust_state.error_message {
            items.push(wrapped_prose_text(
                error,
                12,
                trust_text_max_chars(self.core.window_width, 12),
            ));
        }

        column(8, items)
    }

    /// Help / Diagnostics Drawer (`Documentation`, `Troubleshooting`, `Report Bug`, `Feature Request`)
    /// rendered as a two-pane split overlay (`perigee-drawer-nav` on the left with symbolic icons and
    /// `perigee-drawer-content` on the right).
    pub fn view_help_drawer(&self) -> Element<'_, Message> {
        let nav_items = [
            HelpSection::Documentation,
            HelpSection::Troubleshooting,
            HelpSection::ReportBug,
            HelpSection::FeatureRequest,
        ]
        .into_iter()
        .map(|sec| {
            nav_button(sec.label())
                .icon(sec.icon_name())
                .active(self.active_help_section == sec)
                .on_press(Message::SelectHelpSection(sec))
                .into()
        })
        .collect();

        let nav_pane = container(cosmic::CLASS_DRAWER_NAV, column(6, nav_items));

        let header_text = format!("Help: {}", self.active_help_section.label());
        let detail_pane = container(
            cosmic::CLASS_DRAWER_CONTENT,
            column(
                10,
                vec![
                    wrapped_prose_text(
                        &header_text,
                        16,
                        trust_text_max_chars(self.core.window_width, 16),
                    ),
                    divider(),
                    button("Close")
                        .on_press(Message::CloseDiagnosticsDrawer)
                        .into(),
                ],
            ),
        );

        container(
            cosmic::CLASS_HELP_DRAWER,
            row(12, vec![nav_pane, detail_pane]),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::Application;
    use cosmic::app::Core;

    #[test]
    fn test_settings_drawer_navigation_and_visibility() {
        let (mut app, _) = PerigeeApp::new(Core::new());
        assert!(!app.settings_drawer_open);
        assert_eq!(app.active_settings_section, SettingsSection::General);

        // Root view should not render the settings drawer when closed
        let closed_labels = Application::view(&app).collect_text();
        assert!(!closed_labels.iter().any(|t| t.starts_with("Settings: ")));

        // Open settings drawer
        let _ = app.update(Message::OpenSettingsDrawer);
        assert!(app.settings_drawer_open);

        let open_labels = Application::view(&app).collect_text();
        assert!(open_labels.iter().any(|t| t == "Settings: General"));
        assert!(open_labels.iter().any(|t| t == "General"));
        assert!(open_labels.iter().any(|t| t == "Keyboard"));
        assert!(open_labels.iter().any(|t| t == "Resolution | Scaling"));
        assert!(open_labels.iter().any(|t| t == "Groups"));
        assert!(open_labels.iter().any(|t| t == "Profiles"));
        assert!(open_labels.iter().any(|t| t == "VPN"));
        assert!(open_labels.iter().any(|t| t == "Close"));

        // Navigate across all non-Trust SettingsSection variants
        let sections: [(SettingsSection, &[&str]); 6] = [
            (SettingsSection::Keyboard, &["Settings: Keyboard"]),
            (
                SettingsSection::ResolutionScaling,
                &["Settings: Resolution |", "Scaling"],
            ),
            (SettingsSection::Groups, &["Settings: Groups"]),
            (SettingsSection::Profiles, &["Settings: Profiles"]),
            (SettingsSection::Vpn, &["Settings: VPN"]),
            (SettingsSection::General, &["Settings: General"]),
        ];
        for (section, expected_lines) in sections {
            let _ = app.update(Message::SelectSettingsSection(section));
            assert_eq!(app.active_settings_section, section);
            let drawer_labels = app.view_settings_drawer().collect_text();
            assert!(
                drawer_labels
                    .windows(expected_lines.len())
                    .any(|w| w == expected_lines),
                "expected adjacent header lines {expected_lines:?} for {section:?} in {drawer_labels:?}"
            );
        }

        // Close settings drawer
        let _ = app.update(Message::CloseSettingsDrawer);
        assert!(!app.settings_drawer_open);
        let after_close_labels = Application::view(&app).collect_text();
        assert!(
            !after_close_labels
                .iter()
                .any(|t| t.starts_with("Settings: "))
        );
    }

    #[test]
    fn test_help_drawer_navigation_and_visibility() {
        let (mut app, _) = PerigeeApp::new(Core::new());
        assert!(!app.diagnostics_drawer_open);
        assert_eq!(app.active_help_section, HelpSection::Documentation);

        // Root view should not render the help drawer when closed
        let closed_labels = Application::view(&app).collect_text();
        assert!(!closed_labels.iter().any(|t| t.starts_with("Help: ")));

        // Open help/diagnostics drawer
        let _ = app.update(Message::OpenDiagnosticsDrawer);
        assert!(app.diagnostics_drawer_open);

        let open_labels = Application::view(&app).collect_text();
        assert!(open_labels.iter().any(|t| t == "Help: Documentation"));
        assert!(open_labels.iter().any(|t| t == "Documentation"));
        assert!(open_labels.iter().any(|t| t == "Troubleshooting"));
        assert!(open_labels.iter().any(|t| t == "Report Bug"));
        assert!(open_labels.iter().any(|t| t == "Feature Request"));
        assert!(open_labels.iter().any(|t| t == "Close"));

        // Navigate across all HelpSection variants
        let sections = [
            (HelpSection::Troubleshooting, "Help: Troubleshooting"),
            (HelpSection::ReportBug, "Help: Report Bug"),
            (HelpSection::FeatureRequest, "Help: Feature Request"),
            (HelpSection::Documentation, "Help: Documentation"),
        ];
        for (section, expected_header) in sections {
            let _ = app.update(Message::SelectHelpSection(section));
            assert_eq!(app.active_help_section, section);
            let drawer_labels = app.view_help_drawer().collect_text();
            assert!(drawer_labels.iter().any(|t| t == expected_header));
        }

        // Close help/diagnostics drawer
        let _ = app.update(Message::CloseDiagnosticsDrawer);
        assert!(!app.diagnostics_drawer_open);
        let after_close_labels = Application::view(&app).collect_text();
        assert!(!after_close_labels.iter().any(|t| t.starts_with("Help: ")));
    }

    #[test]
    fn test_settings_and_help_drawers_two_pane_split_and_symbolic_icons() {
        let (mut app, _) = PerigeeApp::new(Core::new());

        // 1. Verify Settings Drawer two-pane split layout and symbolic icon mapping
        let _ = app.update(Message::OpenSettingsDrawer);
        let settings_view = app.view_settings_drawer();
        let settings_texts = settings_view.collect_text();

        let expected_settings_icons = [
            (
                SettingsSection::General,
                "General",
                "preferences-system-symbolic",
            ),
            (
                SettingsSection::Keyboard,
                "Keyboard",
                "input-keyboard-symbolic",
            ),
            (
                SettingsSection::ResolutionScaling,
                "Resolution | Scaling",
                "video-display-symbolic",
            ),
            (SettingsSection::Groups, "Groups", "user-bookmarks-symbolic"),
            (
                SettingsSection::Profiles,
                "Profiles",
                "avatar-default-symbolic",
            ),
            (SettingsSection::Vpn, "VPN", "network-vpn-symbolic"),
        ];

        for (sec, label, icon_name) in expected_settings_icons {
            assert_eq!(sec.label(), label);
            assert_eq!(sec.icon_name(), icon_name);
            assert!(
                settings_texts.iter().any(|t| t == label),
                "expected Settings nav label {label:?} in view_settings_drawer()"
            );
            assert!(
                settings_texts.iter().any(|t| t == icon_name),
                "expected Settings symbolic icon {icon_name:?} in view_settings_drawer()"
            );
        }

        let settings_scene = settings_view.layout_scene(1440.0, 900.0);
        let settings_nav = settings_scene
            .boxes
            .iter()
            .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_NAV))
            .expect("missing perigee-drawer-nav in view_settings_drawer");
        let settings_content = settings_scene
            .boxes
            .iter()
            .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_CONTENT))
            .expect("missing perigee-drawer-content in view_settings_drawer");
        assert!(
            settings_content.x >= settings_nav.x + settings_nav.width,
            "perigee-drawer-content (x={}) must sit to the right of perigee-drawer-nav (right={})",
            settings_content.x,
            settings_nav.x + settings_nav.width
        );
        assert!(
            settings_content.width > settings_nav.width,
            "perigee-drawer-content (w={}) must expand wider than perigee-drawer-nav (w={})",
            settings_content.width,
            settings_nav.width
        );

        let general_nav_btn = settings_scene
            .boxes
            .iter()
            .find(|b| {
                matches!(
                    &b.node,
                    cosmic::WidgetNode::Button {
                        label,
                        icon_name: Some(icon),
                        style: cosmic::ButtonStyle::NavRow,
                        is_active: true,
                        ..
                    } if label == "General" && icon == "preferences-system-symbolic"
                )
            })
            .expect("missing active General NavRow button in view_settings_drawer");
        assert!(general_nav_btn.x >= settings_nav.x);

        // 2. Verify Help Drawer two-pane split layout and symbolic icon mapping
        let _ = app.update(Message::OpenDiagnosticsDrawer);
        let help_view = app.view_help_drawer();
        let help_texts = help_view.collect_text();

        let expected_help_icons = [
            (
                HelpSection::Documentation,
                "Documentation",
                "document-open-symbolic",
            ),
            (
                HelpSection::Troubleshooting,
                "Troubleshooting",
                "tools-symbolic",
            ),
            (
                HelpSection::ReportBug,
                "Report Bug",
                "dialog-warning-symbolic",
            ),
            (
                HelpSection::FeatureRequest,
                "Feature Request",
                "lab-symbolic",
            ),
        ];

        for (sec, label, icon_name) in expected_help_icons {
            assert_eq!(sec.label(), label);
            assert_eq!(sec.icon_name(), icon_name);
            assert!(
                help_texts.iter().any(|t| t == label),
                "expected Help nav label {label:?} in view_help_drawer()"
            );
            assert!(
                help_texts.iter().any(|t| t == icon_name),
                "expected Help symbolic icon {icon_name:?} in view_help_drawer()"
            );
        }

        let help_scene = help_view.layout_scene(1440.0, 900.0);
        let help_nav = help_scene
            .boxes
            .iter()
            .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_NAV))
            .expect("missing perigee-drawer-nav in view_help_drawer");
        let help_content = help_scene
            .boxes
            .iter()
            .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_CONTENT))
            .expect("missing perigee-drawer-content in view_help_drawer");
        assert!(
            help_content.x >= help_nav.x + help_nav.width,
            "perigee-drawer-content must sit to the right of perigee-drawer-nav in view_help_drawer"
        );
        assert!(
            help_content.width > help_nav.width,
            "perigee-drawer-content must expand wider than perigee-drawer-nav in view_help_drawer"
        );

        let doc_nav_btn = help_scene
            .boxes
            .iter()
            .find(|b| {
                matches!(
                    &b.node,
                    cosmic::WidgetNode::Button {
                        label,
                        icon_name: Some(icon),
                        style: cosmic::ButtonStyle::NavRow,
                        is_active: true,
                        ..
                    } if label == "Documentation" && icon == "document-open-symbolic"
                )
            })
            .expect("missing active Documentation NavRow button in view_help_drawer");
        assert!(doc_nav_btn.x >= help_nav.x);
    }

    #[test]
    fn test_settings_trust_section_shows_identity_and_manages_entries() {
        let temp_dir =
            std::env::temp_dir().join(format!("perigee-ui-drawer-trust-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).expect("failed to create temp trust dir");

        let (mut app, _) = PerigeeApp::new(Core::new());
        app.session_controller.set_config_dir(&temp_dir);

        // Open settings drawer and select Trust & Identity
        let _ = app.update(Message::OpenSettingsDrawer);
        let _ = app.update(Message::SelectSettingsSection(SettingsSection::Trust));
        assert_eq!(app.active_settings_section, SettingsSection::Trust);

        let node_key_hex = app
            .trust_state
            .node_key_hex
            .clone()
            .expect("node_key_hex should be loaded on selecting Trust");
        assert_eq!(node_key_hex.len(), 64);

        let initial_texts = Application::view(&app).collect_text();
        assert!(
            initial_texts
                .iter()
                .any(|t| t == "Settings: Trust & Identity"),
            "missing Settings: Trust & Identity header"
        );
        assert!(
            initial_texts.iter().any(|t| t == "Node Identity"),
            "missing Node Identity label"
        );
        assert!(
            initial_texts.iter().any(|t| t == &node_key_hex[..32])
                && initial_texts.iter().any(|t| t == &node_key_hex[32..]),
            "missing generated 64-hex node_key_hex halves in rendered view"
        );

        // Add a known_hosts entry and verify it renders and persists
        let known_host_key = "ab".repeat(32);
        let _ = app.update(Message::UpdateTrustLabelInput(String::from(
            "192.0.2.20:4433",
        )));
        let _ = app.update(Message::UpdateTrustKeyInput(known_host_key.clone()));
        let _ = app.update(Message::AddTrustedEntry);

        let after_add_host = Application::view(&app).collect_text();
        assert!(after_add_host.iter().any(|t| t == "192.0.2.20:4433"));
        assert!(
            after_add_host.iter().any(|t| t == &known_host_key[..32])
                && after_add_host.iter().any(|t| t == &known_host_key[32..]),
            "missing wrapped known_host_key halves in rendered view"
        );

        let persisted_hosts =
            perigee_net::TrustedKeys::load(temp_dir.join(perigee_net::KNOWN_HOSTS_FILE_NAME))
                .expect("known_hosts should persist cleanly");
        assert_eq!(persisted_hosts.entries().len(), 1);
        assert_eq!(persisted_hosts.entries()[0].label, "192.0.2.20:4433");

        // Switch to TrustedClients, add "testuser-desktop", and verify it renders
        let client_key = "cd".repeat(32);
        let _ = app.update(Message::SelectTrustList(TrustListKind::TrustedClients));
        let _ = app.update(Message::UpdateTrustLabelInput(String::from(
            "testuser-desktop",
        )));
        let _ = app.update(Message::UpdateTrustKeyInput(client_key.clone()));
        let _ = app.update(Message::AddTrustedEntry);

        let after_add_client = Application::view(&app).collect_text();
        assert!(after_add_client.iter().any(|t| t == "testuser-desktop"));
        assert!(
            after_add_client.iter().any(|t| t == &client_key[..32])
                && after_add_client.iter().any(|t| t == &client_key[32..]),
            "missing wrapped client_key halves in rendered view"
        );

        // Remove the trusted client entry and verify it disappears
        let _ = app.update(Message::RemoveTrustedEntry {
            list: TrustListKind::TrustedClients,
            label: String::from("testuser-desktop"),
            key_hex: client_key.clone(),
        });

        let after_remove_client = Application::view(&app).collect_text();
        assert!(!after_remove_client.iter().any(|t| t == "testuser-desktop"));
        assert!(
            !after_remove_client.iter().any(|t| t == &client_key[..32])
                && !after_remove_client.iter().any(|t| t == &client_key[32..])
        );
        assert!(
            after_remove_client
                .iter()
                .any(|t| t == "No trusted entries")
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_settings_trust_section_narrow_viewport_and_long_text_layout() {
        let temp_dir = std::env::temp_dir().join(format!(
            "perigee-ui-drawer-trust-narrow-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&temp_dir).expect("failed to create temp trust dir");

        let (mut app, _) = PerigeeApp::new(Core::new());
        app.session_controller.set_config_dir(&temp_dir);

        let _ = app.update(Message::OpenSettingsDrawer);
        let _ = app.update(Message::SelectSettingsSection(SettingsSection::Trust));
        let _ = app.update(Message::UpdateTrustLabelInput(String::from(
            "workstation-very-long-hostname.example.com:4433",
        )));
        let _ = app.update(Message::UpdateTrustKeyInput("ef".repeat(32)));
        let _ = app.update(Message::AddTrustedEntry);

        // Type a long label and 64-char hex key into the active form inputs
        let _ = app.update(Message::UpdateTrustLabelInput(String::from(
            "pending-very-long-hostname.example.com:4433",
        )));
        let _ = app.update(Message::UpdateTrustKeyInput("12".repeat(32)));

        let scene = app.view_settings_drawer().layout_scene(800.0, 600.0);
        let nav = scene
            .boxes
            .iter()
            .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_NAV))
            .expect("missing perigee-drawer-nav in narrow Trust layout");
        let content = scene
            .boxes
            .iter()
            .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_CONTENT))
            .expect("missing perigee-drawer-content in narrow Trust layout");

        assert!(nav.width > 0.0 && nav.height > 0.0);
        assert!(content.width > 0.0 && content.height > 0.0);
        assert!(
            nav.x >= 0.0
                && nav.y >= 0.0
                && nav.x + nav.width <= 800.0
                && nav.y + nav.height <= 600.0,
            "perigee-drawer-nav out of 800x600 bounds: x={} y={} w={} h={}",
            nav.x,
            nav.y,
            nav.width,
            nav.height
        );
        assert!(
            content.x >= 0.0
                && content.y >= 0.0
                && content.x + content.width <= 800.0
                && content.y + content.height <= 600.0,
            "perigee-drawer-content out of 800x600 bounds: x={} y={} w={} h={}",
            content.x,
            content.y,
            content.width,
            content.height
        );

        let content_children: Vec<_> = scene.boxes.iter().filter(|b| b.id > content.id).collect();
        assert!(
            !content_children.is_empty(),
            "perigee-drawer-content should contain child layout boxes"
        );

        for b in &content_children {
            assert!(
                b.x >= content.x - 0.5
                    && b.x + b.width <= content.x + content.width + 0.5
                    && b.x + b.width <= 800.0,
                "child box id={} class={:?} node={:?} overflows perigee-drawer-content horizontally: box=({}, w={}) content=({}, w={})",
                b.id,
                b.class,
                b.node,
                b.x,
                b.width,
                content.x,
                content.width
            );
        }

        let find_content_button = |label_target: &str| {
            content_children
                .iter()
                .copied()
                .find(|b| {
                    matches!(
                        &b.node,
                        cosmic::WidgetNode::Button { label, .. } if label == label_target
                    )
                })
                .unwrap_or_else(|| panic!("missing button {label_target:?} inside content pane"))
        };

        let _known_hosts_btn = find_content_button("Known Hosts");
        let _trusted_clients_btn = find_content_button("Trusted Clients");
        let remove_btn = find_content_button("Remove");
        let _add_btn = find_content_button("Add");
        let _close_btn = find_content_button("Close");

        let text_input_count = content_children
            .iter()
            .filter(|b| matches!(&b.node, cosmic::WidgetNode::TextInput { .. }))
            .count();
        assert_eq!(
            text_input_count, 2,
            "expected both label and key TextInput boxes inside content pane"
        );

        assert!(
            remove_btn.y >= content.y - 0.5
                && remove_btn.y + remove_btn.height <= content.y + content.height + 0.5,
            "Remove button out of perigee-drawer-content vertical bounds: btn=({}, h={}) content=({}, h={})",
            remove_btn.y,
            remove_btn.height,
            content.y,
            content.height
        );

        // Add 7 more entries (8 total) and verify Close and content stay within 600px viewport height
        for idx in 1..=7u8 {
            let _ = app.update(Message::UpdateTrustLabelInput(format!(
                "host-{idx}.example.com:4433"
            )));
            let _ = app.update(Message::UpdateTrustKeyInput(
                format!("{idx:02x}").repeat(32),
            ));
            let _ = app.update(Message::AddTrustedEntry);
        }
        assert_eq!(app.trust_state.known_hosts.len(), 8);

        let long_scene = app.view_settings_drawer().layout_scene(800.0, 600.0);
        let long_content = long_scene
            .boxes
            .iter()
            .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_CONTENT))
            .expect("missing perigee-drawer-content with 8 entries");
        let close_btn = long_scene
            .boxes
            .iter()
            .find(|b| {
                b.id > long_content.id
                    && matches!(
                        &b.node,
                        cosmic::WidgetNode::Button { label, .. } if label == "Close"
                    )
            })
            .expect("missing Close button with 8 entries");

        assert!(
            long_content.y + long_content.height <= 600.0,
            "perigee-drawer-content overflows 600px height with 8 entries: y={} h={}",
            long_content.y,
            long_content.height
        );
        assert!(
            close_btn.y + close_btn.height <= 600.0,
            "Close button pushed off-screen with 8 entries: y={} h={}",
            close_btn.y,
            close_btn.height
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_open_settings_drawer_reloads_trust_state_when_trust_active() {
        let temp_dir = std::env::temp_dir().join(format!(
            "perigee-ui-drawer-trust-reopen-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&temp_dir).expect("failed to create temp trust dir");

        let (mut app, _) = PerigeeApp::new(Core::new());
        app.session_controller.set_config_dir(&temp_dir);

        let _ = app.update(Message::OpenSettingsDrawer);
        let _ = app.update(Message::SelectSettingsSection(SettingsSection::Trust));
        assert!(app.trust_state.known_hosts.is_empty());

        let _ = app.update(Message::CloseSettingsDrawer);

        let external_key_hex = "ef".repeat(32);
        let external_key = perigee_net::node_key_from_hex(&external_key_hex)
            .expect("valid test hex key should parse");
        let store =
            perigee_net::TrustedKeys::load(temp_dir.join(perigee_net::KNOWN_HOSTS_FILE_NAME))
                .expect("known_hosts should load cleanly");
        store
            .pin(external_key, "192.0.2.30:4433")
            .expect("external pin should persist");

        let _ = app.update(Message::OpenSettingsDrawer);
        assert!(app.settings_drawer_open);
        assert!(
            app.trust_state
                .known_hosts
                .iter()
                .any(|entry| entry.label == "192.0.2.30:4433" && entry.key_hex == external_key_hex),
            "reopening settings drawer onto Trust section should reload known_hosts from disk"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_trust_text_max_chars_adapts_below_529px_and_caps_at_32() {
        assert_eq!(trust_text_max_chars(0, 13), 32);
        assert_eq!(trust_text_max_chars(800, 13), 32);
        assert_eq!(trust_text_max_chars(1440, 12), 32);

        for viewport_width in [480u32, 448u32] {
            let inner_width = trust_drawer_content_inner_width(viewport_width);
            for size in [13u16, 12u16, 11u16] {
                let count = trust_text_max_chars(viewport_width, size);
                assert!(
                    (1..TRUST_TEXT_MAX_CHARS).contains(&count),
                    "expected wrapped char limit at {viewport_width}px size {size} to be in 1..32, got {count}"
                );
                assert!(
                    (count as f32) * f32::from(size) * 0.56 <= inner_width,
                    "expected {count} chars at size {size} to fit inner_width={inner_width} at {viewport_width}px"
                );
            }
        }
    }

    #[test]
    fn test_settings_trust_wrapped_text_fits_below_529px_viewport() {
        let temp_dir = std::env::temp_dir().join(format!(
            "perigee-ui-drawer-trust-below-529-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&temp_dir).expect("failed to create temp trust dir");

        let (mut app, _) = PerigeeApp::new(Core::new());
        app.session_controller.set_config_dir(&temp_dir);

        let _ = app.update(Message::OpenSettingsDrawer);
        let _ = app.update(Message::SelectSettingsSection(SettingsSection::Trust));
        let _ = app.update(Message::UpdateTrustLabelInput(String::from(
            "workstation-very-long-hostname.example.com:4433",
        )));
        let _ = app.update(Message::UpdateTrustKeyInput("ef".repeat(32)));
        let _ = app.update(Message::AddTrustedEntry);

        let long_feedback =
            String::from("Trust store updated for workstation-very-long-hostname.example.com:4433");
        app.trust_state.status_message = Some(long_feedback.clone());
        app.trust_state.error_message = Some(long_feedback);

        for width in [480u32, 448u32] {
            let _ = app.update(Message::WindowResized(width, 600));
            let scene = app.view_settings_drawer().layout_scene(width as f32, 600.0);

            let content = scene
                .boxes
                .iter()
                .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_CONTENT))
                .expect("missing perigee-drawer-content in narrow Trust layout");

            let content_children: Vec<_> =
                scene.boxes.iter().filter(|b| b.id > content.id).collect();
            assert!(
                !content_children.is_empty(),
                "expected child boxes inside perigee-drawer-content at {width}x600"
            );
            assert!(
                content_children.iter().any(|b| matches!(
                    &b.node,
                    cosmic::WidgetNode::Button { label, .. } if label == "Refresh"
                )),
                "missing Refresh button box inside perigee-drawer-content at {width}x600"
            );

            let inner_left = content.x + 14.0;
            let inner_right = content.x + content.width - 14.0;
            for b in content_children {
                assert!(
                    b.x >= inner_left - 0.5
                        && b.x + b.width <= inner_right + 0.5
                        && b.x + b.width <= width as f32,
                    "box id={} node={:?} overflows perigee-drawer-content inner bounds at {width}x600: box=({}, w={}) inner=[{}, {}]",
                    b.id,
                    b.node,
                    b.x,
                    b.width,
                    inner_left,
                    inner_right
                );
            }

            let (scroll_idx, scroll_box) = scene
                .boxes
                .iter()
                .enumerate()
                .find(|(_, b)| {
                    b.id > content.id && matches!(b.node, cosmic::WidgetNode::Scrollable { .. })
                })
                .unwrap_or_else(|| {
                    panic!(
                        "missing WidgetNode::Scrollable inside perigee-drawer-content at {width}x600"
                    )
                });
            assert!(
                scroll_box.width > 0.0 && scroll_box.height > 0.0,
                "expected non-empty WidgetNode::Scrollable bounds at {width}x600, got ({}, {})",
                scroll_box.width,
                scroll_box.height
            );
            let scroll_end = scroll_idx + cosmic::widget_subtree_count(&scroll_box.node);
            assert!(
                scene.boxes[(scroll_idx + 1)..scroll_end]
                    .iter()
                    .any(|b| matches!(b.node, cosmic::WidgetNode::Text { .. })),
                "expected WidgetNode::Text inside scrollable subtree at {width}x600"
            );

            let (close_idx, close_box) = scene
                .boxes
                .iter()
                .enumerate()
                .find(|(_, b)| {
                    b.id > content.id
                        && matches!(&b.node, cosmic::WidgetNode::Button { label, .. } if label == "Close")
                })
                .unwrap_or_else(|| {
                    panic!("missing Close button inside perigee-drawer-content at {width}x600")
                });
            assert!(
                close_idx >= scroll_end && close_box.id > scroll_box.id,
                "expected Close button strictly after scrollable subtree at {width}x600: close_idx={close_idx} scroll_end={scroll_end} close_id={} scroll_id={}",
                close_box.id,
                scroll_box.id
            );
            assert!(
                close_box.y >= scroll_box.y + scroll_box.height - 0.5,
                "expected Close button below scrollable at {width}x600: close_y={} scroll_bottom={}",
                close_box.y,
                scroll_box.y + scroll_box.height
            );
            assert!(
                close_box.y + close_box.height <= 600.0,
                "expected Close button inside 600px viewport height at {width}x600: close_bottom={}",
                close_box.y + close_box.height
            );
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_trust_identity_header_row_and_stack_breakpoint() {
        let temp_dir = std::env::temp_dir().join(format!(
            "perigee-ui-drawer-trust-breakpoint-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&temp_dir).expect("failed to create temp trust dir");

        let (mut app, _) = PerigeeApp::new(Core::new());
        app.session_controller.set_config_dir(&temp_dir);

        let _ = app.update(Message::OpenSettingsDrawer);
        let _ = app.update(Message::SelectSettingsSection(SettingsSection::Trust));

        for (w, h) in [(490u32, 600u32), (800, 600), (1440, 900)] {
            let _ = app.update(Message::WindowResized(w, h));
            let scene = app.view_settings_drawer().layout_scene(w as f32, h as f32);

            let content = scene
                .boxes
                .iter()
                .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_CONTENT))
                .unwrap_or_else(|| panic!("missing perigee-drawer-content at {w}x{h}"));
            let identity = scene
                .boxes
                .iter()
                .find(|b| {
                    b.id > content.id
                        && matches!(&b.node, cosmic::WidgetNode::Text { content, .. } if content == "Node Identity")
                })
                .unwrap_or_else(|| {
                    panic!("missing Node Identity text box inside content at {w}x{h}")
                });
            let refresh = scene
                .boxes
                .iter()
                .find(|b| {
                    b.id > content.id
                        && matches!(&b.node, cosmic::WidgetNode::Button { label, .. } if label == "Refresh")
                })
                .unwrap_or_else(|| {
                    panic!("missing Refresh button box inside content at {w}x{h}")
                });

            let inner_left = content.x + 14.0;
            let inner_right = content.x + content.width - 14.0;
            for (name, b) in [("Node Identity", identity), ("Refresh", refresh)] {
                assert!(
                    b.x >= inner_left - 0.5
                        && b.x + b.width <= inner_right + 0.5
                        && b.x + b.width <= w as f32,
                    "{name} overflows perigee-drawer-content inner bounds at {w}x{h}: box=({}, w={}) inner=[{}, {}]",
                    b.x,
                    b.width,
                    inner_left,
                    inner_right
                );
            }

            assert!(
                refresh.x >= identity.x + identity.width - 0.5,
                "expected Refresh to the right of Node Identity at {w}x{h}: identity=({}, w={}) refresh.x={}",
                identity.x,
                identity.width,
                refresh.x
            );
            assert!(
                identity.y + identity.height > refresh.y && refresh.y + refresh.height > identity.y,
                "expected Node Identity and Refresh to overlap vertically at {w}x{h}: identity=({}, h={}) refresh=({}, h={})",
                identity.y,
                identity.height,
                refresh.y,
                refresh.height
            );
        }

        for (w, h) in [(489u32, 600u32), (480, 600), (448, 600)] {
            let _ = app.update(Message::WindowResized(w, h));
            let scene = app.view_settings_drawer().layout_scene(w as f32, h as f32);

            let content = scene
                .boxes
                .iter()
                .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_CONTENT))
                .unwrap_or_else(|| panic!("missing perigee-drawer-content at {w}x{h}"));
            let identity = scene
                .boxes
                .iter()
                .find(|b| {
                    b.id > content.id
                        && matches!(&b.node, cosmic::WidgetNode::Text { content, .. } if content == "Node Identity")
                })
                .unwrap_or_else(|| {
                    panic!("missing Node Identity text box inside content at {w}x{h}")
                });
            let refresh = scene
                .boxes
                .iter()
                .find(|b| {
                    b.id > content.id
                        && matches!(&b.node, cosmic::WidgetNode::Button { label, .. } if label == "Refresh")
                })
                .unwrap_or_else(|| {
                    panic!("missing Refresh button box inside content at {w}x{h}")
                });

            let inner_left = content.x + 14.0;
            let inner_right = content.x + content.width - 14.0;
            for (name, b) in [("Node Identity", identity), ("Refresh", refresh)] {
                assert!(
                    b.x >= inner_left - 0.5
                        && b.x + b.width <= inner_right + 0.5
                        && b.x + b.width <= w as f32,
                    "{name} overflows perigee-drawer-content inner bounds at {w}x{h}: box=({}, w={}) inner=[{}, {}]",
                    b.x,
                    b.width,
                    inner_left,
                    inner_right
                );
            }

            assert!(
                refresh.y >= identity.y + identity.height - 0.5,
                "expected Refresh stacked below Node Identity at {w}x{h}: identity=({}, h={}) refresh.y={}",
                identity.y,
                identity.height,
                refresh.y
            );
            assert!(
                (refresh.x - identity.x).abs() <= 0.5,
                "expected Refresh left-aligned with Node Identity at {w}x{h}: identity.x={} refresh.x={}",
                identity.x,
                refresh.x
            );
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_settings_and_help_drawer_headers_fit_inner_width_across_viewports() {
        let temp_dir = std::env::temp_dir().join(format!(
            "perigee-ui-drawer-headers-fit-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&temp_dir).expect("failed to create temp trust dir");

        let (mut app, _) = PerigeeApp::new(Core::new());
        app.session_controller.set_config_dir(&temp_dir);

        let viewports = [(1440u32, 900u32), (800, 600), (480, 600), (448, 600)];
        let settings_sections = [
            SettingsSection::General,
            SettingsSection::Keyboard,
            SettingsSection::ResolutionScaling,
            SettingsSection::Groups,
            SettingsSection::Profiles,
            SettingsSection::Vpn,
            SettingsSection::Trust,
        ];
        let help_sections = [
            HelpSection::Documentation,
            HelpSection::Troubleshooting,
            HelpSection::ReportBug,
            HelpSection::FeatureRequest,
        ];

        for (w, h) in viewports {
            let _ = app.update(Message::WindowResized(w, h));

            for section in settings_sections {
                let _ = app.update(Message::SelectSettingsSection(section));
                let scene = app.view_settings_drawer().layout_scene(w as f32, h as f32);
                let content = scene
                    .boxes
                    .iter()
                    .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_CONTENT))
                    .expect("missing perigee-drawer-content in settings drawer");
                let inner_left = content.x + 14.0;
                let inner_right = content.x + content.width - 14.0;
                for b in scene.boxes.iter().filter(|b| b.id > content.id) {
                    assert!(
                        b.x >= inner_left - 0.5
                            && b.x + b.width <= inner_right + 0.5
                            && b.x + b.width <= w as f32,
                        "settings section {:?} box id={} node={:?} overflows inner bounds at {w}x{h}: box=({}, w={}) inner=[{}, {}]",
                        section,
                        b.id,
                        b.node,
                        b.x,
                        b.width,
                        inner_left,
                        inner_right
                    );
                }
            }

            for section in help_sections {
                let _ = app.update(Message::SelectHelpSection(section));
                let scene = app.view_help_drawer().layout_scene(w as f32, h as f32);
                let content = scene
                    .boxes
                    .iter()
                    .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_CONTENT))
                    .expect("missing perigee-drawer-content in help drawer");
                let inner_left = content.x + 14.0;
                let inner_right = content.x + content.width - 14.0;
                for b in scene.boxes.iter().filter(|b| b.id > content.id) {
                    assert!(
                        b.x >= inner_left - 0.5
                            && b.x + b.width <= inner_right + 0.5
                            && b.x + b.width <= w as f32,
                        "help section {:?} box id={} node={:?} overflows inner bounds at {w}x{h}: box=({}, w={}) inner=[{}, {}]",
                        section,
                        b.id,
                        b.node,
                        b.x,
                        b.width,
                        inner_left,
                        inner_right
                    );
                }
            }
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_wrap_prose_lines_preserves_word_boundaries_across_drawer_headers() {
        assert_eq!(
            wrap_prose_lines("Settings: Resolution | Scaling", 29),
            vec!["Settings: Resolution |", "Scaling"]
        );
        assert_eq!(
            wrap_prose_lines("Settings: Resolution | Scaling", 20),
            vec!["Settings: Resolution", "| Scaling"]
        );
        assert_eq!(
            wrap_prose_lines("Settings: Resolution | Scaling", 16),
            vec!["Settings:", "Resolution |", "Scaling"]
        );
        assert_eq!(
            wrap_prose_lines("Settings: General", 16),
            vec!["Settings:", "General"]
        );
        assert_eq!(
            wrap_prose_lines("Settings: Trust & Identity", 20),
            vec!["Settings: Trust &", "Identity"]
        );
        assert_eq!(
            wrap_prose_lines("Settings: Trust & Identity", 16),
            vec!["Settings: Trust", "& Identity"]
        );
        assert_eq!(
            wrap_prose_lines("Help: Troubleshooting", 20),
            vec!["Help:", "Troubleshooting"]
        );
        assert_eq!(
            wrap_prose_lines("Help: Troubleshooting", 16),
            vec!["Help:", "Troubleshooting"]
        );
        assert_eq!(
            wrap_prose_lines("Help: Feature Request", 20),
            vec!["Help: Feature", "Request"]
        );
        assert_eq!(
            wrap_prose_lines("Help: Feature Request", 16),
            vec!["Help: Feature", "Request"]
        );
        assert_eq!(
            wrap_prose_lines("Help: Documentation", 16),
            vec!["Help:", "Documentation"]
        );
        assert_eq!(
            wrap_prose_lines("prefix superlongtoken1234567890 end", 10),
            vec!["prefix", "superlongt", "oken123456", "7890 end"]
        );
        assert_eq!(
            wrap_prose_lines("Line one\n\nLine two", 20),
            vec!["Line one", "", "Line two"]
        );

        let temp_dir = std::env::temp_dir().join(format!(
            "perigee-ui-drawer-prose-wrap-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&temp_dir).expect("failed to create temp trust dir");

        let (mut app, _) = PerigeeApp::new(Core::new());
        app.session_controller.set_config_dir(&temp_dir);

        // 480x600 viewport
        let _ = app.update(Message::WindowResized(480, 600));
        let settings_480: [(SettingsSection, &[&str]); 2] = [
            (
                SettingsSection::ResolutionScaling,
                &["Settings: Resolution", "| Scaling"],
            ),
            (SettingsSection::Trust, &["Settings: Trust &", "Identity"]),
        ];
        for (section, expected_lines) in settings_480 {
            let _ = app.update(Message::SelectSettingsSection(section));
            let labels = app.view_settings_drawer().collect_text();
            assert!(
                labels
                    .windows(expected_lines.len())
                    .any(|w| w == expected_lines),
                "expected adjacent settings header {expected_lines:?} at 480x600 for {section:?} in {labels:?}"
            );
            for line in expected_lines {
                assert_eq!(
                    *line,
                    line.trim(),
                    "header line had leading/trailing whitespace: {line:?}"
                );
            }
        }

        let help_480: [(HelpSection, &[&str]); 2] = [
            (HelpSection::Troubleshooting, &["Help:", "Troubleshooting"]),
            (HelpSection::FeatureRequest, &["Help: Feature", "Request"]),
        ];
        for (section, expected_lines) in help_480 {
            let _ = app.update(Message::SelectHelpSection(section));
            let labels = app.view_help_drawer().collect_text();
            assert!(
                labels
                    .windows(expected_lines.len())
                    .any(|w| w == expected_lines),
                "expected adjacent help header {expected_lines:?} at 480x600 for {section:?} in {labels:?}"
            );
            for line in expected_lines {
                assert_eq!(
                    *line,
                    line.trim(),
                    "header line had leading/trailing whitespace: {line:?}"
                );
            }
        }

        // 448x600 viewport
        let _ = app.update(Message::WindowResized(448, 600));
        let settings_448: [(SettingsSection, &[&str]); 3] = [
            (SettingsSection::General, &["Settings:", "General"]),
            (SettingsSection::Trust, &["Settings: Trust", "& Identity"]),
            (
                SettingsSection::ResolutionScaling,
                &["Settings:", "Resolution |", "Scaling"],
            ),
        ];
        for (section, expected_lines) in settings_448 {
            let _ = app.update(Message::SelectSettingsSection(section));
            let labels = app.view_settings_drawer().collect_text();
            assert!(
                labels
                    .windows(expected_lines.len())
                    .any(|w| w == expected_lines),
                "expected adjacent settings header {expected_lines:?} at 448x600 for {section:?} in {labels:?}"
            );
            for line in expected_lines {
                assert_eq!(
                    *line,
                    line.trim(),
                    "header line had leading/trailing whitespace: {line:?}"
                );
            }
        }

        let help_448: [(HelpSection, &[&str]); 3] = [
            (HelpSection::Troubleshooting, &["Help:", "Troubleshooting"]),
            (HelpSection::Documentation, &["Help:", "Documentation"]),
            (HelpSection::FeatureRequest, &["Help: Feature", "Request"]),
        ];
        for (section, expected_lines) in help_448 {
            let _ = app.update(Message::SelectHelpSection(section));
            let labels = app.view_help_drawer().collect_text();
            assert!(
                labels
                    .windows(expected_lines.len())
                    .any(|w| w == expected_lines),
                "expected adjacent help header {expected_lines:?} at 448x600 for {section:?} in {labels:?}"
            );
            for line in expected_lines {
                assert_eq!(
                    *line,
                    line.trim(),
                    "header line had leading/trailing whitespace: {line:?}"
                );
            }
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_trust_feedback_messages_wrap_on_word_boundaries() {
        let temp_dir = std::env::temp_dir().join(format!(
            "perigee-ui-trust-feedback-wrap-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&temp_dir).expect("failed to create temp trust dir");

        let (mut app, _) = PerigeeApp::new(Core::new());
        app.session_controller.set_config_dir(&temp_dir);

        let _ = app.update(Message::OpenSettingsDrawer);
        let _ = app.update(Message::SelectSettingsSection(SettingsSection::Trust));
        app.trust_state.status_message = Some(String::from(
            "Saved trusted host certificate for workstation.example.com",
        ));
        app.trust_state.error_message = Some(String::from(
            "Failed to parse public key fingerprint for remote peer",
        ));

        let viewports: [(u32, u32, &[&str], &[&str]); 3] = [
            (
                1440,
                900,
                &[
                    "Saved trusted host certificate",
                    "for workstation.example.com",
                ],
                &["Failed to parse public key", "fingerprint for remote peer"],
            ),
            (
                480,
                600,
                &[
                    "Saved trusted host",
                    "certificate for",
                    "workstation.example.com",
                ],
                &["Failed to parse public key", "fingerprint for remote peer"],
            ),
            (
                448,
                600,
                &[
                    "Saved trusted host",
                    "certificate for",
                    "workstation.example.co",
                    "m",
                ],
                &[
                    "Failed to parse public",
                    "key fingerprint for",
                    "remote peer",
                ],
            ),
        ];

        for (width, height, expected_status, expected_error) in viewports {
            let _ = app.update(Message::WindowResized(width, height));

            let labels = app.view_settings_drawer().collect_text();
            assert!(
                labels
                    .windows(expected_status.len())
                    .any(|w| w == expected_status),
                "expected adjacent status lines {expected_status:?} at {width}x{height} in {labels:?}"
            );
            assert!(
                labels
                    .windows(expected_error.len())
                    .any(|w| w == expected_error),
                "expected adjacent error lines {expected_error:?} at {width}x{height} in {labels:?}"
            );

            for line in expected_status.iter().chain(expected_error.iter()) {
                assert_eq!(
                    *line,
                    line.trim(),
                    "feedback line had leading/trailing whitespace at {width}x{height}: {line:?}"
                );
            }

            let scene = app
                .view_settings_drawer()
                .layout_scene(width as f32, height as f32);
            let content = scene
                .boxes
                .iter()
                .find(|b| b.class.as_deref() == Some(cosmic::CLASS_DRAWER_CONTENT))
                .unwrap_or_else(|| panic!("missing perigee-drawer-content at {width}x{height}"));
            let inner_left = content.x + 14.0;
            let inner_right = content.x + content.width - 14.0;

            for expected_line in expected_status.iter().chain(expected_error.iter()) {
                let matching_boxes: Vec<_> = scene
                    .boxes
                    .iter()
                    .filter(|b| {
                        b.id > content.id
                            && matches!(
                                &b.node,
                                cosmic::WidgetNode::Text { content: text, .. }
                                    if text == expected_line
                            )
                    })
                    .collect();
                assert!(
                    !matching_boxes.is_empty(),
                    "missing WidgetNode::Text box for {expected_line:?} inside perigee-drawer-content at {width}x{height}"
                );
                for b in matching_boxes {
                    assert!(
                        b.x >= inner_left - 0.5
                            && b.x + b.width <= inner_right + 0.5
                            && b.x + b.width <= width as f32,
                        "text box {expected_line:?} (id={}) overflows perigee-drawer-content inner bounds at {width}x{height}: box=({}, w={}) inner=[{}, {}]",
                        b.id,
                        b.x,
                        b.width,
                        inner_left,
                        inner_right
                    );
                }
            }
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
