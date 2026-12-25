//! Lean 7-command clap command tree and argument validation for `dazzdrop`.

use std::ffi::OsString;
use std::sync::OnceLock;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use dazzdrop_core::{ChannelKind, ConflictPolicy, ProtocolKind, TrustLevel};
use dazzdrop_protocol::PROTOCOL_VERSION;

use crate::help::render_command_help;

/// Formatted version banner printed by `dazzdrop --version` / `-V`.
pub fn version_banner() -> &'static str {
    static BANNER: OnceLock<String> = OnceLock::new();
    BANNER
        .get_or_init(|| {
            format!(
                "{} (engine {}, protocol v{})",
                env!("CARGO_PKG_VERSION"),
                dazzdrop_engine::version(),
                PROTOCOL_VERSION
            )
        })
        .as_str()
}

/// Top-level `dazzdrop` CLI entrypoint.
#[derive(Debug, Parser)]
#[command(
    name = "dazzdrop",
    about = "Drop files, folders, and text across devices from the command line.",
    propagate_version = false,
    arg_required_else_help = true,
    subcommand_required = true
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    #[command(subcommand)]
    pub command: Command,
}

impl Cli {
    /// Builds the `clap::Command` tree with uniform custom help attached to every
    /// root, group, and leaf command and `--version`/`-V` configured at root only.
    pub fn command_with_help() -> clap::Command {
        let cmd = <Self as CommandFactory>::command().version(version_banner());
        attach_custom_help(cmd, &[])
    }

    /// Parses CLI arguments using the custom-help command tree.
    pub fn try_parse_args<I, T>(iter: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let matches = Self::command_with_help().try_get_matches_from(iter)?;
        Self::from_arg_matches(&matches)
    }

    /// Returns the `--json` flag value for the active command, if passed.
    pub fn json_option(&self) -> Option<&str> {
        match &self.command {
            Command::Send(args) => args.json.as_deref(),
            Command::Receive(args) => args.json.as_deref(),
            Command::Device(args) => match &args.command {
                None => args.list.json.as_deref(),
                Some(DeviceCommand::List(a)) => a.json.as_deref(),
                Some(DeviceCommand::Pair(a)) => a.json.as_deref(),
                Some(DeviceCommand::Trust(a)) => a.json.as_deref(),
                Some(DeviceCommand::Probe(a)) => a.json.as_deref(),
            },
            Command::Web(args) => match &args.command {
                None => args.create.json.as_deref(),
                Some(WebCommand::List(a)) => a.json.as_deref(),
                Some(WebCommand::Approve(a)) => a.json.as_deref(),
                Some(WebCommand::Reject(a)) => a.json.as_deref(),
                Some(WebCommand::Close(a)) => a.json.as_deref(),
            },
            Command::Status(args) => args.json.as_deref(),
            Command::Config { command } => match command {
                ConfigCommand::List(a) => a.json.as_deref(),
                ConfigCommand::Get(a) => a.json.as_deref(),
                ConfigCommand::Set(a) => a.json.as_deref(),
            },
            Command::Daemon { command } => match command {
                DaemonCommand::Start(a) => a.json.as_deref(),
                DaemonCommand::Stop(a) => a.json.as_deref(),
                DaemonCommand::Status(a) => a.json.as_deref(),
            },
        }
    }

    /// Returns `true` when `--json` was passed for the active command.
    pub fn is_json_mode(&self) -> bool {
        self.json_option().is_some()
    }
}

fn attach_custom_help(cmd: clap::Command, path: &[&str]) -> clap::Command {
    let help_text = render_command_help(path);
    let mut cmd = cmd.override_help(help_text);
    let sub_names: Vec<String> = cmd
        .get_subcommands()
        .map(|sc| sc.get_name().to_string())
        .collect();
    for name in sub_names {
        let mut child_path: Vec<&str> = path.to_vec();
        child_path.push(&name);
        cmd = cmd.mut_subcommand(&name, |sub| attach_custom_help(sub, &child_path));
    }
    cmd
}

/// Hidden automation flags backed by environment variables (`DAZZDROP_IPC`,
/// `DAZZDROP_PROMPT_DISABLED`). Never shown in visible help output.
#[derive(Debug, Clone, Default, Args)]
pub struct GlobalArgs {
    /// Override local runtime IPC endpoint.
    #[arg(long, global = true, hide = true, value_name = "path")]
    pub ipc: Option<String>,

    /// Disable all interactive selection and confirmation prompts.
    #[arg(long, global = true, hide = true)]
    pub non_interactive: bool,

