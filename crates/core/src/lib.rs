//! Pure platform-agnostic core library for DazzDrop.
//!
//! Contains canonical domain enumerations, the 65-variant error catalog,
//! domain entities, deterministic state-machine validators, path confinement
//! and conflict naming helpers, and the protocol adapter capability contract.

pub mod adapter;
pub mod entities;
pub mod enums;
pub mod error;
pub mod path;
pub mod state_machine;

pub use adapter::{
    is_adapter_send_capable, protocol_priority_rank, protocol_supports_channel,
    select_preferred_protocol, sort_supported_protocols, validate_adapter_config_update,
    validate_items_against_capabilities, validate_items_for_adapter, validate_outgoing_route,
    ProtocolAdapter, PROTOCOL_PRIORITY,
};
pub use entities::{
    sanitize_batch_thumbnails, ChannelCapabilities, Device, DeviceEndpoint, ItemThumbnail,
    LocalIdentity, ProtocolAdapterCapabilities, ProtocolAdapterConfig, ProtocolAdapterState,
    ReceiveSettings, RuntimeInstanceInfo, TimestampMs, Transfer, TransferItem, TrustRecord,
    WebSession, DEFAULT_KEEP_HISTORY_LIMIT, DEFAULT_OFFER_TIMEOUT_SECONDS, DEFAULT_RELAY_ENDPOINT,
    MAX_BATCH_THUMBNAIL_BYTES, MAX_ITEM_THUMBNAIL_BYTES, MAX_TRUST_LAST_LAN_ENDPOINTS,
};
pub use enums::{
    AdapterDirectionSupport, AdapterStatus, AutoAcceptPolicy, ChannelKind, ClientKind,
    ConflictPolicy, ConflictResolution, DeviceKind, ItemKind, ProtocolKind, RuntimeOwnerKind,
    TransferDirection, TransferState, TrustLevel, WebSessionMode, WebSessionState,
};
pub use error::{CoreError, CoreResult, ErrorCode};
pub use path::{resolve_conflict_name, sanitize_relative_path, ResolvedConflictName};
pub use state_machine::{
    can_auto_accept_incoming, converge_interrupted_transfer, converge_interrupted_web_session,
};

/// Returns the crate semantic version string.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Returns a static health-check response.
pub fn ping() -> String {
    "pong".to_string()
}

