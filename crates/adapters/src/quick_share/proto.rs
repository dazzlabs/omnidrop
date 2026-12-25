//! Pure-Rust protobuf wire definitions and length-prefixed framing for
//! Quick Share / Nearby Connections / UKEY2 / D2D SecureMessage interoperability
//! (`specs/adapters.md` §5.2).

use std::io::ErrorKind;

use dazzdrop_core::{CoreError, CoreResult, ErrorCode};
use prost::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Maximum permitted length-prefixed Quick Share TCP frame size (`8 MiB`).
pub const MAX_QS_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// Maximum permitted items in an incoming Quick Share `IntroductionFrame`.
pub const MAX_QS_MANIFEST_ITEMS: usize = 10_000;

/// UKEY2 protocol version (`1`).
pub const UKEY2_VERSION: i32 = 1;

/// UKEY2 next protocol identifier for `D2DConnectionContextV1`.
pub const UKEY2_NEXT_PROTOCOL_AES_256_CBC_HMAC_SHA256: &str = "AES_256_CBC-HMAC_SHA256";

// =============================================================================
// Length-prefixed TCP framing (4-byte big-endian u32 length prefix)
// =============================================================================

/// Writes a 4-byte big-endian length-prefixed frame to `writer` and flushes.
pub async fn write_length_prefixed<W: AsyncWrite + Unpin>(
    writer: &mut W,
    payload: &[u8],
) -> CoreResult<()> {
    if payload.len() > MAX_QS_FRAME_BYTES {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "Quick Share outgoing frame length {} exceeds max {}",
                payload.len(),
                MAX_QS_FRAME_BYTES
            ),
        ));
    }

    let len_be = (payload.len() as u32).to_be_bytes();
    writer.write_all(&len_be).await.map_err(|e| {
        CoreError::new(
            ErrorCode::ConnectionReset,
            format!("failed writing Quick Share frame length prefix: {e}"),
        )
    })?;
    if !payload.is_empty() {
        writer.write_all(payload).await.map_err(|e| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("failed writing Quick Share frame payload: {e}"),
            )
        })?;
    }
    writer.flush().await.map_err(|e| {
        CoreError::new(
            ErrorCode::ConnectionReset,
            format!("failed flushing Quick Share frame: {e}"),
        )
    })?;
    Ok(())
}

/// Reads a 4-byte big-endian length-prefixed frame from `reader`, enforcing
/// [`MAX_QS_FRAME_BYTES`].
pub async fn read_length_prefixed<R: AsyncRead + Unpin>(reader: &mut R) -> CoreResult<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await.map_err(|e| {
        let code = match e.kind() {
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe => {
                ErrorCode::ConnectionReset
            }
            ErrorKind::TimedOut => ErrorCode::TimeoutTransferIdle,
            _ => ErrorCode::ConnectionReset,
        };
        CoreError::new(
            code,
            format!("failed reading Quick Share frame length prefix: {e}"),
        )
    })?;

    let frame_len = u32::from_be_bytes(len_buf) as usize;
    if frame_len > MAX_QS_FRAME_BYTES {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "Quick Share incoming frame length {frame_len} exceeds max {MAX_QS_FRAME_BYTES}"
            ),
        ));
    }

    let mut buf = vec![0u8; frame_len];
    if frame_len > 0 {
        reader.read_exact(&mut buf).await.map_err(|e| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("failed reading Quick Share frame payload ({frame_len} bytes): {e}"),
            )
        })?;
    }
    Ok(buf)
}

/// Encodes a protobuf [`Message`] into a byte vector.
pub fn encode_proto<M: Message>(msg: &M) -> Vec<u8> {
    msg.encode_to_vec()
}

/// Decodes a protobuf [`Message`] from a byte slice, mapping decode errors to
/// [`ErrorCode::ProtocolMalformedFrame`].
pub fn decode_proto<M: Message + Default>(bytes: &[u8], label: &str) -> CoreResult<M> {
    M::decode(bytes).map_err(|e| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("invalid Quick Share {label} protobuf: {e}"),
        )
    })
}