    /// Suppress non-essential progress and informational output on stderr.
    #[arg(long, global = true, hide = true)]
    pub quiet: bool,
}

/// Lean 7-command top-level surface.
#[derive(Debug, Subcommand)]
pub enum Command {
    // --- CORE COMMANDS ---
    /// Send files, folders, or text to a device.
    #[command(display_order = 1)]
    Send(SendArgs),

    /// Listen for and receive incoming transfers.
    #[command(display_order = 2)]
    Receive(ReceiveArgs),

    /// Discover, pair, trust, and probe devices.
    #[command(display_order = 3)]
    Device(DeviceArgs),

    /// Share with a browser using a temporary web session.
    #[command(display_order = 4)]
    Web(WebArgs),

    // --- ADDITIONAL COMMANDS ---
    /// Show runtime status, adapters, and transfers.
    #[command(display_order = 5)]
    Status(StatusArgs),

    /// View and update local settings and protocols.
    #[command(display_order = 6, arg_required_else_help = true)]
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },

    /// Manage the background runtime daemon.
    #[command(display_order = 7, arg_required_else_help = true)]
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
}

// -----------------------------------------------------------------------------
// JSON output selection
// -----------------------------------------------------------------------------

/// Parsed `--json` mode for a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonOutput {
    /// Plain `--json`: emit all allowed fields present on each object.
    Full(Vec<String>),
    /// `--json=a,b`: emit exactly the requested fields (using `null` if absent).
    Fields(Vec<String>),
}

// -----------------------------------------------------------------------------
// Value enums
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ProtocolArg {
    #[value(name = "dazzdrop")]
    Dazzdrop,
    #[value(name = "localsend")]
    Localsend,
    #[value(name = "quick_share", alias = "quick-share")]
    QuickShare,
    #[value(name = "airdrop")]
    Airdrop,
}

