//! DazzDrop peer-to-peer wire framing, handshake payloads, and binary chunk
//! codecs (`specs/protocol.md` §4).

use std::fmt;

use dazzdrop_core::{CoreError, CoreResult, DeviceKind, ErrorCode, ItemKind, ItemThumbnail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::crypto::{AeadChannel, Sha256Hasher};

/// Current DazzDrop wire protocol version negotiated during `HELLO` / `HELLO_ACK`.
pub const PROTOCOL_VERSION: u16 = 1;

/// Recommended default maximum chunk size (256 KiB) per `specs/protocol.md` §4.2.
pub const DEFAULT_MAX_CHUNK_BYTES: u32 = 256 * 1024;

/// Hard upper bound for a single wire chunk (4 MiB) per `specs/protocol.md` §4.2.
pub const MAX_CHUNK_BYTES_LIMIT: u32 = 4 * 1024 * 1024;

/// Default binary file chunk size (256 KiB).
pub const DEFAULT_CHUNK_SIZE: usize = 256 * 1024;

/// Hard upper bound for any single wire frame payload (4 MiB).
pub const MAX_WIRE_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Fixed byte length of a plaintext wire frame header (`u8 kind + u32 len`).
pub const PLAIN_FRAME_HEADER_LEN: usize = 1 + 4;

/// Fixed byte length of an encrypted wire frame header (`u8 kind + u64 seq + u32 ct_len`).
pub const ENCRYPTED_FRAME_HEADER_LEN: usize = 1 + 8 + 4;

/// Poly1305 AEAD authentication tag overhead in bytes.
pub const AEAD_TAG_LEN: usize = 16;

const HANDSHAKE_TRANSCRIPT_DOMAIN: &[u8] = b"dazzdrop-v1-handshake-transcript";

/// Wire frame kinds exchanged over an DazzDrop peer-to-peer stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WireFrameKind {
    Hello,
    HelloAck,
    Offer,
    OfferAccept,
    OfferReject,
    Chunk,
    ItemDone,
    TransferFinish,
    TransferFinishAck,
    Cancel,
    Error,
    PairConfirm,
}

impl WireFrameKind {
    /// All canonical wire frame kinds.
    pub const ALL: [Self; 12] = [
        Self::Hello,
        Self::HelloAck,
        Self::Offer,
        Self::OfferAccept,
        Self::OfferReject,
        Self::Chunk,
        Self::ItemDone,
        Self::TransferFinish,
        Self::TransferFinishAck,
        Self::Cancel,
        Self::Error,
        Self::PairConfirm,
    ];

    /// Returns the canonical `SCREAMING_SNAKE_CASE` wire frame name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hello => "HELLO",
            Self::HelloAck => "HELLO_ACK",
            Self::Offer => "OFFER",
            Self::OfferAccept => "OFFER_ACCEPT",
            Self::OfferReject => "OFFER_REJECT",
            Self::Chunk => "CHUNK",
            Self::ItemDone => "ITEM_DONE",
            Self::TransferFinish => "TRANSFER_FINISH",
            Self::TransferFinishAck => "TRANSFER_FINISH_ACK",
            Self::Cancel => "CANCEL",
            Self::Error => "ERROR",
            Self::PairConfirm => "PAIR_CONFIRM",
        }
    }

    /// Returns the stable 1-byte wire tag for compact binary framing.
    pub const fn to_wire_byte(self) -> u8 {
        match self {
            Self::Hello => 1,
            Self::HelloAck => 2,
            Self::Offer => 3,
            Self::OfferAccept => 4,
            Self::OfferReject => 5,
            Self::Chunk => 6,
            Self::ItemDone => 7,
            Self::TransferFinish => 8,
            Self::TransferFinishAck => 9,
            Self::Cancel => 10,
            Self::Error => 11,
            Self::PairConfirm => 12,
        }
    }

    /// Parses a 1-byte compact wire tag into a [`WireFrameKind`].
    pub fn from_wire_byte(byte: u8) -> CoreResult<Self> {
        match byte {
            1 => Ok(Self::Hello),
            2 => Ok(Self::HelloAck),
            3 => Ok(Self::Offer),
            4 => Ok(Self::OfferAccept),
            5 => Ok(Self::OfferReject),
            6 => Ok(Self::Chunk),
            7 => Ok(Self::ItemDone),
            8 => Ok(Self::TransferFinish),
            9 => Ok(Self::TransferFinishAck),
            10 => Ok(Self::Cancel),
            11 => Ok(Self::Error),
            12 => Ok(Self::PairConfirm),
            other => Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("unknown wire frame kind tag 0x{other:02x}"),
            )),
        }
    }
}

