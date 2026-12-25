//! DazzDrop protocol adapters crate: concrete host-adaptive adapters for
//! `dazzdrop`, `localsend`, `quick_share`, and `airdrop`, the `AdapterRegistry`,
//! and deterministic anti-spoofing device deduplication (`specs/adapters.md`).

pub mod airdrop;
pub mod dazzdrop;
pub mod localsend;
pub mod quick_share;
pub mod registry;

pub use airdrop::AirDropAdapter;
pub use dazzdrop::DazzdropAdapter;
pub use localsend::LocalSendAdapter;
pub use quick_share::QuickShareAdapter;
pub use registry::{
    deduplicate_devices, prune_endpoint, AdapterRegistry, CorrelationSignal, DiscoveredEndpoint,
};

#[cfg(test)]
mod tests {
    use dazzdrop_core::{
        AdapterDirectionSupport, AdapterStatus, ChannelKind, DeviceEndpoint, DeviceKind, ErrorCode,
        ProtocolAdapter, ProtocolAdapterCapabilities, ProtocolKind, TrustLevel,
    };

    use super::*;

    #[test]
    fn all_four_adapters_expose_spec_capabilities_and_host_states() {
        let od = DazzdropAdapter::new();
        assert_eq!(od.protocol(), ProtocolKind::Dazzdrop);
        assert_eq!(
            od.capabilities(),
            ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Dazzdrop)
        );
        assert_eq!(od.state().status, AdapterStatus::Available);
        assert_eq!(od.mdns_service_type(), "_dazzdrop._tcp.local.");
        assert_eq!(od.default_relay_host(), "dazzdrop.dazzlabs.io");

