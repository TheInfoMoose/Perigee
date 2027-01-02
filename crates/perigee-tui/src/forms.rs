//! Modal form state machines, inline validation, zeroized pairing secrets, and trust management.
//!
//! Uses strictly standard (non-Vim) navigation (`Tab` / `Shift+Tab` / `Up` / `Down` / `Enter` /
//! `Esc`). All pairing secrets are stored in [`ZeroizingSecret`] so they are masked on screen,
//! redacted in [`fmt::Debug`], and zeroized on close or drop.

use std::fmt;
use std::net::{IpAddr, SocketAddr};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use perigee_client::canonical_target;
use perigee_common::{ConnectionProfile, ScalingMode};
use perigee_net::{DEFAULT_PAIRING_PORT, NODE_KEY_LEN, TrustedKey, node_key_from_hex};
use zeroize::Zeroize;

/// One-time pairing secret wrapper that redacts [`fmt::Debug`] and zeroizes memory on [`Drop`].
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ZeroizingSecret {
    secret: String,
}

impl ZeroizingSecret {
    /// Creates a new zeroizing secret from `secret`.
    pub fn new(secret: impl Into<String>) -> Self {
        Self {
            secret: secret.into(),
        }
    }

    /// Returns the raw secret slice for passing directly to the pairing transport.
    pub fn as_str(&self) -> &str {
        &self.secret
    }

    /// Appends a character to the secret.
    pub fn push(&mut self, ch: char) {
        self.secret.push(ch);
    }

    /// Removes and returns the last character from the secret, if any.
    pub fn pop(&mut self) -> Option<char> {
        self.secret.pop()
    }

    /// Returns `true` when the secret is empty.
    pub fn is_empty(&self) -> bool {
        self.secret.is_empty()
    }

    /// Returns the byte length of the secret.
    pub fn len(&self) -> usize {
        self.secret.len()
    }

    /// Returns a masked string of `'*'` characters matching the character count of the secret.
    pub fn masked(&self) -> String {
        "*".repeat(self.secret.chars().count())
    }
}

impl Zeroize for ZeroizingSecret {
    fn zeroize(&mut self) {
        self.secret.zeroize();
    }
}

impl Drop for ZeroizingSecret {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl fmt::Debug for ZeroizingSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZeroizingSecret")
            .field("len", &self.secret.len())
            .field("value", &"<redacted>")
            .finish()
    }
}

/// Active input field inside the Add/Edit connection profile modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileFormField {
    FriendlyName,
    HostAddress,
    GroupName,
    VpnBinding,
    AutoReconnect,
    ScalingMode,
}

impl ProfileFormField {
    fn next(self) -> Self {
        match self {
            Self::FriendlyName => Self::HostAddress,
            Self::HostAddress => Self::GroupName,
            Self::GroupName => Self::VpnBinding,
            Self::VpnBinding => Self::AutoReconnect,
            Self::AutoReconnect => Self::ScalingMode,
            Self::ScalingMode => Self::FriendlyName,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::FriendlyName => Self::ScalingMode,
            Self::HostAddress => Self::FriendlyName,
            Self::GroupName => Self::HostAddress,
            Self::VpnBinding => Self::GroupName,
            Self::AutoReconnect => Self::VpnBinding,
            Self::ScalingMode => Self::AutoReconnect,
        }
    }
}

/// Pairing authentication mode in the host pairing modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairMethod {
    Code,
    OsLogin,
}

impl PairMethod {
    /// Toggles between 6-digit PAKE code and OS-login enrollment modes.
    pub fn toggle(self) -> Self {
        match self {
            Self::Code => Self::OsLogin,
            Self::OsLogin => Self::Code,
        }
    }
}

/// Active input field inside the zero-hex host pairing modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairFormField {
    Method,
    Target,
    PairingPort,
    Code,
    Username,
    Password,
    Label,
}