impl From<ProtocolArg> for ProtocolKind {
    fn from(value: ProtocolArg) -> Self {
        match value {
            ProtocolArg::Dazzdrop => Self::Dazzdrop,
            ProtocolArg::Localsend => Self::Localsend,
            ProtocolArg::QuickShare => Self::QuickShare,
            ProtocolArg::Airdrop => Self::Airdrop,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ChannelArg {
    #[value(name = "lan_direct", alias = "lan-direct")]
    LanDirect,
    #[value(name = "proximity_direct", alias = "proximity-direct")]
    ProximityDirect,
    #[value(name = "encrypted_relay", alias = "encrypted-relay")]
    EncryptedRelay,
    #[value(name = "web_local", alias = "web-local")]
    WebLocal,
    #[value(name = "web_relay", alias = "web-relay")]
    WebRelay,
}

impl From<ChannelArg> for ChannelKind {
    fn from(value: ChannelArg) -> Self {
        match value {
            ChannelArg::LanDirect => Self::LanDirect,
            ChannelArg::ProximityDirect => Self::ProximityDirect,
            ChannelArg::EncryptedRelay => Self::EncryptedRelay,
            ChannelArg::WebLocal => Self::WebLocal,
            ChannelArg::WebRelay => Self::WebRelay,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum WebChannelArg {
    #[value(name = "web_local", alias = "web-local")]
    WebLocal,
    #[value(name = "web_relay", alias = "web-relay")]
    WebRelay,
}

impl From<WebChannelArg> for ChannelKind {
    fn from(value: WebChannelArg) -> Self {
        match value {
            WebChannelArg::WebLocal => Self::WebLocal,
            WebChannelArg::WebRelay => Self::WebRelay,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ConflictPolicyArg {
    #[value(name = "auto_rename", alias = "auto-rename")]
    AutoRename,
    #[value(name = "overwrite")]
    Overwrite,
    #[value(name = "skip")]
    Skip,
}

impl From<ConflictPolicyArg> for ConflictPolicy {
    fn from(value: ConflictPolicyArg) -> Self {
        match value {
            ConflictPolicyArg::AutoRename => Self::AutoRename,
            ConflictPolicyArg::Overwrite => Self::Overwrite,
            ConflictPolicyArg::Skip => Self::Skip,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TrustLevelArg {
    #[value(name = "untrusted")]
    Untrusted,
    #[value(name = "trusted")]
    Trusted,
    #[value(name = "blocked")]
    Blocked,
}

impl From<TrustLevelArg> for TrustLevel {
    fn from(value: TrustLevelArg) -> Self {
        match value {
            TrustLevelArg::Untrusted => Self::Untrusted,
            TrustLevelArg::Trusted => Self::Trusted,
            TrustLevelArg::Blocked => Self::Blocked,
        }
    }
}

// -----------------------------------------------------------------------------
// Core commands: send, receive, device, web
// -----------------------------------------------------------------------------

/// `dazzdrop send [path...]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SendArgs {
    /// File or directory paths to send, or `-` to read UTF-8 text from stdin.
    #[arg(value_name = "path")]
    pub paths: Vec<String>,

    /// Target device name, ID, or host:port.
    #[arg(short = 'd', long = "to", alias = "device", value_name = "string")]
    pub device: Option<String>,

    /// Protocol: {dazzdrop|localsend|quick_share|airdrop}.
    #[arg(short = 'p', long, value_enum, value_name = "string")]
    pub protocol: Option<ProtocolArg>,

    /// Send text or link instead of files.
    #[arg(long, value_name = "string")]
    pub text: Option<String>,

    /// Send current clipboard content.
    #[arg(long)]
    pub clipboard: bool,

    /// Filename to assign when piping binary or text data from stdin.
    #[arg(long, value_name = "filename")]
    pub name: Option<String>,

    /// Receiver PIN (prompts if required).
    #[arg(long, value_name = "string", conflicts_with = "pin_stdin")]
    pub pin: Option<String>,

    /// Continue in desktop or daemon runtime.
    #[arg(long)]
    pub detach: bool,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,

    /// Hidden: read receiver PIN from stdin (conflicts with `--pin` and stdin payload).
    #[arg(long, hide = true, conflicts_with = "pin")]
    pub pin_stdin: bool,

    /// Hidden: send an explicit URL link item.
    #[arg(long, hide = true, value_name = "url")]
    pub link: Option<String>,

    /// Hidden: target active browser web session ID.
    #[arg(
        long,
        hide = true,
        value_name = "session-id",
        conflicts_with = "device"
    )]
    pub web_session: Option<String>,

    /// Hidden: force a specific transport channel.
    #[arg(long, hide = true, value_enum, value_name = "channel")]
    pub channel: Option<ChannelArg>,

    /// Hidden: maximum seconds to wait before timing out.
    #[arg(long, hide = true, value_name = "seconds")]
    pub timeout: Option<u64>,
}

impl SendArgs {
    /// Returns `true` if any argument requests reading the transfer payload from stdin.
    pub fn reads_payload_from_stdin(&self) -> bool {
        self.paths.iter().any(|p| p == "-")
            || self.text.as_deref() == Some("-")
            || self.link.as_deref() == Some("-")
    }
}

/// `dazzdrop receive`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ReceiveArgs {
    /// Save incoming files to directory.
    #[arg(short = 'o', long = "dir", alias = "receive-dir", value_name = "path")]
    pub dir: Option<String>,

    /// Accept offers only from matching sender.
    #[arg(short = 'f', long, value_name = "string")]
    pub from: Option<String>,

    /// Accept incoming offers without prompting.
    #[arg(short = 'y', long)]
    pub yes: bool,

    /// Keep listening for multiple incoming transfers.
    #[arg(short = 'w', long, conflicts_with = "once")]
    pub watch: bool,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,

    /// Hidden: receive a single incoming transfer and exit (default).
    #[arg(long, hide = true, conflicts_with = "watch")]
    pub once: bool,

    /// Hidden: target an existing `waiting_acceptance` transfer by ID.
    #[arg(long, hide = true, value_name = "transfer-id")]
    pub transfer_id: Option<String>,

    /// Hidden: override file conflict policy for this invocation only.
    #[arg(long, hide = true, value_enum, value_name = "policy")]
    pub conflict: Option<ConflictPolicyArg>,

    /// Hidden: expected short verification code.
    #[arg(long, hide = true, value_name = "code")]
    pub verify_code: Option<String>,

    /// Hidden: exit with code 5 if any item is skipped under conflict policy `skip`.
    #[arg(long, hide = true)]
    pub fail_on_skip: bool,

    /// Hidden: maximum seconds to wait for an offer before timing out.
    #[arg(long, hide = true, value_name = "seconds")]
    pub timeout: Option<u64>,

    /// Hidden: accept only the specified comma-separated item IDs (`dazzdrop` only).
    #[arg(long, hide = true, value_delimiter = ',', value_name = "item-ids")]
    pub select: Option<Vec<String>>,
}

/// `dazzdrop device [subcommand]` (omitting subcommand defaults to `list`).
#[derive(Debug, Clone, PartialEq, Eq, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct DeviceArgs {
    #[command(flatten)]
    pub list: DeviceListArgs,

    #[command(subcommand)]
    pub command: Option<DeviceCommand>,
}

/// `dazzdrop device <subcommand>`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum DeviceCommand {
    /// List nearby and trusted devices.
    #[command(alias = "ls")]
    List(DeviceListArgs),

    /// Create or join a device pairing.
    Pair(DevicePairArgs),

    /// View or manage trusted devices.
    Trust(DeviceTrustArgs),

    /// Probe a device endpoint directly.
    Probe(DeviceProbeArgs),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Args)]
pub struct DeviceListArgs {
    /// Filter devices supporting the specified protocol.
    #[arg(short = 'p', long, value_enum, value_name = "string")]
    pub protocol: Option<ProtocolArg>,

    /// Watch for device updates continuously.
    #[arg(short = 'w', long)]
    pub watch: bool,

    /// Include offline trusted devices.
    #[arg(long, alias = "include-offline-trusted")]
    pub all: bool,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,

    /// Hidden: maximum number of devices to display.
    #[arg(short = 'L', long, hide = true, value_name = "int")]
    pub limit: Option<u32>,

    /// Hidden: trigger an active discovery refresh before listing.
    #[arg(long, hide = true)]
    pub refresh: bool,

    /// Hidden: discovery wait window in seconds in ephemeral standalone mode.
    #[arg(long, hide = true, value_name = "seconds")]
    pub wait: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DevicePairArgs {
    /// Pairing QR payload, code, or device ID (omit to create an invitation).
    #[arg(value_name = "qr-or-code", conflicts_with_all = ["confirm", "reject"])]
    pub target: Option<String>,

    /// Confirm a pending pairing by ID.
    #[arg(
        long,
        value_name = "string",
        conflicts_with_all = ["reject", "target", "no_wait", "yes"]
    )]
    pub confirm: Option<String>,

    /// Reject a pending pairing by ID.
    #[arg(
        long,
        value_name = "string",
        conflicts_with_all = ["confirm", "target", "no_wait", "yes"]
    )]
    pub reject: Option<String>,

    /// Return immediately without waiting for confirmation.
    #[arg(long, conflicts_with = "yes")]
    pub no_wait: bool,

    /// Confirm pairing automatically without prompting.
    #[arg(short = 'y', long, conflicts_with = "no_wait")]
    pub yes: bool,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,

    /// Hidden: expected peer public key fingerprint anchor for `--confirm`.
    #[arg(long, hide = true, value_name = "fingerprint")]
    pub fingerprint: Option<String>,

    /// Hidden: optional rejection reason for `--reject`.
    #[arg(long, hide = true, value_name = "text")]
    pub reason: Option<String>,

    /// Hidden: allow pairing over encrypted relay in addition to LAN.
    #[arg(long, hide = true)]
    pub allow_relay: bool,

    /// Hidden: pairing invitation time-to-live in seconds.
    #[arg(long, hide = true, value_name = "seconds")]
    pub ttl: Option<u64>,

    /// Hidden: suppress terminal QR rendering on stderr.
    #[arg(long, hide = true)]
    pub no_qr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DeviceTrustArgs {
    /// Target device ID (omit to list saved trust records).
    #[arg(value_name = "device-id")]
    pub device_id: Option<String>,

    /// Mark device as trusted (default when device-id is provided).
    #[arg(long, conflicts_with_all = ["untrust", "block", "remove"])]
    pub trust: bool,

    /// Mark device as untrusted.
    #[arg(long, conflicts_with_all = ["trust", "block", "remove"])]
    pub untrust: bool,

    /// Block device.
    #[arg(long, conflicts_with_all = ["trust", "untrust", "remove"])]
    pub block: bool,

    /// Remove trust record and pinned key.
    #[arg(long, conflicts_with_all = ["trust", "untrust", "block"])]
    pub remove: bool,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,

    /// Hidden: filter trust list by trust level.
    #[arg(long, hide = true, value_enum, value_name = "level")]
    pub level: Option<TrustLevelArg>,

    /// Hidden: reset a mismatched pinned public key after explicit verification.
    #[arg(long, hide = true)]
    pub reset_key_pinning: bool,

    /// Hidden: observed public key anchor required when `--reset-key-pinning` is set.
    #[arg(long, hide = true, value_name = "key", requires = "reset_key_pinning")]
    pub expected_public_key: Option<String>,

    /// Hidden: confirm high-risk trust update without interactive prompting.
    #[arg(short = 'y', long, hide = true)]
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DeviceProbeArgs {
    /// Target `host:port` or `http(s)://host:port` endpoint to probe.
    #[arg(value_name = "endpoint")]
    pub endpoint: String,

    /// Protocol adapter to probe (`dazzdrop`, `localsend`, `quick_share`, or `airdrop`).
    #[arg(short = 'p', long, value_enum, value_name = "string")]
    pub protocol: Option<ProtocolArg>,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,

    /// Hidden: expected `device_id` to verify against peer identity.
    #[arg(long, hide = true, value_name = "device-id")]
    pub expected_device_id: Option<String>,
}

/// `dazzdrop web [path...] [subcommand]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct WebArgs {
    #[command(flatten)]
    pub create: WebCreateArgs,

    #[command(subcommand)]
    pub command: Option<WebCommand>,
}

/// `dazzdrop web <subcommand>`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum WebCommand {
    /// List active or recently closed web sessions.
    #[command(alias = "ls")]
    List(WebListArgs),

    /// Approve a pending browser guest joining a web session.
    Approve(WebPeerArgs),

    /// Reject a pending browser guest.
    Reject(WebPeerArgs),

    /// Close a web session and revoke its access token.
    Close(WebCloseArgs),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Args)]
pub struct WebCreateArgs {
    /// Optional preset files or directories to share with the browser guest.
    #[arg(value_name = "path", conflicts_with = "receive_only")]
    pub paths: Vec<String>,

