//! `perigee-common`
//!
//! Central domain models, session configuration profiles, and OS/desktop environment
//! detection (Linux Debian/RHEL/SUSE/Arch, COSMIC Desktop, Windows, macOS).

pub mod env;
pub mod models;
pub mod store;

pub use env::*;
pub use models::*;
pub use store::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_runtime_environment_detection() {
        let env = RuntimeEnvironment::detect();
        if cfg!(target_os = "linux") {
            assert!(matches!(
                env.platform,
                PlatformDistribution::LinuxDebian
                    | PlatformDistribution::LinuxRhel
                    | PlatformDistribution::LinuxSuse
                    | PlatformDistribution::LinuxArch
                    | PlatformDistribution::LinuxGeneric
            ));
        }

        assert_eq!(
            RuntimeEnvironment::parse_os_release("ID=cachyos\nID_LIKE=arch"),
            PlatformDistribution::LinuxArch
        );
        assert_eq!(
            RuntimeEnvironment::parse_os_release("ID=pop\nID_LIKE=\"ubuntu debian\""),
            PlatformDistribution::LinuxDebian
        );
        assert_eq!(
            RuntimeEnvironment::parse_os_release("ID=fedora"),
            PlatformDistribution::LinuxRhel
        );
        assert_eq!(
            RuntimeEnvironment::parse_os_release("ID=\"opensuse-tumbleweed\""),
            PlatformDistribution::LinuxSuse
        );
    }

    #[test]
    fn test_profile_serialization_and_credential_redaction() {
        let profile = ConnectionProfile {
            friendly_name: "Dev Workstation".to_string(),
            group_name: "Engineering".to_string(),
            vpn_binding: Some("wg0".to_string()),
            folder_shares: vec!["/tmp/perigee-test".to_string()],
            ..Default::default()
        };

        assert_eq!(profile.name(), "Dev Workstation");
        assert_eq!(profile.group(), "Engineering");

        let json = serde_json::to_string(&profile).expect("Failed to serialize ConnectionProfile");
        let decoded: ConnectionProfile =
            serde_json::from_str(&json).expect("Failed to deserialize ConnectionProfile");
        assert_eq!(profile, decoded);
    }

    #[test]
    fn test_scaling_mode_parse_display_and_serde() {
        assert_eq!(parse_scaling_mode("letterbox"), Ok(ScalingMode::Letterbox));
        assert_eq!(parse_scaling_mode("NATIVE"), Ok(ScalingMode::Native));
        assert_eq!(parse_scaling_mode(" Native "), Ok(ScalingMode::Native));
        assert_eq!(
            "letterbox".parse::<ScalingMode>(),
            Ok(ScalingMode::Letterbox)
        );
        assert_eq!(" Native ".parse::<ScalingMode>(), Ok(ScalingMode::Native));

        let err = parse_scaling_mode("stretch").expect_err("stretch must be rejected");
        assert_eq!(err, ScalingModeParseError("stretch".to_string()));
        assert_eq!(
            err.to_string(),
            "invalid scaling mode 'stretch'; expected 'letterbox' or 'native'"
        );

        assert_eq!(ScalingMode::Letterbox.as_str(), "letterbox");
        assert_eq!(ScalingMode::Native.as_str(), "native");
        assert_eq!(ScalingMode::Letterbox.to_string(), "letterbox");
        assert_eq!(ScalingMode::Native.to_string(), "native");

        let letterbox_json =
            serde_json::to_string(&ScalingMode::Letterbox).expect("serialize letterbox");
        assert_eq!(letterbox_json, "\"letterbox\"");
        let native_json = serde_json::to_string(&ScalingMode::Native).expect("serialize native");
        assert_eq!(native_json, "\"native\"");
        assert_eq!(
            serde_json::from_str::<ScalingMode>(&letterbox_json).expect("deserialize letterbox"),
            ScalingMode::Letterbox
        );
        assert_eq!(
            serde_json::from_str::<ScalingMode>(&native_json).expect("deserialize native"),
            ScalingMode::Native
        );
    }

    #[test]
    fn test_connection_profile_legacy_json_defaults_scaling_mode() {
        let legacy_json = r#"{
            "id": "legacy-profile-1",
            "friendly_name": "Legacy Host",
            "group_name": "Lab",
            "host_address": "192.0.2.10:4433",
            "vpn_binding": null,
            "auto_reconnect": true,
            "admin_session_takeover": false,
            "ask_credentials_on_connect": true,
            "folder_shares": [],
            "enable_speaker_audio": true,
            "enable_mic_passthrough": false
        }"#;

        let mut profile: ConnectionProfile =
            serde_json::from_str(legacy_json).expect("legacy v1 profile JSON must deserialize");
        assert_eq!(profile.host_address, "192.0.2.10:4433");
        assert_eq!(profile.scaling_mode, ScalingMode::Letterbox);

        profile.scaling_mode = ScalingMode::Native;
        let roundtrip_json =
            serde_json::to_string(&profile).expect("serialize profile with native scaling");
        let roundtrip: ConnectionProfile =
            serde_json::from_str(&roundtrip_json).expect("deserialize profile with native scaling");
        assert_eq!(roundtrip.scaling_mode, ScalingMode::Native);
        assert_eq!(roundtrip, profile);
    }
}
