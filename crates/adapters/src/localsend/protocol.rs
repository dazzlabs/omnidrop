//! LocalSend v2.1 wire DTOs, endpoint parsing, path validation, and canonical
//! DazzDrop [`DeviceEndpoint`] conversion (`specs/adapters.md` §5.1).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::time::{SystemTime, UNIX_EPOCH};

use dazzdrop_core::{
    sanitize_relative_path, ChannelKind, CoreError, CoreResult, DeviceEndpoint, DeviceKind,
    ErrorCode, ProtocolKind, TimestampMs, TrustLevel,
};
use serde::{Deserialize, Serialize};

use crate::registry::{CorrelationSignal, DiscoveredEndpoint};

/// LocalSend wire protocol version implemented by this adapter.
pub const LOCALSEND_PROTOCOL_VERSION: &str = "2.1";

/// Default LocalSend HTTP/HTTPS and UDP multicast port.
pub const LOCALSEND_DEFAULT_PORT: u16 = 53317;

/// Canonical LocalSend IPv4 multicast discovery group (`224.0.0.167`).
pub const LOCALSEND_MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);

/// Default LocalSend UDP multicast discovery port (`53317`).
pub const LOCALSEND_MULTICAST_PORT: u16 = 53317;

/// Maximum number of items allowed in a single inbound `prepare-upload` manifest
/// (`specs/protocol.md` §6.5).
pub const LOCALSEND_MAX_MANIFEST_ITEMS: usize = 10_000;

/// Maximum JSON request/response body size for metadata endpoints (`4 MiB`,
/// matching `specs/protocol.md` §6.5).
pub const LOCALSEND_MAX_JSON_BODY_BYTES: usize = 4 * 1024 * 1024;

fn default_version() -> String {
    LOCALSEND_PROTOCOL_VERSION.to_string()
}

fn default_port() -> u16 {
    LOCALSEND_DEFAULT_PORT
}

fn default_protocol() -> String {
    "https".to_string()
}

/// LocalSend v2.1 UDP multicast announcement payload (`224.0.0.167:53317`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSendAnnouncement {
    pub alias: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    pub fingerprint: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    #[serde(default)]
    pub download: bool,
    #[serde(default)]
    pub announce: bool,
}

/// LocalSend v2.1 device info payload used in `/info`, `/register`, and
/// `PrepareUploadRequest.info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSendInfoDto {
    pub alias: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    pub fingerprint: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    #[serde(default)]
    pub download: bool,
}

impl LocalSendInfoDto {
    /// Converts device info into a multicast [`LocalSendAnnouncement`].
    pub fn to_announcement(&self, announce: bool) -> LocalSendAnnouncement {
        LocalSendAnnouncement {
            alias: self.alias.clone(),
            version: self.version.clone(),
            device_model: self.device_model.clone(),
            device_type: self.device_type.clone(),
            fingerprint: self.fingerprint.clone(),
            port: self.port,
            protocol: self.protocol.clone(),
            download: self.download,
            announce,
        }
    }
}

impl From<LocalSendAnnouncement> for LocalSendInfoDto {
    fn from(value: LocalSendAnnouncement) -> Self {
        Self {
            alias: value.alias,
            version: value.version,
            device_model: value.device_model,
            device_type: value.device_type,
            fingerprint: value.fingerprint,
            port: value.port,
            protocol: value.protocol,
            download: value.download,
        }
    }
}

/// Optional timestamp metadata attached to a [`LocalSendFileDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSendFileMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessed: Option<String>,
}

/// File or inline text item descriptor inside [`PrepareUploadRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSendFileDto {
    pub id: String,
    pub file_name: String,
    pub size: u64,
    pub file_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<LocalSendFileMetadata>,
}

/// Request body for `POST /api/localsend/v2/prepare-upload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareUploadRequest {
    pub info: LocalSendInfoDto,
    pub files: HashMap<String, LocalSendFileDto>,
}

/// Response body for `POST /api/localsend/v2/prepare-upload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareUploadResponse {
    pub session_id: String,
    /// Map of accepted `file_id -> upload_token`.
    pub files: HashMap<String, String>,
}

/// Discovered or registered LocalSend v2 LAN peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSendPeer {
    pub alias: String,
    pub version: String,
    pub device_model: Option<String>,
    pub device_type: Option<String>,
    pub fingerprint: String,
    pub ip: IpAddr,
    pub port: u16,
    pub protocol: String,
    pub download: bool,
    pub last_seen_at: TimestampMs,
}

