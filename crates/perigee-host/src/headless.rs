//! Read-only Linux kernel/DRM/`vkms` probe and configfs virtual display provisioning
//! for headless operation.
//!
//! Inspects sysfs and configfs paths without requiring root privileges or mutating
//! kernel state, and provides path-injectable Linux `vkms` configfs virtual display
//! creation and teardown for Linux >= 6.12 headless hosts.

use std::fmt::Write;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// Default `vkms` configfs virtual display device name.
pub const DEFAULT_VKMS_DEVICE_NAME: &str = "perigee0";
/// Default virtual display width in pixels.
pub const DEFAULT_VIRTUAL_DISPLAY_WIDTH: u32 = 1920;
/// Default virtual display height in pixels.
pub const DEFAULT_VIRTUAL_DISPLAY_HEIGHT: u32 = 1080;
/// Default virtual display refresh rate in Hz.
pub const DEFAULT_VIRTUAL_DISPLAY_REFRESH_HZ: u32 = 60;

/// Configuration for provisioning a Linux `vkms` configfs virtual display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDisplayConfig {
    /// Device directory name under `/sys/kernel/config/vkms` (ASCII `[A-Za-z0-9_-]`, 1..=32 chars).
    pub device_name: String,
    /// Target virtual display width in pixels (`320..=7680`).
    pub width: u32,
    /// Target virtual display height in pixels (`240..=4320`).
    pub height: u32,
    /// Target virtual display refresh rate in Hz (`30..=240`).
    pub refresh_rate_hz: u32,
}

impl Default for VirtualDisplayConfig {
    fn default() -> Self {
        Self {
            device_name: DEFAULT_VKMS_DEVICE_NAME.to_string(),
            width: DEFAULT_VIRTUAL_DISPLAY_WIDTH,
            height: DEFAULT_VIRTUAL_DISPLAY_HEIGHT,
            refresh_rate_hz: DEFAULT_VIRTUAL_DISPLAY_REFRESH_HZ,
        }
    }
}

/// Handle describing a provisioned Linux `vkms` configfs virtual display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDisplayHandle {
    /// Provisioned `vkms` configfs device name.
    pub device_name: String,
    /// Full path to the created `<configfs_vkms_root>/<device_name>` directory.
    pub device_dir: PathBuf,
    /// Configured virtual display width in pixels.
    pub width: u32,
    /// Configured virtual display height in pixels.
    pub height: u32,
    /// Configured virtual display refresh rate in Hz.
    pub refresh_rate_hz: u32,
}

fn validate_vkms_device_name(device_name: &str) -> Result<()> {
    if device_name.is_empty() || device_name.len() > 32 {
        bail!(
            "invalid vkms device name '{device_name}': length must be between 1 and 32 characters"
        );
    }
    if !device_name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        bail!(
            "invalid vkms device name '{device_name}': only ASCII [A-Za-z0-9_-] characters are allowed"
        );
    }
    Ok(())
}

/// Validates a [`VirtualDisplayConfig`] before provisioning a `vkms` virtual display.
pub fn validate_virtual_display_config(config: &VirtualDisplayConfig) -> Result<()> {
    validate_vkms_device_name(&config.device_name)?;
    if !(320..=7680).contains(&config.width) {
        bail!(
            "invalid virtual display width {}: expected 320..=7680",
            config.width
        );
    }
    if !(240..=4320).contains(&config.height) {
        bail!(
            "invalid virtual display height {}: expected 240..=4320",
            config.height
        );
    }
    if !(30..=240).contains(&config.refresh_rate_hz) {
        bail!(
            "invalid virtual display refresh rate {} Hz: expected 30..=240",
            config.refresh_rate_hz
        );
    }
    Ok(())
}

