//! AirDrop wire DTOs (Apple Binary Plist `/Discover`, `/Ask`, `/Upload`),
//! UTI <-> MIME helpers, endpoint parsing, and canonical DazzDrop
//! [`DeviceEndpoint`] / [`DiscoveredEndpoint`] conversion (`specs/adapters.md` §5.3).

use std::fmt;
use std::net::IpAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use dazzdrop_core::{
    sanitize_relative_path, ChannelKind, CoreError, CoreResult, DeviceEndpoint, DeviceKind,
    ErrorCode, ItemKind, ProtocolKind, TimestampMs, TrustLevel,
};
use serde::de::{self, DeserializeOwned, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::localsend::protocol::format_base_url;
use crate::registry::{CorrelationSignal, DiscoveredEndpoint};

/// Canonical AirDrop mDNS / DNS-SD service type.
pub const AIRDROP_MDNS_SERVICE: &str = "_airdrop._tcp.local.";

/// Default AirDrop capability flags advertised in mDNS TXT `flags` records
/// (supports Discover, Ask, Upload, URLs, files, and media).
pub const AIRDROP_DEFAULT_FLAGS: u16 = 0x03FB;

/// Default AirDrop HTTPS port used when omitted from an endpoint URL.
pub const AIRDROP_DEFAULT_PORT: u16 = 8770;

/// Maximum Apple Binary/XML Plist payload size accepted on `/Discover` and `/Ask` (`2 MiB`).
pub const AIRDROP_MAX_PLIST_BYTES: usize = 2 * 1024 * 1024;

/// Maximum number of entries allowed in a single AirDrop `/Ask` manifest or CPIO archive.
pub const AIRDROP_MAX_ARCHIVE_ITEMS: usize = 10_000;

/// Optional HTTP header used to correlate `/Ask` and `/Upload` sessions cleanly
/// across separate TCP/TLS connections.
pub const AIRDROP_SESSION_HEADER: &str = "X-DazzDrop-Session";

/// Serde helper serializing `Option<Vec<u8>>` as native Apple Plist `<data>`
/// rather than an integer array, while accepting both `<data>` and `<array>` on decode.
mod opt_plist_data {
    use super::*;

    struct BytesRef<'a>(&'a [u8]);

    impl Serialize for BytesRef<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_bytes(self.0)
        }
    }

    pub fn serialize<S: Serializer>(
        value: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(bytes) => serializer.serialize_some(&BytesRef(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        struct OptBytesVisitor;

        impl<'de> Visitor<'de> for OptBytesVisitor {
            type Value = Option<Vec<u8>>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional plist binary data")
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_some<D: Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                struct InnerVisitor;

                impl<'de> Visitor<'de> for InnerVisitor {
                    type Value = Vec<u8>;

                    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                        f.write_str("plist binary data or byte sequence")
                    }

                    fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
                        Ok(v.to_vec())
                    }

                    fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<Self::Value, E> {
                        Ok(v)
                    }

                    fn visit_seq<A: SeqAccess<'de>>(
                        self,
                        mut seq: A,
                    ) -> Result<Self::Value, A::Error> {
                        let mut out = Vec::new();
                        while let Some(b) = seq.next_element::<u8>()? {
                            out.push(b);
                        }
                        Ok(out)
                    }
                }

                deserializer.deserialize_any(InnerVisitor).map(Some)
            }

            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
                Ok(Some(v.to_vec()))
            }

            fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<Self::Value, E> {
                Ok(Some(v))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(b) = seq.next_element::<u8>()? {
                    out.push(b);
                }
                Ok(Some(out))
            }
        }

        deserializer.deserialize_option(OptBytesVisitor)
    }
}

/// Request body for `POST /Discover` (Apple Binary Plist).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirDropDiscoverRequest {
    #[serde(
        rename = "SenderRecordData",
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_plist_data"
    )]
    pub sender_record_data: Option<Vec<u8>>,
}

