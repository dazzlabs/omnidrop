//! Pure deterministic state-machine transition validators and helpers
//! enforcing `specs/core.md` §2.3, §5.1, §5.2 and `specs/protocol.md` §4.2.

use crate::entities::{TimestampMs, Transfer, WebSession};
use crate::enums::{
    AutoAcceptPolicy, ChannelKind, DeviceKind, ProtocolKind, TransferState, TrustLevel,
    WebSessionState,
};
use crate::error::{CoreError, CoreResult, ErrorCode};

impl TransferState {
    /// Returns `true` if this state is an immutable terminal state.
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Rejected | Self::Cancelled | Self::Failed | Self::Expired
        )
    }

    /// Returns `true` if `from -> to` is an allowed edge in `specs/core.md` §5.1.
    pub const fn can_transition(from: Self, to: Self) -> bool {
        match from {
            Self::Draft => matches!(to, Self::Offering | Self::Cancelled | Self::Failed),
            Self::Offering => matches!(
                to,
                Self::WaitingAcceptance
                    | Self::Transferring
                    | Self::Rejected
                    | Self::Cancelled
                    | Self::Expired
                    | Self::Failed
            ),
            Self::WaitingAcceptance => matches!(
                to,
                Self::Transferring
                    | Self::Rejected
                    | Self::Cancelled
                    | Self::Expired
                    | Self::Failed
            ),
            Self::Transferring => matches!(to, Self::Verifying | Self::Cancelled | Self::Failed),
            Self::Verifying => matches!(to, Self::Completed | Self::Cancelled | Self::Failed),
            Self::Completed | Self::Rejected | Self::Cancelled | Self::Failed | Self::Expired => {
                false
            }
        }
    }

    /// Validates and applies a state transition on `transfer`, enforcing all
    /// `specs/core.md` §5.1 invariants.
    ///
    /// On validation failure, `transfer` is left completely unchanged (including
    /// keeping a `draft` transfer in `draft` when pre-submission checks fail).
    pub fn transition(
        transfer: &mut Transfer,
        next_state: Self,
        error_code: Option<ErrorCode>,
    ) -> CoreResult<()> {
        Self::apply_transition(transfer, next_state, error_code, None)
    }

    /// Same as [`TransferState::transition`], while also stamping `started_at`
    /// or `finished_at` using the caller-provided deterministic `now_ms`.
    pub fn transition_at(
        transfer: &mut Transfer,
        next_state: Self,
        error_code: Option<ErrorCode>,
        now_ms: TimestampMs,
    ) -> CoreResult<()> {
        Self::apply_transition(transfer, next_state, error_code, Some(now_ms))
    }

    fn apply_transition(
        transfer: &mut Transfer,
        next_state: Self,
        error_code: Option<ErrorCode>,
        now_ms: Option<TimestampMs>,
    ) -> CoreResult<()> {
        let current = transfer.state;
        if !Self::can_transition(current, next_state) {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!("cannot transition transfer from {current} to {next_state}"),
            ));
        }

        // Enforce error_code invariant: allowed ONLY on non-completed terminal states.
        let is_non_completed_terminal = next_state.is_terminal() && next_state != Self::Completed;
        if !is_non_completed_terminal && error_code.is_some() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("error_code is not allowed when transitioning to {next_state}"),
            ));
        }
        if is_non_completed_terminal && error_code.is_none() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("non-completed terminal state {next_state} requires an error_code"),
            ));
        }

        // Enforce Draft -> Offering submission preconditions (on error, stays Draft).
        if current == Self::Draft && next_state == Self::Offering {
            if transfer.item_count == 0 {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "cannot submit draft transfer with zero items",
                ));
            }
            if transfer.peer_device_id.is_none() && transfer.web_session_id.is_none() {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "cannot submit draft transfer without peer_device_id or web_session_id",
                ));
            }
            let protocol = transfer.protocol.ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    "cannot submit draft transfer without locked protocol",
                )
            })?;
            if transfer.web_session_id.is_some() && protocol != ProtocolKind::Dazzdrop {
                return Err(CoreError::new(
                    ErrorCode::AdapterCapabilityUnsupported,
                    "web session transfers require protocol dazzdrop",
                ));
            }
            if transfer.channel.is_none() {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "cannot submit draft transfer without locked channel",
                ));
            }
        }

        // Fast-path Offering -> Transferring (auto-accept) is strictly dazzdrop-only.
        if current == Self::Offering
            && next_state == Self::Transferring
            && transfer.protocol != Some(ProtocolKind::Dazzdrop)
        {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                "third-party protocols never support auto-accept fast path from offering to transferring",
            ));
        }

        // Verifying -> Completed requires all bytes transferred.
        if current == Self::Verifying
            && next_state == Self::Completed
            && transfer.transferred_bytes != transfer.total_bytes
        {
            return Err(CoreError::new(
                ErrorCode::IntegritySizeMismatch,
                format!(
                    "cannot complete transfer: transferred_bytes ({}) != total_bytes ({})",
                    transfer.transferred_bytes, transfer.total_bytes
                ),
            ));
        }

        // Commit state mutation and side effects.
        if current == Self::WaitingAcceptance && next_state != Self::WaitingAcceptance {
            transfer.verification_code = None;
        }
        if next_state == Self::Transferring {
            if let Some(ts) = now_ms {
                transfer.started_at.get_or_insert(ts);
            }
        }
        if next_state.is_terminal() {
            if let Some(ts) = now_ms {
                transfer.finished_at = Some(ts);
            }
            if next_state == Self::Completed {
                transfer.error_code = None;
                transfer.error_message = None;
            } else {
                transfer.error_code = error_code;
            }
        }
        transfer.state = next_state;
        Ok(())
    }
}

