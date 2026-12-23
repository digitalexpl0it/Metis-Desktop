//! OpenID Connect discovery (`/.well-known/openid-configuration`).

use serde::{Deserialize, Serialize};

use crate::OidcError;
use crate::http::{HttpClient, https_host};

pub const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderMetadata {
    pub issuer: String,
    #[serde(default)]
    pub device_authorization_endpoint: Option<String>,
    pub token_endpoint: String,
    pub jwks_uri: String,
    #[serde(default)]
    pub code_challenge_methods_supported: Vec<String>,
    #[serde(default)]
    pub grant_types_supported: Vec<String>,
    #[serde(default)]
    pub id_token_signing_alg_values_supported: Vec<String>,
}

impl ProviderMetadata {
    pub fn device_endpoint(&self) -> Result<&str, OidcError> {
        self.device_authorization_endpoint
            .as_deref()
            .ok_or(OidcError::NoDeviceFlow)
    }

    pub fn supports_pkce_s256(&self) -> bool {
        self.code_challenge_methods_supported
            .iter()
            .any(|m| m == "S256")
    }
}

pub fn discovery_url(issuer: &str) -> String {
    format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    )
}

/// Fetch and validate provider metadata.
///
/// The returned `issuer` must equal the configured one, and every endpoint
/// must be https on the issuer's host (or one of `extra_hosts`, for providers
/// such as Google that split endpoints across domains).
pub fn discover(
    http: &dyn HttpClient,
    issuer: &str,
    extra_hosts: &[String],
) -> Result<ProviderMetadata, OidcError> {
    let issuer_host = https_host(issuer)?;
    let url = discovery_url(issuer);
    let response = http.get(&url)?;
    if !response.is_success() {
        return Err(OidcError::Status {
            url,
            status: response.status,
        });
    }
    let metadata: ProviderMetadata =
        serde_json::from_slice(&response.body).map_err(|e| OidcError::Json {
            url: url.clone(),
            message: e.to_string(),
        })?;

    if metadata.issuer.trim_end_matches('/') != issuer.trim_end_matches('/') {
        return Err(OidcError::IssuerMismatch {
            expected: issuer.to_string(),
            actual: metadata.issuer,
        });
    }

    let allowed = |endpoint: &str| -> Result<(), OidcError> {
        let host = https_host(endpoint)?;
        if host == issuer_host || extra_hosts.iter().any(|h| h.eq_ignore_ascii_case(&host)) {
            Ok(())
        } else {
            Err(OidcError::UntrustedUrl {
                url: endpoint.to_string(),
                reason: "endpoint host differs from the issuer",
            })
        }
    };
    allowed(&metadata.token_endpoint)?;
    allowed(&metadata.jwks_uri)?;
    allowed(metadata.device_endpoint()?)?;
    Ok(metadata)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::http::fake::FakeHttp;

    pub const ISSUER: &str = "https://example.okta.com/oauth2/default";
    pub const DEVICE: &str = "https://example.okta.com/oauth2/default/v1/device/authorize";
    pub const TOKEN: &str = "https://example.okta.com/oauth2/default/v1/token";
    pub const JWKS: &str = "https://example.okta.com/oauth2/default/v1/keys";

    pub fn metadata_json(issuer: &str, token: &str) -> String {
        serde_json::json!({
            "issuer": issuer,
            "device_authorization_endpoint": DEVICE,
            "token_endpoint": token,
            "jwks_uri": JWKS,
            "code_challenge_methods_supported": ["S256"],
            "grant_types_supported": ["authorization_code", DEVICE_CODE_GRANT],
        })
        .to_string()
    }

    pub fn metadata() -> ProviderMetadata {
        serde_json::from_str(&metadata_json(ISSUER, TOKEN)).unwrap()
    }

    #[test]
    fn accepts_matching_issuer() {
        let http = FakeHttp::default();
        http.push(&discovery_url(ISSUER), 200, metadata_json(ISSUER, TOKEN));
        let meta = discover(&http, ISSUER, &[]).unwrap();
        assert_eq!(meta.device_endpoint().unwrap(), DEVICE);
        assert!(meta.supports_pkce_s256());
    }

    #[test]
    fn rejects_issuer_mismatch() {
        let http = FakeHttp::default();
        http.push(
            &discovery_url(ISSUER),
            200,
            metadata_json("https://evil.example.com/oauth2/default", TOKEN),
        );
        assert!(matches!(
            discover(&http, ISSUER, &[]),
            Err(OidcError::IssuerMismatch { .. })
        ));
    }

    #[test]
    fn rejects_http_or_foreign_endpoints() {
        for token in [
            "http://example.okta.com/oauth2/default/v1/token",
            "https://evil.example.com/token",
        ] {
            let http = FakeHttp::default();
            http.push(&discovery_url(ISSUER), 200, metadata_json(ISSUER, token));
            assert!(matches!(
                discover(&http, ISSUER, &[]),
                Err(OidcError::UntrustedUrl { .. })
            ));
        }
        let http = FakeHttp::default();
        http.push(
            &discovery_url(ISSUER),
            200,
            metadata_json(ISSUER, "https://tokens.example.com/token"),
        );
        assert!(discover(&http, ISSUER, &["tokens.example.com".into()]).is_ok());
    }

    #[test]
    fn rejects_http_issuer() {
        let http = FakeHttp::default();
        assert!(discover(&http, "http://example.okta.com", &[]).is_err());
    }
}