    /// Only accept uploads from the browser guest.
    #[arg(long, conflicts_with = "paths")]
    pub receive_only: bool,

    /// Keep session active in desktop or daemon runtime and exit.
    #[arg(long, conflicts_with = "yes")]
    pub detach: bool,

    /// Auto-approve browser guest and incoming uploads in foreground mode.
    #[arg(short = 'y', long, conflicts_with = "detach")]
    pub yes: bool,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,

    /// Hidden: optional preset UTF-8 text payload.
    #[arg(long, hide = true, value_name = "content")]
    pub text: Option<String>,

    /// Hidden: optional preset link payload.
    #[arg(long, hide = true, value_name = "url")]
    pub link: Option<String>,

    /// Hidden: web session transport channel (`web_local` or `web_relay`).
    #[arg(long, hide = true, value_enum, value_name = "channel")]
    pub channel: Option<WebChannelArg>,

    /// Hidden: maximum number of transfers allowed during this session.
    #[arg(long, hide = true, value_name = "n")]
    pub max_transfers: Option<u32>,

    /// Hidden: session time-to-live in seconds.
    #[arg(long, hide = true, value_name = "seconds")]
    pub ttl: Option<u64>,

    /// Hidden: suppress terminal QR rendering on stderr.
    #[arg(long, hide = true)]
    pub no_qr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct WebPeerArgs {
    /// Target web session ID (or pending guest ID when only one session is active).
    #[arg(value_name = "id")]
    pub first: String,

    /// Pending browser guest identifier.
    #[arg(value_name = "peer-id")]
    pub second: Option<String>,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct WebCloseArgs {
    /// Target web session ID.
    #[arg(value_name = "id")]
    pub session_id: String,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct WebListArgs {
    /// Include recently closed or expired web sessions.
    #[arg(long, alias = "include-closed")]
    pub all: bool,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,
}

// -----------------------------------------------------------------------------
// Additional commands: status, config, daemon
// -----------------------------------------------------------------------------

/// `dazzdrop status`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct StatusArgs {
    /// Show recent transfer history.
    #[arg(long, conflicts_with_all = ["cancel", "clear", "watch"])]
    pub history: bool,

    /// Maximum number of history entries to show.
    #[arg(short = 'L', long, value_name = "int")]
    pub limit: Option<u32>,

    /// Cancel an active transfer by ID.
    #[arg(
        long,
        value_name = "string",
        conflicts_with_all = ["history", "clear", "watch", "retry"]
    )]
    pub cancel: Option<String>,