/// Response body for `POST /Discover` (Apple Binary Plist).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirDropDiscoverResponse {
    #[serde(rename = "ReceiverComputerName")]
    pub receiver_computer_name: String,
    #[serde(rename = "ReceiverModelName")]
    pub receiver_model_name: String,
    #[serde(
        rename = "ReceiverMediaCapabilities",
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_plist_data"
    )]
    pub receiver_media_capabilities: Option<Vec<u8>>,
    #[serde(
        rename = "ReceiverRecordData",
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_plist_data"
    )]
    pub receiver_record_data: Option<Vec<u8>>,
}

/// Single file or directory entry inside [`AirDropAskRequest::files`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirDropAskFileEntry {
    #[serde(rename = "FileName")]
    pub file_name: String,
    #[serde(rename = "FileType")]
    pub file_type: String,
    #[serde(rename = "FileBomPath")]
    pub file_bom_path: String,
    #[serde(rename = "FileIsDirectory", default)]
    pub file_is_directory: bool,
    #[serde(rename = "ConvertMediaFormats", default)]
    pub convert_media_formats: bool,
    #[serde(rename = "FileSize", default, skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
}

/// Inline non-file item (such as UTF-8 text or URL link) inside [`AirDropAskRequest::items`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirDropAskItemEntry {
    #[serde(rename = "ItemKind")]
    pub item_kind: ItemKind,
    #[serde(rename = "UTI")]
    pub uti: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(
        rename = "InlineText",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub inline_text: Option<String>,
}

/// Request body for `POST /Ask` (Apple Binary Plist).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirDropAskRequest {
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    #[serde(rename = "SenderComputerName")]
    pub sender_computer_name: String,
    #[serde(rename = "SenderModelName")]
    pub sender_model_name: String,
    #[serde(rename = "BundleID", default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    #[serde(rename = "ConvertMediaFormats", default)]
    pub convert_media_formats: bool,
    #[serde(rename = "Files", default)]
    pub files: Vec<AirDropAskFileEntry>,
    #[serde(rename = "Items", default)]
    pub items: Vec<AirDropAskItemEntry>,
}

/// Response body for `POST /Ask` (Apple Binary Plist).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirDropAskResponse {
    #[serde(rename = "ReceiverComputerName")]
    pub receiver_computer_name: String,
    #[serde(rename = "ReceiverModelName")]
    pub receiver_model_name: String,
}

/// Encodes `value` into an Apple Binary Plist (`bplist00`) byte buffer, enforcing
/// [`AIRDROP_MAX_PLIST_BYTES`].
pub fn encode_bplist<T: Serialize>(value: &T) -> CoreResult<Vec<u8>> {
    let mut out = Vec::new();
    plist::to_writer_binary(&mut out, value).map_err(|e| {
        CoreError::new(
            ErrorCode::InternalError,
            format!("failed to encode AirDrop binary plist: {e}"),
        )
    })?;
    if out.len() > AIRDROP_MAX_PLIST_BYTES {
        return Err(CoreError::new(
            ErrorCode::ManifestLimitExceeded,
            format!(
                "encoded AirDrop binary plist ({} bytes) exceeds limit {}",
                out.len(),
                AIRDROP_MAX_PLIST_BYTES
            ),
        ));
    }
    Ok(out)
}

/// Decodes an Apple Binary Plist (`bplist00`) or XML Plist payload into `T`.
///
/// Maps malformed or incompatible plist payloads to
/// [`ErrorCode::AdapterProtocolIncompatible`] and oversized payloads to
/// [`ErrorCode::ManifestLimitExceeded`].
pub fn decode_bplist<T: DeserializeOwned>(bytes: &[u8]) -> CoreResult<T> {
    if bytes.is_empty() {
        return Err(CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            "AirDrop plist payload must not be empty",
        ));
    }
    if bytes.len() > AIRDROP_MAX_PLIST_BYTES {
        return Err(CoreError::new(
            ErrorCode::ManifestLimitExceeded,
            format!(
                "AirDrop plist payload ({} bytes) exceeds limit {}",
                bytes.len(),
                AIRDROP_MAX_PLIST_BYTES
            ),
        ));
    }
    plist::from_bytes(bytes).map_err(|e| {
        CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            format!("malformed AirDrop plist payload: {e}"),
        )
    })
}