impl PairFormField {
    fn next(self, method: PairMethod) -> Self {
        match method {
            PairMethod::Code => match self {
                Self::Method => Self::Target,
                Self::Target => Self::PairingPort,
                Self::PairingPort => Self::Code,
                Self::Code => Self::Label,
                Self::Label | Self::Username | Self::Password => Self::Method,
            },
            PairMethod::OsLogin => match self {
                Self::Method => Self::Target,
                Self::Target => Self::PairingPort,
                Self::PairingPort => Self::Username,
                Self::Username => Self::Password,
                Self::Password => Self::Label,
                Self::Label | Self::Code => Self::Method,
            },
        }
    }

    fn prev(self, method: PairMethod) -> Self {
        match method {
            PairMethod::Code => match self {
                Self::Method => Self::Label,
                Self::Target => Self::Method,
                Self::PairingPort => Self::Target,
                Self::Code => Self::PairingPort,
                Self::Label | Self::Username | Self::Password => Self::Code,
            },
            PairMethod::OsLogin => match self {
                Self::Method => Self::Label,
                Self::Target => Self::Method,
                Self::PairingPort => Self::Target,
                Self::Username => Self::PairingPort,
                Self::Password => Self::Username,
                Self::Label | Self::Code => Self::Password,
            },
        }
    }

    fn is_valid_for(self, method: PairMethod) -> bool {
        match method {
            PairMethod::Code => !matches!(self, Self::Username | Self::Password),
            PairMethod::OsLogin => !matches!(self, Self::Code),
        }
    }
}

/// Active focus region inside the `known_hosts` trust manager modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustManagerFocus {
    List,
    PinTarget,
    PinHostKeyHex,
}

impl TrustManagerFocus {
    fn next(self) -> Self {
        match self {
            Self::List => Self::PinTarget,
            Self::PinTarget => Self::PinHostKeyHex,
            Self::PinHostKeyHex => Self::List,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::List => Self::PinHostKeyHex,
            Self::PinTarget => Self::List,
            Self::PinHostKeyHex => Self::PinTarget,
        }
    }
}

/// Active modal dialog overlaid on top of the main TUI layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalState {
    None,
    ProfileForm(ProfileFormState),
    ConfirmDelete {
        profile_id: String,
        friendly_name: String,
        host_address: String,
    },
    PairForm(PairFormState),
    SasConfirm(SasConfirmState),
    TrustManager(TrustManagerState),
}

/// Validated submission emitted when the user submits the 6-digit PAKE pairing form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairCodeSubmission {
    pub target: String,
    pub canonical_target: String,
    pub pairing_port: u16,
    pub code: ZeroizingSecret,
    pub label: String,
}

/// Validated request emitted when the user initiates 2-step OS-login enrollment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsEnrollmentRequest {
    pub target: String,
    pub canonical_target: String,
    pub pairing_port: u16,
    pub username: String,
    pub password: ZeroizingSecret,
    pub label: String,
}

/// State for the 2-step Host SAS confirmation modal shown before transmitting OS credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SasConfirmState {
    pub target: String,
    pub canonical_target: String,
    pub pair_addr: SocketAddr,
    pub username: String,
    pub label: String,
    pub host_key: [u8; NODE_KEY_LEN],
    pub host_sas: String,
    pub error: Option<String>,
}

/// Event emitted by [`ProfileFormState::handle_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProfileFormEvent {
    None,
    Cancel,
    Submit(ConnectionProfile),
}

/// State for the Add/Edit connection profile modal form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileFormState {
    pub is_edit: bool,
    pub active_field: ProfileFormField,
    pub friendly_name: String,
    pub host_address: String,
    pub group_name: String,
    pub vpn_binding: String,
    pub auto_reconnect: bool,
    pub scaling_mode: ScalingMode,
    pub error: Option<String>,
    base: ConnectionProfile,
}

