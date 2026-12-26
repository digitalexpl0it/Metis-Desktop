//! The `idps.<name>` part of `/etc/metis/auth.json`.
//!
//! Only the fields this crate needs; the rest of the ADR schema (methods,
//! branding, provisioning, ...) is ignored here so the full file parses. The
//! whole file is `metis_config::auth::AuthFile`; `metis-authctl` merges a
//! serialised [`IdpConfig`] into its raw `idps.<name>` map ([`IdpConfig::FIELDS`]).

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::OidcError;
use crate::device::PkceMode;
use crate::http::require_https;
use crate::jwt::VerifiedIdentity;
use crate::mapping::MappingRules;

pub const DEFAULT_AUTH_CONFIG: &str = "/etc/metis/auth.json";
pub const DEFAULT_MAX_POLL_SECS: u64 = 300;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IdpConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Login-screen icon: a Freedesktop icon name or an absolute `.svg`/`.png`
    /// path (see `metis_config::auth::valid_icon`). Display only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub issuer: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub use_pkce: PkceMode,
    pub claim_field: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_regex: Option<String>,
    pub allowed_domains: Vec<String>,
    pub require_mfa: bool,
    /// Reject tokens from an IdP session that predates this sign-in.
    pub require_fresh_auth: bool,
    pub max_poll_seconds: u64,
    /// The ID token must list one of these groups (empty: no group check).
    pub allowed_groups: Vec<String>,
    /// Claim holding the user's groups (`groups` for Okta).
    pub groups_claim: String,
    /// Extra hosts allowed for discovery endpoints (e.g. Google).
    pub extra_endpoint_hosts: Vec<String>,
}

impl Default for IdpConfig {
    fn default() -> Self {
        Self {
            label: None,
            icon: None,
            issuer: String::new(),
            client_id: String::new(),
            scopes: ["openid", "profile", "email"].map(String::from).to_vec(),
            use_pkce: PkceMode::Auto,
            claim_field: "email".into(),
            claim_regex: None,
            allowed_domains: Vec::new(),
            require_mfa: false,
            require_fresh_auth: true,
            max_poll_seconds: DEFAULT_MAX_POLL_SECS,
            allowed_groups: Vec::new(),
            groups_claim: "groups".into(),
            extra_endpoint_hosts: Vec::new(),
        }
    }
}

impl IdpConfig {
    /// Every key this struct owns in `idps.<name>` (other keys belong to later
    /// features and are preserved by writers).
    pub const FIELDS: &[&str] = &[
        "label",
        "icon",
        "issuer",
        "client_id",
        "scopes",
        "use_pkce",
        "claim_field",
        "claim_regex",
        "allowed_domains",
        "require_mfa",
        "require_fresh_auth",
        "max_poll_seconds",
        "allowed_groups",
        "groups_claim",
        "extra_endpoint_hosts",
    ];

    pub fn validate(&self) -> Result<(), OidcError> {
        if self.issuer.trim().is_empty() || self.client_id.trim().is_empty() {
            return Err(OidcError::Config(
                "issuer and client_id are required".into(),
            ));
        }
        require_https(&self.issuer)?;
        if !self.scopes.iter().any(|s| s == "openid") {
            return Err(OidcError::Config("scopes must include openid".into()));
        }
        if self.max_poll_seconds == 0 {
            return Err(OidcError::Config("max_poll_seconds must be > 0".into()));
        }
        if !self.allowed_groups.is_empty() && self.groups_claim.trim().is_empty() {
            return Err(OidcError::Config(
                "allowed_groups needs a groups_claim".into(),
            ));
        }
        Ok(())
    }

    /// Group policy: when `allowed_groups` is set, the identity must carry
    /// at least one of them in `groups_claim`.
    pub fn authorize(&self, identity: &VerifiedIdentity) -> Result<(), OidcError> {
        if self.allowed_groups.is_empty() {
            return Ok(());
        }
        let groups = identity.groups(&self.groups_claim);
        if groups.iter().any(|g| self.allowed_groups.contains(g)) {
            Ok(())
        } else {
            Err(OidcError::NotAuthorized(
                "the account is not in a group allowed to sign in here".into(),
            ))
        }
    }

    pub fn mapping_rules(&self) -> MappingRules {
        MappingRules {
            claim_field: self.claim_field.clone(),
            claim_regex: self.claim_regex.clone(),
            allowed_domains: self.allowed_domains.clone(),
        }
    }
}

#[derive(Deserialize)]
struct AuthFile {
    #[serde(default)]
    idps: Map<String, Value>,
}

