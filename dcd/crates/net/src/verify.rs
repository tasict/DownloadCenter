use std::sync::Arc;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::verify_server_name;
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{CertificateError, DigitallySignedStruct, Error, SignatureScheme};

use crate::certificate::{Certificate, PublicKey, provider};
use crate::roots::Roots;

/// Accepts what the usual verifier accepts, and one thing more: a server that
/// shows, byte for byte, a certificate that is itself among the trusted ones.
/// The usual verifier refuses it when it is marked as an authority's, and
/// `openssl req -x509` marks the certificates it makes for a server like that.
///
/// Being trusted stands in for the chain of signatures. The time, the name and
/// the purpose are checked, and so is that the server has the key: rustls asks
/// for that in every handshake.
#[derive(Debug)]
pub(crate) struct Verifier {
    /// `None` without a single authority, which it does not take.
    usual: Option<Arc<WebPkiServerVerifier>>,
    roots: Roots,
    algorithms: WebPkiSupportedAlgorithms,
}

impl Verifier {
    pub(crate) fn new(roots: Roots) -> Verifier {
        let provider = Arc::new(provider());
        let algorithms = provider.signature_verification_algorithms;
        let usual = WebPkiServerVerifier::builder_with_provider(roots.store(), provider);
        Verifier {
            usual: usual.build().ok(),
            roots,
            algorithms,
        }
    }

    /// Names the reason when a signature could not be verified because of the
    /// kind of key. A key that is too short gives the same error as a forged
    /// signature. Only the error changes here.
    fn explain(&self, e: Error, shown: &[&CertificateDer<'_>]) -> Error {
        if e != Error::InvalidCertificate(CertificateError::BadSignature) {
            return e;
        }
        let shown: Vec<_> = shown.iter().filter_map(|c| Certificate::read(c)).collect();
        let authorities = self.roots.store();
        let signers = authorities.roots.iter().filter(|a| {
            // An anchor has the name without what is around it
            shown.iter().any(|c| c.issuer.ends_with(&a.subject))
        });
        let mut keys = shown
            .iter()
            .map(|c| Some(c.key()))
            .chain(signers.map(|a| PublicKey::read(&a.subject_public_key_info)))
            .flatten();
        match keys.find(|key| !key.is_supported()) {
            Some(key) => CertificateError::UnsupportedSignatureAlgorithmForPublicKeyContext {
                signature_algorithm_id: Vec::new(),
                public_key_algorithm_id: key.algorithm.to_vec(),
            }
            .into(),
            None => e,
        }
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        shown: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        host: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if self.roots.is_server(shown)
            && let Some(certificate) = Certificate::read(shown)
        {
            return verify_trusted(&certificate, shown, host, now);
        }
        let Some(usual) = &self.usual else {
            return Err(CertificateError::UnknownIssuer.into());
        };
        let result = usual.verify_server_cert(shown, others, host, ocsp, now);
        result.map_err(|e| {
            let all: Vec<_> = std::iter::once(shown).chain(others).collect();
            self.explain(e, &all)
        })
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, certificate, signed, &self.algorithms)
            .map_err(|e| self.explain(e, &[certificate]))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, certificate, signed, &self.algorithms)
            .map_err(|e| self.explain(e, &[certificate]))
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// What is left to check of a certificate that is trusted itself, in the order
/// of the usual verifier.
fn verify_trusted(
    certificate: &Certificate<'_>,
    der: &CertificateDer<'_>,
    host: &ServerName<'_>,
    now: UnixTime,
) -> Result<ServerCertVerified, Error> {
    // Refuses critical extensions that nobody here knows
    let parsed = ParsedCertificate::try_from(der)?;
    let now = i64::try_from(now.as_secs()).unwrap_or(i64::MAX);
    if now < certificate.not_before {
        return Err(CertificateError::NotValidYet.into());
    }
    if now > certificate.not_after {
        return Err(CertificateError::Expired.into());
    }
    if !certificate.may_serve() {
        return Err(CertificateError::InvalidPurpose.into());
    }
    verify_server_name(&parsed, host)?;
    Ok(ServerCertVerified::assertion())
}
