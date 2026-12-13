//! Canonical domain enumerations defined in `specs/core.md` and `specs/adapters.md`.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Host ownership role holding the exclusive single-instance `runtime.lock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeOwnerKind {
    Desktop,
    Daemon,
    CliEphemeral,
}

impl RuntimeOwnerKind {
    pub const fn is_persistent(self) -> bool {
        matches!(self, Self::Desktop | Self::Daemon)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Daemon => "daemon",
            Self::CliEphemeral => "cli_ephemeral",
        }
    }
}

impl fmt::Display for RuntimeOwnerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Client surface category attached to the local runtime over local IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    Desktop,
    Mobile,
    Cli,
}

impl ClientKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Mobile => "mobile",
            Self::Cli => "cli",
        }
    }
}

impl fmt::Display for ClientKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Transfer protocol category. `Omnidrop` is built-in and cannot be disabled;
/// the remaining protocols are pluggable third-party interoperability adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolKind {
    Omnidrop,
    QuickShare,
    Airdrop,
    Localsend,
}

impl ProtocolKind {
    /// All canonical protocols in specification order.
    pub const ALL: [Self; 4] = [
        Self::Omnidrop,
        Self::QuickShare,
        Self::Airdrop,
        Self::Localsend,
    ];

    /// Returns `true` for the native OmniDrop protocol.
    pub const fn is_native(self) -> bool {
        matches!(self, Self::Omnidrop)
    }

    /// Returns `true` for pluggable third-party interoperability protocols.
    pub const fn is_third_party(self) -> bool {
        !self.is_native()
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Omnidrop => "omnidrop",
            Self::QuickShare => "quick_share",
            Self::Airdrop => "airdrop",
            Self::Localsend => "localsend",
        }
    }
}

impl fmt::Display for ProtocolKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Real-time adaptive runtime status of a protocol adapter on the current host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterStatus {
    Available,
    Degraded,
    Unsupported,
    Disabled,
}

impl AdapterStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Degraded => "degraded",
            Self::Unsupported => "unsupported",
            Self::Disabled => "disabled",
        }
    }
}

impl fmt::Display for AdapterStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Effective transfer directions supported by an adapter under current host
/// hardware and permission conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterDirectionSupport {
    SendAndReceive,
    SendOnly,
    ReceiveOnly,
    None,
}

impl AdapterDirectionSupport {
    pub const fn can_send(self) -> bool {
        matches!(self, Self::SendAndReceive | Self::SendOnly)
    }

    pub const fn can_receive(self) -> bool {
        matches!(self, Self::SendAndReceive | Self::ReceiveOnly)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SendAndReceive => "send_and_receive",
            Self::SendOnly => "send_only",
            Self::ReceiveOnly => "receive_only",
            Self::None => "none",
        }
    }
}

impl fmt::Display for AdapterDirectionSupport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Peer device form factor. `WebGuest` exclusively denotes an ephemeral
/// clientless browser guest bound to a `WebSession`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Desktop,
    Mobile,
    WebGuest,
}

impl DeviceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Mobile => "mobile",
            Self::WebGuest => "web_guest",
        }
    }
}

impl fmt::Display for DeviceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Peer trust level, strictly scoped to native `omnidrop` identities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustLevel {
    Untrusted,
    Trusted,
    Blocked,
}

impl TrustLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Untrusted => "untrusted",
            Self::Trusted => "trusted",
            Self::Blocked => "blocked",
        }
    }
}

impl fmt::Display for TrustLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Inbound transfer authorization policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoAcceptPolicy {
    AlwaysAsk,
    TrustedOnly,
    NeverReceive,
}

impl AutoAcceptPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AlwaysAsk => "always_ask",
            Self::TrustedOnly => "trusted_only",
            Self::NeverReceive => "never_receive",
        }
    }
}

impl fmt::Display for AutoAcceptPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Transfer direction relative to the local device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Outgoing,
    Incoming,
}

impl TransferDirection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Outgoing => "outgoing",
            Self::Incoming => "incoming",
        }
    }
}

impl fmt::Display for TransferDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Transfer session lifecycle state. The final five variants are immutable
/// terminal states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    Draft,
    Offering,
    WaitingAcceptance,
    Transferring,
    Verifying,
    Completed,
    Rejected,
    Cancelled,
    Failed,
    Expired,
}

impl TransferState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Offering => "offering",
            Self::WaitingAcceptance => "waiting_acceptance",
            Self::Transferring => "transferring",
            Self::Verifying => "verifying",
            Self::Completed => "completed",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Expired => "expired",
        }
    }
}

impl fmt::Display for TransferState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Payload discriminator for a `TransferItem`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    File,
    Directory,
    Text,
    Link,
}

impl ItemKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
            Self::Text => "text",
            Self::Link => "link",
        }
    }
}

impl fmt::Display for ItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Transport channel carrying a transfer or web session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    LanDirect,
    ProximityDirect,
    EncryptedRelay,
    WebLocal,
    WebRelay,
}

impl ChannelKind {
    pub const ALL: [Self; 5] = [
        Self::LanDirect,
        Self::ProximityDirect,
        Self::EncryptedRelay,
        Self::WebLocal,
        Self::WebRelay,
    ];

    pub const fn is_relay(self) -> bool {
        matches!(self, Self::EncryptedRelay | Self::WebRelay)
    }

    pub const fn is_web(self) -> bool {
        matches!(self, Self::WebLocal | Self::WebRelay)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LanDirect => "lan_direct",
            Self::ProximityDirect => "proximity_direct",
            Self::EncryptedRelay => "encrypted_relay",
            Self::WebLocal => "web_local",
            Self::WebRelay => "web_relay",
        }
    }
}

impl fmt::Display for ChannelKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Receiver behavior when a target path already exists on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    AutoRename,
    Overwrite,
    Skip,
}

impl ConflictPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AutoRename => "auto_rename",
            Self::Overwrite => "overwrite",
            Self::Skip => "skip",
        }
    }
}

impl fmt::Display for ConflictPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Actual conflict resolution outcome recorded on a received `TransferItem`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictResolution {
    None,
    Renamed,
    Overwritten,
    Skipped,
}

impl ConflictResolution {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Renamed => "renamed",
            Self::Overwritten => "overwritten",
            Self::Skipped => "skipped",
        }
    }
}

impl fmt::Display for ConflictResolution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Permitted data flow direction for a clientless browser `WebSession`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebSessionMode {
    ReceiveFromWeb,
    SendToWeb,
    Bidirectional,
}

impl WebSessionMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReceiveFromWeb => "receive_from_web",
            Self::SendToWeb => "send_to_web",
            Self::Bidirectional => "bidirectional",
        }
    }
}

impl fmt::Display for WebSessionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle state of an ephemeral clientless browser `WebSession`.
/// `Closed` and `Expired` are immutable terminal states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebSessionState {
    Active,
    Paired,
    Closed,
    Expired,
}

impl WebSessionState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paired => "paired",
            Self::Closed => "closed",
            Self::Expired => "expired",
        }
    }
}

impl fmt::Display for WebSessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
