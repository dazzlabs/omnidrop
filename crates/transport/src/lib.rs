//! DazzDrop transport crate: channel traits, mDNS/relay configuration,
//! strictly local-only IPC abstractions, and `WebSession` host contracts
//! (`specs/transport.md`, `specs/protocol.md` §6.6).

pub mod channel;
pub mod ipc;
pub mod ipc_local;
pub mod lan;
pub mod mdns;
pub mod web;
pub mod web_local;

pub use channel::{
    ChannelTransport, RelayConfig, DEFAULT_RELAY_HOST, DEFAULT_RELAY_IDLE_TIMEOUT_SECONDS,
    DEFAULT_RELAY_ROOM_TTL_SECONDS, MDNS_SERVICE_TYPE,
};
pub use ipc::{
    constant_time_eq, read_ipc_frame, validate_local_ipc_endpoint, write_ipc_frame, IpcAuthHeader,
    IpcWireMessage, LocalIpcClient, LocalIpcDescriptor, LocalIpcHandler, LocalIpcServer,
    MAX_IPC_FRAME_BYTES,
};
pub use ipc_local::{probe_local_ipc, LocalIpcTransportClient, LocalIpcTransportServer};
pub use lan::{
    connect_lan_peer, detect_preferred_lan_ipv4, expand_last_octet_host, probe_lan_peer,
    receive_incoming_bytes, receive_incoming_file, receive_incoming_file_with_resume,
    stream_outgoing_bytes, stream_outgoing_file, stream_outgoing_file_from_offset,
    DazzDropLanServer, EncryptedPeerReader, EncryptedPeerStream, EncryptedPeerWriter,
    LocalLanPeerInfo, PeerIdentityInfo, TransferProgressTick, DEFAULT_DAZZDROP_LAN_PORT,
    DEFAULT_LAN_HANDSHAKE_TIMEOUT,
};
pub use mdns::{
    create_mdns_service_daemon, detect_mdns_advertise_addrs, is_loopback_link_local_v6,
    is_preferred_lan_ipv4, normalize_discovered_lan_addresses, sort_lan_addresses,
    DiscoveredLanPeer, LanAdvertiseInfo, MdnsDiscoveryEvent, MdnsLanDiscovery,
};
pub use web::{
    compute_web_guest_proof, resolve_web_session_channel, verify_web_guest_proof, WebSessionHost,
    WEB_GUEST_PROOF_DOMAIN,
};
pub use web_local::{
    map_core_error_to_http_status, render_web_guest_html, WebDownloadSource,
    WebGuestDownloadPayload, WebGuestEvent, WebGuestJoinRequest, WebGuestJoinResponse,
    WebGuestOfferItem, WebGuestOfferRequest, WebGuestSessionMeta, WebGuestTransferItemView,
    WebGuestTransferSummary, WebGuestZipDownloadPayload, WebGuestZipEntry, WebLocalHandler,
    WebLocalServer, WebUploadBody,
};

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use dazzdrop_core::{ChannelKind, ErrorCode, RuntimeOwnerKind};

    use super::*;

    #[test]
    fn relay_constants_and_config_validation() {
        assert_eq!(DEFAULT_RELAY_HOST, "dazzdrop.dazzlabs.io");
        assert_eq!(MDNS_SERVICE_TYPE, "_dazzdrop._tcp.local.");

        let default_cfg = RelayConfig::default();
        assert!(default_cfg.enabled);
        assert_eq!(default_cfg.endpoint, "dazzdrop.dazzlabs.io");
        assert!(default_cfg.validate_for_use().is_ok());

        let disabled = RelayConfig::with_endpoint(DEFAULT_RELAY_HOST, false);
        assert_eq!(
            disabled.validate_for_use().unwrap_err().code,
            ErrorCode::RelayDisabledByPolicy
        );

        let blank_host = RelayConfig::with_endpoint("   ", true);
        assert_eq!(
            blank_host.validate_for_use().unwrap_err().code,
            ErrorCode::InvalidArgument
        );
    }

    #[test]
    fn local_ipc_descriptor_rejects_tcp_and_accepts_unix_or_named_pipe() {
        let unix_desc = LocalIpcDescriptor {
            endpoint: "/tmp/dazzdrop/ipc.sock".into(),
            token_path: PathBuf::from("/tmp/dazzdrop/ipc.token"),
            epoch: 1,
            owner_kind: RuntimeOwnerKind::Daemon,
            pid: 4242,
        };
        assert!(unix_desc.validate_local_only().is_ok());

        let pipe_desc = LocalIpcDescriptor {
            endpoint: r"\\.\pipe\dazzdrop-user".into(),
            token_path: PathBuf::from(r"C:\Users\alice\AppData\Local\DazzDrop\ipc.token"),
            epoch: 1,
            owner_kind: RuntimeOwnerKind::Desktop,
            pid: 4242,
        };
        assert!(pipe_desc.validate_local_only().is_ok());

        for bad in [
            "tcp://127.0.0.1:9000",
            "udp://127.0.0.1:9000",
            "http://127.0.0.1:8080",
            "ws://127.0.0.1:8080",
            "127.0.0.1:9000",
            "localhost:9000",
            "[::1]:9000",
            "relative/ipc.sock",
            "",
        ] {
            assert_eq!(
                validate_local_ipc_endpoint(bad).unwrap_err().code,
                ErrorCode::InvalidArgument,
                "expected local-only validation to reject '{bad}'"
            );
        }
    }

    #[test]
    fn ipc_auth_header_verifies_epoch_and_token_and_redacts_debug() {
        let auth = IpcAuthHeader::new(5, "ephemeral-high-entropy-secret");
        let debug_str = format!("{auth:?}");
        assert!(!debug_str.contains("ephemeral-high-entropy-secret"));
        assert!(debug_str.contains("[REDACTED]"));

        assert!(auth.verify(5, "ephemeral-high-entropy-secret").is_ok());
        assert_eq!(
            auth.verify(6, "ephemeral-high-entropy-secret")
                .unwrap_err()
                .code,
            ErrorCode::StaleOperationRejected
        );
        assert_eq!(
            auth.verify(5, "wrong-secret").unwrap_err().code,
            ErrorCode::AuthHandshakeFailed
        );
    }

    #[test]
    fn web_session_channel_selection_enforces_policy_boundaries() {
        assert_eq!(
            resolve_web_session_channel(None, false, true)
                .unwrap_err()
                .code,
            ErrorCode::TransferRejectedByPolicy
        );
        assert_eq!(
            resolve_web_session_channel(Some(ChannelKind::WebRelay), true, false)
                .unwrap_err()
                .code,
            ErrorCode::RelayDisabledByPolicy
        );
        assert_eq!(
            resolve_web_session_channel(Some(ChannelKind::LanDirect), true, true)
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            resolve_web_session_channel(None, true, false).unwrap(),
            ChannelKind::WebLocal
        );
        assert_eq!(
            resolve_web_session_channel(Some(ChannelKind::WebLocal), true, true).unwrap(),
            ChannelKind::WebLocal
        );
        assert_eq!(
            resolve_web_session_channel(None, true, true).unwrap(),
            ChannelKind::WebRelay
        );
    }

    #[tokio::test]
    async fn local_ipc_and_channel_traits_work_under_tokio_runtime() {
        use async_trait::async_trait;
        use dazzdrop_core::CoreResult;
        use dazzdrop_protocol::{ControlMethod, ControlRequest, ControlResponse};
        use serde_json::json;

        struct StubChannel;

        #[async_trait]
        impl ChannelTransport for StubChannel {
            fn channel_kind(&self) -> ChannelKind {
                ChannelKind::LanDirect
            }

            async fn is_available(&self) -> bool {
                true
            }

            async fn probe(&self, _address_hint: &str) -> CoreResult<()> {
                Ok(())
            }
        }

        struct StubIpcServer {
            descriptor: LocalIpcDescriptor,
            expected_token: String,
        }

        #[async_trait]
        impl LocalIpcServer for StubIpcServer {
            fn descriptor(&self) -> &LocalIpcDescriptor {
                &self.descriptor
            }

            async fn start(&self) -> CoreResult<()> {
                self.descriptor.validate_local_only()
            }

            async fn stop(&self) -> CoreResult<()> {
                Ok(())
            }

            async fn handle_request(
                &self,
                auth: &IpcAuthHeader,
                request: ControlRequest,
            ) -> CoreResult<ControlResponse> {
                auth.verify(self.descriptor.epoch, &self.expected_token)?;
                Ok(ControlResponse::ok(
                    request.request_id,
                    json!({ "method": request.method }),
                ))
            }
        }

        let channel = StubChannel;
        assert!(channel.is_available().await);
        assert!(channel.capabilities().e2e_encrypted);
        channel.probe("127.0.0.1:43210").await.unwrap();

        let server = StubIpcServer {
            descriptor: LocalIpcDescriptor {
                endpoint: "/tmp/dazzdrop-test.sock".into(),
                token_path: PathBuf::from("/tmp/dazzdrop-test.token"),
                epoch: 3,
                owner_kind: RuntimeOwnerKind::Daemon,
                pid: 1234,
            },
            expected_token: "epoch-3-token".into(),
        };
        server.start().await.unwrap();

        let req = ControlRequest::new("req-1", ControlMethod::RuntimeInfo, None);
        let resp = server
            .handle_request(&IpcAuthHeader::new(3, "epoch-3-token"), req)
            .await
            .unwrap();
        assert!(resp.ok);
        server.stop().await.unwrap();
    }
}
