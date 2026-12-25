//! `D2DConnectionContextV1` authenticated encryption channel (AES-256-CBC + HMAC-SHA256)
//! derived from a completed UKEY2 P-256 handshake (`specs/adapters.md` §5.2).

use std::fmt;

use aes::Aes256;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use dazzdrop_core::{CoreError, CoreResult, ErrorCode};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::quick_share::proto::{
    decode_proto, encode_proto, DeviceToDeviceMessage, EncScheme, Header, HeaderAndBody,
    SecureMessage, SigScheme,
};

type Aes256CbcEnc = cbc::Encryptor<Aes256>;
type Aes256CbcDec = cbc::Decryptor<Aes256>;
type HmacSha256 = Hmac<Sha256>;

const AES_256_KEY_LEN: usize = 32;
const AES_CBC_IV_LEN: usize = 16;
const HMAC_SHA256_LEN: usize = 32;

/// Endpoint role in the UKEY2 / D2D session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum D2DRole {
    Initiator,
    Responder,
}

struct ZeroizedBytes([u8; 32]);

impl Drop for ZeroizedBytes {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

/// Outgoing half of a [`D2DChannel`] (AES-256-CBC encryption + HMAC-SHA256 signing).
pub struct D2DEncoder {
    enc_key: [u8; AES_256_KEY_LEN],
    mac_key: [u8; AES_256_KEY_LEN],
    encode_seq: i32,
}

impl fmt::Debug for D2DEncoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("D2DEncoder")
            .field("encode_seq", &self.encode_seq)
            .field("keys", &"[redacted]")
            .finish()
    }
}

impl Drop for D2DEncoder {
    fn drop(&mut self) {
        self.enc_key.fill(0);
        self.mac_key.fill(0);
    }
}

impl D2DEncoder {
    /// Returns the last outgoing sequence number emitted.
    pub fn encode_seq(&self) -> i32 {
        self.encode_seq
    }

    /// Encrypts and authenticates `plaintext` into a `SecureMessage` wire frame,
    /// advancing the outgoing sequence number monotonically.
    pub fn encrypt(&mut self, plaintext: &[u8]) -> CoreResult<Vec<u8>> {
        let next_seq = self.encode_seq.checked_add(1).ok_or_else(|| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "D2D outgoing sequence counter exhausted",
            )
        })?;

        let d2d_msg = DeviceToDeviceMessage {
            message: Some(plaintext.to_vec()),
            sequence_number: Some(next_seq),
        };
        let d2d_bytes = encode_proto(&d2d_msg);

        let mut iv = [0u8; AES_CBC_IV_LEN];
        OsRng.fill_bytes(&mut iv);

        let ciphertext = Aes256CbcEnc::new((&self.enc_key).into(), (&iv).into())
            .encrypt_padded_vec_mut::<Pkcs7>(&d2d_bytes);

        let header_and_body = HeaderAndBody {
            header: Some(Header {
                signature_scheme: SigScheme::HmacSha256 as i32,
                encryption_scheme: EncScheme::Aes256Cbc as i32,
                verification_key_id: None,
                decryption_key_id: None,
                iv: Some(iv.to_vec()),
                public_metadata: None,
                associated_data_length: None,
            }),
            body: ciphertext,
        };
        let header_and_body_bytes = encode_proto(&header_and_body);

        let mut mac = HmacSha256::new_from_slice(&self.mac_key).map_err(|e| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                format!("failed initializing D2D HMAC-SHA256: {e}"),
            )
        })?;
        mac.update(&header_and_body_bytes);
        let signature = mac.finalize().into_bytes().to_vec();

        let secure_msg = SecureMessage {
            header_and_body: header_and_body_bytes,
            signature,
        };

        self.encode_seq = next_seq;
        Ok(encode_proto(&secure_msg))
    }
}

/// Incoming half of a [`D2DChannel`] (HMAC-SHA256 verification + AES-256-CBC decryption).
pub struct D2DDecoder {
    enc_key: [u8; AES_256_KEY_LEN],
    mac_key: [u8; AES_256_KEY_LEN],
    decode_seq: i32,
}

impl fmt::Debug for D2DDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("D2DDecoder")
            .field("decode_seq", &self.decode_seq)
            .field("keys", &"[redacted]")
            .finish()
    }
}

impl Drop for D2DDecoder {
    fn drop(&mut self) {
        self.enc_key.fill(0);
        self.mac_key.fill(0);
    }
}

