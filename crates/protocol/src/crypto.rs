//! OmniDrop Protocol v1 cryptographic primitives (`specs/transport.md` §6,
//! `specs/protocol.md` §4 & §6.1).
//!
//! Pure-Rust implementation covering Ed25519 long-term device identity keys,
//! X25519 ephemeral forward-secret key exchange, HKDF-SHA256 directional key
//! derivation + 6-digit SAS, ChaCha20-Poly1305 AEAD channels with strict
//! monotonic nonce enforcement, and streaming SHA-256 hashing.

use std::fmt;

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use omnidrop_core::{CoreError, CoreResult, ErrorCode};
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};

const HKDF_INFO_INIT_TO_RESP: &[u8] = b"omnidrop-v1-init-to-resp";
const HKDF_INFO_RESP_TO_INIT: &[u8] = b"omnidrop-v1-resp-to-init";
const HKDF_INFO_SAS: &[u8] = b"omnidrop-v1-sas";

/// Long-term Ed25519 device identity keypair.
///
/// Secret key bytes are strictly redacted from `Debug` output.
#[derive(Clone)]
pub struct IdentityKeypair {
    signing_key: SigningKey,
}

impl fmt::Debug for IdentityKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentityKeypair")
            .field("key_fingerprint", &self.key_fingerprint())
            .field("secret_key", &"[REDACTED]")
            .finish()
    }
}

impl IdentityKeypair {
    /// Generates a new cryptographically random Ed25519 identity keypair.
    pub fn generate() -> Self {
        let mut rng = OsRng;
        let signing_key = SigningKey::generate(&mut rng);
        Self { signing_key }
    }

    /// Reconstructs an [`IdentityKeypair`] from a 32-byte Ed25519 secret seed.
    pub fn from_secret_bytes(bytes: [u8; 32]) -> Self {
        Self {
            signing_key: SigningKey::from_bytes(&bytes),
        }
    }

    /// Returns the raw 32-byte secret seed for storage in an OS credential store.
    pub fn secret_bytes(&self) -> [u8; 32] {
        self.signing_key.to_bytes()
    }

    /// Returns the raw 32-byte Ed25519 public key.
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.signing_key.verifying_key().to_bytes()
    }

    /// Returns the standard Base64-encoded Ed25519 public key.
    pub fn public_key_b64(&self) -> String {
        encode_bytes_b64(&self.public_key_bytes())
    }

    /// Returns the canonical `"sha256:<64-char-hex>"` fingerprint of the public key.
    pub fn key_fingerprint(&self) -> String {
        compute_key_fingerprint(&self.public_key_bytes())
    }

    /// Signs `message` using Ed25519 and returns the 64-byte signature.
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.signing_key.sign(message).to_bytes()
    }

    /// Signs `message` using Ed25519 and returns the Base64-encoded signature.
    pub fn sign_b64(&self, message: &[u8]) -> String {
        encode_bytes_b64(&self.sign(message))
    }

    /// Verifies a raw 64-byte Ed25519 signature against a Base64-encoded public key.
    pub fn verify_signature(
        public_key_b64: &str,
        message: &[u8],
        signature: &[u8],
    ) -> CoreResult<()> {
        let pub_bytes = decode_public_key_b64(public_key_b64)?;
        let verifying_key = VerifyingKey::from_bytes(&pub_bytes).map_err(|err| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                format!("invalid Ed25519 public key: {err}"),
            )
        })?;
        let sig_bytes: [u8; 64] = signature.try_into().map_err(|_| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                format!(
                    "invalid Ed25519 signature length {} (expected 64)",
                    signature.len()
                ),
            )
        })?;
        let sig = Signature::from_bytes(&sig_bytes);
        verifying_key.verify(message, &sig).map_err(|err| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                format!("Ed25519 signature verification failed: {err}"),
            )
        })
    }

    /// Verifies a Base64-encoded Ed25519 signature against a Base64-encoded public key.
    pub fn verify_signature_b64(
        public_key_b64: &str,
        message: &[u8],
        signature_b64: &str,
    ) -> CoreResult<()> {
        let sig_bytes = decode_bytes_b64(signature_b64)?;
        Self::verify_signature(public_key_b64, message, &sig_bytes)
    }
}

/// Computes the canonical `"sha256:<64-char-hex>"` fingerprint of raw public key bytes.
pub fn compute_key_fingerprint(public_key_bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(public_key_bytes))
}

