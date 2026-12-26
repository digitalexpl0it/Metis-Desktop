//! `/etc/metis/auth.json`: system-wide sign-in methods, policy and identity
//! providers. Root-owned and world-readable (it holds no secret).
//!
//! Readers: the greeter (method picker), Settings (Sign-in & Identity),
//! `metis-authctl` (the only writer) and `pam_metis` (its own minimal parser,
//! kept in sync by a parity test in `metis-authctl`).
//!
//! IdP sections stay raw JSON maps here so unknown keys round-trip untouched
//! and this crate does not depend on `metis-oidc`; `metis-authctl` validates
//! them as `metis_oidc::config::IdpConfig`.
//!
//! Loading never rewrites the file: a legacy file without `methods` is read as
//! "first IdP only" (what `pam_metis` does with it) in memory only, so
//! migrations converge.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Installed location.
pub const SYSTEM_PATH: &str = "/etc/metis/auth.json";
/// Development / test override for [`system_path`].
pub const PATH_ENV: &str = "METIS_AUTH_CONFIG";
/// Method name for local (`pam_unix`) passwords.
pub const LOCAL_METHOD: &str = "local";
/// Upper bound on the file size readers accept.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const CURRENT_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum AuthConfigError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{0}: file is larger than 1 MiB")]
    TooLarge(PathBuf),
    #[error("invalid auth.json: {0}")]
    Json(String),
}

/// How the Metis login screen signs people in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", content = "idp", rename_all = "snake_case")]
pub enum AuthMode {
    /// Local passwords only (`pam_metis` not in the stack).
    Local,
    /// The greeter offers both; picking local falls through to `pam_unix`.
    LocalIdp(String),
    /// Work or school account only (local stays available on TTYs).
    Idp(String),
}

impl AuthMode {
    pub fn idp(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::LocalIdp(name) | Self::Idp(name) => Some(name),
        }
    }

    pub fn allows_local(&self) -> bool {
        !matches!(self, Self::Idp(_))
    }

    /// `methods` array written for this mode (local first).
    pub fn methods(&self) -> Vec<String> {
        match self {
            Self::Local => vec![LOCAL_METHOD.into()],
            Self::LocalIdp(name) => vec![LOCAL_METHOD.into(), name.clone()],
            Self::Idp(name) => vec![name.clone()],
        }
    }

    /// Short CLI / JSON name: `local`, `local-idp`, `idp`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::LocalIdp(_) => "local-idp",
            Self::Idp(_) => "idp",
        }
    }
}

