//! Canonical 65-variant error code catalog (`specs/protocol.md` §5) and `CoreError`.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Unified error code catalog shared across control APIs, event streams,
/// wire protocols, and protocol adapters (`specs/protocol.md` §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    // 5.1 Network (5)
    NetworkUnreachable,
    ConnectionRefused,
    ConnectionReset,
    PeerOffline,
    ChannelUnavailable,

    // 5.2 Discovery (3)
    DiscoveryUnavailable,
    DiscoveryPermissionDenied,
    PeerNotFound,

    // 5.3 Relay (7)
    RelayDisabledByPolicy,
    RelayUnreachable,
    RelayRoomNotFound,
    RelayRoomFull,
    RelayRoomExpired,
    RelayRateLimited,
    RelayPayloadLimitExceeded,

    // 5.4 Trust & Auth (9)
    TrustKeyMismatch,
    TrustPeerBlocked,
    PairingInvalidPayload,
    PairingCodeExpired,
    PairingVerificationFailed,
    AuthHandshakeFailed,
    WebSessionTokenInvalid,
    WebSessionNotApproved,
    RateLimited,

    // 5.5 Rejection (3)
    TransferRejectedByUser,
    TransferRejectedByPolicy,
    PairingRejectedByUser,

    // 5.6 Cancellation (2)
    TransferCancelledLocal,
    TransferCancelledRemote,

    // 5.7 Storage (5)
    StoragePathNotWritable,
    StorageInsufficientSpace,
    StorageIoError,
    StorageItemNotFound,
    StorageConflictSkipped,

    // 5.8 Path & Protocol (6)
    PathTraversalRejected,
    PathSymlinkRejected,
    PathInvalidName,
    ProtocolVersionUnsupported,
    ProtocolMalformedFrame,
    ManifestLimitExceeded,

    // 5.9 Integrity (2)
    IntegrityHashMismatch,
    IntegritySizeMismatch,

    // 5.10 Timeout (4)
    TimeoutHandshake,
    TimeoutOfferExpired,
    TimeoutTransferIdle,
    TimeoutWebSessionExpired,

    // 5.11 State & Validation (7)
    InvalidArgument,
    InvalidStateTransition,
    TransferNotFound,
    WebSessionNotFound,
    StaleOperationRejected,
    RuntimeInterrupted,
    InternalError,

    // 5.12 Protocol Adapters (8)
    AdapterUnsupportedOnHost,
    AdapterDisabledByUser,
    AdapterCapabilityUnsupported,
    AdapterBluetoothRequired,
    AdapterWifiDirectUnavailable,
    AdapterProtocolIncompatible,
    AdapterPinRequired,
    AdapterPinInvalid,

    // 5.13 Runtime & Local IPC (4)
    RuntimeLockBusy,
    RuntimeIpcUnavailable,
    RuntimeDetachUnsupported,
    RuntimeOwnerShuttingDown,
}

impl ErrorCode {
    /// Complete ordered list of all 65 canonical error codes.
    pub const ALL: [Self; 65] = [
        // 5.1 Network
        Self::NetworkUnreachable,
        Self::ConnectionRefused,
        Self::ConnectionReset,
        Self::PeerOffline,
        Self::ChannelUnavailable,
        // 5.2 Discovery
        Self::DiscoveryUnavailable,
        Self::DiscoveryPermissionDenied,
        Self::PeerNotFound,
        // 5.3 Relay
        Self::RelayDisabledByPolicy,
        Self::RelayUnreachable,
        Self::RelayRoomNotFound,
        Self::RelayRoomFull,
        Self::RelayRoomExpired,
        Self::RelayRateLimited,
        Self::RelayPayloadLimitExceeded,
        // 5.4 Trust & Auth
        Self::TrustKeyMismatch,
        Self::TrustPeerBlocked,
        Self::PairingInvalidPayload,
        Self::PairingCodeExpired,
        Self::PairingVerificationFailed,
        Self::AuthHandshakeFailed,
        Self::WebSessionTokenInvalid,
        Self::WebSessionNotApproved,
        Self::RateLimited,
        // 5.5 Rejection
        Self::TransferRejectedByUser,
        Self::TransferRejectedByPolicy,
        Self::PairingRejectedByUser,
        // 5.6 Cancellation
        Self::TransferCancelledLocal,
        Self::TransferCancelledRemote,
        // 5.7 Storage
        Self::StoragePathNotWritable,
        Self::StorageInsufficientSpace,
        Self::StorageIoError,
        Self::StorageItemNotFound,
        Self::StorageConflictSkipped,
        // 5.8 Path & Protocol
        Self::PathTraversalRejected,
        Self::PathSymlinkRejected,
        Self::PathInvalidName,
        Self::ProtocolVersionUnsupported,
        Self::ProtocolMalformedFrame,
        Self::ManifestLimitExceeded,
        // 5.9 Integrity
        Self::IntegrityHashMismatch,
        Self::IntegritySizeMismatch,
        // 5.10 Timeout
        Self::TimeoutHandshake,
        Self::TimeoutOfferExpired,
        Self::TimeoutTransferIdle,
        Self::TimeoutWebSessionExpired,
        // 5.11 State & Validation
        Self::InvalidArgument,
        Self::InvalidStateTransition,
        Self::TransferNotFound,
        Self::WebSessionNotFound,
        Self::StaleOperationRejected,
        Self::RuntimeInterrupted,
        Self::InternalError,
        // 5.12 Protocol Adapters
        Self::AdapterUnsupportedOnHost,
        Self::AdapterDisabledByUser,
        Self::AdapterCapabilityUnsupported,
        Self::AdapterBluetoothRequired,
        Self::AdapterWifiDirectUnavailable,
        Self::AdapterProtocolIncompatible,
        Self::AdapterPinRequired,
        Self::AdapterPinInvalid,
        // 5.13 Runtime & Local IPC
        Self::RuntimeLockBusy,
        Self::RuntimeIpcUnavailable,
        Self::RuntimeDetachUnsupported,
        Self::RuntimeOwnerShuttingDown,
    ];