// =============================================================================
// UKEY2 Wire Messages (`ukey.proto`)
// =============================================================================

/// `Ukey2Message.Type` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum Ukey2MessageType {
    UnknownDoNotUse = 0,
    Alert = 1,
    ClientInit = 2,
    ServerInit = 3,
    ClientFinish = 4,
}

/// `Ukey2Alert.AlertType` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum Ukey2AlertType {
    BadMessage = 1,
    BadMessageType = 2,
    IncorrectMessage = 3,
    BadMessageData = 4,
    BadVersion = 100,
    BadRandom = 101,
    BadHandshakeCipher = 102,
    BadNextProtocol = 103,
    BadPublicKey = 104,
    InternalError = 200,
}

/// `Ukey2HandshakeCipher` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum Ukey2HandshakeCipher {
    Reserved = 0,
    P256Sha512 = 100,
    Curve25519Sha512 = 200,
}

/// Outer UKEY2 handshake envelope message.
#[derive(Clone, PartialEq, Message)]
pub struct Ukey2Message {
    #[prost(enumeration = "Ukey2MessageType", optional, tag = "1")]
    pub message_type: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub message_data: Option<Vec<u8>>,
}

/// UKEY2 handshake error alert payload.
#[derive(Clone, PartialEq, Message)]
pub struct Ukey2Alert {
    #[prost(enumeration = "Ukey2AlertType", optional, tag = "1")]
    pub r#type: Option<i32>,
    #[prost(string, optional, tag = "2")]
    pub error_message: Option<String>,
}

/// UKEY2 cipher commitment inside [`Ukey2ClientInit`].
#[derive(Clone, PartialEq, Message)]
pub struct CipherCommitment {
    #[prost(enumeration = "Ukey2HandshakeCipher", optional, tag = "1")]
    pub handshake_cipher: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub commitment: Option<Vec<u8>>,
}

/// UKEY2 message 1: client init carrying random nonce and SHA-512 commitment(s).
#[derive(Clone, PartialEq, Message)]
pub struct Ukey2ClientInit {
    #[prost(int32, optional, tag = "1")]
    pub version: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub random: Option<Vec<u8>>,
    #[prost(message, repeated, tag = "3")]
    pub cipher_commitments: Vec<CipherCommitment>,
    #[prost(string, optional, tag = "4")]
    pub next_protocol: Option<String>,
}

/// UKEY2 message 2: server init carrying random nonce and ephemeral public key.
#[derive(Clone, PartialEq, Message)]
pub struct Ukey2ServerInit {
    #[prost(int32, optional, tag = "1")]
    pub version: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub random: Option<Vec<u8>>,
    #[prost(enumeration = "Ukey2HandshakeCipher", optional, tag = "3")]
    pub handshake_cipher: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "4")]
    pub public_key: Option<Vec<u8>>,
}

/// UKEY2 message 3: client finished revealing the client's ephemeral public key.
#[derive(Clone, PartialEq, Message)]
pub struct Ukey2ClientFinished {
    #[prost(bytes = "vec", optional, tag = "1")]
    pub public_key: Option<Vec<u8>>,
}

/// `PublicKeyType` enum for [`GenericPublicKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum PublicKeyType {
    EcP256 = 1,
    Rsa2048 = 2,
    Dh2048Modp = 3,
}

/// Public key container exchanged during UKEY2.
#[derive(Clone, PartialEq, Message)]
pub struct GenericPublicKey {
    #[prost(enumeration = "PublicKeyType", tag = "1")]
    pub r#type: i32,
    #[prost(message, optional, tag = "2")]
    pub ec_p256_public_key: Option<EcP256PublicKey>,
}

/// Uncompressed NIST P-256 affine coordinates `(x, y)` in big-endian bytes.
#[derive(Clone, PartialEq, Message)]
pub struct EcP256PublicKey {
    #[prost(bytes = "vec", tag = "1")]
    pub x: Vec<u8>,
    #[prost(bytes = "vec", tag = "2")]
    pub y: Vec<u8>,
}

