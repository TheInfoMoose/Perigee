//! Host accept loop and graceful shutdown.

use crate::backends::{
    CaptureMode, ResizeOutcome, WorkerResizeRequest, WorkerResizeResult, parse_capture_mode,
};
use crate::{CapturedFrame, HostCodec, MediaMode, PerigeeHostDaemon};
use anyhow::{Context, Result, anyhow, bail};
use perigee_net::{
    DEFAULT_PAIRING_PORT, DEFAULT_PAIRING_TTL, IDENTITY_FILE_NAME, NODE_KEY_LEN, NodeIdentity,
    PairingWindow, PeerAuthorizer, QuicServerListener, QuicTransportConfig, ServerAuth,
    TRUSTED_CLIENTS_FILE_NAME, TrustedKeys, VpnInterfaceBinding, default_config_dir,
    node_key_from_hex, node_key_to_hex,
};
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

/// Default UDP socket bind address for `perigee-host` (loopback-only).
pub const DEFAULT_BIND_ADDR: &str = "127.0.0.1:4433";

/// Default host node name reported by `perigee-host`.
pub const DEFAULT_NODE_NAME: &str = "perigee-host-node";

/// Usage text for `perigee-host --help`.
pub const HOST_USAGE: &str = "\
Usage: perigee-host [run] [OPTIONS]
       perigee-host identity [--config-dir <DIR>]
       perigee-host trust add <KEY> <LABEL> [--config-dir <DIR>]
       perigee-host trust list [--config-dir <DIR>]
       perigee-host trust remove <KEY> [--config-dir <DIR>]
       perigee-host pair [--bind <ADDR>] [--ttl <SECONDS>] [--config-dir <DIR>]
       perigee-host snapshot --out <FILE.ppm> [--output <INDEX>] [--capture-mode <auto|dmabuf|shm>]
       perigee-host input-test
       perigee-host outputs
       perigee-host headless-check
       perigee-host virtual-display create [--name <NAME>] [--width <W>] [--height <H>] [--refresh <HZ>]
       perigee-host virtual-display remove [--name <NAME>]
       perigee-host capture-broker [--socket <PATH>]

Key management:
  identity              Print this host's node key (created on first use)
  trust add             Allow the client whose node key is KEY (64 hex chars) to connect
  trust list            List trusted client keys
  trust remove          Stop trusting KEY
  pair                  Open a one-client SSH pairing window (default 127.0.0.1:4434, 600 s)
                        and print the host key and a one-time secret for `perigee pair`

Live checks (Linux, run inside the Wayland session):
  snapshot              Capture one frame of output INDEX (default 0) to a PPM file
  input-test            Move the pointer to the centre, click, and type \"perigee\" via /dev/uinput
  outputs               List Wayland compositor outputs with geometry, refresh rate, and scale
  headless-check        Inspect kernel/DRM/vkms readiness for headless operation (no root)
  virtual-display       Provision or tear down a Linux vkms configfs virtual display
                        (--width/--height/--refresh are applied via configfs EDID when
                        exposed by the kernel; otherwise kernel default vkms modes apply)

Options:
  --bind <ADDR>         UDP socket bind address (default: 127.0.0.1:4433, loopback-only)
  --interface <NAME>    Bind exclusively to network/VPN interface NAME (fails closed if missing)
  --name <NODE>         Host node identifier (default: perigee-host-node)
  --config-dir <DIR>    Directory holding identity.key and trusted_clients
                        (default: PERIGEE_CONFIG_DIR, else ~/.config/perigee)
  --media <MODE>        standin (default; synthetic frames, logged input), live (Linux:
                        capture this Wayland session, inject input via /dev/uinput; Windows:
                        DXGI capture and SendInput), or follow-seat (Linux: follow seat0's
                        active session, greeter included; Windows: follow the active WTS
                        console session via capture-worker)
  --codec <av1|h264|raw>
                        av1 (default for live/follow-seat; AV1 primary with H.264 fallback,
                        30 fps), h264 (H.264 baseline, 30 fps), or raw
                        (standin offline test fixtures only)
  --output <INDEX>      Wayland output index to capture for live/follow-seat (default: 0)
  --capture-mode <MODE> Wayland capture backend for live/follow-seat/snapshot/capture-worker:
                        auto (default; DMA-BUF with automatic wl_shm fallback), dmabuf, or shm
  --broker-socket <PATH>
                        Unix socket path for capture-broker (follow-seat delegates worker
                        spawning/reaping to the broker instead of spawning directly)
  -h, --help            Print this help text and exit
  -V, --version         Print version information and exit

Environment variables (overridden by CLI flags):
  PERIGEE_BIND_ADDR       UDP socket bind address (default: 127.0.0.1:4433)
  PERIGEE_BIND_INTERFACE  Network/VPN interface name to bind exclusively (fails closed)
  PERIGEE_CONFIG_DIR      Config directory (identity.key, trusted_clients)
  PERIGEE_CODEC           Video codec: av1 (default for live/follow-seat), h264, or raw (standin only)
  PERIGEE_OUTPUT          Wayland output index to capture (default: 0)
  PERIGEE_CAPTURE_MODE    Wayland capture backend: auto (default), dmabuf, or shm
  PERIGEE_BROKER_SOCKET   Unix socket path for capture-broker (follow-seat mode)
  PERIGEE_SMOKE_TEST      If set, exit cleanly right after binding the QUIC listener

Only clients whose node key is listed in trusted_clients can connect.";

/// Host daemon configuration resolved from defaults, environment variables, and CLI flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostOptions {
    pub bind_addr: SocketAddr,
    pub interface: Option<String>,
    pub node_name: String,
    /// Directory holding `identity.key` and `trusted_clients`; `None` means
    /// [`default_config_dir`].
    pub config_dir: Option<PathBuf>,
    /// Media backends for sessions (`--media`); [`MediaMode::StandIn`] by default.
    pub media: MediaMode,
    /// Video codec for sessions (`--codec`, `PERIGEE_CODEC`); [`HostCodec::Raw`] by default.
    pub codec: HostCodec,
    /// Wayland output index to capture (`--output`, `PERIGEE_OUTPUT`); `0` by default.
    pub output_index: usize,
    /// Wayland capture backend (`--capture-mode`, `PERIGEE_CAPTURE_MODE`); [`CaptureMode::Auto`]
    /// by default.
    pub capture_mode: CaptureMode,
    /// Optional `capture-broker` Unix socket path (`--broker-socket`, `PERIGEE_BROKER_SOCKET`);
    /// `None` by default.
    pub broker_socket: Option<PathBuf>,
}

impl Default for HostOptions {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 4433)),
            interface: None,
            node_name: DEFAULT_NODE_NAME.to_string(),
            config_dir: None,
            media: MediaMode::StandIn,
            codec: HostCodec::Raw,
            output_index: 0,
            capture_mode: CaptureMode::Auto,
            broker_socket: None,
        }
    }
}

fn parse_codec(value: &str) -> Result<HostCodec> {
    match value.to_ascii_lowercase().as_str() {
        "raw" => Ok(HostCodec::Raw),
        "av1" => Ok(HostCodec::Av1),
        "h264" => Ok(HostCodec::H264),
        other => bail!("unknown codec '{other}': expected av1, h264, or raw"),
    }
}

impl HostOptions {
    /// Builds [`HostOptions`] starting from [`HostOptions::default`] and applying
    /// `PERIGEE_BIND_ADDR`, `PERIGEE_BIND_INTERFACE`, `PERIGEE_CODEC`, `PERIGEE_OUTPUT`,
    /// and `PERIGEE_CAPTURE_MODE` from `get`.
    pub fn from_env_with(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let mut opts = Self::default();
        if let Some(raw_addr) = get("PERIGEE_BIND_ADDR") {
            opts.bind_addr = raw_addr
                .parse()
                .with_context(|| format!("invalid PERIGEE_BIND_ADDR '{raw_addr}'"))?;
        }
        if let Some(iface) = get("PERIGEE_BIND_INTERFACE")
            && !iface.is_empty()
        {
            opts.interface = Some(iface);
        }
        if let Some(raw_codec) = get("PERIGEE_CODEC")
            && !raw_codec.is_empty()
        {
            opts.codec = parse_codec(&raw_codec)
                .with_context(|| format!("invalid PERIGEE_CODEC '{raw_codec}'"))?;
        }
        if let Some(raw_output) = get("PERIGEE_OUTPUT")
            && !raw_output.is_empty()
        {
            opts.output_index = raw_output
                .parse()
                .with_context(|| format!("invalid PERIGEE_OUTPUT '{raw_output}'"))?;
        }
        if let Some(raw_capture_mode) = get("PERIGEE_CAPTURE_MODE")
            && !raw_capture_mode.is_empty()
        {
            opts.capture_mode = parse_capture_mode(&raw_capture_mode)
                .with_context(|| format!("invalid PERIGEE_CAPTURE_MODE '{raw_capture_mode}'"))?;
        }
        if let Some(raw_broker_socket) = get("PERIGEE_BROKER_SOCKET")
            && !raw_broker_socket.is_empty()
        {
            opts.broker_socket = Some(PathBuf::from(raw_broker_socket));
        }
        Ok(opts)
    }

    /// Produces the [`QuicTransportConfig`] corresponding to `self.interface`.
    pub fn transport_config(&self) -> QuicTransportConfig {
        match &self.interface {
            Some(name) => QuicTransportConfig {
                interface_binding: VpnInterfaceBinding::InterfaceName(name.clone()),
                ..Default::default()
            },
            None => QuicTransportConfig::default(),
        }
    }
}

/// Parsed command-line action for `perigee-host` (and `perigee host`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostCommand {
    Run(HostOptions),
    Admin(HostAdmin),
    Pair(PairArgs),
    Tool(HostTool),
    Help,
    Version,
}

/// A `perigee-host` key-management subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostAdmin {
    /// Print this host's node key.
    Identity { config_dir: Option<PathBuf> },
    /// Trust a client node key under a label.
    TrustAdd {
        config_dir: Option<PathBuf>,
        key: [u8; NODE_KEY_LEN],
        label: String,
    },
    /// List trusted client node keys.
    TrustList { config_dir: Option<PathBuf> },
    /// Stop trusting a client node key.
    TrustRemove {
        config_dir: Option<PathBuf>,
        key: [u8; NODE_KEY_LEN],
    },
}

/// A one-shot local tool (`perigee-host snapshot`, `perigee-host input-test`,
/// `perigee-host outputs`, `perigee-host headless-check`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostTool {
    /// Capture one frame of Wayland output `output` and write it to `out` as a PPM.
    Snapshot {
        out: PathBuf,
        output: usize,
        capture_mode: CaptureMode,
    },
    /// Create the uinput devices, move the pointer to the centre, click, and type `perigee`.
    InputTest,
    /// List Wayland compositor outputs with geometry, refresh rate, and scale.
    Outputs,
    /// Inspect Linux kernel/DRM/`vkms` readiness for headless operation (no root).
    HeadlessCheck,
    /// Provision a Linux `vkms` configfs virtual display.
    VirtualDisplayCreate {
        name: String,
        width: u32,
        height: u32,
        refresh_rate_hz: u32,
    },
    /// Tear down a Linux `vkms` configfs virtual display.
    VirtualDisplayRemove { name: String },
    /// Internal (started by `--media follow-seat`): capture output `output` of the compositor
    /// in `XDG_RUNTIME_DIR` and stream raw frames on stdout.
    CaptureWorker {
        output: usize,
        capture_mode: CaptureMode,
        codec: HostCodec,
    },
    /// Privileged, network-isolated Linux capture broker listening on Unix socket `socket`.
    CaptureBroker { socket: PathBuf },
}

/// Parsed arguments for `perigee-host pair`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairArgs {
    /// TCP address of the pairing window (default `127.0.0.1:4434`).
    pub bind_addr: SocketAddr,
    /// How long the window stays open when nobody pairs.
    pub ttl: Duration,
    pub config_dir: Option<PathBuf>,
}

/// Parses `perigee-host` CLI arguments (`args` excludes the program name) on top of `base`.
pub fn parse_host_args(args: &[String], base: HostOptions) -> Result<HostCommand> {
    parse_host_args_inner(args, base, false)
}

