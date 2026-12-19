use crate::identity::Identity;
use crate::Result;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerifier, ServerCertVerified};
use rustls::crypto::{ring, CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use std::sync::Arc;

/// Accepts exactly one certificate (byte-equal DER); handshake signatures are checked by the provider.
#[derive(Debug)]
struct Pinned {
    der: Vec<u8>,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if end_entity.as_ref() == self.der {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("host certificate is not the pinned one".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(msg, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(msg, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// Deprecated only for lacking post-quantum key exchange, which ring cannot offer; the host has none either.
#[allow(deprecated)]
pub(crate) fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

pub fn client_config(id: &Identity, host_cert_pem: &[u8]) -> Result<ClientConfig> {
    let provider = provider();
    let verifier = Pinned { der: CertificateDer::from_pem_slice(host_cert_pem)?.to_vec(), algs: provider.signature_verification_algorithms };
    let cert = CertificateDer::from_pem_slice(id.cert_pem.as_bytes())?;
    let key = PrivateKeyDer::from_pem_slice(id.key_pem.as_bytes())?;
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(vec![cert], key)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify(pem_file: &str) -> bool {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pair");
        let pinned = std::fs::read(dir.join("host.pem")).unwrap();
        #[allow(deprecated)]
        let algs = ring::default_provider().signature_verification_algorithms;
        let p = Pinned { der: CertificateDer::from_pem_slice(&pinned).unwrap().to_vec(), algs };
        let cert = CertificateDer::from_pem_slice(&std::fs::read(dir.join(pem_file)).unwrap()).unwrap();
        let name = ServerName::try_from("x").unwrap();
        p.verify_server_cert(&cert, &[], &name, &[], UnixTime::now()).is_ok()
    }

    #[test]
    fn pinned_verifier_accepts_only_the_host_cert() {
        assert!(verify("host.pem"));
        assert!(!verify("client.pem"));
    }
}