/// Encodes arbitrary bytes using standard Base64.
pub fn encode_bytes_b64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// Decodes Base64 bytes (accepting standard or URL-safe alphabets, with or without padding).
pub fn decode_bytes_b64(b64: &str) -> CoreResult<Vec<u8>> {
    let trimmed = b64.trim();
    if trimmed.is_empty() {
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "base64 value must not be empty",
        ));
    }
    STANDARD
        .decode(trimmed)
        .or_else(|_| STANDARD_NO_PAD.decode(trimmed))
        .or_else(|_| URL_SAFE.decode(trimmed))
        .or_else(|_| URL_SAFE_NO_PAD.decode(trimmed))
        .map_err(|err| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                format!("invalid base64 encoding: {err}"),
            )
        })
}

/// Decodes a Base64-encoded 32-byte public key (Ed25519 or X25519).
pub fn decode_public_key_b64(b64: &str) -> CoreResult<[u8; 32]> {
    let bytes = decode_bytes_b64(b64)?;
    bytes.try_into().map_err(|raw: Vec<u8>| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!("invalid public key length {} (expected 32)", raw.len()),
        )
    })
}

/// Ephemeral X25519 keypair used for single-session forward-secret ECDH.
///
/// Consuming `diffie_hellman(self, ...)` enforces single-use ephemeral key exchange.
pub struct EphemeralKeypair {
    secret: X25519StaticSecret,
    public: X25519PublicKey,
}

impl fmt::Debug for EphemeralKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EphemeralKeypair")
            .field("public_key_b64", &self.public_key_b64())
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

impl EphemeralKeypair {
    /// Generates a fresh cryptographically random X25519 ephemeral keypair.
    pub fn generate() -> Self {
        let secret = X25519StaticSecret::random_from_rng(OsRng);
        let public = X25519PublicKey::from(&secret);
        Self { secret, public }
    }

    /// Returns the raw 32-byte X25519 public key.
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.public.to_bytes()
    }

    /// Returns the standard Base64-encoded X25519 public key.
    pub fn public_key_b64(&self) -> String {
        encode_bytes_b64(&self.public_key_bytes())
    }

    /// Performs X25519 Diffie-Hellman with the peer's 32-byte public key,
    /// consuming this ephemeral keypair.
    pub fn diffie_hellman(self, peer_pub: [u8; 32]) -> [u8; 32] {
        let peer_key = X25519PublicKey::from(peer_pub);
        self.secret.diffie_hellman(&peer_key).to_bytes()
    }
}

/// Role assumed by the local peer during an OmniDrop v1 handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandshakeRole {
    Initiator,
    Responder,
}

/// Directional AEAD session keys and matching 6-digit Short Authentication String (SAS).
///
/// Raw symmetric key bytes are strictly redacted from `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionKeys {
    pub send_key: [u8; 32],
    pub recv_key: [u8; 32],
    pub sas_code: String,
}

impl fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionKeys")
            .field("send_key", &"[REDACTED]")
            .field("recv_key", &"[REDACTED]")
            .field("sas_code", &self.sas_code)
            .finish()
    }
}

/// Derives directional ChaCha20-Poly1305 session keys and a 6-digit `"NNN-NNN"`
/// SAS from an X25519 shared secret and handshake transcript hash using HKDF-SHA256.
pub fn derive_session_keys(
    shared_secret: &[u8; 32],
    transcript_hash: &[u8; 32],
    role: HandshakeRole,
) -> CoreResult<SessionKeys> {
    if shared_secret.iter().all(|&b| b == 0) {
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "non-contributory all-zero X25519 shared secret rejected",
        ));
    }

    let hkdf = Hkdf::<Sha256>::new(Some(transcript_hash), shared_secret);

    let mut init_to_resp = [0u8; 32];
    hkdf.expand(HKDF_INFO_INIT_TO_RESP, &mut init_to_resp)
        .map_err(|_| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "HKDF expansion failed for init-to-resp key",
            )
        })?;

    let mut resp_to_init = [0u8; 32];
    hkdf.expand(HKDF_INFO_RESP_TO_INIT, &mut resp_to_init)
        .map_err(|_| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "HKDF expansion failed for resp-to-init key",
            )
        })?;

    let mut sas_raw = [0u8; 4];
    hkdf.expand(HKDF_INFO_SAS, &mut sas_raw).map_err(|_| {
        CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "HKDF expansion failed for SAS code",
        )
    })?;

    let sas_code = format_sas_from_u32(u32::from_be_bytes(sas_raw));
    let (send_key, recv_key) = match role {
        HandshakeRole::Initiator => (init_to_resp, resp_to_init),
        HandshakeRole::Responder => (resp_to_init, init_to_resp),
    };

    Ok(SessionKeys {
        send_key,
        recv_key,
        sas_code,
    })
}