impl fmt::Display for WireFrameKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Fixed header preceding every framed wire message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireFrameHeader {
    pub version: u16,
    pub kind: WireFrameKind,
    pub frame_seq: u64,
    pub payload_len: u32,
}

impl WireFrameHeader {
    /// Creates a new header pinned to [`PROTOCOL_VERSION`].
    pub const fn new(kind: WireFrameKind, frame_seq: u64, payload_len: u32) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            kind,
            frame_seq,
            payload_len,
        }
    }

    /// Validates protocol version compatibility and payload length bounds.
    pub fn validate(&self) -> CoreResult<()> {
        if self.version != PROTOCOL_VERSION {
            return Err(CoreError::new(
                ErrorCode::ProtocolVersionUnsupported,
                format!(
                    "unsupported wire protocol version {} (expected {})",
                    self.version, PROTOCOL_VERSION
                ),
            ));
        }
        if self.kind == WireFrameKind::Chunk && self.payload_len > MAX_CHUNK_BYTES_LIMIT {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!(
                    "chunk frame payload length {} exceeds limit {}",
                    self.payload_len, MAX_CHUNK_BYTES_LIMIT
                ),
            ));
        }
        Ok(())
    }
}

/// Purpose declared in an DazzDrop v1 `HELLO` handshake frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandshakePurpose {
    Transfer,
    Pair,
}

/// Unencrypted `HELLO` payload exchanged by both peers prior to session key derivation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloPayload {
    pub protocol_version: u16,
    pub device_id: String,
    pub display_name: String,
    pub device_kind: DeviceKind,
    pub identity_public_key: String,
    pub ephemeral_public_key: String,
    pub nonce: String,
    pub purpose: HandshakePurpose,
}

/// Encrypted `HELLO_ACK` payload carrying the peer's Base64-encoded Ed25519
/// signature over the handshake transcript hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloAckPayload {
    pub signature: String,
}

/// Single item metadata entry inside an [`OfferPayload`] (`specs/protocol.md` §4.2).
///
/// Local sender `source_path` is strictly excluded from the wire format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireOfferItem {
    pub item_id: String,
    pub kind: ItemKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<ItemThumbnail>,
}

/// Verified partial-staging resume state reported by a receiver for a single item
/// during an `dazzdrop` short-TTL resume handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireItemResumeState {
    pub item_id: String,
    pub verified_offset: u64,
    pub prefix_sha256: String,
}

/// Encrypted `OFFER` payload declaring the transfer manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferPayload {
    pub transfer_id: String,
    pub items: Vec<WireOfferItem>,
    pub total_bytes: u64,
    #[serde(default)]
    pub is_clipboard_snapshot: bool,
    /// Optional short-TTL resume token from an interrupted transfer to the same peer/channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_token: Option<String>,
}

/// Encrypted `OFFER_ACCEPT` payload sent by the receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferAcceptPayload {
    pub transfer_id: String,
    /// Optional subset of accepted `item_id`s (`None` means accept all items).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_item_ids: Option<Vec<String>>,
    /// Short-TTL resume token issued by the receiver for this transfer session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_token: Option<String>,
    /// Verified partial staging offsets available to resume when sender supplied a matching `resume_token`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resume_items: Vec<WireItemResumeState>,
}

/// Encrypted `OFFER_REJECT` payload sent by the receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferRejectPayload {
    pub transfer_id: String,
    pub reason_code: ErrorCode,
}