impl LocalSendPeer {
    /// Constructs a [`LocalSendPeer`] from a [`LocalSendInfoDto`] and observed IP address.
    pub fn from_info(info: LocalSendInfoDto, ip: IpAddr, last_seen_at: TimestampMs) -> Self {
        Self {
            alias: info.alias,
            version: info.version,
            device_model: info.device_model,
            device_type: info.device_type,
            fingerprint: info.fingerprint,
            ip,
            port: info.port,
            protocol: info.protocol,
            download: info.download,
            last_seen_at,
        }
    }

    /// Formats the peer's base URL (`http(s)://<ip>:<port>`).
    pub fn base_url(&self) -> String {
        format_base_url(&self.protocol, &self.ip.to_string(), self.port)
    }

    /// Maps the peer's LocalSend `device_type` string into DazzDrop [`DeviceKind`].
    pub fn device_kind(&self) -> DeviceKind {
        map_device_type_to_kind(self.device_type.as_deref())
    }

    /// Converts this peer into a [`LocalSendEndpoint`] with expected certificate fingerprint.
    pub fn to_endpoint(&self) -> LocalSendEndpoint {
        LocalSendEndpoint::from_peer(self)
    }

    /// Maps this peer into a canonical [`DeviceEndpoint`].
    pub fn to_device_endpoint(&self) -> DeviceEndpoint {
        to_device_endpoint(self)
    }

    /// Maps this peer into a [`DiscoveredEndpoint`] suitable for [`crate::deduplicate_devices`].
    ///
    /// Strictly leaves DazzDrop identity/trust fields empty (`Untrusted`, no keys).
    pub fn to_discovered_endpoint(&self) -> DiscoveredEndpoint {
        to_discovered_endpoint(self)
    }
}

/// Maps a [`LocalSendPeer`] into a canonical [`dazzdrop_core::DeviceEndpoint`].
pub fn to_device_endpoint(peer: &LocalSendPeer) -> DeviceEndpoint {
    DeviceEndpoint {
        protocol: ProtocolKind::Localsend,
        protocol_peer_id: peer.fingerprint.clone(),
        available_channels: vec![ChannelKind::LanDirect],
        address_hint: Some(peer.base_url()),
        verification_hint: Some(peer.fingerprint.clone()),
        last_seen_at: peer.last_seen_at,
    }
}

/// Maps a [`LocalSendPeer`] into an adapter-level [`DiscoveredEndpoint`] carrying
/// deterministic `LocalUnicastIp` correlation and zero DazzDrop trust state.
pub fn to_discovered_endpoint(peer: &LocalSendPeer) -> DiscoveredEndpoint {
    DiscoveredEndpoint {
        display_name: peer.alias.clone(),
        device_kind: peer.device_kind(),
        endpoint: to_device_endpoint(peer),
        correlation: Some(CorrelationSignal::LocalUnicastIp(peer.ip.to_string())),
        public_key: None,
        key_fingerprint: None,
        trust_level: TrustLevel::Untrusted,
        key_mismatch: false,
    }
}

/// Maps a LocalSend `deviceType` string to DazzDrop [`DeviceKind`].
pub fn map_device_type_to_kind(device_type: Option<&str>) -> DeviceKind {
    match device_type.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("mobile") => DeviceKind::Mobile,
        Some("web") => DeviceKind::WebGuest,
        _ => DeviceKind::Desktop,
    }
}

/// Maps DazzDrop [`DeviceKind`] to a canonical LocalSend `deviceType` string.
pub fn map_kind_to_device_type(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Mobile => "mobile",
        DeviceKind::WebGuest => "web",
        DeviceKind::Desktop => "desktop",
    }
}

/// Target HTTP/HTTPS endpoint for [`crate::localsend::LocalSendClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSendEndpoint {
    /// `"http"` or `"https"`.
    pub protocol: String,
    /// Hostname or IP literal (without IPv6 brackets).
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Optional expected SHA-256 X.509 certificate fingerprint for HTTPS peers.
    pub expected_fingerprint: Option<String>,
}