fn parse_host_args_inner(
    args: &[String],
    base: HostOptions,
    env_codec_explicit: bool,
) -> Result<HostCommand> {
    match args.first().map(String::as_str) {
        Some("snapshot") => return parse_snapshot_args(&args[1..]).map(HostCommand::Tool),
        Some("input-test") if args.len() == 1 => return Ok(HostCommand::Tool(HostTool::InputTest)),
        Some("input-test") => bail!("input-test takes no arguments"),
        Some("outputs") if args.len() == 1 => return Ok(HostCommand::Tool(HostTool::Outputs)),
        Some("outputs") => bail!("outputs takes no arguments"),
        Some("headless-check") if args.len() == 1 => {
            return Ok(HostCommand::Tool(HostTool::HeadlessCheck));
        }
        Some("headless-check") => bail!("headless-check takes no arguments"),
        Some("virtual-display") => {
            return parse_virtual_display_args(&args[1..]).map(HostCommand::Tool);
        }
        Some("capture-worker") => {
            return parse_capture_worker_args(&args[1..]).map(HostCommand::Tool);
        }
        Some("capture-broker") => {
            return parse_capture_broker_args(&args[1..]).map(HostCommand::Tool);
        }
        _ => {}
    }
    if args.first().map(String::as_str) == Some("pair") {
        return parse_host_pair(&args[1..]).map(HostCommand::Pair);
    }
    if matches!(args.first().map(String::as_str), Some("identity" | "trust")) {
        return parse_host_admin(args).map(HostCommand::Admin);
    }
    let mut opts = base;
    let mut cli_codec_explicit = false;
    let mut slice = args;
    if slice.first().map(String::as_str) == Some("run") {
        slice = &slice[1..];
    }

    let mut i = 0;
    while i < slice.len() {
        match slice[i].as_str() {
            "-h" | "--help" => return Ok(HostCommand::Help),
            "-V" | "--version" => return Ok(HostCommand::Version),
            "--bind" => {
                let val = slice
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--bind needs a value"))?;
                opts.bind_addr = val
                    .parse()
                    .with_context(|| format!("invalid --bind address '{val}'"))?;
                i += 2;
            }
            "--interface" => {
                let val = slice
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--interface needs a value"))?;
                if val.is_empty() {
                    bail!("--interface needs a value");
                }
                opts.interface = Some(val.clone());
                i += 2;
            }
            "--name" => {
                let val = slice
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--name needs a value"))?;
                if val.is_empty() {
                    bail!("--name needs a value");
                }
                opts.node_name = val.clone();
                i += 2;
            }
            "--config-dir" => {
                let val = slice
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--config-dir needs a value"))?;
                if val.is_empty() {
                    bail!("--config-dir needs a value");
                }
                opts.config_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--media" => {
                let val = slice.get(i + 1).ok_or_else(|| {
                    anyhow!("--media needs a value: standin, live or follow-seat")
                })?;
                opts.media = match val.as_str() {
                    "standin" => MediaMode::StandIn,
                    "live" => MediaMode::Live,
                    "follow-seat" => MediaMode::FollowSeat,
                    other => {
                        bail!("unknown --media '{other}': expected standin, live or follow-seat")
                    }
                };
                i += 2;
            }
            "--codec" => {
                let val = slice
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--codec needs a value: av1, h264, or raw"))?;
                opts.codec =
                    parse_codec(val).with_context(|| format!("invalid --codec '{val}'"))?;
                cli_codec_explicit = true;
                i += 2;
            }
            "--output" => {
                let val = slice
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--output needs a value: output index"))?;
                opts.output_index = val.parse().with_context(|| {
                    format!("invalid --output '{val}': expected an output index")
                })?;
                i += 2;
            }
            "--capture-mode" => {
                let val = slice
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--capture-mode needs a value: auto, dmabuf, or shm"))?;
                opts.capture_mode = parse_capture_mode(val)
                    .with_context(|| format!("invalid --capture-mode '{val}'"))?;
                i += 2;
            }
            "--broker-socket" => {
                let val = slice
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--broker-socket needs a value"))?;
                if val.is_empty() {
                    bail!("--broker-socket needs a value");
                }
                opts.broker_socket = Some(PathBuf::from(val));
                i += 2;
            }
            other => bail!("unknown argument '{other}'; run with --help"),
        }
    }

    let codec_explicit = env_codec_explicit || cli_codec_explicit;
    if matches!(opts.media, MediaMode::Live | MediaMode::FollowSeat) {
        if !codec_explicit {
            opts.codec = HostCodec::Av1;
        } else if opts.codec == HostCodec::Raw {
            bail!(
                "raw codec is stand-in only; live and follow-seat sessions require compressed video (--codec av1 or --codec h264)"
            );
        }
    }

    Ok(HostCommand::Run(opts))
}

fn parse_host_admin(args: &[String]) -> Result<HostAdmin> {
    let mut config_dir = None;
    let mut positional: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config-dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--config-dir needs a value"))?;
                if val.is_empty() {
                    bail!("--config-dir needs a value");
                }
                config_dir = Some(PathBuf::from(val));
                i += 2;
            }
            arg if arg.starts_with('-') => bail!("unknown argument '{arg}'; run with --help"),
            arg => {
                positional.push(arg);
                i += 1;
            }
        }
    }
    match positional.as_slice() {
        ["identity"] => Ok(HostAdmin::Identity { config_dir }),
        ["trust", "list"] => Ok(HostAdmin::TrustList { config_dir }),
        ["trust", "add", key, label] => Ok(HostAdmin::TrustAdd {
            config_dir,
            key: node_key_from_hex(key)?,
            label: (*label).to_string(),
        }),
        ["trust", "remove", key] => Ok(HostAdmin::TrustRemove {
            config_dir,
            key: node_key_from_hex(key)?,
        }),
        _ => bail!(
            "usage: perigee-host identity | trust add <KEY> <LABEL> | trust list | trust remove <KEY>"
        ),
    }
}

fn parse_host_pair(args: &[String]) -> Result<PairArgs> {
    let mut pair = PairArgs {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PAIRING_PORT)),
        ttl: DEFAULT_PAIRING_TTL,
        config_dir: None,
    };
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let value = match args.get(i + 1) {
            Some(v) if !v.is_empty() => v.as_str(),
            _ if matches!(flag, "--bind" | "--ttl" | "--config-dir") => {
                bail!("{flag} needs a value")
            }
            _ => bail!("unknown argument '{flag}'; run with --help"),
        };
        match flag {
            "--bind" => {
                pair.bind_addr = value
                    .parse()
                    .with_context(|| format!("invalid --bind address '{value}'"))?;
            }
            "--ttl" => {
                let secs: u64 = value
                    .parse()
                    .with_context(|| format!("invalid --ttl '{value}'"))?;
                if secs == 0 {
                    bail!("--ttl must be at least 1 second");
                }
                pair.ttl = Duration::from_secs(secs);
            }
            "--config-dir" => pair.config_dir = Some(PathBuf::from(value)),
            other => bail!("unknown argument '{other}'; run with --help"),
        }
        i += 2;
    }
    Ok(pair)
}

fn parse_snapshot_args(args: &[String]) -> Result<HostTool> {
    let mut out = None;
    let mut output = 0usize;
    let mut capture_mode = CaptureMode::Auto;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let Some(value) = args.get(i + 1).filter(|v| !v.is_empty()) else {
            bail!("{flag} needs a value");
        };
        match flag {
            "--out" => out = Some(PathBuf::from(value)),
            "--output" => {
                output = value.parse().with_context(|| {
                    format!("invalid --output '{value}': expected an output index")
                })?;
            }
            "--capture-mode" => {
                capture_mode = parse_capture_mode(value)
                    .with_context(|| format!("invalid --capture-mode '{value}'"))?;
            }
            other => bail!("unknown argument '{other}'; run with --help"),
        }
        i += 2;
    }
    let out = out.ok_or_else(|| anyhow!("snapshot needs --out <FILE>"))?;
    Ok(HostTool::Snapshot {
        out,
        output,
        capture_mode,
    })
}

fn parse_capture_worker_args(args: &[String]) -> Result<HostTool> {
    let mut output = 0usize;
    let mut capture_mode = CaptureMode::Auto;
    let mut codec = HostCodec::Av1;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let Some(value) = args.get(i + 1).filter(|v| !v.is_empty()) else {
            bail!(
                "usage: perigee-host capture-worker [--output <INDEX>] [--capture-mode <auto|dmabuf|shm>] [--codec <av1|h264>]"
            );
        };
        match flag {
            "--output" => {
                output = value.parse().with_context(|| {
                    format!("invalid --output '{value}': expected an output index")
                })?;
            }
            "--capture-mode" => {
                capture_mode = parse_capture_mode(value)
                    .with_context(|| format!("invalid --capture-mode '{value}'"))?;
            }
            "--codec" => {
                codec = parse_codec(value).with_context(|| format!("invalid --codec '{value}'"))?;
                if codec == HostCodec::Raw {
                    bail!(
                        "capture-worker does not support --codec raw; live capture workers require compressed video (--codec av1 or --codec h264)"
                    );
                }
            }
            _ => bail!(
                "usage: perigee-host capture-worker [--output <INDEX>] [--capture-mode <auto|dmabuf|shm>] [--codec <av1|h264>]"
            ),
        }
        i += 2;
    }
    Ok(HostTool::CaptureWorker {
        output,
        capture_mode,
        codec,
    })
}

fn parse_capture_broker_args(args: &[String]) -> Result<HostTool> {
    let mut socket = PathBuf::from("/run/perigee/capture-broker.sock");
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "--socket" => {
                let Some(value) = args.get(i + 1).filter(|v| !v.is_empty()) else {
                    bail!("--socket needs a value");
                };
                socket = PathBuf::from(value);
                i += 2;
            }
            other => bail!(
                "unknown argument '{other}'; usage: perigee-host capture-broker [--socket <PATH>]"
            ),
        }
    }
    Ok(HostTool::CaptureBroker { socket })
}

fn parse_virtual_display_args(args: &[String]) -> Result<HostTool> {
    let subcmd = args
        .first()
        .map(String::as_str)
        .ok_or_else(|| anyhow!("virtual-display requires a subcommand ('create' or 'remove')"))?;

    match subcmd {
        "create" => {
            let mut config = crate::headless::VirtualDisplayConfig::default();
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--name" => {
                        let val = args
                            .get(i + 1)
                            .ok_or_else(|| anyhow!("--name needs a value"))?;
                        config.device_name = val.clone();
                        i += 2;
                    }
                    "--width" => {
                        let val = args
                            .get(i + 1)
                            .ok_or_else(|| anyhow!("--width needs a value"))?;
                        config.width = val
                            .parse::<u32>()
                            .with_context(|| format!("invalid --width value '{val}'"))?;
                        i += 2;
                    }
                    "--height" => {
                        let val = args
                            .get(i + 1)
                            .ok_or_else(|| anyhow!("--height needs a value"))?;
                        config.height = val
                            .parse::<u32>()
                            .with_context(|| format!("invalid --height value '{val}'"))?;
                        i += 2;
                    }
                    "--refresh" => {
                        let val = args
                            .get(i + 1)
                            .ok_or_else(|| anyhow!("--refresh needs a value"))?;
                        config.refresh_rate_hz = val
                            .parse::<u32>()
                            .with_context(|| format!("invalid --refresh value '{val}'"))?;
                        i += 2;
                    }
                    other => bail!(
                        "unknown argument '{other}'; usage: perigee-host virtual-display create [--name <NAME>] [--width <W>] [--height <H>] [--refresh <HZ>]"
                    ),
                }
            }
            crate::headless::validate_virtual_display_config(&config)?;
            Ok(HostTool::VirtualDisplayCreate {
                name: config.device_name,
                width: config.width,
                height: config.height,
                refresh_rate_hz: config.refresh_rate_hz,
            })
        }
        "remove" => {
            let mut name = crate::headless::DEFAULT_VKMS_DEVICE_NAME.to_string();
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--name" => {
                        let val = args
                            .get(i + 1)
                            .ok_or_else(|| anyhow!("--name needs a value"))?;
                        name = val.clone();
                        i += 2;
                    }
                    other => bail!(
                        "unknown argument '{other}'; usage: perigee-host virtual-display remove [--name <NAME>]"
                    ),
                }
            }
            crate::headless::validate_virtual_display_config(
                &crate::headless::VirtualDisplayConfig {
                    device_name: name.clone(),
                    ..Default::default()
                },
            )?;
            Ok(HostTool::VirtualDisplayRemove { name })
        }
        other => {
            bail!("unknown virtual-display subcommand '{other}'; expected 'create' or 'remove'")
        }
    }
}