/// Encrypted `ITEM_DONE` payload sent after all binary chunks for an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDonePayload {
    pub transfer_id: String,
    pub item_id: String,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Encrypted `TRANSFER_FINISH` payload sent once all items complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferFinishPayload {
    pub transfer_id: String,
}

/// Encrypted `TRANSFER_FINISH_ACK` payload acknowledging transfer completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferFinishAckPayload {
    pub transfer_id: String,
}

/// Encrypted `CANCEL` payload aborting an in-progress transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelPayload {
    pub transfer_id: String,
    pub reason_code: ErrorCode,
}

/// `ERROR` payload reporting a canonical protocol or runtime error code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireErrorPayload {
    pub code: ErrorCode,
    pub message: String,
}

/// Encrypted `PAIR_CONFIRM` payload exchanged once users verify the SAS code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairConfirmPayload {
    pub pairing_id: String,
    pub approved: bool,
}

/// Computes the domain-separated SHA-256 handshake transcript hash over the
/// initiator's and responder's raw `HELLO` payload bytes.
pub fn compute_handshake_transcript_hash(
    init_hello_bytes: &[u8],
    resp_hello_bytes: &[u8],
) -> [u8; 32] {
    let mut hasher = Sha256Hasher::new();
    hasher.update(HANDSHAKE_TRANSCRIPT_DOMAIN);
    hasher.update(&(init_hello_bytes.len() as u32).to_be_bytes());
    hasher.update(init_hello_bytes);
    hasher.update(&(resp_hello_bytes.len() as u32).to_be_bytes());
    hasher.update(resp_hello_bytes);
    hasher.finalize_bytes()
}

/// Serializes a wire payload struct to compact JSON bytes.
pub fn encode_json_payload<T: Serialize>(value: &T) -> CoreResult<Vec<u8>> {
    serde_json::to_vec(value).map_err(|err| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("failed to serialize wire payload: {err}"),
        )
    })
}

/// Deserializes a wire payload struct from JSON bytes.
pub fn decode_json_payload<T: DeserializeOwned>(bytes: &[u8]) -> CoreResult<T> {
    serde_json::from_slice(bytes).map_err(|err| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("failed to deserialize wire payload: {err}"),
        )
    })
}

/// Encodes an unencrypted wire frame (`u8 kind + u32 be len + payload`).
///
/// Used ONLY for pre-handshake `HELLO` frames before session keys exist.
/// Enforces `payload.len() <= MAX_WIRE_FRAME_BYTES`.
pub fn encode_plain_frame(kind: WireFrameKind, payload: &[u8]) -> CoreResult<Vec<u8>> {
    if payload.len() > MAX_WIRE_FRAME_BYTES {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "plain frame payload length {} exceeds limit {}",
                payload.len(),
                MAX_WIRE_FRAME_BYTES
            ),
        ));
    }
    let len = u32::try_from(payload.len()).map_err(|_| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "plain frame payload length overflows u32",
        )
    })?;
    let mut out = Vec::with_capacity(PLAIN_FRAME_HEADER_LEN + payload.len());
    out.push(kind.to_wire_byte());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Decodes a 5-byte plaintext wire frame header into `(WireFrameKind, payload_len)`.
pub fn decode_plain_frame_header(
    header: &[u8; PLAIN_FRAME_HEADER_LEN],
) -> CoreResult<(WireFrameKind, usize)> {
    let kind = WireFrameKind::from_wire_byte(header[0])?;
    let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if len > MAX_WIRE_FRAME_BYTES {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("plain frame payload length {len} exceeds limit {MAX_WIRE_FRAME_BYTES}"),
        ));
    }
    Ok((kind, len))
}