impl ProfileFormState {
    /// Creates an empty Add Connection form backed by a freshly generated profile UUID.
    pub fn new_create() -> Self {
        let base = ConnectionProfile::default();
        let auto_reconnect = base.auto_reconnect;
        let scaling_mode = base.scaling_mode;
        Self {
            is_edit: false,
            active_field: ProfileFormField::FriendlyName,
            friendly_name: String::new(),
            host_address: String::new(),
            group_name: String::new(),
            vpn_binding: String::new(),
            auto_reconnect,
            scaling_mode,
            error: None,
            base,
        }
    }

    /// Creates an Edit Connection form preserving all non-edited fields of `existing`.
    pub fn new_edit(existing: &ConnectionProfile) -> Self {
        Self {
            is_edit: true,
            active_field: ProfileFormField::FriendlyName,
            friendly_name: existing.friendly_name.clone(),
            host_address: existing.host_address.clone(),
            group_name: existing.group_name.clone(),
            vpn_binding: existing.vpn_binding.clone().unwrap_or_default(),
            auto_reconnect: existing.auto_reconnect,
            scaling_mode: existing.scaling_mode,
            error: None,
            base: existing.clone(),
        }
    }

    /// Validates all form inputs and builds the resulting [`ConnectionProfile`].
    pub fn build_profile(&self) -> Result<ConnectionProfile, String> {
        let friendly_name = self.friendly_name.trim();
        if friendly_name.is_empty() {
            return Err(String::from("Friendly name must not be empty."));
        }

        let _canonical = validate_target_syntax(&self.host_address)?;
        let host_address = self.host_address.trim().to_string();

        let group_trimmed = self.group_name.trim();
        let group_name = if group_trimmed.is_empty() {
            String::from("General")
        } else {
            group_trimmed.to_string()
        };

        let vpn_trimmed = self.vpn_binding.trim();
        if vpn_trimmed.chars().any(char::is_whitespace) {
            return Err(String::from("VPN binding must not contain whitespace."));
        }
        let vpn_binding = if vpn_trimmed.is_empty() {
            None
        } else {
            Some(vpn_trimmed.to_string())
        };

        let mut profile = self.base.clone();
        profile.friendly_name = friendly_name.to_string();
        profile.host_address = host_address;
        profile.group_name = group_name;
        profile.vpn_binding = vpn_binding;
        profile.auto_reconnect = self.auto_reconnect;
        profile.scaling_mode = self.scaling_mode;
        Ok(profile)
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> ProfileFormEvent {
        let has_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let has_alt = key.modifiers.contains(KeyModifiers::ALT);
        let no_ctrl_alt = !has_ctrl && !has_alt;

        match key.code {
            KeyCode::Esc => ProfileFormEvent::Cancel,
            KeyCode::Tab | KeyCode::Down => {
                self.active_field = self.active_field.next();
                ProfileFormEvent::None
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.active_field = self.active_field.prev();
                ProfileFormEvent::None
            }
            KeyCode::Enter => match self.build_profile() {
                Ok(profile) => {
                    self.error = None;
                    ProfileFormEvent::Submit(profile)
                }
                Err(err) => {
                    self.error = Some(err);
                    ProfileFormEvent::None
                }
            },
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right
                if self.active_field == ProfileFormField::AutoReconnect && no_ctrl_alt =>
            {
                self.auto_reconnect = !self.auto_reconnect;
                self.error = None;
                ProfileFormEvent::None
            }
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right
                if self.active_field == ProfileFormField::ScalingMode && no_ctrl_alt =>
            {
                self.scaling_mode = match self.scaling_mode {
                    ScalingMode::Letterbox => ScalingMode::Native,
                    ScalingMode::Native => ScalingMode::Letterbox,
                };
                self.error = None;
                ProfileFormEvent::None
            }
            KeyCode::Char('u' | 'U') if has_ctrl && !has_alt => {
                if let Some(buf) = self.active_text_mut() {
                    buf.clear();
                    self.error = None;
                }
                ProfileFormEvent::None
            }
            KeyCode::Backspace => {
                if let Some(buf) = self.active_text_mut() {
                    buf.pop();
                    self.error = None;
                }
                ProfileFormEvent::None
            }
            KeyCode::Char(ch) if no_ctrl_alt => {
                if let Some(buf) = self.active_text_mut() {
                    buf.push(ch);
                    self.error = None;
                }
                ProfileFormEvent::None
            }
            _ => ProfileFormEvent::None,
        }
    }

    fn active_text_mut(&mut self) -> Option<&mut String> {
        match self.active_field {
            ProfileFormField::FriendlyName => Some(&mut self.friendly_name),
            ProfileFormField::HostAddress => Some(&mut self.host_address),
            ProfileFormField::GroupName => Some(&mut self.group_name),
            ProfileFormField::VpnBinding => Some(&mut self.vpn_binding),
            ProfileFormField::AutoReconnect | ProfileFormField::ScalingMode => None,
        }
    }
}

/// Event emitted by [`PairFormState::handle_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PairFormEvent {
    None,
    Cancel,
    SubmitCode(PairCodeSubmission),
    SubmitOsLogin(OsEnrollmentRequest),
}