/// Runs a key-management subcommand and returns the text to print.
pub fn run_host_admin(admin: &HostAdmin) -> Result<String> {
    let dir = |config_dir: &Option<PathBuf>| {
        host_config_dir(&HostOptions {
            config_dir: config_dir.clone(),
            ..HostOptions::default()
        })
    };
    match admin {
        HostAdmin::Identity { config_dir } => {
            let identity =
                NodeIdentity::load_or_create(&dir(config_dir)?.join(IDENTITY_FILE_NAME))?;
            Ok(identity.public_key_hex())
        }
        HostAdmin::TrustAdd {
            config_dir,
            key,
            label,
        } => {
            let trusted = TrustedKeys::load(dir(config_dir)?.join(TRUSTED_CLIENTS_FILE_NAME))?;
            trusted.add(*key, label)?;
            Ok(format!("trusted {} as {label}", node_key_to_hex(key)))
        }
        HostAdmin::TrustList { config_dir } => {
            let trusted = TrustedKeys::load(dir(config_dir)?.join(TRUSTED_CLIENTS_FILE_NAME))?;
            let entries = trusted.entries();
            if entries.is_empty() {
                return Ok("(no trusted clients)".to_string());
            }
            Ok(entries
                .iter()
                .map(|entry| format!("{} {}", node_key_to_hex(&entry.key), entry.label))
                .collect::<Vec<_>>()
                .join("\n"))
        }
        HostAdmin::TrustRemove { config_dir, key } => {
            let trusted = TrustedKeys::load(dir(config_dir)?.join(TRUSTED_CLIENTS_FILE_NAME))?;
            if trusted.remove(key)? {
                Ok(format!("removed {}", node_key_to_hex(key)))
            } else {
                bail!("{} is not a trusted client", node_key_to_hex(key))
            }
        }
    }
}

/// Opens a pairing window, hands the instructions to show to `announce`, and waits for one
/// client. Returns the line to print once the client is trusted; errors when the window expires.
pub async fn run_host_pair(args: &PairArgs, announce: impl FnOnce(&str)) -> Result<String> {
    let config_dir = host_config_dir(&HostOptions {
        config_dir: args.config_dir.clone(),
        ..HostOptions::default()
    })?;
    let identity = NodeIdentity::load_or_create(&config_dir.join(IDENTITY_FILE_NAME))?;
    let window = PairingWindow::bind(
        &identity,
        config_dir.join(TRUSTED_CLIENTS_FILE_NAME),
        args.bind_addr,
        args.ttl,
    )
    .await?;
    let addr = window.local_addr()?;
    let key = identity.public_key_hex();
    announce(&format!(
        "Pairing window open on {addr} for {} s.\nhost key: {key}\nsecret:   {}\nOn the client run:\n  perigee pair <HOST> {key} {} --label <NAME> --pair-port {}",
        args.ttl.as_secs(),
        window.secret(),
        window.secret(),
        addr.port()
    ));
    match window.run().await? {
        Some(client) => Ok(format!(
            "trusted {} as {}",
            node_key_to_hex(&client.key),
            client.label
        )),
        None => bail!("pairing window expired; nobody paired"),
    }
}

/// Reads `reader` on a background thread until EOF or error (discarding all bytes), then calls
/// `on_close` once. Used by `capture-worker` to exit when its parent closes stdin.
#[cfg(target_os = "linux")]
fn watch_lifeline<R: std::io::Read + Send + 'static>(
    mut reader: R,
    on_close: impl FnOnce() + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        on_close();
    })
}

/// Returns the `(max_frame_bytes, frame_interval)` budget for `capture-worker` under `codec`.
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn worker_frame_budget_and_interval(codec: HostCodec) -> (usize, Duration) {
    match codec {
        HostCodec::Raw => (
            crate::RAW_FRAME_MAX_BYTES,
            Duration::from_nanos(1_000_000_000 / u64::from(crate::daemon::LIVE_RAW_FPS)),
        ),
        HostCodec::Av1 | HostCodec::H264 => (
            crate::backends::worker_pipe::WORKER_MAX_PIPE_FRAME_BYTES,
            Duration::from_nanos(1_000_000_000 / u64::from(crate::daemon::LIVE_AV1_FPS)),
        ),
    }
}

/// Prepares a captured frame for the `capture-worker` pipe under `codec`: returns tightly packed
/// frames within the codec's byte budget untouched, and otherwise packs/fits them via
/// [`crate::fit_raw_frame`].
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn prepare_worker_frame(
    frame: &crate::CapturedFrame,
    codec: HostCodec,
) -> anyhow::Result<crate::CapturedFrame> {
    let (max_bytes, _) = worker_frame_budget_and_interval(codec);
    let packed_row = frame.width.checked_mul(4);
    let expected_len = (frame.stride as usize).checked_mul(frame.height as usize);
    if matches!(
        frame.pixel_format,
        perigee_protocol::PixelFormat::Bgra8 | perigee_protocol::PixelFormat::Rgba8
    ) && frame.width > 0
        && frame.height > 0
        && packed_row == Some(frame.stride)
        && expected_len == Some(frame.data.len())
        && frame.data.len() <= max_bytes
    {
        return Ok(frame.clone());
    }
    crate::fit_raw_frame(frame, max_bytes)
}

/// Fits a captured frame to the wire budget so `RawVideoEncoder` passes it through unscaled.
#[cfg(all(target_os = "linux", test))]
fn worker_frame_message(
    frame: &crate::CapturedFrame,
) -> anyhow::Result<perigee_protocol::WireMessage> {
    let fitted = crate::fit_raw_frame(frame, crate::RAW_FRAME_MAX_BYTES)?;
    Ok(perigee_protocol::WireMessage::Video(
        perigee_protocol::VideoFrameMessage {
            frame_id: fitted.frame_index,
            monitor_id: fitted.display_id,
            timestamp_us: fitted.timestamp_us,
            codec: perigee_protocol::VideoCodec::RawBgra,
            is_keyframe: true,
            width: fitted.width,
            height: fitted.height,
            stride: fitted.stride,
            format: fitted.pixel_format,
            payload: fitted.data,
        },
    ))
}

/// Encodes a [`CapturedFrame`] into binary PPM (P6) bytes.
pub fn encode_captured_frame_ppm(frame: &CapturedFrame) -> Result<Vec<u8>> {
    crate::encode_ppm(
        frame.width,
        frame.height,
        frame.stride,
        frame.pixel_format,
        &frame.data,
    )
}

#[derive(Default)]
struct WorkerResizeQueueState {
    pending: Option<WorkerResizeRequest>,
    stopped: bool,
}

/// Thread-safe latest-wins resize request slot with Condvar wakeup and stop notification,
/// decoupling the worker stdin reader thread from the main DXGI capture + stdout thread.
#[derive(Clone, Default)]
pub struct WorkerResizeQueue {
    inner: Arc<(std::sync::Mutex<WorkerResizeQueueState>, std::sync::Condvar)>,
}

impl WorkerResizeQueue {
    /// Creates an empty [`WorkerResizeQueue`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces any unconsumed resize request with `req`, returning the superseded request (if
    /// any) and waking all threads waiting in [`Self::wait_timeout`].
    pub fn push_latest(&self, req: WorkerResizeRequest) -> Option<WorkerResizeRequest> {
        let mut state = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let superseded = state.pending.replace(req);
        self.inner.1.notify_all();
        superseded
    }

    /// Takes the currently queued resize request, if any, without blocking.
    pub fn take(&self) -> Option<WorkerResizeRequest> {
        let mut state = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.pending.take()
    }

    /// Waits until a resize request is queued, [`Self::notify_stop`] is called, or `timeout`
    /// elapses, returning any queued request.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<WorkerResizeRequest> {
        let start = std::time::Instant::now();
        let mut state = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(req) = state.pending.take() {
                return Some(req);
            }
            if state.stopped {
                return None;
            }
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return state.pending.take();
            }
            let (guard, wait_res) = self
                .inner
                .1
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = guard;
            if wait_res.timed_out() {
                return state.pending.take();
            }
        }
    }

    /// Marks the queue stopped and wakes all threads waiting in [`Self::wait_timeout`].
    pub fn notify_stop(&self) {
        let mut state = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.stopped = true;
        self.inner.1.notify_all();
    }
}

/// Dispatches a single [`WorkerResizeRequest`] against `capturer`, mapping any backend error to
/// [`ResizeOutcome::Unsupported`] so invalid or failing resizes never terminate `capture-worker`.
pub fn handle_worker_resize_request(
    capturer: &mut impl crate::backends::FrameCapturer,
    request: &WorkerResizeRequest,
) -> WorkerResizeResult {
    let outcome = match capturer.apply_resize_request(
        request.monitor_id,
        request.width,
        request.height,
        request.scale_factor,
    ) {
        Ok(outcome) => outcome,
        Err(err) => ResizeOutcome::Unsupported(format!("{err:#}")),
    };
    WorkerResizeResult {
        request_id: request.request_id,
        outcome,
    }
}