// =============================================================================
// D2D SecureMessage (`securemessage.proto` & `device_to_device_messages.proto`)
// =============================================================================

/// `SigScheme` enum values for `SecureMessage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum SigScheme {
    HmacSha256 = 1,
    EcdsaP256Sha256 = 2,
    Rsa2048Sha256 = 3,
}

/// `EncScheme` enum values for `SecureMessage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum EncScheme {
    None = 1,
    Aes256Cbc = 2,
}

/// Outer `SecureMessage` envelope carrying authenticated `HeaderAndBody` and HMAC signature.
#[derive(Clone, PartialEq, Message)]
pub struct SecureMessage {
    #[prost(bytes = "vec", tag = "1")]
    pub header_and_body: Vec<u8>,
    #[prost(bytes = "vec", tag = "2")]
    pub signature: Vec<u8>,
}

/// Authenticated header and encrypted ciphertext body inside [`SecureMessage`].
#[derive(Clone, PartialEq, Message)]
pub struct HeaderAndBody {
    #[prost(message, optional, tag = "1")]
    pub header: Option<Header>,
    #[prost(bytes = "vec", tag = "2")]
    pub body: Vec<u8>,
}

/// Cryptographic parameters header inside [`HeaderAndBody`].
#[derive(Clone, PartialEq, Message)]
pub struct Header {
    #[prost(enumeration = "SigScheme", tag = "1")]
    pub signature_scheme: i32,
    #[prost(enumeration = "EncScheme", tag = "2")]
    pub encryption_scheme: i32,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub verification_key_id: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "4")]
    pub decryption_key_id: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "5")]
    pub iv: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "6")]
    pub public_metadata: Option<Vec<u8>>,
    #[prost(uint32, optional, tag = "7")]
    pub associated_data_length: Option<u32>,
}

/// Inner D2D plaintext envelope with strictly monotonic sequence counter.
#[derive(Clone, PartialEq, Message)]
pub struct DeviceToDeviceMessage {
    #[prost(bytes = "vec", optional, tag = "1")]
    pub message: Option<Vec<u8>>,
    #[prost(int32, optional, tag = "2")]
    pub sequence_number: Option<i32>,
}

// =============================================================================
// Nearby Connections Offline Wire Formats (`offline_wire_formats.proto`)
// =============================================================================

/// `OfflineFrame.Version` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum OfflineFrameVersion {
    UnknownVersion = 0,
    V1 = 1,
}

/// `V1Frame.FrameType` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum V1FrameType {
    UnknownFrameType = 0,
    ConnectionRequest = 1,
    ConnectionResponse = 2,
    PayloadTransfer = 3,
    BandwidthUpgradeNegotiation = 4,
    KeepAlive = 5,
    Disconnection = 6,
    PairedKeyEncryption = 7,
}

/// Nearby Connections `OfflineFrame` outer envelope.
#[derive(Clone, PartialEq, Message)]
pub struct OfflineFrame {
    #[prost(enumeration = "OfflineFrameVersion", optional, tag = "1")]
    pub version: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub v1: Option<V1Frame>,
}

/// Nearby Connections v1 frame body.
#[derive(Clone, PartialEq, Message)]
pub struct V1Frame {
    #[prost(enumeration = "V1FrameType", optional, tag = "1")]
    pub r#type: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub connection_request: Option<ConnectionRequestFrame>,
    #[prost(message, optional, tag = "3")]
    pub connection_response: Option<ConnectionResponseFrame>,
    #[prost(message, optional, tag = "4")]
    pub payload_transfer: Option<PayloadTransferFrame>,
    #[prost(message, optional, tag = "6")]
    pub keep_alive: Option<KeepAliveFrame>,
    #[prost(message, optional, tag = "7")]
    pub disconnection: Option<DisconnectionFrame>,
}