/// Builds a greeting message including the current DazzDrop core version.
pub fn greet(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        format!("Hello! DazzDrop {} is ready.", version())
    } else {
        format!("Hello, {trimmed}! DazzDrop {} is ready.", version())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;

    use super::*;

    // -------------------------------------------------------------------------
    // Preserved legacy compatibility functions
    // -------------------------------------------------------------------------

    #[test]
    fn version_is_non_empty() {
        assert_eq!(version(), env!("CARGO_PKG_VERSION"));
        assert!(!version().is_empty());
    }

    #[test]
    fn ping_returns_pong() {
        assert_eq!(ping(), "pong");
    }

    #[test]
    fn greet_formats_trimmed_name() {
        assert_eq!(
            greet("  DazzDrop  "),
            format!("Hello, DazzDrop! DazzDrop {} is ready.", version())
        );
    }

    #[test]
    fn greet_handles_blank_name() {
        assert_eq!(
            greet("   "),
            format!("Hello! DazzDrop {} is ready.", version())
        );
    }

    // -------------------------------------------------------------------------
    // Canonical enum serialization tests
    // -------------------------------------------------------------------------

    #[test]
    fn all_canonical_enums_serialize_to_exact_snake_case() {
        assert_eq!(
            serde_json::to_string(&RuntimeOwnerKind::CliEphemeral).unwrap(),
            "\"cli_ephemeral\""
        );
        assert_eq!(
            serde_json::to_string(&ClientKind::Desktop).unwrap(),
            "\"desktop\""
        );
        assert_eq!(
            serde_json::to_string(&ClientKind::Mobile).unwrap(),
            "\"mobile\""
        );
        assert_eq!(serde_json::to_string(&ClientKind::Cli).unwrap(), "\"cli\"");

        assert_eq!(
            serde_json::to_string(&ProtocolKind::Dazzdrop).unwrap(),
            "\"dazzdrop\""
        );
        assert_eq!(
            serde_json::to_string(&ProtocolKind::QuickShare).unwrap(),
            "\"quick_share\""
        );
        assert_eq!(
            serde_json::to_string(&ProtocolKind::Airdrop).unwrap(),
            "\"airdrop\""
        );
        assert_eq!(
            serde_json::to_string(&ProtocolKind::Localsend).unwrap(),
            "\"localsend\""
        );

        assert_eq!(
            serde_json::to_string(&AdapterStatus::Available).unwrap(),
            "\"available\""
        );
        assert_eq!(
            serde_json::to_string(&AdapterStatus::Degraded).unwrap(),
            "\"degraded\""
        );
        assert_eq!(
            serde_json::to_string(&AdapterStatus::Unsupported).unwrap(),
            "\"unsupported\""
        );
        assert_eq!(
            serde_json::to_string(&AdapterStatus::Disabled).unwrap(),
            "\"disabled\""
        );

        assert_eq!(
            serde_json::to_string(&AdapterDirectionSupport::SendAndReceive).unwrap(),
            "\"send_and_receive\""
        );
        assert_eq!(
            serde_json::to_string(&AdapterDirectionSupport::SendOnly).unwrap(),
            "\"send_only\""
        );
        assert_eq!(
            serde_json::to_string(&AdapterDirectionSupport::ReceiveOnly).unwrap(),
            "\"receive_only\""
        );
        assert_eq!(
            serde_json::to_string(&AdapterDirectionSupport::None).unwrap(),
            "\"none\""
        );

        assert_eq!(
            serde_json::to_string(&DeviceKind::WebGuest).unwrap(),
            "\"web_guest\""
        );
        assert_eq!(
            serde_json::to_string(&TrustLevel::Untrusted).unwrap(),
            "\"untrusted\""
        );
        assert_eq!(
            serde_json::to_string(&AutoAcceptPolicy::TrustedOnly).unwrap(),
            "\"trusted_only\""
        );
        assert_eq!(
            serde_json::to_string(&AutoAcceptPolicy::NeverReceive).unwrap(),
            "\"never_receive\""
        );
        assert_eq!(
            serde_json::to_string(&TransferDirection::Outgoing).unwrap(),
            "\"outgoing\""
        );
        assert_eq!(
            serde_json::to_string(&TransferState::WaitingAcceptance).unwrap(),
            "\"waiting_acceptance\""
        );
        assert_eq!(
            serde_json::to_string(&ItemKind::Directory).unwrap(),
            "\"directory\""
        );

        // Verify all 5 ChannelKind variants including proximity_direct
        let channels: Vec<String> = ChannelKind::ALL
            .iter()
            .map(|c| {
                serde_json::to_value(c)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            channels,
            vec![
                "lan_direct",
                "proximity_direct",
                "encrypted_relay",
                "web_local",
                "web_relay",
            ]
        );

        assert_eq!(
            serde_json::to_string(&ConflictPolicy::AutoRename).unwrap(),
            "\"auto_rename\""
        );
        assert_eq!(
            serde_json::to_string(&ConflictResolution::Overwritten).unwrap(),
            "\"overwritten\""
        );
        assert_eq!(
            serde_json::to_string(&WebSessionMode::ReceiveFromWeb).unwrap(),
            "\"receive_from_web\""
        );
        assert_eq!(
            serde_json::to_string(&WebSessionMode::SendToWeb).unwrap(),
            "\"send_to_web\""
        );
        assert_eq!(
            serde_json::to_string(&WebSessionState::Paired).unwrap(),
            "\"paired\""
        );
    }

    // -------------------------------------------------------------------------
    // 65 canonical error codes verification
    // -------------------------------------------------------------------------

    #[test]
    fn error_code_catalog_has_exact_65_variants_and_screaming_snake_case() {
        assert_eq!(ErrorCode::ALL.len(), 65);

        let expected: [&str; 65] = [
            // 5.1 Network
            "NETWORK_UNREACHABLE",
            "CONNECTION_REFUSED",
            "CONNECTION_RESET",
            "PEER_OFFLINE",
            "CHANNEL_UNAVAILABLE",
            // 5.2 Discovery
            "DISCOVERY_UNAVAILABLE",
            "DISCOVERY_PERMISSION_DENIED",
            "PEER_NOT_FOUND",
            // 5.3 Relay
            "RELAY_DISABLED_BY_POLICY",
            "RELAY_UNREACHABLE",
            "RELAY_ROOM_NOT_FOUND",
            "RELAY_ROOM_FULL",
            "RELAY_ROOM_EXPIRED",
            "RELAY_RATE_LIMITED",
            "RELAY_PAYLOAD_LIMIT_EXCEEDED",
            // 5.4 Trust & Auth
            "TRUST_KEY_MISMATCH",
            "TRUST_PEER_BLOCKED",
            "PAIRING_INVALID_PAYLOAD",
            "PAIRING_CODE_EXPIRED",
            "PAIRING_VERIFICATION_FAILED",
            "AUTH_HANDSHAKE_FAILED",
            "WEB_SESSION_TOKEN_INVALID",
            "WEB_SESSION_NOT_APPROVED",
            "RATE_LIMITED",
            // 5.5 Rejection
            "TRANSFER_REJECTED_BY_USER",
            "TRANSFER_REJECTED_BY_POLICY",
            "PAIRING_REJECTED_BY_USER",
            // 5.6 Cancellation
            "TRANSFER_CANCELLED_LOCAL",
            "TRANSFER_CANCELLED_REMOTE",
            // 5.7 Storage
            "STORAGE_PATH_NOT_WRITABLE",
            "STORAGE_INSUFFICIENT_SPACE",
            "STORAGE_IO_ERROR",
            "STORAGE_ITEM_NOT_FOUND",
            "STORAGE_CONFLICT_SKIPPED",
            // 5.8 Path & Protocol
            "PATH_TRAVERSAL_REJECTED",
            "PATH_SYMLINK_REJECTED",
            "PATH_INVALID_NAME",
            "PROTOCOL_VERSION_UNSUPPORTED",
            "PROTOCOL_MALFORMED_FRAME",
            "MANIFEST_LIMIT_EXCEEDED",
            // 5.9 Integrity
            "INTEGRITY_HASH_MISMATCH",
            "INTEGRITY_SIZE_MISMATCH",
            // 5.10 Timeout
            "TIMEOUT_HANDSHAKE",
            "TIMEOUT_OFFER_EXPIRED",
            "TIMEOUT_TRANSFER_IDLE",
            "TIMEOUT_WEB_SESSION_EXPIRED",
            // 5.11 State & Validation
            "INVALID_ARGUMENT",
            "INVALID_STATE_TRANSITION",
            "TRANSFER_NOT_FOUND",
            "WEB_SESSION_NOT_FOUND",
            "STALE_OPERATION_REJECTED",
            "RUNTIME_INTERRUPTED",
            "INTERNAL_ERROR",
            // 5.12 Protocol Adapters
            "ADAPTER_UNSUPPORTED_ON_HOST",
            "ADAPTER_DISABLED_BY_USER",
            "ADAPTER_CAPABILITY_UNSUPPORTED",
            "ADAPTER_BLUETOOTH_REQUIRED",
            "ADAPTER_WIFI_DIRECT_UNAVAILABLE",
            "ADAPTER_PROTOCOL_INCOMPATIBLE",
            "ADAPTER_PIN_REQUIRED",
            "ADAPTER_PIN_INVALID",
            // 5.13 Runtime & Local IPC
            "RUNTIME_LOCK_BUSY",
            "RUNTIME_IPC_UNAVAILABLE",
            "RUNTIME_DETACH_UNSUPPORTED",
            "RUNTIME_OWNER_SHUTTING_DOWN",
        ];

        let mut seen = HashSet::new();
        for (code, expected_str) in ErrorCode::ALL.iter().zip(expected.iter()) {
            assert_eq!(code.as_str(), *expected_str);
            assert_eq!(code.to_string(), *expected_str);

            let serialized = serde_json::to_string(code).unwrap();
            assert_eq!(serialized, format!("\"{expected_str}\""));

            let deserialized: ErrorCode = serde_json::from_str(&serialized).unwrap();
            assert_eq!(deserialized, *code);

            assert!(seen.insert(*code), "duplicate error code {code}");
        }
        assert_eq!(seen.len(), 65);
    }

    #[test]
    fn core_error_carries_code_recoverable_and_optional_details() {
        let err = CoreError::new(ErrorCode::TrustKeyMismatch, "key mismatch")
            .with_details(json!({ "device_id": "dev-1" }));
        assert_eq!(err.code, ErrorCode::TrustKeyMismatch);
        assert!(!err.recoverable);
        assert_eq!(err.to_string(), "[TRUST_KEY_MISMATCH] key mismatch");

        let json_val = serde_json::to_value(&err).unwrap();
        assert_eq!(json_val["code"], "TRUST_KEY_MISMATCH");
        assert_eq!(json_val["recoverable"], false);
        assert_eq!(json_val["details"]["device_id"], "dev-1");

        let retryable_err = CoreError::new(ErrorCode::RuntimeLockBusy, "lock held");
        assert!(retryable_err.recoverable);
        let retryable_json = serde_json::to_value(&retryable_err).unwrap();
        assert!(retryable_json.get("details").is_none());
    }

    // -------------------------------------------------------------------------
    // Entity serialization & capability matrix tests
    // -------------------------------------------------------------------------

    #[test]
    fn protocol_adapter_capabilities_match_specs_matrix() {
        let od = ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Dazzdrop);
        assert!(od.supports_files);
        assert!(od.supports_directories);
        assert!(od.supports_text);
        assert!(od.supports_links);
        assert!(od.supports_relay);
        assert!(od.supports_web_session);
        assert!(od.supports_trust_pinning);
        assert!(od.supports_auto_accept);
        assert!(!od.supports_pin_verification);
        assert!(od.supports_cancel);
        assert_eq!(od.max_single_item_bytes, None);

        let ls = ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Localsend);
        assert!(
            ls.supports_files && ls.supports_directories && ls.supports_text && ls.supports_links
        );
        assert!(
            !ls.supports_relay
                && !ls.supports_web_session
                && !ls.supports_trust_pinning
                && !ls.supports_auto_accept
        );
        assert!(ls.supports_pin_verification && ls.supports_cancel);

        let qs = ProtocolAdapterCapabilities::for_protocol(ProtocolKind::QuickShare);
        assert!(
            qs.supports_files && !qs.supports_directories && qs.supports_text && qs.supports_links
        );
        assert!(
            !qs.supports_relay
                && !qs.supports_web_session
                && !qs.supports_trust_pinning
                && !qs.supports_auto_accept
        );
        assert!(!qs.supports_pin_verification && qs.supports_cancel);

        let ad = ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Airdrop);
        assert!(
            ad.supports_files && ad.supports_directories && ad.supports_text && ad.supports_links
        );
        assert!(
            !ad.supports_relay
                && !ad.supports_web_session
                && !ad.supports_trust_pinning
                && !ad.supports_auto_accept
        );
        assert!(!ad.supports_pin_verification && ad.supports_cancel);
    }

    #[test]
    fn entities_serialize_with_exact_spec_field_names_and_roundtrip() {
        let info = RuntimeInstanceInfo {
            epoch: "ep-1".into(),
            owner_kind: RuntimeOwnerKind::Desktop,
            pid: 4242,
            started_at: 1_700_000_000_000,
            attached_clients: 2,
            ipc_endpoint: "/tmp/dazzdrop.sock".into(),
        };
        let info_json = serde_json::to_value(&info).unwrap();
        assert_eq!(info_json["owner_kind"], "desktop");
        assert_eq!(
            serde_json::from_value::<RuntimeInstanceInfo>(info_json).unwrap(),
            info
        );

        let identity = LocalIdentity {
            device_id: "dev-local".into(),
            display_name: "MacBook Pro".into(),
            device_kind: DeviceKind::Desktop,
            public_key: "ed25519:abc".into(),
            key_fingerprint: "ABCD-1234".into(),
            private_key_ref: "keychain:dazzdrop/identity".into(),
            runtime_epoch: "ep-1".into(),
            created_at: 100,
            updated_at: 200,
        };
        let id_val = serde_json::to_value(&identity).unwrap();
        assert_eq!(id_val["runtime_epoch"], "ep-1");
        assert_eq!(
            serde_json::from_value::<LocalIdentity>(id_val).unwrap(),
            identity
        );

        let settings = ReceiveSettings::with_defaults("/Users/alice/Downloads", 500);
        assert_eq!(settings.auto_accept_policy, AutoAcceptPolicy::AlwaysAsk);
        assert_eq!(settings.conflict_policy, ConflictPolicy::AutoRename);
        assert_eq!(settings.offer_timeout_seconds, 60);
        assert_eq!(settings.keep_history_limit, 200);
        assert_eq!(
            settings.relay_endpoint.as_deref(),
            Some("dazzdrop.dazzlabs.io")
        );
        assert_eq!(settings.protocol_configs.len(), 4);
        let settings_json = serde_json::to_value(&settings).unwrap();
        assert!(settings_json.get("max_auto_accept_bytes").is_none());
        assert_eq!(
            serde_json::from_value::<ReceiveSettings>(settings_json).unwrap(),
            settings
        );

        let trust = TrustRecord {
            device_id: "dev-peer".into(),
            display_name_snapshot: "iPhone".into(),
            device_kind: DeviceKind::Mobile,
            pinned_public_key: Some("ed25519:peer".into()),
            key_fingerprint: Some("9999-AAAA".into()),
            trust_level: TrustLevel::Trusted,
            paired_via: Some("qr_code".into()),
            paired_at: Some(300),
            created_at: 250,
            updated_at: 300,
            last_verified_at: Some(300),
            last_lan_endpoints: vec!["192.168.1.42:49200".into()],
        };
        let trust_json = serde_json::to_value(&trust).unwrap();
        assert_eq!(trust_json["display_name_snapshot"], "iPhone");
        assert_eq!(
            serde_json::from_value::<TrustRecord>(trust_json).unwrap(),
            trust
        );

        let device = Device {
            device_id: "dev-peer".into(),
            display_name: "iPhone".into(),
            device_kind: DeviceKind::Mobile,
            endpoints: vec![DeviceEndpoint {
                protocol: ProtocolKind::Dazzdrop,
                protocol_peer_id: "dev-peer".into(),
                available_channels: vec![ChannelKind::LanDirect, ChannelKind::EncryptedRelay],
                address_hint: Some("192.168.1.20:43210".into()),
                verification_hint: Some("9999-AAAA".into()),
                last_seen_at: 400,
            }],
            preferred_protocol: ProtocolKind::Dazzdrop,
            supported_protocols: vec![ProtocolKind::Dazzdrop],
            public_key: Some("ed25519:peer".into()),
            key_fingerprint: Some("9999-AAAA".into()),
            trust_level: TrustLevel::Trusted,
            available_channels: vec![ChannelKind::LanDirect, ChannelKind::EncryptedRelay],
            is_online: true,
            key_mismatch: false,
            last_seen_at: 400,
        };
        let dev_json = serde_json::to_value(&device).unwrap();
        assert_eq!(dev_json["preferred_protocol"], "dazzdrop");
        assert_eq!(serde_json::from_value::<Device>(dev_json).unwrap(), device);
    }

    // -------------------------------------------------------------------------
    // Transfer & WebSession state machine tests
    // -------------------------------------------------------------------------

    fn sample_draft_transfer() -> Transfer {
        Transfer {
            transfer_id: "tr-1".into(),
            direction: TransferDirection::Outgoing,
            state: TransferState::Draft,
            protocol: Some(ProtocolKind::Dazzdrop),
            target_protocol: None,
            peer_device_id: Some("dev-peer".into()),
            peer_display_name: Some("Peer".into()),
            channel: Some(ChannelKind::LanDirect),
            verification_code: None,
            web_session_id: None,
            conflict_policy_applied: None,
            receive_directory_applied: None,
            item_count: 1,
            total_bytes: 1024,
            transferred_bytes: 0,
            error_code: None,
            error_message: None,
            expires_at: None,
            created_at: 1000,
            started_at: None,
            finished_at: None,
        }
    }

    fn sample_web_session() -> WebSession {
        WebSession {
            session_id: "ws-1".into(),
            mode: WebSessionMode::Bidirectional,
            state: WebSessionState::Active,
            channel: ChannelKind::WebLocal,
            access_url: "https://192.168.1.10:8443/s/tok#k=sec".into(),
            qr_payload: "https://192.168.1.10:8443/s/tok#k=sec".into(),
            pairing_code: "482-913".into(),
            session_secret_ref: "mem:ws-1".into(),
            paired_guest_id: None,
            paired_guest_label: None,
            preset_transfer_id: None,
            max_transfers: Some(1),
            created_at: 1000,
            expires_at: 301_000,
            closed_at: None,
        }
    }

    #[test]
    fn transfer_happy_path_and_terminal_immutability() {
        let mut tr = sample_draft_transfer();
        assert!(!tr.state.is_terminal());

        TransferState::transition_at(&mut tr, TransferState::Offering, None, 1100).unwrap();
        assert_eq!(tr.state, TransferState::Offering);

        tr.verification_code = Some("4821".into());
        TransferState::transition_at(&mut tr, TransferState::WaitingAcceptance, None, 1200)
            .unwrap();
        assert_eq!(tr.state, TransferState::WaitingAcceptance);

        TransferState::transition_at(&mut tr, TransferState::Transferring, None, 1300).unwrap();
        assert_eq!(tr.state, TransferState::Transferring);
        assert_eq!(tr.started_at, Some(1300));
        // Verification code cleared on leaving waiting_acceptance
        assert_eq!(tr.verification_code, None);

        tr.transferred_bytes = 1024;
        TransferState::transition_at(&mut tr, TransferState::Verifying, None, 1400).unwrap();
        TransferState::transition_at(&mut tr, TransferState::Completed, None, 1500).unwrap();
        assert_eq!(tr.state, TransferState::Completed);
        assert_eq!(tr.finished_at, Some(1500));
        assert!(tr.state.is_terminal());

        // Terminal states are strictly immutable
        for next in [
            TransferState::Draft,
            TransferState::Offering,
            TransferState::WaitingAcceptance,
            TransferState::Transferring,
            TransferState::Verifying,
            TransferState::Completed,
            TransferState::Rejected,
            TransferState::Cancelled,
            TransferState::Failed,
            TransferState::Expired,
        ] {
            assert!(!TransferState::can_transition(
                TransferState::Completed,
                next
            ));
            let err =
                TransferState::transition(&mut tr, next, Some(ErrorCode::TransferCancelledLocal))
                    .unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidStateTransition);
        }
    }

    #[test]
    fn transfer_draft_precheck_failure_keeps_draft_state() {
        let mut tr = sample_draft_transfer();
        tr.item_count = 0;

        let err = TransferState::transition(&mut tr, TransferState::Offering, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgument);
        assert_eq!(tr.state, TransferState::Draft);

        tr.item_count = 1;
        tr.peer_device_id = None;
        tr.web_session_id = Some("ws-1".into());
        tr.protocol = Some(ProtocolKind::Localsend);
        let err = TransferState::transition(&mut tr, TransferState::Offering, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::AdapterCapabilityUnsupported);
        assert_eq!(tr.state, TransferState::Draft);
    }

    #[test]
    fn transfer_error_code_rules_and_third_party_no_auto_accept() {
        let mut tr = sample_draft_transfer();

        // error_code forbidden on non-terminal or completed states
        let err = TransferState::transition(
            &mut tr,
            TransferState::Offering,
            Some(ErrorCode::InternalError),
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgument);
        assert_eq!(tr.state, TransferState::Draft);

        // non-completed terminal state requires error_code
        let err = TransferState::transition(&mut tr, TransferState::Cancelled, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgument);

        // Third-party protocol cannot use fast-path Offering -> Transferring
        tr.protocol = Some(ProtocolKind::QuickShare);
        tr.channel = Some(ChannelKind::ProximityDirect);
        TransferState::transition(&mut tr, TransferState::Offering, None).unwrap();
        let err =
            TransferState::transition(&mut tr, TransferState::Transferring, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidStateTransition);
        assert_eq!(tr.state, TransferState::Offering);

        // Native dazzdrop CAN use fast-path Offering -> Transferring
        let mut od = sample_draft_transfer();
        TransferState::transition(&mut od, TransferState::Offering, None).unwrap();
        TransferState::transition(&mut od, TransferState::Transferring, None).unwrap();
        assert_eq!(od.state, TransferState::Transferring);
    }

    #[test]
    fn auto_accept_policy_enforces_third_party_and_trust_boundaries() {
        // Native dazzdrop trusted peer auto-accepts under trusted_only
        assert!(can_auto_accept_incoming(
            ProtocolKind::Dazzdrop,
            AutoAcceptPolicy::TrustedOnly,
            DeviceKind::Mobile,
            TrustLevel::Trusted,
            false,
            1024,
            Some(2048),
            false,
        )
        .unwrap());

        // Exceeding max_auto_accept_bytes falls back to manual acceptance
        assert!(!can_auto_accept_incoming(
            ProtocolKind::Dazzdrop,
            AutoAcceptPolicy::TrustedOnly,
            DeviceKind::Mobile,
            TrustLevel::Trusted,
            false,
            4096,
            Some(2048),
            false,
        )
        .unwrap());

        // Third-party protocols NEVER auto-accept even if peer is trusted
        for third_party in [
            ProtocolKind::Localsend,
            ProtocolKind::QuickShare,
            ProtocolKind::Airdrop,
        ] {
            assert!(!can_auto_accept_incoming(
                third_party,
                AutoAcceptPolicy::TrustedOnly,
                DeviceKind::Mobile,
                TrustLevel::Trusted,
                false,
                100,
                None,
                false,
            )
            .unwrap());
        }

        // WebGuest never auto-accepts, and approved WebSession overrides never_receive to manual ask
        assert!(!can_auto_accept_incoming(
            ProtocolKind::Dazzdrop,
            AutoAcceptPolicy::NeverReceive,
            DeviceKind::WebGuest,
            TrustLevel::Untrusted,
            false,
            100,
            None,
            true,
        )
        .unwrap());

        // Unsolicited offer under never_receive is rejected by policy
        let err = can_auto_accept_incoming(
            ProtocolKind::Localsend,
            AutoAcceptPolicy::NeverReceive,
            DeviceKind::Desktop,
            TrustLevel::Untrusted,
            false,
            100,
            None,
            false,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::TransferRejectedByPolicy);

        // Key mismatch and blocked peer are hard-rejected on dazzdrop
        let mismatch = can_auto_accept_incoming(
            ProtocolKind::Dazzdrop,
            AutoAcceptPolicy::AlwaysAsk,
            DeviceKind::Desktop,
            TrustLevel::Trusted,
            true,
            100,
            None,
            false,
        )
        .unwrap_err();
        assert_eq!(mismatch.code, ErrorCode::TrustKeyMismatch);

        let blocked = can_auto_accept_incoming(
            ProtocolKind::Dazzdrop,
            AutoAcceptPolicy::AlwaysAsk,
            DeviceKind::Desktop,
            TrustLevel::Blocked,
            false,
            100,
            None,
            false,
        )
        .unwrap_err();
        assert_eq!(blocked.code, ErrorCode::TrustPeerBlocked);
    }

    #[test]
    fn channel_capabilities_match_transport_matrix() {
        for channel in ChannelKind::ALL {
            let cap = ChannelCapabilities::for_channel(channel);
            assert_eq!(cap.channel, channel);
            assert!(!cap.offline_tolerant);
            assert_eq!(cap.zero_knowledge_relay == Some(true), channel.is_relay());
            assert_eq!(cap.clientless_browser, channel.is_web());
            assert_eq!(
                cap.supports_persistent_trust,
                matches!(
                    channel,
                    ChannelKind::LanDirect | ChannelKind::EncryptedRelay
                )
            );
        }
    }

    #[test]
    fn transfer_verifying_to_completed_requires_exact_byte_count() {
        let mut tr = sample_draft_transfer();
        TransferState::transition(&mut tr, TransferState::Offering, None).unwrap();
        TransferState::transition(&mut tr, TransferState::Transferring, None).unwrap();
        TransferState::transition(&mut tr, TransferState::Verifying, None).unwrap();
        tr.transferred_bytes = 512; // < total_bytes (1024)

        let err = TransferState::transition(&mut tr, TransferState::Completed, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::IntegritySizeMismatch);
        assert_eq!(tr.state, TransferState::Verifying);

        tr.transferred_bytes = 1024;
        TransferState::transition(&mut tr, TransferState::Completed, None).unwrap();
        assert_eq!(tr.state, TransferState::Completed);
    }

    #[test]
    fn restart_recovery_converges_in_flight_and_preserves_terminal() {
        for state in [
            TransferState::Draft,
            TransferState::Offering,
            TransferState::WaitingAcceptance,
            TransferState::Transferring,
            TransferState::Verifying,
        ] {
            let mut tr = sample_draft_transfer();
            tr.state = state;
            tr.verification_code = Some("9999".into());
            assert!(converge_interrupted_transfer(&mut tr, 9000));
            assert_eq!(tr.state, TransferState::Failed);
            assert_eq!(tr.error_code, Some(ErrorCode::RuntimeInterrupted));
            assert_eq!(tr.finished_at, Some(9000));
            assert_eq!(tr.verification_code, None);
        }

        let mut done = sample_draft_transfer();
        done.state = TransferState::Completed;
        done.finished_at = Some(5000);
        assert!(!converge_interrupted_transfer(&mut done, 9000));
        assert_eq!(done.state, TransferState::Completed);
        assert_eq!(done.finished_at, Some(5000));
    }

    #[test]
    fn web_session_state_machine_requires_approval_and_is_terminal_immutable() {
        let mut ws = sample_web_session();

        // Direct active -> paired without paired_guest_id fails with WEB_SESSION_NOT_APPROVED
        let err = WebSessionState::transition(&mut ws, WebSessionState::Paired).unwrap_err();
        assert_eq!(err.code, ErrorCode::WebSessionNotApproved);
        assert_eq!(ws.state, WebSessionState::Active);

        // Explicit approval succeeds
        WebSessionState::approve_peer(&mut ws, "guest-1", Some("Safari on iOS".into())).unwrap();
        assert_eq!(ws.state, WebSessionState::Paired);
        assert_eq!(ws.paired_guest_id.as_deref(), Some("guest-1"));

        // Close with timestamp
        WebSessionState::transition_at(&mut ws, WebSessionState::Closed, 2500).unwrap();
        assert_eq!(ws.state, WebSessionState::Closed);
        assert_eq!(ws.closed_at, Some(2500));
        assert!(ws.state.is_terminal());

        // Terminal states cannot transition
        let err = WebSessionState::transition(&mut ws, WebSessionState::Expired).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidStateTransition);

        // Restart convergence expires active sessions
        let mut active_ws = sample_web_session();
        assert!(converge_interrupted_web_session(&mut active_ws, 9000));
        assert_eq!(active_ws.state, WebSessionState::Expired);
        assert_eq!(active_ws.closed_at, Some(9000));
        assert!(!converge_interrupted_web_session(&mut active_ws, 9500));
    }

    // -------------------------------------------------------------------------
    // Path confinement & conflict naming tests
    // -------------------------------------------------------------------------

    #[test]
    fn sanitize_relative_path_accepts_valid_and_rejects_unsafe_paths() {
        assert_eq!(
            sanitize_relative_path("photos/trip/01.jpg").unwrap(),
            "photos/trip/01.jpg"
        );
        assert_eq!(sanitize_relative_path(".gitignore").unwrap(), ".gitignore");
        assert_eq!(
            sanitize_relative_path("中文目录/报告 (1).pdf").unwrap(),
            "中文目录/报告 (1).pdf"
        );

        // PATH_TRAVERSAL_REJECTED cases
        for bad in [
            "/etc/passwd",
            "//server/share/file.txt",
            r"\\server\share\file.txt",
            "C:/Windows/win.ini",
            "C:secret.txt",
            "C:\\Windows\\win.ini",
            "..",
            "a/../b",
            "../secret",
            ".",
            "a/./b",
            "a//b",
            "a/",
        ] {
            let err = sanitize_relative_path(bad).unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::PathTraversalRejected,
                "expected PATH_TRAVERSAL_REJECTED for '{bad}', got {:?}",
                err.code
            );
        }

        // PATH_INVALID_NAME cases
        for bad in [
            "",
            "a\\b",
            "foo\0bar.txt",
            "line\nbreak.txt",
            "tab\tname.txt",
            "del\x7fname.txt",
            "bad:name.txt",
            "wild*card.txt",
            "CON",
            "dir/nul.txt",
            "COM1.log",
            "trailing.",
            "trailing ",
        ] {
            let err = sanitize_relative_path(bad).unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::PathInvalidName,
                "expected PATH_INVALID_NAME for '{bad:?}', got {:?}",
                err.code
            );
        }
    }

    #[test]
    fn resolve_conflict_name_handles_all_policies() {
        // No collision
        let no_conflict =
            resolve_conflict_name(|_| false, "report.pdf", ConflictPolicy::AutoRename).unwrap();
        assert_eq!(no_conflict.file_name, "report.pdf");
        assert_eq!(no_conflict.resolution, ConflictResolution::None);

        // auto_rename increments (1), (2), ...
        let existing = HashSet::from([
            "report.pdf".to_string(),
            "report (1).pdf".to_string(),
            "README".to_string(),
            ".gitignore".to_string(),
        ]);
        let renamed = resolve_conflict_name(
            |name| existing.contains(name),
            "report.pdf",
            ConflictPolicy::AutoRename,
        )
        .unwrap();
        assert_eq!(renamed.file_name, "report (2).pdf");
        assert_eq!(renamed.resolution, ConflictResolution::Renamed);

        let renamed_no_ext = resolve_conflict_name(
            |name| existing.contains(name),
            "README",
            ConflictPolicy::AutoRename,
        )
        .unwrap();
        assert_eq!(renamed_no_ext.file_name, "README (1)");
        assert_eq!(renamed_no_ext.resolution, ConflictResolution::Renamed);

        let renamed_dotfile = resolve_conflict_name(
            |name| existing.contains(name),
            ".gitignore",
            ConflictPolicy::AutoRename,
        )
        .unwrap();
        assert_eq!(renamed_dotfile.file_name, ".gitignore (1)");
        assert_eq!(renamed_dotfile.resolution, ConflictResolution::Renamed);

        // overwrite preserves name and marks Overwritten
        let overwritten = resolve_conflict_name(
            |name| existing.contains(name),
            "report.pdf",
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(overwritten.file_name, "report.pdf");
        assert_eq!(overwritten.resolution, ConflictResolution::Overwritten);

        // skip returns STORAGE_CONFLICT_SKIPPED
        let skipped = resolve_conflict_name(
            |name| existing.contains(name),
            "report.pdf",
            ConflictPolicy::Skip,
        )
        .unwrap_err();
        assert_eq!(skipped.code, ErrorCode::StorageConflictSkipped);

        // Rejects path separators in single file name
        let bad = resolve_conflict_name(|_| false, "sub/report.pdf", ConflictPolicy::AutoRename)
            .unwrap_err();
        assert_eq!(bad.code, ErrorCode::PathInvalidName);
    }

    // -------------------------------------------------------------------------
    // Adapter capability validation & deterministic routing priority tests
    // -------------------------------------------------------------------------

    struct DummyAdapter(ProtocolAdapterState);

    impl ProtocolAdapter for DummyAdapter {
        fn protocol(&self) -> ProtocolKind {
            self.0.protocol
        }

        fn state(&self) -> ProtocolAdapterState {
            self.0.clone()
        }
    }

    fn sample_item(kind: ItemKind, size_bytes: u64) -> TransferItem {
        TransferItem {
            item_id: "item-1".into(),
            transfer_id: "tr-1".into(),
            kind,
            name: "sample".into(),
            relative_path: matches!(kind, ItemKind::File | ItemKind::Directory)
                .then(|| "sample".into()),
            mime_type: None,
            size_bytes,
            transferred_bytes: 0,
            sha256: None,
            inline_text: matches!(kind, ItemKind::Text | ItemKind::Link).then(|| "hello".into()),
            source_path: None,
            final_path: None,
            conflict_resolution: None,
            is_clipboard_snapshot: false,
            thumbnail: None,
        }
    }

    fn adapter_state(
        protocol: ProtocolKind,
        enabled: bool,
        status: AdapterStatus,
        direction_support: AdapterDirectionSupport,
        reason: Option<ErrorCode>,
    ) -> ProtocolAdapterState {
        ProtocolAdapterState {
            protocol,
            enabled,
            status,
            direction_support,
            status_reason_code: reason,
            capabilities: ProtocolAdapterCapabilities::for_protocol(protocol),
        }
    }

    #[test]
    fn adapter_validation_enforces_status_direction_and_capabilities() {
        let dir_item = vec![sample_item(ItemKind::Directory, 0)];
        let text_item = vec![sample_item(ItemKind::Text, 5)];
        let file_item = vec![sample_item(ItemKind::File, 2048)];

        // Unsupported host -> ADAPTER_UNSUPPORTED_ON_HOST
        let airdrop_unsup = DummyAdapter(adapter_state(
            ProtocolKind::Airdrop,
            false,
            AdapterStatus::Unsupported,
            AdapterDirectionSupport::None,
            Some(ErrorCode::AdapterUnsupportedOnHost),
        ));
        assert_eq!(
            airdrop_unsup
                .validate_items(TransferDirection::Outgoing, &file_item)
                .unwrap_err()
                .code,
            ErrorCode::AdapterUnsupportedOnHost
        );

        // Disabled by user -> ADAPTER_DISABLED_BY_USER
        let ls_disabled = DummyAdapter(adapter_state(
            ProtocolKind::Localsend,
            false,
            AdapterStatus::Disabled,
            AdapterDirectionSupport::None,
            Some(ErrorCode::AdapterDisabledByUser),
        ));
        assert_eq!(
            ls_disabled
                .validate_items(TransferDirection::Outgoing, &file_item)
                .unwrap_err()
                .code,
            ErrorCode::AdapterDisabledByUser
        );

        // Degraded without send capability returns status_reason_code
        let qs_bt = DummyAdapter(adapter_state(
            ProtocolKind::QuickShare,
            true,
            AdapterStatus::Degraded,
            AdapterDirectionSupport::None,
            Some(ErrorCode::AdapterBluetoothRequired),
        ));
        assert_eq!(
            qs_bt
                .validate_items(TransferDirection::Outgoing, &file_item)
                .unwrap_err()
                .code,
            ErrorCode::AdapterBluetoothRequired
        );

        // Quick Share rejects directories with ADAPTER_CAPABILITY_UNSUPPORTED
        let qs_ok = DummyAdapter(adapter_state(
            ProtocolKind::QuickShare,
            true,
            AdapterStatus::Available,
            AdapterDirectionSupport::SendAndReceive,
            None,
        ));
        assert_eq!(
            qs_ok
                .validate_items(TransferDirection::Outgoing, &dir_item)
                .unwrap_err()
                .code,
            ErrorCode::AdapterCapabilityUnsupported
        );
        qs_ok
            .validate_items(TransferDirection::Outgoing, &text_item)
            .unwrap();

        // AirDrop supports files, directories, text, and links in allowed directions
        let ad_ok = DummyAdapter(adapter_state(
            ProtocolKind::Airdrop,
            true,
            AdapterStatus::Available,
            AdapterDirectionSupport::SendOnly,
            None,
        ));
        ad_ok
            .validate_items(TransferDirection::Outgoing, &file_item)
            .unwrap();
        ad_ok
            .validate_items(TransferDirection::Outgoing, &dir_item)
            .unwrap();
        ad_ok
            .validate_items(TransferDirection::Outgoing, &text_item)
            .unwrap();
        // SendOnly rejects incoming
        assert_eq!(
            ad_ok
                .validate_items(TransferDirection::Incoming, &file_item)
                .unwrap_err()
                .code,
            ErrorCode::AdapterCapabilityUnsupported
        );

        // max_single_item_bytes enforcement
        let mut capped = adapter_state(
            ProtocolKind::Localsend,
            true,
            AdapterStatus::Available,
            AdapterDirectionSupport::SendAndReceive,
            None,
        );
        capped.capabilities.max_single_item_bytes = Some(1024);
        assert_eq!(
            validate_items_for_adapter(&capped, TransferDirection::Outgoing, &file_item)
                .unwrap_err()
                .code,
            ErrorCode::AdapterCapabilityUnsupported
        );
    }

    #[test]
    fn select_preferred_protocol_prioritizes_dazzdrop_then_send_capable_third_party() {
        let endpoints = vec![
            DeviceEndpoint {
                protocol: ProtocolKind::Airdrop,
                protocol_peer_id: "ad-1".into(),
                available_channels: vec![ChannelKind::ProximityDirect],
                address_hint: None,
                verification_hint: None,
                last_seen_at: 100,
            },
            DeviceEndpoint {
                protocol: ProtocolKind::QuickShare,
                protocol_peer_id: "qs-1".into(),
                available_channels: vec![ChannelKind::ProximityDirect],
                address_hint: None,
                verification_hint: None,
                last_seen_at: 100,
            },
            DeviceEndpoint {
                protocol: ProtocolKind::Localsend,
                protocol_peer_id: "ls-1".into(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: None,
                verification_hint: None,
                last_seen_at: 100,
            },
            DeviceEndpoint {
                protocol: ProtocolKind::Dazzdrop,
                protocol_peer_id: "od-1".into(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: None,
                verification_hint: None,
                last_seen_at: 100,
            },
        ];

        assert_eq!(
            sort_supported_protocols(&endpoints),
            vec![
                ProtocolKind::Dazzdrop,
                ProtocolKind::Localsend,
                ProtocolKind::QuickShare,
                ProtocolKind::Airdrop,
            ]
        );

        let all_available = vec![
            adapter_state(
                ProtocolKind::Dazzdrop,
                true,
                AdapterStatus::Available,
                AdapterDirectionSupport::SendAndReceive,
                None,
            ),
            adapter_state(
                ProtocolKind::Localsend,
                true,
                AdapterStatus::Available,
                AdapterDirectionSupport::SendAndReceive,
                None,
            ),
            adapter_state(
                ProtocolKind::QuickShare,
                true,
                AdapterStatus::Available,
                AdapterDirectionSupport::SendAndReceive,
                None,
            ),
            adapter_state(
                ProtocolKind::Airdrop,
                true,
                AdapterStatus::Available,
                AdapterDirectionSupport::SendOnly,
                None,
            ),
        ];

        // Always picks dazzdrop when present and send-capable
        assert_eq!(
            select_preferred_protocol(&endpoints, &all_available),
            Some(ProtocolKind::Dazzdrop)
        );

        // Without dazzdrop endpoint, picks localsend > quick_share > airdrop
        let third_party_only = &endpoints[..3];
        assert_eq!(
            select_preferred_protocol(third_party_only, &all_available),
            Some(ProtocolKind::Localsend)
        );

        // If localsend is disabled and quick_share is receive_only, falls back to send-capable airdrop
        let partial_host = vec![
            adapter_state(
                ProtocolKind::Localsend,
                false,
                AdapterStatus::Disabled,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterDisabledByUser),
            ),
            adapter_state(
                ProtocolKind::QuickShare,
                true,
                AdapterStatus::Degraded,
                AdapterDirectionSupport::ReceiveOnly,
                None,
            ),
            adapter_state(
                ProtocolKind::Airdrop,
                true,
                AdapterStatus::Degraded,
                AdapterDirectionSupport::SendOnly,
                None,
            ),
        ];
        assert_eq!(
            select_preferred_protocol(third_party_only, &partial_host),
            Some(ProtocolKind::Airdrop)
        );
    }

    #[test]
    fn outgoing_route_and_adapter_config_validation() {
        let ls_state = adapter_state(
            ProtocolKind::Localsend,
            true,
            AdapterStatus::Available,
            AdapterDirectionSupport::SendAndReceive,
            None,
        );
        let peer_eps = vec![DeviceEndpoint {
            protocol: ProtocolKind::Localsend,
            protocol_peer_id: "ls-peer".into(),
            available_channels: vec![ChannelKind::LanDirect],
            address_hint: Some("192.168.1.50:53317".into()),
            verification_hint: None,
            last_seen_at: 100,
        }];
        let file_item = vec![sample_item(ItemKind::File, 512)];

        // Valid LAN route passes
        validate_outgoing_route(
            &peer_eps,
            &ls_state,
            Some(ChannelKind::LanDirect),
            &file_item,
        )
        .unwrap();

        // Relay requested on third-party protocol fails with ADAPTER_CAPABILITY_UNSUPPORTED
        assert_eq!(
            validate_outgoing_route(
                &peer_eps,
                &ls_state,
                Some(ChannelKind::EncryptedRelay),
                &file_item,
            )
            .unwrap_err()
            .code,
            ErrorCode::AdapterCapabilityUnsupported
        );

        // Missing peer endpoint returns ADAPTER_PROTOCOL_INCOMPATIBLE
        let od_state = adapter_state(
            ProtocolKind::Dazzdrop,
            true,
            AdapterStatus::Available,
            AdapterDirectionSupport::SendAndReceive,
            None,
        );
        assert_eq!(
            validate_outgoing_route(&peer_eps, &od_state, None, &file_item)
                .unwrap_err()
                .code,
            ErrorCode::AdapterProtocolIncompatible
        );

        // Config update invariants
        assert_eq!(
            validate_adapter_config_update(
                ProtocolKind::Dazzdrop,
                false,
                false,
                false,
                false,
                AdapterStatus::Available,
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            validate_adapter_config_update(
                ProtocolKind::Airdrop,
                true,
                false,
                false,
                false,
                AdapterStatus::Unsupported,
            )
            .unwrap_err()
            .code,
            ErrorCode::AdapterUnsupportedOnHost
        );
        assert_eq!(
            validate_adapter_config_update(
                ProtocolKind::QuickShare,
                true,
                true,
                false,
                true,
                AdapterStatus::Available,
            )
            .unwrap_err()
            .code,
            ErrorCode::AdapterCapabilityUnsupported
        );
        assert_eq!(
            validate_adapter_config_update(
                ProtocolKind::Localsend,
                true,
                true,
                false,
                false,
                AdapterStatus::Available,
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidArgument
        );
        validate_adapter_config_update(
            ProtocolKind::Localsend,
            true,
            true,
            false,
            true,
            AdapterStatus::Available,
        )
        .unwrap();
    }

    #[test]
    fn trust_record_last_lan_endpoints_dedups_and_caps_at_three() {
        let mut trust = TrustRecord {
            device_id: "dev-1".into(),
            display_name_snapshot: "Peer".into(),
            device_kind: DeviceKind::Desktop,
            pinned_public_key: Some("ed25519:pub".into()),
            key_fingerprint: Some("ABCD".into()),
            trust_level: TrustLevel::Trusted,
            paired_via: Some("qr_code".into()),
            paired_at: Some(1),
            created_at: 1,
            updated_at: 1,
            last_verified_at: Some(1),
            last_lan_endpoints: Vec::new(),
        };
        trust.record_lan_endpoint("192.168.1.10:49200");
        trust.record_lan_endpoint("192.168.1.11:49200");
        trust.record_lan_endpoint("192.168.1.12:49200");
        trust.record_lan_endpoint("192.168.1.13:49200");
        assert_eq!(
            trust.last_lan_endpoints,
            vec![
                "192.168.1.13:49200",
                "192.168.1.12:49200",
                "192.168.1.11:49200",
            ]
        );
        trust.record_lan_endpoint("192.168.1.11:49200");
        assert_eq!(
            trust.last_lan_endpoints,
            vec![
                "192.168.1.11:49200",
                "192.168.1.13:49200",
                "192.168.1.12:49200",
            ]
        );
    }

    #[test]
    fn auto_copy_clipboard_snapshot_enforces_all_six_conditions() {
        let mut settings = ReceiveSettings::with_defaults("/tmp/recv", 100);
        assert!(!settings.auto_copy_trusted_clipboard_snapshot);
        assert!(!settings.auto_save_media_to_gallery);

        let mut item = sample_item(ItemKind::Text, 12);
        item.is_clipboard_snapshot = true;

        // Default off -> false
        assert!(!settings.should_auto_copy_clipboard_snapshot(
            ProtocolKind::Dazzdrop,
            TrustLevel::Trusted,
            false,
            true,
            &item,
        ));

        settings.auto_copy_trusted_clipboard_snapshot = true;
        // All 6 conditions satisfied -> true
        assert!(settings.should_auto_copy_clipboard_snapshot(
            ProtocolKind::Dazzdrop,
            TrustLevel::Trusted,
            false,
            true,
            &item,
        ));
        // Third-party protocol -> false
        assert!(!settings.should_auto_copy_clipboard_snapshot(
            ProtocolKind::Localsend,
            TrustLevel::Trusted,
            false,
            true,
            &item,
        ));
        // Untrusted -> false
        assert!(!settings.should_auto_copy_clipboard_snapshot(
            ProtocolKind::Dazzdrop,
            TrustLevel::Untrusted,
            false,
            true,
            &item,
        ));
        // Key mismatch -> false
        assert!(!settings.should_auto_copy_clipboard_snapshot(
            ProtocolKind::Dazzdrop,
            TrustLevel::Trusted,
            true,
            true,
            &item,
        ));
        // Not auto-accepted -> false
        assert!(!settings.should_auto_copy_clipboard_snapshot(
            ProtocolKind::Dazzdrop,
            TrustLevel::Trusted,
            false,
            false,
            &item,
        ));
        // File item -> false
        let mut file_item = sample_item(ItemKind::File, 12);
        file_item.is_clipboard_snapshot = true;
        assert!(!settings.should_auto_copy_clipboard_snapshot(
            ProtocolKind::Dazzdrop,
            TrustLevel::Trusted,
            false,
            true,
            &file_item,
        ));
        // Not a clipboard snapshot -> false
        item.is_clipboard_snapshot = false;
        assert!(!settings.should_auto_copy_clipboard_snapshot(
            ProtocolKind::Dazzdrop,
            TrustLevel::Trusted,
            false,
            true,
            &item,
        ));
    }

    #[test]
    fn batch_thumbnail_sanitization_enforces_mime_item_and_batch_limits() {
        let valid_12k = "AAAA".repeat(4000); // 12,000 bytes
        let oversized_20k = "AAAA".repeat(7000); // 21,000 bytes (> 16 KiB)

        let mut slots: Vec<Option<ItemThumbnail>> = vec![
            // Invalid MIME -> dropped
            Some(ItemThumbnail {
                mime_type: "image/svg+xml".into(),
                data_base64: "AAAA".into(),
            }),
            // Oversized (> 16 KiB) -> dropped
            Some(ItemThumbnail {
                mime_type: "image/png".into(),
                data_base64: oversized_20k,
            }),
        ];
        // Add 12 valid 12 KiB thumbnails -> only first 10 fit in 128 KiB batch budget (120 KiB <= 128 KiB).
        for _ in 0..12 {
            slots.push(Some(ItemThumbnail {
                mime_type: "image/jpeg".into(),
                data_base64: valid_12k.clone(),
            }));
        }

        sanitize_batch_thumbnails(slots.iter_mut());
        assert!(slots[0].is_none());
        assert!(slots[1].is_none());
        let kept = slots[2..].iter().filter(|s| s.is_some()).count();
        assert_eq!(kept, 10);
    }
}
