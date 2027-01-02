//! Argument parsing for the `perigee` command-line tool.

use std::fmt;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use perigee_common::{ConnectionProfile, ProfileStore, ScalingMode, parse_scaling_mode};
use perigee_host::{HostCommand, HostOptions, parse_host_args, resolve_host_command};
use perigee_net::{
    ClientAuth, DEFAULT_PAIRING_PORT, IDENTITY_FILE_NAME, KNOWN_HOSTS_FILE_NAME, NODE_KEY_LEN,
    NodeIdentity, TrustedKeys, begin_os_enrollment, default_config_dir, node_key_from_hex,
    node_key_to_hex, pair_with_code,
};
use zeroize::Zeroizing;

/// Usage text for `perigee --help`.
pub const USAGE: &str = "\
Usage:
  perigee                           Open interactive TUI on a TTY (prints usage when non-interactive)
  perigee tui [--config-dir DIR]
  perigee connect <PROFILE|HOST[:PORT]> [--host-key KEY] [--config-dir DIR] [--interface NAME]
                  [--for SECONDS] [--timeout SECONDS] [--reconnect | --no-reconnect]
                  [--scaling <letterbox|native>] [--window]
  perigee profile list [--config-dir DIR]
  perigee profile add <NAME> <HOST[:PORT]> [--group GROUP] [--interface NAME]
                      [--reconnect | --no-reconnect] [--scaling <letterbox|native>]
                      [--config-dir DIR]
  perigee profile edit <ID|NAME> [--name NAME] [--host HOST[:PORT]] [--group GROUP]
                       [--interface NAME | --clear-interface] [--reconnect | --no-reconnect]
                       [--scaling <letterbox|native>] [--config-dir DIR]
  perigee profile remove <ID|NAME> [--config-dir DIR]
  perigee profile export [--output FILE] [--config-dir DIR]
  perigee profile import <FILE> [--config-dir DIR]
  perigee identity [--config-dir DIR]
  perigee trust add <HOST[:PORT]> <KEY> [--config-dir DIR]
  perigee trust list [--config-dir DIR]
  perigee trust remove <HOST[:PORT]> [--config-dir DIR]
  perigee pair <HOST[:PORT]> --code <XXX-XXX> [--label NAME] [--pair-port PORT]
               [--save-profile NAME] [--config-dir DIR]
  perigee pair <HOST[:PORT]> --os-login [--user USER] [--yes-sas SAS] [--label NAME]
               [--pair-port PORT] [--save-profile NAME] [--config-dir DIR]
  perigee host [--bind ADDR] [--interface NAME] [--name NODE] [--config-dir DIR]
  perigee host identity | host trust add <KEY> <LABEL> | host trust list | host trust remove <KEY>
  perigee --help
  perigee --version

Subcommands:
  tui        Open the interactive terminal UI for saved connections, pairing, and trust
  connect    Open a client session to a saved profile or <HOST[:PORT]> and print live status
  profile    Manage saved connection profiles in profiles.json (list|add|edit|remove|export|import)
  identity   Print this machine's node key (created on first use)
  trust      Pin a host's node key for a <HOST[:PORT]> target, list or remove pins
  pair       Pair with a host using a 6-digit PAKE code (--code) or SAS-confirmed OS login
             (--os-login): the host trusts this machine and this machine pins the host
  host       Run an embedded Perigee host daemon (accepts perigee-host flags)

Connect options:
  --host-key <KEY>       Host node key to pin (default: the pin saved with perigee trust add)
  --config-dir <DIR>     Directory holding identity.key, known_hosts, and profiles.json
                         (default: PERIGEE_CONFIG_DIR, else ~/.config/perigee)
  --interface <NAME>     Bind outbound socket to network/VPN interface or IP NAME
  --for <SECONDS>        Disconnect cleanly after whole SECONDS have elapsed
  --timeout <SECONDS>    Handshake timeout in whole SECONDS (default: 5)
  --reconnect            Enable automatic reconnect (overrides saved profile setting)
  --no-reconnect         Disable automatic reconnect (overrides saved profile setting)
  --scaling <MODE>       Resolution scaling mode: letterbox (default) or native
                         (overrides saved profile setting)
  --dump-frame <FILE>    Write the first received frame to FILE as a PPM (raw frames only)
  --window               Open a bare wgpu viewer window to display the live remote desktop

Host options:
  --bind <ADDR>          UDP socket bind address (default: 127.0.0.1:4433)
  --interface <NAME>     Bind exclusively to network/VPN interface NAME (fails closed)
  --name <NODE>          Host node identifier (default: perigee-host-node)
  --config-dir <DIR>     Directory holding identity.key and trusted_clients
  --media <MODE>         standin (default), live or follow-seat (see perigee-host --help)
  --codec <CODEC>        av1 (default for live/follow-seat), h264, or raw (standin only; see perigee-host --help)

General options:
  -h, --help             Print this help text and exit
  -V, --version          Print version information and exit

Pair with a 6-digit code (run `perigee-host pair` on the host):
  on the client:  perigee pair <HOST[:PORT]> --code <XXX-XXX> [--save-profile <NAME>]

Or enroll with your OS login on the host (confirming the Host SAS before entering password):
  on the client:  perigee pair <HOST[:PORT]> --os-login [--user <USER>] [--save-profile <NAME>]

For scripted/offline key pinning (escape hatch):
  on the host:    perigee-host identity            -> give KEY to the client
  on the client:  perigee trust add <HOST[:PORT]> <KEY>
  on the client:  perigee identity                 -> give KEY to the host
  on the host:    perigee-host trust add <KEY> <LABEL>";

/// Parsed arguments for `perigee connect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectArgs {
    pub target: String,
    pub interface: Option<String>,
    pub run_for: Option<Duration>,
    pub handshake_timeout: Duration,
    /// Host node key from `--host-key`; `None` uses the `known_hosts` pin for `target`.
    pub host_key: Option<[u8; NODE_KEY_LEN]>,
    pub config_dir: Option<PathBuf>,
    /// Write the first received frame to this PPM file (`--dump-frame`).
    pub dump_frame: Option<PathBuf>,
    /// Open a bare `wgpu` viewer window (`--window`).
    pub window: bool,
    /// Override automatic reconnect behavior (`--reconnect` / `--no-reconnect`).
    pub auto_reconnect: Option<bool>,
    /// Override viewer resolution scaling mode (`--scaling <letterbox|native>`).
    pub scaling_mode: Option<ScalingMode>,
}

/// A `perigee profile` management subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileCommand {
    /// List all saved connection profiles.
    List { config_dir: Option<PathBuf> },
    /// Add a new connection profile.
    Add {
        config_dir: Option<PathBuf>,
        name: String,
        host: String,
        group: Option<String>,
        interface: Option<String>,
        auto_reconnect: bool,
        scaling_mode: ScalingMode,
    },
    /// Edit an existing connection profile by ID or friendly name.
    Edit {
        config_dir: Option<PathBuf>,
        id_or_name: String,
        name: Option<String>,
        host: Option<String>,
        group: Option<String>,
        interface: Option<Option<String>>,
        auto_reconnect: Option<bool>,
        scaling_mode: Option<ScalingMode>,
    },
    /// Remove an existing connection profile by ID or friendly name.
    Remove {
        config_dir: Option<PathBuf>,
        id_or_name: String,
    },
    /// Export saved profiles as JSON (to stdout or `--output FILE`).
    Export {
        config_dir: Option<PathBuf>,
        output: Option<PathBuf>,
    },
    /// Import profiles from a JSON file.
    Import {
        config_dir: Option<PathBuf>,
        input: PathBuf,
    },
}

/// Connect target and options after resolving a saved profile name or ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConnectTarget {
    pub target: String,
    pub interface: Option<String>,
    pub auto_reconnect: bool,
    pub scaling_mode: ScalingMode,
    pub profile_name: Option<String>,
}

/// A `perigee` client key-management subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientAdmin {
    /// Print this machine's node key.
    Identity { config_dir: Option<PathBuf> },
    /// Pin `key` as the host key for connect target `target`.
    TrustAdd {
        config_dir: Option<PathBuf>,
        target: String,
        key: [u8; NODE_KEY_LEN],
    },
    /// List pinned host keys.
    TrustList { config_dir: Option<PathBuf> },
    /// Remove the pin for connect target `target`.
    TrustRemove {
        config_dir: Option<PathBuf>,
        target: String,
    },
}

/// Authentication method for `perigee pair`.
#[derive(Clone, PartialEq, Eq)]
pub enum ClientPairMethod {
    /// Pair using a 6-digit SPAKE2-Ed25519 PAKE code (`--code <XXX-XXX>`).
    Code(Zeroizing<String>),
    /// Enroll using SAS-confirmed OS login credentials (`--os-login`).
    OsLogin {
        username: Option<String>,
        yes_sas: Option<String>,
    },
}

impl fmt::Debug for ClientPairMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code(_) => f.debug_tuple("Code").field(&"<redacted>").finish(),
            Self::OsLogin { username, yes_sas } => f
                .debug_struct("OsLogin")
                .field("username", username)
                .field("yes_sas", yes_sas)
                .finish(),
        }
    }
}

/// Parsed arguments for `perigee pair`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientPairArgs {
    /// Connect target the host key is pinned for (default port 4433).
    pub target: String,
    /// Pairing method (`--code <XXX-XXX>` or `--os-login`).
    pub method: ClientPairMethod,
    /// Name the host lists this machine under in `trusted_clients`.
    pub label: String,
    /// TCP port of the host's pairing window (default 4434).
    pub pair_port: u16,
    /// Optional friendly profile name to upsert in `profiles.json` on pairing success.
    pub save_profile: Option<String>,
    pub config_dir: Option<PathBuf>,
}

/// Parsed arguments for `perigee tui`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiArgs {
    pub config_dir: Option<PathBuf>,
}

/// Top-level command parsed from `perigee` CLI arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Tui(TuiArgs),
    Connect(ConnectArgs),
    Profile(ProfileCommand),
    Admin(ClientAdmin),
    Pair(ClientPairArgs),
    Host(HostCommand),
    Help,
    Version,
}