/// Maps a MIME type string (e.g., `"image/jpeg"`) to an Apple Uniform Type
/// Identifier (UTI).
pub fn mime_to_uti(mime: &str) -> &'static str {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "inode/directory" => "public.folder",
        "text/plain" | "text/markdown" => "public.plain-text",
        "text/uri-list" => "public.url",
        "image/jpeg" | "image/jpg" => "public.jpeg",
        "image/png" => "public.png",
        "application/pdf" => "public.pdf",
        "video/mp4" => "public.mpeg-4",
        _ => "public.data",
    }
}

/// Maps an Apple Uniform Type Identifier (UTI) to a canonical MIME type string.
pub fn uti_to_mime(uti: &str) -> &'static str {
    match uti.trim().to_ascii_lowercase().as_str() {
        "public.folder" => "inode/directory",
        "public.plain-text" | "public.utf8-plain-text" | "public.text" => "text/plain",
        "public.url" => "text/uri-list",
        "public.jpeg" => "image/jpeg",
        "public.png" => "image/png",
        "public.pdf" | "com.adobe.pdf" => "application/pdf",
        "public.mpeg-4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// Maps a file extension (with or without a leading `.`) to an Apple UTI.
pub fn extension_to_uti(ext: &str) -> &'static str {
    let normalized = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    match normalized.as_str() {
        "txt" | "md" | "markdown" | "log" => "public.plain-text",
        "url" | "webloc" => "public.url",
        "jpg" | "jpeg" => "public.jpeg",
        "png" => "public.png",
        "pdf" => "public.pdf",
        "mp4" | "m4v" => "public.mpeg-4",
        _ => "public.data",
    }
}

/// Maps an DazzDrop [`ItemKind`] to its canonical default Apple UTI.
pub fn item_kind_to_uti(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Directory => "public.folder",
        ItemKind::Text => "public.plain-text",
        ItemKind::Link => "public.url",
        ItemKind::File => "public.data",
    }
}

/// Maps an Apple UTI to the best-matching DazzDrop [`ItemKind`].
pub fn uti_to_item_kind(uti: &str) -> ItemKind {
    match uti.trim().to_ascii_lowercase().as_str() {
        "public.folder" => ItemKind::Directory,
        "public.plain-text" | "public.utf8-plain-text" | "public.text" => ItemKind::Text,
        "public.url" => ItemKind::Link,
        _ => ItemKind::File,
    }
}

/// Target HTTP/HTTPS endpoint for [`crate::airdrop::AirDropClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirDropEndpoint {
    /// `"https"` or `"http"`.
    pub protocol: String,
    /// Hostname or IP literal (without IPv6 brackets).
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Optional expected SHA-256 X.509 certificate fingerprint for HTTPS peers.
    pub expected_fingerprint: Option<String>,
}