pub fn parse_idp(json: &str, name: &str) -> Result<IdpConfig, OidcError> {
    let file: AuthFile =
        serde_json::from_str(json).map_err(|e| OidcError::Config(e.to_string()))?;
    let value = file
        .idps
        .get(name)
        .cloned()
        .ok_or_else(|| OidcError::Config(format!("no idps.{name} entry")))?;
    let idp: IdpConfig = serde_json::from_value(value)
        .map_err(|e| OidcError::Config(format!("idps.{name}: {e}")))?;
    idp.validate()?;
    Ok(idp)
}

pub fn load_idp(path: &Path, name: &str) -> Result<IdpConfig, OidcError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| OidcError::Config(format!("{}: {e}", path.display())))?;
    parse_idp(&text, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADR_EXAMPLE: &str = r#"{
      "version": 1,
      "methods": ["local", "yubikey", "okta"],
      "policy": { "require_mfa": true },
      "idps": {
        "okta": {
          "label": "Okta",
          "issuer": "https://acme.okta.com/oauth2/default",
          "client_id": "0oa-example",
          "client_secret_file": null,
          "scopes": ["openid", "profile", "email", "groups", "offline_access"],
          "use_pkce": "auto",
          "claim_field": "email",
          "claim_regex": "^([a-z0-9._-]+)@acme\\.com$",
          "allowed_domains": ["acme.com"],
          "web_allowed_hosts": ["acme.okta.com"],
          "max_poll_seconds": 300
        },
        "entra": { "mode": "himmelblau" }
      }
    }"#;

    #[test]
    fn parses_adr_example() {
        let idp = parse_idp(ADR_EXAMPLE, "okta").unwrap();
        assert_eq!(idp.client_id, "0oa-example");
        assert_eq!(idp.use_pkce, PkceMode::Auto);
        assert!(idp.require_fresh_auth);
        assert_eq!(idp.mapping_rules().allowed_domains, vec!["acme.com"]);
    }

    #[test]
    fn group_policy() {
        let mut idp = parse_idp(ADR_EXAMPLE, "okta").unwrap();
        let identity = |groups: serde_json::Value| VerifiedIdentity {
            sub: "00u1".into(),
            email: None,
            email_verified: None,
            preferred_username: None,
            name: None,
            amr: Vec::new(),
            auth_time: None,
            iat: 0,
            exp: 0,
            alg: "RS256".into(),
            kid: None,
            claims: serde_json::json!({ "groups": groups })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        };
        assert!(idp.authorize(&identity(serde_json::json!([]))).is_ok());
        idp.allowed_groups = vec!["metis-users".into()];
        assert!(
            idp.authorize(&identity(serde_json::json!(["everyone", "metis-users"])))
                .is_ok()
        );
        assert!(
            idp.authorize(&identity(serde_json::json!("metis-users")))
                .is_ok()
        );
        for bad in [
            serde_json::json!(["everyone"]),
            serde_json::json!([]),
            serde_json::json!(null),
            serde_json::json!(7),
        ] {
            assert!(
                matches!(
                    idp.authorize(&identity(bad)),
                    Err(OidcError::NotAuthorized(_))
                ),
                "denied"
            );
        }
        idp.groups_claim.clear();
        assert!(idp.validate().is_err());
    }

    #[test]
    fn serialises_every_field_it_owns() {
        let mut idp = parse_idp(ADR_EXAMPLE, "okta").unwrap();
        idp.icon = Some("security-high-symbolic".into());
        let value = serde_json::to_value(&idp).unwrap();
        let keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        for key in &keys {
            assert!(IdpConfig::FIELDS.contains(key), "{key} missing from FIELDS");
        }
        assert_eq!(keys.len(), IdpConfig::FIELDS.len());
        let back: IdpConfig = serde_json::from_value(value).unwrap();
        assert_eq!(back, idp);
        idp.label = None;
        idp.icon = None;
        idp.claim_regex = None;
        let value = serde_json::to_value(&idp).unwrap();
        assert_eq!(
            value.as_object().unwrap().len(),
            IdpConfig::FIELDS.len() - 3
        );
    }

    #[test]
    fn rejects_missing_or_insecure() {
        assert!(parse_idp(ADR_EXAMPLE, "entra").is_err());
        assert!(parse_idp(ADR_EXAMPLE, "google").is_err());
        let http = ADR_EXAMPLE.replace("https://acme", "http://acme");
        assert!(parse_idp(&http, "okta").is_err());
        let no_openid = ADR_EXAMPLE.replace("\"openid\", ", "");
        assert!(parse_idp(&no_openid, "okta").is_err());
    }
}