/// Parses `perigee` command-line arguments (`args` excludes the program name).
pub fn parse_cli_args(args: &[String], host_base: HostOptions) -> Result<CliCommand> {
    let Some(first) = args.first().map(String::as_str) else {
        return Ok(CliCommand::Help);
    };

    match first {
        "-h" | "--help" => Ok(CliCommand::Help),
        "-V" | "--version" => Ok(CliCommand::Version),
        "tui" => parse_tui_args(&args[1..]),
        "host" => {
            let cmd = parse_host_args(&args[1..], host_base)?;
            Ok(CliCommand::Host(cmd))
        }
        "connect" => parse_connect_args(&args[1..]),
        "profile" => parse_profile_args(&args[1..]).map(CliCommand::Profile),
        "pair" => parse_pair_args(&args[1..]).map(CliCommand::Pair),
        "identity" | "trust" => parse_client_admin(args).map(CliCommand::Admin),
        other => bail!("unknown command '{other}'; run perigee --help"),
    }
}

/// Resolves the `perigee` command line. Only `perigee host` (a run) reads the host
/// environment variables (through `get`); help, version and `connect` never do.
pub fn resolve_cli_command(
    args: &[String],
    get: impl Fn(&str) -> Option<String>,
) -> Result<CliCommand> {
    match parse_cli_args(args, HostOptions::default())? {
        CliCommand::Host(HostCommand::Run(_)) => {
            Ok(CliCommand::Host(resolve_host_command(&args[1..], get)?))
        }
        other => Ok(other),
    }
}

/// Resolves the `perigee` command line with interactive TTY awareness.
///
/// When invoked with no arguments on an interactive terminal and `PERIGEE_SMOKE_TEST` is unset,
/// launches the interactive TUI (`CliCommand::Tui`). Otherwise delegates to
/// [`resolve_cli_command`] so non-TTY invocations and smoke tests print usage and exit `0`.
pub fn resolve_cli_command_with_tty<F>(
    args: &[String],
    get_env: F,
    is_interactive_tty: bool,
) -> Result<CliCommand>
where
    F: Fn(&str) -> Option<String>,
{
    if args.is_empty() && is_interactive_tty && get_env("PERIGEE_SMOKE_TEST").is_none() {
        return Ok(CliCommand::Tui(TuiArgs { config_dir: None }));
    }
    resolve_cli_command(args, get_env)
}

fn parse_tui_args(args: &[String]) -> Result<CliCommand> {
    let mut config_dir: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "-V" | "--version" => return Ok(CliCommand::Version),
            "--config-dir" => {
                let val = next_flag_value(args, i, "--config-dir")?;
                config_dir = Some(PathBuf::from(val));
                i += 2;
            }
            arg => bail!("unknown tui argument '{arg}'; usage: perigee tui [--config-dir DIR]"),
        }
    }
    Ok(CliCommand::Tui(TuiArgs { config_dir }))
}

fn parse_connect_args(args: &[String]) -> Result<CliCommand> {
    let mut target: Option<String> = None;
    let mut interface: Option<String> = None;
    let mut run_for: Option<Duration> = None;
    let mut handshake_timeout = perigee_client::DEFAULT_HANDSHAKE_TIMEOUT;
    let mut host_key: Option<[u8; NODE_KEY_LEN]> = None;
    let mut config_dir: Option<PathBuf> = None;
    let mut dump_frame: Option<PathBuf> = None;
    let mut window = false;
    let mut auto_reconnect: Option<bool> = None;
    let mut scaling_mode: Option<ScalingMode> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "-V" | "--version" => return Ok(CliCommand::Version),
            "--window" => {
                window = true;
                i += 1;
            }
            "--reconnect" => {
                if auto_reconnect == Some(false) {
                    bail!("--reconnect cannot be used with --no-reconnect");
                }
                auto_reconnect = Some(true);
                i += 1;
            }
            "--no-reconnect" => {
                if auto_reconnect == Some(true) {
                    bail!("--no-reconnect cannot be used with --reconnect");
                }
                auto_reconnect = Some(false);
                i += 1;
            }
            "--scaling" => {
                let val = next_flag_value(args, i, "--scaling")?;
                scaling_mode = Some(parse_scaling_mode(val).context("invalid --scaling value")?);
                i += 2;
            }
            "--interface" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--interface needs a value"))?;
                if val.is_empty() {
                    bail!("--interface needs a value");
                }
                interface = Some(val.clone());
                i += 2;
            }
            "--dump-frame" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--dump-frame needs a file path"))?;
                if val.is_empty() {
                    bail!("--dump-frame needs a file path");
                }
                dump_frame = Some(PathBuf::from(val));
                i += 2;
            }
            "--for" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--for needs a value in whole seconds"))?;
                let secs: u64 = val.parse().with_context(|| {
                    format!("invalid --for value '{val}': expected whole seconds")
                })?;
                run_for = Some(Duration::from_secs(secs));
                i += 2;
            }
            "--timeout" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--timeout needs a value in whole seconds"))?;
                let secs: u64 = val.parse().with_context(|| {
                    format!("invalid --timeout value '{val}': expected whole seconds")
                })?;
                handshake_timeout = Duration::from_secs(secs);
                i += 2;
            }
            "--host-key" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| anyhow!("--host-key needs a value"))?;
                host_key = Some(node_key_from_hex(val).context("invalid --host-key")?);
                i += 2;
            }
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
            arg if arg.starts_with('-') => {
                bail!("unknown connect option '{arg}'; run perigee --help");
            }
            positional => {
                if target.is_some() {
                    bail!("unexpected extra argument '{positional}'; connect takes one target");
                }
                if positional.trim().is_empty() {
                    bail!("connect needs a target, e.g. perigee connect 192.0.2.10:4433");
                }
                target = Some(positional.to_string());
                i += 1;
            }
        }
    }

    let Some(target) = target else {
        bail!("connect needs a target, e.g. perigee connect 192.0.2.10:4433");
    };

    if window && dump_frame.is_some() {
        bail!("--dump-frame cannot be used with --window");
    }

    Ok(CliCommand::Connect(ConnectArgs {
        target,
        interface,
        run_for,
        handshake_timeout,
        host_key,
        config_dir,
        dump_frame,
        window,
        auto_reconnect,
        scaling_mode,
    }))
}

fn next_flag_value<'a>(args: &'a [String], index: usize, flag: &str) -> Result<&'a str> {
    match args.get(index + 1) {
        Some(val) if !val.trim().is_empty() => Ok(val.as_str()),
        _ => bail!("{flag} needs a value"),
    }
}

fn parse_profile_args(args: &[String]) -> Result<ProfileCommand> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        bail!("usage: perigee profile list | add | edit | remove | export | import");
    };
    let rest = &args[1..];
    match subcommand {
        "list" => {
            let mut config_dir = None;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--config-dir" => {
                        let val = next_flag_value(rest, i, "--config-dir")?;
                        config_dir = Some(PathBuf::from(val));
                        i += 2;
                    }
                    arg => bail!(
                        "unexpected argument '{arg}'; usage: perigee profile list [--config-dir DIR]"
                    ),
                }
            }
            Ok(ProfileCommand::List { config_dir })
        }
        "add" => {
            let mut config_dir = None;
            let mut group = None;
            let mut interface = None;
            let mut auto_reconnect: Option<bool> = None;
            let mut scaling_mode = ScalingMode::Letterbox;
            let mut positional: Vec<&str> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--config-dir" => {
                        let val = next_flag_value(rest, i, "--config-dir")?;
                        config_dir = Some(PathBuf::from(val));
                        i += 2;
                    }
                    "--group" => {
                        let val = next_flag_value(rest, i, "--group")?;
                        group = Some(val.to_string());
                        i += 2;
                    }
                    "--interface" => {
                        let val = next_flag_value(rest, i, "--interface")?;
                        interface = Some(val.to_string());
                        i += 2;
                    }
                    "--reconnect" => {
                        if auto_reconnect == Some(false) {
                            bail!("--reconnect cannot be used with --no-reconnect");
                        }
                        auto_reconnect = Some(true);
                        i += 1;
                    }
                    "--no-reconnect" => {
                        if auto_reconnect == Some(true) {
                            bail!("--no-reconnect cannot be used with --reconnect");
                        }
                        auto_reconnect = Some(false);
                        i += 1;
                    }
                    "--scaling" => {
                        let val = next_flag_value(rest, i, "--scaling")?;
                        scaling_mode =
                            parse_scaling_mode(val).context("invalid --scaling value")?;
                        i += 2;
                    }
                    arg if arg.starts_with('-') => {
                        bail!("unknown profile add option '{arg}'; run perigee --help");
                    }
                    arg => {
                        positional.push(arg);
                        i += 1;
                    }
                }
            }
            let [name, host] = positional.as_slice() else {
                bail!(
                    "usage: perigee profile add <NAME> <HOST[:PORT]> [--group GROUP] [--interface NAME] [--reconnect | --no-reconnect] [--scaling <letterbox|native>] [--config-dir DIR]"
                );
            };
            Ok(ProfileCommand::Add {
                config_dir,
                name: (*name).to_string(),
                host: (*host).to_string(),
                group,
                interface,
                auto_reconnect: auto_reconnect.unwrap_or(true),
                scaling_mode,
            })
        }
        "edit" => {
            let mut config_dir = None;
            let mut name = None;
            let mut host = None;
            let mut group = None;
            let mut interface: Option<Option<String>> = None;
            let mut auto_reconnect: Option<bool> = None;
            let mut scaling_mode: Option<ScalingMode> = None;
            let mut positional: Vec<&str> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--config-dir" => {
                        let val = next_flag_value(rest, i, "--config-dir")?;
                        config_dir = Some(PathBuf::from(val));
                        i += 2;
                    }
                    "--name" => {
                        let val = next_flag_value(rest, i, "--name")?;
                        name = Some(val.to_string());
                        i += 2;
                    }
                    "--host" => {
                        let val = next_flag_value(rest, i, "--host")?;
                        host = Some(val.to_string());
                        i += 2;
                    }
                    "--group" => {
                        let val = next_flag_value(rest, i, "--group")?;
                        group = Some(val.to_string());
                        i += 2;
                    }
                    "--interface" => {
                        if matches!(interface, Some(None)) {
                            bail!("--interface cannot be used with --clear-interface");
                        }
                        let val = next_flag_value(rest, i, "--interface")?;
                        interface = Some(Some(val.to_string()));
                        i += 2;
                    }
                    "--clear-interface" => {
                        if matches!(interface, Some(Some(_))) {
                            bail!("--clear-interface cannot be used with --interface");
                        }
                        interface = Some(None);
                        i += 1;
                    }
                    "--reconnect" => {
                        if auto_reconnect == Some(false) {
                            bail!("--reconnect cannot be used with --no-reconnect");
                        }
                        auto_reconnect = Some(true);
                        i += 1;
                    }
                    "--no-reconnect" => {
                        if auto_reconnect == Some(true) {
                            bail!("--no-reconnect cannot be used with --reconnect");
                        }
                        auto_reconnect = Some(false);
                        i += 1;
                    }
                    "--scaling" => {
                        let val = next_flag_value(rest, i, "--scaling")?;
                        scaling_mode =
                            Some(parse_scaling_mode(val).context("invalid --scaling value")?);
                        i += 2;
                    }
                    arg if arg.starts_with('-') => {
                        bail!("unknown profile edit option '{arg}'; run perigee --help");
                    }
                    arg => {
                        positional.push(arg);
                        i += 1;
                    }
                }
            }
            let [id_or_name] = positional.as_slice() else {
                bail!(
                    "usage: perigee profile edit <ID|NAME> [--name NAME] [--host HOST[:PORT]] [--group GROUP] [--interface NAME | --clear-interface] [--reconnect | --no-reconnect] [--scaling <letterbox|native>] [--config-dir DIR]"
                );
            };
            Ok(ProfileCommand::Edit {
                config_dir,
                id_or_name: (*id_or_name).to_string(),
                name,
                host,
                group,
                interface,
                auto_reconnect,
                scaling_mode,
            })
        }
        "remove" => {
            let mut config_dir = None;
            let mut positional: Vec<&str> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--config-dir" => {
                        let val = next_flag_value(rest, i, "--config-dir")?;
                        config_dir = Some(PathBuf::from(val));
                        i += 2;
                    }
                    arg if arg.starts_with('-') => {
                        bail!("unknown profile remove option '{arg}'; run perigee --help");
                    }
                    arg => {
                        positional.push(arg);
                        i += 1;
                    }
                }
            }
            let [id_or_name] = positional.as_slice() else {
                bail!("usage: perigee profile remove <ID|NAME> [--config-dir DIR]");
            };
            Ok(ProfileCommand::Remove {
                config_dir,
                id_or_name: (*id_or_name).to_string(),
            })
        }
        "export" => {
            let mut config_dir = None;
            let mut output = None;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--config-dir" => {
                        let val = next_flag_value(rest, i, "--config-dir")?;
                        config_dir = Some(PathBuf::from(val));
                        i += 2;
                    }
                    "--output" => {
                        let val = next_flag_value(rest, i, "--output")?;
                        output = Some(PathBuf::from(val));
                        i += 2;
                    }
                    arg => bail!(
                        "unexpected argument '{arg}'; usage: perigee profile export [--output FILE] [--config-dir DIR]"
                    ),
                }
            }
            Ok(ProfileCommand::Export { config_dir, output })
        }
        "import" => {
            let mut config_dir = None;
            let mut positional: Vec<&str> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--config-dir" => {
                        let val = next_flag_value(rest, i, "--config-dir")?;
                        config_dir = Some(PathBuf::from(val));
                        i += 2;
                    }
                    arg if arg.starts_with('-') => {
                        bail!("unknown profile import option '{arg}'; run perigee --help");
                    }
                    arg => {
                        positional.push(arg);
                        i += 1;
                    }
                }
            }
            let [input] = positional.as_slice() else {
                bail!("usage: perigee profile import <FILE> [--config-dir DIR]");
            };
            if input.trim().is_empty() {
                bail!("profile import needs a file path");
            }
            Ok(ProfileCommand::Import {
                config_dir,
                input: PathBuf::from(input),
            })
        }
        other => bail!(
            "unknown profile subcommand '{other}'; usage: perigee profile list | add | edit | remove | export | import"
        ),
    }
}