fn annotate_vkms_io_error(err: std::io::Error, action: &str, path: &Path) -> anyhow::Error {
    if err.kind() == ErrorKind::PermissionDenied {
        anyhow::Error::new(err).context(format!(
            "permission denied while {action} at {} (try running with sudo or root privileges)",
            path.display()
        ))
    } else {
        anyhow::Error::new(err).context(format!("failed while {action} at {}", path.display()))
    }
}

fn is_best_effort_configfs_err(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::NotFound | ErrorKind::PermissionDenied | ErrorKind::InvalidInput
    )
}

fn remove_file_best_effort(path: &Path) {
    if let Err(err) = fs::remove_file(path)
        && !is_best_effort_configfs_err(&err)
    {
        let _ = err;
    }
}

fn remove_dir_best_effort(path: &Path) {
    if let Err(err) = fs::remove_dir(path)
        && !is_best_effort_configfs_err(&err)
    {
        let _ = err;
    }
}

fn remove_unlink_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(annotate_vkms_io_error(err, "unlinking vkms symlink", path)),
    }
}

fn remove_item_group_if_exists(path: &Path) -> Result<()> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(annotate_vkms_io_error(
            err,
            "removing vkms configfs item group",
            path,
        )),
    }
}

fn cleanup_vkms_device_dir(device_dir: &Path, require_device_dir_removed: bool) -> Result<()> {
    let enabled_path = device_dir.join("enabled");
    if enabled_path.exists() {
        let _ = fs::write(&enabled_path, "0\n");
    }

    let connector0 = device_dir.join("connectors").join("connector0");
    let encoder0 = device_dir.join("encoders").join("encoder0");
    let crtc0 = device_dir.join("crtcs").join("crtc0");
    let plane0 = device_dir.join("planes").join("plane0");

    let connector_link = connector0.join("possible_encoders").join("encoder0");
    let encoder_link = encoder0.join("possible_crtcs").join("crtc0");
    let plane_link = plane0.join("possible_crtcs").join("crtc0");

    if require_device_dir_removed {
        remove_unlink_if_exists(&connector_link)?;
        remove_unlink_if_exists(&encoder_link)?;
        remove_unlink_if_exists(&plane_link)?;
    } else {
        let _ = remove_unlink_if_exists(&connector_link);
        let _ = remove_unlink_if_exists(&encoder_link);
        let _ = remove_unlink_if_exists(&plane_link);
    }

    // Kernel-owned default groups and attribute files inside user-created item groups:
    // on real Linux configfs, removing these returns EPERM/EACCES/EINVAL (ignored);
    // in synthetic tempdirs, removing them empties the parent item groups cleanly.
    remove_dir_best_effort(&connector0.join("possible_encoders"));
    remove_dir_best_effort(&encoder0.join("possible_crtcs"));
    remove_dir_best_effort(&plane0.join("possible_crtcs"));
    remove_file_best_effort(&plane0.join("type"));

    if require_device_dir_removed {
        remove_item_group_if_exists(&connector0)?;
        remove_item_group_if_exists(&encoder0)?;
        remove_item_group_if_exists(&crtc0)?;
        remove_item_group_if_exists(&plane0)?;
    } else {
        let _ = remove_item_group_if_exists(&connector0);
        let _ = remove_item_group_if_exists(&encoder0);
        let _ = remove_item_group_if_exists(&crtc0);
        let _ = remove_item_group_if_exists(&plane0);
    }

    // Top-level kernel-owned default groups and `enabled` attribute file.
    remove_dir_best_effort(&device_dir.join("connectors"));
    remove_dir_best_effort(&device_dir.join("encoders"));
    remove_dir_best_effort(&device_dir.join("crtcs"));
    remove_dir_best_effort(&device_dir.join("planes"));
    remove_file_best_effort(&enabled_path);

    match fs::remove_dir(device_dir) {
        Ok(()) => Ok(()),
        Err(err) if !require_device_dir_removed && err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(annotate_vkms_io_error(
            err,
            "removing vkms device directory",
            device_dir,
        )),
    }
}

