// SPDX-License-Identifier: GPL-3.0-or-later
//! TLS to an `https` upstream (#10, FS-SR-4). The certificate is always
//! checked: against the system's CA bundle, or against the pinned CA file
//! alone when the config names one. Nothing here can turn the check off.
//!
//! The loading follows `FerroSpot`'s `feed/tls.rs` (same maintainer,
//! GPL-3.0).

use std::io::{self, Read as _};
use std::path::Path;
use std::sync::Arc;

use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::crypto::{CryptoProvider, ring};
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{self, ClientConfig, RootCertStore};

/// Debian's CA bundle (package `ca-certificates`), used without a pinned
/// file.
pub const SYSTEM_ROOTS: &str = "/etc/ssl/certs/ca-certificates.crt";

/// Far above any real bundle (Debian's is about 0.2 MB).
const MAX_CA_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// What an `https` upstream's certificate is checked against, and the name
/// it must be valid for. Read once at start, so every connection shares one
/// session cache.
#[derive(Debug, Clone)]
pub struct Trust {
    config: Arc<ClientConfig>,
    name: ServerName<'static>,
    summary: String,
}

impl Trust {
    /// The trust for `upstream`, a validated URL ([`crate::config`]): `None`
    /// for `http`, and for `https` the pinned `ca_file` alone, or the system
    /// bundle without one. The error says which file can't be used and why.
    #[must_use]
    pub fn for_upstream(upstream: &str, ca_file: Option<&Path>) -> Option<Result<Self, String>> {
        let authority = upstream.strip_prefix("https://")?;
        let authority = authority.split('/').next().unwrap_or_default();
        let host = match authority.strip_prefix('[') {
            Some(v6) => v6.split(']').next(),
            None => authority.split(':').next(),
        };
        let roots = match ca_file {
            Some(path) => ("pinned CA file", path),
            None => ("system roots", Path::new(SYSTEM_ROOTS)),
        };
        Some(Self::read(roots, host.unwrap_or_default()))
    }

    fn read((what, path): (&str, &Path), host: &str) -> Result<Self, String> {
        let err = |why: &str| format!("{what} {}: {why}", path.display());
        let name = ServerName::try_from(host.to_owned())
            .map_err(|_| "the upstream's host is not a name a certificate can match".to_owned())?;
        let meta = std::fs::metadata(path).map_err(|e| err(&e.to_string()))?;
        // Opening a FIFO would block, and a device may never end.
        if !meta.is_file() {
            return Err(err("not a regular file"));
        }
        if meta.len() > MAX_CA_FILE_BYTES {
            return Err(err("too large"));
        }
        let mut pem = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(MAX_CA_FILE_BYTES).read_to_end(&mut pem))
            .map_err(|e| err(&e.to_string()))?;
        let certs = CertificateDer::pem_slice_iter(&pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| err("not valid PEM"))?;
        let mut roots = RootCertStore::empty();
        // A bundle may hold a certificate rustls can't parse: use the others.
        let (added, _) = roots.add_parsable_certificates(certs);
        if added == 0 {
            return Err(err("holds no usable CA certificate"));
        }
        // An explicit provider: the process-wide default panics if it is
        // ambiguous.
        let mut config = ClientConfig::builder_with_provider(Arc::new(provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Self {
            config: Arc::new(config),
            name,
            summary: format!("{what} {} ({added} trusted)", path.display()),
        })
    }

    /// Which roots are in use, for `--check-config` and the start-up log.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// The handshake on a new connection. It is over, and the certificate
    /// checked, before this returns, so the caller has written nothing yet.
    pub(crate) async fn connect(&self, tcp: TcpStream) -> io::Result<TlsStream<TcpStream>> {
        let connector = TlsConnector::from(Arc::clone(&self.config));
        connector.connect(self.name.clone(), tcp).await
    }
}

/// Whether a failed handshake was the certificate being refused.
pub(crate) fn refused_certificate(error: &io::Error) -> bool {
    let inner = error.get_ref().and_then(|e| e.downcast_ref());
    matches!(inner, Some(rustls::Error::InvalidCertificate(_)))
}

/// The one crypto provider this crate uses. Public for the test stubs.
#[expect(
    deprecated,
    reason = "deprecated only for lacking post-quantum key exchange; aws-lc-rs has no prebuilt armv7 bindings"
)]
#[must_use]
pub fn provider() -> CryptoProvider {
    ring::default_provider()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(file: &Path, host: &str) -> String {
        match Trust::read(("pinned CA file", file), host) {
            Ok(t) => panic!("expected a refusal, got {}", t.summary()),
            Err(e) => e,
        }
    }

    #[test]
    fn a_ca_file_that_cant_be_used_says_why() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let file = dir.path().join("ca.pem");
        assert!(refusal(&file, "a").contains("No such file"));
        assert!(refusal(dir.path(), "a").ends_with("not a regular file"));
        let write = |text: &str| std::fs::write(&file, text).unwrap_or_else(|e| panic!("{e}"));
        write("not a certificate\n");
        assert!(refusal(&file, "a").ends_with("holds no usable CA certificate"));
        write("-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----\n");
        assert!(refusal(&file, "a").ends_with("not valid PEM"));
        let big = std::fs::File::create(&file).and_then(|f| f.set_len(MAX_CA_FILE_BYTES + 1));
        big.unwrap_or_else(|e| panic!("{e}"));
        assert!(refusal(&file, "a").ends_with("too large"));
        assert!(refusal(&file, "a..b").contains("host is not a name"));
    }

    #[test]
    fn only_an_https_upstream_has_a_trust() {
        assert!(Trust::for_upstream("http://a", None).is_none());
        let missing = Path::new("/nonexistent/ca.pem");
        for url in ["https://a", "https://[::1]:8443/x", "https://a:8443"] {
            let trust = Trust::for_upstream(url, Some(missing));
            let error = trust.and_then(Result::err).unwrap_or_default();
            assert!(
                error.starts_with("pinned CA file /nonexistent/ca.pem: "),
                "{url}: {error}"
            );
        }
    }
}