fn parse_client_admin(args: &[String]) -> Result<ClientAdmin> {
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
            arg if arg.starts_with('-') => bail!("unknown argument '{arg}'; run perigee --help"),
            arg => {
                positional.push(arg);
                i += 1;
            }
        }
    }
    match positional.as_slice() {
        ["identity"] => Ok(ClientAdmin::Identity { config_dir }),
        ["trust", "list"] => Ok(ClientAdmin::TrustList { config_dir }),
        ["trust", "add", target, key] => Ok(ClientAdmin::TrustAdd {
            config_dir,
            target: (*target).to_string(),
            key: node_key_from_hex(key)?,
        }),
        ["trust", "remove", target] => Ok(ClientAdmin::TrustRemove {
            config_dir,
            target: (*target).to_string(),
        }),
        _ => bail!(
            "usage: perigee identity | trust add <HOST[:PORT]> <KEY> | trust list | trust remove <HOST[:PORT]>"
        ),
    }
}

fn default_client_label_from(candidate: Option<&str>) -> String {
    if let Some(raw) = candidate {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !trimmed.chars().any(char::is_whitespace) {
            return trimmed.to_string();
        }
    }
    "perigee-client".to_string()
}

fn default_client_label() -> String {
    let candidate = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok());
    default_client_label_from(candidate.as_deref())
}

fn normalize_host_sas(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| *c != '-' && !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn parse_pair_args(args: &[String]) -> Result<ClientPairArgs> {
    let mut code: Option<Zeroizing<String>> = None;
    let mut os_login = false;
    let mut username: Option<String> = None;
    let mut yes_sas: Option<String> = None;
    let mut label: Option<String> = None;
    let mut pair_port = DEFAULT_PAIRING_PORT;
    let mut save_profile: Option<String> = None;
    let mut config_dir: Option<PathBuf> = None;
    let mut positional: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if !flag.starts_with('-') {
            positional.push(flag);
            i += 1;
            continue;
        }
        if flag == "--password" || flag.starts_with("--password=") {
            bail!(
                "--password is not supported for security reasons (passwords must never appear in process arguments); omit it to enter the password interactively"
            );
        }
        if flag == "--os-login" {
            os_login = true;
            i += 1;
            continue;
        }
        if !matches!(
            flag,
            "--code"
                | "--user"
                | "--yes-sas"
                | "--label"
                | "--pair-port"
                | "--save-profile"
                | "--config-dir"
        ) {
            bail!("unknown argument '{flag}'; run perigee --help");
        }
        let value = match args.get(i + 1) {
            Some(v) if !v.is_empty() => v.as_str(),
            _ => bail!("{flag} needs a value"),
        };
        match flag {
            "--code" => code = Some(Zeroizing::new(value.to_string())),
            "--user" => username = Some(value.to_string()),
            "--yes-sas" => yes_sas = Some(value.to_string()),
            "--label" => {
                let trimmed = value.trim();
                if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
                    bail!("--label must be non-empty and contain no whitespace");
                }
                label = Some(trimmed.to_string());
            }
            "--pair-port" => {
                pair_port = value
                    .parse()
                    .with_context(|| format!("invalid --pair-port '{value}'"))?;
            }
            "--save-profile" => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    bail!("--save-profile must not be empty");
                }
                save_profile = Some(trimmed.to_string());
            }
            _ => config_dir = Some(PathBuf::from(value)),
        }
        i += 2;
    }

    let [target] = positional.as_slice() else {
        if positional.len() > 1 {
            bail!(
                "positional <HOST_KEY> <SECRET> arguments are no longer accepted; use `perigee pair <HOST[:PORT]> --code <XXX-XXX>` or `--os-login` (or `perigee trust add <HOST[:PORT]> <KEY>` for manual key pinning)"
            );
        }
        bail!(
            "usage: perigee pair <HOST[:PORT]> (--code <XXX-XXX> | --os-login [--user USER] [--yes-sas SAS]) [--label NAME] [--pair-port PORT] [--save-profile NAME] [--config-dir DIR]"
        );
    };

    let method = match (code, os_login) {
        (Some(_), true) => bail!("cannot combine --code and --os-login; choose one pairing method"),
        (None, false) => bail!("perigee pair requires either --code <XXX-XXX> or --os-login"),
        (Some(code), false) => {
            if username.is_some() || yes_sas.is_some() {
                bail!("--user and --yes-sas can only be used with --os-login");
            }
            ClientPairMethod::Code(code)
        }
        (None, true) => ClientPairMethod::OsLogin { username, yes_sas },
    };

    let label = label.unwrap_or_else(default_client_label);
    Ok(ClientPairArgs {
        target: (*target).to_string(),
        method,
        label,
        pair_port,
        save_profile,
        config_dir,
    })
}

/// The client config directory: `config_dir`, else [`default_config_dir`].
pub fn client_config_dir(config_dir: &Option<PathBuf>) -> Result<PathBuf> {
    config_dir
        .clone()
        .or_else(default_config_dir)
        .ok_or_else(|| {
            anyhow!("no Perigee config directory: set PERIGEE_CONFIG_DIR or pass --config-dir")
        })
}

/// Resolves `args.target` against the shared `profiles.json` catalog in the client config
/// directory. When a saved profile matches by ID or case-insensitive friendly name, its
/// `host_address`, `vpn_binding`, `auto_reconnect`, and `scaling_mode` are inherited unless
/// overridden on the command line. Otherwise `args.target` is passed through unchanged.
pub fn resolve_connect_args(args: &ConnectArgs) -> Result<ResolvedConnectTarget> {
    let store = ProfileStore::in_config_dir(&client_config_dir(&args.config_dir)?);
    if let Some(profile) = store.find_by_id_or_name(&args.target)? {
        return Ok(ResolvedConnectTarget {
            target: profile.host_address,
            interface: args.interface.clone().or(profile.vpn_binding),
            auto_reconnect: args.auto_reconnect.unwrap_or(profile.auto_reconnect),
            scaling_mode: args.scaling_mode.unwrap_or(profile.scaling_mode),
            profile_name: Some(profile.friendly_name),
        });
    }
    Ok(ResolvedConnectTarget {
        target: args.target.clone(),
        interface: args.interface.clone(),
        auto_reconnect: args.auto_reconnect.unwrap_or(false),
        scaling_mode: args.scaling_mode.unwrap_or_default(),
        profile_name: None,
    })
}