fn provision_vkms_device_at_with_hook<F>(
    configfs_vkms_root: &Path,
    config: &VirtualDisplayConfig,
    before_enable: F,
) -> Result<VirtualDisplayHandle>
where
    F: FnOnce(&Path) -> Result<()>,
{
    validate_virtual_display_config(config)?;

    if !configfs_vkms_root.exists() {
        bail!(
            "vkms configfs root does not exist: {}",
            configfs_vkms_root.display()
        );
    }
    if !configfs_vkms_root.is_dir() {
        bail!(
            "vkms configfs root is not a directory: {}",
            configfs_vkms_root.display()
        );
    }

    let device_dir = configfs_vkms_root.join(&config.device_name);
    if device_dir.exists() || device_dir.symlink_metadata().is_ok() {
        bail!(
            "vkms virtual display '{}' already exists at {}",
            config.device_name,
            device_dir.display()
        );
    }

    fs::create_dir(&device_dir).map_err(|err| {
        annotate_vkms_io_error(err, "creating vkms device directory", &device_dir)
    })?;

    let populate_result = (|| -> Result<()> {
        let plane0 = device_dir.join("planes").join("plane0");
        fs::create_dir_all(&plane0)
            .map_err(|err| annotate_vkms_io_error(err, "creating vkms primary plane", &plane0))?;
        let plane_type = plane0.join("type");
        fs::write(&plane_type, "1\n")
            .map_err(|err| annotate_vkms_io_error(err, "writing vkms plane type", &plane_type))?;

        let crtc0 = device_dir.join("crtcs").join("crtc0");
        fs::create_dir_all(&crtc0)
            .map_err(|err| annotate_vkms_io_error(err, "creating vkms CRTC", &crtc0))?;

        let encoder0 = device_dir.join("encoders").join("encoder0");
        fs::create_dir_all(&encoder0)
            .map_err(|err| annotate_vkms_io_error(err, "creating vkms encoder", &encoder0))?;

        let connector0 = device_dir.join("connectors").join("connector0");
        fs::create_dir_all(&connector0)
            .map_err(|err| annotate_vkms_io_error(err, "creating vkms connector", &connector0))?;

        let plane_possible_crtcs = plane0.join("possible_crtcs");
        let encoder_possible_crtcs = encoder0.join("possible_crtcs");
        let connector_possible_encoders = connector0.join("possible_encoders");

        fs::create_dir_all(&plane_possible_crtcs).map_err(|err| {
            annotate_vkms_io_error(err, "ensuring plane possible_crtcs", &plane_possible_crtcs)
        })?;
        fs::create_dir_all(&encoder_possible_crtcs).map_err(|err| {
            annotate_vkms_io_error(
                err,
                "ensuring encoder possible_crtcs",
                &encoder_possible_crtcs,
            )
        })?;
        fs::create_dir_all(&connector_possible_encoders).map_err(|err| {
            annotate_vkms_io_error(
                err,
                "ensuring connector possible_encoders",
                &connector_possible_encoders,
            )
        })?;

        #[cfg(unix)]
        {
            let plane_link = plane_possible_crtcs.join("crtc0");
            std::os::unix::fs::symlink(&crtc0, &plane_link).map_err(|err| {
                annotate_vkms_io_error(err, "linking vkms plane to CRTC", &plane_link)
            })?;

            let encoder_link = encoder_possible_crtcs.join("crtc0");
            std::os::unix::fs::symlink(&crtc0, &encoder_link).map_err(|err| {
                annotate_vkms_io_error(err, "linking vkms encoder to CRTC", &encoder_link)
            })?;

            let connector_link = connector_possible_encoders.join("encoder0");
            std::os::unix::fs::symlink(&encoder0, &connector_link).map_err(|err| {
                annotate_vkms_io_error(err, "linking vkms connector to encoder", &connector_link)
            })?;
        }

        before_enable(&device_dir)?;

        let enabled_path = device_dir.join("enabled");
        fs::write(&enabled_path, "1\n")
            .map_err(|err| annotate_vkms_io_error(err, "enabling vkms device", &enabled_path))?;

        Ok(())
    })();

    if let Err(err) = populate_result {
        let _ = cleanup_vkms_device_dir(&device_dir, false);
        return Err(err);
    }

    Ok(VirtualDisplayHandle {
        device_name: config.device_name.clone(),
        device_dir,
        width: config.width,
        height: config.height,
        refresh_rate_hz: config.refresh_rate_hz,
    })
}

