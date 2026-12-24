//! Canonical domain entities and value objects defined in `specs/core.md`,
//! `specs/adapters.md`, and `specs/transport.md`.

use serde::{Deserialize, Serialize};

use crate::enums::{
    AdapterDirectionSupport, AdapterStatus, AutoAcceptPolicy, ChannelKind, ConflictPolicy,
    ConflictResolution, DeviceKind, ItemKind, ProtocolKind, RuntimeOwnerKind, TransferDirection,
    TransferState, TrustLevel, WebSessionMode, WebSessionState,
};
use crate::error::ErrorCode;

/// UTC Unix timestamp in milliseconds.
pub type TimestampMs = u64;

/// Canonical default zero-knowledge live relay endpoint.
pub const DEFAULT_RELAY_ENDPOINT: &str = "omnidrop.dazzlabs.io";

/// Default timeout in seconds for waiting on a transfer offer decision.
pub const DEFAULT_OFFER_TIMEOUT_SECONDS: u32 = 60;

/// Default maximum number of retained terminal transfers in local history.
pub const DEFAULT_KEEP_HISTORY_LIMIT: u32 = 200;

/// Maximum number of recently reachable LAN `ip:port` endpoints retained per `TrustRecord`.
pub const MAX_TRUST_LAST_LAN_ENDPOINTS: usize = 3;

/// Hard per-item byte limit (16 KiB) for optional incoming offer thumbnails (`omnidrop` only).
pub const MAX_ITEM_THUMBNAIL_BYTES: usize = 16 * 1024;

/// Hard per-batch total byte limit (128 KiB) for optional incoming offer thumbnails (`omnidrop` only).
pub const MAX_BATCH_THUMBNAIL_BYTES: usize = 128 * 1024;

/// Volatile metadata describing the active single-instance local runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInstanceInfo {
    pub epoch: String,
    pub owner_kind: RuntimeOwnerKind,
    pub pid: u32,
    pub started_at: TimestampMs,
    pub attached_clients: u32,
    pub ipc_endpoint: String,
}

/// Singleton persistent identity of the local device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalIdentity {
    pub device_id: String,
    pub display_name: String,
    pub device_kind: DeviceKind,
    pub public_key: String,
    pub key_fingerprint: String,
    pub private_key_ref: String,
    pub runtime_epoch: String,
    pub created_at: TimestampMs,
    pub updated_at: TimestampMs,
}

/// Read-only capability declaration for a protocol adapter (`specs/adapters.md` §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProtocolAdapterCapabilities {
    pub supports_files: bool,
    pub supports_directories: bool,
    pub supports_text: bool,
    pub supports_links: bool,
    pub supports_relay: bool,
    pub supports_web_session: bool,
    pub supports_trust_pinning: bool,
    pub supports_auto_accept: bool,
    pub supports_pin_verification: bool,
    pub supports_cancel: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_single_item_bytes: Option<u64>,
}

impl ProtocolAdapterCapabilities {
    /// Returns the canonical capability matrix row for `protocol` (`specs/adapters.md` §3).
    pub const fn for_protocol(protocol: ProtocolKind) -> Self {
        match protocol {
            ProtocolKind::Omnidrop => Self {
                supports_files: true,
                supports_directories: true,
                supports_text: true,
                supports_links: true,
                supports_relay: true,
                supports_web_session: true,
                supports_trust_pinning: true,
                supports_auto_accept: true,
                supports_pin_verification: false,
                supports_cancel: true,
                max_single_item_bytes: None,
            },
            ProtocolKind::Localsend => Self {
                supports_files: true,
                supports_directories: true,
                supports_text: true,
                supports_links: true,
                supports_relay: false,
                supports_web_session: false,
                supports_trust_pinning: false,
                supports_auto_accept: false,
                supports_pin_verification: true,
                supports_cancel: true,
                max_single_item_bytes: None,
            },
            ProtocolKind::QuickShare => Self {
                supports_files: true,
                supports_directories: false,
                supports_text: true,
                supports_links: true,
                supports_relay: false,
                supports_web_session: false,
                supports_trust_pinning: false,
                supports_auto_accept: false,
                supports_pin_verification: false,
                supports_cancel: true,
                max_single_item_bytes: None,
            },
            ProtocolKind::Airdrop => Self {
                supports_files: true,
                supports_directories: true,
                supports_text: true,
                supports_links: true,
                supports_relay: false,
                supports_web_session: false,
                supports_trust_pinning: false,
                supports_auto_accept: false,
                supports_pin_verification: false,
                supports_cancel: true,
                max_single_item_bytes: None,
            },
        }
    }

