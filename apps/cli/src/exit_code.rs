//! Semantic CLI exit codes and exhaustive `ErrorCode -> CliExitCode` mapping
//! per `specs/clients/cli.md` §6.

use std::fmt;
use std::process::ExitCode;

use omnidrop_core::{CoreError, ErrorCode};

/// Stable semantic exit codes shared across all `omnidrop` CLI commands.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CliExitCode {
    /// Command completed normally, detached cleanly, or converged idempotently.
    Success = 0,
    /// Runtime, network, storage, integrity, or protocol transfer failure.
    RuntimeError = 1,
    /// CLI usage/flag error, non-interactive missing argument, or unsupported capability.
    UsageError = 2,
    /// Authentication, permission, trust/key mismatch, PIN, or rate-limit failure.
    AuthError = 3,
    /// User/policy rejection or local/remote cancellation (including SIGINT/SIGTERM).
    Cancelled = 4,
    /// Stale optimistic concurrency anchor, busy runtime lock, or `--fail-on-skip` conflict.
    ConflictError = 5,
    /// Handshake, offer, transfer idle, web session, or explicit `--timeout` expiration.
    Timeout = 6,
}

impl CliExitCode {
    /// Returns the numeric process exit code (`0..=6`).
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// Converts this semantic exit code into `std::process::ExitCode`.
    pub fn to_process_exit_code(self) -> ExitCode {
        ExitCode::from(self.code())
    }
}

impl fmt::Display for CliExitCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code())
    }
}

impl From<CliExitCode> for ExitCode {
    fn from(value: CliExitCode) -> Self {
        value.to_process_exit_code()
    }
}

/// Exhaustive mapping of all 65 canonical `ErrorCode` variants to `CliExitCode`
/// strictly following `specs/clients/cli.md` §6.
///
/// Deliberately contains no wildcard (`_ =>`) arm so adding a new `ErrorCode`
/// variant in `omnidrop-core` fails compilation until explicitly mapped here.
impl From<ErrorCode> for CliExitCode {
    fn from(code: ErrorCode) -> Self {
        match code {
            // Exit 1: Runtime, network, storage, path, protocol, integrity, or lookup failure (30)
            ErrorCode::NetworkUnreachable
            | ErrorCode::ConnectionRefused
            | ErrorCode::ConnectionReset
            | ErrorCode::PeerOffline
            | ErrorCode::PeerNotFound
            | ErrorCode::DiscoveryUnavailable
            | ErrorCode::RelayUnreachable
            | ErrorCode::RelayRoomNotFound
            | ErrorCode::RelayRoomFull
            | ErrorCode::RelayRoomExpired
            | ErrorCode::RelayRateLimited
            | ErrorCode::RelayPayloadLimitExceeded
            | ErrorCode::StoragePathNotWritable
            | ErrorCode::StorageInsufficientSpace
            | ErrorCode::StorageIoError
            | ErrorCode::StorageItemNotFound
            | ErrorCode::PathTraversalRejected
            | ErrorCode::PathSymlinkRejected
            | ErrorCode::PathInvalidName
            | ErrorCode::ProtocolVersionUnsupported
            | ErrorCode::ProtocolMalformedFrame
            | ErrorCode::ManifestLimitExceeded
            | ErrorCode::IntegrityHashMismatch
            | ErrorCode::IntegritySizeMismatch
            | ErrorCode::TransferNotFound
            | ErrorCode::WebSessionNotFound
            | ErrorCode::RuntimeInterrupted
            | ErrorCode::RuntimeIpcUnavailable
            | ErrorCode::RuntimeOwnerShuttingDown
            | ErrorCode::InternalError => Self::RuntimeError,

            // Exit 2: Usage, state/argument validation, channel/adapter capability, or detach unsupported (10)
            ErrorCode::InvalidArgument
            | ErrorCode::InvalidStateTransition
            | ErrorCode::ChannelUnavailable
            | ErrorCode::AdapterUnsupportedOnHost
            | ErrorCode::AdapterDisabledByUser
            | ErrorCode::AdapterCapabilityUnsupported
            | ErrorCode::AdapterBluetoothRequired
            | ErrorCode::AdapterWifiDirectUnavailable
            | ErrorCode::AdapterProtocolIncompatible
            | ErrorCode::RuntimeDetachUnsupported => Self::UsageError,

            // Exit 3: Permission, trust, pairing auth, web token, PIN, relay policy, or rate limit (13)
            ErrorCode::DiscoveryPermissionDenied
            | ErrorCode::TrustKeyMismatch
            | ErrorCode::TrustPeerBlocked
            | ErrorCode::AuthHandshakeFailed
            | ErrorCode::PairingInvalidPayload
            | ErrorCode::PairingCodeExpired
            | ErrorCode::PairingVerificationFailed
            | ErrorCode::WebSessionTokenInvalid
            | ErrorCode::WebSessionNotApproved
            | ErrorCode::AdapterPinRequired
            | ErrorCode::AdapterPinInvalid
            | ErrorCode::RelayDisabledByPolicy
            | ErrorCode::RateLimited => Self::AuthError,

            // Exit 4: Cancellation or rejection (5)
            ErrorCode::TransferCancelledLocal
            | ErrorCode::TransferCancelledRemote
            | ErrorCode::TransferRejectedByUser
            | ErrorCode::TransferRejectedByPolicy
            | ErrorCode::PairingRejectedByUser => Self::Cancelled,

            // Exit 5: Stale state, busy runtime lock, or conflict skipped (3)
            ErrorCode::StaleOperationRejected
            | ErrorCode::RuntimeLockBusy
            | ErrorCode::StorageConflictSkipped => Self::ConflictError,

            // Exit 6: Timeout (4)
            ErrorCode::TimeoutHandshake
            | ErrorCode::TimeoutOfferExpired
            | ErrorCode::TimeoutTransferIdle
            | ErrorCode::TimeoutWebSessionExpired => Self::Timeout,
        }
    }
}

