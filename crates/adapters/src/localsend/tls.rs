//! Self-signed X.509 certificate generation and SHA-256 fingerprint-verifying
//! TLS client/server helpers for LocalSend v2 HTTPS (`specs/adapters.md` §5.1).

use std::sync::{Arc, Mutex};

use dazzdrop_core::{CoreError, CoreResult, ErrorCode};
use dazzdrop_protocol::sha256_hex;
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as RustlsError, ServerConfig,
    SignatureScheme,
};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::localsend::protocol::normalize_fingerprint;

/// Explicitly returns rustls's `ring` crypto provider without touching process-global
/// defaults (intentionally chosen for lightweight iOS Simulator & cross-platform builds).
#[allow(deprecated)]
fn ring_provider() -> CryptoProvider {
    ring::default_provider()
}

/// Ephemeral self-signed X.509 TLS identity for a [`crate::localsend::LocalSendServer`].
#[derive(Clone)]
pub struct LocalSendTlsIdentity {
    /// DER-encoded X.509 certificate bytes.
    pub cert_der: Vec<u8>,
    /// PKCS#8 DER-encoded private key bytes (kept strictly in volatile memory).
    pub key_der: Vec<u8>,
    /// Lowercase 64-character SHA-256 hex digest of `cert_der`.
    pub fingerprint: String,
}

impl std::fmt::Debug for LocalSendTlsIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalSendTlsIdentity")
            .field("fingerprint", &self.fingerprint)
            .field("cert_der_len", &self.cert_der.len())
            .finish()
    }
}

impl LocalSendTlsIdentity {
    /// Generates a fresh ECDSA P-256 self-signed X.509 certificate and computes its
    /// canonical SHA-256 DER fingerprint.
    pub fn generate_self_signed() -> CoreResult<Self> {
        let mut params = CertificateParams::new(vec![
            "localhost".to_string(),
            "127.0.0.1".to_string(),
            "::1".to_string(),
        ])
        .map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to construct LocalSend certificate params: {e}"),
            )
        })?;
        params
            .distinguished_name
            .push(DnType::CommonName, "DazzDrop LocalSend");

        let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to generate LocalSend ECDSA keypair: {e}"),
            )
        })?;
        let cert = params.self_signed(&key_pair).map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to self-sign LocalSend certificate: {e}"),
            )
        })?;

        let cert_der = cert.der().to_vec();
        let key_der = key_pair.serialize_der();
        let fingerprint = sha256_hex(&cert_der);

        Ok(Self {
            cert_der,
            key_der,
            fingerprint,
        })
    }

    /// Builds a [`tokio_rustls::TlsAcceptor`] backed by the explicit `ring` crypto provider.
    pub fn server_acceptor(&self) -> CoreResult<TlsAcceptor> {
        let provider = Arc::new(ring_provider());
        let cert_chain = vec![CertificateDer::from(self.cert_der.clone())];
        let private_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone()));

        let server_config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::InternalError,
                    format!("failed to configure LocalSend TLS protocol versions: {e}"),
                )
            })?
            .with_no_client_auth()
            .with_single_cert(cert_chain, private_key)
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::InternalError,
                    format!("failed to load LocalSend server TLS certificate: {e}"),
                )
            })?;

        Ok(TlsAcceptor::from(Arc::new(server_config)))
    }
}

/// Custom rustls verifier for LocalSend v2 LAN peers:
/// - Accepts self-signed X.509 certificates (LocalSend does not use public CAs).
/// - Always computes and records the observed SHA-256 certificate DER fingerprint.
/// - When `expected_fingerprint` is present, strictly enforces fingerprint equality.
#[derive(Debug)]
struct LocalSendCertVerifier {
    expected_fingerprint: Option<String>,
    observed_fingerprint: Arc<Mutex<Option<String>>>,
}

impl ServerCertVerifier for LocalSendCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let observed = sha256_hex(end_entity.as_ref());
        if let Ok(mut guard) = self.observed_fingerprint.lock() {
            *guard = Some(observed.clone());
        }

        if let Some(expected) = &self.expected_fingerprint {
            let expected_norm = normalize_fingerprint(expected);
            if !expected_norm.is_empty() && observed != expected_norm {
                return Err(RustlsError::InvalidCertificate(CertificateError::Other(
                    rustls::OtherError(Arc::new(FingerprintMismatchError {
                        expected: expected_norm,
                        observed,
                    })),
                )));
            }
        }

        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &ring_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &ring_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ring_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct FingerprintMismatchError {
    expected: String,
    observed: String,
}

impl std::fmt::Display for FingerprintMismatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "LocalSend peer TLS certificate fingerprint mismatch: expected {}, observed {}",
            self.expected, self.observed
        )
    }
}

impl std::error::Error for FingerprintMismatchError {}

/// Builds a [`tokio_rustls::TlsConnector`] and a shared slot that records the
/// peer's observed SHA-256 certificate DER fingerprint upon TLS handshake completion.
pub(crate) fn build_tls_connector(
    expected_fingerprint: Option<String>,
) -> CoreResult<(TlsConnector, Arc<Mutex<Option<String>>>)> {
    let observed = Arc::new(Mutex::new(None));
    let verifier = Arc::new(LocalSendCertVerifier {
        expected_fingerprint,
        observed_fingerprint: Arc::clone(&observed),
    });

    let provider = Arc::new(ring_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to configure LocalSend client TLS versions: {e}"),
            )
        })?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();

    Ok((TlsConnector::from(Arc::new(config)), observed))
}

/// Resolves a rustls [`ServerName`] from a host string (IP literal or DNS name),
/// falling back to `"localhost"` for unusual LAN aliases.
pub(crate) fn server_name_for_host(host: &str) -> ServerName<'static> {
    ServerName::try_from(host.to_string())
        .unwrap_or_else(|_| ServerName::try_from("localhost").expect("static localhost is valid"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_signed_identity_has_64_char_sha256_fingerprint_and_acceptor() {
        let id = LocalSendTlsIdentity::generate_self_signed().unwrap();
        assert_eq!(id.fingerprint.len(), 64);
        assert!(id.fingerprint.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!id.cert_der.is_empty());
        assert!(!id.key_der.is_empty());
        let _acceptor = id.server_acceptor().unwrap();
    }
}