/// Validated submission built by [`PairFormState::validate_and_build`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairFormSubmission {
    Code(PairCodeSubmission),
    OsLogin(OsEnrollmentRequest),
}

/// State for the zero-hex host pairing modal form (6-digit PAKE code or OS-login enrollment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairFormState {
    pub method: PairMethod,
    pub active_field: PairFormField,
    pub target: String,
    pub pairing_port: String,
    pub code: ZeroizingSecret,
    pub username: String,
    pub password: ZeroizingSecret,
    pub label: String,
    pub error: Option<String>,
}

impl PairFormState {
    /// Creates a pairing form optionally pre-filled with the selected profile's host address.
    pub fn for_profile(profile: Option<&ConnectionProfile>) -> Self {
        Self {
            method: PairMethod::Code,
            active_field: PairFormField::Method,
            target: profile
                .map(|item| item.host_address.clone())
                .unwrap_or_default(),
            pairing_port: DEFAULT_PAIRING_PORT.to_string(),
            code: ZeroizingSecret::default(),
            username: String::new(),
            password: ZeroizingSecret::default(),
            label: String::from("perigee-tui"),
            error: None,
        }
    }

    /// Toggles between [`PairMethod::Code`] and [`PairMethod::OsLogin`], keeping `active_field`
    /// valid for the newly selected mode.
    pub fn toggle_method(&mut self) {
        self.method = self.method.toggle();
        if !self.active_field.is_valid_for(self.method) {
            self.active_field = PairFormField::Method;
        }
        self.error = None;
    }

    /// Returns a masked representation (`'*'` per character) of the entered OS password.
    pub fn password_masked(&self) -> String {
        self.password.masked()
    }