impl AirDropEndpoint {
    /// Constructs an endpoint from explicit scheme, host, and port.
    pub fn new(
        protocol: impl Into<String>,
        host: impl Into<String>,
        port: u16,
    ) -> CoreResult<Self> {
        let protocol = protocol.into().to_ascii_lowercase();
        if protocol != "http" && protocol != "https" {
            return Err(CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!("unsupported AirDrop protocol scheme '{protocol}'"),
            ));
        }
        let host = host.into().trim().to_string();
        if host.is_empty() || port == 0 {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "AirDrop endpoint requires non-empty host and non-zero port",
            ));
        }
        Ok(Self {
            protocol,
            host,
            port,
            expected_fingerprint: None,
        })
    }

    /// Parses a URL string such as `"https://192.168.1.20:8770"` or `"http://[::1]:8770"`.
    pub fn parse(url: &str) -> CoreResult<Self> {
        let trimmed = url.trim().trim_end_matches('/');
        let (scheme, rest) = trimmed.split_once("://").ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                format!("invalid AirDrop endpoint URL '{url}'"),
            )
        })?;
        let protocol = scheme.to_ascii_lowercase();
        if protocol != "http" && protocol != "https" {
            return Err(CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!("unsupported AirDrop scheme '{scheme}'"),
            ));
        }
        let authority = rest.split('/').next().unwrap_or(rest);
        if authority.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("missing host in AirDrop endpoint URL '{url}'"),
            ));
        }

        let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
            let (ipv6, tail) = after_open.split_once(']').ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("malformed IPv6 host in AirDrop endpoint URL '{url}'"),
                )
            })?;
            let port = if let Some(port_str) = tail.strip_prefix(':') {
                port_str.parse::<u16>().map_err(|_| {
                    CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!("invalid port in AirDrop endpoint URL '{url}'"),
                    )
                })?
            } else if tail.is_empty() {
                AIRDROP_DEFAULT_PORT
            } else {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("unexpected trailing characters in AirDrop endpoint URL '{url}'"),
                ));
            };
            (ipv6.to_string(), port)
        } else if let Some((h, p)) = authority.rsplit_once(':') {
            let port = p.parse::<u16>().map_err(|_| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("invalid port in AirDrop endpoint URL '{url}'"),
                )
            })?;
            (h.to_string(), port)
        } else {
            (authority.to_string(), AIRDROP_DEFAULT_PORT)
        };

        Self::new(protocol, host, port)
    }

    /// Creates an [`AirDropEndpoint`] from a discovered [`AirDropPeer`].
    pub fn from_peer(peer: &AirDropPeer) -> Self {
        Self {
            protocol: peer.protocol.to_ascii_lowercase(),
            host: peer.ip.to_string(),
            port: peer.port,
            expected_fingerprint: peer.fingerprint.clone().filter(|fp| !fp.is_empty()),
        }
    }

    /// Attaches an expected SHA-256 certificate fingerprint for HTTPS verification.
    pub fn with_expected_fingerprint(mut self, fingerprint: impl Into<String>) -> Self {
        self.expected_fingerprint = Some(fingerprint.into());
        self
    }

    /// Returns `true` when this endpoint uses HTTPS.
    pub fn is_https(&self) -> bool {
        self.protocol.eq_ignore_ascii_case("https")
    }

    /// Formats `host:port` (bracketing IPv6 addresses) for TCP connections and `Host` headers.
    pub fn host_port(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// Formats `http(s)://<host>:<port>`.
    pub fn base_url(&self) -> String {
        format_base_url(&self.protocol, &self.host, self.port)
    }
}

/// Discovered or probed AirDrop peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirDropPeer {
    pub peer_id: String,
    pub display_name: String,
    pub model_name: String,
    pub device_kind: DeviceKind,
    pub flags: u16,
    pub ip: IpAddr,
    pub port: u16,
    pub protocol: String,
    pub fingerprint: Option<String>,
    pub last_seen_at: TimestampMs,
}

impl AirDropPeer {
    /// Formats the peer's base URL (`http(s)://<ip>:<port>`).
    pub fn base_url(&self) -> String {
        format_base_url(&self.protocol, &self.ip.to_string(), self.port)
    }

    /// Converts this peer into an [`AirDropEndpoint`].
    pub fn to_endpoint(&self) -> AirDropEndpoint {
        AirDropEndpoint::from_peer(self)
    }

