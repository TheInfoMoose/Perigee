//! Domain models for connection profiles.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Viewer resolution scaling mode persisted per [`ConnectionProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScalingMode {
    /// Preserve remote monitor resolution and aspect-fit (letterbox) inside the local viewport.
    #[default]
    Letterbox,
    /// Emit debounced `TopologyMessage::ResizeRequest` updates matching local viewport geometry and DPI.
    Native,
}

/// Error returned when parsing a [`ScalingMode`] from a string fails.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid scaling mode '{0}'; expected 'letterbox' or 'native'")]
pub struct ScalingModeParseError(pub String);

impl ScalingMode {
    /// Returns the canonical lowercase string representation (`"letterbox"` or `"native"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Letterbox => "letterbox",
            Self::Native => "native",
        }
    }
}

impl fmt::Display for ScalingMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ScalingMode {
    type Err = ScalingModeParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_scaling_mode(s)
    }
}

/// Parses a [`ScalingMode`] from a case-insensitive string (`"letterbox"` or `"native"`).
pub fn parse_scaling_mode(raw: &str) -> Result<ScalingMode, ScalingModeParseError> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("letterbox") {
        Ok(ScalingMode::Letterbox)
    } else if trimmed.eq_ignore_ascii_case("native") {
        Ok(ScalingMode::Native)
    } else {
        Err(ScalingModeParseError(trimmed.to_string()))
    }
}

/// Remote Desktop Connection Profile shared across UI, Client, and Server crates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub id: String,
    pub friendly_name: String,
    pub group_name: String,
    pub host_address: String,
    #[serde(default)]
    pub vpn_binding: Option<String>,
    #[serde(default = "default_true")]
    pub auto_reconnect: bool,
    #[serde(default)]
    pub admin_session_takeover: bool,
    #[serde(default = "default_true")]
    pub ask_credentials_on_connect: bool,
    #[serde(default)]
    pub folder_shares: Vec<String>,
    #[serde(default = "default_true")]
    pub enable_speaker_audio: bool,
    #[serde(default)]
    pub enable_mic_passthrough: bool,
    #[serde(default)]
    pub scaling_mode: ScalingMode,
}

fn default_true() -> bool {
    true
}

impl Default for ConnectionProfile {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            friendly_name: String::from("Remote Workstation"),
            group_name: String::from("Group 1"),
            host_address: String::from("127.0.0.1:4433"),
            vpn_binding: None,
            auto_reconnect: true,
            admin_session_takeover: false,
            ask_credentials_on_connect: true,
            folder_shares: Vec::new(),
            enable_speaker_audio: true,
            enable_mic_passthrough: false,
            scaling_mode: ScalingMode::Letterbox,
        }
    }
}

impl ConnectionProfile {
    pub fn name(&self) -> &str {
        &self.friendly_name
    }

    pub fn group(&self) -> &str {
        &self.group_name
    }
}