    /// Validates all pairing inputs for the active [`PairMethod`] and builds a submission.
    pub fn validate_and_build(&self) -> Result<PairFormSubmission, String> {
        let canonical = validate_target_syntax(&self.target)?;
        let target = self.target.trim().to_string();

        let pairing_port: u16 = self
            .pairing_port
            .trim()
            .parse()
            .map_err(|_| String::from("Pairing port must be a number between 1 and 65535."))?;
        if pairing_port == 0 {
            return Err(String::from("Pairing port must be between 1 and 65535."));
        }

        let label = self.label.trim();
        if label.is_empty() {
            return Err(String::from("Client label must not be empty."));
        }
        if label.chars().any(char::is_whitespace) {
            return Err(String::from("Client label must not contain whitespace."));
        }

        match self.method {
            PairMethod::Code => {
                let normalized_digits: String = self
                    .code
                    .as_str()
                    .chars()
                    .filter(|ch| !ch.is_ascii_whitespace() && *ch != '-')
                    .collect();
                if normalized_digits.len() != 6
                    || !normalized_digits.chars().all(|ch| ch.is_ascii_digit())
                {
                    return Err(String::from(
                        "Pairing code must be exactly 6 digits (e.g. 123-456).",
                    ));
                }
                Ok(PairFormSubmission::Code(PairCodeSubmission {
                    target,
                    canonical_target: canonical,
                    pairing_port,
                    code: self.code.clone(),
                    label: label.to_string(),
                }))
            }
            PairMethod::OsLogin => {
                let username = self.username.trim();
                if username.is_empty() {
                    return Err(String::from("OS username must not be empty."));
                }
                if username.len() > 256
                    || username.chars().any(|ch| matches!(ch, '\0' | '\n' | '\r'))
                {
                    return Err(String::from("OS username contains invalid characters."));
                }
                let password = self.password.as_str();
                if password.is_empty() {
                    return Err(String::from("OS password must not be empty."));
                }
                if password.len() > 1024
                    || password.chars().any(|ch| matches!(ch, '\0' | '\n' | '\r'))
                {
                    return Err(String::from("OS password contains invalid characters."));
                }
                Ok(PairFormSubmission::OsLogin(OsEnrollmentRequest {
                    target,
                    canonical_target: canonical,
                    pairing_port,
                    username: username.to_string(),
                    password: self.password.clone(),
                    label: label.to_string(),
                }))
            }
        }
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> PairFormEvent {
        let has_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let has_alt = key.modifiers.contains(KeyModifiers::ALT);
        let no_ctrl_alt = !has_ctrl && !has_alt;

        match key.code {
            KeyCode::Esc => PairFormEvent::Cancel,
            KeyCode::Tab | KeyCode::Down => {
                self.active_field = self.active_field.next(self.method);
                PairFormEvent::None
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.active_field = self.active_field.prev(self.method);
                PairFormEvent::None
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
                if self.active_field == PairFormField::Method && no_ctrl_alt =>
            {
                self.toggle_method();
                PairFormEvent::None
            }
            KeyCode::Enter => match self.validate_and_build() {
                Ok(PairFormSubmission::Code(submission)) => {
                    self.error = None;
                    PairFormEvent::SubmitCode(submission)
                }
                Ok(PairFormSubmission::OsLogin(request)) => {
                    self.error = None;
                    PairFormEvent::SubmitOsLogin(request)
                }
                Err(err) => {
                    self.error = Some(err);
                    PairFormEvent::None
                }
            },
            KeyCode::Char('u' | 'U') if has_ctrl && !has_alt => {
                match self.active_field {
                    PairFormField::Method => {}
                    PairFormField::Target => self.target.clear(),
                    PairFormField::PairingPort => self.pairing_port.clear(),
                    PairFormField::Code => self.code.zeroize(),
                    PairFormField::Username => self.username.clear(),
                    PairFormField::Password => self.password.zeroize(),
                    PairFormField::Label => self.label.clear(),
                }
                self.error = None;
                PairFormEvent::None
            }
            KeyCode::Backspace => {
                match self.active_field {
                    PairFormField::Method => {}
                    PairFormField::Target => {
                        self.target.pop();
                    }
                    PairFormField::PairingPort => {
                        self.pairing_port.pop();
                    }
                    PairFormField::Code => {
                        self.code.pop();
                    }
                    PairFormField::Username => {
                        self.username.pop();
                    }
                    PairFormField::Password => {
                        self.password.pop();
                    }
                    PairFormField::Label => {
                        self.label.pop();
                    }
                }
                self.error = None;
                PairFormEvent::None
            }
            KeyCode::Char(ch) if no_ctrl_alt => {
                match self.active_field {
                    PairFormField::Method => {}
                    PairFormField::Target => self.target.push(ch),
                    PairFormField::PairingPort => self.pairing_port.push(ch),
                    PairFormField::Code => self.code.push(ch),
                    PairFormField::Username => self.username.push(ch),
                    PairFormField::Password => self.password.push(ch),
                    PairFormField::Label => self.label.push(ch),
                }
                self.error = None;
                PairFormEvent::None
            }
            _ => PairFormEvent::None,
        }
    }
}

/// Event emitted by [`TrustManagerState::handle_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TrustManagerEvent {
    None,
    Close,
    AddPin {
        canonical_label: String,
        host_key: [u8; NODE_KEY_LEN],
    },
    RemoveSelected {
        label: String,
    },
}

/// State for the `known_hosts` trust pinning & removal modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustManagerState {
    pub focus: TrustManagerFocus,
    pub entries: Vec<TrustedKey>,
    pub selected_index: usize,
    pub pin_target: String,
    pub pin_host_key_hex: String,
    pub error: Option<String>,
}