/// Formats a 32-bit value into a 6-digit `"NNN-NNN"` Short Authentication String.
pub(crate) fn format_sas_from_u32(raw: u32) -> String {
    let code = raw % 1_000_000;
    format!("{:03}-{:03}", code / 1000, code % 1000)
}

/// Directional ChaCha20-Poly1305 AEAD channel with strict monotonic 64-bit
/// sequence numbers (12-byte nonce = 4 zero bytes || 8-byte big-endian seq).
pub struct AeadChannel {
    send_cipher: ChaCha20Poly1305,
    recv_cipher: ChaCha20Poly1305,
    send_seq: u64,
    expected_recv_seq: u64,
    sas_code: String,
}

impl fmt::Debug for AeadChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AeadChannel")
            .field("send_seq", &self.send_seq)
            .field("expected_recv_seq", &self.expected_recv_seq)
            .field("sas_code", &self.sas_code)
            .field("ciphers", &"[REDACTED]")
            .finish()
    }
}

impl AeadChannel {
    /// Constructs a directional AEAD channel from derived [`SessionKeys`].
    pub fn new(keys: &SessionKeys) -> Self {
        Self {
            send_cipher: ChaCha20Poly1305::new((&keys.send_key).into()),
            recv_cipher: ChaCha20Poly1305::new((&keys.recv_key).into()),
            send_seq: 0,
            expected_recv_seq: 0,
            sas_code: keys.sas_code.clone(),
        }
    }

    /// Returns the 6-digit `"NNN-NNN"` SAS bound to this session.
    pub fn sas_code(&self) -> &str {
        &self.sas_code
    }

    /// Returns the next outbound sequence number that `encrypt` will use.
    pub const fn next_send_seq(&self) -> u64 {
        self.send_seq
    }

    /// Returns the next inbound sequence number expected by `decrypt`.
    pub const fn expected_recv_seq(&self) -> u64 {
        self.expected_recv_seq
    }

    /// Encrypts `plaintext` with `aad` under the next monotonic `send_seq`.
    ///
    /// Rejects sequence number overflow so a nonce can never wrap or be reused.
    pub fn encrypt(&mut self, plaintext: &[u8], aad: &[u8]) -> CoreResult<(u64, Vec<u8>)> {
        let next_seq = self.send_seq.checked_add(1).ok_or_else(|| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "AEAD outbound sequence number overflow",
            )
        })?;
        let seq = self.send_seq;
        let nonce_bytes = seq_to_nonce(seq);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = self
            .send_cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| {
                CoreError::new(ErrorCode::AuthHandshakeFailed, "AEAD encryption failed")
            })?;
        self.send_seq = next_seq;
        Ok((seq, ciphertext))
    }

    /// Decrypts `ciphertext` with `aad`, requiring `seq == expected_recv_seq`.
    ///
    /// Rejects replay or out-of-order frames with `PROTOCOL_MALFORMED_FRAME`
    /// and rejects authentication tag mismatch with `AUTH_HANDSHAKE_FAILED`.
    pub fn decrypt(&mut self, seq: u64, ciphertext: &[u8], aad: &[u8]) -> CoreResult<Vec<u8>> {
        if seq != self.expected_recv_seq {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!(
                    "unexpected encrypted frame sequence {seq} (expected {})",
                    self.expected_recv_seq
                ),
            ));
        }
        let next_expected = self.expected_recv_seq.checked_add(1).ok_or_else(|| {
            CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "AEAD inbound sequence number overflow",
            )
        })?;
        let nonce_bytes = seq_to_nonce(seq);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let plaintext = self
            .recv_cipher
            .decrypt(
                nonce,
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::AuthHandshakeFailed,
                    "AEAD authentication tag verification failed",
                )
            })?;
        self.expected_recv_seq = next_expected;
        Ok(plaintext)
    }
}

#[inline]
fn seq_to_nonce(seq: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..12].copy_from_slice(&seq.to_be_bytes());
    nonce
}

/// Streaming SHA-256 hasher for incremental file and payload integrity checks.
#[derive(Clone, Default)]
pub struct Sha256Hasher {
    inner: Sha256,
}

impl fmt::Debug for Sha256Hasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sha256Hasher").finish_non_exhaustive()
    }
}

impl Sha256Hasher {
    /// Creates a new streaming SHA-256 hasher.
    pub fn new() -> Self {
        Self {
            inner: Sha256::new(),
        }
    }