/// Nearby Connections initial connection request sent by initiator before UKEY2.
#[derive(Clone, PartialEq, Message)]
pub struct ConnectionRequestFrame {
    #[prost(string, optional, tag = "1")]
    pub endpoint_id: Option<String>,
    #[prost(string, optional, tag = "2")]
    pub endpoint_name: Option<String>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub handshake_data: Option<Vec<u8>>,
    #[prost(int32, optional, tag = "4")]
    pub nonce: Option<i32>,
    #[prost(int32, repeated, tag = "5")]
    pub mediums: Vec<i32>,
    #[prost(bytes = "vec", optional, tag = "6")]
    pub endpoint_info: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "7")]
    pub medium_metadata: Option<Vec<u8>>,
    #[prost(int32, optional, tag = "8")]
    pub keep_alive_interval_millis: Option<i32>,
    #[prost(int32, optional, tag = "9")]
    pub keep_alive_timeout_millis: Option<i32>,
}

/// `ConnectionResponseFrame.ResponseStatus` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum NearbyConnectionResponseStatus {
    UnknownResponseStatus = 0,
    Accept = 1,
    Reject = 2,
}

/// Nearby Connections connection response frame exchanged right after UKEY2.
#[derive(Clone, PartialEq, Message)]
pub struct ConnectionResponseFrame {
    #[prost(int32, optional, tag = "1")]
    pub status: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub handshake_data: Option<Vec<u8>>,
    #[prost(enumeration = "NearbyConnectionResponseStatus", optional, tag = "3")]
    pub response: Option<i32>,
    #[prost(message, optional, tag = "4")]
    pub os_info: Option<OsInfo>,
    #[prost(int32, optional, tag = "5")]
    pub multiplex_socket_bitmask: Option<i32>,
    #[prost(int32, optional, tag = "6")]
    pub nearby_connections_version: Option<i32>,
    #[prost(int32, optional, tag = "7")]
    pub safe_to_disconnect_version: Option<i32>,
}

/// `OsInfo.OsType` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum OsType {
    UnknownOsType = 0,
    Android = 1,
    ChromeOs = 2,
    Windows = 3,
    Apple = 4,
    Linux = 5,
}

/// Peer operating system metadata in [`ConnectionResponseFrame`].
#[derive(Clone, PartialEq, Message)]
pub struct OsInfo {
    #[prost(enumeration = "OsType", optional, tag = "1")]
    pub r#type: Option<i32>,
}

/// `PayloadTransferFrame.PacketType` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum PacketType {
    UnknownPacketType = 0,
    Data = 1,
    Control = 2,
}

/// `PayloadHeader.PayloadType` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum PayloadType {
    UnknownPayloadType = 0,
    Bytes = 1,
    File = 2,
    Stream = 3,
}

/// `PayloadChunk.Flags` bitmask constants.
pub const PAYLOAD_CHUNK_FLAG_LAST_CHUNK: i32 = 1;

/// `PayloadTransferFrame.ControlMessage.EventType` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum PayloadControlEvent {
    UnknownEventType = 0,
    PayloadError = 1,
    PayloadCanceled = 2,
    PayloadReceivedAck = 3,
}

/// Nearby Connections payload transfer frame (carries both Quick Share `BYTES` control
/// frames and streaming `FILE` / `BYTES` data payloads).
#[derive(Clone, PartialEq, Message)]
pub struct PayloadTransferFrame {
    #[prost(enumeration = "PacketType", optional, tag = "1")]
    pub packet_type: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub payload_header: Option<PayloadHeader>,
    #[prost(message, optional, tag = "3")]
    pub payload_chunk: Option<PayloadChunk>,
    #[prost(message, optional, tag = "4")]
    pub control_message: Option<PayloadControlMessage>,
}

/// Payload identity and length header inside [`PayloadTransferFrame`].
#[derive(Clone, PartialEq, Message)]
pub struct PayloadHeader {
    #[prost(int64, optional, tag = "1")]
    pub id: Option<i64>,
    #[prost(enumeration = "PayloadType", optional, tag = "2")]
    pub r#type: Option<i32>,
    #[prost(int64, optional, tag = "3")]
    pub total_size: Option<i64>,
    #[prost(bool, optional, tag = "4")]
    pub is_sensitive: Option<bool>,
    #[prost(string, optional, tag = "5")]
    pub file_name: Option<String>,
    #[prost(string, optional, tag = "6")]
    pub parent_folder: Option<String>,
}