impl D2DDecoder {
    /// Returns the last incoming sequence number verified.
    pub fn decode_seq(&self) -> i32 {
        self.decode_seq
    }

    /// Verifies the HMAC-SHA256 tag, decrypts AES-256-CBC, and enforces strict
    /// monotonic incoming sequence ordering (`decode_seq + 1`).
    ///
    /// Rejects HMAC tampering, malformed padding, or replayed / out-of-order
    /// sequence numbers with [`ErrorCode::AuthHandshakeFailed`] without advancing
    /// internal sequence state.
    pub fn decrypt(&mut self, frame: &[u8]) -> CoreResult<Vec<u8>> {
        let secure_msg: SecureMessage = decode_proto(frame, "SecureMessage")
            .map_err(|e| CoreError::new(ErrorCode::AuthHandshakeFailed, e.message))?;

        if secure_msg.signature.len() != HMAC_SHA256_LEN {
            return Err(CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "D2D SecureMessage HMAC signature has invalid length",
            ));
        }

        let mut mac = HmacSha256::new_from_slice(&self.mac_key).map_err(|e| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                format!("failed initializing D2D HMAC-SHA256 verifier: {e}"),
            )
        })?;
        mac.update(&secure_msg.header_and_body);
        mac.verify_slice(&secure_msg.signature).map_err(|_| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "D2D SecureMessage HMAC-SHA256 verification failed",
            )
        })?;

        let header_and_body: HeaderAndBody =
            decode_proto(&secure_msg.header_and_body, "HeaderAndBody")
                .map_err(|e| CoreError::new(ErrorCode::AuthHandshakeFailed, e.message))?;

        let header = header_and_body.header.ok_or_else(|| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "D2D HeaderAndBody missing Header",
            )
        })?;
        if header.signature_scheme != SigScheme::HmacSha256 as i32
            || header.encryption_scheme != EncScheme::Aes256Cbc as i32
        {
            return Err(CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                format!(
                    "unsupported D2D schemes (sig={}, enc={})",
                    header.signature_scheme, header.encryption_scheme
                ),
            ));
        }

        let iv_bytes = header.iv.ok_or_else(|| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "D2D SecureMessage header missing IV",
            )
        })?;
        let iv: [u8; AES_CBC_IV_LEN] = iv_bytes.try_into().map_err(|_| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "D2D SecureMessage IV must be 16 bytes",
            )
        })?;

        let d2d_bytes = Aes256CbcDec::new((&self.enc_key).into(), (&iv).into())
            .decrypt_padded_vec_mut::<Pkcs7>(&header_and_body.body)
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::AuthHandshakeFailed,
                    "D2D SecureMessage AES-256-CBC decryption failed",
                )
            })?;

        let d2d_msg: DeviceToDeviceMessage = decode_proto(&d2d_bytes, "DeviceToDeviceMessage")
            .map_err(|e| CoreError::new(ErrorCode::AuthHandshakeFailed, e.message))?;

        let expected_seq = self.decode_seq.checked_add(1).ok_or_else(|| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "D2D incoming sequence counter exhausted",
            )
        })?;
        let actual_seq = d2d_msg.sequence_number.ok_or_else(|| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "D2D message missing sequence_number",
            )
        })?;
        if actual_seq != expected_seq {
            return Err(CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                format!(
                    "D2D sequence mismatch (expected {expected_seq}, got {actual_seq}): replay or reordering rejected"
                ),
            ));
        }

        self.decode_seq = expected_seq;
        Ok(d2d_msg.message.unwrap_or_default())
    }
}

/// Stateful `D2DConnectionContextV1` authenticated encryption channel.
///
/// Uses distinct directional AES-256-CBC encryption keys and HMAC-SHA256 signing
/// keys derived from UKEY2 `next_secret`, with strictly monotonic per-direction
/// sequence numbers (`1, 2, 3, ...`) rejecting replay, reordering, or tampering.
pub struct D2DChannel {
    role: D2DRole,
    encoder: D2DEncoder,
    decoder: D2DDecoder,
    pin_code: String,
    auth_string: ZeroizedBytes,
}

impl fmt::Debug for D2DChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("D2DChannel")
            .field("role", &self.role)
            .field("encode_seq", &self.encoder.encode_seq)
            .field("decode_seq", &self.decoder.decode_seq)
            .field("keys", &"[redacted]")
            .finish()
    }
}