/// Runs a one-shot local tool and returns the line to print.
pub fn run_host_tool(tool: &HostTool) -> Result<String> {
    #[cfg(target_os = "linux")]
    {
        use crate::HostInputInjector;
        use crate::backends::FrameCapturer;
        use perigee_protocol::{ElementState, InputEvent, KeyModifiers, MouseButtonCode};

        match tool {
            HostTool::Snapshot {
                out,
                output,
                capture_mode,
            } => {
                let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
                    .map(PathBuf::from)
                    .context(
                        "snapshot needs XDG_RUNTIME_DIR (run it inside the Wayland session)",
                    )?;
                let mut capturer = crate::backends::WaylandCapturer::connect(
                    None,
                    &runtime_dir,
                    *output,
                    *capture_mode,
                )?;
                let frame = capturer.capture_next_frame()?;
                let ppm = encode_captured_frame_ppm(&frame)?;
                std::fs::write(out, ppm)
                    .with_context(|| format!("failed to write {}", out.display()))?;
                Ok(format!(
                    "wrote {}x{} frame of output {output} ({}) to {}",
                    frame.width,
                    frame.height,
                    capturer.mode_name(),
                    out.display()
                ))
            }
            HostTool::InputTest => {
                let injector = crate::backends::UinputInjector::new(1920, 1080)?;
                // Give the compositor time to pick up the new devices before sending events.
                std::thread::sleep(Duration::from_secs(1));
                injector.inject_input(&InputEvent::MouseMove {
                    monitor_id: 0,
                    x: 0.5,
                    y: 0.5,
                    is_absolute: true,
                })?;
                for state in [ElementState::Pressed, ElementState::Released] {
                    injector.inject_input(&InputEvent::MouseButton {
                        button: MouseButtonCode::Left,
                        state,
                        x: 0.5,
                        y: 0.5,
                    })?;
                }
                // evdev KEY_P, KEY_E, KEY_R, KEY_I, KEY_G, KEY_E, KEY_E
                for scancode in [25u32, 18, 19, 23, 34, 18, 18] {
                    for state in [ElementState::Pressed, ElementState::Released] {
                        injector.inject_input(&InputEvent::KeyEvent {
                            key_code: 0,
                            scancode,
                            state,
                            modifiers: KeyModifiers::default(),
                        })?;
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
                Ok("moved the pointer to the centre, clicked, and typed \"perigee\"".to_string())
            }
            HostTool::Outputs => {
                let monitors = crate::backends::wayland_shm::list_wayland_outputs(None)?;
                Ok(crate::backends::wayland_shm::format_monitor_list(&monitors))
            }
            HostTool::HeadlessCheck => {
                let report = crate::headless::probe_headless_system();
                Ok(crate::headless::format_headless_report(&report))
            }
            HostTool::VirtualDisplayCreate {
                name,
                width,
                height,
                refresh_rate_hz,
            } => {
                let config = crate::headless::VirtualDisplayConfig {
                    device_name: name.clone(),
                    width: *width,
                    height: *height,
                    refresh_rate_hz: *refresh_rate_hz,
                };
                let handle = crate::headless::provision_vkms_device(&config)?;
                Ok(crate::headless::format_virtual_display_created(&handle))
            }
            HostTool::VirtualDisplayRemove { name } => {
                crate::headless::teardown_vkms_device(name)?;
                Ok(format!("virtual-display removed: {name}"))
            }
            HostTool::CaptureWorker {
                output,
                capture_mode,
                codec,
            } => {
                use std::io::Write;

                let _lifeline = watch_lifeline(std::io::stdin(), || {
                    info!("capture-worker: parent closed stdin; exiting");
                    std::process::exit(0);
                });

                let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
                    .map(PathBuf::from)
                    .context("capture-worker needs XDG_RUNTIME_DIR")?;
                let socket = crate::seat::find_wayland_socket(&runtime_dir)?;
                let mut capturer = crate::backends::WaylandCapturer::connect(
                    Some(&socket),
                    &runtime_dir,
                    *output,
                    *capture_mode,
                )?;
                let mut stdout = std::io::stdout().lock();
                if let Ok(monitors) = capturer.enumerate_monitors()
                    && !monitors.is_empty()
                {
                    let layout_msg = perigee_protocol::WireMessage::Topology(
                        perigee_protocol::TopologyMessage::DisplayLayout { monitors },
                    );
                    let framed = perigee_protocol::encode_length_prefixed(&layout_msg)?;
                    if stdout
                        .write_all(&framed)
                        .and_then(|()| stdout.flush())
                        .is_err()
                    {
                        return Ok("capture-worker: the reader closed the pipe".to_string());
                    }
                }
                let (_, frame_interval) = worker_frame_budget_and_interval(*codec);
                loop {
                    let loop_start = std::time::Instant::now();
                    let frame = capturer.capture_next_frame()?;
                    let prepared = prepare_worker_frame(&frame, *codec)?;
                    if crate::backends::worker::write_worker_frame(&mut stdout, &prepared).is_err()
                        || stdout.flush().is_err()
                    {
                        return Ok("capture-worker: the reader closed the pipe".to_string());
                    }
                    let remaining = frame_interval.saturating_sub(loop_start.elapsed());
                    if !remaining.is_zero() {
                        std::thread::sleep(remaining);
                    }
                }
            }
            HostTool::CaptureBroker { socket } => {
                let listener = crate::backends::CaptureBroker::bind_broker_listener(socket)?;
                let broker = Arc::new(crate::backends::CaptureBroker::new(
                    crate::backends::WorkerCommand::current()?,
                ));
                broker.serve_listener(listener)?;
                Ok("capture-broker stopped".to_string())
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        match tool {
            HostTool::Outputs => {
                let monitors = crate::backends::enumerate_windows_outputs()?;
                Ok(crate::backends::format_windows_monitor_list(&monitors))
            }
            HostTool::Snapshot { out, output, .. } => {
                use crate::backends::FrameCapturer;

                let mut capturer = crate::backends::WindowsDxgiCapturer::connect_live(*output)?;
                let frame = capturer.capture_next_frame()?;
                let ppm = encode_captured_frame_ppm(&frame)?;
                std::fs::write(out, &ppm)
                    .with_context(|| format!("failed to write snapshot to {}", out.display()))?;
                Ok(format!(
                    "wrote {}x{} ({} bytes) to {}",
                    frame.width,
                    frame.height,
                    ppm.len(),
                    out.display()
                ))
            }
            HostTool::CaptureBroker { .. } => {
                bail!("capture-broker is only supported on Linux")
            }
            HostTool::CaptureWorker { output, codec, .. } => {
                use crate::HostInputInjector;
                use crate::backends::{FrameCapturer, WorkerStdinMessage};
                use std::io::Write;
                use std::sync::atomic::{AtomicBool, Ordering};

                let stop_flag = Arc::new(AtomicBool::new(false));
                let resize_queue = WorkerResizeQueue::new();
                let injector = Arc::new(crate::backends::WindowsSendInputInjector::new_live(
                    1920, 1080,
                ));

                let input_stop = Arc::clone(&stop_flag);
                let input_injector = Arc::clone(&injector);
                let input_resize_queue = resize_queue.clone();
                let _input_thread = std::thread::spawn(move || {
                    let mut stdin = std::io::stdin().lock();
                    loop {
                        match crate::backends::worker_pipe::read_worker_stdin_message(&mut stdin) {
                            Ok(Some(WorkerStdinMessage::Input(event))) => {
                                if let Err(err) = crate::backends::sync_thread_to_input_desktop() {
                                    warn!(
                                        error = %err,
                                        "capture-worker: failed to sync input thread to input desktop"
                                    );
                                }
                                if let Err(err) = input_injector.inject_input(&event) {
                                    warn!(error = %err, "capture-worker: SendInput failed");
                                }
                            }
                            Ok(Some(WorkerStdinMessage::ResizeRequest(req))) => {
                                let _ = input_resize_queue.push_latest(req);
                            }
                            Ok(None) => {
                                info!("capture-worker: parent closed stdin; exiting");
                                input_stop.store(true, Ordering::Release);
                                input_resize_queue.notify_stop();
                                std::process::exit(0);
                            }
                            Err(err) => {
                                warn!(
                                    error = %err,
                                    "capture-worker: stdin input pipe closed with error; exiting"
                                );
                                input_stop.store(true, Ordering::Release);
                                input_resize_queue.notify_stop();
                                std::process::exit(0);
                            }
                        }
                    }
                });

                let wait_reconnecting =
                    |stdout: &mut std::io::StdoutLock<'_>, duration: Duration| -> bool {
                        let start = std::time::Instant::now();
                        while !stop_flag.load(Ordering::Acquire) {
                            let remaining = duration.saturating_sub(start.elapsed());
                            if remaining.is_zero() {
                                break;
                            }
                            if let Some(req) = resize_queue.wait_timeout(remaining) {
                                let result = WorkerResizeResult {
                                    request_id: req.request_id,
                                    outcome: ResizeOutcome::Unsupported(
                                        "Windows capture worker is reconnecting to DXGI output"
                                            .to_string(),
                                    ),
                                };
                                if crate::backends::worker_pipe::write_worker_resize_result(
                                    stdout, &result,
                                )
                                .is_err()
                                {
                                    return false;
                                }
                            }
                        }
                        true
                    };

                let apply_pending_resize = |capturer: &mut crate::backends::WindowsDxgiCapturer,
                                            stdout: &mut std::io::StdoutLock<'_>,
                                            req: WorkerResizeRequest|
                 -> bool {
                    let result = handle_worker_resize_request(capturer, &req);
                    if let ResizeOutcome::Applied(ref monitors) = result.outcome
                        && !monitors.is_empty()
                    {
                        let active_monitor_id = monitors
                            .get(*output)
                            .map(|m| m.monitor_id)
                            .unwrap_or((*output as u32).saturating_add(1));
                        injector.set_output_layout(monitors.clone(), active_monitor_id);
                    }
                    crate::backends::worker_pipe::write_worker_resize_result(stdout, &result)
                        .is_ok()
                };

                let mut stdout = std::io::stdout().lock();
                let (_, frame_interval) = worker_frame_budget_and_interval(*codec);
                let mut consecutive_connect_failures: u32 = 0;
                while !stop_flag.load(Ordering::Acquire) {
                    if let Err(err) = crate::backends::sync_thread_to_input_desktop() {
                        warn!(
                            output = *output,
                            error = %err,
                            "capture-worker: failed to sync capture thread to input desktop"
                        );
                    }
                    let mut capturer = match crate::backends::WindowsDxgiCapturer::connect_live(
                        *output,
                    ) {
                        Ok(capturer) => {
                            consecutive_connect_failures = 0;
                            capturer
                        }
                        Err(err) => {
                            consecutive_connect_failures =
                                consecutive_connect_failures.saturating_add(1);
                            match crate::backends::query_worker_session_ids() {
                                    Ok((worker_sid, active_sid)) => {
                                        match crate::backends::decide_windows_worker_recovery(
                                            worker_sid,
                                            active_sid,
                                            consecutive_connect_failures,
                                        ) {
                                            crate::backends::WindowsWorkerRecoveryAction::ExitSessionChanged => {
                                                info!(
                                                    output = *output,
                                                    worker_session = worker_sid,
                                                    active_console_session = active_sid,
                                                    error = %err,
                                                    "capture-worker: active console session changed; exiting for broker respawn"
                                                );
                                                drop(stdout);
                                                std::process::exit(0);
                                            }
                                            crate::backends::WindowsWorkerRecoveryAction::ExitRetryLimitExceeded => {
                                                warn!(
                                                    output = *output,
                                                    worker_session = worker_sid,
                                                    active_console_session = active_sid,
                                                    consecutive_connect_failures,
                                                    max_retries = crate::backends::WINDOWS_WORKER_MAX_CONNECT_RETRIES,
                                                    error = %err,
                                                    "capture-worker: DXGI connect_live retry limit exceeded; exiting for broker respawn"
                                                );
                                                drop(stdout);
                                                std::process::exit(0);
                                            }
                                            crate::backends::WindowsWorkerRecoveryAction::Retry => {
                                                warn!(
                                                    output = *output,
                                                    consecutive_connect_failures,
                                                    error = %err,
                                                    "capture-worker: DXGI connect_live failed; retrying"
                                                );
                                                if !wait_reconnecting(
                                                    &mut stdout,
                                                    Duration::from_millis(250),
                                                ) {
                                                    return Ok(
                                                        "capture-worker: the reader closed the pipe"
                                                            .to_string(),
                                                    );
                                                }
                                                continue;
                                            }
                                        }
                                    }
                                    Err(session_err) => {
                                        if consecutive_connect_failures
                                            >= crate::backends::WINDOWS_WORKER_MAX_CONNECT_RETRIES
                                        {
                                            warn!(
                                                output = *output,
                                                consecutive_connect_failures,
                                                max_retries = crate::backends::WINDOWS_WORKER_MAX_CONNECT_RETRIES,
                                                session_error = %session_err,
                                                error = %err,
                                                "capture-worker: DXGI connect_live retry limit exceeded (session query failed); exiting for broker respawn"
                                            );
                                            drop(stdout);
                                            std::process::exit(0);
                                        }
                                        warn!(
                                            output = *output,
                                            consecutive_connect_failures,
                                            session_error = %session_err,
                                            error = %err,
                                            "capture-worker: DXGI connect_live failed (session query failed); retrying"
                                        );
                                        if !wait_reconnecting(
                                            &mut stdout,
                                            Duration::from_millis(250),
                                        ) {
                                            return Ok(
                                                "capture-worker: the reader closed the pipe"
                                                    .to_string(),
                                            );
                                        }
                                        continue;
                                    }
                                }
                        }
                    };
                    if let Ok(monitors) = crate::backends::enumerate_windows_outputs()
                        && !monitors.is_empty()
                    {
                        let active_monitor_id = monitors
                            .get(*output)
                            .map(|m| m.monitor_id)
                            .unwrap_or((*output as u32).saturating_add(1));
                        injector.set_output_layout(monitors.clone(), active_monitor_id);
                        let layout_msg = perigee_protocol::WireMessage::Topology(
                            perigee_protocol::TopologyMessage::DisplayLayout { monitors },
                        );
                        let framed = perigee_protocol::encode_length_prefixed(&layout_msg)?;
                        if stdout
                            .write_all(&framed)
                            .and_then(|()| stdout.flush())
                            .is_err()
                        {
                            return Ok("capture-worker: the reader closed the pipe".to_string());
                        }
                    }
                    while !stop_flag.load(Ordering::Acquire) {
                        let loop_start = std::time::Instant::now();
                        while let Some(req) = resize_queue.take() {
                            if !apply_pending_resize(&mut capturer, &mut stdout, req) {
                                return Ok("capture-worker: the reader closed the pipe".to_string());
                            }
                        }
                        if stop_flag.load(Ordering::Acquire) {
                            break;
                        }
                        let frame = match capturer.capture_next_frame() {
                            Ok(frame) => frame,
                            Err(err) => {
                                if let Ok((worker_sid, active_sid)) =
                                    crate::backends::query_worker_session_ids()
                                    && crate::backends::decide_windows_worker_recovery(
                                        worker_sid, active_sid, 0,
                                    ) == crate::backends::WindowsWorkerRecoveryAction::ExitSessionChanged
                                {
                                    info!(
                                        output = *output,
                                        worker_session = worker_sid,
                                        active_console_session = active_sid,
                                        error = %err,
                                        "capture-worker: active console session changed during capture; exiting for broker respawn"
                                    );
                                    drop(capturer);
                                    drop(stdout);
                                    std::process::exit(0);
                                }
                                warn!(
                                    output = *output,
                                    error = %err,
                                    "capture-worker: DXGI capture error; reconnecting"
                                );
                                if !wait_reconnecting(&mut stdout, Duration::from_millis(100)) {
                                    return Ok(
                                        "capture-worker: the reader closed the pipe".to_string()
                                    );
                                }
                                break;
                            }
                        };
                        injector.set_screen_size(frame.width, frame.height);
                        let prepared = prepare_worker_frame(&frame, *codec)?;
                        if crate::backends::worker_pipe::write_worker_frame(&mut stdout, &prepared)
                            .is_err()
                            || stdout.flush().is_err()
                        {
                            return Ok("capture-worker: the reader closed the pipe".to_string());
                        }
                        while !stop_flag.load(Ordering::Acquire) {
                            let remaining = frame_interval.saturating_sub(loop_start.elapsed());
                            if remaining.is_zero() {
                                break;
                            }
                            if let Some(req) = resize_queue.wait_timeout(remaining) {
                                if !apply_pending_resize(&mut capturer, &mut stdout, req) {
                                    return Ok(
                                        "capture-worker: the reader closed the pipe".to_string()
                                    );
                                }
                                break;
                            }
                        }
                    }
                }
                std::process::exit(0);
            }
            HostTool::InputTest | HostTool::HeadlessCheck => {
                bail!("input-test and headless-check are Linux only")
            }
            HostTool::VirtualDisplayCreate { .. } | HostTool::VirtualDisplayRemove { .. } => {
                bail!(
                    "virtual-display requires Linux vkms configfs (Windows headless virtual displays require an IddCx virtual display driver or EDID dummy plug)"
                )
            }
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        match tool {
            HostTool::CaptureBroker { .. } => {
                bail!("capture-broker is only supported on Linux")
            }
            HostTool::VirtualDisplayCreate { .. } | HostTool::VirtualDisplayRemove { .. } => {
                bail!(
                    "virtual-display requires Linux vkms configfs (not supported on this platform; Windows requires an IddCx driver or dummy plug and macOS virtual displays are not yet implemented)"
                )
            }
            HostTool::Snapshot { .. }
            | HostTool::InputTest
            | HostTool::Outputs
            | HostTool::HeadlessCheck
            | HostTool::CaptureWorker { .. } => {
                bail!("snapshot, input-test, outputs, and headless-check are Linux/Windows only")
            }
        }
    }
}

/// Resolves the `perigee-host` command line. `--help` and `--version` never read the
/// environment; only a run applies `PERIGEE_BIND_ADDR` / `PERIGEE_BIND_INTERFACE` (read
/// through `get`) underneath the flags.
pub fn resolve_host_command(
    args: &[String],
    get: impl Fn(&str) -> Option<String>,
) -> Result<HostCommand> {
    match parse_host_args(args, HostOptions::default())? {
        HostCommand::Run(_) => {
            let env_codec_explicit = get("PERIGEE_CODEC").is_some_and(|v| !v.is_empty());
            parse_host_args_inner(args, HostOptions::from_env_with(&get)?, env_codec_explicit)
        }
        other => Ok(other),
    }
}

/// Trusts the client keys listed in a trust file. The file is re-read on every handshake, so
/// `perigee-host trust add` takes effect without a restart. A missing file trusts nobody; an
/// unreadable or malformed file trusts nobody and logs a warning.
#[derive(Debug)]
pub struct TrustFileAuthorizer {
    path: PathBuf,
}

impl TrustFileAuthorizer {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

impl PeerAuthorizer for TrustFileAuthorizer {
    fn is_authorized(&self, node_key: &[u8; NODE_KEY_LEN]) -> bool {
        match TrustedKeys::load(self.path.clone()) {
            Ok(trusted) => trusted.contains(node_key),
            Err(e) => {
                warn!(error = %format!("{e:#}"), "Refusing client: trust file is unreadable");
                false
            }
        }
    }
}

/// The host's config directory: `options.config_dir`, else [`default_config_dir`].
pub fn host_config_dir(options: &HostOptions) -> Result<PathBuf> {
    options
        .config_dir
        .clone()
        .or_else(default_config_dir)
        .ok_or_else(|| {
            anyhow!("no Perigee config directory: set PERIGEE_CONFIG_DIR or pass --config-dir")
        })
}

/// Loads (or creates) the host's node identity, auto-detects the capture backend, constructs a
/// [`PerigeeHostDaemon`], and binds a mutual-TLS [`QuicServerListener`] that admits only the
/// clients listed in `<config dir>/trusted_clients`.
pub fn bind_host(options: &HostOptions) -> Result<(Arc<PerigeeHostDaemon>, QuicServerListener)> {
    let config_dir = host_config_dir(options)?;
    let identity = Arc::new(NodeIdentity::load_or_create(
        &config_dir.join(IDENTITY_FILE_NAME),
    )?);
    let authorizer = Arc::new(TrustFileAuthorizer::new(
        config_dir.join(TRUSTED_CLIENTS_FILE_NAME),
    ));
    let backend = PerigeeHostDaemon::auto_detect_backend();
    let mut daemon = PerigeeHostDaemon::new(options.node_name.clone(), backend)
        .with_codec(options.codec)
        .with_output_index(options.output_index)
        .with_capture_mode(options.capture_mode)
        .with_broker_socket(options.broker_socket.clone());
    daemon.media = options.media;
    let daemon = Arc::new(daemon);
    let listener = QuicServerListener::bind_mtls(
        options.bind_addr,
        options.transport_config(),
        ServerAuth {
            identity: identity.clone(),
            authorizer,
        },
    )?;
    info!(
        local_addr = ?listener.local_addr()?,
        backend = ?daemon.backend,
        node_key = %identity.public_key_hex(),
        config_dir = %config_dir.display(),
        "Perigee Host Daemon listening for mutual-TLS QUIC connections"
    );
    Ok((daemon, listener))
}

/// Runs the host accept loop until `shutdown` resolves or the listener endpoint closes,
/// then stops all active sessions and drains the QUIC endpoint.
pub async fn run_host(
    daemon: Arc<PerigeeHostDaemon>,
    listener: QuicServerListener,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break,
            conn = listener.accept() => {
                match conn {
                    Some(conn) => {
                        let remote = conn.connection.remote_address();
                        let daemon_clone = daemon.clone();
                        tokio::spawn(async move {
                            match daemon_clone.serve_connection(conn).await {
                                Ok(session) => {
                                    info!(
                                        %remote,
                                        session_id = %session.session_id,
                                        "Provisioned host session for remote viewer"
                                    );
                                }
                                Err(e) => {
                                    warn!(
                                        %remote,
                                        error = %format!("{e:#}"),
                                        "Failed to serve incoming QUIC connection"
                                    );
                                }
                            }
                        });
                    }
                    None => break,
                }
            }
        }
    }

    daemon.shutdown_all_sessions().await;
    listener.endpoint.close(0u32.into(), b"host shutdown");
    match tokio::time::timeout(Duration::from_secs(2), listener.endpoint.wait_idle()).await {
        Ok(()) => info!("QUIC endpoint drained cleanly"),
        Err(_) => warn!("Timed out waiting for QUIC endpoint to drain after shutdown"),
    }
    info!("host stopped");
    Ok(())
}

/// Waits for an OS termination signal (`SIGINT` / Ctrl-C, or `SIGTERM` on Unix).
///
/// Shared by the host daemon and the `perigee` CLI client.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    res = tokio::signal::ctrl_c() => {
                        match res {
                            Ok(()) => info!("Received SIGINT (Ctrl-C), shutting down"),
                            Err(e) => warn!(error = %e, "Failed listening for SIGINT, shutting down"),
                        }
                    }
                    _ = sigterm.recv() => {
                        info!("Received SIGTERM, shutting down");
                    }
                }
            }
            Err(e) => {
                warn!(
                    error = %e,
                    "SIGTERM handler unavailable; only Ctrl-C will stop this process"
                );
                match tokio::signal::ctrl_c().await {
                    Ok(()) => info!("Received SIGINT (Ctrl-C), shutting down"),
                    Err(e) => warn!(error = %e, "Failed listening for SIGINT, shutting down"),
                }
            }
        }
    }

    #[cfg(not(unix))]
    {
        match tokio::signal::ctrl_c().await {
            Ok(()) => info!("Received SIGINT (Ctrl-C), shutting down"),
            Err(e) => warn!(error = %e, "Failed listening for SIGINT, shutting down"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CaptureBackendType;
    use perigee_net::{ClientAuth, LoopbackPeers, QuicClientTransport, QuicTransportConfig};
    use perigee_protocol::{HandshakeMessage, VideoCodec, WireMessage};
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn test_run_host_stops_sessions_and_closes_connections_on_shutdown() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");
        let addr = listener.local_addr().unwrap();

        let daemon = Arc::new(PerigeeHostDaemon::new(
            "host-test".into(),
            CaptureBackendType::WaylandPipeWire,
        ));

        let (tx, rx) = oneshot::channel::<()>();
        let daemon_host = daemon.clone();
        let host_task = tokio::spawn(async move {
            run_host(daemon_host, listener, async {
                let _ = rx.await;
            })
            .await
        });

        let client = QuicClientTransport::new(QuicTransportConfig::default());
        let client_conn = client
            .connect_mtls(addr, peers.client_auth())
            .await
            .expect("Client failed to connect");

        let hello = HandshakeMessage::ClientHello {
            protocol_version: 1,
            client_id: "host-shutdown-client".to_string(),
            client_name: "Host Shutdown Viewer".to_string(),
            supported_codecs: vec![VideoCodec::AV1],
        };
        client_conn
            .send_uni_message(&WireMessage::Handshake(hello))
            .await
            .expect("Failed to send ClientHello");

        let auth_resp =
            tokio::time::timeout(Duration::from_secs(5), client_conn.recv_uni_message())
                .await
                .expect("Timed out waiting for AuthResponse")
                .expect("Failed to receive AuthResponse");
        assert!(matches!(
            auth_resp,
            WireMessage::Handshake(HandshakeMessage::AuthResponse {
                success: true,
                session_token: Some(_),
                ..
            })
        ));

        tokio::time::timeout(Duration::from_secs(5), async {
            while daemon.active_session_count().await != 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Timed out waiting for active_session_count() == 1");

        let _ = tx.send(());

        let host_res = tokio::time::timeout(Duration::from_secs(5), host_task)
            .await
            .expect("run_host timed out on shutdown")
            .expect("run_host task panicked");
        assert!(host_res.is_ok());

        assert_eq!(daemon.active_session_count().await, 0);

        tokio::time::timeout(Duration::from_secs(5), client_conn.connection.closed())
            .await
            .expect("Client connection did not close within 5s after host shutdown");
    }

    #[tokio::test]
    async fn test_run_host_returns_when_endpoint_closes() {
        let peers = LoopbackPeers::generate().unwrap();
        let listener = QuicServerListener::bind_mtls(
            "127.0.0.1:0".parse().unwrap(),
            QuicTransportConfig::default(),
            peers.server_auth(),
        )
        .expect("Failed to bind QUIC listener");

        let daemon = Arc::new(PerigeeHostDaemon::new(
            "host-close-test".into(),
            CaptureBackendType::WaylandPipeWire,
        ));

        let endpoint_clone = listener.endpoint.clone();
        endpoint_clone.close(0u32.into(), b"pre-closed");

        let host_task =
            tokio::spawn(async move { run_host(daemon, listener, std::future::pending()).await });

        let host_res = tokio::time::timeout(Duration::from_secs(5), host_task)
            .await
            .expect("run_host timed out when endpoint closed")
            .expect("run_host task panicked");
        assert!(host_res.is_ok());
    }

    #[test]
    fn test_host_options_defaults_and_env() {
        let defaults = HostOptions::from_env_with(|_| None).unwrap();
        assert_eq!(defaults, HostOptions::default());
        assert_eq!(
            defaults.bind_addr,
            "127.0.0.1:4433".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(defaults.interface, None);
        assert_eq!(defaults.node_name, DEFAULT_NODE_NAME);

        let configured = HostOptions::from_env_with(|k| match k {
            "PERIGEE_BIND_ADDR" => Some("192.0.2.10:5000".to_string()),
            "PERIGEE_BIND_INTERFACE" => Some("wg0".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(
            configured.bind_addr,
            "192.0.2.10:5000".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(configured.interface, Some("wg0".to_string()));
        assert_eq!(configured.node_name, DEFAULT_NODE_NAME);

        let err = HostOptions::from_env_with(|k| match k {
            "PERIGEE_BIND_ADDR" => Some("not-an-addr".to_string()),
            _ => None,
        })
        .unwrap_err();
        let err_text = format!("{err:#}");
        assert!(
            err_text.contains("PERIGEE_BIND_ADDR"),
            "Expected error containing PERIGEE_BIND_ADDR, got: {err_text}"
        );
    }

    #[test]
    fn test_parse_host_args() {
        let base = HostOptions::default();

        assert_eq!(
            parse_host_args(&[], base.clone()).unwrap(),
            HostCommand::Run(base.clone())
        );

        let args: Vec<String> = [
            "run",
            "--bind",
            "192.0.2.10:5000",
            "--interface",
            "wg0",
            "--name",
            "lab",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            parse_host_args(&args, base.clone()).unwrap(),
            HostCommand::Run(HostOptions {
                bind_addr: "192.0.2.10:5000".parse().unwrap(),
                interface: Some("wg0".to_string()),
                node_name: "lab".to_string(),
                config_dir: None,
                media: MediaMode::StandIn,
                codec: HostCodec::Raw,
                output_index: 0,
                capture_mode: CaptureMode::Auto,
                broker_socket: None,
            })
        );

        assert_eq!(
            parse_host_args(&["--help".to_string()], base.clone()).unwrap(),
            HostCommand::Help
        );
        assert_eq!(
            parse_host_args(&["-V".to_string()], base.clone()).unwrap(),
            HostCommand::Version
        );

        assert!(parse_host_args(&["--bind".to_string()], base.clone()).is_err());

        let unknown_err = parse_host_args(&["--frobnicate".to_string()], base).unwrap_err();
        assert!(
            unknown_err.to_string().contains("unknown argument"),
            "Expected error containing 'unknown argument', got: {unknown_err}"
        );
    }

    #[test]
    fn test_parse_config_dir_flag() {
        let args = ["--config-dir".to_string(), "/tmp/perigee-test".to_string()];
        assert_eq!(
            parse_host_args(&args, HostOptions::default()).unwrap(),
            HostCommand::Run(HostOptions {
                config_dir: Some(PathBuf::from("/tmp/perigee-test")),
                ..HostOptions::default()
            })
        );
        assert!(parse_host_args(&["--config-dir".to_string()], HostOptions::default()).is_err());
    }

    #[test]
    fn test_trust_file_authorizer_rereads_file() {
        let dir = std::env::temp_dir().join(format!("perigee-host-authz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(TRUSTED_CLIENTS_FILE_NAME);
        let authorizer = TrustFileAuthorizer::new(path.clone());
        let key = [0x44; NODE_KEY_LEN];
        assert!(!authorizer.is_authorized(&key));
        TrustedKeys::load(path.clone())
            .unwrap()
            .add(key, "laptop")
            .unwrap();
        assert!(authorizer.is_authorized(&key));
        std::fs::write(&path, "not a trust line\n").unwrap();
        assert!(!authorizer.is_authorized(&key));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_bind_host_admits_client_from_trust_file() {
        let dir = std::env::temp_dir().join(format!("perigee-host-bind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let options = HostOptions {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            config_dir: Some(dir.clone()),
            ..HostOptions::default()
        };
        let (_daemon, listener) = bind_host(&options).expect("bind_host should succeed");
        let addr = listener.local_addr().unwrap();
        let host_key = NodeIdentity::load_or_create(&dir.join(IDENTITY_FILE_NAME))
            .unwrap()
            .public_key();

        let client = Arc::new(NodeIdentity::generate().unwrap());
        TrustedKeys::load(dir.join(TRUSTED_CLIENTS_FILE_NAME))
            .unwrap()
            .add(client.public_key(), "test-client")
            .unwrap();

        let server_task = tokio::spawn(async move {
            let conn = listener.accept().await;
            (listener, conn.map(|c| c.peer_node_key()))
        });
        let _client_conn = QuicClientTransport::new(QuicTransportConfig::default())
            .connect_mtls(
                addr,
                ClientAuth {
                    identity: client.clone(),
                    host_key,
                },
            )
            .await
            .expect("a client listed in trusted_clients should connect");
        let (_listener, seen) = tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("server task timed out")
            .expect("server task panicked");
        assert_eq!(seen, Some(Some(client.public_key())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_host_admin() {
        let base = HostOptions::default;
        let key_hex = "ab".repeat(NODE_KEY_LEN);
        let args = |items: &[&str]| items.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_host_args(&args(&["identity"]), base()).unwrap(),
            HostCommand::Admin(HostAdmin::Identity { config_dir: None })
        );
        assert_eq!(
            parse_host_args(
                &args(&[
                    "trust",
                    "add",
                    &key_hex,
                    "laptop",
                    "--config-dir",
                    "/tmp/perigee-test"
                ]),
                base()
            )
            .unwrap(),
            HostCommand::Admin(HostAdmin::TrustAdd {
                config_dir: Some(PathBuf::from("/tmp/perigee-test")),
                key: [0xab; NODE_KEY_LEN],
                label: "laptop".to_string(),
            })
        );
        assert_eq!(
            parse_host_args(&args(&["trust", "list"]), base()).unwrap(),
            HostCommand::Admin(HostAdmin::TrustList { config_dir: None })
        );
        assert_eq!(
            parse_host_args(&args(&["trust", "remove", &key_hex]), base()).unwrap(),
            HostCommand::Admin(HostAdmin::TrustRemove {
                config_dir: None,
                key: [0xab; NODE_KEY_LEN],
            })
        );
        assert!(parse_host_args(&args(&["trust", "add", "nothex", "laptop"]), base()).is_err());
        assert!(parse_host_args(&args(&["trust"]), base()).is_err());
    }

    #[test]
    fn test_run_host_admin_round_trip() {
        let dir = std::env::temp_dir().join(format!("perigee-host-admin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = Some(dir.clone());

        let printed = run_host_admin(&HostAdmin::Identity {
            config_dir: config_dir.clone(),
        })
        .unwrap();
        let identity = NodeIdentity::load_or_create(&dir.join(IDENTITY_FILE_NAME)).unwrap();
        assert_eq!(printed, identity.public_key_hex());

        let key = [0x55; NODE_KEY_LEN];
        run_host_admin(&HostAdmin::TrustAdd {
            config_dir: config_dir.clone(),
            key,
            label: "laptop".to_string(),
        })
        .unwrap();
        let listed = run_host_admin(&HostAdmin::TrustList {
            config_dir: config_dir.clone(),
        })
        .unwrap();
        assert_eq!(listed, format!("{} laptop", node_key_to_hex(&key)));

        run_host_admin(&HostAdmin::TrustRemove {
            config_dir: config_dir.clone(),
            key,
        })
        .unwrap();
        assert!(
            run_host_admin(&HostAdmin::TrustRemove {
                config_dir: config_dir.clone(),
                key,
            })
            .is_err()
        );
        assert_eq!(
            run_host_admin(&HostAdmin::TrustList { config_dir }).unwrap(),
            "(no trusted clients)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_transport_config_follows_interface() {
        let default_opts = HostOptions::default();
        assert_eq!(
            default_opts.transport_config().interface_binding,
            VpnInterfaceBinding::DefaultSystemRoute
        );

        let iface_opts = HostOptions {
            interface: Some("wg0".to_string()),
            ..HostOptions::default()
        };
        assert_eq!(
            iface_opts.transport_config().interface_binding,
            VpnInterfaceBinding::InterfaceName("wg0".to_string())
        );
    }

    #[test]
    fn test_resolve_host_command_ignores_env_for_help() {
        let bad_env = |k: &str| (k == "PERIGEE_BIND_ADDR").then(|| "not-an-addr".to_string());
        assert_eq!(
            resolve_host_command(&["--help".to_string()], bad_env).unwrap(),
            HostCommand::Help
        );
        assert_eq!(
            resolve_host_command(&["-V".to_string()], bad_env).unwrap(),
            HostCommand::Version
        );
        let err = resolve_host_command(&[], bad_env).unwrap_err();
        assert!(format!("{err:#}").contains("PERIGEE_BIND_ADDR"));

        let env = |k: &str| (k == "PERIGEE_BIND_ADDR").then(|| "192.0.2.10:5000".to_string());
        assert_eq!(
            resolve_host_command(&[], env).unwrap(),
            HostCommand::Run(HostOptions {
                bind_addr: "192.0.2.10:5000".parse().unwrap(),
                ..HostOptions::default()
            })
        );
        let args = ["--bind".to_string(), "127.0.0.1:0".to_string()];
        assert_eq!(
            resolve_host_command(&args, env).unwrap(),
            HostCommand::Run(HostOptions {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                ..HostOptions::default()
            })
        );
    }

    #[test]
    fn test_parse_host_pair_args() {
        let args: Vec<String> = [
            "pair",
            "--bind",
            "192.0.2.10:5000",
            "--ttl",
            "30",
            "--config-dir",
            "/tmp/perigee-test/pair",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            parse_host_args(&args, HostOptions::default()).unwrap(),
            HostCommand::Pair(PairArgs {
                bind_addr: "192.0.2.10:5000".parse().unwrap(),
                ttl: Duration::from_secs(30),
                config_dir: Some(PathBuf::from("/tmp/perigee-test/pair")),
            })
        );
        assert_eq!(
            parse_host_args(&["pair".to_string()], HostOptions::default()).unwrap(),
            HostCommand::Pair(PairArgs {
                bind_addr: "127.0.0.1:4434".parse().unwrap(),
                ttl: DEFAULT_PAIRING_TTL,
                config_dir: None,
            })
        );
        let zero: Vec<String> = ["pair", "--ttl", "0"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(parse_host_args(&zero, HostOptions::default()).is_err());
        let bogus: Vec<String> = ["pair", "--bogus"].iter().map(|s| s.to_string()).collect();
        assert!(parse_host_args(&bogus, HostOptions::default()).is_err());
    }

    #[tokio::test]
    async fn test_run_host_pair_expires_without_client() {
        let dir = std::env::temp_dir().join(format!("perigee-host-pair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let args = PairArgs {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            ttl: Duration::from_secs(1),
            config_dir: Some(dir.clone()),
        };
        let mut announced = String::new();
        let err = run_host_pair(&args, |text| announced = text.to_string())
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("expired"), "got: {err:#}");
        assert!(announced.contains("secret:"));
        assert!(announced.contains("perigee pair <HOST>"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_media_flag() {
        let live: Vec<String> = ["run", "--media", "live"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            parse_host_args(&live, HostOptions::default()).unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::Live,
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );
        assert_eq!(HostOptions::default().media, MediaMode::StandIn);
        let bad: Vec<String> = ["--media", "dmabuf"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let follow: Vec<String> = ["--media", "follow-seat"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            parse_host_args(&follow, HostOptions::default()).unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::FollowSeat,
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );
        assert!(parse_host_args(&bad, HostOptions::default()).is_err());
    }

    #[test]
    fn test_parse_host_args_codec_flag_and_env() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();

        // CLI --codec av1 and --codec raw
        assert_eq!(
            parse_host_args(&s(&["--codec", "av1"]), HostOptions::default()).unwrap(),
            HostCommand::Run(HostOptions {
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );
        assert_eq!(
            parse_host_args(&s(&["--codec", "raw"]), HostOptions::default()).unwrap(),
            HostCommand::Run(HostOptions {
                codec: HostCodec::Raw,
                ..HostOptions::default()
            })
        );

        // PERIGEE_CODEC=av1 (and case-insensitive AV1)
        let env_av1 = |k: &str| (k == "PERIGEE_CODEC").then(|| "av1".to_string());
        assert_eq!(
            resolve_host_command(&[], env_av1).unwrap(),
            HostCommand::Run(HostOptions {
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );
        let env_upper = |k: &str| (k == "PERIGEE_CODEC").then(|| "AV1".to_string());
        assert_eq!(
            resolve_host_command(&[], env_upper).unwrap(),
            HostCommand::Run(HostOptions {
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );

        // CLI flag overrides PERIGEE_CODEC
        assert_eq!(
            resolve_host_command(&s(&["--codec", "raw"]), env_av1).unwrap(),
            HostCommand::Run(HostOptions {
                codec: HostCodec::Raw,
                ..HostOptions::default()
            })
        );

        // Invalid --codec bogus and missing value error
        let err = parse_host_args(&s(&["--codec", "bogus"]), HostOptions::default()).unwrap_err();
        assert!(
            format!("{err:#}").contains("bogus"),
            "Expected error mentioning bogus, got: {err:#}"
        );
        assert!(parse_host_args(&s(&["--codec"]), HostOptions::default()).is_err());

        // Invalid PERIGEE_CODEC errors on run, but --help still succeeds
        let bad_env = |k: &str| (k == "PERIGEE_CODEC").then(|| "bogus".to_string());
        assert!(resolve_host_command(&[], bad_env).is_err());
        assert_eq!(
            resolve_host_command(&s(&["--help"]), bad_env).unwrap(),
            HostCommand::Help
        );
    }

    #[test]
    fn test_parse_host_output_flag_and_env() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();

        assert_eq!(HostOptions::default().output_index, 0);

        let env_two = |k: &str| (k == "PERIGEE_OUTPUT").then(|| "2".to_string());
        let from_env = HostOptions::from_env_with(env_two).unwrap();
        assert_eq!(from_env.output_index, 2);

        let bad_env = |k: &str| (k == "PERIGEE_OUTPUT").then(|| "abc".to_string());
        let err = HostOptions::from_env_with(bad_env).unwrap_err();
        assert!(
            format!("{err:#}").contains("PERIGEE_OUTPUT"),
            "Expected error naming PERIGEE_OUTPUT, got: {err:#}"
        );

        assert_eq!(
            resolve_host_command(&s(&["--output", "1"]), env_two).unwrap(),
            HostCommand::Run(HostOptions {
                output_index: 1,
                ..HostOptions::default()
            })
        );

        let missing_err = parse_host_args(&s(&["--output"]), HostOptions::default()).unwrap_err();
        assert!(
            format!("{missing_err:#}").contains("--output"),
            "Expected error naming --output, got: {missing_err:#}"
        );

        let invalid_err =
            parse_host_args(&s(&["--output", "abc"]), HostOptions::default()).unwrap_err();
        assert!(
            format!("{invalid_err:#}").contains("--output"),
            "Expected error naming --output, got: {invalid_err:#}"
        );
    }

    #[test]
    fn test_host_options_capture_mode_from_env_and_args() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();

        assert_eq!(HostOptions::default().capture_mode, CaptureMode::Auto);

        let env_dmabuf = |k: &str| (k == "PERIGEE_CAPTURE_MODE").then(|| "dmabuf".to_string());
        let from_env = HostOptions::from_env_with(env_dmabuf).unwrap();
        assert_eq!(from_env.capture_mode, CaptureMode::Dmabuf);

        let bad_env = |k: &str| (k == "PERIGEE_CAPTURE_MODE").then(|| "vulkan".to_string());
        let err = HostOptions::from_env_with(bad_env).unwrap_err();
        assert!(
            format!("{err:#}").contains("PERIGEE_CAPTURE_MODE"),
            "Expected error naming PERIGEE_CAPTURE_MODE, got: {err:#}"
        );

        assert_eq!(
            resolve_host_command(&s(&["--capture-mode", "shm"]), env_dmabuf).unwrap(),
            HostCommand::Run(HostOptions {
                capture_mode: CaptureMode::Shm,
                ..HostOptions::default()
            })
        );

        let missing_err =
            parse_host_args(&s(&["--capture-mode"]), HostOptions::default()).unwrap_err();
        assert!(
            format!("{missing_err:#}").contains("--capture-mode"),
            "Expected error naming --capture-mode, got: {missing_err:#}"
        );

        let invalid_err =
            parse_host_args(&s(&["--capture-mode", "vulkan"]), HostOptions::default()).unwrap_err();
        assert!(
            format!("{invalid_err:#}").contains("--capture-mode"),
            "Expected error naming --capture-mode, got: {invalid_err:#}"
        );
    }

    #[test]
    fn test_parse_host_tools() {
        let snap: Vec<String> = [
            "snapshot",
            "--out",
            "/tmp/perigee-test/frame.ppm",
            "--output",
            "1",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            parse_host_args(&snap, HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::Snapshot {
                out: PathBuf::from("/tmp/perigee-test/frame.ppm"),
                output: 1,
                capture_mode: CaptureMode::Auto,
            })
        );
        let no_out: Vec<String> = ["snapshot"].iter().map(|s| s.to_string()).collect();
        assert!(parse_host_args(&no_out, HostOptions::default()).is_err());
        assert_eq!(
            parse_host_args(&["input-test".to_string()], HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::InputTest)
        );
        let extra: Vec<String> = ["input-test", "now"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(parse_host_args(&extra, HostOptions::default()).is_err());
    }

    #[test]
    fn test_parse_outputs_tool() {
        assert_eq!(
            parse_host_args(&["outputs".to_string()], HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::Outputs)
        );
        let extra: Vec<String> = ["outputs", "extra"].iter().map(|s| s.to_string()).collect();
        assert!(parse_host_args(&extra, HostOptions::default()).is_err());
    }

    #[test]
    fn test_parse_capture_worker() {
        assert_eq!(
            parse_host_args(&["capture-worker".to_string()], HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::CaptureWorker {
                output: 0,
                capture_mode: CaptureMode::Auto,
                codec: HostCodec::Av1,
            })
        );
        let two: Vec<String> = ["capture-worker", "--output", "2"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            parse_host_args(&two, HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::CaptureWorker {
                output: 2,
                capture_mode: CaptureMode::Auto,
                codec: HostCodec::Av1,
            })
        );
        let bad: Vec<String> = ["capture-worker", "--bogus"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(parse_host_args(&bad, HostOptions::default()).is_err());
    }

    #[test]
    fn test_parse_capture_mode_and_tool_args() {
        assert_eq!(parse_capture_mode("auto").unwrap(), CaptureMode::Auto);
        assert_eq!(parse_capture_mode("AUTO").unwrap(), CaptureMode::Auto);
        assert_eq!(parse_capture_mode("dmabuf").unwrap(), CaptureMode::Dmabuf);
        assert_eq!(parse_capture_mode("DmaBuf").unwrap(), CaptureMode::Dmabuf);
        assert_eq!(parse_capture_mode("shm").unwrap(), CaptureMode::Shm);
        assert_eq!(parse_capture_mode("SHM").unwrap(), CaptureMode::Shm);
        assert!(parse_capture_mode("vulkan").is_err());

        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();

        assert_eq!(
            parse_host_args(
                &s(&[
                    "snapshot",
                    "--out",
                    "/tmp/a.ppm",
                    "--capture-mode",
                    "dmabuf"
                ]),
                HostOptions::default(),
            )
            .unwrap(),
            HostCommand::Tool(HostTool::Snapshot {
                out: PathBuf::from("/tmp/a.ppm"),
                output: 0,
                capture_mode: CaptureMode::Dmabuf,
            })
        );
        assert_eq!(
            parse_host_args(
                &s(&["snapshot", "--out", "/tmp/a.ppm"]),
                HostOptions::default()
            )
            .unwrap(),
            HostCommand::Tool(HostTool::Snapshot {
                out: PathBuf::from("/tmp/a.ppm"),
                output: 0,
                capture_mode: CaptureMode::Auto,
            })
        );
        assert_eq!(
            parse_host_args(
                &s(&["capture-worker", "--output", "1", "--capture-mode", "shm"]),
                HostOptions::default(),
            )
            .unwrap(),
            HostCommand::Tool(HostTool::CaptureWorker {
                output: 1,
                capture_mode: CaptureMode::Shm,
                codec: HostCodec::Av1,
            })
        );
        assert_eq!(
            parse_host_args(&s(&["capture-worker"]), HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::CaptureWorker {
                output: 0,
                capture_mode: CaptureMode::Auto,
                codec: HostCodec::Av1,
            })
        );
        assert!(
            parse_host_args(
                &s(&["snapshot", "--out", "/tmp/a.ppm", "--capture-mode", "bogus"]),
                HostOptions::default(),
            )
            .is_err()
        );
    }

    #[test]
    fn test_parse_headless_check_tool() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();

        assert_eq!(
            parse_host_args(&s(&["headless-check"]), HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::HeadlessCheck)
        );
        assert!(
            parse_host_args(&s(&["headless-check", "--extra"]), HostOptions::default()).is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_watch_lifeline_fires_on_eof() {
        use std::io::Write;
        use std::sync::mpsc;

        let (reader, mut writer) = std::io::pipe().unwrap();
        let (tx, rx) = mpsc::channel();
        let handle = watch_lifeline(reader, move || {
            let _ = tx.send(());
        });

        writer.write_all(b"hello").unwrap();
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "lifeline should not fire while stdin is still open"
        );

        drop(writer);
        rx.recv_timeout(Duration::from_secs(1))
            .expect("lifeline should fire when stdin reaches EOF");
        handle.join().unwrap();
        assert!(
            rx.try_recv().is_err(),
            "lifeline callback should fire exactly once"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_worker_frame_message_fits_wire_budget() {
        let frame = crate::CapturedFrame {
            frame_index: 7,
            timestamp_us: 1234,
            display_id: 0,
            width: 5120,
            height: 1440,
            stride: 20480,
            pixel_format: perigee_protocol::PixelFormat::Rgba8,
            data: vec![0u8; 20480 * 1440],
            is_dmabuf_or_metal_handle: false,
        };
        let message = worker_frame_message(&frame).unwrap();
        let framed = perigee_protocol::encode_length_prefixed(&message).unwrap();
        assert!(!framed.is_empty());
        match message {
            WireMessage::Video(video) => {
                assert_eq!(video.width, 1706);
                assert_eq!(video.height, 480);
                assert_eq!(video.frame_id, 7);
                assert_eq!(video.codec, VideoCodec::RawBgra);
                assert!(video.is_keyframe);
                assert!(video.payload.len() <= crate::RAW_FRAME_MAX_BYTES);
            }
            other => panic!("expected WireMessage::Video, got {other:?}"),
        }
    }

    #[test]
    fn test_host_options_broker_socket_and_capture_broker_args() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();

        assert!(HostOptions::default().broker_socket.is_none());

        let env_broker = |k: &str| {
            (k == "PERIGEE_BROKER_SOCKET").then(|| "/run/perigee/capture-broker.sock".to_string())
        };
        let from_env = HostOptions::from_env_with(env_broker).unwrap();
        assert_eq!(
            from_env.broker_socket,
            Some(PathBuf::from("/run/perigee/capture-broker.sock"))
        );

        assert_eq!(
            resolve_host_command(
                &s(&["--broker-socket", "/tmp/perigee-test.sock"]),
                env_broker
            )
            .unwrap(),
            HostCommand::Run(HostOptions {
                broker_socket: Some(PathBuf::from("/tmp/perigee-test.sock")),
                ..HostOptions::default()
            })
        );

        assert!(parse_host_args(&s(&["--broker-socket"]), HostOptions::default()).is_err());
        assert!(parse_host_args(&s(&["--broker-socket", ""]), HostOptions::default()).is_err());

        assert_eq!(
            parse_host_args(&s(&["capture-broker"]), HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::CaptureBroker {
                socket: PathBuf::from("/run/perigee/capture-broker.sock"),
            })
        );
        assert_eq!(
            parse_host_args(
                &s(&["capture-broker", "--socket", "/tmp/custom.sock"]),
                HostOptions::default()
            )
            .unwrap(),
            HostCommand::Tool(HostTool::CaptureBroker {
                socket: PathBuf::from("/tmp/custom.sock"),
            })
        );
        assert!(
            parse_host_args(&s(&["capture-broker", "--socket"]), HostOptions::default()).is_err()
        );
        assert!(
            parse_host_args(
                &s(&["capture-broker", "--socket", ""]),
                HostOptions::default()
            )
            .is_err()
        );
        assert!(
            parse_host_args(&s(&["capture-broker", "--unknown"]), HostOptions::default()).is_err()
        );
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[test]
    fn test_prepare_worker_frame_preserves_full_res_under_av1_and_fits_raw() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();

        assert_eq!(
            worker_frame_budget_and_interval(HostCodec::Av1),
            (
                crate::backends::worker_pipe::WORKER_MAX_PIPE_FRAME_BYTES,
                Duration::from_nanos(1_000_000_000 / 30),
            )
        );
        assert_eq!(
            worker_frame_budget_and_interval(HostCodec::Raw),
            (
                crate::RAW_FRAME_MAX_BYTES,
                Duration::from_nanos(1_000_000_000 / 10),
            )
        );

        assert_eq!(
            parse_host_args(
                &s(&["capture-worker", "--codec", "av1"]),
                HostOptions::default(),
            )
            .unwrap(),
            HostCommand::Tool(HostTool::CaptureWorker {
                output: 0,
                capture_mode: CaptureMode::Auto,
                codec: HostCodec::Av1,
            })
        );
        assert!(
            parse_host_args(
                &s(&["capture-worker", "--codec", "bogus"]),
                HostOptions::default(),
            )
            .is_err()
        );

        let frame_1080p = crate::CapturedFrame {
            frame_index: 1,
            timestamp_us: 100,
            display_id: 1,
            width: 1920,
            height: 1080,
            stride: 1920 * 4,
            pixel_format: perigee_protocol::PixelFormat::Bgra8,
            data: vec![0x22u8; 1920 * 1080 * 4],
            is_dmabuf_or_metal_handle: false,
        };
        let av1_1080p = prepare_worker_frame(&frame_1080p, HostCodec::Av1).unwrap();
        assert_eq!((av1_1080p.width, av1_1080p.height), (1920, 1080));
        assert_eq!(av1_1080p.stride, 1920 * 4);
        assert_eq!(av1_1080p.data.len(), 8_294_400);

        let raw_1080p = prepare_worker_frame(&frame_1080p, HostCodec::Raw).unwrap();
        assert!(raw_1080p.data.len() <= crate::RAW_FRAME_MAX_BYTES);
        assert!(raw_1080p.width < 1920 && raw_1080p.height < 1080);

        let frame_4k = crate::CapturedFrame {
            frame_index: 2,
            timestamp_us: 200,
            display_id: 1,
            width: 3840,
            height: 2160,
            stride: 3840 * 4,
            pixel_format: perigee_protocol::PixelFormat::Bgra8,
            data: vec![0x33u8; 3840 * 2160 * 4],
            is_dmabuf_or_metal_handle: false,
        };
        let av1_4k = prepare_worker_frame(&frame_4k, HostCodec::Av1).unwrap();
        assert_eq!((av1_4k.width, av1_4k.height), (3840, 2160));
        assert_eq!(av1_4k.stride, 3840 * 4);
        assert_eq!(av1_4k.data.len(), 33_177_600);

        let raw_4k = prepare_worker_frame(&frame_4k, HostCodec::Raw).unwrap();
        assert!(raw_4k.data.len() <= crate::RAW_FRAME_MAX_BYTES);
        assert!(raw_4k.width < 3840 && raw_4k.height < 2160);
    }

    #[test]
    fn test_live_and_follow_seat_default_to_av1_and_reject_raw() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();
        let empty_env = |_: &str| None;
        let raw_env = |k: &str| (k == "PERIGEE_CODEC").then(|| "raw".to_string());

        // Live and follow-seat default to AV1 via both parse_host_args and resolve_host_command.
        assert_eq!(
            parse_host_args(&s(&["--media", "live"]), HostOptions::default()).unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::Live,
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );
        assert_eq!(
            resolve_host_command(&s(&["--media", "live"]), empty_env).unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::Live,
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );
        assert_eq!(
            parse_host_args(&s(&["--media", "follow-seat"]), HostOptions::default()).unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::FollowSeat,
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );
        assert_eq!(
            resolve_host_command(&s(&["--media", "follow-seat"]), empty_env).unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::FollowSeat,
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );

        // Explicit raw on live or follow-seat via CLI or env returns Err.
        assert!(
            parse_host_args(
                &s(&["--media", "live", "--codec", "raw"]),
                HostOptions::default()
            )
            .is_err()
        );
        assert!(
            parse_host_args(
                &s(&["--media", "follow-seat", "--codec", "raw"]),
                HostOptions::default()
            )
            .is_err()
        );
        assert!(resolve_host_command(&s(&["--media", "follow-seat"]), raw_env).is_err());

        // PERIGEE_CODEC=raw overridden by explicit --codec av1 succeeds.
        assert_eq!(
            resolve_host_command(&s(&["--media", "follow-seat", "--codec", "av1"]), raw_env)
                .unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::FollowSeat,
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );

        // capture-worker defaults to AV1 and rejects --codec raw.
        assert_eq!(
            parse_host_args(&s(&["capture-worker"]), HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::CaptureWorker {
                output: 0,
                capture_mode: CaptureMode::Auto,
                codec: HostCodec::Av1,
            })
        );
        assert!(
            parse_host_args(
                &s(&["capture-worker", "--codec", "raw"]),
                HostOptions::default()
            )
            .is_err()
        );

        // Stand-in keeps Raw default and accepts explicit --codec av1.
        assert_eq!(
            resolve_host_command(&s(&["--media", "standin"]), empty_env).unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::StandIn,
                codec: HostCodec::Raw,
                ..HostOptions::default()
            })
        );
        assert_eq!(
            resolve_host_command(&s(&["--media", "standin", "--codec", "av1"]), empty_env).unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::StandIn,
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );
    }

    #[test]
    fn test_parse_codec_and_worker_broker_accept_h264_reject_raw() {
        let s = |xs: &[&str]| xs.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        let empty_env = |_: &str| None;
        let h264_env = |k: &str| {
            if k == "PERIGEE_CODEC" {
                Some("h264".to_string())
            } else {
                None
            }
        };

        assert!(HOST_USAGE.contains("--codec <av1|h264|raw>"));

        assert_eq!(
            parse_host_args(
                &s(&["--media", "live", "--codec", "h264"]),
                HostOptions::default()
            )
            .unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::Live,
                codec: HostCodec::H264,
                ..HostOptions::default()
            })
        );
        assert_eq!(
            resolve_host_command(&s(&["--media", "live"]), h264_env).unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::Live,
                codec: HostCodec::H264,
                ..HostOptions::default()
            })
        );
        assert_eq!(
            resolve_host_command(&s(&["--media", "standin", "--codec", "h264"]), empty_env)
                .unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::StandIn,
                codec: HostCodec::H264,
                ..HostOptions::default()
            })
        );
        assert_eq!(
            parse_host_args(
                &s(&["capture-worker", "--codec", "h264"]),
                HostOptions::default()
            )
            .unwrap(),
            HostCommand::Tool(HostTool::CaptureWorker {
                output: 0,
                capture_mode: CaptureMode::Auto,
                codec: HostCodec::H264,
            })
        );

        assert!(
            parse_host_args(
                &s(&["--media", "live", "--codec", "raw"]),
                HostOptions::default()
            )
            .is_err()
        );
        assert!(
            parse_host_args(
                &s(&["capture-worker", "--codec", "raw"]),
                HostOptions::default()
            )
            .is_err()
        );

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            assert_eq!(
                worker_frame_budget_and_interval(HostCodec::H264),
                worker_frame_budget_and_interval(HostCodec::Av1)
            );
        }
    }

    #[test]
    fn test_follow_seat_cli_parsing_and_usage_mentions_windows() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();

        assert_eq!(
            parse_host_args(&s(&["--media", "follow-seat"]), HostOptions::default()).unwrap(),
            HostCommand::Run(HostOptions {
                media: MediaMode::FollowSeat,
                codec: HostCodec::Av1,
                ..HostOptions::default()
            })
        );
        assert_eq!(
            parse_host_args(
                &s(&["capture-worker", "--output", "1", "--codec", "h264"]),
                HostOptions::default(),
            )
            .unwrap(),
            HostCommand::Tool(HostTool::CaptureWorker {
                output: 1,
                capture_mode: CaptureMode::Auto,
                codec: HostCodec::H264,
            })
        );
        assert!(HOST_USAGE.contains("follow-seat"));
        assert!(HOST_USAGE.contains("Linux"));
        assert!(HOST_USAGE.contains("seat0"));
        assert!(HOST_USAGE.contains("Windows"));
        assert!(HOST_USAGE.contains("WTS"));
    }

    #[test]
    fn test_encode_captured_frame_ppm_formats_bgra_frame() {
        // 2x2 BGRA8 frame, stride 8 (2 pixels * 4 bytes per row).
        // Pixels in (B, G, R, A) order:
        // (0,0): (10, 20, 30, 255) -> RGB (30, 20, 10)
        // (1,0): (40, 50, 60, 255) -> RGB (60, 50, 40)
        // (0,1): (70, 80, 90, 255) -> RGB (90, 80, 70)
        // (1,1): (100, 110, 120, 255) -> RGB (120, 110, 100)
        let frame = CapturedFrame {
            frame_index: 1,
            timestamp_us: 0,
            display_id: 0,
            width: 2,
            height: 2,
            stride: 8,
            pixel_format: perigee_protocol::PixelFormat::Bgra8,
            data: vec![
                10, 20, 30, 255, 40, 50, 60, 255, // row 0
                70, 80, 90, 255, 100, 110, 120, 255, // row 1
            ],
            is_dmabuf_or_metal_handle: false,
        };

        let ppm = encode_captured_frame_ppm(&frame).expect("BGRA8 frame should encode to PPM");
        let header = b"P6\n2 2\n255\n";
        assert_eq!(&ppm[..header.len()], header);
        assert_eq!(
            &ppm[header.len()..],
            &[30, 20, 10, 60, 50, 40, 90, 80, 70, 120, 110, 100]
        );
    }

    #[test]
    fn test_host_options_default_bind_addr_matches_constant() {
        assert_eq!(
            HostOptions::default().bind_addr.to_string(),
            DEFAULT_BIND_ADDR
        );
    }

    #[test]
    fn test_parse_virtual_display_subcommands() {
        let s = |xs: &[&str]| xs.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();

        // `virtual-display create` defaults.
        assert_eq!(
            parse_host_args(&s(&["virtual-display", "create"]), HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::VirtualDisplayCreate {
                name: crate::headless::DEFAULT_VKMS_DEVICE_NAME.to_string(),
                width: crate::headless::DEFAULT_VIRTUAL_DISPLAY_WIDTH,
                height: crate::headless::DEFAULT_VIRTUAL_DISPLAY_HEIGHT,
                refresh_rate_hz: crate::headless::DEFAULT_VIRTUAL_DISPLAY_REFRESH_HZ,
            })
        );

        // `virtual-display create` with explicit flags.
        assert_eq!(
            parse_host_args(
                &s(&[
                    "virtual-display",
                    "create",
                    "--name",
                    "headless_1",
                    "--width",
                    "2560",
                    "--height",
                    "1440",
                    "--refresh",
                    "120",
                ]),
                HostOptions::default(),
            )
            .unwrap(),
            HostCommand::Tool(HostTool::VirtualDisplayCreate {
                name: "headless_1".to_string(),
                width: 2560,
                height: 1440,
                refresh_rate_hz: 120,
            })
        );

        // `virtual-display remove` default and explicit `--name`.
        assert_eq!(
            parse_host_args(&s(&["virtual-display", "remove"]), HostOptions::default()).unwrap(),
            HostCommand::Tool(HostTool::VirtualDisplayRemove {
                name: crate::headless::DEFAULT_VKMS_DEVICE_NAME.to_string(),
            })
        );
        assert_eq!(
            parse_host_args(
                &s(&["virtual-display", "remove", "--name", "headless_1"]),
                HostOptions::default(),
            )
            .unwrap(),
            HostCommand::Tool(HostTool::VirtualDisplayRemove {
                name: "headless_1".to_string(),
            })
        );

        // Reject missing/unknown subcommands and invalid flags/values.
        assert!(parse_host_args(&s(&["virtual-display"]), HostOptions::default()).is_err());
        assert!(
            parse_host_args(&s(&["virtual-display", "status"]), HostOptions::default()).is_err()
        );
        assert!(
            parse_host_args(
                &s(&["virtual-display", "create", "--width", "not-a-number"]),
                HostOptions::default(),
            )
            .is_err()
        );
        assert!(
            parse_host_args(
                &s(&["virtual-display", "create", "--height", "0"]),
                HostOptions::default(),
            )
            .is_err()
        );
        assert!(
            parse_host_args(
                &s(&["virtual-display", "create", "--refresh", "999"]),
                HostOptions::default(),
            )
            .is_err()
        );
        assert!(
            parse_host_args(
                &s(&["virtual-display", "remove", "--unknown"]),
                HostOptions::default(),
            )
            .is_err()
        );
        assert!(HOST_USAGE.contains("virtual-display create"));
        assert!(HOST_USAGE.contains("virtual-display remove"));
    }

    #[test]
    fn test_worker_resize_queue_latest_wins_wakeup_and_dispatch() {
        // (a) Latest-wins replacement semantics.
        let queue = WorkerResizeQueue::new();
        let req1 = WorkerResizeRequest {
            request_id: 1,
            monitor_id: 1,
            width: 1280,
            height: 720,
            scale_factor: 1.0,
        };
        let req2 = WorkerResizeRequest {
            request_id: 2,
            monitor_id: 1,
            width: 1920,
            height: 1080,
            scale_factor: 1.25,
        };
        assert_eq!(queue.push_latest(req1), None);
        assert_eq!(queue.push_latest(req2), Some(req1));
        assert_eq!(queue.take(), Some(req2));
        assert_eq!(queue.take(), None);

        // (b1) Prompt wakeup on push_latest from another thread.
        let req3 = WorkerResizeRequest {
            request_id: 3,
            monitor_id: 1,
            width: 1600,
            height: 900,
            scale_factor: 1.0,
        };
        let producer_queue = queue.clone();
        let producer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            let _ = producer_queue.push_latest(req3);
        });
        let start = std::time::Instant::now();
        let received = queue.wait_timeout(Duration::from_secs(2));
        let elapsed = start.elapsed();
        producer.join().unwrap();
        assert_eq!(received, Some(req3));
        assert!(
            elapsed < Duration::from_secs(1),
            "wait_timeout should wake promptly on push_latest, took {elapsed:?}"
        );

        // (b2) Prompt wakeup on notify_stop from another thread.
        let stop_queue = WorkerResizeQueue::new();
        let stopper_queue = stop_queue.clone();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            stopper_queue.notify_stop();
        });
        let stop_start = std::time::Instant::now();
        let stop_received = stop_queue.wait_timeout(Duration::from_secs(2));
        let stop_elapsed = stop_start.elapsed();
        stopper.join().unwrap();
        assert_eq!(stop_received, None);
        assert!(
            stop_elapsed < Duration::from_secs(1),
            "wait_timeout should wake promptly on notify_stop, took {stop_elapsed:?}"
        );

        // (c) handle_worker_resize_request dispatches valid resizes and maps errors to Unsupported.
        let mut capturer = crate::StandInCapturer::new(
            crate::CaptureBackendType::WindowsDxgi,
            1,
            crate::STANDIN_FRAME_WIDTH,
            crate::STANDIN_FRAME_HEIGHT,
        );
        let valid_req = WorkerResizeRequest {
            request_id: 10,
            monitor_id: 1,
            width: 1024,
            height: 768,
            scale_factor: 1.5,
        };
        let valid_result = handle_worker_resize_request(&mut capturer, &valid_req);
        assert_eq!(valid_result.request_id, 10);
        match valid_result.outcome {
            ResizeOutcome::Applied(monitors) => {
                assert_eq!(monitors.len(), 1);
                assert_eq!(monitors[0].width, 1024);
                assert_eq!(monitors[0].height, 768);
                assert!((monitors[0].scale_factor - 1.5).abs() < f32::EPSILON);
            }
            other => panic!("expected ResizeOutcome::Applied, got {other:?}"),
        }

        let invalid_req = WorkerResizeRequest {
            request_id: 11,
            monitor_id: 1,
            width: 100,
            height: 768,
            scale_factor: 1.0,
        };
        let invalid_result = handle_worker_resize_request(&mut capturer, &invalid_req);
        assert_eq!(invalid_result.request_id, 11);
        match invalid_result.outcome {
            ResizeOutcome::Unsupported(reason) => {
                assert!(
                    !reason.is_empty(),
                    "expected non-empty unsupported reason for invalid width"
                );
            }
            other => panic!("expected ResizeOutcome::Unsupported, got {other:?}"),
        }
    }
}