/// Provisions a Linux >= 6.12 `vkms` configfs virtual display under `configfs_vkms_root`.
///
/// Rolls back any partially created hierarchy if an intermediate step fails, while never
/// deleting a pre-existing `<configfs_vkms_root>/<device_name>` directory.
pub fn provision_vkms_device_at(
    configfs_vkms_root: &Path,
    config: &VirtualDisplayConfig,
) -> Result<VirtualDisplayHandle> {
    provision_vkms_device_at_with_hook(configfs_vkms_root, config, |_| Ok(()))
}

/// Tears down a Linux >= 6.12 `vkms` configfs virtual display under `configfs_vkms_root`.
pub fn teardown_vkms_device_at(configfs_vkms_root: &Path, device_name: &str) -> Result<()> {
    validate_vkms_device_name(device_name)?;

    let device_dir = configfs_vkms_root.join(device_name);
    if !device_dir.exists() {
        bail!(
            "vkms virtual display '{}' does not exist at {}",
            device_name,
            device_dir.display()
        );
    }

    cleanup_vkms_device_dir(&device_dir, true).with_context(|| {
        format!(
            "failed to tear down vkms virtual display '{}' at {}",
            device_name,
            device_dir.display()
        )
    })
}

/// Provisions a live Linux `vkms` configfs virtual display under `/sys/kernel/config/vkms`.
#[cfg(target_os = "linux")]
pub fn provision_vkms_device(config: &VirtualDisplayConfig) -> Result<VirtualDisplayHandle> {
    let sys_module_vkms = Path::new("/sys/module/vkms");
    if !sys_module_vkms.exists() {
        bail!(
            "Linux vkms kernel module is not loaded (/sys/module/vkms not found). \
             Load it with `sudo modprobe vkms` first."
        );
    }
    let configfs_vkms = Path::new("/sys/kernel/config/vkms");
    if !configfs_vkms.exists() {
        bail!(
            "Linux vkms configfs interface is unavailable (/sys/kernel/config/vkms not found). \
             Ensure Linux >= 6.12 with CONFIG_DRM_VKMS configfs support and mount configfs via \
             `sudo mount -t configfs none /sys/kernel/config`."
        );
    }
    provision_vkms_device_at(configfs_vkms, config)
}

/// Tears down a live Linux `vkms` configfs virtual display under `/sys/kernel/config/vkms`.
#[cfg(target_os = "linux")]
pub fn teardown_vkms_device(device_name: &str) -> Result<()> {
    teardown_vkms_device_at(Path::new("/sys/kernel/config/vkms"), device_name)
}

/// Status of a single DRM connector discovered under `/sys/class/drm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrmConnectorStatus {
    /// Connector entry name (e.g., `card0-DP-1`, `card1-Virtual-1`).
    pub name: String,
    /// Trimmed contents of `<connector>/status` (e.g., `connected`, `disconnected`, `unknown`).
    pub status: String,
    /// Whether the connector name indicates a virtual connector (`Virtual`, case-insensitive).
    pub is_virtual: bool,
}

/// Summary of Linux headless/DRM/`vkms` readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadlessProbeReport {
    /// Kernel release string (from `/proc/sys/kernel/osrelease` or `"unknown"`).
    pub kernel_release: String,
    /// Whether `/sys/module/vkms` exists (i.e., the `vkms` module is loaded).
    pub vkms_loaded: bool,
    /// Whether `/sys/kernel/config/vkms` exists (configfs dynamic connector interface).
    pub vkms_configfs_available: bool,
    /// Discovered DRM connectors sorted by name.
    pub connectors: Vec<DrmConnectorStatus>,
}