/// Decodes a complete unencrypted wire frame (`u8 kind + u32 be len + payload`).
pub fn decode_plain_frame(frame_bytes: &[u8]) -> CoreResult<(WireFrameKind, Vec<u8>)> {
    if frame_bytes.len() < PLAIN_FRAME_HEADER_LEN {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "plain frame too short ({} bytes, minimum {})",
                frame_bytes.len(),
                PLAIN_FRAME_HEADER_LEN
            ),
        ));
    }
    let header: [u8; PLAIN_FRAME_HEADER_LEN] = frame_bytes[..PLAIN_FRAME_HEADER_LEN]
        .try_into()
        .expect("slice length checked above");
    let (kind, len) = decode_plain_frame_header(&header)?;
    let expected_total = PLAIN_FRAME_HEADER_LEN.checked_add(len).ok_or_else(|| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "plain frame total length overflow",
        )
    })?;
    if frame_bytes.len() != expected_total {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "plain frame byte length {} does not match header length {expected_total}",
                frame_bytes.len()
            ),
        ));
    }
    Ok((kind, frame_bytes[PLAIN_FRAME_HEADER_LEN..].to_vec()))
}

/// Encodes and AEAD-encrypts a wire frame using layout:
/// `u8 kind + u64 be seq + u32 be ct_len + ciphertext`, with AAD `[kind, seq_be]`.
///
/// Used for `HELLO_ACK` and all post-handshake messages and binary chunks.
pub fn encode_encrypted_frame(
    channel: &mut AeadChannel,
    kind: WireFrameKind,
    plaintext: &[u8],
) -> CoreResult<Vec<u8>> {
    if plaintext.len() > MAX_WIRE_FRAME_BYTES {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "encrypted frame plaintext length {} exceeds limit {}",
                plaintext.len(),
                MAX_WIRE_FRAME_BYTES
            ),
        ));
    }
    let seq = channel.next_send_seq();
    let aad = encrypted_frame_aad(kind.to_wire_byte(), seq);
    let (used_seq, ciphertext) = channel.encrypt(plaintext, &aad)?;
    debug_assert_eq!(used_seq, seq);

    let ct_len = u32::try_from(ciphertext.len()).map_err(|_| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "encrypted ciphertext length overflows u32",
        )
    })?;

    let mut out = Vec::with_capacity(ENCRYPTED_FRAME_HEADER_LEN + ciphertext.len());
    out.push(kind.to_wire_byte());
    out.extend_from_slice(&used_seq.to_be_bytes());
    out.extend_from_slice(&ct_len.to_be_bytes());
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decodes a 13-byte encrypted wire frame header into `(WireFrameKind, seq, ct_len)`.
pub fn decode_encrypted_frame_header(
    header: &[u8; ENCRYPTED_FRAME_HEADER_LEN],
) -> CoreResult<(WireFrameKind, u64, usize)> {
    let kind = WireFrameKind::from_wire_byte(header[0])?;
    let seq = u64::from_be_bytes([
        header[1], header[2], header[3], header[4], header[5], header[6], header[7], header[8],
    ]);
    let ct_len = u32::from_be_bytes([header[9], header[10], header[11], header[12]]) as usize;
    let max_ct = MAX_WIRE_FRAME_BYTES + AEAD_TAG_LEN;
    if ct_len < AEAD_TAG_LEN || ct_len > max_ct {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "encrypted frame ciphertext length {ct_len} outside [{AEAD_TAG_LEN}, {max_ct}]"
            ),
        ));
    }
    Ok((kind, seq, ct_len))
}

/// Decodes and AEAD-decrypts a complete encrypted wire frame
/// (`u8 kind + u64 be seq + u32 be ct_len + ciphertext`).
pub fn decode_encrypted_frame(
    channel: &mut AeadChannel,
    frame_bytes: &[u8],
) -> CoreResult<(WireFrameKind, Vec<u8>)> {
    if frame_bytes.len() < ENCRYPTED_FRAME_HEADER_LEN {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "encrypted frame too short ({} bytes, minimum {})",
                frame_bytes.len(),
                ENCRYPTED_FRAME_HEADER_LEN
            ),
        ));
    }
    let header: [u8; ENCRYPTED_FRAME_HEADER_LEN] = frame_bytes[..ENCRYPTED_FRAME_HEADER_LEN]
        .try_into()
        .expect("slice length checked above");
    let (kind, seq, ct_len) = decode_encrypted_frame_header(&header)?;
    let expected_total = ENCRYPTED_FRAME_HEADER_LEN
        .checked_add(ct_len)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "encrypted frame total length overflow",
            )
        })?;
    if frame_bytes.len() != expected_total {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "encrypted frame byte length {} does not match header length {expected_total}",
                frame_bytes.len()
            ),
        ));
    }
    let aad = encrypted_frame_aad(header[0], seq);
    let plaintext = channel.decrypt(seq, &frame_bytes[ENCRYPTED_FRAME_HEADER_LEN..], &aad)?;
    Ok((kind, plaintext))
}

