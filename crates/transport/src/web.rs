//! Clientless browser `WebSession` endpoint contract (`web_local` / `web_relay`),
//! strictly scoped to native `omnidrop` (`specs/transport.md` §5.2, `specs/protocol.md` §2.6).

use async_trait::async_trait;
use omnidrop_core::{ChannelKind, CoreError, CoreResult, ErrorCode, WebSession, WebSessionMode};
use omnidrop_protocol::sha256_hex;

use crate::ipc::constant_time_eq;

/// Domain separation prefix used when computing clientless `WebSession` guest proofs.
pub const WEB_GUEST_PROOF_DOMAIN: &str = "omnidrop-web-v1";

/// Computes the cryptographic guest proof for a clientless `WebSession` join handshake:
/// `sha256_hex("omnidrop-web-v1:<session_token>:<guest_nonce>:<session_secret>")`.
///
/// Because the browser reads `session_secret` exclusively from the client-only URL
/// fragment (`#k=<session_secret>`), the raw secret is never transmitted in URL query
/// parameters, request headers, or server logs.
pub fn compute_web_guest_proof(
    session_token: &str,
    session_secret: &str,
    guest_nonce: &str,
) -> String {
    let preimage =
        format!("{WEB_GUEST_PROOF_DOMAIN}:{session_token}:{guest_nonce}:{session_secret}");
    sha256_hex(preimage.as_bytes())
}

/// Verifies a guest-supplied SHA-256 hex proof against the expected `session_secret`
/// using constant-time byte comparison (`crate::constant_time_eq`).
///
/// Rejects empty parameters and non-64-hex-character proofs.
pub fn verify_web_guest_proof(
    session_token: &str,
    session_secret: &str,
    guest_nonce: &str,
    provided_proof: &str,
) -> bool {
    if session_token.is_empty()
        || session_secret.is_empty()
        || guest_nonce.is_empty()
        || provided_proof.is_empty()
    {
        return false;
    }
    let normalized = provided_proof.trim().to_ascii_lowercase();
    if normalized.len() != 64 || !normalized.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let expected = compute_web_guest_proof(session_token, session_secret, guest_nonce);
    constant_time_eq(expected.as_bytes(), normalized.as_bytes())
}

/// Resolves the initial `WebSession` channel based on policy and caller preference
/// (`specs/transport.md` §5.2 & `specs/protocol.md` §2.6).
///
/// - Rejects with `TRANSFER_REJECTED_BY_POLICY` when `allow_web_sessions == false`.
/// - Rejects non-web channels with `INVALID_ARGUMENT`.
/// - Rejects explicit `web_relay` when `allow_encrypted_relay == false` with
///   `RELAY_DISABLED_BY_POLICY`.
/// - Uses `web_local` when `preferred_channel == Some(WebLocal)` or relay is disabled;
///   otherwise defaults to `web_relay` (dual-path entry probing `web_local` first).
pub fn resolve_web_session_channel(
    preferred_channel: Option<ChannelKind>,
    allow_web_sessions: bool,
    allow_encrypted_relay: bool,
) -> CoreResult<ChannelKind> {
    if !allow_web_sessions {
        return Err(CoreError::new(
            ErrorCode::TransferRejectedByPolicy,
            "web sessions are disabled by ReceiveSettings.allow_web_sessions",
        ));
    }

    match preferred_channel {
        Some(ChannelKind::WebLocal) => Ok(ChannelKind::WebLocal),
        Some(ChannelKind::WebRelay) => {
            if !allow_encrypted_relay {
                return Err(CoreError::new(
                    ErrorCode::RelayDisabledByPolicy,
                    "web_relay channel requested while allow_encrypted_relay is false",
                ));
            }
            Ok(ChannelKind::WebRelay)
        }
        Some(other) => Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!(
                "channel '{other}' is not valid for a WebSession (expected web_local or web_relay)"
            ),
        )),
        None => {
            if allow_encrypted_relay {
                Ok(ChannelKind::WebRelay)
            } else {
                Ok(ChannelKind::WebLocal)
            }
        }
    }
}

/// Host endpoint lifecycle contract for `web_local` and `web_relay` browser sessions.
#[async_trait]
pub trait WebSessionHost: Send + Sync {
    /// Returns the web channels supported by this host (`web_local` and/or `web_relay`).
    fn supported_channels(&self) -> &'static [ChannelKind];

    /// Opens a new ephemeral `WebSession` bound strictly to native `omnidrop`.
    async fn open_session(
        &self,
        mode: WebSessionMode,
        preferred_channel: Option<ChannelKind>,
        allow_encrypted_relay: bool,
    ) -> CoreResult<WebSession>;

    /// Closes an active or paired `WebSession` and revokes its one-time token.
    async fn close_session(&self, session_id: &str) -> CoreResult<()>;
}