/// Streaming payload chunk inside [`PayloadTransferFrame`].
#[derive(Clone, PartialEq, Message)]
pub struct PayloadChunk {
    #[prost(int32, optional, tag = "1")]
    pub flags: Option<i32>,
    #[prost(int64, optional, tag = "2")]
    pub offset: Option<i64>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub body: Option<Vec<u8>>,
}

/// Payload-level control notification inside [`PayloadTransferFrame`].
#[derive(Clone, PartialEq, Message)]
pub struct PayloadControlMessage {
    #[prost(enumeration = "PayloadControlEvent", optional, tag = "1")]
    pub event: Option<i32>,
    #[prost(int64, optional, tag = "2")]
    pub offset: Option<i64>,
}

/// Nearby Connections keep-alive heartbeat frame.
#[derive(Clone, PartialEq, Message)]
pub struct KeepAliveFrame {
    #[prost(bool, optional, tag = "1")]
    pub ack: Option<bool>,
    #[prost(uint32, optional, tag = "2")]
    pub seq_num: Option<u32>,
}

/// Nearby Connections graceful disconnection frame.
#[derive(Clone, PartialEq, Message)]
pub struct DisconnectionFrame {
    #[prost(bool, optional, tag = "1")]
    pub request_safe_to_disconnect: Option<bool>,
    #[prost(bool, optional, tag = "2")]
    pub ack_safe_to_disconnect: Option<bool>,
}

// =============================================================================
// Quick Share Sharing Wire Protocol (`wire_format.proto`)
// =============================================================================

/// `SharingFrame.Version` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum SharingFrameVersion {
    UnknownVersion = 0,
    V1 = 1,
}

/// `SharingV1Frame.FrameType` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum SharingV1FrameType {
    UnknownFrameType = 0,
    Introduction = 1,
    Response = 2,
    PairedKeyEncryption = 3,
    PairedKeyResult = 4,
    CertificateInfo = 5,
    Cancel = 6,
    ProgressUpdate = 7,
}

/// Outer Quick Share sharing-layer frame carried inside a Nearby Connections `BYTES` payload.
#[derive(Clone, PartialEq, Message)]
pub struct SharingFrame {
    #[prost(enumeration = "SharingFrameVersion", optional, tag = "1")]
    pub version: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub v1: Option<SharingV1Frame>,
}

/// Quick Share v1 sharing-layer frame body.
#[derive(Clone, PartialEq, Message)]
pub struct SharingV1Frame {
    #[prost(enumeration = "SharingV1FrameType", optional, tag = "1")]
    pub r#type: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub introduction: Option<IntroductionFrame>,
    #[prost(message, optional, tag = "3")]
    pub connection_response: Option<SharingConnectionResponseFrame>,
    #[prost(message, optional, tag = "4")]
    pub paired_key_encryption: Option<PairedKeyEncryptionFrame>,
    #[prost(message, optional, tag = "5")]
    pub paired_key_result: Option<PairedKeyResultFrame>,
    #[prost(message, optional, tag = "7")]
    pub cancel_frame: Option<CancelFrame>,
}

/// Paired-key authentication frame (anonymous mode sends random placeholder bytes).
#[derive(Clone, PartialEq, Message)]
pub struct PairedKeyEncryptionFrame {
    #[prost(bytes = "vec", optional, tag = "1")]
    pub signed_data: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub secret_id_hash: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub optional_signed_data: Option<Vec<u8>>,
}

/// `PairedKeyResultFrame.Status` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum PairedKeyResultStatus {
    Unknown = 0,
    Success = 1,
    Fail = 2,
    Unable = 3,
}

/// Result of paired-key verification (`UNABLE` for anonymous local-only transfers).
#[derive(Clone, PartialEq, Message)]
pub struct PairedKeyResultFrame {
    #[prost(enumeration = "PairedKeyResultStatus", optional, tag = "1")]
    pub status: Option<i32>,
}