    /// Retry unfinished items of a failed, cancelled, or expired outgoing transfer by ID.
    #[arg(
        long,
        value_name = "string",
        conflicts_with_all = ["history", "cancel", "clear", "watch"]
    )]
    pub retry: Option<String>,

    /// Hidden: include already-completed items when retrying with `--retry`.
    #[arg(long, hide = true)]
    pub include_completed: bool,

    /// Clear completed transfer history (keeps saved files).
    #[arg(long, conflicts_with_all = ["history", "cancel", "watch"])]
    pub clear: bool,

    /// Skip confirmation when clearing history.
    #[arg(short = 'f', long)]
    pub force: bool,

    /// Stream live runtime events continuously.
    #[arg(short = 'w', long, conflicts_with_all = ["history", "cancel", "clear"])]
    pub watch: bool,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,
}

/// `dazzdrop config <subcommand>`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConfigCommand {
    /// List all configuration keys and values.
    #[command(alias = "ls")]
    List(ConfigListArgs),

    /// Read a single configuration key.
    Get(ConfigGetArgs),

    /// Update a configuration key or protocol control.
    Set(ConfigSetArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ConfigListArgs {
    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ConfigGetArgs {
    /// Configuration key name (e.g. `display_name`, `localsend.enabled`).
    #[arg(value_name = "key")]
    pub key: String,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ConfigSetArgs {
    /// Configuration key name.
    #[arg(value_name = "key")]
    pub key: String,

    /// New value for the key (omit when using `--pin-stdin` or `--unset`).
    #[arg(value_name = "value")]
    pub value: Option<String>,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,

    /// Hidden: read a protocol receive PIN from stdin.
    #[arg(long, hide = true, conflicts_with = "unset")]
    pub pin_stdin: bool,

    /// Hidden: unset an optional configuration key or clear a configured protocol PIN.
    #[arg(long, hide = true, conflicts_with = "pin_stdin")]
    pub unset: bool,
}

/// `dazzdrop daemon <subcommand>`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum DaemonCommand {
    /// Start the headless persistent local runtime.
    Start(DaemonStartArgs),

    /// Stop the running headless daemon cleanly.
    Stop(DaemonStopArgs),

    /// Check whether a local runtime host is running.
    Status(DaemonStatusArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DaemonStartArgs {
    /// Output startup info as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,

    /// Hidden: run in the foreground (default behavior).
    #[arg(long, hide = true)]
    pub foreground: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DaemonStopArgs {
    /// Force shutdown even if active transfers or web sessions exist.
    #[arg(short = 'f', long)]
    pub force: bool,

    /// Output result as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DaemonStatusArgs {
    /// Output runtime info as JSON (optionally `--json=field1,field2`).
    #[arg(
        long,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "fields"
    )]
    pub json: Option<String>,
}

// -----------------------------------------------------------------------------
// Cross-flag & semantic usage validation
// -----------------------------------------------------------------------------

/// Validation error mapped to `CliExitCode::UsageError` (`2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliUsageError {
    pub message: String,
}

impl CliUsageError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for CliUsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliUsageError {}

impl Cli {
    /// Validates cross-flag constraints before dispatching to the runtime.
    pub fn validate(&self) -> Result<(), CliUsageError> {
        match &self.command {
            Command::Send(args) => {
                if args.pin_stdin && args.reads_payload_from_stdin() {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `--pin-stdin` cannot be combined with reading payload from stdin (`-`)",
                    ));
                }
            }
            Command::Device(args) => match &args.command {
                None => {
                    if args.list.limit == Some(0) {
                        return Err(CliUsageError::new(
                            "INVALID_ARGUMENT: `-L/--limit` must be a positive integer",
                        ));
                    }
                }
                Some(DeviceCommand::List(list_args)) => {
                    if list_args.limit == Some(0) {
                        return Err(CliUsageError::new(
                            "INVALID_ARGUMENT: `-L/--limit` must be a positive integer",
                        ));
                    }
                }
                Some(DeviceCommand::Trust(trust_args)) => {
                    if trust_args.device_id.is_none()
                        && (trust_args.trust
                            || trust_args.untrust
                            || trust_args.block
                            || trust_args.remove
                            || trust_args.reset_key_pinning)
                    {
                        return Err(CliUsageError::new(
                            "INVALID_ARGUMENT: specify `<device-id>` when updating or removing trust",
                        ));
                    }
                    if trust_args.reset_key_pinning && trust_args.expected_public_key.is_none() {
                        return Err(CliUsageError::new(
                            "INVALID_ARGUMENT: `--reset-key-pinning` requires `--expected-public-key <key>`",
                        ));
                    }
                }
                _ => {}
            },
            Command::Status(args) => {
                if args.limit == Some(0) {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `-L/--limit` must be a positive integer",
                    ));
                }
                if args.limit.is_some() && !args.history {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `-L/--limit` requires `--history`",
                    ));
                }
                if args.force && !args.clear {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `-f/--force` requires `--clear`",
                    ));
                }
            }
            Command::Config {
                command: ConfigCommand::Set(args),
            } => {
                if args.unset && args.value.is_some() {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `config set --unset` does not accept a `<value>` argument",
                    ));
                }
                if args.pin_stdin && args.value.is_some() {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `config set --pin-stdin` does not accept a positional `<value>` argument",
                    ));
                }
                if !args.unset && !args.pin_stdin && args.value.is_none() {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `config set` requires `<value>`, `--pin-stdin`, or `--unset`",
                    ));
                }
            }
            _ => {}
        }

        Ok(())
    }

    /// Parses `--json` (plain full JSON or `--json=field1,field2`) against the
    /// command's allowed top-level fields.
    pub fn parse_json_output(
        &self,
        available_fields: &[&str],
    ) -> Result<Option<JsonOutput>, CliUsageError> {
        let Some(raw) = self.json_option() else {
            return Ok(None);
        };

        if raw.trim().is_empty() {
            return Ok(Some(JsonOutput::Full(
                available_fields.iter().map(|s| (*s).to_string()).collect(),
            )));
        }

        let fields: Vec<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();

        if fields.is_empty() {
            return Ok(Some(JsonOutput::Full(
                available_fields.iter().map(|s| (*s).to_string()).collect(),
            )));
        }

        let unknown: Vec<&str> = fields
            .iter()
            .map(String::as_str)
            .filter(|f| !available_fields.contains(f))
            .collect();

        if !unknown.is_empty() {
            return Err(CliUsageError::new(format!(
                "Unknown JSON field(s): {}.\nAvailable fields: {}",
                unknown.join(", "),
                available_fields.join(", ")
            )));
        }

        Ok(Some(JsonOutput::Fields(fields)))
    }
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;

    use super::*;

    #[test]
    fn clap_command_tree_passes_debug_assert_with_zero_collisions() {
        Cli::command_with_help().debug_assert();
    }

    #[test]
    fn version_flag_prints_expected_banner() {
        let err = Cli::try_parse_args(["dazzdrop", "--version"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayVersion);
        let rendered = err.to_string();
        assert_eq!(
            rendered.trim(),
            format!(
                "dazzdrop {} (engine {}, protocol v{PROTOCOL_VERSION})",
                env!("CARGO_PKG_VERSION"),
                dazzdrop_engine::version()
            )
        );
    }

    #[test]
    fn parses_all_lean_7_commands_and_aliases() {
        let cases: &[&[&str]] = &[
            &[
                "dazzdrop",
                "send",
                "./report.pdf",
                "-d",
                "dev-1",
                "-p",
                "localsend",
                "--pin",
                "1234",
                "--detach",
                "--json",
            ],
            &["dazzdrop", "send", "--to", "dev-1", "--text", "hello"],
            &["dazzdrop", "send", "--device", "dev-1", "--clipboard"],
            &["dazzdrop", "send", "--json", "./file.txt", "-d", "dev-1"],
            &[
                "dazzdrop",
                "send",
                "./file.txt",
                "-d",
                "dev-1",
                "--json=transfer_id,state",
            ],
            &[
                "dazzdrop",
                "receive",
                "-o",
                "/tmp/drops",
                "-f",
                "Alice",
                "-y",
                "-w",
                "--json",
            ],
            &["dazzdrop", "receive", "--dir", "/tmp/drops", "--json=state"],
            &["dazzdrop", "device"],
            &["dazzdrop", "device", "--all", "-p", "dazzdrop", "--json"],
            &["dazzdrop", "device", "list", "-w", "-p", "quick_share"],
            &["dazzdrop", "device", "ls", "--all", "--json"],
            &["dazzdrop", "device", "pair"],
            &["dazzdrop", "device", "pair", "--no-wait", "--json"],
            &["dazzdrop", "device", "pair", "123-456", "-y"],
            &["dazzdrop", "device", "pair", "--confirm", "pair-1"],
            &["dazzdrop", "device", "pair", "--reject", "pair-1"],
            &["dazzdrop", "device", "trust"],
            &["dazzdrop", "device", "trust", "dev-1"],
            &["dazzdrop", "device", "trust", "dev-1", "--trust"],
            &["dazzdrop", "device", "trust", "dev-1", "--untrust"],
            &["dazzdrop", "device", "trust", "dev-1", "--block"],
            &["dazzdrop", "device", "trust", "dev-1", "--remove"],
            &["dazzdrop", "device", "probe", "192.168.1.5:43210"],
            &[
                "dazzdrop",
                "device",
                "probe",
                "192.168.1.5:53317",
                "-p",
                "localsend",
                "--json",
            ],
            &[
                "dazzdrop",
                "device",
                "probe",
                "192.168.1.5:54321",
                "-p",
                "quick_share",
                "--json",
            ],
            &[
                "dazzdrop",
                "device",
                "probe",
                "https://192.168.1.5:8770",
                "-p",
                "airdrop",
                "--json",
            ],
            &[
                "dazzdrop",
                "device",
                "probe",
                "192.168.1.5:8770",
                "-p",
                "airdrop",
                "--json",
            ],
            &[
                "dazzdrop",
                "send",
                "./file.txt",
                "-d",
                "https://192.168.1.5:8770",
                "-p",
                "airdrop",
                "--json",
            ],
            &[
                "dazzdrop",
                "send",
                "--link",
                "https://dazzdrop.dazzlabs.io",
                "-d",
                "192.168.1.5:8770",
                "-p",
                "airdrop",
            ],
            &["dazzdrop", "web"],
            &["dazzdrop", "web", "--receive-only", "-y"],
            &[
                "dazzdrop", "web", "./a.txt", "./b.txt", "--detach", "--json",
            ],
            &["dazzdrop", "web", "--detach", "./a.txt"],
            &["dazzdrop", "web", "list", "--all", "--json"],
            &["dazzdrop", "web", "ls"],
            &["dazzdrop", "web", "approve", "ws-1", "guest-1"],
            &["dazzdrop", "web", "reject", "ws-1", "guest-1"],
            &["dazzdrop", "web", "close", "ws-1"],
            &["dazzdrop", "status", "--json"],
            &["dazzdrop", "status", "--history", "-L", "10", "--json"],
            &["dazzdrop", "status", "--cancel", "tr-1"],
            &["dazzdrop", "status", "--clear", "-f"],
            &["dazzdrop", "status", "-w"],
            &["dazzdrop", "config", "list", "--json"],
            &["dazzdrop", "config", "ls"],
            &["dazzdrop", "config", "get", "display_name", "--json"],
            &["dazzdrop", "config", "set", "localsend.enabled", "false"],
            &["dazzdrop", "daemon", "start", "--json"],
            &["dazzdrop", "daemon", "stop", "-f", "--json"],
            &["dazzdrop", "daemon", "status", "--json"],
        ];

        for argv in cases {
            let parsed = Cli::try_parse_args(*argv)
                .unwrap_or_else(|e| panic!("failed to parse {argv:?}: {e}"));
            parsed
                .validate()
                .unwrap_or_else(|e| panic!("failed to validate {argv:?}: {e}"));
        }
    }

    #[test]
    fn plain_json_and_field_projection_both_work() {
        let full_cli = Cli::try_parse_args(["dazzdrop", "status", "--json"]).unwrap();
        assert_eq!(
            full_cli.parse_json_output(&["mode", "epoch"]).unwrap(),
            Some(JsonOutput::Full(vec!["mode".into(), "epoch".into()]))
        );

        let proj_cli = Cli::try_parse_args(["dazzdrop", "status", "--json=mode"]).unwrap();
        assert_eq!(
            proj_cli.parse_json_output(&["mode", "epoch"]).unwrap(),
            Some(JsonOutput::Fields(vec!["mode".into()]))
        );

        let bad_cli = Cli::try_parse_args(["dazzdrop", "status", "--json=bogus"]).unwrap();
        let err = bad_cli.parse_json_output(&["mode", "epoch"]).unwrap_err();
        assert!(err.message.contains("bogus"));
        assert!(err.message.contains("mode, epoch"));
    }

    #[test]
    fn rejects_invalid_flag_combinations() {
        let pin_stdin = Cli::try_parse_args(["dazzdrop", "send", "-", "--pin-stdin"]).unwrap();
        assert!(pin_stdin
            .validate()
            .unwrap_err()
            .message
            .contains("--pin-stdin"));

        let limit_without_history = Cli::try_parse_args(["dazzdrop", "status", "-L", "5"]).unwrap();
        assert!(limit_without_history
            .validate()
            .unwrap_err()
            .message
            .contains("--history"));

        let force_without_clear = Cli::try_parse_args(["dazzdrop", "status", "-f"]).unwrap();
        assert!(force_without_clear
            .validate()
            .unwrap_err()
            .message
            .contains("--clear"));

        let trust_flag_without_id =
            Cli::try_parse_args(["dazzdrop", "device", "trust", "--block"]).unwrap();
        assert!(trust_flag_without_id
            .validate()
            .unwrap_err()
            .message
            .contains("<device-id>"));
    }
}