#[inline]
fn encrypted_frame_aad(kind_byte: u8, seq: u64) -> [u8; 9] {
    let mut aad = [0u8; 9];
    aad[0] = kind_byte;
    aad[1..9].copy_from_slice(&seq.to_be_bytes());
    aad
}

/// Decoded binary file chunk payload carrying raw unencoded data bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkBody {
    pub transfer_id: String,
    pub item_id: String,
    pub offset: u64,
    pub data: Vec<u8>,
}

/// Encodes a binary file chunk body with zero Base64 overhead:
/// `u32 be transfer_id_len + transfer_id + u32 be item_id_len + item_id + u64 be offset + raw data`.
pub fn encode_chunk_body(transfer_id: &str, item_id: &str, offset: u64, data: &[u8]) -> Vec<u8> {
    let tid_bytes = transfer_id.as_bytes();
    let iid_bytes = item_id.as_bytes();
    let tid_len = u32::try_from(tid_bytes.len()).expect("transfer_id length fits in u32");
    let iid_len = u32::try_from(iid_bytes.len()).expect("item_id length fits in u32");

    let mut out = Vec::with_capacity(4 + tid_bytes.len() + 4 + iid_bytes.len() + 8 + data.len());
    out.extend_from_slice(&tid_len.to_be_bytes());
    out.extend_from_slice(tid_bytes);
    out.extend_from_slice(&iid_len.to_be_bytes());
    out.extend_from_slice(iid_bytes);
    out.extend_from_slice(&offset.to_be_bytes());
    out.extend_from_slice(data);
    out
}

/// Decodes a compact binary file chunk body into [`ChunkBody`].
pub fn decode_chunk_body(bytes: &[u8]) -> CoreResult<ChunkBody> {
    let mut pos = 0usize;

    let tid_len = read_be_u32(bytes, &mut pos, "transfer_id_len")? as usize;
    if tid_len == 0 {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "chunk transfer_id must not be empty",
        ));
    }
    let tid_slice = read_slice(bytes, &mut pos, tid_len, "transfer_id")?;
    let transfer_id = std::str::from_utf8(tid_slice)
        .map_err(|_| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "chunk transfer_id is not valid UTF-8",
            )
        })?
        .to_owned();

    let iid_len = read_be_u32(bytes, &mut pos, "item_id_len")? as usize;
    if iid_len == 0 {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "chunk item_id must not be empty",
        ));
    }
    let iid_slice = read_slice(bytes, &mut pos, iid_len, "item_id")?;
    let item_id = std::str::from_utf8(iid_slice)
        .map_err(|_| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "chunk item_id is not valid UTF-8",
            )
        })?
        .to_owned();

    let offset_slice = read_slice(bytes, &mut pos, 8, "offset")?;
    let offset = u64::from_be_bytes([
        offset_slice[0],
        offset_slice[1],
        offset_slice[2],
        offset_slice[3],
        offset_slice[4],
        offset_slice[5],
        offset_slice[6],
        offset_slice[7],
    ]);

    let data = bytes[pos..].to_vec();
    Ok(ChunkBody {
        transfer_id,
        item_id,
        offset,
        data,
    })
}

