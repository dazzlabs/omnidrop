//! Real UKEY2 (P-256 ECDH + SHA-512 commitment + HKDF-SHA256) handshake for
//! Quick Share / Nearby Connections (`specs/adapters.md` §5.2).
//!
//! Wire flow over length-prefixed TCP frames:
//! 1. Initiator -> Responder: `Ukey2Message(CLIENT_INIT)` with 32-byte nonce and
//!    `SHA-512(client_finished_bytes)` commitment for `P256_SHA512`.
//! 2. Responder -> Initiator: `Ukey2Message(SERVER_INIT)` with 32-byte nonce and
//!    responder ephemeral NIST P-256 public key.
//! 3. Initiator -> Responder: `Ukey2Message(CLIENT_FINISH)` with initiator
//!    ephemeral NIST P-256 public key (responder verifies SHA-512 commitment in
//!    constant time).
//! 4. Both peers compute P-256 ECDH, derive `auth_string` + deterministic 4-digit
//!    PIN (`"0000".."9999"`), derive `next_secret`, and construct a [`D2DChannel`].

use hkdf::Hkdf;
use omnidrop_core::{CoreError, CoreResult, ErrorCode};
use p256::ecdh::EphemeralSecret;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::PublicKey;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256, Sha512};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::quick_share::d2d::{D2DChannel, D2DRole};
use crate::quick_share::proto::{
    decode_proto, encode_proto, read_length_prefixed, write_length_prefixed, CipherCommitment,
    EcP256PublicKey, GenericPublicKey, PublicKeyType, Ukey2Alert, Ukey2AlertType,
    Ukey2ClientFinished, Ukey2ClientInit, Ukey2HandshakeCipher, Ukey2Message, Ukey2MessageType,
    Ukey2ServerInit, UKEY2_NEXT_PROTOCOL_AES_256_CBC_HMAC_SHA256, UKEY2_VERSION,
};

const UKEY2_NONCE_LEN: usize = 32;
const UKEY2_COMMITMENT_LEN: usize = 64;
const UKEY2_AUTH_SALT: &[u8] = b"UKEY2 v1 auth";
const UKEY2_NEXT_SALT: &[u8] = b"UKEY2 v1 next";

/// Runs the UKEY2 P-256 handshake as the Initiator (client) over `stream` and
/// returns the established [`D2DChannel`] with its 4-digit verification PIN.
pub async fn ukey2_handshake_initiator<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
) -> CoreResult<D2DChannel> {
    let client_secret = EphemeralSecret::random(&mut OsRng);
    let client_public = PublicKey::from(&client_secret);
    let client_generic_pub = encode_p256_public_key(&client_public)?;

    let client_finished_payload = Ukey2ClientFinished {
        public_key: Some(encode_proto(&client_generic_pub)),
    };
    let client_finished_msg = Ukey2Message {
        message_type: Some(Ukey2MessageType::ClientFinish as i32),
        message_data: Some(encode_proto(&client_finished_payload)),
    };
    let client_finished_bytes = encode_proto(&client_finished_msg);
    let commitment = Sha512::digest(&client_finished_bytes).to_vec();

    let mut client_random = [0u8; UKEY2_NONCE_LEN];
    OsRng.fill_bytes(&mut client_random);

    let client_init_payload = Ukey2ClientInit {
        version: Some(UKEY2_VERSION),
        random: Some(client_random.to_vec()),
        cipher_commitments: vec![CipherCommitment {
            handshake_cipher: Some(Ukey2HandshakeCipher::P256Sha512 as i32),
            commitment: Some(commitment),
        }],
        next_protocol: Some(UKEY2_NEXT_PROTOCOL_AES_256_CBC_HMAC_SHA256.to_string()),
    };
    let client_init_msg = Ukey2Message {
        message_type: Some(Ukey2MessageType::ClientInit as i32),
        message_data: Some(encode_proto(&client_init_payload)),
    };
    let client_init_bytes = encode_proto(&client_init_msg);

    // 1. Send ClientInit
    write_length_prefixed(stream, &client_init_bytes).await?;

    // 2. Receive ServerInit
    let server_init_bytes = read_length_prefixed(stream).await?;
    let server_init_msg: Ukey2Message = decode_proto(&server_init_bytes, "Ukey2Message")
        .map_err(|e| CoreError::new(ErrorCode::AuthHandshakeFailed, e.message))?;

    if server_init_msg.message_type == Some(Ukey2MessageType::Alert as i32) {
        return Err(decode_ukey2_alert(&server_init_msg));
    }
    if server_init_msg.message_type != Some(Ukey2MessageType::ServerInit as i32) {
        let _ = send_ukey2_alert(
            stream,
            Ukey2AlertType::BadMessageType,
            "expected UKEY2 ServerInit",
        )
        .await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "expected UKEY2 ServerInit message from responder",
        ));
    }

    let server_init_data = server_init_msg.message_data.as_deref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "UKEY2 ServerInit missing message_data",
        )
    })?;
    let server_init: Ukey2ServerInit = decode_proto(server_init_data, "Ukey2ServerInit")
        .map_err(|e| CoreError::new(ErrorCode::AuthHandshakeFailed, e.message))?;

    if server_init.version != Some(UKEY2_VERSION) {
        let _ = send_ukey2_alert(stream, Ukey2AlertType::BadVersion, "unsupported version").await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!(
                "unsupported UKEY2 ServerInit version {:?}",
                server_init.version
            ),
        ));
    }
    if server_init
        .random
        .as_ref()
        .is_none_or(|r| r.len() != UKEY2_NONCE_LEN)
    {
        let _ = send_ukey2_alert(stream, Ukey2AlertType::BadRandom, "invalid server random").await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "UKEY2 ServerInit random nonce must be 32 bytes",
        ));
    }
    if server_init.handshake_cipher != Some(Ukey2HandshakeCipher::P256Sha512 as i32) {
        let _ = send_ukey2_alert(
            stream,
            Ukey2AlertType::BadHandshakeCipher,
            "expected P256_SHA512",
        )
        .await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "UKEY2 ServerInit did not select P256_SHA512",
        ));
    }

    let server_pub_bytes = server_init.public_key.as_deref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "UKEY2 ServerInit missing public_key",
        )
    })?;
    let server_public = decode_p256_public_key(server_pub_bytes)?;

    // 3. Send ClientFinished
    write_length_prefixed(stream, &client_finished_bytes).await?;

    // 4. ECDH + HKDF derivation
    let shared_secret = client_secret.diffie_hellman(&server_public);
    derive_d2d_channel(
        D2DRole::Initiator,
        shared_secret.raw_secret_bytes().as_slice(),
        &client_init_bytes,
        &server_init_bytes,
    )
}