impl LocalSendEndpoint {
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
                format!("unsupported LocalSend protocol scheme '{protocol}'"),
            ));
        }
        let host = host.into().trim().to_string();
        if host.is_empty() || port == 0 {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "LocalSend endpoint requires non-empty host and non-zero port",
            ));
        }
        Ok(Self {
            protocol,
            host,
            port,
            expected_fingerprint: None,
        })
    }

    /// Parses a URL string such as `"https://192.168.1.20:53317"` or `"http://127.0.0.1:53317"`.
    pub fn parse(url: &str) -> CoreResult<Self> {
        let trimmed = url.trim().trim_end_matches('/');
        let (scheme, rest) = trimmed.split_once("://").ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                format!("invalid LocalSend endpoint URL '{url}'"),
            )
        })?;
        let protocol = scheme.to_ascii_lowercase();
        if protocol != "http" && protocol != "https" {
            return Err(CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!("unsupported LocalSend scheme '{scheme}'"),
            ));
        }
        let authority = rest.split('/').next().unwrap_or(rest);
        if authority.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("missing host in LocalSend endpoint URL '{url}'"),
            ));
        }

        let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
            let (ipv6, tail) = after_open.split_once(']').ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("malformed IPv6 host in LocalSend endpoint URL '{url}'"),
                )
            })?;
            let port = if let Some(port_str) = tail.strip_prefix(':') {
                port_str.parse::<u16>().map_err(|_| {
                    CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!("invalid port in LocalSend endpoint URL '{url}'"),
                    )
                })?
            } else if tail.is_empty() {
                LOCALSEND_DEFAULT_PORT
            } else {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("unexpected trailing characters in LocalSend endpoint URL '{url}'"),
                ));
            };
            (ipv6.to_string(), port)
        } else if let Some((h, p)) = authority.rsplit_once(':') {
            let port = p.parse::<u16>().map_err(|_| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("invalid port in LocalSend endpoint URL '{url}'"),
                )
            })?;
            (h.to_string(), port)
        } else {
            (authority.to_string(), LOCALSEND_DEFAULT_PORT)
        };

        Self::new(protocol, host, port)
    }

    /// Creates a [`LocalSendEndpoint`] from a discovered [`LocalSendPeer`], pinning
    /// `expected_fingerprint` for HTTPS certificate verification.
    pub fn from_peer(peer: &LocalSendPeer) -> Self {
        Self {
            protocol: peer.protocol.to_ascii_lowercase(),
            host: peer.ip.to_string(),
            port: peer.port,
            expected_fingerprint: if peer.fingerprint.is_empty() {
                None
            } else {
                Some(peer.fingerprint.clone())
            },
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

/// Validates every item in a [`PrepareUploadRequest`] against manifest limits and
/// DazzDrop's unified relative-path confinement rules (`specs/protocol.md` §6.2 & §6.5).
pub fn validate_prepare_upload_request(req: &PrepareUploadRequest) -> CoreResult<()> {
    if req.files.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "prepare-upload must contain at least one item",
        ));
    }
    if req.files.len() > LOCALSEND_MAX_MANIFEST_ITEMS {
        return Err(CoreError::new(
            ErrorCode::ManifestLimitExceeded,
            format!(
                "prepare-upload item count {} exceeds limit {}",
                req.files.len(),
                LOCALSEND_MAX_MANIFEST_ITEMS
            ),
        ));
    }
    for (key, file) in &req.files {
        if key.is_empty() || file.id.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "prepare-upload file id must not be empty",
            ));
        }
        sanitize_relative_path(&file.file_name)?;
    }
    Ok(())
}

/// Normalizes a certificate fingerprint by stripping optional `:` separators and
/// lowercasing ASCII hex digits for case-insensitive comparison.
pub fn normalize_fingerprint(fp: &str) -> String {
    fp.chars()
        .filter(|c| *c != ':' && !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Formats `http(s)://<host>:<port>`, wrapping bare IPv6 literals in `[...]`.
pub fn format_base_url(protocol: &str, host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("{protocol}://[{host}]:{port}")
    } else {
        format!("{protocol}://{host}:{port}")
    }
}

/// Returns the current Unix timestamp in milliseconds.
pub fn now_timestamp_ms() -> TimestampMs {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as TimestampMs)
        .unwrap_or(0)
}

/// Percent-encodes a query parameter value according to RFC 3986 unreserved characters.
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Percent-decodes a query parameter value (treating `+` as space).
pub fn percent_decode(input: &str) -> CoreResult<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        "truncated percent-encoding in query string",
                    ));
                }
                let hi = decode_hex_nibble(bytes[i + 1])?;
                let lo = decode_hex_nibble(bytes[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            "query parameter contains invalid UTF-8",
        )
    })
}

fn decode_hex_nibble(b: u8) -> CoreResult<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "invalid hex escape in query string",
        )),
    }
}