fn read_be_u32(bytes: &[u8], pos: &mut usize, field: &str) -> CoreResult<u32> {
    let slice = read_slice(bytes, pos, 4, field)?;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_slice<'a>(
    bytes: &'a [u8],
    pos: &mut usize,
    len: usize,
    field: &str,
) -> CoreResult<&'a [u8]> {
    let end = pos.checked_add(len).ok_or_else(|| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("chunk length overflow reading {field}"),
        )
    })?;
    let slice = bytes.get(*pos..end).ok_or_else(|| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("truncated chunk payload while reading {field}"),
        )
    })?;
    *pos = end;
    Ok(slice)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{derive_session_keys, EphemeralKeypair, HandshakeRole, IdentityKeypair};

    #[test]
    fn wire_frame_kind_byte_roundtrip() {
        for kind in WireFrameKind::ALL {
            let b = kind.to_wire_byte();
            assert_eq!(WireFrameKind::from_wire_byte(b).unwrap(), kind);
        }
        assert_eq!(
            WireFrameKind::from_wire_byte(0).unwrap_err().code,
            ErrorCode::ProtocolMalformedFrame
        );
        assert_eq!(
            WireFrameKind::from_wire_byte(255).unwrap_err().code,
            ErrorCode::ProtocolMalformedFrame
        );
    }

    #[test]
    fn plain_frame_roundtrip_and_bounds_check() {
        let hello = HelloPayload {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-1".into(),
            display_name: "MacBook".into(),
            device_kind: DeviceKind::Desktop,
            identity_public_key: "pk-1".into(),
            ephemeral_public_key: "eph-1".into(),
            nonce: "nonce-1".into(),
            purpose: HandshakePurpose::Transfer,
        };
        let payload = encode_json_payload(&hello).unwrap();
        let framed = encode_plain_frame(WireFrameKind::Hello, &payload).unwrap();
        let (kind, decoded_payload) = decode_plain_frame(&framed).unwrap();
        assert_eq!(kind, WireFrameKind::Hello);
        let hello_back: HelloPayload = decode_json_payload(&decoded_payload).unwrap();
        assert_eq!(hello_back, hello);

        // Truncated frame rejected
        assert_eq!(
            decode_plain_frame(&framed[..3]).unwrap_err().code,
            ErrorCode::ProtocolMalformedFrame
        );
        assert_eq!(
            decode_plain_frame(&framed[..framed.len() - 1])
                .unwrap_err()
                .code,
            ErrorCode::ProtocolMalformedFrame
        );

        // Trailing garbage rejected
        let mut with_extra = framed.clone();
        with_extra.push(0x99);
        assert_eq!(
            decode_plain_frame(&with_extra).unwrap_err().code,
            ErrorCode::ProtocolMalformedFrame
        );

        // Oversized payload rejected
        let oversized = vec![0u8; MAX_WIRE_FRAME_BYTES + 1];
        assert_eq!(
            encode_plain_frame(WireFrameKind::Hello, &oversized)
                .unwrap_err()
                .code,
            ErrorCode::ProtocolMalformedFrame
        );
    }

    #[test]
    fn full_handshake_and_encrypted_frame_roundtrip_with_tamper_and_replay_rejection() {
        let init_id = IdentityKeypair::generate();
        let resp_id = IdentityKeypair::generate();
        let init_eph = EphemeralKeypair::generate();
        let resp_eph = EphemeralKeypair::generate();

        let init_hello = HelloPayload {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-init".into(),
            display_name: "Alice Mac".into(),
            device_kind: DeviceKind::Desktop,
            identity_public_key: init_id.public_key_b64(),
            ephemeral_public_key: init_eph.public_key_b64(),
            nonce: "init-nonce-123".into(),
            purpose: HandshakePurpose::Transfer,
        };
        let resp_hello = HelloPayload {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-resp".into(),
            display_name: "Bob iPhone".into(),
            device_kind: DeviceKind::Mobile,
            identity_public_key: resp_id.public_key_b64(),
            ephemeral_public_key: resp_eph.public_key_b64(),
            nonce: "resp-nonce-456".into(),
            purpose: HandshakePurpose::Transfer,
        };

        let init_hello_bytes = encode_json_payload(&init_hello).unwrap();
        let resp_hello_bytes = encode_json_payload(&resp_hello).unwrap();
        let transcript = compute_handshake_transcript_hash(&init_hello_bytes, &resp_hello_bytes);

        let init_shared = init_eph.diffie_hellman(
            crate::crypto::decode_public_key_b64(&resp_hello.ephemeral_public_key).unwrap(),
        );
        let resp_shared = resp_eph.diffie_hellman(
            crate::crypto::decode_public_key_b64(&init_hello.ephemeral_public_key).unwrap(),
        );
        assert_eq!(init_shared, resp_shared);

        let init_keys =
            derive_session_keys(&init_shared, &transcript, HandshakeRole::Initiator).unwrap();
        let resp_keys =
            derive_session_keys(&resp_shared, &transcript, HandshakeRole::Responder).unwrap();

        let mut init_ch = AeadChannel::new(&init_keys);
        let mut resp_ch = AeadChannel::new(&resp_keys);
        assert_eq!(init_ch.sas_code(), resp_ch.sas_code());

        // Exchange encrypted HelloAck proving identity possession
        let init_ack = HelloAckPayload {
            signature: init_id.sign_b64(&transcript),
        };
        let ack_frame = encode_encrypted_frame(
            &mut init_ch,
            WireFrameKind::HelloAck,
            &encode_json_payload(&init_ack).unwrap(),
        )
        .unwrap();
        let (kind, ack_pt) = decode_encrypted_frame(&mut resp_ch, &ack_frame).unwrap();
        assert_eq!(kind, WireFrameKind::HelloAck);
        let ack_back: HelloAckPayload = decode_json_payload(&ack_pt).unwrap();
        IdentityKeypair::verify_signature_b64(
            &init_hello.identity_public_key,
            &transcript,
            &ack_back.signature,
        )
        .unwrap();

        // Replay of ack_frame rejected
        assert_eq!(
            decode_encrypted_frame(&mut resp_ch, &ack_frame)
                .unwrap_err()
                .code,
            ErrorCode::ProtocolMalformedFrame
        );

        // Exchange Offer and test kind-byte AAD tampering
        let offer = OfferPayload {
            transfer_id: "tr-99".into(),
            items: vec![WireOfferItem {
                item_id: "item-1".into(),
                kind: ItemKind::File,
                name: "photo.jpg".into(),
                relative_path: Some("vacation/photo.jpg".into()),
                size_bytes: 1024,
                mime_type: Some("image/jpeg".into()),
                inline_text: None,
                sha256: Some("abc".into()),
                thumbnail: None,
            }],
            total_bytes: 1024,
            is_clipboard_snapshot: false,
            resume_token: None,
        };
        let offer_frame = encode_encrypted_frame(
            &mut init_ch,
            WireFrameKind::Offer,
            &encode_json_payload(&offer).unwrap(),
        )
        .unwrap();

        // Flipping frame kind byte breaks AAD verification
        let mut tampered_kind = offer_frame.clone();
        tampered_kind[0] = WireFrameKind::Cancel.to_wire_byte();
        assert_eq!(
            decode_encrypted_frame(&mut resp_ch, &tampered_kind)
                .unwrap_err()
                .code,
            ErrorCode::AuthHandshakeFailed
        );

        // Original unmodified offer frame still decrypts cleanly
        let (offer_kind, offer_pt) = decode_encrypted_frame(&mut resp_ch, &offer_frame).unwrap();
        assert_eq!(offer_kind, WireFrameKind::Offer);
        let offer_back: OfferPayload = decode_json_payload(&offer_pt).unwrap();
        assert_eq!(offer_back, offer);

        // Responder replies with OfferAccept
        let accept = OfferAcceptPayload {
            transfer_id: "tr-99".into(),
            accepted_item_ids: None,
            resume_token: None,
            resume_items: Vec::new(),
        };
        let accept_frame = encode_encrypted_frame(
            &mut resp_ch,
            WireFrameKind::OfferAccept,
            &encode_json_payload(&accept).unwrap(),
        )
        .unwrap();
        let (accept_kind, accept_pt) = decode_encrypted_frame(&mut init_ch, &accept_frame).unwrap();
        assert_eq!(accept_kind, WireFrameKind::OfferAccept);
        assert_eq!(
            decode_json_payload::<OfferAcceptPayload>(&accept_pt).unwrap(),
            accept
        );
    }

    #[test]
    fn binary_chunk_codec_roundtrip_and_malformed_rejection() {
        let raw_data: Vec<u8> = (0..1024).map(|i| (i % 256) as u8).collect();
        let encoded = encode_chunk_body("tr-42", "item-7", 65_536, &raw_data);
        // Zero base64 overhead: exact size is 4 + 5 + 4 + 6 + 8 + 1024 = 1051 bytes
        assert_eq!(encoded.len(), 4 + 5 + 4 + 6 + 8 + raw_data.len());

        let decoded = decode_chunk_body(&encoded).unwrap();
        assert_eq!(decoded.transfer_id, "tr-42");
        assert_eq!(decoded.item_id, "item-7");
        assert_eq!(decoded.offset, 65_536);
        assert_eq!(decoded.data, raw_data);

        // Empty chunk payload (0-byte file) is valid
        let empty = encode_chunk_body("tr-42", "item-empty", 0, &[]);
        let empty_decoded = decode_chunk_body(&empty).unwrap();
        assert!(empty_decoded.data.is_empty());

        // Malformed / truncated / empty-id chunks rejected cleanly
        assert_eq!(
            decode_chunk_body(&[]).unwrap_err().code,
            ErrorCode::ProtocolMalformedFrame
        );
        assert_eq!(
            decode_chunk_body(&encoded[..10]).unwrap_err().code,
            ErrorCode::ProtocolMalformedFrame
        );
        let empty_tid = encode_chunk_body("", "item-1", 0, b"hi");
        assert_eq!(
            decode_chunk_body(&empty_tid).unwrap_err().code,
            ErrorCode::ProtocolMalformedFrame
        );
        let empty_iid = encode_chunk_body("tr-1", "", 0, b"hi");
        assert_eq!(
            decode_chunk_body(&empty_iid).unwrap_err().code,
            ErrorCode::ProtocolMalformedFrame
        );
    }

    #[test]
    fn all_concrete_wire_payloads_json_roundtrip() {
        let reject = OfferRejectPayload {
            transfer_id: "tr-1".into(),
            reason_code: ErrorCode::TransferRejectedByUser,
        };
        assert_eq!(
            decode_json_payload::<OfferRejectPayload>(&encode_json_payload(&reject).unwrap())
                .unwrap(),
            reject
        );

        let item_done = ItemDonePayload {
            transfer_id: "tr-1".into(),
            item_id: "item-1".into(),
            sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
            size_bytes: 0,
        };
        assert_eq!(
            decode_json_payload::<ItemDonePayload>(&encode_json_payload(&item_done).unwrap())
                .unwrap(),
            item_done
        );

        let finish = TransferFinishPayload {
            transfer_id: "tr-1".into(),
        };
        assert_eq!(
            decode_json_payload::<TransferFinishPayload>(&encode_json_payload(&finish).unwrap())
                .unwrap(),
            finish
        );

        let finish_ack = TransferFinishAckPayload {
            transfer_id: "tr-1".into(),
        };
        assert_eq!(
            decode_json_payload::<TransferFinishAckPayload>(
                &encode_json_payload(&finish_ack).unwrap()
            )
            .unwrap(),
            finish_ack
        );

        let cancel = CancelPayload {
            transfer_id: "tr-1".into(),
            reason_code: ErrorCode::TransferCancelledLocal,
        };
        assert_eq!(
            decode_json_payload::<CancelPayload>(&encode_json_payload(&cancel).unwrap()).unwrap(),
            cancel
        );

        let err_payload = WireErrorPayload {
            code: ErrorCode::ProtocolVersionUnsupported,
            message: "unsupported version".into(),
        };
        assert_eq!(
            decode_json_payload::<WireErrorPayload>(&encode_json_payload(&err_payload).unwrap())
                .unwrap(),
            err_payload
        );

        let pair_confirm = PairConfirmPayload {
            pairing_id: "pair-1".into(),
            approved: true,
        };
        assert_eq!(
            decode_json_payload::<PairConfirmPayload>(&encode_json_payload(&pair_confirm).unwrap())
                .unwrap(),
            pair_confirm
        );
    }
}
