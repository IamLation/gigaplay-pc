use std::{sync::Arc, time::Duration};

use anyhow::Result;
use rustls::{
    CertificateError, DigitallySignedStruct, Error, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};

/// An HTTPS client that trusts exactly one certificate, whatever name it carries.
pub fn client(certificate: Vec<u8>) -> Result<reqwest::Client> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned { certificate: CertificateDer::from(certificate), provider }))
        .with_no_client_auth();
    Ok(reqwest::Client::builder().use_preconfigured_tls(tls).timeout(Duration::from_secs(20)).build()?)
}

#[derive(Debug)]
struct Pinned {
    certificate: CertificateDer<'static>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        presented: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if presented.as_ref() == self.certificate.as_ref() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure))
        }
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlight_common::{crypto::rustcrypto::RustCryptoBackend, http::pair::PairingCryptoBackend};

    fn certificate() -> CertificateDer<'static> {
        let (identity, _) = RustCryptoBackend.generate_client_identity().unwrap();
        CertificateDer::from(identity.to_pem().into_contents())
    }

    #[test]
    fn only_the_pinned_certificate_passes() {
        let (ours, other) = (certificate(), certificate());
        let pinned = Pinned { certificate: ours.clone(), provider: Arc::new(rustls::crypto::ring::default_provider()) };
        let name = ServerName::try_from("127.0.0.1").unwrap();
        assert!(pinned.verify_server_cert(&ours, &[], &name, &[], UnixTime::now()).is_ok());
        assert!(pinned.verify_server_cert(&other, &[], &name, &[], UnixTime::now()).is_err());
        assert!(client(ours.to_vec()).is_ok());
    }
}