        let ls = LocalSendAdapter::new(true);
        assert_eq!(ls.protocol(), ProtocolKind::Localsend);
        assert_eq!(
            ls.capabilities(),
            ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Localsend)
        );
        assert!(ls.capabilities().supports_pin_verification);

        let qs_no_bt = QuickShareAdapter::with_host_capabilities(true, true, false, true);
        assert_eq!(qs_no_bt.protocol(), ProtocolKind::QuickShare);
        assert_eq!(qs_no_bt.state().status, AdapterStatus::Degraded);
        assert_eq!(
            qs_no_bt.state().status_reason_code,
            Some(ErrorCode::AdapterBluetoothRequired)
        );

        let ad_unsup = AirDropAdapter::with_host_capabilities(
            true,
            false,
            true,
            AdapterDirectionSupport::None,
        );
        assert_eq!(ad_unsup.protocol(), ProtocolKind::Airdrop);
        assert_eq!(ad_unsup.state().status, AdapterStatus::Unsupported);
        assert!(!ad_unsup.state().enabled);
        assert_eq!(
            ad_unsup.state().status_reason_code,
            Some(ErrorCode::AdapterUnsupportedOnHost)
        );
    }

    #[test]
    fn registry_forbids_disabling_dazzdrop_and_enabling_unsupported_adapter() {
        let mut registry = AdapterRegistry::with_adapters(
            DazzdropAdapter::new(),
            QuickShareAdapter::new(true),
            AirDropAdapter::with_host_capabilities(
                false,
                false,
                false,
                AdapterDirectionSupport::None,
            ),
            LocalSendAdapter::new(true),
        );

        assert_eq!(registry.list_states().len(), 4);

        // Native dazzdrop can never be disabled.
        let err = registry
            .set_enabled(ProtocolKind::Dazzdrop, false)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgument);
        assert!(registry.get(ProtocolKind::Dazzdrop).state().enabled);

        // Third-party supported adapter toggles cleanly.
        let ls_disabled = registry
            .set_enabled(ProtocolKind::Localsend, false)
            .unwrap();
        assert!(!ls_disabled.enabled);
        assert_eq!(ls_disabled.status, AdapterStatus::Disabled);
        assert_eq!(
            ls_disabled.status_reason_code,
            Some(ErrorCode::AdapterDisabledByUser)
        );

        let ls_enabled = registry.set_enabled(ProtocolKind::Localsend, true).unwrap();
        assert!(ls_enabled.enabled);
        assert_eq!(ls_enabled.status, AdapterStatus::Available);

        // Unsupported adapter cannot be enabled.
        let unsup_err = registry
            .set_enabled(ProtocolKind::Airdrop, true)
            .unwrap_err();
        assert_eq!(unsup_err.code, ErrorCode::AdapterUnsupportedOnHost);
    }

    #[test]
    fn deduplication_forbids_display_name_only_merge_against_spoofing() {
        let registry = AdapterRegistry::new();
        let states = registry.list_states();

        let trusted_dazzdrop = DiscoveredEndpoint {
            display_name: "Alice's MacBook".into(),
            device_kind: DeviceKind::Desktop,
            endpoint: DeviceEndpoint {
                protocol: ProtocolKind::Dazzdrop,
                protocol_peer_id: "dev-alice".into(),
                available_channels: vec![ChannelKind::LanDirect, ChannelKind::EncryptedRelay],
                address_hint: Some("192.168.1.10:43210".into()),
                verification_hint: Some("AAAA-1111".into()),
                last_seen_at: 1000,
            },
            correlation: None,
            public_key: Some("ed25519:alice".into()),
            key_fingerprint: Some("AAAA-1111".into()),
            trust_level: TrustLevel::Trusted,
            key_mismatch: false,
        };

        // Attacker broadcasts the exact same display_name + device_kind via LocalSend,
        // without any deterministic correlation signal.
        let spoofed_localsend = DiscoveredEndpoint {
            display_name: "Alice's MacBook".into(),
            device_kind: DeviceKind::Desktop,
            endpoint: DeviceEndpoint {
                protocol: ProtocolKind::Localsend,
                protocol_peer_id: "ls-attacker".into(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: Some("192.168.1.99:53317".into()),
                verification_hint: Some("CERT-EVIL".into()),
                last_seen_at: 1005,
            },
            correlation: None,
            // Even if caller mistakenly passed trust metadata on a third-party observation,
            // deduplicate_devices MUST strip it.
            public_key: Some("fake-key".into()),
            key_fingerprint: Some("FAKE".into()),
            trust_level: TrustLevel::Trusted,
            key_mismatch: true,
        };

        let devices = deduplicate_devices(&[trusted_dazzdrop, spoofed_localsend], &states);
        assert_eq!(
            devices.len(),
            2,
            "identical display_name without deterministic signal must NEVER merge"
        );

        let od_dev = devices.iter().find(|d| d.device_id == "dev-alice").unwrap();
        assert_eq!(od_dev.preferred_protocol, ProtocolKind::Dazzdrop);
        assert_eq!(od_dev.trust_level, TrustLevel::Trusted);
        assert_eq!(od_dev.endpoints.len(), 1);

        let ls_dev = devices
            .iter()
            .find(|d| d.device_id == "localsend:ls-attacker")
            .unwrap();
        assert_eq!(ls_dev.preferred_protocol, ProtocolKind::Localsend);
        assert_eq!(ls_dev.public_key, None);
        assert_eq!(ls_dev.key_fingerprint, None);
        assert_eq!(ls_dev.trust_level, TrustLevel::Untrusted);
        assert!(!ls_dev.key_mismatch);
    }

    #[test]
    fn deterministic_merge_and_dazzdrop_drop_clears_trust_and_key_metadata() {
        let registry = AdapterRegistry::new();
        let states = registry.list_states();
        let signal = CorrelationSignal::LocalUnicastIp("192.168.1.42".into());

        let od_obs = DiscoveredEndpoint {
            display_name: "Bob's Pixel".into(),
            device_kind: DeviceKind::Mobile,
            endpoint: DeviceEndpoint {
                protocol: ProtocolKind::Dazzdrop,
                protocol_peer_id: "dev-bob".into(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: Some("192.168.1.42:43210".into()),
                verification_hint: Some("BBBB-2222".into()),
                last_seen_at: 2000,
            },
            correlation: Some(signal.clone()),
            public_key: Some("ed25519:bob".into()),
            key_fingerprint: Some("BBBB-2222".into()),
            trust_level: TrustLevel::Trusted,
            key_mismatch: true,
        };

        let ls_obs = DiscoveredEndpoint {
            display_name: "Bob's Pixel".into(),
            device_kind: DeviceKind::Mobile,
            endpoint: DeviceEndpoint {
                protocol: ProtocolKind::Localsend,
                protocol_peer_id: "ls-bob".into(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: Some("192.168.1.42:53317".into()),
                verification_hint: Some("TLS-BOB".into()),
                last_seen_at: 2010,
            },
            correlation: Some(signal),
            public_key: None,
            key_fingerprint: None,
            trust_level: TrustLevel::Untrusted,
            key_mismatch: false,
        };

        let devices = deduplicate_devices(&[od_obs, ls_obs], &states);
        assert_eq!(devices.len(), 1);
        let merged = &devices[0];
        assert_eq!(merged.device_id, "dev-bob");
        assert_eq!(merged.preferred_protocol, ProtocolKind::Dazzdrop);
        assert_eq!(
            merged.supported_protocols,
            vec![ProtocolKind::Dazzdrop, ProtocolKind::Localsend]
        );
        assert_eq!(merged.public_key.as_deref(), Some("ed25519:bob"));
        assert_eq!(merged.key_fingerprint.as_deref(), Some("BBBB-2222"));
        assert_eq!(merged.trust_level, TrustLevel::Trusted);
        assert!(merged.key_mismatch);

        // When the dazzdrop endpoint drops, all dazzdrop identity/trust metadata MUST be wiped!
        let after_drop =
            prune_endpoint(merged, ProtocolKind::Dazzdrop, "dev-bob", &states).unwrap();
        assert_eq!(after_drop.device_id, "localsend:ls-bob");
        assert_eq!(after_drop.preferred_protocol, ProtocolKind::Localsend);
        assert_eq!(
            after_drop.supported_protocols,
            vec![ProtocolKind::Localsend]
        );
        assert_eq!(after_drop.public_key, None);
        assert_eq!(after_drop.key_fingerprint, None);
        assert_eq!(after_drop.trust_level, TrustLevel::Untrusted);
        assert!(!after_drop.key_mismatch);

        // Dropping the last remaining endpoint returns None (triggers device.lost).
        assert_eq!(
            prune_endpoint(&after_drop, ProtocolKind::Localsend, "ls-bob", &states),
            None
        );
    }

    #[test]
    fn distinct_dazzdrop_peers_sharing_local_ip_never_merge() {
        let registry = AdapterRegistry::new();
        let states = registry.list_states();
        let mobile_obs = DiscoveredEndpoint {
            display_name: "DazzDrop Device".into(),
            device_kind: DeviceKind::Mobile,
            endpoint: DeviceEndpoint {
                protocol: ProtocolKind::Dazzdrop,
                protocol_peer_id: "dev-mobile-sim".into(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: Some("192.168.3.195:54540".into()),
                verification_hint: Some("1111-2222".into()),
                last_seen_at: 100,
            },
            correlation: Some(CorrelationSignal::LocalUnicastIp("192.168.3.195".into())),
            public_key: None,
            key_fingerprint: Some("1111-2222".into()),
            trust_level: TrustLevel::Untrusted,
            key_mismatch: false,
        };
        let cli_obs = DiscoveredEndpoint {
            display_name: "DazzDrop Device".into(),
            device_kind: DeviceKind::Desktop,
            endpoint: DeviceEndpoint {
                protocol: ProtocolKind::Dazzdrop,
                protocol_peer_id: "dev-cli-peer".into(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: Some("192.168.3.195:54545".into()),
                verification_hint: Some("3333-4444".into()),
                last_seen_at: 200,
            },
            correlation: Some(CorrelationSignal::LocalUnicastIp("192.168.3.195".into())),
            public_key: None,
            key_fingerprint: Some("3333-4444".into()),
            trust_level: TrustLevel::Untrusted,
            key_mismatch: false,
        };
        let ls_obs = DiscoveredEndpoint {
            display_name: "LocalSend".into(),
            device_kind: DeviceKind::Desktop,
            endpoint: DeviceEndpoint {
                protocol: ProtocolKind::Localsend,
                protocol_peer_id: "ls-fp-1".into(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: Some("https://192.168.3.195:53317".into()),
                verification_hint: Some("TLS-LS".into()),
                last_seen_at: 150,
            },
            correlation: Some(CorrelationSignal::LocalUnicastIp("192.168.3.195".into())),
            public_key: None,
            key_fingerprint: None,
            trust_level: TrustLevel::Untrusted,
            key_mismatch: false,
        };

        let devices = deduplicate_devices(&[mobile_obs, cli_obs, ls_obs], &states);
        assert_eq!(devices.len(), 3);
        let mobile = devices
            .iter()
            .find(|d| d.device_id == "dev-mobile-sim")
            .expect("mobile card");
        let cli = devices
            .iter()
            .find(|d| d.device_id == "dev-cli-peer")
            .expect("cli card");
        assert_eq!(
            mobile.endpoints[0].address_hint.as_deref(),
            Some("192.168.3.195:54540")
        );
        assert_eq!(
            cli.endpoints[0].address_hint.as_deref(),
            Some("192.168.3.195:54545")
        );
        assert!(devices.iter().any(|d| d.device_id == "localsend:ls-fp-1"));
    }
}