/// Parses a URL query string (`a=1&b=2`) into decoded key/value pairs.
pub fn parse_query_params(query: &str) -> CoreResult<HashMap<String, String>> {
    let mut params = HashMap::new();
    if query.is_empty() {
        return Ok(params);
    }
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(raw_k)?;
        let val = percent_decode(raw_v)?;
        params.insert(key, val);
    }
    Ok(params)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_dtos_serialize_with_exact_localsend_v2_camel_case_fields() {
        let ann = LocalSendAnnouncement {
            alias: "DazzDrop Mac".into(),
            version: LOCALSEND_PROTOCOL_VERSION.into(),
            device_model: Some("macOS".into()),
            device_type: Some("desktop".into()),
            fingerprint: "abcdef0123456789".into(),
            port: 53317,
            protocol: "https".into(),
            download: false,
            announce: true,
        };
        let val = serde_json::to_value(&ann).unwrap();
        assert_eq!(val["deviceModel"], "macOS");
        assert_eq!(val["deviceType"], "desktop");
        assert_eq!(val["version"], "2.1");
        assert_eq!(val["announce"], true);
        assert_eq!(
            serde_json::from_value::<LocalSendAnnouncement>(val).unwrap(),
            ann
        );

        let file = LocalSendFileDto {
            id: "f1".into(),
            file_name: "notes/hello.txt".into(),
            size: 5,
            file_type: "text/plain".into(),
            sha256: None,
            preview: Some("hello".into()),
            metadata: None,
        };
        let fval = serde_json::to_value(&file).unwrap();
        assert_eq!(fval["fileName"], "notes/hello.txt");
        assert_eq!(fval["fileType"], "text/plain");
        assert_eq!(fval["preview"], "hello");

        let resp = PrepareUploadResponse {
            session_id: "sess-1".into(),
            files: HashMap::from([("f1".into(), "tok-1".into())]),
        };
        let rval = serde_json::to_value(&resp).unwrap();
        assert_eq!(rval["sessionId"], "sess-1");
        assert_eq!(rval["files"]["f1"], "tok-1");
    }

    #[test]
    fn endpoint_parse_supports_ipv4_ipv6_and_default_port() {
        let ep = LocalSendEndpoint::parse("https://192.168.1.10:53317").unwrap();
        assert_eq!(ep.protocol, "https");
        assert_eq!(ep.host, "192.168.1.10");
        assert_eq!(ep.port, 53317);
        assert!(ep.is_https());

        let ep6 = LocalSendEndpoint::parse("http://[::1]:8080/").unwrap();
        assert_eq!(ep6.protocol, "http");
        assert_eq!(ep6.host, "::1");
        assert_eq!(ep6.port, 8080);
        assert_eq!(ep6.host_port(), "[::1]:8080");
        assert_eq!(ep6.base_url(), "http://[::1]:8080");

        let ep_def = LocalSendEndpoint::parse("https://10.0.0.5").unwrap();
        assert_eq!(ep_def.port, LOCALSEND_DEFAULT_PORT);

        let bad = LocalSendEndpoint::parse("ftp://10.0.0.5:21").unwrap_err();
        assert_eq!(bad.code, ErrorCode::AdapterProtocolIncompatible);
    }

    #[test]
    fn prepare_upload_validation_rejects_traversal_and_empty_manifest() {
        let info = LocalSendInfoDto {
            alias: "Peer".into(),
            version: "2.1".into(),
            device_model: None,
            device_type: None,
            fingerprint: "fp".into(),
            port: 53317,
            protocol: "https".into(),
            download: false,
        };
        let empty = PrepareUploadRequest {
            info: info.clone(),
            files: HashMap::new(),
        };
        assert_eq!(
            validate_prepare_upload_request(&empty).unwrap_err().code,
            ErrorCode::InvalidArgument
        );

        let evil = PrepareUploadRequest {
            info,
            files: HashMap::from([(
                "f1".into(),
                LocalSendFileDto {
                    id: "f1".into(),
                    file_name: "../etc/passwd".into(),
                    size: 10,
                    file_type: "text/plain".into(),
                    sha256: None,
                    preview: None,
                    metadata: None,
                },
            )]),
        };
        assert_eq!(
            validate_prepare_upload_request(&evil).unwrap_err().code,
            ErrorCode::PathTraversalRejected
        );
    }

    #[test]
    fn to_device_endpoint_maps_canonical_localsend_fields() {
        let peer = LocalSendPeer {
            alias: "Pixel".into(),
            version: "2.1".into(),
            device_model: Some("Android".into()),
            device_type: Some("mobile".into()),
            fingerprint: "abc123".into(),
            ip: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 55)),
            port: 53317,
            protocol: "https".into(),
            download: false,
            last_seen_at: 9999,
        };
        let ep = to_device_endpoint(&peer);
        assert_eq!(ep.protocol, ProtocolKind::Localsend);
        assert_eq!(ep.protocol_peer_id, "abc123");
        assert_eq!(ep.available_channels, vec![ChannelKind::LanDirect]);
        assert_eq!(
            ep.address_hint.as_deref(),
            Some("https://192.168.1.55:53317")
        );
        assert_eq!(ep.verification_hint.as_deref(), Some("abc123"));
        assert_eq!(ep.last_seen_at, 9999);
    }
}