impl TrustManagerState {
    /// Creates a trust manager modal populated with `entries`.
    pub fn from_entries(entries: Vec<TrustedKey>) -> Self {
        Self {
            focus: TrustManagerFocus::List,
            entries,
            selected_index: 0,
            pin_target: String::new(),
            pin_host_key_hex: String::new(),
            error: None,
        }
    }

    /// Replaces the displayed entries and clamps `selected_index` within bounds.
    pub fn refresh_entries(&mut self, entries: Vec<TrustedKey>) {
        self.entries = entries;
        if self.entries.is_empty() {
            self.selected_index = 0;
        } else if self.selected_index >= self.entries.len() {
            self.selected_index = self.entries.len() - 1;
        }
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> TrustManagerEvent {
        let has_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let has_alt = key.modifiers.contains(KeyModifiers::ALT);
        let no_ctrl_alt = !has_ctrl && !has_alt;

        match key.code {
            KeyCode::Esc => return TrustManagerEvent::Close,
            KeyCode::Tab => {
                self.focus = self.focus.next();
                return TrustManagerEvent::None;
            }
            KeyCode::BackTab => {
                self.focus = self.focus.prev();
                return TrustManagerEvent::None;
            }
            _ => {}
        }

        match self.focus {
            TrustManagerFocus::List => match key.code {
                KeyCode::Up => {
                    self.selected_index = self.selected_index.saturating_sub(1);
                    TrustManagerEvent::None
                }
                KeyCode::Down => {
                    if !self.entries.is_empty() {
                        self.selected_index = (self.selected_index + 1).min(self.entries.len() - 1);
                    }
                    TrustManagerEvent::None
                }
                KeyCode::Home => {
                    self.selected_index = 0;
                    TrustManagerEvent::None
                }
                KeyCode::End => {
                    self.selected_index = self.entries.len().saturating_sub(1);
                    TrustManagerEvent::None
                }
                KeyCode::Delete | KeyCode::Backspace => self.remove_selected_event(),
                KeyCode::Char('d' | 'D') if no_ctrl_alt => self.remove_selected_event(),
                KeyCode::Char('a' | 'A' | 'n' | 'N') if no_ctrl_alt => {
                    self.focus = TrustManagerFocus::PinTarget;
                    self.error = None;
                    TrustManagerEvent::None
                }
                _ => TrustManagerEvent::None,
            },
            TrustManagerFocus::PinTarget | TrustManagerFocus::PinHostKeyHex => match key.code {
                KeyCode::Up => {
                    self.focus = self.focus.prev();
                    TrustManagerEvent::None
                }
                KeyCode::Down => {
                    self.focus = self.focus.next();
                    TrustManagerEvent::None
                }
                KeyCode::Enter => {
                    let canonical_label = match validate_target_syntax(&self.pin_target) {
                        Ok(label) => label,
                        Err(err) => {
                            self.error = Some(err);
                            return TrustManagerEvent::None;
                        }
                    };
                    let host_key = match node_key_from_hex(&self.pin_host_key_hex) {
                        Ok(key) => key,
                        Err(err) => {
                            self.error = Some(format!("Invalid host key hex: {err}"));
                            return TrustManagerEvent::None;
                        }
                    };
                    self.error = None;
                    TrustManagerEvent::AddPin {
                        canonical_label,
                        host_key,
                    }
                }
                KeyCode::Char('u' | 'U') if has_ctrl && !has_alt => {
                    match self.focus {
                        TrustManagerFocus::PinTarget => self.pin_target.clear(),
                        TrustManagerFocus::PinHostKeyHex => self.pin_host_key_hex.clear(),
                        TrustManagerFocus::List => {}
                    }
                    self.error = None;
                    TrustManagerEvent::None
                }
                KeyCode::Backspace => {
                    match self.focus {
                        TrustManagerFocus::PinTarget => {
                            self.pin_target.pop();
                        }
                        TrustManagerFocus::PinHostKeyHex => {
                            self.pin_host_key_hex.pop();
                        }
                        TrustManagerFocus::List => {}
                    }
                    self.error = None;
                    TrustManagerEvent::None
                }
                KeyCode::Char(ch) if no_ctrl_alt => {
                    match self.focus {
                        TrustManagerFocus::PinTarget => self.pin_target.push(ch),
                        TrustManagerFocus::PinHostKeyHex => self.pin_host_key_hex.push(ch),
                        TrustManagerFocus::List => {}
                    }
                    self.error = None;
                    TrustManagerEvent::None
                }
                _ => TrustManagerEvent::None,
            },
        }
    }

    fn remove_selected_event(&mut self) -> TrustManagerEvent {
        if let Some(entry) = self.entries.get(self.selected_index) {
            self.error = None;
            TrustManagerEvent::RemoveSelected {
                label: entry.label.clone(),
            }
        } else {
            self.error = Some(String::from("No known host entry selected."));
            TrustManagerEvent::None
        }
    }
}

/// Validates host/port target syntax and returns the canonical `known_hosts` target label.
pub(crate) fn validate_target_syntax(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(String::from("Host address must not be empty."));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(String::from("Host address must not contain whitespace."));
    }

    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        if addr.port() == 0 {
            return Err(String::from("Port must be between 1 and 65535."));
        }
    } else if trimmed.parse::<IpAddr>().is_ok() {
        // Bare IPv4 or IPv6 literal; default port 4433 will be applied by canonical_target.
    } else if trimmed.starts_with('[') {
        return Err(String::from(
            "Invalid bracketed IPv6 address; use [ipv6]:port.",
        ));
    } else if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if host.is_empty() || host.contains(':') {
            return Err(String::from("Invalid host address syntax."));
        }
        let port: u16 = port_str
            .parse()
            .map_err(|_| String::from("Port must be a number between 1 and 65535."))?;
        if port == 0 {
            return Err(String::from("Port must be between 1 and 65535."));
        }
    }

    canonical_target(trimmed).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn test_profile_form_toggles_and_persists_scaling_mode() {
        let mut form = ProfileFormState::new_create();
        assert_eq!(form.scaling_mode, ScalingMode::Letterbox);
        assert_eq!(form.active_field, ProfileFormField::FriendlyName);

        form.friendly_name = String::from("Native Lab");
        form.host_address = String::from("192.0.2.30:4433");

        // Tab through fields 1..=5 to reach ScalingMode (6th field after AutoReconnect).
        for _ in 0..5 {
            assert_eq!(form.handle_key(press(KeyCode::Tab)), ProfileFormEvent::None);
        }
        assert_eq!(form.active_field, ProfileFormField::ScalingMode);

        // Space toggles Letterbox -> Native.
        assert_eq!(
            form.handle_key(press(KeyCode::Char(' '))),
            ProfileFormEvent::None
        );
        assert_eq!(form.scaling_mode, ScalingMode::Native);

        // Left/Right also toggle ScalingMode cleanly.
        assert_eq!(
            form.handle_key(press(KeyCode::Right)),
            ProfileFormEvent::None
        );
        assert_eq!(form.scaling_mode, ScalingMode::Letterbox);
        assert_eq!(
            form.handle_key(press(KeyCode::Left)),
            ProfileFormEvent::None
        );
        assert_eq!(form.scaling_mode, ScalingMode::Native);

        let profile = form
            .build_profile()
            .expect("valid profile should build with Native scaling");
        assert_eq!(profile.host_address, "192.0.2.30:4433");
        assert_eq!(profile.scaling_mode, ScalingMode::Native);

        let edit_form = ProfileFormState::new_edit(&profile);
        assert_eq!(edit_form.scaling_mode, ScalingMode::Native);
    }
}