/// Offer manifest listing all files and text/URL items in a Quick Share transfer.
#[derive(Clone, PartialEq, Message)]
pub struct IntroductionFrame {
    #[prost(message, repeated, tag = "1")]
    pub file_metadata: Vec<FileMetadata>,
    #[prost(message, repeated, tag = "2")]
    pub text_metadata: Vec<TextMetadata>,
    #[prost(string, optional, tag = "3")]
    pub required_package: Option<String>,
}

/// `FileMetadata.Type` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum FileMetadataType {
    Unknown = 0,
    Image = 1,
    Video = 2,
    AndroidApp = 3,
    Audio = 4,
    Document = 5,
}

/// File item descriptor inside [`IntroductionFrame`].
#[derive(Clone, PartialEq, Message)]
pub struct FileMetadata {
    #[prost(string, optional, tag = "1")]
    pub name: Option<String>,
    #[prost(enumeration = "FileMetadataType", optional, tag = "2")]
    pub file_type: Option<i32>,
    #[prost(int64, optional, tag = "3")]
    pub payload_id: Option<i64>,
    #[prost(int64, optional, tag = "4")]
    pub size: Option<i64>,
    #[prost(string, optional, tag = "5")]
    pub mime_type: Option<String>,
    #[prost(int64, optional, tag = "6")]
    pub id: Option<i64>,
    #[prost(string, optional, tag = "7")]
    pub parent_folder: Option<String>,
}

/// `TextMetadata.Type` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum TextMetadataType {
    Unknown = 0,
    Text = 1,
    Url = 2,
    Address = 3,
    PhoneNumber = 4,
}

/// Text or URL item descriptor inside [`IntroductionFrame`].
#[derive(Clone, PartialEq, Message)]
pub struct TextMetadata {
    #[prost(string, optional, tag = "1")]
    pub text_title: Option<String>,
    #[prost(enumeration = "TextMetadataType", optional, tag = "2")]
    pub text_type: Option<i32>,
    #[prost(int64, optional, tag = "3")]
    pub payload_id: Option<i64>,
    #[prost(int64, optional, tag = "4")]
    pub size: Option<i64>,
    #[prost(int64, optional, tag = "5")]
    pub id: Option<i64>,
    #[prost(bool, optional, tag = "6")]
    pub sensitive_text: Option<bool>,
}

/// `SharingConnectionResponseFrame.Status` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum SharingConnectionResponseStatus {
    Unknown = 0,
    Accept = 1,
    Reject = 2,
    NotEnoughSpace = 3,
    UnsupportedAttachmentType = 4,
    TimedOut = 5,
}

/// Receiver acceptance or rejection response to an [`IntroductionFrame`].
#[derive(Clone, PartialEq, Message)]
pub struct SharingConnectionResponseFrame {
    #[prost(enumeration = "SharingConnectionResponseStatus", optional, tag = "1")]
    pub status: Option<i32>,
}

/// Mid-transfer cancellation notification frame.
#[derive(Clone, PartialEq, Message)]
pub struct CancelFrame {}

// =============================================================================
// Convenience builders for OfflineFrame / SharingFrame envelopes
// =============================================================================

/// Wraps a [`V1Frame`] in an [`OfflineFrame`] with `version = V1`.
pub fn offline_v1(v1: V1Frame) -> OfflineFrame {
    OfflineFrame {
        version: Some(OfflineFrameVersion::V1 as i32),
        v1: Some(v1),
    }
}

