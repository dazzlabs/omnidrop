//! OmniDrop peer-to-peer wire framing types (`specs/protocol.md` §4).

use std::fmt;

use omnidrop_core::{CoreError, CoreResult, ErrorCode};
use serde::{Deserialize, Serialize};

/// Current OmniDrop wire protocol version negotiated during `HELLO` / `HELLO_ACK`.
pub const PROTOCOL_VERSION: u16 = 1;

/// Recommended default maximum chunk size (256 KiB) per `specs/protocol.md` §4.2.
pub const DEFAULT_MAX_CHUNK_BYTES: u32 = 256 * 1024;

/// Hard upper bound for a single wire chunk (4 MiB) per `specs/protocol.md` §4.2.
pub const MAX_CHUNK_BYTES_LIMIT: u32 = 4 * 1024 * 1024;

/// Wire frame kinds exchanged over an authenticated OmniDrop stream.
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
}

impl WireFrameKind {
    /// All canonical wire frame kinds.
    pub const ALL: [Self; 11] = [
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