/// Runs the UKEY2 P-256 handshake as the Responder (server) over `stream`,
/// verifying the client's SHA-512 commitment in constant time, and returns the
/// established [`D2DChannel`] with its 4-digit verification PIN.
pub async fn ukey2_handshake_responder<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
) -> CoreResult<D2DChannel> {
    // 1. Receive ClientInit
    let client_init_bytes = read_length_prefixed(stream).await?;
    let client_init_msg: Ukey2Message = decode_proto(&client_init_bytes, "Ukey2Message")
        .map_err(|e| CoreError::new(ErrorCode::AuthHandshakeFailed, e.message))?;

    if client_init_msg.message_type == Some(Ukey2MessageType::Alert as i32) {
        return Err(decode_ukey2_alert(&client_init_msg));
    }
    if client_init_msg.message_type != Some(Ukey2MessageType::ClientInit as i32) {
        let _ = send_ukey2_alert(
            stream,
            Ukey2AlertType::BadMessageType,
            "expected UKEY2 ClientInit",
        )
        .await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "expected UKEY2 ClientInit message from initiator",
        ));
    }

    let client_init_data = client_init_msg.message_data.as_deref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "UKEY2 ClientInit missing message_data",
        )
    })?;
    let client_init: Ukey2ClientInit = decode_proto(client_init_data, "Ukey2ClientInit")
        .map_err(|e| CoreError::new(ErrorCode::AuthHandshakeFailed, e.message))?;

    if client_init.version != Some(UKEY2_VERSION) {
        let _ = send_ukey2_alert(stream, Ukey2AlertType::BadVersion, "unsupported version").await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!(
                "unsupported UKEY2 ClientInit version {:?}",
                client_init.version
            ),
        ));
    }
    if client_init
        .random
        .as_ref()
        .is_none_or(|r| r.len() != UKEY2_NONCE_LEN)
    {
        let _ = send_ukey2_alert(stream, Ukey2AlertType::BadRandom, "invalid client random").await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "UKEY2 ClientInit random nonce must be 32 bytes",
        ));
    }
    if client_init.next_protocol.as_deref() != Some(UKEY2_NEXT_PROTOCOL_AES_256_CBC_HMAC_SHA256) {
        let _ = send_ukey2_alert(
            stream,
            Ukey2AlertType::BadNextProtocol,
            "unsupported next_protocol",
        )
        .await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!(
                "unsupported UKEY2 next_protocol {:?}",
                client_init.next_protocol
            ),
        ));
    }

    let expected_commitment = client_init
        .cipher_commitments
        .iter()
        .find(|c| c.handshake_cipher == Some(Ukey2HandshakeCipher::P256Sha512 as i32))
        .and_then(|c| c.commitment.as_deref())
        .filter(|bytes| bytes.len() == UKEY2_COMMITMENT_LEN)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "UKEY2 ClientInit missing valid P256_SHA512 commitment",
            )
        })?
        .to_vec();

    // 2. Send ServerInit
    let server_secret = EphemeralSecret::random(&mut OsRng);
    let server_public = PublicKey::from(&server_secret);
    let server_generic_pub = encode_p256_public_key(&server_public)?;

    let mut server_random = [0u8; UKEY2_NONCE_LEN];
    OsRng.fill_bytes(&mut server_random);

    let server_init_payload = Ukey2ServerInit {
        version: Some(UKEY2_VERSION),
        random: Some(server_random.to_vec()),
        handshake_cipher: Some(Ukey2HandshakeCipher::P256Sha512 as i32),
        public_key: Some(encode_proto(&server_generic_pub)),
    };
    let server_init_msg = Ukey2Message {
        message_type: Some(Ukey2MessageType::ServerInit as i32),
        message_data: Some(encode_proto(&server_init_payload)),
    };
    let server_init_bytes = encode_proto(&server_init_msg);
    write_length_prefixed(stream, &server_init_bytes).await?;

    // 3. Receive ClientFinished and verify SHA-512 commitment constant-time
    let client_finished_bytes = read_length_prefixed(stream).await?;
    let actual_commitment = Sha512::digest(&client_finished_bytes);
    if !constant_time_eq(actual_commitment.as_slice(), &expected_commitment) {
        let _ = send_ukey2_alert(
            stream,
            Ukey2AlertType::BadMessageData,
            "ClientFinished commitment mismatch",
        )
        .await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "UKEY2 ClientFinished SHA-512 commitment verification failed",
        ));
    }

    let client_finished_msg: Ukey2Message = decode_proto(&client_finished_bytes, "Ukey2Message")
        .map_err(|e| CoreError::new(ErrorCode::AuthHandshakeFailed, e.message))?;
    if client_finished_msg.message_type == Some(Ukey2MessageType::Alert as i32) {
        return Err(decode_ukey2_alert(&client_finished_msg));
    }
    if client_finished_msg.message_type != Some(Ukey2MessageType::ClientFinish as i32) {
        let _ = send_ukey2_alert(
            stream,
            Ukey2AlertType::BadMessageType,
            "expected UKEY2 ClientFinished",
        )
        .await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "expected UKEY2 ClientFinished message from initiator",
        ));
    }

    let client_finished_data = client_finished_msg.message_data.as_deref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "UKEY2 ClientFinished missing message_data",
        )
    })?;
    let client_finished: Ukey2ClientFinished =
        decode_proto(client_finished_data, "Ukey2ClientFinished")
            .map_err(|e| CoreError::new(ErrorCode::AuthHandshakeFailed, e.message))?;
    let client_pub_bytes = client_finished.public_key.as_deref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "UKEY2 ClientFinished missing public_key",
        )
    })?;
    let client_public = decode_p256_public_key(client_pub_bytes)?;

    // 4. ECDH + HKDF derivation
    let shared_secret = server_secret.diffie_hellman(&client_public);
    derive_d2d_channel(
        D2DRole::Responder,
        shared_secret.raw_secret_bytes().as_slice(),
        &client_init_bytes,
        &server_init_bytes,
    )
}

