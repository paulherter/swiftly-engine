//! The certificate the own HTTPS port shows, and what is checked before it does.

use std::sync::{Arc, PoisonError, RwLock};

use tokio_rustls::rustls::client::danger::ServerCertVerifier;
use tokio_rustls::rustls::client::verify_server_name;
use tokio_rustls::rustls::crypto::{CryptoProvider, aws_lc_rs};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use tokio_rustls::rustls::server::{ClientHello, ParsedCertificate, ResolvesServerCert};
use tokio_rustls::rustls::sign::CertifiedKey;
use tokio_rustls::rustls::{self, ServerConfig};

/// RFC 8737: the certificate authority looks for this protocol when it checks the domain.
pub const ACME_ALPN: &[u8] = b"acme-tls/1";

fn provider() -> Arc<CryptoProvider> {
    Arc::new(aws_lc_rs::default_provider())
}

/// A certificate that fits its key and its name.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub key: Arc<CertifiedKey>,
    /// Unix ms.
    pub from: i64,
    pub until: i64,
    /// Browsers accept it without a question: the chain ends at a root this computer trusts.
    pub trusted: bool,
}

impl Loaded {
    /// Reads and checks a chain with its key. The error is a code for the page; nothing of the files is in it.
    pub fn read(
        chain: &[u8],
        key: &[u8],
        host: &str,
        extra_root: Option<&[u8]>,
        now: i64,
    ) -> Result<Loaded, &'static str> {
        let chain = CertificateDer::pem_slice_iter(chain)
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .filter(|c| !c.is_empty())
            .ok_or("files_no_certificate")?;
        let key = PrivateKeyDer::from_pem_slice(key).map_err(|_| "files_no_key")?;
        let key = CertifiedKey::from_der(chain, key, &provider()).map_err(|e| match e {
            rustls::Error::InconsistentKeys(_) => "files_mismatch",
            _ => "files_no_key",
        })?;
        let (from, until) = {
            let (_, x) = x509_parser::parse_x509_certificate(&key.cert[0])
                .map_err(|_| "files_no_certificate")?;
            let v = x.validity();
            (
                v.not_before.timestamp().saturating_mul(1000),
                v.not_after.timestamp().saturating_mul(1000),
            )
        };
        let name = ServerName::try_from(host.to_owned()).map_err(|_| "domain_invalid")?;
        let parsed =
            ParsedCertificate::try_from(&key.cert[0]).map_err(|_| "files_no_certificate")?;
        verify_server_name(&parsed, &name).map_err(|_| "files_name")?;
        if until <= now {
            return Err("files_expired");
        }
        let trusted = from <= now && proven(&key.cert, &name, extra_root, now);
        Ok(Loaded {
            key: Arc::new(key),
            from,
            until,
            trusted,
        })
    }

    /// A third of its time is left: early enough for many more tries.
    pub fn due(&self, now: i64) -> bool {
        self.until - now <= (self.until - self.from) / 3
    }
}

/// What a browser would say about the chain.
fn proven(
    chain: &[CertificateDer<'static>],
    name: &ServerName<'static>,
    extra_root: Option<&[u8]>,
    now: i64,
) -> bool {
    let extra: Vec<_> = extra_root
        .map(|pem| CertificateDer::pem_slice_iter(pem).flatten().collect())
        .unwrap_or_default();
    let secs = u64::try_from(now / 1000).unwrap_or_default();
    let at = UnixTime::since_unix_epoch(std::time::Duration::from_secs(secs));
    rustls_platform_verifier::Verifier::new_with_extra_roots(extra, provider()).is_ok_and(|v| {
        v.verify_server_cert(&chain[0], &chain[1..], name, &[], at)
            .is_ok()
    })
}

#[derive(Debug, Default)]
struct Shown {
    host: String,
    cert: Option<Arc<CertifiedKey>>,
    challenge: Option<Arc<CertifiedKey>>,
}

/// Hands out the certificate; a new one counts from the next connection on.
#[derive(Clone, Debug, Default)]
pub struct Shelf(Arc<RwLock<Shown>>);

impl Shelf {
    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Shown> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn show(&self, host: &str, cert: Option<Arc<CertifiedKey>>) {
        let mut s = self.write();
        s.host = host.to_owned();
        s.cert = cert;
    }

    pub fn challenge(&self, cert: Option<Arc<CertifiedKey>>) {
        self.write().challenge = cert;
    }

    /// TLS 1.2 and 1.3, HTTP/1.1.
    pub fn config(&self) -> Result<ServerConfig, rustls::Error> {
        let mut c = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(self.clone()));
        c.alpn_protocols = vec![b"http/1.1".to_vec(), ACME_ALPN.to_vec()];
        Ok(c)
    }
}

impl ResolvesServerCert for Shelf {
    /// Only for the own name: who tries the bare address learns nothing, not even the domain.
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let s = self.0.read().unwrap_or_else(PoisonError::into_inner);
        if !hello.server_name()?.eq_ignore_ascii_case(&s.host) {
            return None;
        }
        if hello.alpn().is_some_and(|mut a| a.any(|p| p == ACME_ALPN)) {
            return s.challenge.clone();
        }
        s.cert.clone()
    }
}

/// The certificate that answers the authority (RFC 8737 section 3).
pub fn challenge_cert(host: &str, digest: &[u8]) -> Option<Arc<CertifiedKey>> {
    let key = rcgen::KeyPair::generate().ok()?;
    let mut p = rcgen::CertificateParams::new(vec![host.to_owned()]).ok()?;
    p.custom_extensions = vec![rcgen::CustomExtension::new_acme_identifier(digest)];
    let cert = p.self_signed(&key).ok()?;
    let der = PrivateKeyDer::try_from(key.serialize_der()).ok()?;
    // Not `from_der`: it reads the certificate and refuses the critical extension that RFC 8737 asks for.
    let key = provider().key_provider.load_private_key(der).ok()?;
    Some(Arc::new(CertifiedKey::new(vec![cert.der().clone()], key)))
}