impl D2DChannel {
    /// Derives `D2DConnectionContextV1` directional encryption and MAC keys from
    /// UKEY2 `next_secret` and binds the shared `auth_string` and 4-digit `pin_code`.
    pub fn from_ukey2_secrets(
        role: D2DRole,
        next_secret: &[u8; 32],
        auth_string: [u8; 32],
        pin_code: String,
    ) -> CoreResult<Self> {
        let d2d_salt = Sha256::digest(b"D2D");
        let hkdf_d2d = Hkdf::<Sha256>::new(Some(&d2d_salt), next_secret);

        let mut client_key = [0u8; AES_256_KEY_LEN];
        let mut server_key = [0u8; AES_256_KEY_LEN];
        hkdf_d2d.expand(b"client", &mut client_key).map_err(|e| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                format!("failed deriving D2D client key: {e}"),
            )
        })?;
        hkdf_d2d.expand(b"server", &mut server_key).map_err(|e| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                format!("failed deriving D2D server key: {e}"),
            )
        })?;

        let (client_enc, client_mac) = derive_secure_message_keys(&client_key)?;
        let (server_enc, server_mac) = derive_secure_message_keys(&server_key)?;
        client_key.fill(0);
        server_key.fill(0);

        let (encode_enc_key, encode_mac_key, decode_enc_key, decode_mac_key) = match role {
            D2DRole::Initiator => (client_enc, client_mac, server_enc, server_mac),
            D2DRole::Responder => (server_enc, server_mac, client_enc, client_mac),
        };

        Ok(Self {
            role,
            encoder: D2DEncoder {
                enc_key: encode_enc_key,
                mac_key: encode_mac_key,
                encode_seq: 0,
            },
            decoder: D2DDecoder {
                enc_key: decode_enc_key,
                mac_key: decode_mac_key,
                decode_seq: 0,
            },
            pin_code,
            auth_string: ZeroizedBytes(auth_string),
        })
    }

    /// Returns the deterministic 4-digit verification PIN (`"0000".."9999"`)
    /// derived from the UKEY2 handshake authentication string.
    pub fn pin_code(&self) -> &str {
        &self.pin_code
    }

    /// Returns the raw 32-byte UKEY2 authentication string.
    pub fn auth_string(&self) -> &[u8; 32] {
        &self.auth_string.0
    }

    /// Returns whether this channel is the Initiator or Responder side.
    pub fn role(&self) -> D2DRole {
        self.role
    }

    /// Returns the last sequence number used for outgoing encryption.
    pub fn encode_seq(&self) -> i32 {
        self.encoder.encode_seq
    }

    /// Returns the last sequence number verified on incoming decryption.
    pub fn decode_seq(&self) -> i32 {
        self.decoder.decode_seq
    }

    /// Encrypts and authenticates `plaintext` into a `SecureMessage` wire frame.
    pub fn encrypt(&mut self, plaintext: &[u8]) -> CoreResult<Vec<u8>> {
        self.encoder.encrypt(plaintext)
    }

    /// Verifies, decrypts, and checks strict monotonic sequencing of `frame`.
    pub fn decrypt(&mut self, frame: &[u8]) -> CoreResult<Vec<u8>> {
        self.decoder.decrypt(frame)
    }

    /// Splits this channel into independent full-duplex `(D2DEncoder, D2DDecoder)` halves.
    pub fn split(self) -> (D2DEncoder, D2DDecoder) {
        (self.encoder, self.decoder)
    }
}

/// Derives separate AES-256-CBC encryption and HMAC-SHA256 signing subkeys
/// matching `SecureMessage` (`salt = SHA256("SecureMessage")`, `info = "ENC:2"` / `"SIG:1"`).
fn derive_secure_message_keys(
    master_key: &[u8; AES_256_KEY_LEN],
) -> CoreResult<([u8; AES_256_KEY_LEN], [u8; AES_256_KEY_LEN])> {
    let sm_salt = Sha256::digest(b"SecureMessage");
    let hkdf = Hkdf::<Sha256>::new(Some(&sm_salt), master_key);

    let mut enc_key = [0u8; AES_256_KEY_LEN];
    let mut mac_key = [0u8; AES_256_KEY_LEN];
    hkdf.expand(b"ENC:2", &mut enc_key).map_err(|e| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!("failed deriving D2D ENC subkey: {e}"),
        )
    })?;
    hkdf.expand(b"SIG:1", &mut mac_key).map_err(|e| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!("failed deriving D2D SIG subkey: {e}"),
        )
    })?;
    Ok((enc_key, mac_key))
}