/// Evaluates whether an incoming transfer offer may be auto-accepted under
/// `specs/core.md` §5.1, `specs/adapters.md` §6.2, and `specs/protocol.md` §4.2.
///
/// Returns:
/// - `Ok(true)` if the offer qualifies for immediate auto-acceptance (`dazzdrop` only).
/// - `Ok(false)` if the offer must route to `waiting_acceptance` for manual approval.
/// - `Err(CoreError)` if the offer must be immediately rejected by policy or trust checks.
#[allow(clippy::too_many_arguments)]
pub fn can_auto_accept_incoming(
    protocol: ProtocolKind,
    policy: AutoAcceptPolicy,
    peer_device_kind: DeviceKind,
    peer_trust_level: TrustLevel,
    key_mismatch: bool,
    total_bytes: u64,
    max_auto_accept_bytes: Option<u64>,
    approved_web_session: bool,
) -> CoreResult<bool> {
    if protocol == ProtocolKind::Dazzdrop {
        if key_mismatch {
            return Err(CoreError::new(
                ErrorCode::TrustKeyMismatch,
                "peer identity public key does not match pinned trust record",
            ));
        }
        if peer_trust_level == TrustLevel::Blocked {
            return Err(CoreError::new(
                ErrorCode::TrustPeerBlocked,
                "blocked dazzdrop peer is not permitted to submit offers",
            ));
        }
    }

    match policy {
        AutoAcceptPolicy::NeverReceive => {
            // Host-created & approved dazzdrop WebSession bypasses global never_receive
            // but still requires explicit manual acceptance (never auto-accepts).
            if approved_web_session && protocol == ProtocolKind::Dazzdrop {
                Ok(false)
            } else {
                Err(CoreError::new(
                    ErrorCode::TransferRejectedByPolicy,
                    "incoming offers are rejected by auto_accept_policy = never_receive",
                ))
            }
        }
        AutoAcceptPolicy::AlwaysAsk => Ok(false),
        AutoAcceptPolicy::TrustedOnly => {
            // Hard security invariant: third-party protocols and web guests NEVER auto-accept.
            if protocol != ProtocolKind::Dazzdrop || peer_device_kind == DeviceKind::WebGuest {
                return Ok(false);
            }
            if peer_trust_level != TrustLevel::Trusted {
                return Ok(false);
            }
            if max_auto_accept_bytes.is_some_and(|limit| total_bytes > limit) {
                return Ok(false);
            }
            Ok(true)
        }
    }
}

