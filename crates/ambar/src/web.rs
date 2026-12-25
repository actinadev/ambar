//! HTTPS to public sites: GitHub for updates, Discord for announcements (DESIGN §6 and §13).
//! Certificates are checked the way the system does it; servers of Ambar are pinned instead, see
//! `ambar_client::Remote`. Blocking: never call this on an async task.

use ambar_core::{AmbarError, Code, Result};
use std::sync::Arc;
use std::time::Duration;

/// A client that follows at most `redirects` redirects, and only to HTTPS.
pub fn client(timeout: Duration, redirects: usize) -> Result<reqwest::blocking::Client> {
    use rustls_platform_verifier::BuilderVerifierExt;
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .and_then(|b| b.with_platform_verifier())
        .map_err(AmbarError::internal)?
        .with_no_client_auth();
    let policy = match redirects {
        0 => reqwest::redirect::Policy::none(),
        n => reqwest::redirect::Policy::custom(
            move |a| {
                if a.previous().len() > n || a.url().scheme() != "https" { a.stop() } else { a.follow() }
            },
        ),
    };
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10))
        .tls_backend_preconfigured(tls)
        .redirect(policy)
        .user_agent(concat!("ambar/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| AmbarError::internal(e.without_url()))
}

/// Why a request got no answer. The address is left out: it may be a secret.
pub fn unreachable(site: &str, e: reqwest::Error) -> AmbarError {
    let why = if e.is_timeout() {
        "it did not answer in time".to_string()
    } else {
        use std::error::Error;
        let e = e.without_url();
        // The innermost reason is the one that says something ("connection refused").
        let mut why: &dyn Error = &e;
        while let Some(s) = why.source() {
            why = s;
        }
        why.to_string()
    };
    AmbarError::new(Code::Offline, format!("{site} cannot be reached: {why}."))
        .hint("Check this computer's internet connection, then try again.")
}