/// Builds a Nearby Connections `PayloadTransferFrame` carrying an inline `BYTES` payload
/// as a single `LAST_CHUNK` packet (used for Quick Share control frames and text/URL items).
pub fn offline_bytes_payload(payload_id: i64, bytes: Vec<u8>) -> OfflineFrame {
    let total_size = bytes.len() as i64;
    offline_v1(V1Frame {
        r#type: Some(V1FrameType::PayloadTransfer as i32),
        connection_request: None,
        connection_response: None,
        payload_transfer: Some(PayloadTransferFrame {
            packet_type: Some(PacketType::Data as i32),
            payload_header: Some(PayloadHeader {
                id: Some(payload_id),
                r#type: Some(PayloadType::Bytes as i32),
                total_size: Some(total_size),
                is_sensitive: None,
                file_name: None,
                parent_folder: None,
            }),
            payload_chunk: Some(PayloadChunk {
                flags: Some(PAYLOAD_CHUNK_FLAG_LAST_CHUNK),
                offset: Some(0),
                body: Some(bytes),
            }),
            control_message: None,
        }),
        keep_alive: None,
        disconnection: None,
    })
}

/// Wraps a [`SharingV1Frame`] in a [`SharingFrame`] (`version = V1`) and encodes it
/// into a Nearby Connections `BYTES` [`OfflineFrame`].
pub fn wrap_sharing_frame(payload_id: i64, frame: SharingV1Frame) -> OfflineFrame {
    let sharing = SharingFrame {
        version: Some(SharingFrameVersion::V1 as i32),
        v1: Some(frame),
    };
    offline_bytes_payload(payload_id, encode_proto(&sharing))
}

/// Infers a Quick Share [`FileMetadataType`] from a MIME type string.
pub fn file_type_from_mime(mime: &str) -> FileMetadataType {
    let lower = mime.to_ascii_lowercase();
    if lower.starts_with("image/") {
        FileMetadataType::Image
    } else if lower.starts_with("video/") {
        FileMetadataType::Video
    } else if lower.starts_with("audio/") {
        FileMetadataType::Audio
    } else if lower == "application/vnd.android.package-archive" {
        FileMetadataType::AndroidApp
    } else if lower.starts_with("text/")
        || lower == "application/pdf"
        || lower.contains("document")
        || lower.contains("spreadsheet")
        || lower.contains("presentation")
    {
        FileMetadataType::Document
    } else {
        FileMetadataType::Unknown
    }
}

/// Maps a [`SharingConnectionResponseStatus`] to a canonical DazzDrop [`ErrorCode`].
/// Returns `Ok(())` for [`SharingConnectionResponseStatus::Accept`].
pub fn map_sharing_response_status(status: SharingConnectionResponseStatus) -> CoreResult<()> {
    match status {
        SharingConnectionResponseStatus::Accept => Ok(()),
        SharingConnectionResponseStatus::Reject => Err(CoreError::new(
            ErrorCode::TransferRejectedByUser,
            "Quick Share peer rejected the incoming transfer",
        )),
        SharingConnectionResponseStatus::NotEnoughSpace => Err(CoreError::new(
            ErrorCode::StorageInsufficientSpace,
            "Quick Share peer reported insufficient storage space",
        )),
        SharingConnectionResponseStatus::UnsupportedAttachmentType => Err(CoreError::new(
            ErrorCode::AdapterCapabilityUnsupported,
            "Quick Share peer rejected an unsupported attachment type",
        )),
        SharingConnectionResponseStatus::TimedOut => Err(CoreError::new(
            ErrorCode::TimeoutOfferExpired,
            "Quick Share transfer offer timed out on peer",
        )),
        SharingConnectionResponseStatus::Unknown => Err(CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            "Quick Share peer returned an unknown connection response status",
        )),
    }
}

/// Maps a canonical DazzDrop [`ErrorCode`] to a Quick Share [`SharingConnectionResponseStatus`].
pub fn map_error_code_to_sharing_status(code: ErrorCode) -> SharingConnectionResponseStatus {
    match code {
        ErrorCode::StorageInsufficientSpace => SharingConnectionResponseStatus::NotEnoughSpace,
        ErrorCode::AdapterCapabilityUnsupported => {
            SharingConnectionResponseStatus::UnsupportedAttachmentType
        }
        ErrorCode::TimeoutOfferExpired => SharingConnectionResponseStatus::TimedOut,
        _ => SharingConnectionResponseStatus::Reject,
    }
}