    /// Feeds additional bytes into the running digest.
    pub fn update(&mut self, data: &[u8]) {
        self.inner.update(data);
    }

    /// Consumes the hasher and returns the raw 32-byte SHA-256 digest.
    pub fn finalize_bytes(self) -> [u8; 32] {
        let digest = self.inner.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    /// Consumes the hasher and returns the 64-character lowercase hex digest.
    pub fn finalize_hex(self) -> String {
        hex::encode(self.finalize_bytes())
    }

    /// Returns the 64-character lowercase hex digest of bytes hashed so far
    /// without consuming the running hasher state.
    pub fn clone_digest_hex(&self) -> String {
        self.clone().finalize_hex()
    }
}

/// Computes the 64-character lowercase SHA-256 hex digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize_hex()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_keypair_sign_verify_fingerprint_and_redaction() {
        let kp = IdentityKeypair::generate();
        let restored = IdentityKeypair::from_secret_bytes(kp.secret_bytes());
        assert_eq!(kp.public_key_bytes(), restored.public_key_bytes());
        assert_eq!(kp.public_key_b64(), restored.public_key_b64());
        assert_eq!(kp.key_fingerprint(), restored.key_fingerprint());
        assert!(kp.key_fingerprint().starts_with("sha256:"));
        assert_eq!(kp.key_fingerprint().len(), "sha256:".len() + 64);

        // Debug must never leak secret bytes
        let debug_str = format!("{kp:?}");
        assert!(debug_str.contains("[REDACTED]"));
        assert!(!debug_str.contains(&hex::encode(kp.secret_bytes())));

        // Public key roundtrip
        let decoded = decode_public_key_b64(&kp.public_key_b64()).unwrap();
        assert_eq!(decoded, kp.public_key_bytes());

        // Valid signature passes
        let msg = b"omnidrop-v1-test-transcript";
        let sig = kp.sign(msg);
        IdentityKeypair::verify_signature(&kp.public_key_b64(), msg, &sig).unwrap();
        let sig_b64 = kp.sign_b64(msg);
        IdentityKeypair::verify_signature_b64(&kp.public_key_b64(), msg, &sig_b64).unwrap();