    /// Returns whether this capability set supports transferring items of `kind`.
    pub const fn supports_item_kind(&self, kind: ItemKind) -> bool {
        match kind {
            ItemKind::File => self.supports_files,
            ItemKind::Directory => self.supports_directories,
            ItemKind::Text => self.supports_text,
            ItemKind::Link => self.supports_links,
        }
    }
}

/// Volatile runtime state of a single protocol adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolAdapterState {
    pub protocol: ProtocolKind,
    pub enabled: bool,
    pub status: AdapterStatus,
    pub direction_support: AdapterDirectionSupport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_reason_code: Option<ErrorCode>,
    pub capabilities: ProtocolAdapterCapabilities,
}

/// Persistent user configuration for a single protocol adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolAdapterConfig {
    pub protocol: ProtocolKind,
    pub enabled: bool,
    pub require_pin: bool,
    pub pin_configured: bool,
}

impl ProtocolAdapterConfig {
    /// Builds the default persistent configuration for `protocol`.
    pub const fn default_for(protocol: ProtocolKind) -> Self {
        Self {
            protocol,
            enabled: true,
            require_pin: false,
            pin_configured: false,
        }
    }
}

/// Single-protocol discovered endpoint belonging to a peer `Device`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceEndpoint {
    pub protocol: ProtocolKind,
    pub protocol_peer_id: String,
    pub available_channels: Vec<ChannelKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_hint: Option<String>,
    pub last_seen_at: TimestampMs,
}

/// Multi-protocol aggregated online view of a peer device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub device_id: String,
    pub display_name: String,
    pub device_kind: DeviceKind,
    pub endpoints: Vec<DeviceEndpoint>,
    pub preferred_protocol: ProtocolKind,
    pub supported_protocols: Vec<ProtocolKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
    pub trust_level: TrustLevel,
    pub available_channels: Vec<ChannelKind>,
    pub is_online: bool,
    pub key_mismatch: bool,
    pub last_seen_at: TimestampMs,
}

/// Persistent public-key pinning and trust record, strictly scoped to `omnidrop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRecord {
    pub device_id: String,
    pub display_name_snapshot: String,
    pub device_kind: DeviceKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned_public_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
    pub trust_level: TrustLevel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_via: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_at: Option<TimestampMs>,
    pub created_at: TimestampMs,
    pub updated_at: TimestampMs,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_verified_at: Option<TimestampMs>,
    /// Up to [`MAX_TRUST_LAST_LAN_ENDPOINTS`] recently reachable LAN `ip:port` endpoints
    /// for unicast probing when multicast discovery is unavailable (local metadata only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_lan_endpoints: Vec<String>,
}

impl TrustRecord {
    /// Records a recently reachable LAN `ip:port` endpoint at the front of
    /// `last_lan_endpoints`, deduplicating and capping at [`MAX_TRUST_LAST_LAN_ENDPOINTS`].
    pub fn record_lan_endpoint(&mut self, endpoint: impl Into<String>) {
        let ep = endpoint.into().trim().to_string();
        if ep.is_empty() {
            return;
        }
        self.last_lan_endpoints.retain(|existing| existing != &ep);
        self.last_lan_endpoints.insert(0, ep);
        self.last_lan_endpoints
            .truncate(MAX_TRUST_LAST_LAN_ENDPOINTS);
    }
}

/// Singleton persistent receive, privacy, relay, and protocol adapter settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiveSettings {
    pub auto_accept_policy: AutoAcceptPolicy,
    pub conflict_policy: ConflictPolicy,
    pub receive_directory: String,
    pub discoverable: bool,
    pub allow_encrypted_relay: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_endpoint: Option<String>,
    pub allow_web_sessions: bool,
    pub protocol_configs: Vec<ProtocolAdapterConfig>,
    pub offer_timeout_seconds: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_auto_accept_bytes: Option<u64>,
    pub keep_history_limit: u32,
    #[serde(default)]
    pub auto_save_media_to_gallery: bool,
    #[serde(default)]
    pub auto_copy_trusted_clipboard_snapshot: bool,
    pub updated_at: TimestampMs,
}