/// Converges a non-terminal transfer to `failed` with `RUNTIME_INTERRUPTED`
/// during exclusive-lock startup crash recovery (`specs/core.md` §2.3).
///
/// Returns `true` if the transfer was non-terminal and was converged, or `false`
/// if it was already terminal and left untouched.
pub fn converge_interrupted_transfer(transfer: &mut Transfer, now_ms: TimestampMs) -> bool {
    if transfer.state.is_terminal() {
        return false;
    }
    transfer.verification_code = None;
    transfer.state = TransferState::Failed;
    transfer.error_code = Some(ErrorCode::RuntimeInterrupted);
    transfer.finished_at = Some(now_ms);
    true
}

impl WebSessionState {
    /// Returns `true` if this state is an immutable terminal state.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Closed | Self::Expired)
    }

    /// Returns `true` if `from -> to` is an allowed edge in `specs/core.md` §5.2.
    pub const fn can_transition(from: Self, to: Self) -> bool {
        match from {
            Self::Active => matches!(to, Self::Paired | Self::Closed | Self::Expired),
            Self::Paired => matches!(to, Self::Closed | Self::Expired),
            Self::Closed | Self::Expired => false,
        }
    }

    /// Validates and applies a state transition on `session`, enforcing
    /// `specs/core.md` §5.2 (`active -> paired` requires approved guest binding,
    /// terminal states are immutable).
    pub fn transition(session: &mut WebSession, next_state: Self) -> CoreResult<()> {
        Self::apply_transition(session, next_state, None)
    }

    /// Same as [`WebSessionState::transition`], while also stamping `closed_at`
    /// with `now_ms` when entering `closed` or `expired`.
    pub fn transition_at(
        session: &mut WebSession,
        next_state: Self,
        now_ms: TimestampMs,
    ) -> CoreResult<()> {
        Self::apply_transition(session, next_state, Some(now_ms))
    }

    /// Approves a pending browser guest, binds `paired_guest_id` and optional
    /// `paired_guest_label`, and transitions the session from `active` to `paired`.
    pub fn approve_peer(
        session: &mut WebSession,
        paired_guest_id: impl Into<String>,
        paired_guest_label: Option<String>,
    ) -> CoreResult<()> {
        if session.state != Self::Active {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!(
                    "cannot approve peer for web session in state {}",
                    session.state
                ),
            ));
        }
        let guest_id = paired_guest_id.into();
        if guest_id.trim().is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "paired_guest_id must be non-empty",
            ));
        }
        if !matches!(
            session.channel,
            ChannelKind::WebLocal | ChannelKind::WebRelay
        ) {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("web session channel {} is invalid", session.channel),
            ));
        }
        session.paired_guest_id = Some(guest_id);
        session.paired_guest_label = paired_guest_label;
        session.state = Self::Paired;
        Ok(())
    }

    fn apply_transition(
        session: &mut WebSession,
        next_state: Self,
        now_ms: Option<TimestampMs>,
    ) -> CoreResult<()> {
        let current = session.state;
        if !Self::can_transition(current, next_state) {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!("cannot transition web session from {current} to {next_state}"),
            ));
        }
        if !matches!(
            session.channel,
            ChannelKind::WebLocal | ChannelKind::WebRelay
        ) {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("web session channel {} is invalid", session.channel),
            ));
        }
        if current == Self::Active && next_state == Self::Paired {
            let approved = session
                .paired_guest_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty());
            if !approved {
                return Err(CoreError::new(
                    ErrorCode::WebSessionNotApproved,
                    "active -> paired requires explicit peer approval with paired_guest_id",
                ));
            }
        }
        if next_state.is_terminal() {
            if let Some(ts) = now_ms {
                session.closed_at = Some(ts);
            }
        }
        session.state = next_state;
        Ok(())
    }
}

/// Converges a non-terminal web session to `expired` during restart recovery
/// (`specs/core.md` §2.3).
pub fn converge_interrupted_web_session(session: &mut WebSession, now_ms: TimestampMs) -> bool {
    if session.state.is_terminal() {
        return false;
    }
    session.state = WebSessionState::Expired;
    session.closed_at = Some(now_ms);
    true
}