/// Derives the standard Nearby Connections / Quick Share 4-digit verification
/// PIN (`"0000".."9972"`) deterministically from the 32-byte UKEY2 `auth_string`.
pub fn derive_pin_code(auth_string: &[u8]) -> String {
    const HASH_MODULO: i32 = 9973;
    const HASH_BASE_MULTIPLIER: i32 = 31;

    let mut hash: i32 = 0;
    let mut multiplier: i32 = 1;
    for &byte in auth_string {
        let signed = byte as i8 as i32;
        hash = (hash + signed * multiplier) % HASH_MODULO;
        multiplier = (multiplier * HASH_BASE_MULTIPLIER) % HASH_MODULO;
    }
    format!("{:04}", hash.abs())
}

fn derive_d2d_channel(
    role: D2DRole,
    raw_shared_secret: &[u8],
    client_init_bytes: &[u8],
    server_init_bytes: &[u8],
) -> CoreResult<D2DChannel> {
    let ikm = Sha256::digest(raw_shared_secret);

    let mut info = Vec::with_capacity(client_init_bytes.len() + server_init_bytes.len());
    info.extend_from_slice(client_init_bytes);
    info.extend_from_slice(server_init_bytes);

    let hkdf_auth = Hkdf::<Sha256>::new(Some(UKEY2_AUTH_SALT), &ikm);
    let mut auth_string = [0u8; 32];
    hkdf_auth.expand(&info, &mut auth_string).map_err(|e| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!("failed deriving UKEY2 auth_string: {e}"),
        )
    })?;

    let hkdf_next = Hkdf::<Sha256>::new(Some(UKEY2_NEXT_SALT), &ikm);
    let mut next_secret = [0u8; 32];
    hkdf_next.expand(&info, &mut next_secret).map_err(|e| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!("failed deriving UKEY2 next_secret: {e}"),
        )
    })?;

    let pin_code = derive_pin_code(&auth_string);
    let channel = D2DChannel::from_ukey2_secrets(role, &next_secret, auth_string, pin_code)?;
    next_secret.fill(0);
    Ok(channel)
}