    /// Returns the exact canonical `SCREAMING_SNAKE_CASE` string identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NetworkUnreachable => "NETWORK_UNREACHABLE",
            Self::ConnectionRefused => "CONNECTION_REFUSED",
            Self::ConnectionReset => "CONNECTION_RESET",
            Self::PeerOffline => "PEER_OFFLINE",
            Self::ChannelUnavailable => "CHANNEL_UNAVAILABLE",
            Self::DiscoveryUnavailable => "DISCOVERY_UNAVAILABLE",
            Self::DiscoveryPermissionDenied => "DISCOVERY_PERMISSION_DENIED",
            Self::PeerNotFound => "PEER_NOT_FOUND",
            Self::RelayDisabledByPolicy => "RELAY_DISABLED_BY_POLICY",
            Self::RelayUnreachable => "RELAY_UNREACHABLE",
            Self::RelayRoomNotFound => "RELAY_ROOM_NOT_FOUND",
            Self::RelayRoomFull => "RELAY_ROOM_FULL",
            Self::RelayRoomExpired => "RELAY_ROOM_EXPIRED",
            Self::RelayRateLimited => "RELAY_RATE_LIMITED",
            Self::RelayPayloadLimitExceeded => "RELAY_PAYLOAD_LIMIT_EXCEEDED",
            Self::TrustKeyMismatch => "TRUST_KEY_MISMATCH",
            Self::TrustPeerBlocked => "TRUST_PEER_BLOCKED",
            Self::PairingInvalidPayload => "PAIRING_INVALID_PAYLOAD",
            Self::PairingCodeExpired => "PAIRING_CODE_EXPIRED",
            Self::PairingVerificationFailed => "PAIRING_VERIFICATION_FAILED",
            Self::AuthHandshakeFailed => "AUTH_HANDSHAKE_FAILED",
            Self::WebSessionTokenInvalid => "WEB_SESSION_TOKEN_INVALID",
            Self::WebSessionNotApproved => "WEB_SESSION_NOT_APPROVED",
            Self::RateLimited => "RATE_LIMITED",
            Self::TransferRejectedByUser => "TRANSFER_REJECTED_BY_USER",
            Self::TransferRejectedByPolicy => "TRANSFER_REJECTED_BY_POLICY",
            Self::PairingRejectedByUser => "PAIRING_REJECTED_BY_USER",
            Self::TransferCancelledLocal => "TRANSFER_CANCELLED_LOCAL",
            Self::TransferCancelledRemote => "TRANSFER_CANCELLED_REMOTE",
            Self::StoragePathNotWritable => "STORAGE_PATH_NOT_WRITABLE",
            Self::StorageInsufficientSpace => "STORAGE_INSUFFICIENT_SPACE",
            Self::StorageIoError => "STORAGE_IO_ERROR",
            Self::StorageItemNotFound => "STORAGE_ITEM_NOT_FOUND",
            Self::StorageConflictSkipped => "STORAGE_CONFLICT_SKIPPED",
            Self::PathTraversalRejected => "PATH_TRAVERSAL_REJECTED",
            Self::PathSymlinkRejected => "PATH_SYMLINK_REJECTED",
            Self::PathInvalidName => "PATH_INVALID_NAME",
            Self::ProtocolVersionUnsupported => "PROTOCOL_VERSION_UNSUPPORTED",
            Self::ProtocolMalformedFrame => "PROTOCOL_MALFORMED_FRAME",
            Self::ManifestLimitExceeded => "MANIFEST_LIMIT_EXCEEDED",
            Self::IntegrityHashMismatch => "INTEGRITY_HASH_MISMATCH",
            Self::IntegritySizeMismatch => "INTEGRITY_SIZE_MISMATCH",
            Self::TimeoutHandshake => "TIMEOUT_HANDSHAKE",
            Self::TimeoutOfferExpired => "TIMEOUT_OFFER_EXPIRED",
            Self::TimeoutTransferIdle => "TIMEOUT_TRANSFER_IDLE",
            Self::TimeoutWebSessionExpired => "TIMEOUT_WEB_SESSION_EXPIRED",
            Self::InvalidArgument => "INVALID_ARGUMENT",
            Self::InvalidStateTransition => "INVALID_STATE_TRANSITION",
            Self::TransferNotFound => "TRANSFER_NOT_FOUND",
            Self::WebSessionNotFound => "WEB_SESSION_NOT_FOUND",
            Self::StaleOperationRejected => "STALE_OPERATION_REJECTED",
            Self::RuntimeInterrupted => "RUNTIME_INTERRUPTED",
            Self::InternalError => "INTERNAL_ERROR",
            Self::AdapterUnsupportedOnHost => "ADAPTER_UNSUPPORTED_ON_HOST",
            Self::AdapterDisabledByUser => "ADAPTER_DISABLED_BY_USER",
            Self::AdapterCapabilityUnsupported => "ADAPTER_CAPABILITY_UNSUPPORTED",
            Self::AdapterBluetoothRequired => "ADAPTER_BLUETOOTH_REQUIRED",
            Self::AdapterWifiDirectUnavailable => "ADAPTER_WIFI_DIRECT_UNAVAILABLE",
            Self::AdapterProtocolIncompatible => "ADAPTER_PROTOCOL_INCOMPATIBLE",
            Self::AdapterPinRequired => "ADAPTER_PIN_REQUIRED",
            Self::AdapterPinInvalid => "ADAPTER_PIN_INVALID",
            Self::RuntimeLockBusy => "RUNTIME_LOCK_BUSY",
            Self::RuntimeIpcUnavailable => "RUNTIME_IPC_UNAVAILABLE",
            Self::RuntimeDetachUnsupported => "RUNTIME_DETACH_UNSUPPORTED",
            Self::RuntimeOwnerShuttingDown => "RUNTIME_OWNER_SHUTTING_DOWN",
        }
    }

    /// Returns whether this error code is classified as retryable/recoverable
    /// in `specs/protocol.md` §5.
    pub const fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::NetworkUnreachable
                | Self::ConnectionRefused
                | Self::ConnectionReset
                | Self::PeerOffline
                | Self::DiscoveryUnavailable
                | Self::RelayUnreachable
                | Self::RelayRateLimited
                | Self::RateLimited
                | Self::StorageIoError
                | Self::IntegrityHashMismatch
                | Self::IntegritySizeMismatch
                | Self::TimeoutHandshake
                | Self::TimeoutTransferIdle
                | Self::RuntimeInterrupted
                | Self::AdapterBluetoothRequired
                | Self::AdapterWifiDirectUnavailable
                | Self::RuntimeLockBusy
                | Self::RuntimeIpcUnavailable
                | Self::RuntimeOwnerShuttingDown
        )
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured domain error carrying a canonical `ErrorCode`, diagnostic message,
/// recoverability hint, and optional structured JSON details.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("[{code}] {message}")]
pub struct CoreError {
    pub code: ErrorCode,
    pub message: String,
    pub recoverable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl CoreError {
    /// Creates a new `CoreError` with `recoverable` derived from `code.is_retryable()`.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            recoverable: code.is_retryable(),
            details: None,
        }
    }

    /// Creates a new `CoreError` with an explicit `recoverable` flag.
    pub fn with_recoverable(
        code: ErrorCode,
        message: impl Into<String>,
        recoverable: bool,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            recoverable,
            details: None,
        }
    }

    /// Attaches structured JSON details to this error.
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
}

/// Convenience result alias for pure core operations.
pub type CoreResult<T> = Result<T, CoreError>;