    /// Maps this peer into a canonical [`DeviceEndpoint`] (`ProtocolKind::Airdrop`,
    /// `ChannelKind::LanDirect`).
    pub fn to_device_endpoint(&self) -> DeviceEndpoint {
        to_device_endpoint(self)
    }

    /// Maps this peer into a [`DiscoveredEndpoint`] suitable for
    /// [`crate::deduplicate_devices`], carrying `LocalUnicastIp` correlation and
    /// strictly zero DazzDrop identity/trust metadata.
    pub fn to_discovered_endpoint(&self) -> DiscoveredEndpoint {
        to_discovered_endpoint(self)
    }
}

/// Maps an [`AirDropPeer`] into a canonical [`dazzdrop_core::DeviceEndpoint`].
pub fn to_device_endpoint(peer: &AirDropPeer) -> DeviceEndpoint {
    DeviceEndpoint {
        protocol: ProtocolKind::Airdrop,
        protocol_peer_id: peer.peer_id.clone(),
        available_channels: vec![ChannelKind::LanDirect],
        address_hint: Some(peer.base_url()),
        verification_hint: peer.fingerprint.clone(),
        last_seen_at: peer.last_seen_at,
    }
}

/// Maps an [`AirDropPeer`] into an adapter-level [`DiscoveredEndpoint`] carrying
/// deterministic `LocalUnicastIp` correlation and zero DazzDrop trust state.
pub fn to_discovered_endpoint(peer: &AirDropPeer) -> DiscoveredEndpoint {
    DiscoveredEndpoint {
        display_name: peer.display_name.clone(),
        device_kind: peer.device_kind,
        endpoint: to_device_endpoint(peer),
        correlation: Some(CorrelationSignal::LocalUnicastIp(peer.ip.to_string())),
        public_key: None,
        key_fingerprint: None,
        trust_level: TrustLevel::Untrusted,
        key_mismatch: false,
    }
}

/// Validates an inbound [`AirDropAskRequest`] against manifest limits and
/// DazzDrop's unified relative-path confinement rules (`specs/adapters.md` §6.4).
pub fn validate_ask_request(req: &AirDropAskRequest) -> CoreResult<()> {
    let total_entries = req.files.len().saturating_add(req.items.len());
    if total_entries == 0 {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "AirDrop /Ask request must contain at least one file or item",
        ));
    }
    if total_entries > AIRDROP_MAX_ARCHIVE_ITEMS {
        return Err(CoreError::new(
            ErrorCode::ManifestLimitExceeded,
            format!(
                "AirDrop /Ask item count {total_entries} exceeds limit {AIRDROP_MAX_ARCHIVE_ITEMS}"
            ),
        ));
    }
    for file in &req.files {
        let bom_path = strip_leading_dot_slash(&file.file_bom_path);
        let bom_trimmed = if file.file_is_directory {
            strip_single_trailing_slash(bom_path)
        } else {
            bom_path
        };
        sanitize_relative_path(bom_trimmed)?;

        let name_path = strip_leading_dot_slash(&file.file_name);
        let name_trimmed = if file.file_is_directory {
            strip_single_trailing_slash(name_path)
        } else {
            name_path
        };
        sanitize_relative_path(name_trimmed)?;
    }
    Ok(())
}

/// Strips a single leading `"./"` prefix (if present) without altering anything else.
pub(crate) fn strip_leading_dot_slash(raw: &str) -> &str {
    raw.strip_prefix("./").unwrap_or(raw)
}

/// Strips a single trailing `'/'` when the path is longer than one character and
/// does not end with `"//"`.
pub(crate) fn strip_single_trailing_slash(raw: &str) -> &str {
    if raw.len() > 1 && raw.ends_with('/') && !raw.ends_with("//") {
        &raw[..raw.len() - 1]
    } else {
        raw
    }
}