fn encode_p256_public_key(public_key: &PublicKey) -> CoreResult<GenericPublicKey> {
    let encoded = public_key.to_encoded_point(false);
    let x = encoded.x().ok_or_else(|| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "P-256 public key missing X coordinate",
        )
    })?;
    let y = encoded.y().ok_or_else(|| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "P-256 public key missing Y coordinate",
        )
    })?;

    Ok(GenericPublicKey {
        r#type: PublicKeyType::EcP256 as i32,
        ec_p256_public_key: Some(EcP256PublicKey {
            x: to_twos_complement_be(x),
            y: to_twos_complement_be(y),
        }),
    })
}

fn decode_p256_public_key(bytes: &[u8]) -> CoreResult<PublicKey> {
    let generic: GenericPublicKey = decode_proto(bytes, "GenericPublicKey")
        .map_err(|e| CoreError::new(ErrorCode::AuthHandshakeFailed, e.message))?;
    if generic.r#type != PublicKeyType::EcP256 as i32 {
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!("unsupported UKEY2 public key type {}", generic.r#type),
        ));
    }
    let ec = generic.ec_p256_public_key.ok_or_else(|| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "GenericPublicKey missing ec_p256_public_key",
        )
    })?;
    let x = from_coord_bytes(&ec.x)?;
    let y = from_coord_bytes(&ec.y)?;

    let mut sec1 = [0u8; 65];
    sec1[0] = 0x04;
    sec1[1..33].copy_from_slice(&x);
    sec1[33..65].copy_from_slice(&y);

    PublicKey::from_sec1_bytes(&sec1).map_err(|e| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!("invalid NIST P-256 public key in UKEY2: {e}"),
        )
    })
}

/// Encodes a positive 32-byte big-endian coordinate in Java `BigInteger` signed
/// two's-complement representation (prepending `0x00` when the MSB is set).
fn to_twos_complement_be(coord: &[u8]) -> Vec<u8> {
    if coord.first().is_some_and(|&b| b & 0x80 != 0) {
        let mut out = Vec::with_capacity(coord.len() + 1);
        out.push(0x00);
        out.extend_from_slice(coord);
        out
    } else {
        coord.to_vec()
    }
}

/// Parses a 32-byte unsigned or 33-byte signed two's-complement big-endian
/// P-256 coordinate into a fixed 32-byte big-endian array.
fn from_coord_bytes(bytes: &[u8]) -> CoreResult<[u8; 32]> {
    let trimmed = match bytes.iter().position(|&b| b != 0) {
        Some(pos) => &bytes[pos..],
        None => &[],
    };
    if trimmed.len() > 32 {
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!(
                "invalid P-256 coordinate length ({} significant bytes)",
                trimmed.len()
            ),
        ));
    }
    let mut out = [0u8; 32];
    let start = 32 - trimmed.len();
    out[start..].copy_from_slice(trimmed);
    Ok(out)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

fn decode_ukey2_alert(msg: &Ukey2Message) -> CoreError {
    let detail = msg
        .message_data
        .as_deref()
        .and_then(|data| decode_proto::<Ukey2Alert>(data, "Ukey2Alert").ok())
        .map(|alert| {
            let ty = alert.r#type.unwrap_or(0);
            match alert.error_message {
                Some(m) if !m.is_empty() => format!("type={ty}: {m}"),
                _ => format!("type={ty}"),
            }
        })
        .unwrap_or_else(|| "unknown alert".to_string());
    CoreError::new(
        ErrorCode::AuthHandshakeFailed,
        format!("peer aborted UKEY2 handshake with alert ({detail})"),
    )
}

async fn send_ukey2_alert<S: AsyncWrite + Unpin>(
    stream: &mut S,
    alert_type: Ukey2AlertType,
    message: &str,
) -> CoreResult<()> {
    let alert = Ukey2Alert {
        r#type: Some(alert_type as i32),
        error_message: Some(message.to_string()),
    };
    let msg = Ukey2Message {
        message_type: Some(Ukey2MessageType::Alert as i32),
        message_data: Some(encode_proto(&alert)),
    };
    write_length_prefixed(stream, &encode_proto(&msg)).await
}