/// Probes arbitrary filesystem paths simulating `/sys/module/vkms`,
/// `/sys/kernel/config/vkms`, and `/sys/class/drm`.
pub fn probe_headless_paths(
    sys_module_vkms: &Path,
    configfs_vkms: &Path,
    sys_class_drm: &Path,
    kernel_release: String,
) -> HeadlessProbeReport {
    let vkms_loaded = sys_module_vkms.exists();
    let vkms_configfs_available = configfs_vkms.exists();

    let mut connectors = Vec::new();
    if let Ok(entries) = fs::read_dir(sys_class_drm) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("card") || !name.contains('-') {
                continue;
            }
            let status_path = entry.path().join("status");
            let status = fs::read_to_string(&status_path)
                .ok()
                .map(|raw| raw.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".to_string());
            let is_virtual = name.to_ascii_lowercase().contains("virtual");
            connectors.push(DrmConnectorStatus {
                name,
                status,
                is_virtual,
            });
        }
    }
    connectors.sort_by(|a, b| a.name.cmp(&b.name));

    HeadlessProbeReport {
        kernel_release,
        vkms_loaded,
        vkms_configfs_available,
        connectors,
    }
}

/// Probes the live Linux system paths (`/sys/module/vkms`, `/sys/kernel/config/vkms`,
/// `/sys/class/drm`, and `/proc/sys/kernel/osrelease`) without modifying kernel state.
pub fn probe_headless_system() -> HeadlessProbeReport {
    let kernel_release = fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .map(|raw| raw.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    probe_headless_paths(
        Path::new("/sys/module/vkms"),
        Path::new("/sys/kernel/config/vkms"),
        Path::new("/sys/class/drm"),
        kernel_release,
    )
}

/// Formats a [`HeadlessProbeReport`] as a human-readable multi-line status report.
pub fn format_headless_report(report: &HeadlessProbeReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Kernel release: {}", report.kernel_release);
    let _ = writeln!(
        out,
        "vkms module:    {}",
        if report.vkms_loaded {
            "loaded"
        } else {
            "not loaded"
        }
    );
    let _ = writeln!(
        out,
        "vkms configfs:  {}",
        if report.vkms_configfs_available {
            "available"
        } else {
            "not available"
        }
    );
    let _ = writeln!(out, "DRM connectors:");
    if report.connectors.is_empty() {
        let _ = writeln!(out, "  (none)");
    } else {
        for conn in &report.connectors {
            let kind = if conn.is_virtual {
                "virtual"
            } else {
                "physical"
            };
            let _ = writeln!(out, "  {} [{}]: {}", conn.name, kind, conn.status);
        }
    }

    let connected_count = report
        .connectors
        .iter()
        .filter(|c| c.status == "connected")
        .count();
    if connected_count > 0 {
        let _ = write!(
            out,
            "Status: ready ({connected_count} connected DRM connector(s))"
        );
    } else {
        let _ = write!(
            out,
            "Status: not ready (0 connected DRM connectors). \
             Run `sudo modprobe vkms` (or configure dynamic connectors via \
             /sys/kernel/config/vkms on Linux >= 6.12), or attach a hardware EDID dummy plug."
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let path = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).expect("create temp test dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_probe_headless_paths_detects_vkms_and_connectors() {
        let root = TempDirGuard::new("perigee-headless-probe");
        let sys_module_vkms = root.path().join("sys_module_vkms");
        let configfs_vkms = root.path().join("configfs_vkms");
        let sys_class_drm = root.path().join("sys_class_drm");

        fs::create_dir_all(&sys_module_vkms).unwrap();
        fs::create_dir_all(&configfs_vkms).unwrap();
        fs::create_dir_all(sys_class_drm.join("card0-DP-1")).unwrap();
        fs::create_dir_all(sys_class_drm.join("card1-Virtual-1")).unwrap();
        // Non-connector entries should be ignored.
        fs::create_dir_all(sys_class_drm.join("card0")).unwrap();
        fs::create_dir_all(sys_class_drm.join("renderD128")).unwrap();

        fs::write(sys_class_drm.join("card0-DP-1/status"), "disconnected\n").unwrap();
        fs::write(sys_class_drm.join("card1-Virtual-1/status"), "connected\n").unwrap();

        let report = probe_headless_paths(
            &sys_module_vkms,
            &configfs_vkms,
            &sys_class_drm,
            "6.12.0-test".to_string(),
        );

        assert_eq!(report.kernel_release, "6.12.0-test");
        assert!(report.vkms_loaded);
        assert!(report.vkms_configfs_available);
        assert_eq!(
            report.connectors,
            vec![
                DrmConnectorStatus {
                    name: "card0-DP-1".to_string(),
                    status: "disconnected".to_string(),
                    is_virtual: false,
                },
                DrmConnectorStatus {
                    name: "card1-Virtual-1".to_string(),
                    status: "connected".to_string(),
                    is_virtual: true,
                },
            ]
        );

        let formatted = format_headless_report(&report);
        assert!(formatted.contains("6.12.0-test"));
        assert!(formatted.contains("card0-DP-1"));
        assert!(formatted.contains("disconnected"));
        assert!(formatted.contains("card1-Virtual-1"));
        assert!(formatted.contains("connected"));
        assert!(formatted.contains("ready"));
    }

    #[test]
    fn test_format_headless_report_recommends_vkms_when_disconnected() {
        let report = HeadlessProbeReport {
            kernel_release: "6.11.0-test".to_string(),
            vkms_loaded: false,
            vkms_configfs_available: false,
            connectors: vec![DrmConnectorStatus {
                name: "card0-HDMI-A-1".to_string(),
                status: "disconnected".to_string(),
                is_virtual: false,
            }],
        };

        let formatted = format_headless_report(&report);
        assert!(formatted.contains("not loaded"));
        assert!(formatted.contains("not ready"));
        assert!(formatted.contains("modprobe vkms"));
        assert!(formatted.contains("dummy plug"));
    }

    #[test]
    fn test_provision_and_teardown_vkms_device_at_tempdir() {
        let root = TempDirGuard::new("perigee-vkms-provision");
        let config = VirtualDisplayConfig::default();

        let handle = provision_vkms_device_at(root.path(), &config)
            .expect("provision_vkms_device_at should succeed on temp root");
        assert_eq!(handle.device_name, DEFAULT_VKMS_DEVICE_NAME);
        assert_eq!(
            handle.device_dir,
            root.path().join(DEFAULT_VKMS_DEVICE_NAME)
        );
        assert_eq!(handle.width, DEFAULT_VIRTUAL_DISPLAY_WIDTH);
        assert_eq!(handle.height, DEFAULT_VIRTUAL_DISPLAY_HEIGHT);
        assert_eq!(handle.refresh_rate_hz, DEFAULT_VIRTUAL_DISPLAY_REFRESH_HZ);

        assert_eq!(
            fs::read_to_string(handle.device_dir.join("planes/plane0/type")).unwrap(),
            "1\n"
        );
        assert!(handle.device_dir.join("crtcs/crtc0").is_dir());
        assert!(handle.device_dir.join("encoders/encoder0").is_dir());
        assert!(handle.device_dir.join("connectors/connector0").is_dir());
        assert_eq!(
            fs::read_to_string(handle.device_dir.join("enabled")).unwrap(),
            "1\n"
        );

        #[cfg(unix)]
        {
            assert_eq!(
                fs::read_link(handle.device_dir.join("planes/plane0/possible_crtcs/crtc0"))
                    .unwrap(),
                handle.device_dir.join("crtcs/crtc0")
            );
            assert_eq!(
                fs::read_link(
                    handle
                        .device_dir
                        .join("encoders/encoder0/possible_crtcs/crtc0")
                )
                .unwrap(),
                handle.device_dir.join("crtcs/crtc0")
            );
            assert_eq!(
                fs::read_link(
                    handle
                        .device_dir
                        .join("connectors/connector0/possible_encoders/encoder0")
                )
                .unwrap(),
                handle.device_dir.join("encoders/encoder0")
            );
        }

        // Duplicate device name must be rejected without deleting the existing directory.
        let dup_err = provision_vkms_device_at(root.path(), &config)
            .expect_err("duplicate device name must be rejected");
        assert!(dup_err.to_string().contains("already exists"));
        assert!(handle.device_dir.is_dir());
        assert_eq!(
            fs::read_to_string(handle.device_dir.join("enabled")).unwrap(),
            "1\n"
        );

        // Clean teardown removes the entire device directory.
        teardown_vkms_device_at(root.path(), &config.device_name)
            .expect("teardown_vkms_device_at should succeed");
        assert!(!handle.device_dir.exists());
    }

    #[test]
    fn test_validate_virtual_display_config_rejects_traversal_and_bad_bounds() {
        assert!(validate_virtual_display_config(&VirtualDisplayConfig::default()).is_ok());

        for bad_name in [
            "",
            "../escape",
            "a/b",
            "a\\b",
            "bad name",
            "dot.name",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", // 33 chars
        ] {
            let cfg = VirtualDisplayConfig {
                device_name: bad_name.to_string(),
                ..Default::default()
            };
            assert!(
                validate_virtual_display_config(&cfg).is_err(),
                "expected invalid device_name '{bad_name}' to be rejected"
            );
        }

        for (w, h, hz) in [
            (0, 1080, 60),
            (319, 1080, 60),
            (7681, 1080, 60),
            (1920, 0, 60),
            (1920, 239, 60),
            (1920, 4321, 60),
            (1920, 1080, 29),
            (1920, 1080, 241),
        ] {
            let cfg = VirtualDisplayConfig {
                device_name: "perigee_ok-1".to_string(),
                width: w,
                height: h,
                refresh_rate_hz: hz,
            };
            assert!(
                validate_virtual_display_config(&cfg).is_err(),
                "expected invalid bounds ({w}x{h}@{hz}Hz) to be rejected"
            );
        }
    }

    #[test]
    fn test_provision_vkms_device_at_rolls_back_on_partial_failure() {
        let root = TempDirGuard::new("perigee-vkms-rollback");
        let cfg = VirtualDisplayConfig {
            device_name: "perigee-fail".to_string(),
            ..Default::default()
        };

        let err = provision_vkms_device_at_with_hook(root.path(), &cfg, |device_dir| {
            // Confirm intermediate artifacts were created before failure injection.
            assert!(device_dir.join("planes/plane0/type").exists());
            assert!(device_dir.join("connectors/connector0").is_dir());
            bail!("injected intermediate configfs failure");
        })
        .expect_err("injected intermediate failure must return Err");
        assert!(err.to_string().contains("injected intermediate"));
        assert!(
            !root.path().join("perigee-fail").exists(),
            "partial vkms device directory must be rolled back completely"
        );

        // Pre-existing device directory must remain untouched when rejected as already existing.
        let existing_dir = root.path().join("perigee-existing");
        fs::create_dir_all(&existing_dir).unwrap();
        let sentinel = existing_dir.join("keep.txt");
        fs::write(&sentinel, "do-not-delete").unwrap();

        let existing_cfg = VirtualDisplayConfig {
            device_name: "perigee-existing".to_string(),
            ..Default::default()
        };
        let dup_err = provision_vkms_device_at(root.path(), &existing_cfg)
            .expect_err("existing device directory must be rejected");
        assert!(dup_err.to_string().contains("already exists"));
        assert!(existing_dir.is_dir());
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "do-not-delete");
    }
}
