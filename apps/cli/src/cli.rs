//! Clap command tree and argument validation for `omnidrop` (`specs/clients/cli.md` §4).

use clap::{Args, Parser, Subcommand, ValueEnum};
use omnidrop_core::{
    ChannelKind, ConflictPolicy, ProtocolKind, TransferDirection, TransferState, TrustLevel,
    WebSessionMode,
};

const TOP_LEVEL_HELP_TEMPLATE: &str = "\
OmniDrop multi-protocol cross-device drop CLI

USAGE
  {usage}

CORE COMMANDS
  send:        Quickly send files, directories, text, or links (alias for transfer send)
  receive:     Listen for and receive incoming transfer offers (alias for transfer receive)
  transfer:    Send, receive, list, inspect, cancel, and clear transfers
  device:      Discover nearby multi-protocol devices and probe endpoints
  web:         Create and manage clientless browser web sessions (omnidrop only)

TRUST & ADAPTER COMMANDS
  pair:        Create, join, confirm, and reject device pairings (omnidrop only)
  trust:       Manage local trust records and public-key pinning (omnidrop only)
  adapter:     Inspect, enable, and disable protocol adapters

GENERAL COMMANDS
  status:      Show local runtime, adapters, online devices, and active transfers
  daemon:      Manage the headless persistent local runtime (start / stop / status)
  config:      List, get, and set local identity and receive settings
  completion:  Generate shell completion scripts
  version:     Show CLI and active runtime version information
  help:        Print this message or the help of the given subcommand(s)

INHERITED FLAGS
{options}
";

/// Top-level `omnidrop` CLI entrypoint.
#[derive(Debug, Parser)]
#[command(
    name = "omnidrop",
    about = "OmniDrop multi-protocol cross-device drop CLI",
    help_template = TOP_LEVEL_HELP_TEMPLATE,
    propagate_version = false,
    disable_version_flag = true,
    arg_required_else_help = true,
    subcommand_required = true
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    #[command(subcommand)]
    pub command: Command,
}

/// Inherited global flags shared across commands (`specs/clients/cli.md` §4.2).
#[derive(Debug, Clone, Default, Args)]
pub struct GlobalArgs {
    /// Override local runtime IPC endpoint (overrides `OMNIDROP_IPC`).
    #[arg(long, global = true, value_name = "PATH")]
    pub ipc: Option<String>,

    /// Disable all interactive selection and confirmation prompts.
    #[arg(long, global = true)]
    pub non_interactive: bool,

    /// Suppress non-essential progress and informational output on stderr.
    #[arg(long, global = true)]
    pub quiet: bool,

    /// Output JSON/NDJSON with an explicit comma-separated list of fields.
    /// Omit the field list to print available fields for the command on stderr.
    #[arg(
        long,
        global = true,
        num_args = 0..=1,
        default_missing_value = "",
        value_name = "FIELDS"
    )]
    pub json: Option<String>,

    /// Filter or project `--json` output with a jq expression (requires `--json`).
    #[arg(short = 'q', long, global = true, value_name = "EXPR")]
    pub jq: Option<String>,

    /// Format `--json` output with a template expression (requires `--json`).
    #[arg(short = 't', long, global = true, value_name = "TEMPLATE")]
    pub template: Option<String>,
}

/// Top-level subcommands ordered by semantic group.
#[derive(Debug, Subcommand)]
pub enum Command {
    // --- CORE COMMANDS ---
    /// Quickly send files, directories, text, or links (alias for `transfer send`).
    #[command(display_order = 1)]
    Send(SendArgs),

    /// Listen for and receive incoming transfer offers (alias for `transfer receive`).
    #[command(display_order = 2)]
    Receive(ReceiveArgs),

    /// Send, receive, list, inspect, cancel, and clear transfers.
    #[command(display_order = 3)]
    Transfer {
        #[command(subcommand)]
        command: TransferCommand,
    },

    /// Discover nearby multi-protocol devices and probe endpoints.
    #[command(display_order = 4)]
    Device {
        #[command(subcommand)]
        command: DeviceCommand,
    },

    /// Create and manage clientless browser web sessions (omnidrop only).
    #[command(display_order = 5)]
    Web {
        #[command(subcommand)]
        command: WebCommand,
    },

    // --- TRUST & ADAPTER COMMANDS ---
    /// Create, join, confirm, and reject device pairings (omnidrop only).
    #[command(display_order = 6)]
    Pair {
        #[command(subcommand)]
        command: PairCommand,
    },

