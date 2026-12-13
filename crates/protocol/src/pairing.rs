//! OmniDrop Protocol v1 pairing invitation QR URI encoding, short pairing
//! codes, and deterministic SAS derivation (`specs/transport.md` §6.2).

use std::collections::HashMap;
use std::fmt;

use omnidrop_core::{CoreError, CoreResult, ErrorCode, TimestampMs};
use rand::rngs::OsRng;
use rand::Rng as _;
use serde::{Deserialize, Serialize};

use crate::crypto::{format_sas_from_u32, Sha256Hasher};

/// Canonical URI prefix for OmniDrop v1 client-to-client pairing QR payloads.
pub const PAIRING_URI_PREFIX: &str = "omnidrop://pair?";

/// Current pairing QR schema version.
pub const PAIRING_URI_VERSION: &str = "1";

const SAS_DOMAIN_SEPARATOR: &[u8] = b"omnidrop-v1-pairing-sas";

/// One-time pairing invitation payload embedded in a QR URI (`specs/transport.md` §6.2).
///
/// The ephemeral secret is redacted in `Debug` output to avoid leaking secret
/// material into logs or diagnostics.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingInvitation {
    pub pairing_id: String,
    pub device_id: String,
    pub display_name: String,
    pub public_key: String,
    pub key_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_hint: Option<String>,
    pub ephemeral_secret: String,
    pub expires_at: TimestampMs,
}

impl fmt::Debug for PairingInvitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingInvitation")
            .field("pairing_id", &self.pairing_id)
            .field("device_id", &self.device_id)
            .field("display_name", &self.display_name)
            .field("public_key", &self.public_key)
            .field("key_fingerprint", &self.key_fingerprint)
            .field("lan_hint", &self.lan_hint)
            .field("ephemeral_secret", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Encodes a [`PairingInvitation`] into a canonical `omnidrop://pair?v=1&...`
/// URI with RFC 3986 percent-encoded query parameters.
pub fn encode_qr_payload(invitation: &PairingInvitation) -> String {
    let mut uri = String::from(PAIRING_URI_PREFIX);
    uri.push_str("v=");
    uri.push_str(PAIRING_URI_VERSION);
    append_query_param(&mut uri, "pid", &invitation.pairing_id);
    append_query_param(&mut uri, "id", &invitation.device_id);
    append_query_param(&mut uri, "name", &invitation.display_name);
    append_query_param(&mut uri, "pk", &invitation.public_key);
    append_query_param(&mut uri, "fp", &invitation.key_fingerprint);
    if let Some(hint) = invitation.lan_hint.as_deref().filter(|h| !h.is_empty()) {
        append_query_param(&mut uri, "hint", hint);
    }
    append_query_param(&mut uri, "sec", &invitation.ephemeral_secret);
    append_query_param(&mut uri, "exp", &invitation.expires_at.to_string());
    uri
}

/// Parses and validates an `omnidrop://pair?v=1&...` QR pairing URI.
///
/// Rejects invalid scheme, unsupported version, malformed query encoding,
/// duplicate parameters, missing required fields, or invalid expiration
/// timestamps with [`ErrorCode::PairingInvalidPayload`].
pub fn decode_qr_payload(payload: &str) -> CoreResult<PairingInvitation> {
    let query = payload
        .trim()
        .strip_prefix(PAIRING_URI_PREFIX)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::PairingInvalidPayload,
                "pairing URI must begin with omnidrop://pair?",
            )
        })?;

    if query.is_empty() {
        return Err(CoreError::new(
            ErrorCode::PairingInvalidPayload,
            "pairing URI query string is empty",
        ));
    }

    let mut params: HashMap<String, String> = HashMap::new();
    for pair in query.split('&') {
        let (raw_key, raw_val) = pair.split_once('=').ok_or_else(|| {
            CoreError::new(
                ErrorCode::PairingInvalidPayload,
                "malformed query parameter in pairing URI",
            )
        })?;
        if raw_key.is_empty() {
            return Err(CoreError::new(
                ErrorCode::PairingInvalidPayload,
                "empty query key in pairing URI",
            ));
        }
        let key = percent_decode(raw_key)?;
        let val = percent_decode(raw_val)?;
        if params.insert(key.clone(), val).is_some() {
            return Err(CoreError::new(
                ErrorCode::PairingInvalidPayload,
                format!("duplicate query parameter '{key}' in pairing URI"),
            ));
        }
    }

    let version = params.get("v").map(String::as_str).ok_or_else(|| {
        CoreError::new(
            ErrorCode::PairingInvalidPayload,
            "missing protocol version parameter 'v' in pairing URI",
        )
    })?;
    if version != PAIRING_URI_VERSION {
        return Err(CoreError::new(
            ErrorCode::PairingInvalidPayload,
            format!(
                "unsupported pairing URI version '{version}' (expected '{PAIRING_URI_VERSION}')"
            ),
        ));
    }

    let pairing_id = require_non_empty(&params, "pid")?;
    let device_id = require_non_empty(&params, "id")?;
    let display_name = require_non_empty(&params, "name")?;
    let public_key = require_non_empty(&params, "pk")?;
    let key_fingerprint = require_non_empty(&params, "fp")?;
    let ephemeral_secret = require_non_empty(&params, "sec")?;
    let exp_raw = require_non_empty(&params, "exp")?;
    let expires_at: TimestampMs = exp_raw.parse().map_err(|_| {
        CoreError::new(
            ErrorCode::PairingInvalidPayload,
            format!("invalid expires_at timestamp '{exp_raw}'"),
        )
    })?;
    if expires_at == 0 {
        return Err(CoreError::new(
            ErrorCode::PairingInvalidPayload,
            "pairing URI expires_at must be positive",
        ));
    }

    let lan_hint = match params.get("hint") {
        Some(hint) if !hint.is_empty() => Some(hint.clone()),
        Some(_) => {
            return Err(CoreError::new(
                ErrorCode::PairingInvalidPayload,
                "pairing URI 'hint' parameter must not be empty when present",
            ));
        }
        None => None,
    };

    Ok(PairingInvitation {
        pairing_id,
        device_id,
        display_name,
        public_key,
        key_fingerprint,
        lan_hint,
        ephemeral_secret,
        expires_at,
    })
}

