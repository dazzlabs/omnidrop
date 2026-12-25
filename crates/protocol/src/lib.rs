//! DazzDrop protocol crate: wire framing, E2E AEAD/pairing cryptography,
//! 41 canonical Control API DTOs, and 16 structured runtime event stream
//! definitions (`specs/protocol.md`, `specs/transport.md` §6).

pub mod control;
pub mod crypto;
pub mod events;
pub mod pairing;
pub mod wire;

pub use control::{ControlErrorBody, ControlMethod, ControlRequest, ControlResponse};
pub use crypto::{
    compute_key_fingerprint, decode_bytes_b64, decode_public_key_b64, derive_session_keys,
    encode_bytes_b64, sha256_hex, AeadChannel, EphemeralKeypair, HandshakeRole, IdentityKeypair,
    SessionKeys, Sha256Hasher,
};
pub use events::{EventCursor, EventEnvelope, EventKind};
pub use pairing::{
    decode_qr_payload, derive_sas_from_keys, encode_qr_payload, generate_short_pairing_code,
    PairingInvitation, PAIRING_URI_PREFIX, PAIRING_URI_VERSION,
};
pub use wire::{
    compute_handshake_transcript_hash, decode_chunk_body, decode_encrypted_frame,
    decode_encrypted_frame_header, decode_json_payload, decode_plain_frame,
    decode_plain_frame_header, encode_chunk_body, encode_encrypted_frame, encode_json_payload,
    encode_plain_frame, CancelPayload, ChunkBody, HandshakePurpose, HelloAckPayload, HelloPayload,
    ItemDonePayload, OfferAcceptPayload, OfferPayload, OfferRejectPayload, PairConfirmPayload,
    TransferFinishAckPayload, TransferFinishPayload, WireErrorPayload, WireFrameHeader,
    WireFrameKind, WireItemResumeState, WireOfferItem, AEAD_TAG_LEN, DEFAULT_CHUNK_SIZE,
    DEFAULT_MAX_CHUNK_BYTES, ENCRYPTED_FRAME_HEADER_LEN, MAX_CHUNK_BYTES_LIMIT,
    MAX_WIRE_FRAME_BYTES, PLAIN_FRAME_HEADER_LEN, PROTOCOL_VERSION,
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use dazzdrop_core::{CoreError, ErrorCode};
    use serde_json::json;

    use super::*;

    #[test]
    fn control_method_catalog_has_exact_42_canonical_names() {
        assert_eq!(ControlMethod::ALL.len(), 42);

        let expected: [&str; 42] = [
            // 2.1 Identity, Settings & Capabilities
            "identity.get",
            "identity.update_display_name",
            "settings.get",
            "settings.update",
            "transport.get_capabilities",
            // 2.2 Protocol Adapters
            "adapter.list",
            "adapter.set_enabled",
            // 2.3 Discovery
            "discovery.start",
            "discovery.stop",
            "discovery.refresh",
            "discovery.list_devices",
            "discovery.probe_endpoint",
            // 2.4 Trust & Pairing
            "pairing.create_invitation",
            "pairing.join",
            "pairing.confirm",
            "pairing.reject",
            "trust.list",
            "trust.set_level",
            "trust.remove",
            // 2.5 Transfers
            "transfer.create_draft",
            "transfer.update_draft",
            "transfer.submit_draft",
            "transfer.create_and_send",
            "transfer.retry",
            "transfer.accept",
            "transfer.reject",
            "transfer.cancel",
            "transfer.get",
            "transfer.list",
            "transfer.delete_history",
            "transfer.clear_history",
            // 2.6 Web Sessions
            "web_session.create",
            "web_session.approve_peer",
            "web_session.reject_peer",
            "web_session.close",
            "web_session.list",
            // 2.7 Events
            "events.subscribe",
            "events.unsubscribe",
            // 2.8 Runtime Instance & Client Attachment
            "runtime.info",
            "runtime.attach",
            "runtime.detach",
            "runtime.shutdown",
        ];

        let mut seen = HashSet::new();
        for (method, expected_str) in ControlMethod::ALL.iter().zip(expected.iter()) {
            assert_eq!(method.as_str(), *expected_str);
            assert_eq!(method.to_string(), *expected_str);

            let serialized = serde_json::to_string(method).unwrap();
            assert_eq!(serialized, format!("\"{expected_str}\""));

            let deserialized: ControlMethod = serde_json::from_str(&serialized).unwrap();
            assert_eq!(deserialized, *method);

            assert!(seen.insert(*method), "duplicate control method {method}");
        }
        assert_eq!(seen.len(), 42);
    }

    #[test]
    fn event_kind_catalog_has_exact_16_canonical_names() {
        assert_eq!(EventKind::ALL.len(), 16);

        let expected: [&str; 16] = [
            "runtime.snapshot",
            "adapter.state_changed",
            "device.discovered",
            "device.updated",
            "device.lost",
            "pairing.requested",
            "pairing.completed",
            "pairing.failed",
            "trust.key_mismatch",
            "transfer.offer_received",
            "transfer.state_changed",
            "transfer.progress",
            "transfer.completed",
            "web_session.updated",
            "runtime.warning",
            "runtime.error",
        ];

        let mut seen = HashSet::new();
        for (kind, expected_str) in EventKind::ALL.iter().zip(expected.iter()) {
            assert_eq!(kind.as_str(), *expected_str);
            assert_eq!(kind.to_string(), *expected_str);
            assert_eq!(kind.is_coalesceable(), *kind == EventKind::TransferProgress);

            let serialized = serde_json::to_string(kind).unwrap();
            assert_eq!(serialized, format!("\"{expected_str}\""));

            let deserialized: EventKind = serde_json::from_str(&serialized).unwrap();
            assert_eq!(deserialized, *kind);

            assert!(seen.insert(*kind), "duplicate event kind {kind}");
        }
        assert_eq!(seen.len(), 16);
    }

    #[test]
    fn control_request_response_and_error_body_json_roundtrip() {
        let req = ControlRequest::new(
            "req-1",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "localsend", "enabled": false })),
        );
        let req_json = serde_json::to_string(&req).unwrap();
        let req_back: ControlRequest = serde_json::from_str(&req_json).unwrap();
        assert_eq!(req_back, req);

        let ok_resp = ControlResponse::ok("req-1", json!({ "enabled": false }));
        let ok_json = serde_json::to_string(&ok_resp).unwrap();
        assert_eq!(
            serde_json::from_str::<ControlResponse>(&ok_json).unwrap(),
            ok_resp
        );

        let core_err = CoreError::new(ErrorCode::InvalidArgument, "dazzdrop cannot be disabled")
            .with_details(json!({ "protocol": "dazzdrop" }));
        let err_resp = ControlResponse::err("req-2", core_err.clone());
        let err_val = serde_json::to_value(&err_resp).unwrap();
        assert_eq!(err_val["ok"], false);
        assert_eq!(err_val["error"]["error_code"], "INVALID_ARGUMENT");
        assert_eq!(err_val["error"]["retryable"], false);
        assert_eq!(err_val["error"]["details"]["protocol"], "dazzdrop");

        let err_back: ControlResponse = serde_json::from_value(err_val).unwrap();
        assert_eq!(err_back, err_resp);
        assert_eq!(CoreError::from(err_back.error.unwrap()), core_err);
    }

    #[test]
    fn event_envelope_and_wire_frame_header_json_roundtrip() {
        let cursor = EventCursor::new(3, 42);
        let env = EventEnvelope::from_cursor(
            cursor,
            1_700_000_000_000,
            EventKind::AdapterStateChanged,
            json!({ "protocol": "localsend", "enabled": true }),
        );
        let env_json = serde_json::to_string(&env).unwrap();
        let env_back: EventEnvelope = serde_json::from_str(&env_json).unwrap();
        assert_eq!(env_back, env);
        assert_eq!(env_back.epoch, "3");
        assert_eq!(env_back.seq, 42);

        for kind in WireFrameKind::ALL {
            let header = WireFrameHeader::new(kind, 7, 1024);
            assert!(header.validate().is_ok());
            let json_str = serde_json::to_string(&header).unwrap();
            let header_back: WireFrameHeader = serde_json::from_str(&json_str).unwrap();
            assert_eq!(header_back, header);
        }

        let bad_ver = WireFrameHeader {
            version: PROTOCOL_VERSION + 1,
            kind: WireFrameKind::Hello,
            frame_seq: 0,
            payload_len: 16,
        };
        assert_eq!(
            bad_ver.validate().unwrap_err().code,
            ErrorCode::ProtocolVersionUnsupported
        );

        let oversized_chunk =
            WireFrameHeader::new(WireFrameKind::Chunk, 1, MAX_CHUNK_BYTES_LIMIT + 1);
        assert_eq!(
            oversized_chunk.validate().unwrap_err().code,
            ErrorCode::ProtocolMalformedFrame
        );
    }
}