/// Builds the mutual-TLS credentials for `perigee connect`: this machine's node identity, and
/// the host key from `--host-key` or from the `known_hosts` pin saved for `target`.
pub fn client_auth_for_target(args: &ConnectArgs, target: &str) -> Result<ClientAuth> {
    perigee_client::load_client_auth(&client_config_dir(&args.config_dir)?, target, args.host_key)
}

/// Builds the mutual-TLS credentials for `perigee connect`: this machine's node identity, and
/// the host key from `--host-key` or from the `known_hosts` pin saved for `args.target`.
pub fn client_auth_for(args: &ConnectArgs) -> Result<ClientAuth> {
    client_auth_for_target(args, &args.target)
}

/// Runs a `perigee profile` subcommand against the shared `profiles.json` store and returns
/// the text to print.
pub fn run_profile_command(cmd: &ProfileCommand) -> Result<String> {
    match cmd {
        ProfileCommand::List { config_dir } => {
            let store = ProfileStore::in_config_dir(&client_config_dir(config_dir)?);
            let profiles = store.list()?;
            if profiles.is_empty() {
                return Ok("(no saved profiles)".to_string());
            }
            Ok(profiles
                .iter()
                .map(|profile| {
                    format!(
                        "{}\t{}\t{}\tgroup={}\tinterface={}\tauto_reconnect={}\tscaling={}",
                        profile.id,
                        profile.friendly_name,
                        profile.host_address,
                        profile.group_name,
                        profile.vpn_binding.as_deref().unwrap_or("default"),
                        profile.auto_reconnect,
                        profile.scaling_mode,
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        ProfileCommand::Add {
            config_dir,
            name,
            host,
            group,
            interface,
            auto_reconnect,
            scaling_mode,
        } => {
            let trimmed_name = name.trim();
            if trimmed_name.is_empty() {
                bail!("profile name must not be empty");
            }
            let trimmed_host = host.trim();
            if trimmed_host.is_empty() {
                bail!("profile host must not be empty");
            }
            let group_name = match group {
                Some(group) => {
                    let trimmed = group.trim();
                    if trimmed.is_empty() {
                        bail!("profile group must not be empty");
                    }
                    trimmed.to_string()
                }
                None => "Group 1".to_string(),
            };
            let vpn_binding = match interface {
                Some(iface) => {
                    let trimmed = iface.trim();
                    if trimmed.is_empty() {
                        bail!("profile interface must not be empty");
                    }
                    Some(trimmed.to_string())
                }
                None => None,
            };
            let store = ProfileStore::in_config_dir(&client_config_dir(config_dir)?);
            let profile = ConnectionProfile {
                friendly_name: trimmed_name.to_string(),
                group_name,
                host_address: trimmed_host.to_string(),
                vpn_binding,
                auto_reconnect: *auto_reconnect,
                scaling_mode: *scaling_mode,
                ..ConnectionProfile::default()
            };
            let saved = store.upsert(profile)?;
            Ok(format!(
                "added profile {} ({}) -> {}",
                saved.friendly_name, saved.id, saved.host_address
            ))
        }
        ProfileCommand::Edit {
            config_dir,
            id_or_name,
            name,
            host,
            group,
            interface,
            auto_reconnect,
            scaling_mode,
        } => {
            if name.is_none()
                && host.is_none()
                && group.is_none()
                && interface.is_none()
                && auto_reconnect.is_none()
                && scaling_mode.is_none()
            {
                bail!("profile edit requires at least one field to update");
            }
            let store = ProfileStore::in_config_dir(&client_config_dir(config_dir)?);
            let Some(mut profile) = store.find_by_id_or_name(id_or_name)? else {
                bail!("connection profile '{}' not found", id_or_name.trim());
            };
            if let Some(new_name) = name {
                let trimmed = new_name.trim();
                if trimmed.is_empty() {
                    bail!("profile name must not be empty");
                }
                profile.friendly_name = trimmed.to_string();
            }
            if let Some(new_host) = host {
                let trimmed = new_host.trim();
                if trimmed.is_empty() {
                    bail!("profile host must not be empty");
                }
                profile.host_address = trimmed.to_string();
            }
            if let Some(new_group) = group {
                let trimmed = new_group.trim();
                if trimmed.is_empty() {
                    bail!("profile group must not be empty");
                }
                profile.group_name = trimmed.to_string();
            }
            if let Some(new_interface) = interface {
                profile.vpn_binding = match new_interface {
                    Some(iface) => {
                        let trimmed = iface.trim();
                        if trimmed.is_empty() {
                            bail!("profile interface must not be empty");
                        }
                        Some(trimmed.to_string())
                    }
                    None => None,
                };
            }
            if let Some(reconnect) = auto_reconnect {
                profile.auto_reconnect = *reconnect;
            }
            if let Some(mode) = scaling_mode {
                profile.scaling_mode = *mode;
            }
            let saved = store.upsert(profile)?;
            Ok(format!(
                "updated profile {} ({}) -> {}",
                saved.friendly_name, saved.id, saved.host_address
            ))
        }
        ProfileCommand::Remove {
            config_dir,
            id_or_name,
        } => {
            let store = ProfileStore::in_config_dir(&client_config_dir(config_dir)?);
            let removed = store.remove(id_or_name)?;
            Ok(format!(
                "removed profile {} ({})",
                removed.friendly_name, removed.id
            ))
        }
        ProfileCommand::Export { config_dir, output } => {
            let store = ProfileStore::in_config_dir(&client_config_dir(config_dir)?);
            let json = store.export_json()?;
            if let Some(path) = output {
                std::fs::write(path, &json).with_context(|| {
                    format!("failed to write exported profiles to {}", path.display())
                })?;
                Ok(format!("exported profiles to {}", path.display()))
            } else {
                Ok(json)
            }
        }
        ProfileCommand::Import { config_dir, input } => {
            let store = ProfileStore::in_config_dir(&client_config_dir(config_dir)?);
            let json = std::fs::read_to_string(input)
                .with_context(|| format!("failed to read profiles from {}", input.display()))?;
            let imported = store.import_json(&json)?;
            Ok(format!(
                "imported {} profile(s) from {}",
                imported.len(),
                input.display()
            ))
        }
    }
}

/// Runs a client key-management subcommand and returns the text to print.
pub fn run_client_admin(admin: &ClientAdmin) -> Result<String> {
    match admin {
        ClientAdmin::Identity { config_dir } => {
            let dir = client_config_dir(config_dir)?;
            Ok(NodeIdentity::load_or_create(&dir.join(IDENTITY_FILE_NAME))?.public_key_hex())
        }
        ClientAdmin::TrustAdd {
            config_dir,
            target,
            key,
        } => {
            let pins =
                TrustedKeys::load(client_config_dir(config_dir)?.join(KNOWN_HOSTS_FILE_NAME))?;
            let target = perigee_client::canonical_target(target)?;
            pins.pin(*key, &target)?;
            Ok(format!("pinned {} for {target}", node_key_to_hex(key)))
        }
        ClientAdmin::TrustList { config_dir } => {
            let pins =
                TrustedKeys::load(client_config_dir(config_dir)?.join(KNOWN_HOSTS_FILE_NAME))?;
            let entries = pins.entries();
            if entries.is_empty() {
                return Ok("(no pinned hosts)".to_string());
            }
            Ok(entries
                .iter()
                .map(|entry| format!("{} {}", node_key_to_hex(&entry.key), entry.label))
                .collect::<Vec<_>>()
                .join("\n"))
        }
        ClientAdmin::TrustRemove { config_dir, target } => {
            let pins =
                TrustedKeys::load(client_config_dir(config_dir)?.join(KNOWN_HOSTS_FILE_NAME))?;
            let target = perigee_client::canonical_target(target)?;
            if !pins.remove_label(&target)? {
                bail!("no pinned host key for '{target}'");
            }
            Ok(format!("removed pin for {target}"))
        }
    }
}

struct RawModeGuard;

impl RawModeGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()
            .context("failed to enable raw terminal mode for masked password entry")?;
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
    }
}

fn prompt_confirm_host_sas(sas: &str) -> Result<bool> {
    let mut err = io::stderr();
    writeln!(err, "Host verification code (SAS): {sas}")?;
    write!(err, "Trust this host and continue? [y/N]: ")?;
    err.flush()?;
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .context("failed to read SAS confirmation")?;
    Ok(matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn prompt_os_username() -> Result<String> {
    let mut err = io::stderr();
    write!(err, "OS username: ")?;
    err.flush()?;
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .context("failed to read OS username")?;
    Ok(line.trim().to_string())
}

fn prompt_os_password_masked(username: &str) -> Result<Zeroizing<String>> {
    let mut err = io::stderr();
    write!(err, "OS password for {username}: ")?;
    err.flush()?;

    let _raw_guard = RawModeGuard::enter()?;
    let mut password = Zeroizing::new(String::new());
    loop {
        let ev = event::read().context("failed to read password keystroke")?;
        let Event::Key(key) = ev else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        match key.code {
            KeyCode::Enter => {
                write!(err, "\r\n")?;
                err.flush()?;
                return Ok(password);
            }
            KeyCode::Esc => {
                write!(err, "\r\n")?;
                err.flush()?;
                bail!("password entry cancelled");
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                write!(err, "\r\n")?;
                err.flush()?;
                bail!("password entry cancelled");
            }
            KeyCode::Backspace => {
                if password.pop().is_some() {
                    write!(err, "\x08 \x08")?;
                    err.flush()?;
                }
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                password.push(c);
                write!(err, "*")?;
                err.flush()?;
            }
            _ => {}
        }
    }
}

/// Pairs with the host's pairing listener (same IP as `args.target`, port `args.pair_port`)
/// using either a 6-digit PAKE code or SAS-confirmed OS-login enrollment, pins the host key
/// for `args.target`, and optionally saves a connection profile.
pub async fn run_client_pair(args: &ClientPairArgs) -> Result<String> {
    run_client_pair_with_prompts(
        args,
        prompt_confirm_host_sas,
        prompt_os_username,
        prompt_os_password_masked,
    )
    .await
}

/// Testable entry point for [`run_client_pair`] with injectable SAS confirmation, username,
/// and masked password prompt callbacks.
pub async fn run_client_pair_with_prompts<FConfirm, FUser, FPass>(
    args: &ClientPairArgs,
    mut confirm_sas: FConfirm,
    mut read_username: FUser,
    mut read_password: FPass,
) -> Result<String>
where
    FConfirm: FnMut(&str) -> Result<bool>,
    FUser: FnMut() -> Result<String>,
    FPass: FnMut(&str) -> Result<Zeroizing<String>>,
{
    let dir = client_config_dir(&args.config_dir)?;
    let target = perigee_client::canonical_target(&args.target)?;
    let quic_addr = perigee_client::resolve_host_addr(&target)?;
    let pair_addr = SocketAddr::new(quic_addr.ip(), args.pair_port);
    let identity = NodeIdentity::load_or_create(&dir.join(IDENTITY_FILE_NAME))?;

    let paired = match &args.method {
        ClientPairMethod::Code(code) => {
            pair_with_code(&identity, pair_addr, code.as_str(), &args.label).await?
        }
        ClientPairMethod::OsLogin { username, yes_sas } => {
            let session = begin_os_enrollment(pair_addr).await?;
            let observed_sas = session.host_sas();
            if let Some(expected_sas) = yes_sas {
                if normalize_host_sas(expected_sas) != normalize_host_sas(&observed_sas) {
                    bail!(
                        "host verification code (SAS) mismatch: expected '{expected_sas}', host presented '{observed_sas}'; aborting without sending credentials"
                    );
                }
            } else if !confirm_sas(&observed_sas)? {
                bail!(
                    "host verification code (SAS) not confirmed; aborting without sending credentials"
                );
            }

            let resolved_user = match username {
                Some(u) if !u.trim().is_empty() => u.trim().to_string(),
                _ => {
                    let entered = read_username()?;
                    let trimmed = entered.trim().to_string();
                    if trimmed.is_empty() {
                        bail!("OS username must not be empty");
                    }
                    trimmed
                }
            };
            let password = read_password(&resolved_user)?;
            if password.is_empty() {
                bail!("OS password must not be empty");
            }
            session
                .complete(&identity, &resolved_user, password.as_str(), &args.label)
                .await?
        }
    };

    TrustedKeys::load(dir.join(KNOWN_HOSTS_FILE_NAME))?.reload_and_pin(paired.host_key, &target)?;

    let saved_profile_note = if let Some(profile_name) = &args.save_profile {
        let trimmed_name = profile_name.trim();
        if trimmed_name.is_empty() {
            bail!("--save-profile name must not be empty");
        }
        let store = ProfileStore::in_config_dir(&dir);
        let profile = match store.find_by_id_or_name(trimmed_name)? {
            Some(mut existing) => {
                existing.friendly_name = trimmed_name.to_string();
                existing.host_address = target.clone();
                existing
            }
            None => ConnectionProfile {
                friendly_name: trimmed_name.to_string(),
                host_address: target.clone(),
                ..ConnectionProfile::default()
            },
        };
        let saved = store.upsert(profile)?;
        format!(
            "; saved profile '{}' -> {}",
            saved.friendly_name, saved.host_address
        )
    } else {
        String::new()
    };

    Ok(format!(
        "paired with {pair_addr}: the host trusts this machine as {}; pinned {} (SAS {}) for {target}{saved_profile_note}",
        args.label,
        node_key_to_hex(&paired.host_key),
        paired.host_sas
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    fn base() -> HostOptions {
        HostOptions::default()
    }

    #[test]
    fn test_parse_connect() {
        let base = HostOptions::default();

        let cmd = parse_cli_args(&s(&["connect", "192.0.2.10:4433"]), base.clone()).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Connect(ConnectArgs {
                target: "192.0.2.10:4433".to_string(),
                interface: None,
                run_for: None,
                handshake_timeout: perigee_client::DEFAULT_HANDSHAKE_TIMEOUT,
                host_key: None,
                config_dir: None,
                dump_frame: None,
                window: false,
                auto_reconnect: None,
                scaling_mode: None,
            })
        );

        let cmd_flags = parse_cli_args(
            &s(&[
                "connect",
                "192.0.2.10:4433",
                "--interface",
                "wg0",
                "--for",
                "3",
                "--timeout",
                "2",
            ]),
            base,
        )
        .unwrap();
        assert_eq!(
            cmd_flags,
            CliCommand::Connect(ConnectArgs {
                target: "192.0.2.10:4433".to_string(),
                interface: Some("wg0".to_string()),
                run_for: Some(Duration::from_secs(3)),
                handshake_timeout: Duration::from_secs(2),
                host_key: None,
                config_dir: None,
                dump_frame: None,
                window: false,
                auto_reconnect: None,
                scaling_mode: None,
            })
        );
    }

    #[test]
    fn test_parse_connect_errors() {
        let base = HostOptions::default();

        let missing_err = parse_cli_args(&s(&["connect"]), base.clone()).unwrap_err();
        assert!(
            missing_err
                .to_string()
                .contains("connect needs a target, e.g. perigee connect 192.0.2.10:4433"),
            "unexpected missing target error: {missing_err}"
        );

        let for_err =
            parse_cli_args(&s(&["connect", "192.0.2.10:4433", "--for", "abc"]), base).unwrap_err();
        let for_text = format!("{for_err:#}");
        assert!(
            for_text.contains("--for"),
            "expected error naming --for, got: {for_text}"
        );
    }

    #[test]
    fn test_parse_host_passthrough() {
        let base = HostOptions::default();
        let cmd = parse_cli_args(&s(&["host", "--bind", "127.0.0.1:0"]), base.clone()).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Host(HostCommand::Run(HostOptions {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                ..base
            }))
        );
    }

    #[test]
    fn test_parse_help_version_unknown() {
        let base = HostOptions::default();

        assert_eq!(parse_cli_args(&[], base.clone()).unwrap(), CliCommand::Help);
        assert_eq!(
            parse_cli_args(&s(&["-h"]), base.clone()).unwrap(),
            CliCommand::Help
        );
        assert_eq!(
            parse_cli_args(&s(&["--help"]), base.clone()).unwrap(),
            CliCommand::Help
        );
        assert_eq!(
            parse_cli_args(&s(&["-V"]), base.clone()).unwrap(),
            CliCommand::Version
        );
        assert_eq!(
            parse_cli_args(&s(&["--version"]), base.clone()).unwrap(),
            CliCommand::Version
        );

        let unknown_err = parse_cli_args(&s(&["frobnicate"]), base).unwrap_err();
        assert!(
            unknown_err
                .to_string()
                .contains("unknown command 'frobnicate'; run perigee --help"),
            "unexpected unknown command error: {unknown_err}"
        );
    }

    #[test]
    fn test_resolve_cli_command_ignores_env_outside_host() {
        let bad_env = |k: &str| (k == "PERIGEE_BIND_ADDR").then(|| "not-an-addr".to_string());
        assert_eq!(
            resolve_cli_command(&s(&["--help"]), bad_env).unwrap(),
            CliCommand::Help
        );
        assert_eq!(
            resolve_cli_command(&s(&["host", "--help"]), bad_env).unwrap(),
            CliCommand::Host(HostCommand::Help)
        );
        assert!(matches!(
            resolve_cli_command(&s(&["connect", "192.0.2.10:4433"]), bad_env).unwrap(),
            CliCommand::Connect(_)
        ));
        let err = resolve_cli_command(&s(&["host"]), bad_env).unwrap_err();
        assert!(format!("{err:#}").contains("PERIGEE_BIND_ADDR"));
    }

    #[test]
    fn test_parse_tui_subcommand_and_tty_default_resolution() {
        let base = HostOptions::default();

        assert_eq!(
            parse_cli_args(&s(&["tui"]), base.clone()).unwrap(),
            CliCommand::Tui(TuiArgs { config_dir: None })
        );
        assert_eq!(
            parse_cli_args(
                &s(&["tui", "--config-dir", "/tmp/perigee-test"]),
                base.clone()
            )
            .unwrap(),
            CliCommand::Tui(TuiArgs {
                config_dir: Some(PathBuf::from("/tmp/perigee-test")),
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["tui", "--help"]), base.clone()).unwrap(),
            CliCommand::Help
        );
        assert!(parse_cli_args(&s(&["tui", "--bogus"]), base).is_err());

        assert_eq!(
            resolve_cli_command_with_tty(&[], |_| None, true).unwrap(),
            CliCommand::Tui(TuiArgs { config_dir: None })
        );
        assert_eq!(
            resolve_cli_command_with_tty(
                &[],
                |k| (k == "PERIGEE_SMOKE_TEST").then(|| "1".to_string()),
                true
            )
            .unwrap(),
            CliCommand::Help
        );
        assert_eq!(
            resolve_cli_command_with_tty(&[], |_| None, false).unwrap(),
            CliCommand::Help
        );
        assert_eq!(
            resolve_cli_command_with_tty(&s(&["--help"]), |_| None, true).unwrap(),
            CliCommand::Help
        );
    }

    #[test]
    fn test_parse_connect_host_key_and_config_dir() {
        let key_hex = "ab".repeat(NODE_KEY_LEN);
        let cmd = parse_cli_args(
            &s(&[
                "connect",
                "192.0.2.10:4433",
                "--host-key",
                &key_hex,
                "--config-dir",
                "/tmp/perigee-test",
            ]),
            HostOptions::default(),
        )
        .unwrap();
        let CliCommand::Connect(args) = cmd else {
            panic!("expected Connect, got {cmd:?}");
        };
        assert_eq!(args.host_key, Some([0xab; NODE_KEY_LEN]));
        assert_eq!(args.config_dir, Some(PathBuf::from("/tmp/perigee-test")));
        assert!(
            parse_cli_args(
                &s(&["connect", "192.0.2.10:4433", "--host-key", "nothex"]),
                HostOptions::default()
            )
            .is_err()
        );
    }

    #[test]
    fn test_parse_client_admin() {
        let base = HostOptions::default;
        let key_hex = "ab".repeat(NODE_KEY_LEN);
        assert_eq!(
            parse_cli_args(&s(&["identity"]), base()).unwrap(),
            CliCommand::Admin(ClientAdmin::Identity { config_dir: None })
        );
        assert_eq!(
            parse_cli_args(
                &s(&[
                    "trust",
                    "add",
                    "192.0.2.10:4433",
                    &key_hex,
                    "--config-dir",
                    "/tmp/perigee-test"
                ]),
                base()
            )
            .unwrap(),
            CliCommand::Admin(ClientAdmin::TrustAdd {
                config_dir: Some(PathBuf::from("/tmp/perigee-test")),
                target: "192.0.2.10:4433".to_string(),
                key: [0xab; NODE_KEY_LEN],
            })
        );
        assert_eq!(
            parse_cli_args(&s(&["trust", "list"]), base()).unwrap(),
            CliCommand::Admin(ClientAdmin::TrustList { config_dir: None })
        );
        assert_eq!(
            parse_cli_args(&s(&["trust", "remove", "192.0.2.10:4433"]), base()).unwrap(),
            CliCommand::Admin(ClientAdmin::TrustRemove {
                config_dir: None,
                target: "192.0.2.10:4433".to_string(),
            })
        );
        assert!(
            parse_cli_args(&s(&["trust", "add", "192.0.2.10:4433", "nothex"]), base()).is_err()
        );
    }

    #[test]
    fn test_client_auth_uses_known_hosts_pin() {
        let dir = std::env::temp_dir().join(format!("perigee-cli-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut args = ConnectArgs {
            target: "192.0.2.10:4433".to_string(),
            interface: None,
            run_for: None,
            handshake_timeout: perigee_client::DEFAULT_HANDSHAKE_TIMEOUT,
            host_key: None,
            config_dir: Some(dir.clone()),
            dump_frame: None,
            window: false,
            auto_reconnect: None,
            scaling_mode: None,
        };
        let err = client_auth_for(&args).unwrap_err();
        assert!(
            format!("{err:#}").contains("perigee trust add"),
            "got: {err:#}"
        );

        let pinned = [0x66; NODE_KEY_LEN];
        run_client_admin(&ClientAdmin::TrustAdd {
            config_dir: Some(dir.clone()),
            target: "192.0.2.10:4433".to_string(),
            key: pinned,
        })
        .unwrap();
        let auth = client_auth_for(&args).unwrap();
        assert_eq!(auth.host_key, pinned);
        let printed = run_client_admin(&ClientAdmin::Identity {
            config_dir: Some(dir.clone()),
        })
        .unwrap();
        assert_eq!(auth.identity.public_key_hex(), printed);

        args.host_key = Some([0x77; NODE_KEY_LEN]);
        assert_eq!(
            client_auth_for(&args).unwrap().host_key,
            [0x77; NODE_KEY_LEN]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_run_client_admin_round_trip() {
        let dir = std::env::temp_dir().join(format!("perigee-cli-admin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = Some(dir.clone());
        let key = [0x88; NODE_KEY_LEN];
        run_client_admin(&ClientAdmin::TrustAdd {
            config_dir: config_dir.clone(),
            target: "192.0.2.10:4433".to_string(),
            key,
        })
        .unwrap();
        assert_eq!(
            run_client_admin(&ClientAdmin::TrustList {
                config_dir: config_dir.clone()
            })
            .unwrap(),
            format!("{} 192.0.2.10:4433", node_key_to_hex(&key))
        );
        run_client_admin(&ClientAdmin::TrustRemove {
            config_dir: config_dir.clone(),
            target: "192.0.2.10:4433".to_string(),
        })
        .unwrap();
        assert!(
            run_client_admin(&ClientAdmin::TrustRemove {
                config_dir: config_dir.clone(),
                target: "192.0.2.10:4433".to_string(),
            })
            .is_err()
        );
        assert_eq!(
            run_client_admin(&ClientAdmin::TrustList { config_dir }).unwrap(),
            "(no pinned hosts)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_trust_add_canonicalizes_target() {
        let dir = std::env::temp_dir().join(format!("perigee-cli-canon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = Some(dir.clone());
        let key = [0x99; NODE_KEY_LEN];
        assert_eq!(
            run_client_admin(&ClientAdmin::TrustAdd {
                config_dir: config_dir.clone(),
                target: "Host.Example.com".to_string(),
                key,
            })
            .unwrap(),
            format!("pinned {} for host.example.com:4433", node_key_to_hex(&key))
        );
        run_client_admin(&ClientAdmin::TrustAdd {
            config_dir: config_dir.clone(),
            target: "192.0.2.10".to_string(),
            key,
        })
        .unwrap();
        let args = ConnectArgs {
            target: "host.example.com".to_string(),
            interface: None,
            run_for: None,
            handshake_timeout: perigee_client::DEFAULT_HANDSHAKE_TIMEOUT,
            host_key: None,
            config_dir: config_dir.clone(),
            dump_frame: None,
            window: false,
            auto_reconnect: None,
            scaling_mode: None,
        };
        assert_eq!(client_auth_for(&args).unwrap().host_key, key);
        run_client_admin(&ClientAdmin::TrustRemove {
            config_dir: config_dir.clone(),
            target: "192.0.2.10:4433".to_string(),
        })
        .unwrap();
        assert_eq!(
            run_client_admin(&ClientAdmin::TrustList { config_dir }).unwrap(),
            format!("{} host.example.com:4433", node_key_to_hex(&key))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_pair_args_code_and_os_login() {
        // 1. 6-digit PAKE code with explicit label and pair port.
        let parsed_code = parse_cli_args(
            &s(&[
                "pair",
                "192.0.2.10",
                "--code",
                "482-910",
                "--label",
                "testuser-laptop",
                "--pair-port",
                "5000",
            ]),
            base(),
        )
        .unwrap();
        assert_eq!(
            parsed_code,
            CliCommand::Pair(ClientPairArgs {
                target: "192.0.2.10".to_string(),
                method: ClientPairMethod::Code(Zeroizing::new("482-910".to_string())),
                label: "testuser-laptop".to_string(),
                pair_port: 5000,
                save_profile: None,
                config_dir: None,
            })
        );
        // Debug redacts the PAKE code.
        assert!(!format!("{parsed_code:?}").contains("482-910"));

        // 2. OS-login with --user, --yes-sas, --save-profile, and omitted --label (default fallback).
        let parsed_os = parse_cli_args(
            &s(&[
                "pair",
                "host.example.com:4433",
                "--os-login",
                "--user",
                "testuser",
                "--yes-sas",
                "ABCD-EFGH-JKLM",
                "--save-profile",
                "work",
            ]),
            base(),
        )
        .unwrap();
        assert_eq!(
            parsed_os,
            CliCommand::Pair(ClientPairArgs {
                target: "host.example.com:4433".to_string(),
                method: ClientPairMethod::OsLogin {
                    username: Some("testuser".to_string()),
                    yes_sas: Some("ABCD-EFGH-JKLM".to_string()),
                },
                label: default_client_label(),
                pair_port: DEFAULT_PAIRING_PORT,
                save_profile: Some("work".to_string()),
                config_dir: None,
            })
        );
        assert!(!default_client_label().is_empty());
        assert_eq!(default_client_label_from(None), "perigee-client");
        assert_eq!(default_client_label_from(Some("  ")), "perigee-client");
        assert_eq!(
            default_client_label_from(Some("bad host")),
            "perigee-client"
        );
        assert_eq!(
            default_client_label_from(Some("workstation\n")),
            "workstation"
        );

        // 3. Reject --password and --password=... for security.
        let pw_err = parse_cli_args(
            &s(&[
                "pair",
                "192.0.2.10",
                "--os-login",
                "--user",
                "testuser",
                "--password",
                "secret",
            ]),
            base(),
        )
        .unwrap_err();
        assert!(
            pw_err.to_string().contains("--password"),
            "unexpected error: {pw_err}"
        );
        assert!(
            parse_cli_args(
                &s(&["pair", "192.0.2.10", "--os-login", "--password=secret",]),
                base()
            )
            .is_err()
        );

        // 4. Reject legacy positional <HOST_KEY> <SECRET> hex arguments.
        let key = node_key_to_hex(&[0x55; NODE_KEY_LEN]);
        let legacy_err = parse_cli_args(
            &s(&["pair", "192.0.2.10", key.as_str(), "abc123", "--label", "x"]),
            base(),
        )
        .unwrap_err();
        assert!(
            legacy_err.to_string().contains("--code"),
            "unexpected error: {legacy_err}"
        );

        // 5. Reject missing method, conflicting methods, mismatched flags, and unknown flags.
        assert!(parse_cli_args(&s(&["pair", "192.0.2.10"]), base()).is_err());
        assert!(
            parse_cli_args(
                &s(&["pair", "192.0.2.10", "--code", "482-910", "--os-login"]),
                base()
            )
            .is_err()
        );
        assert!(
            parse_cli_args(
                &s(&[
                    "pair",
                    "192.0.2.10",
                    "--code",
                    "482-910",
                    "--user",
                    "testuser",
                ]),
                base()
            )
            .is_err()
        );
        assert!(
            parse_cli_args(
                &s(&["pair", "192.0.2.10", "--code", "482-910", "--bogus", "1",]),
                base()
            )
            .is_err()
        );
    }

    #[test]
    fn test_parse_connect_dump_frame() {
        let base = HostOptions::default();
        let parsed = parse_cli_args(
            &s(&[
                "connect",
                "192.0.2.10",
                "--dump-frame",
                "/tmp/perigee-test/f.ppm",
            ]),
            base.clone(),
        )
        .unwrap();
        let CliCommand::Connect(args) = parsed else {
            panic!("expected a connect command");
        };
        assert_eq!(
            args.dump_frame,
            Some(PathBuf::from("/tmp/perigee-test/f.ppm"))
        );
        assert!(parse_cli_args(&s(&["connect", "192.0.2.10", "--dump-frame"]), base).is_err());
    }

    #[test]
    fn test_parse_connect_window_flag() {
        let base = HostOptions::default();

        let with_window =
            parse_cli_args(&s(&["connect", "192.0.2.10", "--window"]), base.clone()).unwrap();
        let CliCommand::Connect(args) = with_window else {
            panic!("expected Connect, got {with_window:?}");
        };
        assert!(args.window);

        let without_window = parse_cli_args(&s(&["connect", "192.0.2.10"]), base).unwrap();
        let CliCommand::Connect(args) = without_window else {
            panic!("expected Connect, got {without_window:?}");
        };
        assert!(!args.window);
    }

    #[test]
    fn test_parse_connect_rejects_window_with_dump_frame() {
        let base = HostOptions::default();

        for args in [
            &[
                "connect",
                "192.0.2.10",
                "--window",
                "--dump-frame",
                "/tmp/out.ppm",
            ][..],
            &[
                "connect",
                "192.0.2.10",
                "--dump-frame",
                "/tmp/out.ppm",
                "--window",
            ][..],
        ] {
            let err = parse_cli_args(&s(args), base.clone()).unwrap_err();
            let msg = err.to_string();
            assert!(
                msg.contains("--dump-frame") && msg.contains("--window"),
                "expected error mentioning --dump-frame and --window, got: {msg}"
            );
        }
    }

    #[test]
    fn test_parse_profile_subcommands_and_connect_reconnect_flags() {
        let base = HostOptions::default;

        // connect --reconnect / --no-reconnect and conflict rejection
        let CliCommand::Connect(reconnect_args) =
            parse_cli_args(&s(&["connect", "192.0.2.10:4433", "--reconnect"]), base()).unwrap()
        else {
            panic!("expected Connect");
        };
        assert_eq!(reconnect_args.auto_reconnect, Some(true));

        let CliCommand::Connect(no_reconnect_args) = parse_cli_args(
            &s(&["connect", "192.0.2.10:4433", "--no-reconnect"]),
            base(),
        )
        .unwrap() else {
            panic!("expected Connect");
        };
        assert_eq!(no_reconnect_args.auto_reconnect, Some(false));

        assert!(
            parse_cli_args(
                &s(&[
                    "connect",
                    "192.0.2.10:4433",
                    "--reconnect",
                    "--no-reconnect",
                ]),
                base(),
            )
            .is_err()
        );
        assert!(
            parse_cli_args(
                &s(&[
                    "connect",
                    "192.0.2.10:4433",
                    "--no-reconnect",
                    "--reconnect",
                ]),
                base(),
            )
            .is_err()
        );

        // profile list
        assert_eq!(
            parse_cli_args(
                &s(&["profile", "list", "--config-dir", "/tmp/perigee-test"]),
                base(),
            )
            .unwrap(),
            CliCommand::Profile(ProfileCommand::List {
                config_dir: Some(PathBuf::from("/tmp/perigee-test")),
            })
        );

        // profile add (default auto_reconnect = true)
        assert_eq!(
            parse_cli_args(
                &s(&[
                    "profile",
                    "add",
                    "Lab Alpha",
                    "192.0.2.10:4433",
                    "--group",
                    "Lab",
                    "--interface",
                    "wg0",
                    "--config-dir",
                    "/tmp/perigee-test",
                ]),
                base(),
            )
            .unwrap(),
            CliCommand::Profile(ProfileCommand::Add {
                config_dir: Some(PathBuf::from("/tmp/perigee-test")),
                name: "Lab Alpha".to_string(),
                host: "192.0.2.10:4433".to_string(),
                group: Some("Lab".to_string()),
                interface: Some("wg0".to_string()),
                auto_reconnect: true,
                scaling_mode: ScalingMode::Letterbox,
            })
        );

        // profile add with --no-reconnect and conflict rejection
        assert_eq!(
            parse_cli_args(
                &s(&[
                    "profile",
                    "add",
                    "Lab Beta",
                    "192.0.2.11:4433",
                    "--no-reconnect"
                ]),
                base(),
            )
            .unwrap(),
            CliCommand::Profile(ProfileCommand::Add {
                config_dir: None,
                name: "Lab Beta".to_string(),
                host: "192.0.2.11:4433".to_string(),
                group: None,
                interface: None,
                auto_reconnect: false,
                scaling_mode: ScalingMode::Letterbox,
            })
        );
        assert!(
            parse_cli_args(
                &s(&[
                    "profile",
                    "add",
                    "Lab Beta",
                    "192.0.2.11:4433",
                    "--reconnect",
                    "--no-reconnect",
                ]),
                base(),
            )
            .is_err()
        );

        // profile edit (fields, --clear-interface, conflicts)
        assert_eq!(
            parse_cli_args(
                &s(&[
                    "profile",
                    "edit",
                    "Lab Alpha",
                    "--name",
                    "Lab Prime",
                    "--host",
                    "192.0.2.12:4433",
                    "--group",
                    "Prod",
                    "--clear-interface",
                    "--no-reconnect",
                    "--config-dir",
                    "/tmp/perigee-test",
                ]),
                base(),
            )
            .unwrap(),
            CliCommand::Profile(ProfileCommand::Edit {
                config_dir: Some(PathBuf::from("/tmp/perigee-test")),
                id_or_name: "Lab Alpha".to_string(),
                name: Some("Lab Prime".to_string()),
                host: Some("192.0.2.12:4433".to_string()),
                group: Some("Prod".to_string()),
                interface: Some(None),
                auto_reconnect: Some(false),
                scaling_mode: None,
            })
        );
        assert!(
            parse_cli_args(
                &s(&[
                    "profile",
                    "edit",
                    "Lab Alpha",
                    "--interface",
                    "wg0",
                    "--clear-interface",
                ]),
                base(),
            )
            .is_err()
        );
        assert!(
            parse_cli_args(
                &s(&[
                    "profile",
                    "edit",
                    "Lab Alpha",
                    "--reconnect",
                    "--no-reconnect",
                ]),
                base(),
            )
            .is_err()
        );

        // profile remove
        assert_eq!(
            parse_cli_args(&s(&["profile", "remove", "Lab Prime"]), base()).unwrap(),
            CliCommand::Profile(ProfileCommand::Remove {
                config_dir: None,
                id_or_name: "Lab Prime".to_string(),
            })
        );

        // profile export & import
        assert_eq!(
            parse_cli_args(
                &s(&["profile", "export", "--output", "/tmp/profiles-export.json"]),
                base(),
            )
            .unwrap(),
            CliCommand::Profile(ProfileCommand::Export {
                config_dir: None,
                output: Some(PathBuf::from("/tmp/profiles-export.json")),
            })
        );
        assert_eq!(
            parse_cli_args(
                &s(&[
                    "profile",
                    "import",
                    "/tmp/profiles-export.json",
                    "--config-dir",
                    "/tmp/perigee-test",
                ]),
                base(),
            )
            .unwrap(),
            CliCommand::Profile(ProfileCommand::Import {
                config_dir: Some(PathBuf::from("/tmp/perigee-test")),
                input: PathBuf::from("/tmp/profiles-export.json"),
            })
        );

        // unknown profile subcommand returns usage error
        let unknown_err = parse_cli_args(&s(&["profile", "frobnicate"]), base()).unwrap_err();
        let msg = unknown_err.to_string();
        assert!(
            msg.contains("usage:") && msg.contains("profile"),
            "expected usage error for unknown profile subcommand, got: {msg}"
        );
    }

    #[test]
    fn test_run_profile_command_crud_and_import_export() {
        let dir =
            std::env::temp_dir().join(format!("perigee-cli-profiles-crud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = Some(dir.clone());
        let export_file = dir.join("exported-profiles.json");

        // 1. list empty
        assert_eq!(
            run_profile_command(&ProfileCommand::List {
                config_dir: config_dir.clone(),
            })
            .unwrap(),
            "(no saved profiles)"
        );

        // 2. add
        let added_msg = run_profile_command(&ProfileCommand::Add {
            config_dir: config_dir.clone(),
            name: "Workstation Alpha".to_string(),
            host: "192.0.2.10:4433".to_string(),
            group: None,
            interface: Some("wg0".to_string()),
            auto_reconnect: true,
            scaling_mode: ScalingMode::Letterbox,
        })
        .unwrap();
        assert!(added_msg.contains("Workstation Alpha"), "got: {added_msg}");
        assert!(added_msg.contains("192.0.2.10:4433"), "got: {added_msg}");

        // 3. list non-empty
        let listed = run_profile_command(&ProfileCommand::List {
            config_dir: config_dir.clone(),
        })
        .unwrap();
        assert_eq!(listed.lines().count(), 1);
        assert!(listed.contains("Workstation Alpha"), "got: {listed}");
        assert!(listed.contains("192.0.2.10:4433"), "got: {listed}");
        assert!(listed.contains("Group 1"), "got: {listed}");
        assert!(listed.contains("wg0"), "got: {listed}");
        assert!(listed.contains("true"), "got: {listed}");
        assert!(listed.contains("scaling=letterbox"), "got: {listed}");

        // 4. edit (error when no fields provided, then real edit)
        assert!(
            run_profile_command(&ProfileCommand::Edit {
                config_dir: config_dir.clone(),
                id_or_name: "Workstation Alpha".to_string(),
                name: None,
                host: None,
                group: None,
                interface: None,
                auto_reconnect: None,
                scaling_mode: None,
            })
            .is_err()
        );
        let edited_msg = run_profile_command(&ProfileCommand::Edit {
            config_dir: config_dir.clone(),
            id_or_name: "workstation alpha".to_string(),
            name: Some("Workstation Prime".to_string()),
            host: Some("host.example.com:4433".to_string()),
            group: Some("Engineering".to_string()),
            interface: Some(None),
            auto_reconnect: Some(false),
            scaling_mode: Some(ScalingMode::Native),
        })
        .unwrap();
        assert!(
            edited_msg.contains("Workstation Prime"),
            "got: {edited_msg}"
        );
        assert!(
            edited_msg.contains("host.example.com:4433"),
            "got: {edited_msg}"
        );

        let listed_after_edit = run_profile_command(&ProfileCommand::List {
            config_dir: config_dir.clone(),
        })
        .unwrap();
        assert!(listed_after_edit.contains("Workstation Prime"));
        assert!(listed_after_edit.contains("host.example.com:4433"));
        assert!(listed_after_edit.contains("Engineering"));
        assert!(listed_after_edit.contains("default"));
        assert!(listed_after_edit.contains("false"));
        assert!(listed_after_edit.contains("scaling=native"));

        // 5. export --output
        let export_msg = run_profile_command(&ProfileCommand::Export {
            config_dir: config_dir.clone(),
            output: Some(export_file.clone()),
        })
        .unwrap();
        assert!(
            export_msg.contains(&export_file.display().to_string()),
            "got: {export_msg}"
        );
        assert!(export_file.exists());

        // 6. remove
        let removed_msg = run_profile_command(&ProfileCommand::Remove {
            config_dir: config_dir.clone(),
            id_or_name: "Workstation Prime".to_string(),
        })
        .unwrap();
        assert!(
            removed_msg.contains("Workstation Prime"),
            "got: {removed_msg}"
        );
        assert_eq!(
            run_profile_command(&ProfileCommand::List {
                config_dir: config_dir.clone(),
            })
            .unwrap(),
            "(no saved profiles)"
        );

        // 7. import
        let imported_msg = run_profile_command(&ProfileCommand::Import {
            config_dir: config_dir.clone(),
            input: export_file.clone(),
        })
        .unwrap();
        assert!(imported_msg.contains("1"), "got: {imported_msg}");

        // 8. list restored
        let restored = run_profile_command(&ProfileCommand::List { config_dir }).unwrap();
        assert_eq!(restored.lines().count(), 1);
        assert!(restored.contains("Workstation Prime"), "got: {restored}");
        assert!(
            restored.contains("host.example.com:4433"),
            "got: {restored}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_resolve_connect_args_profile_vs_raw_host() {
        let dir = std::env::temp_dir().join(format!(
            "perigee-cli-resolve-profile-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let store = ProfileStore::in_config_dir(&dir);
        let saved = store
            .upsert(ConnectionProfile {
                id: "prof-lab-1".to_string(),
                friendly_name: "Lab Workstation".to_string(),
                group_name: "Lab".to_string(),
                host_address: "192.0.2.50:4433".to_string(),
                vpn_binding: Some("wg0".to_string()),
                auto_reconnect: true,
                ..ConnectionProfile::default()
            })
            .unwrap();

        let make_args =
            |target: &str, interface: Option<&str>, auto_reconnect: Option<bool>| ConnectArgs {
                target: target.to_string(),
                interface: interface.map(str::to_string),
                run_for: None,
                handshake_timeout: perigee_client::DEFAULT_HANDSHAKE_TIMEOUT,
                host_key: None,
                config_dir: Some(dir.clone()),
                dump_frame: None,
                window: false,
                auto_reconnect,
                scaling_mode: None,
            };

        // Resolve by case-insensitive friendly name (inherits host, vpn_binding, auto_reconnect)
        let by_name = resolve_connect_args(&make_args("lab workstation", None, None)).unwrap();
        assert_eq!(
            by_name,
            ResolvedConnectTarget {
                target: "192.0.2.50:4433".to_string(),
                interface: Some("wg0".to_string()),
                auto_reconnect: true,
                scaling_mode: ScalingMode::Letterbox,
                profile_name: Some("Lab Workstation".to_string()),
            }
        );

        // Resolve by ID with CLI overrides (--interface and --no-reconnect)
        let by_id_override =
            resolve_connect_args(&make_args(&saved.id, Some("tailscale0"), Some(false))).unwrap();
        assert_eq!(
            by_id_override,
            ResolvedConnectTarget {
                target: "192.0.2.50:4433".to_string(),
                interface: Some("tailscale0".to_string()),
                auto_reconnect: false,
                scaling_mode: ScalingMode::Letterbox,
                profile_name: Some("Lab Workstation".to_string()),
            }
        );

        // Raw host target passes through unchanged
        let raw_host = resolve_connect_args(&make_args("192.0.2.10:4433", None, None)).unwrap();
        assert_eq!(
            raw_host,
            ResolvedConnectTarget {
                target: "192.0.2.10:4433".to_string(),
                interface: None,
                auto_reconnect: false,
                scaling_mode: ScalingMode::Letterbox,
                profile_name: None,
            }
        );

        // Raw host with explicit --reconnect and --interface
        let raw_with_flags =
            resolve_connect_args(&make_args("192.0.2.10:4433", Some("eth0"), Some(true))).unwrap();
        assert_eq!(
            raw_with_flags,
            ResolvedConnectTarget {
                target: "192.0.2.10:4433".to_string(),
                interface: Some("eth0".to_string()),
                auto_reconnect: true,
                scaling_mode: ScalingMode::Letterbox,
                profile_name: None,
            }
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cli_host_rejects_raw_env_with_follow_seat() {
        let empty_env = |_: &str| None;
        let raw_env = |k: &str| (k == "PERIGEE_CODEC").then(|| "raw".to_string());

        assert_eq!(
            resolve_cli_command(&s(&["host", "--media", "follow-seat"]), empty_env).unwrap(),
            CliCommand::Host(HostCommand::Run(HostOptions {
                media: perigee_host::MediaMode::FollowSeat,
                codec: perigee_host::HostCodec::Av1,
                ..HostOptions::default()
            }))
        );
        assert!(resolve_cli_command(&s(&["host", "--media", "follow-seat"]), raw_env).is_err());
    }

    #[test]
    fn test_parse_connect_and_profile_scaling_mode() {
        let base = HostOptions::default;

        // connect --scaling native / letterbox and invalid rejection
        let CliCommand::Connect(connect_native) = parse_cli_args(
            &s(&["connect", "192.0.2.15:4433", "--scaling", "native"]),
            base(),
        )
        .unwrap() else {
            panic!("expected Connect");
        };
        assert_eq!(connect_native.scaling_mode, Some(ScalingMode::Native));

        let CliCommand::Connect(connect_letterbox) = parse_cli_args(
            &s(&["connect", "192.0.2.15:4433", "--scaling", "letterbox"]),
            base(),
        )
        .unwrap() else {
            panic!("expected Connect");
        };
        assert_eq!(connect_letterbox.scaling_mode, Some(ScalingMode::Letterbox));

        let invalid_connect = parse_cli_args(
            &s(&["connect", "192.0.2.15:4433", "--scaling", "stretch"]),
            base(),
        )
        .unwrap_err();
        let invalid_connect_msg = format!("{invalid_connect:#}");
        assert!(
            invalid_connect_msg.contains("--scaling") && invalid_connect_msg.contains("stretch"),
            "unexpected invalid --scaling error: {invalid_connect_msg}"
        );

        // profile add --scaling native / letterbox and invalid rejection
        assert_eq!(
            parse_cli_args(
                &s(&[
                    "profile",
                    "add",
                    "Scaling Native",
                    "192.0.2.15:4433",
                    "--scaling",
                    "native",
                ]),
                base(),
            )
            .unwrap(),
            CliCommand::Profile(ProfileCommand::Add {
                config_dir: None,
                name: "Scaling Native".to_string(),
                host: "192.0.2.15:4433".to_string(),
                group: None,
                interface: None,
                auto_reconnect: true,
                scaling_mode: ScalingMode::Native,
            })
        );
        assert!(
            parse_cli_args(
                &s(&[
                    "profile",
                    "add",
                    "Scaling Bad",
                    "192.0.2.15:4433",
                    "--scaling",
                    "stretch",
                ]),
                base(),
            )
            .is_err()
        );

        // profile edit --scaling letterbox / native and invalid rejection
        assert_eq!(
            parse_cli_args(
                &s(&[
                    "profile",
                    "edit",
                    "Scaling Native",
                    "--scaling",
                    "letterbox"
                ]),
                base(),
            )
            .unwrap(),
            CliCommand::Profile(ProfileCommand::Edit {
                config_dir: None,
                id_or_name: "Scaling Native".to_string(),
                name: None,
                host: None,
                group: None,
                interface: None,
                auto_reconnect: None,
                scaling_mode: Some(ScalingMode::Letterbox),
            })
        );
        assert!(
            parse_cli_args(
                &s(&["profile", "edit", "Scaling Native", "--scaling", "stretch"]),
                base(),
            )
            .is_err()
        );

        // Persistence + edit-only-scaling_mode + CLI override precedence in resolve_connect_args
        let dir =
            std::env::temp_dir().join(format!("perigee-cli-scaling-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = Some(dir.clone());

        run_profile_command(&ProfileCommand::Add {
            config_dir: config_dir.clone(),
            name: "Native Box".to_string(),
            host: "192.0.2.15:4433".to_string(),
            group: None,
            interface: None,
            auto_reconnect: true,
            scaling_mode: ScalingMode::Native,
        })
        .unwrap();

        let listed = run_profile_command(&ProfileCommand::List {
            config_dir: config_dir.clone(),
        })
        .unwrap();
        assert!(listed.contains("scaling=native"), "got: {listed}");

        let make_connect = |target: &str, scaling_mode: Option<ScalingMode>| ConnectArgs {
            target: target.to_string(),
            interface: None,
            run_for: None,
            handshake_timeout: perigee_client::DEFAULT_HANDSHAKE_TIMEOUT,
            host_key: None,
            config_dir: config_dir.clone(),
            dump_frame: None,
            window: false,
            auto_reconnect: None,
            scaling_mode,
        };

        // Inherits saved profile's Native mode when CLI omits --scaling
        let inherited = resolve_connect_args(&make_connect("Native Box", None)).unwrap();
        assert_eq!(inherited.target, "192.0.2.15:4433");
        assert_eq!(inherited.scaling_mode, ScalingMode::Native);

        // CLI --scaling letterbox overrides saved profile's Native mode
        let cli_override_letterbox =
            resolve_connect_args(&make_connect("Native Box", Some(ScalingMode::Letterbox)))
                .unwrap();
        assert_eq!(cli_override_letterbox.scaling_mode, ScalingMode::Letterbox);

        // Editing only scaling_mode succeeds (all-None guard must allow scaling_mode-only edits)
        run_profile_command(&ProfileCommand::Edit {
            config_dir: config_dir.clone(),
            id_or_name: "Native Box".to_string(),
            name: None,
            host: None,
            group: None,
            interface: None,
            auto_reconnect: None,
            scaling_mode: Some(ScalingMode::Letterbox),
        })
        .unwrap();

        // CLI --scaling native overrides saved profile's Letterbox mode
        let cli_override_native =
            resolve_connect_args(&make_connect("Native Box", Some(ScalingMode::Native))).unwrap();
        assert_eq!(cli_override_native.scaling_mode, ScalingMode::Native);

        // Ad-hoc target defaults to Letterbox and honors CLI --scaling native
        let adhoc_default = resolve_connect_args(&make_connect("192.0.2.15:4433", None)).unwrap();
        assert_eq!(adhoc_default.scaling_mode, ScalingMode::Letterbox);
        let adhoc_native =
            resolve_connect_args(&make_connect("192.0.2.15:4433", Some(ScalingMode::Native)))
                .unwrap();
        assert_eq!(adhoc_native.scaling_mode, ScalingMode::Native);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