/// Generates a cryptographically random 6-digit human-readable pairing code
/// formatted as `"NNN-NNN"`.
pub fn generate_short_pairing_code() -> String {
    let value: u32 = OsRng.gen_range(0..1_000_000);
    format_sas_from_u32(value)
}

/// Deterministically derives a 6-digit `"NNN-NNN"` Short Authentication String
/// (SAS) from initiator/responder public keys and nonces.
pub fn derive_sas_from_keys(
    init_pub: &[u8],
    resp_pub: &[u8],
    init_nonce: &[u8],
    resp_nonce: &[u8],
) -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(SAS_DOMAIN_SEPARATOR);
    for slice in [init_pub, resp_pub, init_nonce, resp_nonce] {
        hasher.update(&(slice.len() as u32).to_be_bytes());
        hasher.update(slice);
    }
    let digest = hasher.finalize_bytes();
    let raw = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    format_sas_from_u32(raw)
}

fn require_non_empty(params: &HashMap<String, String>, key: &str) -> CoreResult<String> {
    match params.get(key) {
        Some(val) if !val.is_empty() => Ok(val.clone()),
        _ => Err(CoreError::new(
            ErrorCode::PairingInvalidPayload,
            format!("missing or empty required pairing URI parameter '{key}'"),
        )),
    }
}

fn append_query_param(buf: &mut String, key: &str, value: &str) {
    buf.push('&');
    buf.push_str(key);
    buf.push('=');
    percent_encode_into(value, buf);
}

fn percent_encode_into(input: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in input.as_bytes() {
        if is_unreserved(byte) {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
}

fn percent_decode(input: &str) -> CoreResult<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(CoreError::new(
                    ErrorCode::PairingInvalidPayload,
                    "truncated percent-encoding in pairing URI",
                ));
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| {
        CoreError::new(
            ErrorCode::PairingInvalidPayload,
            "pairing URI contains invalid UTF-8 bytes",
        )
    })
}

#[inline]
fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

