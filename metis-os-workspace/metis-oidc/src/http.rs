//! Blocking HTTPS transport. No async runtime: this code must be callable
//! from inside PAM modules hosted by greetd, sshd or the compositor.

use std::time::Duration;

use zeroize::Zeroizing;

use crate::OidcError;

/// Largest response body accepted from the identity provider.
pub const MAX_BODY_BYTES: u64 = 256 * 1024;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Response bodies can hold tokens, so they are wiped on drop.
pub struct HttpResponse {
    pub status: u16,
    pub body: Zeroizing<Vec<u8>>,
}

impl HttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

impl std::fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("body", &format_args!("<{} bytes>", self.body.len()))
            .finish()
    }
}

pub trait HttpClient {
    fn get(&self, url: &str) -> Result<HttpResponse, OidcError>;
    fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<HttpResponse, OidcError>;
}

impl<T: HttpClient + ?Sized> HttpClient for &T {
    fn get(&self, url: &str) -> Result<HttpResponse, OidcError> {
        (**self).get(url)
    }
    fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<HttpResponse, OidcError> {
        (**self).post_form(url, form)
    }
}

/// `ureq` + rustls (aws-lc-rs) + the system trust store, so enterprise
/// TLS-inspecting proxies with a locally installed CA keep working.
pub struct UreqClient {
    agent: ureq::Agent,
}

impl UreqClient {
    pub fn new(timeout: Duration) -> Self {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_connect(Some(timeout))
            .timeout_global(Some(timeout))
            .user_agent(concat!("metis-oidc/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build()
            .into();
        Self { agent }
    }

    fn finish(
        url: &str,
        result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<HttpResponse, OidcError> {
        let mut response = result.map_err(|e| http_error(url, &e))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| http_error(url, &e))?;
        Ok(HttpResponse {
            status,
            body: Zeroizing::new(body),
        })
    }
}

impl Default for UreqClient {
    fn default() -> Self {
        Self::new(DEFAULT_TIMEOUT)
    }
}

fn http_error(url: &str, err: &ureq::Error) -> OidcError {
    OidcError::Http {
        url: url.to_string(),
        message: err.to_string(),
    }
}

impl HttpClient for UreqClient {
    fn get(&self, url: &str) -> Result<HttpResponse, OidcError> {
        require_https(url)?;
        let result = self
            .agent
            .get(url)
            .header("Accept", "application/json")
            .call();
        Self::finish(url, result)
    }

    fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<HttpResponse, OidcError> {
        require_https(url)?;
        let result = self
            .agent
            .post(url)
            .header("Accept", "application/json")
            .send_form(form.iter().copied());
        Self::finish(url, result)
    }
}

/// Host part of an `https://` URL, lowercased. Rejects other schemes and
/// URLs carrying credentials.
pub fn https_host(url: &str) -> Result<String, OidcError> {
    let untrusted = |reason| OidcError::UntrustedUrl {
        url: url.to_string(),
        reason,
    };
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| untrusted("not https"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(untrusted("no host"));
    }
    if authority.contains('@') {
        return Err(untrusted("credentials in URL"));
    }
    Ok(authority.to_ascii_lowercase())
}

pub fn require_https(url: &str) -> Result<(), OidcError> {
    https_host(url).map(|_| ())
}

#[cfg(test)]
pub(crate) mod fake {
    use std::cell::RefCell;
    use std::collections::{HashMap, VecDeque};

    use zeroize::Zeroizing;

    use super::{HttpClient, HttpResponse};
    use crate::OidcError;

    pub type Form = Vec<(String, String)>;

    /// Scripted transport: each URL answers with its queued responses in order.
    #[derive(Default)]
    pub struct FakeHttp {
        routes: RefCell<HashMap<String, VecDeque<(u16, String)>>>,
        pub forms: RefCell<Vec<(String, Form)>>,
        pub gets: RefCell<Vec<String>>,
    }

    impl FakeHttp {
        pub fn push(&self, url: &str, status: u16, body: impl Into<String>) {
            self.routes
                .borrow_mut()
                .entry(url.to_string())
                .or_default()
                .push_back((status, body.into()));
        }

        fn next(&self, url: &str) -> Result<HttpResponse, OidcError> {
            let (status, body) = self
                .routes
                .borrow_mut()
                .get_mut(url)
                .and_then(VecDeque::pop_front)
                .ok_or_else(|| OidcError::Http {
                    url: url.to_string(),
                    message: "no scripted response".into(),
                })?;
            Ok(HttpResponse {
                status,
                body: Zeroizing::new(body.into_bytes()),
            })
        }
    }

    impl HttpClient for FakeHttp {
        fn get(&self, url: &str) -> Result<HttpResponse, OidcError> {
            self.gets.borrow_mut().push(url.to_string());
            self.next(url)
        }

        fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<HttpResponse, OidcError> {
            self.forms.borrow_mut().push((
                url.to_string(),
                form.iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ));
            self.next(url)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_host_rules() {
        assert_eq!(
            https_host("https://Acme.okta.com/oauth2/default").ok(),
            Some("acme.okta.com".into())
        );
        assert_eq!(
            https_host("https://acme.okta.com:8443?x").ok(),
            Some("acme.okta.com:8443".into())
        );
        assert!(https_host("http://acme.okta.com").is_err());
        assert!(https_host("https://user:pw@acme.okta.com/").is_err());
        assert!(https_host("https:///path").is_err());
    }
}