impl ReceiveSettings {
    /// Creates canonical default settings targeting `receive_directory`.
    pub fn with_defaults(receive_directory: impl Into<String>, updated_at: TimestampMs) -> Self {
        Self {
            auto_accept_policy: AutoAcceptPolicy::AlwaysAsk,
            conflict_policy: ConflictPolicy::AutoRename,
            receive_directory: receive_directory.into(),
            discoverable: true,
            allow_encrypted_relay: true,
            relay_endpoint: Some(DEFAULT_RELAY_ENDPOINT.to_string()),
            allow_web_sessions: true,
            protocol_configs: ProtocolKind::ALL
                .into_iter()
                .map(ProtocolAdapterConfig::default_for)
                .collect(),
            offer_timeout_seconds: DEFAULT_OFFER_TIMEOUT_SECONDS,
            max_auto_accept_bytes: None,
            keep_history_limit: DEFAULT_KEEP_HISTORY_LIMIT,
            auto_save_media_to_gallery: false,
            auto_copy_trusted_clipboard_snapshot: false,
            updated_at,
        }
    }

    /// Evaluates whether an incoming `TransferItem` may be automatically copied
    /// to the local system clipboard (`specs/core.md`, Issue #7).
    ///
    /// Strictly requires ALL 6 conditions:
    /// 1. `auto_copy_trusted_clipboard_snapshot == true`
    /// 2. `protocol == ProtocolKind::Omnidrop`
    /// 3. `trust_level == TrustLevel::Trusted`
    /// 4. `key_mismatch == false`
    /// 5. `auto_accepted == true`
    /// 6. `item.kind` is `Text` or `Link` AND `item.is_clipboard_snapshot == true`
    pub fn should_auto_copy_clipboard_snapshot(
        &self,
        protocol: ProtocolKind,
        trust_level: TrustLevel,
        key_mismatch: bool,
        auto_accepted: bool,
        item: &TransferItem,
    ) -> bool {
        self.auto_copy_trusted_clipboard_snapshot
            && protocol == ProtocolKind::Omnidrop
            && trust_level == TrustLevel::Trusted
            && !key_mismatch
            && auto_accepted
            && matches!(item.kind, ItemKind::Text | ItemKind::Link)
            && item.is_clipboard_snapshot
    }
}

/// Transfer session covering both outgoing and incoming lifecycles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    pub transfer_id: String,
    pub direction: TransferDirection,
    pub state: TransferState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProtocolKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_protocol: Option<ProtocolKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<ChannelKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_policy_applied: Option<ConflictPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receive_directory_applied: Option<String>,
    pub item_count: u32,
    pub total_bytes: u64,
    pub transferred_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<TimestampMs>,
    pub created_at: TimestampMs,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<TimestampMs>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<TimestampMs>,
}

/// Optional size-bounded thumbnail preview for an incoming `omnidrop` media item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemThumbnail {
    pub mime_type: String,
    pub data_base64: String,
}

impl ItemThumbnail {
    /// Returns the approximate decoded byte length of `data_base64`, or `None` if malformed.
    pub fn decoded_byte_len(&self) -> Option<usize> {
        let s = self.data_base64.trim();
        if s.is_empty() || s.len() % 4 != 0 {
            return None;
        }
        let bytes = s.as_bytes();
        let mut padding = 0usize;
        if bytes.ends_with(b"==") {
            padding = 2;
        } else if bytes.ends_with(b"=") {
            padding = 1;
        }
        let body_len = bytes.len() - padding;
        if !bytes[..body_len].iter().all(|b| {
            b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/' || *b == b'-' || *b == b'_'
        }) {
            return None;
        }
        Some((bytes.len() / 4) * 3 - padding)
    }

    /// Returns whether this thumbnail has a safe raster image MIME type and fits
    /// within [`MAX_ITEM_THUMBNAIL_BYTES`].
    pub fn is_valid(&self) -> bool {
        let mime_ok = matches!(
            self.mime_type.as_str(),
            "image/jpeg" | "image/png" | "image/webp"
        );
        if !mime_ok {
            return false;
        }
        match self.decoded_byte_len() {
            Some(len) => len > 0 && len <= MAX_ITEM_THUMBNAIL_BYTES,
            None => false,
        }
    }
}