#[inline]
fn hex_nibble(byte: u8) -> CoreResult<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(CoreError::new(
            ErrorCode::PairingInvalidPayload,
            "invalid hex escape in pairing URI",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::IdentityKeypair;

    fn sample_invitation() -> PairingInvitation {
        let kp = IdentityKeypair::generate();
        PairingInvitation {
            pairing_id: "pair-123".into(),
            device_id: "dev-alice".into(),
            display_name: "Alice's MacBook Pro (测试)".into(),
            public_key: kp.public_key_b64(),
            key_fingerprint: kp.key_fingerprint(),
            lan_hint: Some("192.168.1.42:43210".into()),
            ephemeral_secret: "s3cr3t+token/with=chars".into(),
            expires_at: 1_750_000_000_000,
        }
    }

    #[test]
    fn qr_payload_roundtrip_with_special_chars_and_optional_hint() {
        let inv = sample_invitation();
        let uri = encode_qr_payload(&inv);
        assert!(uri.starts_with("omnidrop://pair?v=1&"));
        assert!(!uri.contains(' '));
        let decoded = decode_qr_payload(&uri).unwrap();
        assert_eq!(decoded, inv);

        // Without lan_hint
        let mut inv_no_hint = inv.clone();
        inv_no_hint.lan_hint = None;
        let uri_no_hint = encode_qr_payload(&inv_no_hint);
        assert!(!uri_no_hint.contains("hint="));
        assert_eq!(decode_qr_payload(&uri_no_hint).unwrap(), inv_no_hint);

        // Debug redacts ephemeral_secret
        let dbg = format!("{inv:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains(&inv.ephemeral_secret));
    }

    #[test]
    fn qr_payload_rejects_invalid_uris() {
        let valid = encode_qr_payload(&sample_invitation());

        let invalid_cases = [
            "https://omnidrop.dazzlabs.io/pair?v=1",
            "omnidrop://pair?",
            "omnidrop://pair?v=2&pid=1&id=2&name=n&pk=k&fp=f&sec=s&exp=100",
            "omnidrop://pair?pid=1&id=2&name=n&pk=k&fp=f&sec=s&exp=100",
            "omnidrop://pair?v=1&pid=1&id=2&name=n&pk=k&fp=f&exp=100",
            "omnidrop://pair?v=1&pid=1&id=2&name=n&pk=k&fp=f&sec=s&exp=not-a-num",
            "omnidrop://pair?v=1&pid=1&id=2&name=n&pk=k&fp=f&sec=s&exp=0",
            "omnidrop://pair?v=1&pid=1&id=2&name=%ZZ&pk=k&fp=f&sec=s&exp=100",
            "omnidrop://pair?v=1&pid=1&id=2&name=abc%2&pk=k&fp=f&sec=s&exp=100",
            "omnidrop://pair?v=1&pid=1&id=2&name=n&pk=k&fp=f&sec=s&exp=100&hint=",
            "omnidrop://pair?v=1&malformed_pair",
        ];

        for bad in invalid_cases {
            let err = decode_qr_payload(bad).unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::PairingInvalidPayload,
                "expected PairingInvalidPayload for: {bad}"
            );
        }

        // Duplicate key rejected
        let dup = format!("{valid}&pid=another");
        assert_eq!(
            decode_qr_payload(&dup).unwrap_err().code,
            ErrorCode::PairingInvalidPayload
        );
    }

    #[test]
    fn short_pairing_code_and_sas_derivation() {
        for _ in 0..16 {
            let code = generate_short_pairing_code();
            assert_eq!(code.len(), 7);
            assert_eq!(code.as_bytes()[3], b'-');
            assert!(code.bytes().enumerate().all(|(i, b)| if i == 3 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }));
        }

        let sas1 = derive_sas_from_keys(b"init_pk", b"resp_pk", b"init_n", b"resp_n");
        let sas2 = derive_sas_from_keys(b"init_pk", b"resp_pk", b"init_n", b"resp_n");
        let sas_swapped = derive_sas_from_keys(b"resp_pk", b"init_pk", b"resp_n", b"init_n");
        assert_eq!(sas1, sas2);
        assert_ne!(sas1, sas_swapped);
        assert_eq!(sas1.len(), 7);
        assert_eq!(sas1.as_bytes()[3], b'-');
    }
}
