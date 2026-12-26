//! `/etc/metis/auth.json` as the module sees it: one `idps.<name>` entry plus
//! the global `policy`.

use std::path::Path;

use metis_oidc::OidcError;
use metis_oidc::config::{IdpConfig, parse_idp};
use serde::Deserialize;

use crate::secure_file::{self, SecureFileError};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error(transparent)]
    File(#[from] SecureFileError),
    #[error(transparent)]
    Idp(#[from] OidcError),
    #[error("invalid auth.json: {0}")]
    Json(String),
}

/// The selected IdP and the policy that applies to it.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    /// Name under `idps` (also the key written into `users.json` links).
    pub idp_name: String,
    pub idp: IdpConfig,
    /// `policy.require_mfa` or the IdP's own `require_mfa`.
    pub require_mfa: bool,
    /// `methods` (empty in files written before `metis-authctl`).
    pub methods: Vec<String>,
    pub default_method: Option<String>,
}

/// Method name for local passwords (`metis_config::auth::LOCAL_METHOD`).
pub const LOCAL_METHOD: &str = "local";

impl AuthConfig {
    /// Local + this IdP are both enabled: ask which one before anything else.
    /// A missing `methods` array means the IdP only (no picker).
    pub fn offers_local(&self) -> bool {
        self.methods.iter().any(|m| m == LOCAL_METHOD) && self.methods.contains(&self.idp_name)
    }

    /// Method chosen when the user just presses Enter at the text picker.
    pub fn default_is_local(&self) -> bool {
        self.default_method.as_deref() == Some(LOCAL_METHOD)
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PolicyFile {
    policy: Policy,
    methods: Vec<String>,
    default_method: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Policy {
    require_mfa: bool,
}

pub fn parse(json: &str, idp_name: &str) -> Result<AuthConfig, ConfigError> {
    let policy: PolicyFile =
        serde_json::from_str(json).map_err(|e| ConfigError::Json(e.to_string()))?;
    let idp = parse_idp(json, idp_name)?;
    Ok(AuthConfig {
        idp_name: idp_name.to_string(),
        require_mfa: policy.policy.require_mfa || idp.require_mfa,
        idp,
        methods: policy.methods,
        default_method: policy.default_method,
    })
}

/// Load and validate the configuration. `owner` is the uid the file must
/// belong to (root; see [`secure_file`]).
pub fn load(path: &Path, idp_name: &str, owner: u32) -> Result<AuthConfig, ConfigError> {
    let text = secure_file::read(path, owner)?;
    parse(&text, idp_name)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::secure_file::testing::TempDir;

    const FILE: &str = r#"{
      "version": 1,
      "policy": { "require_mfa": true },
      "idps": {
        "okta": {
          "issuer": "https://acme.okta.com/oauth2/default",
          "client_id": "0oa-example",
          "allowed_groups": ["metis-users"]
        },
        "lax": {
          "issuer": "https://lax.okta.com",
          "client_id": "0oa-lax"
        }
      }
    }"#;

    #[test]
    fn policy_and_idp_merge() {
        let cfg = parse(FILE, "okta").unwrap();
        assert!(cfg.require_mfa);
        assert_eq!(cfg.idp.allowed_groups, vec!["metis-users"]);
        let no_policy = FILE.replace("\"require_mfa\": true", "\"require_mfa\": false");
        assert!(!parse(&no_policy, "lax").unwrap().require_mfa);
        let idp_level = no_policy.replace(
            "\"client_id\": \"0oa-lax\"",
            "\"client_id\": \"0oa-lax\", \"require_mfa\": true",
        );
        assert!(parse(&idp_level, "lax").unwrap().require_mfa);
    }

    #[test]
    fn methods_decide_the_picker() {
        assert!(
            !parse(FILE, "okta").unwrap().offers_local(),
            "legacy: IdP only"
        );
        let both = FILE.replace(
            "\"version\": 1,",
            "\"version\": 1, \"methods\": [\"local\", \"okta\"], \"default_method\": \"local\",",
        );
        let cfg = parse(&both, "okta").unwrap();
        assert!(cfg.offers_local());
        assert!(cfg.default_is_local());
        assert!(
            !parse(&both, "lax").unwrap().offers_local(),
            "lax not enabled"
        );
        let idp_only = FILE.replace(
            "\"version\": 1,",
            "\"version\": 1, \"methods\": [\"okta\"],",
        );
        assert!(!parse(&idp_only, "okta").unwrap().offers_local());
    }

    #[test]
    fn bad_input_is_an_error() {
        assert!(parse("not json", "okta").is_err());
        assert!(parse(FILE, "missing").is_err());
        assert!(parse("[]", "okta").is_err());
        assert!(parse(&FILE.replace("https://acme", "http://acme"), "okta").is_err());
    }

    #[test]
    fn load_checks_the_file() {
        let dir = TempDir::new("cfg");
        let path = dir.path().join("auth.json");
        std::fs::write(&path, FILE).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load(&path, "okta", dir.owner()).is_ok());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(matches!(
            load(&path, "okta", dir.owner()),
            Err(ConfigError::File(SecureFileError::Insecure { .. }))
        ));
        assert!(matches!(
            load(&dir.path().join("absent.json"), "okta", dir.owner()),
            Err(ConfigError::File(SecureFileError::NotFound { .. }))
        ));
    }
}
