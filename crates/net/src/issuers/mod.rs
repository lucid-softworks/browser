//! Local issuer candidates for incomplete HTTPS chains. These certificates
//! are never trust anchors. No request is sent to a peer-supplied AIA URL.
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error, SignatureScheme};
use std::sync::Arc;

#[derive(Debug)]
struct WithIssuers {
    inner: Arc<WebPkiServerVerifier>,
    issuers: Vec<CertificateDer<'static>>,
}

impl WithIssuers {
    fn new(inner: Arc<WebPkiServerVerifier>) -> Self {
        // http://yr2.i.lencr.org/ and http://yr.i.lencr.org/ (cross-signed by
        // ISRG Root X1). Retire this pair when YR2 expires in September 2028.
        let pem = concat!(include_str!("yr2.pem"), include_str!("yr.pem"));
        Self {
            inner,
            issuers: rustls_pemfile::certs(&mut pem.as_bytes())
                .flatten()
                .collect(),
        }
    }
}

pub(super) fn config() -> Option<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .ok()?;
    Some(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .ok()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(WithIssuers::new(inner)))
            .with_no_client_auth(),
    )
}

impl ServerCertVerifier for WithIssuers {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        match self.inner.verify_server_cert(leaf, chain, name, ocsp, now) {
            Err(Error::InvalidCertificate(CertificateError::UnknownIssuer)) => {
                let mut candidates = chain.to_vec();
                candidates.extend_from_slice(&self.issuers);
                self.inner
                    .verify_server_cert(leaf, &candidates, name, ocsp, now)
            }
            result => result,
        }
    }

    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls12_signature(msg, cert, sig)
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls13_signature(msg, cert, sig)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_issuers_still_require_a_trusted_root_valid_time_and_matching_host() {
        // Public leaf captured 2026-12-24. Pin the clock within its validity period.
        let leaf = rustls_pemfile::certs(&mut &include_bytes!("leaf.pem")[..])
            .next()
            .unwrap()
            .unwrap();
        let now = UnixTime::since_unix_epoch(std::time::Duration::from_secs(1798070400));
        let name = ServerName::try_from("www.suzannecollinsbooks.com").unwrap();
        let verifier = |roots| {
            WithIssuers::new(
                WebPkiServerVerifier::builder_with_provider(
                    Arc::new(roots),
                    Arc::new(rustls::crypto::ring::default_provider()),
                )
                .build()
                .unwrap(),
            )
        };
        let v = verifier(rustls::RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ));
        assert!(matches!(
            v.inner.verify_server_cert(&leaf, &[], &name, &[], now),
            Err(Error::InvalidCertificate(CertificateError::UnknownIssuer))
        ));
        v.verify_server_cert(&leaf, &[], &name, &[], now).unwrap();
        let other = ServerName::try_from("example.org").unwrap();
        assert!(v.verify_server_cert(&leaf, &[], &other, &[], now).is_err());
        let later = UnixTime::since_unix_epoch(std::time::Duration::from_secs(1829606400));
        assert!(v.verify_server_cert(&leaf, &[], &name, &[], later).is_err());
        let mut roots = rustls::RootCertStore::empty();
        roots.add(leaf.clone()).unwrap();
        assert!(verifier(roots)
            .verify_server_cert(&leaf, &[], &name, &[], now)
            .is_err());
    }
}