        // Tampered message fails
        let err =
            IdentityKeypair::verify_signature(&kp.public_key_b64(), b"tampered", &sig).unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthHandshakeFailed);

        // Tampered signature fails
        let mut bad_sig = sig;
        bad_sig[0] ^= 0xff;
        let err =
            IdentityKeypair::verify_signature(&kp.public_key_b64(), msg, &bad_sig).unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthHandshakeFailed);

        // Wrong key fails
        let other = IdentityKeypair::generate();
        let err =
            IdentityKeypair::verify_signature(&other.public_key_b64(), msg, &sig).unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthHandshakeFailed);

        // Bad length public key fails
        let err = decode_public_key_b64(&encode_bytes_b64(&[1u8; 16])).unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthHandshakeFailed);
    }

    #[test]
    fn x25519_hkdf_directional_symmetry_and_sas_match() {
        let init_eph = EphemeralKeypair::generate();
        let resp_eph = EphemeralKeypair::generate();
        let init_pub = init_eph.public_key_bytes();
        let resp_pub = resp_eph.public_key_bytes();

        let init_shared = init_eph.diffie_hellman(resp_pub);
        let resp_shared = resp_eph.diffie_hellman(init_pub);
        assert_eq!(init_shared, resp_shared);

        let transcript_hash = [0x42u8; 32];
        let init_keys =
            derive_session_keys(&init_shared, &transcript_hash, HandshakeRole::Initiator).unwrap();
        let resp_keys =
            derive_session_keys(&resp_shared, &transcript_hash, HandshakeRole::Responder).unwrap();

        // Directional symmetry: initiator's send == responder's recv and vice versa
        assert_eq!(init_keys.send_key, resp_keys.recv_key);
        assert_eq!(init_keys.recv_key, resp_keys.send_key);
        assert_ne!(init_keys.send_key, init_keys.recv_key);

        // Identical 6-digit "NNN-NNN" SAS
        assert_eq!(init_keys.sas_code, resp_keys.sas_code);
        assert_eq!(init_keys.sas_code.len(), 7);
        assert_eq!(init_keys.sas_code.as_bytes()[3], b'-');
        assert!(init_keys
            .sas_code
            .bytes()
            .enumerate()
            .all(|(i, b)| if i == 3 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }));

        // Different transcript produces different keys & SAS
        let other_keys =
            derive_session_keys(&init_shared, &[0x99u8; 32], HandshakeRole::Initiator).unwrap();
        assert_ne!(init_keys.send_key, other_keys.send_key);

        // All-zero shared secret rejected
        let err = derive_session_keys(&[0u8; 32], &transcript_hash, HandshakeRole::Initiator)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthHandshakeFailed);

        // SessionKeys Debug redacts key material
        let dbg = format!("{init_keys:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains(&hex::encode(init_keys.send_key)));
    }

    #[test]
    fn aead_channel_encrypt_decrypt_tamper_replay_and_overflow() {
        let init_eph = EphemeralKeypair::generate();
        let resp_eph = EphemeralKeypair::generate();
        let init_pub = init_eph.public_key_bytes();
        let resp_pub = resp_eph.public_key_bytes();
        let shared = init_eph.diffie_hellman(resp_pub);
        let shared2 = resp_eph.diffie_hellman(init_pub);
        assert_eq!(shared, shared2);

        let transcript = [0x11u8; 32];
        let init_keys =
            derive_session_keys(&shared, &transcript, HandshakeRole::Initiator).unwrap();
        let resp_keys =
            derive_session_keys(&shared2, &transcript, HandshakeRole::Responder).unwrap();

        let mut init_ch = AeadChannel::new(&init_keys);
        let mut resp_ch = AeadChannel::new(&resp_keys);
        assert_eq!(init_ch.sas_code(), resp_ch.sas_code());

        // Bidirectional exchange
        let (seq0, ct0) = init_ch.encrypt(b"hello responder", b"aad-0").unwrap();
        assert_eq!(seq0, 0);
        let pt0 = resp_ch.decrypt(seq0, &ct0, b"aad-0").unwrap();
        assert_eq!(pt0, b"hello responder");

        let (rseq0, rct0) = resp_ch.encrypt(b"hello initiator", b"raad-0").unwrap();
        assert_eq!(rseq0, 0);
        let rpt0 = init_ch.decrypt(rseq0, &rct0, b"raad-0").unwrap();
        assert_eq!(rpt0, b"hello initiator");

        // Replay of seq0 is rejected
        let replay_err = resp_ch.decrypt(seq0, &ct0, b"aad-0").unwrap_err();
        assert_eq!(replay_err.code, ErrorCode::ProtocolMalformedFrame);

        // Out-of-order seq2 when expecting seq1 is rejected
        let (seq1, ct1) = init_ch.encrypt(b"msg-1", b"aad-1").unwrap();
        let (seq2, ct2) = init_ch.encrypt(b"msg-2", b"aad-2").unwrap();
        assert_eq!(seq1, 1);
        assert_eq!(seq2, 2);
        let ooo_err = resp_ch.decrypt(seq2, &ct2, b"aad-2").unwrap_err();
        assert_eq!(ooo_err.code, ErrorCode::ProtocolMalformedFrame);

        // Tampered ciphertext rejected without advancing expected_recv_seq
        let mut tampered_ct1 = ct1.clone();
        tampered_ct1[0] ^= 0x01;
        let tamper_err = resp_ch.decrypt(seq1, &tampered_ct1, b"aad-1").unwrap_err();
        assert_eq!(tamper_err.code, ErrorCode::AuthHandshakeFailed);
        assert_eq!(resp_ch.expected_recv_seq(), 1);

        // Tampered AAD rejected
        let aad_err = resp_ch.decrypt(seq1, &ct1, b"wrong-aad").unwrap_err();
        assert_eq!(aad_err.code, ErrorCode::AuthHandshakeFailed);

        // Valid seq1 then seq2 succeed
        assert_eq!(resp_ch.decrypt(seq1, &ct1, b"aad-1").unwrap(), b"msg-1");
        assert_eq!(resp_ch.decrypt(seq2, &ct2, b"aad-2").unwrap(), b"msg-2");

        // Overflow rejection at u64::MAX
        init_ch.send_seq = u64::MAX;
        let overflow_err = init_ch.encrypt(b"overflow", b"aad").unwrap_err();
        assert_eq!(overflow_err.code, ErrorCode::AuthHandshakeFailed);
    }

    #[test]
    fn sha256_streaming_matches_oneshot() {
        let mut hasher = Sha256Hasher::new();
        hasher.update(b"omni");
        hasher.update(b"drop");
        let streamed = hasher.finalize_hex();
        let oneshot = sha256_hex(b"omnidrop");
        assert_eq!(streamed, oneshot);
        assert_eq!(streamed.len(), 64);
        // Known SHA-256("") check
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
