//! Pluggable Quick Share LAN interoperability adapter (`ProtocolKind::QuickShare`,
//! `specs/adapters.md` §5.2).
//!
//! Provides both the host-adaptive [`QuickShareAdapter`] capability descriptor and
//! the full pure-Rust Quick Share / Nearby Connections LAN wire stack:
//! - [`proto`]: Protobuf wire schemas (UKEY2, D2D SecureMessage, Nearby Connections, Quick Share V1Frame) and 4-byte length-prefixed framing
//! - [`ukey2`]: Real UKEY2 P-256 ECDH + SHA-512 commitment + HKDF-SHA256 handshake and 4-digit PIN derivation
//! - [`d2d`]: `D2DConnectionContextV1` AES-256-CBC + HMAC-SHA256 channel with strict monotonic sequence enforcement
//! - [`discovery`]: `_FC9F5ED42C8A._tcp.local.` mDNS discovery and TXT `n` record encoder/decoder
//! - [`server`]: Pure-Tokio Quick Share TCP server with streaming [`QuickSharePayloadSink`]
//! - [`client`]: Pure-Tokio Quick Share TCP client with endpoint probing, streaming transfers, and cancellation

pub mod client;
pub mod d2d;
pub mod discovery;
pub mod proto;
pub mod server;
pub mod ukey2;

pub use client::{
    QuickShareClient, QuickShareOutgoingItem, QuickShareOutgoingSource, QuickShareProgress,
};
pub use d2d::{D2DChannel, D2DDecoder, D2DEncoder, D2DRole};
pub use discovery::{
    decode_endpoint_info, decode_endpoint_name, decode_txt_endpoint_info, encode_endpoint_info,
    encode_endpoint_name, encode_txt_endpoint_info, generate_endpoint_id, QuickShareDiscoveryEvent,
    QuickShareMdnsDiscovery, QuickSharePeer, QUICK_SHARE_ENDPOINT_ID_LEN, QUICK_SHARE_MDNS_SERVICE,
    QUICK_SHARE_SERVICE_ID,
};
pub use proto::{
    decode_proto, encode_proto, file_type_from_mime, map_error_code_to_sharing_status,
    map_sharing_response_status, offline_bytes_payload, offline_v1, read_length_prefixed,
    wrap_sharing_frame, write_length_prefixed, CancelFrame, CipherCommitment,
    ConnectionRequestFrame, ConnectionResponseFrame, DeviceToDeviceMessage, DisconnectionFrame,
    EcP256PublicKey, EncScheme, FileMetadata, FileMetadataType, GenericPublicKey, Header,
    HeaderAndBody, IntroductionFrame, KeepAliveFrame, NearbyConnectionResponseStatus, OfflineFrame,
    OfflineFrameVersion, OsInfo, OsType, PacketType, PairedKeyEncryptionFrame,
    PairedKeyResultFrame, PairedKeyResultStatus, PayloadChunk, PayloadControlEvent,
    PayloadControlMessage, PayloadHeader, PayloadTransferFrame, PayloadType, PublicKeyType,
    SecureMessage, SharingConnectionResponseFrame, SharingConnectionResponseStatus, SharingFrame,
    SharingFrameVersion, SharingV1Frame, SharingV1FrameType, SigScheme, TextMetadata,
    TextMetadataType, Ukey2Alert, Ukey2AlertType, Ukey2ClientFinished, Ukey2ClientInit,
    Ukey2HandshakeCipher, Ukey2Message, Ukey2MessageType, Ukey2ServerInit, V1Frame, V1FrameType,
    MAX_QS_FRAME_BYTES, MAX_QS_MANIFEST_ITEMS, PAYLOAD_CHUNK_FLAG_LAST_CHUNK,
    UKEY2_NEXT_PROTOCOL_AES_256_CBC_HMAC_SHA256, UKEY2_VERSION,
};
pub use server::{
    QuickShareAcceptDecision, QuickShareIncomingOffer, QuickShareLocalInfo, QuickShareOfferItem,
    QuickSharePayloadSink, QuickShareServer, QuickShareServerHandler, DEFAULT_QS_HANDSHAKE_TIMEOUT,
    DEFAULT_QS_IO_TIMEOUT,
};
pub use ukey2::{derive_pin_code, ukey2_handshake_initiator, ukey2_handshake_responder};

use omnidrop_core::{
    AdapterDirectionSupport, AdapterStatus, ErrorCode, ProtocolAdapter,
    ProtocolAdapterCapabilities, ProtocolAdapterState, ProtocolKind,
};

/// Quick Share BLE + Wi-Fi Direct / LAN interoperability adapter.
#[derive(Debug, Clone)]
pub struct QuickShareAdapter {
    enabled: bool,
    host_supported: bool,
    bluetooth_ready: bool,
    wifi_direct_ready: bool,
}

impl QuickShareAdapter {
    /// Creates a [`QuickShareAdapter`] with ready proximity radios.
    pub fn new(enabled: bool) -> Self {
        Self::with_host_capabilities(enabled, true, true, true)
    }

    /// Creates a [`QuickShareAdapter`] reflecting explicit host hardware readiness.
    pub fn with_host_capabilities(
        enabled: bool,
        host_supported: bool,
        bluetooth_ready: bool,
        wifi_direct_ready: bool,
    ) -> Self {
        Self {
            enabled: enabled && host_supported,
            host_supported,
            bluetooth_ready,
            wifi_direct_ready,
        }
    }

    /// Creates a [`QuickShareAdapter`] reflecting explicit host hardware readiness
    /// (alias for [`Self::with_host_capabilities`]).
    pub fn with_state(
        enabled: bool,
        host_supported: bool,
        bluetooth_ready: bool,
        wifi_direct_ready: bool,
    ) -> Self {
        Self::with_host_capabilities(enabled, host_supported, bluetooth_ready, wifi_direct_ready)
    }

    /// Updates user-configured enabled state (callers must pre-validate host support).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled && self.host_supported;
    }

    /// Reports host hardware support status independent of the user toggle.
    pub const fn host_status(&self) -> AdapterStatus {
        if !self.host_supported {
            AdapterStatus::Unsupported
        } else if !self.bluetooth_ready || !self.wifi_direct_ready {
            AdapterStatus::Degraded
        } else {
            AdapterStatus::Available
        }
    }
}

impl Default for QuickShareAdapter {
    fn default() -> Self {
        Self::new(true)
    }
}

impl ProtocolAdapter for QuickShareAdapter {
    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::QuickShare
    }

    fn state(&self) -> ProtocolAdapterState {
        let (status, direction_support, status_reason_code) = if !self.host_supported {
            (
                AdapterStatus::Unsupported,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterUnsupportedOnHost),
            )
        } else if !self.enabled {
            (
                AdapterStatus::Disabled,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterDisabledByUser),
            )
        } else if !self.bluetooth_ready {
            (
                AdapterStatus::Degraded,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterBluetoothRequired),
            )
        } else if !self.wifi_direct_ready {
            (
                AdapterStatus::Degraded,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterWifiDirectUnavailable),
            )
        } else {
            (
                AdapterStatus::Available,
                AdapterDirectionSupport::SendAndReceive,
                None,
            )
        };

        ProtocolAdapterState {
            protocol: ProtocolKind::QuickShare,
            enabled: self.enabled,
            status,
            direction_support,
            status_reason_code,
            capabilities: ProtocolAdapterCapabilities::for_protocol(ProtocolKind::QuickShare),
        }
    }
}
