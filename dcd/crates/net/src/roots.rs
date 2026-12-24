use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;

use crate::certificate::{Certificate, from_pem};

/// The certificate authorities that are trusted: those of the system, and a
/// list that comes with the package, because older firmware lacks authorities
/// that sites use today. The list is added to the system's and never replaces
/// them, so what an administrator trusts stays trusted.
#[derive(Clone)]
pub struct Roots {
    store: Arc<RootCertStore>,
    /// Those that a server can show itself, whole.
    servers: Arc<HashSet<Vec<u8>>>,
    list: Option<Arc<[u8]>>,
    path: PathBuf,
    /// How many are from the system and from the list.
    counts: (usize, usize),
}

impl Roots {
    /// Reads both. Without a usable list only the system's authorities count;
    /// what [`Roots`] prints says so, for the log.
    pub fn load(list: &Path) -> Roots {
        let (mut store, mut servers) = (RootCertStore::empty(), HashSet::new());
        let env = |name| std::env::var_os(name).filter(|v: &OsString| !v.is_empty());
        let mut add = |certificates| add(&mut store, &mut servers, certificates);
        let system = add(system(env("SSL_CERT_FILE"), env("SSL_CERT_DIR")));
        let pem = std::fs::read(list).unwrap_or_default();
        let listed = add(from_pem(&pem));
        Roots {
            store: Arc::new(store),
            servers: Arc::new(servers),
            list: (listed > 0).then(|| pem.into()),
            path: list.to_owned(),
            counts: (system, listed),
        }
    }

    /// The package's list as it was read, for TLS clients of other programs.
    pub fn list(&self) -> Option<&[u8]> {
        self.list.as_deref()
    }

    /// Where that is, or should be.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The authorities.
    pub(crate) fn store(&self) -> Arc<RootCertStore> {
        self.store.clone()
    }

    /// Whether exactly this certificate is trusted, and a server may have it.
    pub(crate) fn is_server(&self, der: &[u8]) -> bool {
        self.servers.contains(der)
    }
}

impl fmt::Display for Roots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path.display();
        match self.counts {
            (system, 0) => write!(
                f,
                "no certificate in the CA list at {path}, trusting the system's {system} authorities only"
            ),
            (system, listed) => {
                write!(
                    f,
                    "trusting the system's {system} certificate authorities and {listed} from {path}"
                )
            }
        }
    }
}

impl fmt::Debug for Roots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Adds what can be used and returns how many that were. The store takes every
/// certificate for an authority's. One that says it is not, a server's that the
/// administrator trusts, must not get there: whoever has its key could sign for
/// every other host.
fn add(
    store: &mut RootCertStore,
    servers: &mut HashSet<Vec<u8>>,
    certificates: Vec<CertificateDer<'static>>,
) -> usize {
    let mut usable = 0;
    for der in certificates {
        let read = Certificate::read(&der);
        let authority = read.as_ref().is_none_or(Certificate::may_sign);
        // Public authorities name no hosts. Not to keep them saves their size
        let server = !authority || read.is_some_and(|c| c.names_hosts());
        if server {
            servers.insert(der.to_vec());
        }
        usable += usize::from(authority && store.add(der).is_ok() || server);
    }
    usable
}

/// The authorities of the system, each once: the first of the usual files that
/// exists, and every file in the usual folders. The variables name others, as
/// for OpenSSL.
fn system(file: Option<OsString>, folder: Option<OsString>) -> Vec<CertificateDer<'static>> {
    const FILES: [&str; 6] = [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/pki/tls/cacert.pem",
        "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
        "/etc/ssl/cert.pem",
    ];
    const FOLDERS: [&str; 2] = ["/etc/ssl/certs", "/etc/pki/tls/certs"];
    let files = file.map_or_else(|| FILES.map(PathBuf::from).to_vec(), |f| vec![f.into()]);
    let folders = folder.map_or_else(
        || FOLDERS.map(PathBuf::from).to_vec(),
        |dirs| std::env::split_paths(&dirs).collect(),
    );
    let mut found = BTreeMap::new();
    let mut take = |pem: &[u8]| {
        for certificate in from_pem(pem) {
            found.insert(certificate.to_vec(), certificate);
        }
    };
    if let Some(pem) = files.iter().find_map(|f| std::fs::read(f).ok()) {
        take(&pem);
    }
    for entry in folders
        .iter()
        .filter_map(|f| std::fs::read_dir(f).ok())
        .flatten()
        .flatten()
    {
        // The folder holds the bundle too, links to it, and one per certificate
        if let Ok(pem) = std::fs::read(entry.path()) {
            take(&pem);
        }
    }
    found.into_values().collect()
}
