//! Pluggable LocalSend v2 interoperability adapter (`ProtocolKind::Localsend`,
//! `specs/adapters.md` §5.1).
//!
//! Provides both the host-adaptive [`LocalSendAdapter`] capability descriptor and
//! the full LocalSend v2.1 wire interoperability stack:
//! - [`protocol`]: Wire DTOs, endpoint parsing, path validation, and [`to_device_endpoint`]
//! - [`tls`]: Ephemeral self-signed X.509 certificate identity and SHA-256 fingerprint verification
//! - [`http`]: Lightweight pure-Tokio HTTP/1.1 framing and streaming [`LocalSendBodyStream`]
//! - [`discovery`]: UDP multicast discovery (`224.0.0.167:53317`)
//! - [`server`]: LocalSend v2 HTTP/HTTPS server handling all 5 canonical endpoints
//! - [`client`]: LocalSend v2 HTTP/HTTPS client with streaming uploads and cancellation

pub mod client;
pub mod discovery;
pub mod http;
pub mod protocol;
pub mod server;
pub mod tls;

pub use client::{LocalSendClient, LocalSendClientConfig};
pub use discovery::{
    parse_announcement_datagram, LocalSendDiscoveryEvent, LocalSendMulticastConfig,
    LocalSendMulticastDiscovery, DEFAULT_ANNOUNCE_INTERVAL,
};
pub use http::LocalSendBodyStream;
pub use protocol::{
    map_device_type_to_kind, map_kind_to_device_type, normalize_fingerprint, to_device_endpoint,
    to_discovered_endpoint, validate_prepare_upload_request, LocalSendAnnouncement,
    LocalSendEndpoint, LocalSendFileDto, LocalSendFileMetadata, LocalSendInfoDto, LocalSendPeer,
    PrepareUploadRequest, PrepareUploadResponse, LOCALSEND_DEFAULT_PORT,
    LOCALSEND_MAX_JSON_BODY_BYTES, LOCALSEND_MAX_MANIFEST_ITEMS, LOCALSEND_MULTICAST_ADDR,
    LOCALSEND_MULTICAST_PORT, LOCALSEND_PROTOCOL_VERSION,
};
pub use server::{
    map_error_code_to_http_status, LocalSendServer, LocalSendServerConfig, LocalSendServerHandler,
    DEFAULT_SERVER_REQUEST_TIMEOUT,
};
pub use tls::LocalSendTlsIdentity;

use omnidrop_core::{
    AdapterDirectionSupport, AdapterStatus, ErrorCode, ProtocolAdapter,
    ProtocolAdapterCapabilities, ProtocolAdapterState, ProtocolKind,
};

/// LocalSend v2 LAN interoperability adapter.
#[derive(Debug, Clone)]
pub struct LocalSendAdapter {
    enabled: bool,
    lan_available: bool,
}

impl LocalSendAdapter {
    /// Creates a [`LocalSendAdapter`] with `enabled` toggle and healthy LAN state.
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            lan_available: true,
        }
    }

    /// Creates a [`LocalSendAdapter`] reflecting explicit host LAN availability.
    pub fn with_lan_availability(enabled: bool, lan_available: bool) -> Self {
        Self {
            enabled,
            lan_available,
        }
    }

    /// Updates user-configured enabled state.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Reports the underlying host support status independent of user toggle.
    pub const fn host_status(&self) -> AdapterStatus {
        if self.lan_available {
            AdapterStatus::Available
        } else {
            AdapterStatus::Degraded
        }
    }
}

impl Default for LocalSendAdapter {
    fn default() -> Self {
        Self::new(true)
    }
}

impl ProtocolAdapter for LocalSendAdapter {
    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Localsend
    }

    fn state(&self) -> ProtocolAdapterState {
        let (status, direction_support, status_reason_code) = if !self.enabled {
            (
                AdapterStatus::Disabled,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterDisabledByUser),
            )
        } else if !self.lan_available {
            (
                AdapterStatus::Degraded,
                AdapterDirectionSupport::None,
                Some(ErrorCode::DiscoveryUnavailable),
            )
        } else {
            (
                AdapterStatus::Available,
                AdapterDirectionSupport::SendAndReceive,
                None,
            )
        };

        ProtocolAdapterState {
            protocol: ProtocolKind::Localsend,
            enabled: self.enabled,
            status,
            direction_support,
            status_reason_code,
            capabilities: ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Localsend),
        }
    }
}