/// Validates and sanitizes thumbnails across an incoming batch, dropping any
/// malformed, oversized, or over-batch-budget thumbnails cleanly.
pub fn sanitize_batch_thumbnails<'a, I>(thumbnails: I)
where
    I: IntoIterator<Item = &'a mut Option<ItemThumbnail>>,
{
    let mut remaining = MAX_BATCH_THUMBNAIL_BYTES;
    for slot in thumbnails {
        let keep = match slot.as_ref() {
            Some(thumb) if thumb.is_valid() => {
                let len = thumb.decoded_byte_len().unwrap_or(usize::MAX);
                if len <= remaining {
                    remaining -= len;
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if !keep {
            *slot = None;
        }
    }
}

/// Single payload item belonging to a `Transfer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferItem {
    pub item_id: String,
    pub transfer_id: String,
    pub kind: ItemKind,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    pub size_bytes: u64,
    pub transferred_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_resolution: Option<ConflictResolution>,
    pub is_clipboard_snapshot: bool,
    /// Volatile optional preview thumbnail (`omnidrop` only, never persisted to SQLite).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<ItemThumbnail>,
}

/// Ephemeral clientless browser session, strictly scoped to `omnidrop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSession {
    pub session_id: String,
    pub mode: WebSessionMode,
    pub state: WebSessionState,
    pub channel: ChannelKind,
    pub access_url: String,
    pub qr_payload: String,
    pub pairing_code: String,
    pub session_secret_ref: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_guest_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_guest_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset_transfer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_transfers: Option<u32>,
    pub created_at: TimestampMs,
    pub expires_at: TimestampMs,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<TimestampMs>,
}

/// Read-only transport channel capability declaration (`specs/transport.md` §2.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelCapabilities {
    pub channel: ChannelKind,
    pub discovery_mechanism: String,
    pub nat_traversal: bool,
    pub payload_guidance: String,
    pub e2e_encrypted: bool,
    pub offline_tolerant: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zero_knowledge_relay: Option<bool>,
    pub clientless_browser: bool,
    pub supports_persistent_trust: bool,
}

impl ChannelCapabilities {
    /// Returns the canonical capability description for `channel` (`specs/transport.md` §2.2).
    pub fn for_channel(channel: ChannelKind) -> Self {
        match channel {
            ChannelKind::LanDirect => Self {
                channel,
                discovery_mechanism: "mdns_or_manual_lan_hint".to_string(),
                nat_traversal: false,
                payload_guidance: "unbounded_local_high_bandwidth".to_string(),
                e2e_encrypted: true,
                offline_tolerant: false,
                zero_knowledge_relay: None,
                clientless_browser: false,
                supports_persistent_trust: true,
            },
            ChannelKind::ProximityDirect => Self {
                channel,
                discovery_mechanism: "ble_and_peer_to_peer_wifi".to_string(),
                nat_traversal: false,
                payload_guidance: "near_field_medium_to_large".to_string(),
                e2e_encrypted: true,
                offline_tolerant: false,
                zero_knowledge_relay: None,
                clientless_browser: false,
                supports_persistent_trust: false,
            },
            ChannelKind::EncryptedRelay => Self {
                channel,
                discovery_mechanism: "rendezvous_token".to_string(),
                nat_traversal: true,
                payload_guidance: "quota_bounded_streaming".to_string(),
                e2e_encrypted: true,
                offline_tolerant: false,
                zero_knowledge_relay: Some(true),
                clientless_browser: false,
                supports_persistent_trust: true,
            },
            ChannelKind::WebLocal => Self {
                channel,
                discovery_mechanism: "local_web_url_or_qr".to_string(),
                nat_traversal: false,
                payload_guidance: "lan_browser_streaming".to_string(),
                e2e_encrypted: true,
                offline_tolerant: false,
                zero_knowledge_relay: None,
                clientless_browser: true,
                supports_persistent_trust: false,
            },
            ChannelKind::WebRelay => Self {
                channel,
                discovery_mechanism: "relay_web_url_qr_or_code".to_string(),
                nat_traversal: true,
                payload_guidance: "relay_browser_streaming".to_string(),
                e2e_encrypted: true,
                offline_tolerant: false,
                zero_knowledge_relay: Some(true),
                clientless_browser: true,
                supports_persistent_trust: false,
            },
        }
    }
}