impl From<&CoreError> for CliExitCode {
    fn from(err: &CoreError) -> Self {
        Self::from(err.code)
    }
}

impl From<CoreError> for CliExitCode {
    fn from(err: CoreError) -> Self {
        Self::from(err.code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_numeric_values_match_spec() {
        assert_eq!(CliExitCode::Success.code(), 0);
        assert_eq!(CliExitCode::RuntimeError.code(), 1);
        assert_eq!(CliExitCode::UsageError.code(), 2);
        assert_eq!(CliExitCode::AuthError.code(), 3);
        assert_eq!(CliExitCode::Cancelled.code(), 4);
        assert_eq!(CliExitCode::ConflictError.code(), 5);
        assert_eq!(CliExitCode::Timeout.code(), 6);
    }

    #[test]
    fn all_65_error_codes_map_to_expected_semantic_exit_codes() {
        assert_eq!(ErrorCode::ALL.len(), 65);

        let expected: [(ErrorCode, CliExitCode); 65] = [
            // Exit 1 (30)
            (ErrorCode::NetworkUnreachable, CliExitCode::RuntimeError),
            (ErrorCode::ConnectionRefused, CliExitCode::RuntimeError),
            (ErrorCode::ConnectionReset, CliExitCode::RuntimeError),
            (ErrorCode::PeerOffline, CliExitCode::RuntimeError),
            (ErrorCode::PeerNotFound, CliExitCode::RuntimeError),
            (ErrorCode::DiscoveryUnavailable, CliExitCode::RuntimeError),
            (ErrorCode::RelayUnreachable, CliExitCode::RuntimeError),
            (ErrorCode::RelayRoomNotFound, CliExitCode::RuntimeError),
            (ErrorCode::RelayRoomFull, CliExitCode::RuntimeError),
            (ErrorCode::RelayRoomExpired, CliExitCode::RuntimeError),
            (ErrorCode::RelayRateLimited, CliExitCode::RuntimeError),
            (
                ErrorCode::RelayPayloadLimitExceeded,
                CliExitCode::RuntimeError,
            ),
            (ErrorCode::StoragePathNotWritable, CliExitCode::RuntimeError),
            (
                ErrorCode::StorageInsufficientSpace,
                CliExitCode::RuntimeError,
            ),
            (ErrorCode::StorageIoError, CliExitCode::RuntimeError),
            (ErrorCode::StorageItemNotFound, CliExitCode::RuntimeError),
            (ErrorCode::PathTraversalRejected, CliExitCode::RuntimeError),
            (ErrorCode::PathSymlinkRejected, CliExitCode::RuntimeError),
            (ErrorCode::PathInvalidName, CliExitCode::RuntimeError),
            (
                ErrorCode::ProtocolVersionUnsupported,
                CliExitCode::RuntimeError,
            ),
            (ErrorCode::ProtocolMalformedFrame, CliExitCode::RuntimeError),
            (ErrorCode::ManifestLimitExceeded, CliExitCode::RuntimeError),
            (ErrorCode::IntegrityHashMismatch, CliExitCode::RuntimeError),
            (ErrorCode::IntegritySizeMismatch, CliExitCode::RuntimeError),
            (ErrorCode::TransferNotFound, CliExitCode::RuntimeError),
            (ErrorCode::WebSessionNotFound, CliExitCode::RuntimeError),
            (ErrorCode::RuntimeInterrupted, CliExitCode::RuntimeError),
            (ErrorCode::RuntimeIpcUnavailable, CliExitCode::RuntimeError),
            (
                ErrorCode::RuntimeOwnerShuttingDown,
                CliExitCode::RuntimeError,
            ),
            (ErrorCode::InternalError, CliExitCode::RuntimeError),
            // Exit 2 (10)
            (ErrorCode::InvalidArgument, CliExitCode::UsageError),
            (ErrorCode::InvalidStateTransition, CliExitCode::UsageError),
            (ErrorCode::ChannelUnavailable, CliExitCode::UsageError),
            (ErrorCode::AdapterUnsupportedOnHost, CliExitCode::UsageError),
            (ErrorCode::AdapterDisabledByUser, CliExitCode::UsageError),
            (
                ErrorCode::AdapterCapabilityUnsupported,
                CliExitCode::UsageError,
            ),
            (ErrorCode::AdapterBluetoothRequired, CliExitCode::UsageError),
            (
                ErrorCode::AdapterWifiDirectUnavailable,
                CliExitCode::UsageError,
            ),
            (
                ErrorCode::AdapterProtocolIncompatible,
                CliExitCode::UsageError,
            ),
            (ErrorCode::RuntimeDetachUnsupported, CliExitCode::UsageError),
            // Exit 3 (13)
            (ErrorCode::DiscoveryPermissionDenied, CliExitCode::AuthError),
            (ErrorCode::TrustKeyMismatch, CliExitCode::AuthError),
            (ErrorCode::TrustPeerBlocked, CliExitCode::AuthError),
            (ErrorCode::AuthHandshakeFailed, CliExitCode::AuthError),
            (ErrorCode::PairingInvalidPayload, CliExitCode::AuthError),
            (ErrorCode::PairingCodeExpired, CliExitCode::AuthError),
            (ErrorCode::PairingVerificationFailed, CliExitCode::AuthError),
            (ErrorCode::WebSessionTokenInvalid, CliExitCode::AuthError),
            (ErrorCode::WebSessionNotApproved, CliExitCode::AuthError),
            (ErrorCode::AdapterPinRequired, CliExitCode::AuthError),
            (ErrorCode::AdapterPinInvalid, CliExitCode::AuthError),
            (ErrorCode::RelayDisabledByPolicy, CliExitCode::AuthError),
            (ErrorCode::RateLimited, CliExitCode::AuthError),
            // Exit 4 (5)
            (ErrorCode::TransferCancelledLocal, CliExitCode::Cancelled),
            (ErrorCode::TransferCancelledRemote, CliExitCode::Cancelled),
            (ErrorCode::TransferRejectedByUser, CliExitCode::Cancelled),
            (ErrorCode::TransferRejectedByPolicy, CliExitCode::Cancelled),
            (ErrorCode::PairingRejectedByUser, CliExitCode::Cancelled),
            // Exit 5 (3)
            (
                ErrorCode::StaleOperationRejected,
                CliExitCode::ConflictError,
            ),
            (ErrorCode::RuntimeLockBusy, CliExitCode::ConflictError),
            (
                ErrorCode::StorageConflictSkipped,
                CliExitCode::ConflictError,
            ),
            // Exit 6 (4)
            (ErrorCode::TimeoutHandshake, CliExitCode::Timeout),
            (ErrorCode::TimeoutOfferExpired, CliExitCode::Timeout),
            (ErrorCode::TimeoutTransferIdle, CliExitCode::Timeout),
            (ErrorCode::TimeoutWebSessionExpired, CliExitCode::Timeout),
        ];

        assert_eq!(expected.len(), ErrorCode::ALL.len());

        // Verify every ErrorCode::ALL variant is present in `expected` and maps identically.
        for code in ErrorCode::ALL {
            let entry = expected
                .iter()
                .find(|(candidate, _)| *candidate == code)
                .unwrap_or_else(|| panic!("missing ErrorCode::{code:?} in expected table"));
            assert_eq!(
                CliExitCode::from(code),
                entry.1,
                "exit code mismatch for {code}"
            );
            let core_err = CoreError::new(code, "test");
            assert_eq!(CliExitCode::from(&core_err), entry.1);
            assert_eq!(CliExitCode::from(core_err), entry.1);
        }
    }
}