    /// Manage local trust records and public-key pinning (omnidrop only).
    #[command(display_order = 7)]
    Trust {
        #[command(subcommand)]
        command: TrustCommand,
    },

    /// Inspect, enable, and disable protocol adapters.
    #[command(display_order = 8)]
    Adapter {
        #[command(subcommand)]
        command: AdapterCommand,
    },

    // --- GENERAL COMMANDS ---
    /// Show local runtime, adapters, online devices, and active transfers.
    #[command(display_order = 9)]
    Status(StatusArgs),

    /// Manage the headless persistent local runtime (`start` / `stop` / `status`).
    #[command(display_order = 10)]
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },

    /// List, get, and set local identity and receive settings.
    #[command(display_order = 11)]
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },

    /// Generate shell completion scripts.
    #[command(display_order = 12)]
    Completion(CompletionArgs),

    /// Show CLI and active runtime version information.
    #[command(display_order = 13)]
    Version,
}

// -----------------------------------------------------------------------------
// Value enums
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ProtocolArg {
    #[value(name = "omnidrop")]
    Omnidrop,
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
            ProtocolArg::Omnidrop => Self::Omnidrop,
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
pub enum TransferDirectionArg {
    #[value(name = "outgoing")]
    Outgoing,
    #[value(name = "incoming")]
    Incoming,
}

impl From<TransferDirectionArg> for TransferDirection {
    fn from(value: TransferDirectionArg) -> Self {
        match value {
            TransferDirectionArg::Outgoing => Self::Outgoing,
            TransferDirectionArg::Incoming => Self::Incoming,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TransferStateArg {
    #[value(name = "draft")]
    Draft,
    #[value(name = "offering")]
    Offering,
    #[value(name = "waiting_acceptance", alias = "waiting-acceptance")]
    WaitingAcceptance,
    #[value(name = "transferring")]
    Transferring,
    #[value(name = "verifying")]
    Verifying,
    #[value(name = "completed")]
    Completed,
    #[value(name = "rejected")]
    Rejected,
    #[value(name = "cancelled")]
    Cancelled,
    #[value(name = "failed")]
    Failed,
    #[value(name = "expired")]
    Expired,
}

impl From<TransferStateArg> for TransferState {
    fn from(value: TransferStateArg) -> Self {
        match value {
            TransferStateArg::Draft => Self::Draft,
            TransferStateArg::Offering => Self::Offering,
            TransferStateArg::WaitingAcceptance => Self::WaitingAcceptance,
            TransferStateArg::Transferring => Self::Transferring,
            TransferStateArg::Verifying => Self::Verifying,
            TransferStateArg::Completed => Self::Completed,
            TransferStateArg::Rejected => Self::Rejected,
            TransferStateArg::Cancelled => Self::Cancelled,
            TransferStateArg::Failed => Self::Failed,
            TransferStateArg::Expired => Self::Expired,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum WebSessionModeArg {
    #[value(name = "receive_from_web", alias = "receive-from-web")]
    ReceiveFromWeb,
    #[value(name = "send_to_web", alias = "send-to-web")]
    SendToWeb,
    #[value(name = "bidirectional")]
    Bidirectional,
}

impl From<WebSessionModeArg> for WebSessionMode {
    fn from(value: WebSessionModeArg) -> Self {
        match value {
            WebSessionModeArg::ReceiveFromWeb => Self::ReceiveFromWeb,
            WebSessionModeArg::SendToWeb => Self::SendToWeb,
            WebSessionModeArg::Bidirectional => Self::Bidirectional,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellArg {
    Bash,
    Zsh,
    Fish,
    Powershell,
    Elvish,
}

// -----------------------------------------------------------------------------
// Core commands: send, receive, transfer, device, web
// -----------------------------------------------------------------------------

/// Arguments shared by `omnidrop send` and `omnidrop transfer send`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SendArgs {
    /// File/directory paths to send, or `-` to read UTF-8 text from stdin.
    #[arg(value_name = "PATH")]
    pub paths: Vec<String>,

    /// Target device ID or online display name (`--to` alias).
    #[arg(short = 'd', long, visible_alias = "to", value_name = "ID_OR_NAME")]
    pub device: Option<String>,

    /// Target active browser web session ID.
    #[arg(long, value_name = "SESSION_ID", conflicts_with = "device")]
    pub web_session: Option<String>,

    /// Send inline UTF-8 text (`-` reads text from stdin).
    #[arg(long, value_name = "CONTENT")]
    pub text: Option<String>,

    /// Send a URL/link (`-` reads URL from stdin).
    #[arg(long, value_name = "URL")]
    pub link: Option<String>,

    /// Capture and send a one-shot snapshot of the local clipboard.
    #[arg(long)]
    pub clipboard: bool,

    /// Override the transfer protocol for this invocation only.
    #[arg(short = 'p', long, value_enum, value_name = "PROTOCOL")]
    pub protocol: Option<ProtocolArg>,

    /// Force a specific transport channel for this invocation.
    #[arg(long, value_enum, value_name = "CHANNEL")]
    pub channel: Option<ChannelArg>,

    /// Receiver PIN for protocols that require PIN verification (prefer `--pin-stdin`).
    #[arg(long, value_name = "PIN", conflicts_with = "pin_stdin")]
    pub pin: Option<String>,

    /// Read receiver PIN from stdin (cannot be combined with stdin payload `-`).
    #[arg(long, conflicts_with = "pin")]
    pub pin_stdin: bool,

    /// Hand off the transfer to a persistent host (`desktop` or `daemon`) and exit.
    #[arg(long)]
    pub detach: bool,

    /// Maximum seconds to wait before timing out.
    #[arg(long, value_name = "SECONDS")]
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

/// Arguments shared by `omnidrop receive` and `omnidrop transfer receive`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ReceiveArgs {
    /// Target an existing `waiting_acceptance` transfer by ID.
    #[arg(long, value_name = "TRANSFER_ID")]
    pub transfer_id: Option<String>,

    /// Filter incoming offers by sender device ID or display name.
    #[arg(long, value_name = "ID_OR_NAME")]
    pub from: Option<String>,

    /// Override destination directory for this invocation only.
    #[arg(long, value_name = "DIR")]
    pub receive_dir: Option<String>,

    /// Override file conflict policy for this invocation only.
    #[arg(long, value_enum, value_name = "POLICY")]
    pub conflict: Option<ConflictPolicyArg>,

    /// Receive a single incoming transfer and exit (default).
    #[arg(long, conflicts_with = "watch")]
    pub once: bool,

    /// Continuously listen for and receive incoming transfers.
    #[arg(short = 'w', long, conflicts_with = "once")]
    pub watch: bool,

    /// Explicitly approve incoming transfer(s) for this single invocation.
    #[arg(short = 'y', long)]
    pub yes: bool,

    /// Expected short verification code (required non-interactively when present on offer).
    #[arg(long, value_name = "CODE")]
    pub verify_code: Option<String>,

    /// Exit with code 5 if any item is skipped under conflict policy `skip`.
    #[arg(long)]
    pub fail_on_skip: bool,

    /// Maximum seconds to wait for an offer before timing out.
    #[arg(long, value_name = "SECONDS")]
    pub timeout: Option<u64>,
}

/// `omnidrop transfer <subcommand>`.
#[derive(Debug, Subcommand)]
pub enum TransferCommand {
    /// Send files, directories, text, links, or a clipboard snapshot.
    Send(SendArgs),

    /// Listen for and receive incoming transfer offers.
    Receive(ReceiveArgs),

    /// List active and historical transfers.
    List(TransferListArgs),

    /// Inspect metadata and item details for a single transfer.
    View(TransferViewArgs),

    /// Cancel an active or pending transfer.
    Cancel(TransferCancelArgs),

    /// Delete one or more terminal transfer history records (keeps saved files).
    Clear(TransferClearArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TransferListArgs {
    /// Filter by transfer direction.
    #[arg(long, value_enum, value_name = "DIRECTION")]
    pub direction: Option<TransferDirectionArg>,

    /// Filter by comma-separated transfer states.
    #[arg(long, value_enum, value_delimiter = ',', value_name = "STATES")]
    pub state: Vec<TransferStateArg>,

    /// Show only non-terminal active transfers.
    #[arg(long)]
    pub active: bool,

    /// Maximum number of transfers to return (positive integer).
    #[arg(short = 'L', long, value_name = "N")]
    pub limit: Option<u32>,

    /// Pagination cursor returned by a previous `transfer list` call.
    #[arg(long, value_name = "CURSOR")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TransferViewArgs {
    /// Identifier of the transfer to inspect.
    #[arg(value_name = "TRANSFER_ID")]
    pub transfer_id: String,

    /// Continuously watch progress and state changes until terminal state.
    #[arg(short = 'w', long)]
    pub watch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TransferCancelArgs {
    /// Identifier of the transfer to cancel.
    #[arg(value_name = "TRANSFER_ID")]
    pub transfer_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TransferClearArgs {
    /// Delete a single terminal transfer history record by ID.
    #[arg(long, value_name = "TRANSFER_ID", conflicts_with = "before")]
    pub transfer_id: Option<String>,

    /// Clear terminal history records older than this UTC millisecond timestamp.
    #[arg(long, value_name = "TIMESTAMP_MS", conflicts_with = "transfer_id")]
    pub before: Option<u64>,

    /// Confirm history deletion without interactive prompting.
    #[arg(short = 'y', long)]
    pub yes: bool,

    /// Force history deletion without interactive prompting.
    #[arg(short = 'f', long)]
    pub force: bool,
}

/// `omnidrop device <subcommand>`.
#[derive(Debug, Subcommand)]
pub enum DeviceCommand {
    /// List deduplicated nearby devices across enabled protocol adapters.
    List(DeviceListArgs),

    /// Actively probe a direct OmniDrop endpoint (`host:port`).
    Probe(DeviceProbeArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DeviceListArgs {
    /// Include offline previously trusted `omnidrop` devices.
    #[arg(long)]
    pub include_offline_trusted: bool,

    /// Filter devices supporting the specified protocol.
    #[arg(short = 'p', long, value_enum, value_name = "PROTOCOL")]
    pub protocol: Option<ProtocolArg>,

    /// Maximum number of devices to display (positive integer).
    #[arg(short = 'L', long, value_name = "N")]
    pub limit: Option<u32>,

    /// Trigger an active discovery refresh before listing.
    #[arg(long)]
    pub refresh: bool,

    /// Stream discovery updates continuously.
    #[arg(short = 'w', long)]
    pub watch: bool,

    /// Discovery wait window in seconds in ephemeral standalone mode.
    #[arg(long, value_name = "SECONDS")]
    pub wait: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DeviceProbeArgs {
    /// Target `host:port` endpoint to probe via OmniDrop protocol.
    #[arg(value_name = "HOST:PORT")]
    pub endpoint: String,

    /// Expected `device_id` to verify against the peer's signed identity.
    #[arg(long, value_name = "DEVICE_ID")]
    pub expected_device_id: Option<String>,
}

/// `omnidrop web <subcommand>`.
#[derive(Debug, Subcommand)]
pub enum WebCommand {
    /// Create a temporary clientless browser web session (`omnidrop` only).
    Create(WebCreateArgs),

    /// Approve a pending browser guest joining a web session.
    Approve(WebPeerArgs),

    /// Reject a pending browser guest.
    Reject(WebPeerArgs),

    /// Close a web session and revoke its one-time token.
    Close(WebCloseArgs),

    /// List active or recently closed web sessions.
    List(WebListArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct WebCreateArgs {
    /// Session data-flow direction.
    #[arg(long, value_enum, value_name = "MODE")]
    pub mode: Option<WebSessionModeArg>,

    /// Optional preset files/directories to attach to the web session.
    #[arg(value_name = "PATH")]
    pub paths: Vec<String>,

    /// Optional preset UTF-8 text payload for the web session.
    #[arg(long, value_name = "CONTENT")]
    pub text: Option<String>,

    /// Optional preset link payload for the web session.
    #[arg(long, value_name = "URL")]
    pub link: Option<String>,

    /// Web session transport channel (`web_local` or `web_relay`).
    #[arg(long, value_enum, value_name = "CHANNEL")]
    pub channel: Option<WebChannelArg>,

    /// Maximum number of transfers allowed during this session.
    #[arg(long, value_name = "N")]
    pub max_transfers: Option<u32>,

    /// Session time-to-live in seconds.
    #[arg(long, value_name = "SECONDS")]
    pub ttl: Option<u64>,

    /// Suppress terminal QR rendering on stderr.
    #[arg(long)]
    pub no_qr: bool,

    /// Hand off the web session to a persistent host (`desktop` or `daemon`) and exit.
    #[arg(long)]
    pub detach: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct WebPeerArgs {
    /// Target web session ID.
    #[arg(value_name = "SESSION_ID")]
    pub session_id: String,

    /// Pending browser guest identifier.
    #[arg(value_name = "PENDING_PEER_ID")]
    pub pending_peer_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct WebCloseArgs {
    /// Target web session ID.
    #[arg(value_name = "SESSION_ID")]
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct WebListArgs {
    /// Include recently closed or expired web sessions.
    #[arg(long)]
    pub include_closed: bool,
}

// -----------------------------------------------------------------------------
// Trust & adapter commands: pair, trust, adapter
// -----------------------------------------------------------------------------

/// `omnidrop pair <subcommand>`.
#[derive(Debug, Subcommand)]
pub enum PairCommand {
    /// Generate a one-time pairing invitation (`omnidrop` only).
    Create(PairCreateArgs),

    /// Join a pairing invitation by code, QR payload, or peer `device_id`.
    Join(PairJoinArgs),

    /// Confirm an active pairing with its verified key fingerprint anchor.
    Confirm(PairConfirmArgs),

    /// Reject or cancel an active pairing request.
    Reject(PairRejectArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct PairCreateArgs {
    /// Allow pairing over the zero-knowledge relay in addition to LAN.
    #[arg(long)]
    pub allow_relay: bool,

    /// Pairing invitation time-to-live in seconds.
    #[arg(long, value_name = "SECONDS")]
    pub ttl: Option<u64>,

    /// Suppress terminal QR rendering on stderr.
    #[arg(long)]
    pub no_qr: bool,

    /// Return invitation details immediately without waiting for a peer (persistent host only).
    #[arg(long, conflicts_with = "yes")]
    pub no_wait: bool,

    /// Automatically confirm an incoming pairing request in foreground mode.
    #[arg(short = 'y', long, conflicts_with = "no_wait")]
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct PairJoinArgs {
    /// Pairing code, QR payload, or LAN peer `device_id`.
    #[arg(value_name = "CODE_OR_QR_OR_DEVICE_ID")]
    pub target: String,

    /// Return pending pairing details immediately for two-step confirmation (persistent host only).
    #[arg(long, conflicts_with = "yes")]
    pub no_wait: bool,

    /// Automatically confirm the pairing after handshake without interactive prompting.
    #[arg(short = 'y', long, conflicts_with = "no_wait")]
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct PairConfirmArgs {
    /// Active pairing session identifier.
    #[arg(value_name = "PAIRING_ID")]
    pub pairing_id: String,

    /// Expected peer public key fingerprint anchor.
    #[arg(long, value_name = "FINGERPRINT")]
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct PairRejectArgs {
    /// Active pairing session identifier.
    #[arg(value_name = "PAIRING_ID")]
    pub pairing_id: String,

    /// Optional human-readable rejection reason.
    #[arg(long, value_name = "TEXT")]
    pub reason: Option<String>,
}

/// `omnidrop trust <subcommand>`.
#[derive(Debug, Subcommand)]
pub enum TrustCommand {
    /// List persisted `omnidrop` trust records.
    List(TrustListArgs),

    /// Update the trust level for an `omnidrop` device.
    Set(TrustSetArgs),

    /// Remove an `omnidrop` trust record and its pinned public key.
    Remove(TrustRemoveArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TrustListArgs {
    /// Filter records by trust level.
    #[arg(long, value_enum, value_name = "LEVEL")]
    pub level: Option<TrustLevelArg>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TrustSetArgs {
    /// Target `omnidrop` device ID.
    #[arg(value_name = "DEVICE_ID")]
    pub device_id: String,

    /// New trust level (`untrusted`, `trusted`, or `blocked`).
    #[arg(value_enum, value_name = "LEVEL")]
    pub level: TrustLevelArg,

    /// Reset a mismatched pinned public key after explicit verification.
    #[arg(long)]
    pub reset_key_pinning: bool,

    /// Observed public key anchor required when `--reset-key-pinning` is set.
    #[arg(long, value_name = "KEY", requires = "reset_key_pinning")]
    pub expected_public_key: Option<String>,

    /// Confirm high-risk trust update without interactive prompting.
    #[arg(short = 'y', long)]
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TrustRemoveArgs {
    /// Target `omnidrop` device ID.
    #[arg(value_name = "DEVICE_ID")]
    pub device_id: String,

    /// Confirm trust removal without interactive prompting.
    #[arg(short = 'y', long)]
    pub yes: bool,
}

/// `omnidrop adapter <subcommand>`.
#[derive(Debug, Subcommand)]
pub enum AdapterCommand {
    /// List all four protocol adapters with status, direction support, and capabilities.
    List(AdapterListArgs),

    /// Enable a third-party interoperability protocol adapter.
    Enable(AdapterToggleArgs),

    /// Disable a third-party interoperability protocol adapter.
    Disable(AdapterDisableArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct AdapterListArgs {
    /// Include detailed transport channel capability metadata.
    #[arg(long)]
    pub verbose: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct AdapterToggleArgs {
    /// Protocol adapter to enable.
    #[arg(value_enum, value_name = "PROTOCOL")]
    pub protocol: ProtocolArg,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct AdapterDisableArgs {
    /// Protocol adapter to disable (`omnidrop` cannot be disabled).
    #[arg(value_enum, value_name = "PROTOCOL")]
    pub protocol: ProtocolArg,

    /// Force disabling even when in-flight transfers exist on this protocol.
    #[arg(short = 'f', long)]
    pub force: bool,
}

// -----------------------------------------------------------------------------
// General commands: status, daemon, config, completion, version
// -----------------------------------------------------------------------------

/// `omnidrop status`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct StatusArgs {
    /// Continuously subscribe to runtime events and stream updates.
    #[arg(short = 'w', long)]
    pub watch: bool,
}

/// `omnidrop daemon <subcommand>`.
#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    /// Start the headless persistent local runtime (never attaches to an existing host).
    Start(DaemonStartArgs),

    /// Stop the running headless daemon cleanly.
    Stop(DaemonStopArgs),

    /// Probe the local IPC endpoint and display active runtime status.
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DaemonStartArgs {
    /// Run in the foreground instead of daemonizing (for service managers).
    #[arg(long)]
    pub foreground: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DaemonStopArgs {
    /// Force shutdown even if active transfers or web sessions exist.
    #[arg(short = 'f', long)]
    pub force: bool,
}

/// `omnidrop config <subcommand>`.
#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// List all effective identity and receive settings keys and values.
    List,

    /// Read a single configuration key.
    Get(ConfigGetArgs),

    /// Update a configuration key.
    Set(ConfigSetArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ConfigGetArgs {
    /// Configuration key name (e.g. `display_name`, `receive_directory`).
    #[arg(value_name = "KEY")]
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ConfigSetArgs {
    /// Configuration key name.
    #[arg(value_name = "KEY")]
    pub key: String,

    /// New value for the key (omit when using `--pin-stdin` or `--unset`).
    #[arg(value_name = "VALUE")]
    pub value: Option<String>,

    /// Read a protocol receive PIN from stdin instead of passing it on the command line.
    #[arg(long, conflicts_with = "unset")]
    pub pin_stdin: bool,

    /// Unset an optional configuration key or clear a configured protocol PIN.
    #[arg(long, conflicts_with = "pin_stdin")]
    pub unset: bool,
}

/// `omnidrop completion <shell>`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct CompletionArgs {
    /// Target shell to generate completions for.
    #[arg(value_enum, value_name = "SHELL")]
    pub shell: ShellArg,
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
    /// Validates cross-flag constraints defined in `specs/clients/cli.md` §§2.3, 4, 5.3.
    pub fn validate(&self) -> Result<(), CliUsageError> {
        // 1. `--jq` and `--template` require `--json` and are mutually exclusive.
        if self.global.jq.is_some() && self.global.json.is_none() {
            return Err(CliUsageError::new(
                "INVALID_ARGUMENT: `-q/--jq` requires `--json <fields>`",
            ));
        }
        if self.global.template.is_some() && self.global.json.is_none() {
            return Err(CliUsageError::new(
                "INVALID_ARGUMENT: `-t/--template` requires `--json <fields>`",
            ));
        }
        if self.global.jq.is_some() && self.global.template.is_some() {
            return Err(CliUsageError::new(
                "INVALID_ARGUMENT: `-q/--jq` and `-t/--template` cannot be used together",
            ));
        }

        // 2. Command-specific usage constraints.
        match &self.command {
            Command::Send(args)
            | Command::Transfer {
                command: TransferCommand::Send(args),
            } => {
                if args.pin_stdin && args.reads_payload_from_stdin() {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `--pin-stdin` cannot be combined with reading payload from stdin (`-`)",
                    ));
                }
            }
            Command::Transfer {
                command: TransferCommand::List(args),
            } => {
                if args.limit == Some(0) {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `-L/--limit` must be a positive integer",
                    ));
                }
            }
            Command::Device {
                command: DeviceCommand::List(args),
            } => {
                if args.limit == Some(0) {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `-L/--limit` must be a positive integer",
                    ));
                }
            }
            Command::Trust {
                command: TrustCommand::Set(args),
            } => {
                if args.reset_key_pinning && args.expected_public_key.is_none() {
                    return Err(CliUsageError::new(
                        "INVALID_ARGUMENT: `--reset-key-pinning` requires `--expected-public-key <key>`",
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

    /// Parses and validates explicit `--json <fields>` against a command's allowed top-level fields.
    ///
    /// Returns `Ok(None)` if `--json` was not passed, `Ok(Some(fields))` when all requested fields
    /// are valid, or `Err(CliUsageError)` listing available fields when omitted or unknown.
    pub fn parse_json_fields(
        &self,
        available_fields: &[&str],
    ) -> Result<Option<Vec<String>>, CliUsageError> {
        let Some(raw) = self.global.json.as_deref() else {
            return Ok(None);
        };

        let fields: Vec<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();

        if fields.is_empty() {
            return Err(CliUsageError::new(format!(
                "Specify one or more comma-separated fields for `--json <fields>`.\nAvailable fields: {}",
                available_fields.join(", ")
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

        Ok(Some(fields))
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn clap_command_tree_passes_debug_assert_with_zero_collisions() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_core_send_and_transfer_send_equivalently() {
        let short = Cli::try_parse_from([
            "omnidrop",
            "send",
            "./report.pdf",
            "--to",
            "dev-1",
            "-p",
            "localsend",
            "--detach",
            "--pin",
            "1234",
        ])
        .unwrap();
        short.validate().unwrap();

        let full = Cli::try_parse_from([
            "omnidrop",
            "transfer",
            "send",
            "./report.pdf",
            "-d",
            "dev-1",
            "--protocol",
            "localsend",
            "--detach",
            "--pin",
            "1234",
        ])
        .unwrap();
        full.validate().unwrap();

        let (
            Command::Send(a),
            Command::Transfer {
                command: TransferCommand::Send(b),
            },
        ) = (short.command, full.command)
        else {
            panic!("unexpected command variants");
        };
        assert_eq!(a, b);
        assert_eq!(a.paths, vec!["./report.pdf"]);
        assert_eq!(a.device.as_deref(), Some("dev-1"));
        assert_eq!(a.protocol, Some(ProtocolArg::Localsend));
        assert!(a.detach);
        assert_eq!(a.pin.as_deref(), Some("1234"));
    }

    #[test]
    fn parses_core_receive_and_transfer_receive_equivalently() {
        let short = Cli::try_parse_from([
            "omnidrop",
            "receive",
            "--receive-dir",
            "/tmp/drops",
            "--from",
            "dev-2",
            "--transfer-id",
            "tr-42",
            "-y",
            "--verify-code",
            "4821",
            "-w",
        ])
        .unwrap();
        short.validate().unwrap();

        let full = Cli::try_parse_from([
            "omnidrop",
            "transfer",
            "receive",
            "--receive-dir",
            "/tmp/drops",
            "--from",
            "dev-2",
            "--transfer-id",
            "tr-42",
            "--yes",
            "--verify-code",
            "4821",
            "--watch",
        ])
        .unwrap();
        full.validate().unwrap();

        let (
            Command::Receive(a),
            Command::Transfer {
                command: TransferCommand::Receive(b),
            },
        ) = (short.command, full.command)
        else {
            panic!("unexpected command variants");
        };
        assert_eq!(a, b);
        assert!(a.yes);
        assert!(a.watch);
        assert_eq!(a.verify_code.as_deref(), Some("4821"));
    }

    #[test]
    fn parses_all_command_groups() {
        let cases: &[&[&str]] = &[
            &["omnidrop", "transfer", "list", "-L", "20", "--active"],
            &["omnidrop", "transfer", "view", "tr-1", "-w"],
            &["omnidrop", "transfer", "cancel", "tr-1"],
            &["omnidrop", "transfer", "clear", "-f"],
            &[
                "omnidrop",
                "device",
                "list",
                "-L",
                "10",
                "-w",
                "-p",
                "quick_share",
            ],
            &["omnidrop", "device", "probe", "192.168.1.5:43210"],
            &[
                "omnidrop",
                "web",
                "create",
                "--mode",
                "bidirectional",
                "--detach",
            ],
            &["omnidrop", "web", "approve", "ws-1", "guest-1"],
            &["omnidrop", "web", "reject", "ws-1", "guest-1"],
            &["omnidrop", "web", "close", "ws-1"],
            &["omnidrop", "web", "list", "--include-closed"],
            &[
                "omnidrop",
                "pair",
                "create",
                "--allow-relay",
                "--ttl",
                "180",
            ],
            &["omnidrop", "pair", "join", "123-456", "--no-wait"],
            &[
                "omnidrop",
                "pair",
                "confirm",
                "pair-1",
                "--fingerprint",
                "ABCD-1234",
            ],
            &[
                "omnidrop", "pair", "reject", "pair-1", "--reason", "mismatch",
            ],
            &["omnidrop", "trust", "list", "--level", "trusted"],
            &[
                "omnidrop",
                "trust",
                "set",
                "dev-1",
                "trusted",
                "--reset-key-pinning",
                "--expected-public-key",
                "ed25519:abc",
                "-y",
            ],
            &["omnidrop", "trust", "remove", "dev-1", "-y"],
            &["omnidrop", "adapter", "list", "--verbose"],
            &["omnidrop", "adapter", "enable", "localsend"],
            &["omnidrop", "adapter", "disable", "airdrop", "-f"],
            &["omnidrop", "status", "-w"],
            &["omnidrop", "daemon", "start", "--foreground"],
            &["omnidrop", "daemon", "stop", "-f"],
            &["omnidrop", "daemon", "status"],
            &["omnidrop", "config", "list"],
            &["omnidrop", "config", "get", "display_name"],
            &["omnidrop", "config", "set", "display_name", "Workstation"],
            &["omnidrop", "completion", "zsh"],
            &["omnidrop", "version"],
        ];

        for argv in cases {
            let parsed = Cli::try_parse_from(*argv)
                .unwrap_or_else(|e| panic!("failed to parse {argv:?}: {e}"));
            parsed
                .validate()
                .unwrap_or_else(|e| panic!("failed to validate {argv:?}: {e}"));
        }
    }

    #[test]
    fn rejects_jq_without_json() {
        let cli = Cli::try_parse_from(["omnidrop", "status", "-q", ".owner_kind"]).unwrap();
        let err = cli.validate().unwrap_err();
        assert!(err.message.contains("--jq"));
        assert!(err.message.contains("--json"));
    }

    #[test]
    fn rejects_template_without_json() {
        let cli = Cli::try_parse_from(["omnidrop", "status", "-t", "{{.owner_kind}}"]).unwrap();
        let err = cli.validate().unwrap_err();
        assert!(err.message.contains("--template"));
        assert!(err.message.contains("--json"));
    }

    #[test]
    fn rejects_jq_and_template_together() {
        let cli = Cli::try_parse_from([
            "omnidrop",
            "status",
            "--json",
            "owner_kind",
            "-q",
            ".owner_kind",
            "-t",
            "{{.owner_kind}}",
        ])
        .unwrap();
        let err = cli.validate().unwrap_err();
        assert!(err.message.contains("--jq"));
        assert!(err.message.contains("--template"));
    }

    #[test]
    fn rejects_pin_stdin_with_stdin_payload() {
        for argv in [
            &["omnidrop", "send", "-", "--pin-stdin"][..],
            &["omnidrop", "send", "--text", "-", "--pin-stdin"][..],
            &["omnidrop", "send", "--link", "-", "--pin-stdin"][..],
        ] {
            let cli = Cli::try_parse_from(argv).unwrap();
            let err = cli.validate().unwrap_err();
            assert!(
                err.message.contains("--pin-stdin"),
                "expected --pin-stdin error for {argv:?}, got: {err}"
            );
        }
    }

    #[test]
    fn json_flag_without_fields_reports_available_fields() {
        let cli = Cli::try_parse_from(["omnidrop", "adapter", "list", "--json"]).unwrap();
        cli.validate().unwrap();
        let err = cli
            .parse_json_fields(&["protocol", "enabled", "status"])
            .unwrap_err();
        assert!(err.message.contains("protocol, enabled, status"));
    }

    #[test]
    fn json_flag_with_unknown_field_reports_available_fields() {
        let cli = Cli::try_parse_from(["omnidrop", "adapter", "list", "--json", "protocol,bogus"])
            .unwrap();
        cli.validate().unwrap();
        let err = cli
            .parse_json_fields(&["protocol", "enabled", "status"])
            .unwrap_err();
        assert!(err.message.contains("bogus"));
        assert!(err.message.contains("protocol, enabled, status"));
    }
}
