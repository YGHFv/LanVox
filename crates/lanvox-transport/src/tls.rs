//! Mutual leaf-certificate pinning, not OS CA trust or TOFU. Distribute pins over
//! authenticated room signaling before constructing an endpoint. A matching pin
//! authenticates the exact self-signed certificate; rustls still verifies proof of
//! possession using ring's real TLS signature checks. DNS/CA chains are not the
//! trust model here, and 0-RTT is disabled.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{CertificateError, DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use sha2::{Digest, Sha256};

use crate::TransportError;

pub type CertificateFingerprint = [u8; 32];
pub(crate) const ALPN: &[u8] = b"lanvox/1";
pub(crate) const SERVER_NAME: &str = "lanvox.invalid";

// The milestone explicitly selects ring, which rustls 0.23.48 deprecates only
// because it lacks post-quantum KX. Keep this deliberate choice scoped here;
// signature/certificate verification is still cryptographic, never bypassed.
#[allow(deprecated)]
fn ring_provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

/// An ephemeral self-signed P-256 identity. Private key material is never logged.
/// Keep the identity alive/reuse it when its fingerprint is pinned by room peers.
pub struct QuicIdentity {
    certificate: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

impl QuicIdentity {
    pub fn generate() -> Result<Self, TransportError> {
        let certificate = rcgen::generate_simple_self_signed(vec![SERVER_NAME.to_owned()])
            .map_err(|e| TransportError::Tls(e.to_string()))?;
        Ok(Self {
            key: PrivatePkcs8KeyDer::from(certificate.serialize_private_key_der()).into(),
            certificate: CertificateDer::from(
                certificate
                    .serialize_der()
                    .map_err(|e| TransportError::Tls(e.to_string()))?,
            ),
        })
    }

    pub fn certificate_der(&self) -> &[u8] {
        self.certificate.as_ref()
    }

    pub fn fingerprint(&self) -> CertificateFingerprint {
        fingerprint(&self.certificate)
    }
}

fn fingerprint(certificate: &CertificateDer<'_>) -> CertificateFingerprint {
    Sha256::digest(certificate.as_ref()).into()
}

#[derive(Debug)]
struct PinnedVerifier {
    trusted: Vec<CertificateFingerprint>,
    provider: Arc<CryptoProvider>,
}

impl PinnedVerifier {
    fn check(
        &self,
        leaf: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
    ) -> Result<(), Error> {
        if !intermediates.is_empty() || !self.trusted.contains(&fingerprint(leaf)) {
            return Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(())
    }
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(end_entity, intermediates)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

impl ClientCertVerifier for PinnedVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(end_entity, intermediates)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub(crate) fn configs(
    identity: &QuicIdentity,
    trusted: Vec<CertificateFingerprint>,
) -> Result<(quinn::ServerConfig, quinn::ClientConfig), TransportError> {
    if trusted.is_empty() {
        return Err(TransportError::Tls(
            "at least one authenticated peer certificate pin is required".into(),
        ));
    }
    let provider = ring_provider();
    let verifier = Arc::new(PinnedVerifier {
        trusted,
        provider: provider.clone(),
    });
    let mut server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| TransportError::Tls(e.to_string()))?
        .with_client_cert_verifier(verifier.clone())
        .with_single_cert(vec![identity.certificate.clone()], identity.key.clone_key())
        .map_err(|e| TransportError::Tls(e.to_string()))?;
    server.alpn_protocols = vec![ALPN.to_vec()];
    server.max_early_data_size = 0;
    let mut client = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| TransportError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![identity.certificate.clone()], identity.key.clone_key())
        .map_err(|e| TransportError::Tls(e.to_string()))?;
    client.alpn_protocols = vec![ALPN.to_vec()];
    client.enable_early_data = false;
    Ok((
        quinn::ServerConfig::with_crypto(Arc::new(
            quinn::crypto::rustls::QuicServerConfig::try_from(server)
                .map_err(|e| TransportError::Tls(e.to_string()))?,
        )),
        quinn::ClientConfig::new(Arc::new(
            quinn::crypto::rustls::QuicClientConfig::try_from(client)
                .map_err(|e| TransportError::Tls(e.to_string()))?,
        )),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_reject_unknown_certificates_and_chains() {
        let identity = QuicIdentity::generate().unwrap();
        let other = QuicIdentity::generate().unwrap();
        let verifier = PinnedVerifier {
            trusted: vec![identity.fingerprint()],
            provider: ring_provider(),
        };
        assert!(verifier.check(&identity.certificate, &[]).is_ok());
        assert!(verifier.check(&other.certificate, &[]).is_err());
        assert!(verifier
            .check(
                &identity.certificate,
                std::slice::from_ref(&other.certificate)
            )
            .is_err());
        assert!(configs(&identity, vec![]).is_err());
    }
}
