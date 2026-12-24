//! The server's self-signed certificate. Clients pin its SHA-256 fingerprint from the invite, so no
//! CA, host name or expiry check is involved; the certificate is therefore valid for centuries.

use crate::store;
use ambar_core::{AmbarError, Result};
use base64::Engine;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;

const CERT: &str = "cert.pem";
const KEY: &str = "key.pem";

pub fn exists(dir: &Path) -> bool {
    dir.join(CERT).is_file() && dir.join(KEY).is_file()
}

pub fn generate(dir: &Path) -> Result<()> {
    let err = |e: rcgen::Error| AmbarError::internal(format!("could not create the TLS certificate: {e}"));
    let key = rcgen::KeyPair::generate().map_err(err)?;
    let mut params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).map_err(err)?;
    params.distinguished_name.push(rcgen::DnType::CommonName, "Ambar server");
    params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    params.not_after = rcgen::date_time_ymd(4096, 1, 1);
    let cert = params.self_signed(&key).map_err(err)?;
    std::fs::create_dir_all(dir).map_err(store::io_err)?;
    store::atomic_write(&dir.join(KEY), key.serialize_pem().as_bytes(), true)?;
    store::atomic_write(&dir.join(CERT), cert.pem().as_bytes(), false)?;
    Ok(())
}

/// SHA-256 of the certificate (DER), base64url without padding: the value an invite carries.
pub fn fingerprint(cert_der: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(cert_der))
}

pub fn load(dir: &Path) -> Result<(Arc<rustls::ServerConfig>, String)> {
    let bad = |what: &str| AmbarError::internal(format!("the server's TLS {what} is unreadable"));
    let cert = CertificateDer::from_pem_file(dir.join(CERT)).map_err(|_| bad("certificate"))?;
    let key = PrivateKeyDer::from_pem_file(dir.join(KEY)).map_err(|_| bad("key"))?;
    let fp = fingerprint(&cert);
    // The provider is passed explicitly: nothing may rely on a process-wide default being installed.
    // ring is the workspace's provider; rustls deprecates it only for lacking post-quantum key exchange.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(AmbarError::internal)?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .map_err(AmbarError::internal)?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok((Arc::new(cfg), fp))
}