/// Infers an DazzDrop [`DeviceKind`] from an AirDrop model name string.
pub fn infer_device_kind_from_model(model_name: &str) -> DeviceKind {
    let lower = model_name.to_ascii_lowercase();
    if lower.contains("iphone")
        || lower.contains("ipad")
        || lower.contains("ipod")
        || lower.contains("mobile")
        || lower.contains("android")
    {
        DeviceKind::Mobile
    } else {
        DeviceKind::Desktop
    }
}

/// Returns the current Unix timestamp in milliseconds.
pub(crate) fn now_timestamp_ms() -> TimestampMs {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as TimestampMs)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn binary_plist_round_trips_all_airdrop_dtos_and_rejects_malformed() {
        let disc_req = AirDropDiscoverRequest {
            sender_record_data: Some(vec![0xde, 0xad, 0xbe, 0xef]),
        };
        let encoded = encode_bplist(&disc_req).unwrap();
        assert!(encoded.starts_with(b"bplist00"));
        assert_eq!(
            decode_bplist::<AirDropDiscoverRequest>(&encoded).unwrap(),
            disc_req
        );

        let disc_resp = AirDropDiscoverResponse {
            receiver_computer_name: "Alice's MacBook".into(),
            receiver_model_name: "MacBookPro18,3".into(),
            receiver_media_capabilities: Some(b"{\"Version\":1}".to_vec()),
            receiver_record_data: None,
        };
        let encoded_resp = encode_bplist(&disc_resp).unwrap();
        assert!(encoded_resp.starts_with(b"bplist00"));
        assert_eq!(
            decode_bplist::<AirDropDiscoverResponse>(&encoded_resp).unwrap(),
            disc_resp
        );

        let ask_req = AirDropAskRequest {
            sender_id: "a1b2c3d4e5f6".into(),
            sender_computer_name: "Bob's iPhone".into(),
            sender_model_name: "iPhone16,1".into(),
            bundle_id: Some("io.dazzlabs.dazzdrop".into()),
            convert_media_formats: false,
            files: vec![AirDropAskFileEntry {
                file_name: "photo.jpg".into(),
                file_type: "public.jpeg".into(),
                file_bom_path: "./photo.jpg".into(),
                file_is_directory: false,
                convert_media_formats: false,
                file_size: Some(4096),
            }],
            items: vec![AirDropAskItemEntry {
                item_kind: ItemKind::Link,
                uti: "public.url".into(),
                name: "DazzDrop".into(),
                inline_text: Some("https://dazzdrop.dazzlabs.io".into()),
            }],
        };
        let encoded_ask = encode_bplist(&ask_req).unwrap();
        assert!(encoded_ask.starts_with(b"bplist00"));
        assert_eq!(
            decode_bplist::<AirDropAskRequest>(&encoded_ask).unwrap(),
            ask_req
        );

        let ask_resp = AirDropAskResponse {
            receiver_computer_name: "Alice's MacBook".into(),
            receiver_model_name: "MacBookPro18,3".into(),
        };
        let encoded_ask_resp = encode_bplist(&ask_resp).unwrap();
        assert_eq!(
            decode_bplist::<AirDropAskResponse>(&encoded_ask_resp).unwrap(),
            ask_resp
        );

        // XML plist is also cleanly decoded
        let mut xml = Vec::new();
        plist::to_writer_xml(&mut xml, &ask_resp).unwrap();
        assert_eq!(decode_bplist::<AirDropAskResponse>(&xml).unwrap(), ask_resp);

        // Malformed plist maps to AdapterProtocolIncompatible
        let err = decode_bplist::<AirDropDiscoverResponse>(b"not-a-valid-plist").unwrap_err();
        assert_eq!(err.code, ErrorCode::AdapterProtocolIncompatible);

        let empty_err = decode_bplist::<AirDropDiscoverResponse>(b"").unwrap_err();
        assert_eq!(empty_err.code, ErrorCode::AdapterProtocolIncompatible);
    }

    #[test]
    fn uti_mime_and_extension_helpers_cover_canonical_types() {
        assert_eq!(mime_to_uti("inode/directory"), "public.folder");
        assert_eq!(
            mime_to_uti("text/plain; charset=utf-8"),
            "public.plain-text"
        );
        assert_eq!(mime_to_uti("text/uri-list"), "public.url");
        assert_eq!(mime_to_uti("image/jpeg"), "public.jpeg");
        assert_eq!(mime_to_uti("image/png"), "public.png");
        assert_eq!(mime_to_uti("application/pdf"), "public.pdf");
        assert_eq!(mime_to_uti("video/mp4"), "public.mpeg-4");
        assert_eq!(mime_to_uti("application/octet-stream"), "public.data");

        assert_eq!(uti_to_mime("public.folder"), "inode/directory");
        assert_eq!(uti_to_mime("public.plain-text"), "text/plain");
        assert_eq!(uti_to_mime("public.url"), "text/uri-list");
        assert_eq!(uti_to_mime("public.jpeg"), "image/jpeg");
        assert_eq!(uti_to_mime("public.png"), "image/png");
        assert_eq!(uti_to_mime("public.pdf"), "application/pdf");
        assert_eq!(uti_to_mime("com.adobe.pdf"), "application/pdf");
        assert_eq!(uti_to_mime("public.mpeg-4"), "video/mp4");
        assert_eq!(uti_to_mime("public.data"), "application/octet-stream");

        assert_eq!(extension_to_uti(".jpg"), "public.jpeg");
        assert_eq!(extension_to_uti("PNG"), "public.png");
        assert_eq!(extension_to_uti("pdf"), "public.pdf");
        assert_eq!(extension_to_uti("mp4"), "public.mpeg-4");
        assert_eq!(extension_to_uti("txt"), "public.plain-text");
        assert_eq!(extension_to_uti("bin"), "public.data");
    }

    #[test]
    fn endpoint_parse_and_peer_mapping_follow_invariants() {
        let ep = AirDropEndpoint::parse("https://192.168.1.25:8770/").unwrap();
        assert!(ep.is_https());
        assert_eq!(ep.host, "192.168.1.25");
        assert_eq!(ep.port, 8770);
        assert_eq!(ep.host_port(), "192.168.1.25:8770");
        assert_eq!(ep.base_url(), "https://192.168.1.25:8770");

        let ep6 = AirDropEndpoint::parse("http://[::1]:9000").unwrap();
        assert!(!ep6.is_https());
        assert_eq!(ep6.host_port(), "[::1]:9000");
        assert_eq!(ep6.base_url(), "http://[::1]:9000");

        let peer = AirDropPeer {
            peer_id: "0123456789ab".into(),
            display_name: "Alice's iPhone".into(),
            model_name: "iPhone16,2".into(),
            device_kind: DeviceKind::Mobile,
            flags: AIRDROP_DEFAULT_FLAGS,
            ip: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 25)),
            port: 8770,
            protocol: "https".into(),
            fingerprint: Some("deadbeef".into()),
            last_seen_at: 12345,
        };
        let dev_ep = peer.to_device_endpoint();
        assert_eq!(dev_ep.protocol, ProtocolKind::Airdrop);
        assert_eq!(dev_ep.available_channels, vec![ChannelKind::LanDirect]);
        assert_eq!(dev_ep.protocol_peer_id, "0123456789ab");
        assert_eq!(
            dev_ep.address_hint.as_deref(),
            Some("https://192.168.1.25:8770")
        );
        assert_eq!(dev_ep.verification_hint.as_deref(), Some("deadbeef"));

        let disc = peer.to_discovered_endpoint();
        assert_eq!(disc.trust_level, TrustLevel::Untrusted);
        assert_eq!(disc.public_key, None);
        assert_eq!(disc.key_fingerprint, None);
        assert!(!disc.key_mismatch);
    }
}