fn version_one() -> u32 {
    CURRENT_VERSION
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthPolicy {
    /// `always` (default) / `never`; reserved for per-group policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_login: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub require_mfa: bool,
    /// When false, only an administrator may bind an IdP identity to a local
    /// account. Default true so a signed-in user can link their own account.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub allow_self_link: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for AuthPolicy {
    fn default() -> Self {
        Self {
            local_login: None,
            require_mfa: false,
            allow_self_link: true,
            extra: Map::new(),
        }
    }
}

impl AuthPolicy {
    fn is_empty(&self) -> bool {
        self.local_login.is_none()
            && !self.require_mfa
            && self.allow_self_link
            && self.extra.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthFile {
    #[serde(default = "version_one")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_method: Option<String>,
    /// Deployed by config management: Settings shows it read-only.
    #[serde(default, skip_serializing_if = "is_false")]
    pub managed: bool,
    #[serde(default, skip_serializing_if = "AuthPolicy::is_empty")]
    pub policy: AuthPolicy,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub idps: BTreeMap<String, Map<String, Value>>,
    /// Branding, provisioning, offline, ... (kept verbatim).
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for AuthFile {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            methods: vec![LOCAL_METHOD.into()],
            default_method: None,
            managed: false,
            policy: AuthPolicy::default(),
            idps: BTreeMap::new(),
            extra: Map::new(),
        }
    }
}

impl AuthFile {
    pub fn parse(json: &str) -> Result<Self, AuthConfigError> {
        serde_json::from_str(json).map_err(|e| AuthConfigError::Json(e.to_string()))
    }

    /// Pretty JSON with a trailing newline (stable: parse → serialise is a
    /// fixed point).
    pub fn to_pretty_json(&self) -> Result<String, AuthConfigError> {
        let mut text =
            serde_json::to_string_pretty(self).map_err(|e| AuthConfigError::Json(e.to_string()))?;
        text.push('\n');
        Ok(text)
    }

    fn known_idp(&self, name: &str) -> bool {
        self.idps.contains_key(name)
    }

    /// Effective sign-in mode. Methods naming an unknown IdP are ignored, so a
    /// half-edited file degrades to local rather than locking people out.
    ///
    /// A file without `methods` (written before `metis-authctl`) is read the
    /// way `pam_metis` treats it: the IdP only, no method picker.
    pub fn mode(&self) -> AuthMode {
        if self.methods.is_empty() {
            let idp = self
                .default_method
                .as_deref()
                .filter(|m| self.known_idp(m))
                .map(str::to_string)
                .or_else(|| self.idps.keys().next().cloned());
            return idp.map_or(AuthMode::Local, AuthMode::Idp);
        }
        let local = self.methods.iter().any(|m| m == LOCAL_METHOD);
        let idps: Vec<&String> = self.methods.iter().filter(|m| self.known_idp(m)).collect();
        let idp = self
            .default_method
            .as_ref()
            .filter(|m| idps.contains(m))
            .or_else(|| idps.first().copied())
            .cloned();
        match (local, idp) {
            (_, None) => AuthMode::Local,
            (true, Some(name)) => AuthMode::LocalIdp(name),
            (false, Some(name)) => AuthMode::Idp(name),
        }
    }

    /// Switch modes; the IdP section must already exist for IdP modes.
    pub fn set_mode(&mut self, mode: &AuthMode) {
        self.methods = mode.methods();
        self.default_method = mode.idp().map(str::to_string);
    }

    /// Display name for an IdP (`label`, else the capitalised key).
    pub fn idp_label(&self, name: &str) -> String {
        self.idps
            .get(name)
            .and_then(|idp| idp.get("label"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .map_or_else(|| capitalise(name), str::to_string)
    }

    /// Hosts the login screen's sign-in page may navigate to for an IdP: the
    /// issuer's host plus `web_allowed_hosts` (lowercase, deduplicated;
    /// invalid entries dropped).
    pub fn idp_web_hosts(&self, name: &str) -> Vec<String> {
        let Some(idp) = self.idps.get(name) else {
            return Vec::new();
        };
        let mut hosts: Vec<String> = idp
            .get("issuer")
            .and_then(Value::as_str)
            .and_then(https_host)
            .into_iter()
            .collect();
        let extra = idp
            .get("web_allowed_hosts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| valid_host(h));
        for host in extra.take(MAX_WEB_HOSTS) {
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        hosts
    }

    /// Icon for an IdP on the login screen (`icon`, only when [`valid_icon`]).
    pub fn idp_icon(&self, name: &str) -> Option<String> {
        self.idps
            .get(name)
            .and_then(|idp| idp.get("icon"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|icon| valid_icon(icon))
            .map(str::to_string)
    }
}

/// Most `web_allowed_hosts` entries honoured per IdP.
pub const MAX_WEB_HOSTS: usize = 16;

/// Lowercase DNS name (`acme.okta.com`), no port, no wildcard.
pub fn valid_host(host: &str) -> bool {
    (1..=253).contains(&host.len())
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

/// Lowercase host of an `https://` URL; `None` for any other scheme, user
/// info (`https://a@b`), a port other than 443, or an invalid host.
pub fn https_host(url: &str) -> Option<String> {
    let rest = url
        .get(..8)
        .filter(|scheme| scheme.eq_ignore_ascii_case("https://"))
        .map(|_| &url[8..])?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return None;
    }
    let host = match authority.rsplit_once(':') {
        Some((host, "443")) => host,
        Some(_) => return None,
        None => authority,
    };
    let host = host.to_ascii_lowercase();
    valid_host(&host).then_some(host)
}

/// Longest `icon` value accepted.
pub const MAX_ICON_LEN: usize = 256;

/// Is `icon` something the login screen may show: a Freedesktop icon name
/// (`security-high-symbolic`) or an absolute path to a `.svg` / `.png` file
/// (no `..`, no control characters)?
pub fn valid_icon(icon: &str) -> bool {
    if icon.is_empty() || icon.len() > MAX_ICON_LEN {
        return false;
    }
    if icon.starts_with('/') {
        let path = Path::new(icon);
        let ext_ok = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("png"));
        return ext_ok
            && !icon.chars().any(char::is_control)
            && !path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir));
    }
    icon.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn capitalise(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// `$METIS_AUTH_CONFIG` when set (dev / tests), else [`SYSTEM_PATH`].
pub fn system_path() -> PathBuf {
    std::env::var_os(PATH_ENV)
        .filter(|p| !p.is_empty())
        .map_or_else(|| PathBuf::from(SYSTEM_PATH), PathBuf::from)
}

/// Read `path`. A missing file is `Ok(None)` (local only).
pub fn load(path: &Path) -> Result<Option<AuthFile>, AuthConfigError> {
    let io_err = |source| AuthConfigError::Io {
        path: path.to_path_buf(),
        source,
    };
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_err(e)),
    };
    if meta.len() > MAX_FILE_BYTES {
        return Err(AuthConfigError::TooLarge(path.to_path_buf()));
    }
    let text = std::fs::read_to_string(path).map_err(io_err)?;
    AuthFile::parse(&text).map(Some)
}

/// Like [`load`] but any problem reads as local only (greeter / status use).
pub fn load_mode(path: &Path) -> (AuthMode, Option<AuthFile>) {
    match load(path) {
        Ok(Some(file)) => (file.mode(), Some(file)),
        Ok(None) => (AuthMode::Local, None),
        Err(e) => {
            tracing::warn!("{e}; treating sign-in as local only");
            (AuthMode::Local, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADR: &str = r#"{
      "version": 1,
      "methods": ["local", "yubikey", "okta"],
      "default_method": "okta",
      "policy": { "local_login": "always", "require_mfa": true, "max_attempts": 5 },
      "branding": { "org_name": "Acme" },
      "idps": {
        "okta": {
          "label": "Acme Okta",
          "issuer": "https://acme.okta.com/oauth2/default",
          "client_id": "0oa-example",
          "web_allowed_hosts": ["acme.okta.com"]
        },
        "entra": { "mode": "himmelblau" }
      }
    }"#;

    #[test]
    fn parses_adr_example_and_preserves_unknown_keys() {
        let file = AuthFile::parse(ADR).unwrap();
        assert_eq!(file.mode(), AuthMode::LocalIdp("okta".into()));
        assert!(file.policy.require_mfa);
        assert!(file.policy.allow_self_link);
        assert_eq!(file.policy.extra["max_attempts"], 5);
        assert_eq!(file.extra["branding"]["org_name"], "Acme");
        assert_eq!(file.idps["okta"]["web_allowed_hosts"][0], "acme.okta.com");
        assert_eq!(file.idp_label("okta"), "Acme Okta");
        assert_eq!(file.idp_label("entra"), "Entra");
    }

    #[test]
    fn icons_are_names_or_safe_paths() {
        for ok in [
            "security-high-symbolic",
            "my_icon.v2",
            "/usr/share/icons/acme/okta.svg",
            "/opt/acme/logo.PNG",
        ] {
            assert!(valid_icon(ok), "{ok}");
        }
        for bad in [
            "",
            "has space",
            "../logo.svg",
            "/opt/../etc/logo.svg",
            "/opt/acme/logo.jpg",
            "/opt/acme/logo",
            "/opt/acme/lo\ngo.svg",
            "icon;rm",
        ] {
            assert!(!valid_icon(bad), "{bad:?}");
        }
        assert!(!valid_icon(&"a".repeat(MAX_ICON_LEN + 1)));

        let file = AuthFile::parse(
            r#"{"version":1,"idps":{"a":{"icon":" acme-logo "},"b":{"icon":"../x.svg"},"c":{}}}"#,
        )
        .unwrap();
        assert_eq!(file.idp_icon("a").as_deref(), Some("acme-logo"));
        assert_eq!(file.idp_icon("b"), None);
        assert_eq!(file.idp_icon("c"), None);
    }

    #[test]
    fn https_hosts() {
        for (url, host) in [
            (
                "https://acme.okta.com/oauth2/default",
                Some("acme.okta.com"),
            ),
            ("HTTPS://Acme.Okta.com", Some("acme.okta.com")),
            ("https://acme.okta.com:443/x?y#z", Some("acme.okta.com")),
            ("https://acme.okta.com?x", Some("acme.okta.com")),
            ("http://acme.okta.com", None),
            ("https://evil@acme.okta.com", None),
            ("https://acme.okta.com:8443/", None),
            ("https://", None),
            ("https://acme..com", None),
            ("https://-acme.com", None),
            ("about:blank", None),
            ("javascript:alert(1)", None),
        ] {
            assert_eq!(https_host(url).as_deref(), host, "{url}");
        }
    }

    #[test]
    fn web_hosts_are_issuer_plus_allowed() {
        let file = AuthFile::parse(
            r#"{"version":1,"idps":{"okta":{
                "issuer":"https://acme.okta.com/oauth2/default",
                "web_allowed_hosts":["Login.Acme.com","acme.okta.com","bad host","*.x.com",7]}}}"#,
        )
        .unwrap();
        assert_eq!(
            file.idp_web_hosts("okta"),
            vec!["acme.okta.com".to_string(), "login.acme.com".into()]
        );
        assert!(file.idp_web_hosts("missing").is_empty());
    }

    #[test]
    fn serialisation_is_a_fixed_point() {
        let once = AuthFile::parse(ADR).unwrap().to_pretty_json().unwrap();
        let twice = AuthFile::parse(&once).unwrap().to_pretty_json().unwrap();
        assert_eq!(once, twice);
        let default = AuthFile::default().to_pretty_json().unwrap();
        assert_eq!(
            AuthFile::parse(&default).unwrap().to_pretty_json().unwrap(),
            default
        );
    }

    #[test]
    fn pam_metis_fixture_without_methods_reads_as_idp_only() {
        let legacy = r#"{
          "version": 1,
          "policy": { "require_mfa": true },
          "idps": { "okta": { "issuer": "https://a.okta.com", "client_id": "x" } }
        }"#;
        let file = AuthFile::parse(legacy).unwrap();
        assert_eq!(file.mode(), AuthMode::Idp("okta".into()));
        // No migration on load: the methods array is still absent.
        assert!(!file.to_pretty_json().unwrap().contains("methods"));
    }

    #[test]
    fn modes() {
        let mut file = AuthFile::parse(ADR).unwrap();
        for mode in [
            AuthMode::Local,
            AuthMode::LocalIdp("okta".into()),
            AuthMode::Idp("okta".into()),
        ] {
            file.set_mode(&mode);
            assert_eq!(file.mode(), mode);
        }
        file.methods = vec!["ghost".into()];
        assert_eq!(file.mode(), AuthMode::Local, "unknown IdP degrades");
        file.methods = vec!["okta".into()];
        file.default_method = None;
        assert_eq!(file.mode(), AuthMode::Idp("okta".into()));
        assert_eq!(AuthFile::default().mode(), AuthMode::Local);
    }

    #[test]
    fn load_missing_and_bad() {
        let dir = std::env::temp_dir().join(format!("metis-auth-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("auth.json");
        let _ = std::fs::remove_file(&path);
        assert!(load(&path).unwrap().is_none());
        std::fs::write(&path, "{ nope").unwrap();
        assert!(matches!(load(&path), Err(AuthConfigError::Json(_))));
        assert_eq!(load_mode(&path).0, AuthMode::Local);
        std::fs::write(&path, ADR).unwrap();
        assert_eq!(load_mode(&path).0, AuthMode::LocalIdp("okta".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mode_serde_shape() {
        let json = serde_json::to_string(&AuthMode::LocalIdp("okta".into())).unwrap();
        assert_eq!(json, r#"{"mode":"local_idp","idp":"okta"}"#);
        let local: AuthMode = serde_json::from_str(r#"{"mode":"local"}"#).unwrap();
        assert_eq!(local, AuthMode::Local);
    }
}
