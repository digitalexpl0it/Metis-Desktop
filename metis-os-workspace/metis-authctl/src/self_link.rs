//! Bind the caller's own local account to a verified IdP identity.
//!
//! Settings runs the device flow as the user, then `pkexec metis-authctl
//! link-self --stdin` with the ID token. The helper re-verifies the token,
//! takes the local username from `PKEXEC_UID` / `SUDO_UID`, and writes
//! `users.json`. A typed subject or email is never accepted.

use metis_oidc::http::{DEFAULT_TIMEOUT, HttpClient, UreqClient};
use serde::{Deserialize, Serialize};

use crate::AuthctlError;
use crate::links::LinkEntry;
use crate::paths::Paths;
use crate::probe;
use crate::render;

/// Largest ID token accepted on stdin.
pub const MAX_TOKEN_BYTES: usize = 16 * 1024;

#[derive(Debug, Deserialize)]
pub struct LinkSelfRequest {
    pub id_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfLinkStatus {
    pub user: String,
    pub allow_self_link: bool,
    pub idp_name: Option<String>,
    pub idp_label: Option<String>,
    pub link: Option<LinkEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfLinked {
    pub user: String,
    pub idp: String,
    pub sub: String,
    pub email: Option<String>,
    pub display_name: String,
}

/// Resolve the unprivileged caller. Root without `PKEXEC_UID` / `SUDO_UID`
/// cannot self-link.
pub fn caller_account() -> Result<(u32, String), AuthctlError> {
    let uid = env_uid("PKEXEC_UID")
        .or_else(|| env_uid("SUDO_UID"))
        .ok_or_else(|| {
            AuthctlError::Invalid(
                "link-self needs the signed-in user (run it through pkexec or sudo)".into(),
            )
        })?;
    if uid < pam_metis::flow::MIN_UID {
        return Err(AuthctlError::Invalid(
            "system accounts cannot link a work or school identity this way".into(),
        ));
    }
    let user = crate::accounts::account_name(uid)
        .ok_or_else(|| AuthctlError::Invalid(format!("no local account for uid {uid}")))?;
    Ok((uid, user))
}

fn env_uid(name: &str) -> Option<u32> {
    std::env::var(name).ok()?.parse().ok()
}

pub fn status(paths: &Paths, user: &str) -> Result<SelfLinkStatus, AuthctlError> {
    let file = load_auth(paths)?;
    let idp_name = configured_idp(&file);
    let link = pam_metis::links::load(&paths.links, paths.owner)
        .ok()
        .and_then(|table| {
            table.get(user).map(|link| LinkEntry {
                user: user.to_string(),
                idp: link.idp.clone(),
                sub: link.sub.clone(),
                account_exists: true,
            })
        });
    Ok(SelfLinkStatus {
        user: user.to_string(),
        allow_self_link: file.policy.allow_self_link,
        idp_label: idp_name.as_deref().map(|name| file.idp_label(name)),
        idp_name,
        link,
    })
}

pub fn link_self(paths: &Paths, user: &str, id_token: &str) -> Result<SelfLinked, AuthctlError> {
    let http = UreqClient::new(DEFAULT_TIMEOUT);
    link_self_with(paths, user, id_token, &http, metis_oidc::now_unix())
}

pub fn link_self_with(
    paths: &Paths,
    user: &str,
    id_token: &str,
    http: &dyn HttpClient,
    now: u64,
) -> Result<SelfLinked, AuthctlError> {
    if id_token.is_empty() || id_token.len() > MAX_TOKEN_BYTES {
        return Err(AuthctlError::Invalid(
            "the sign-in token is missing or too large".into(),
        ));
    }
    let file = load_auth(paths)?;
    if !file.policy.allow_self_link {
        return Err(AuthctlError::Invalid(
            "this computer does not allow users to link their own work or school account".into(),
        ));
    }
    let idp_name = configured_idp(&file)
        .ok_or_else(|| AuthctlError::Invalid("no identity provider is configured".into()))?;
    let idp = render::idp_config(&file, &idp_name).ok_or_else(|| {
        AuthctlError::Invalid(format!("idps.{idp_name} is not a usable identity provider"))
    })?;
    if crate::accounts::account_uid(user).is_none() {
        return Err(AuthctlError::Invalid(format!(
            "there is no local account named {user:?}"
        )));
    }
    let identity =
        probe::verify_presented_token(http, &idp, file.policy.require_mfa, id_token, now)
            .map_err(|e| AuthctlError::Config(e.to_string()))?;
    idp.authorize(&identity)
        .map_err(|e| AuthctlError::Config(e.to_string()))?;
    crate::links::link_with_email(
        paths,
        user,
        &idp_name,
        &identity.sub,
        identity
            .email
            .as_deref()
            .or(identity.preferred_username.as_deref()),
    )?;
    Ok(SelfLinked {
        user: user.to_string(),
        idp: idp_name,
        display_name: identity.display_name().to_string(),
        email: identity.email.clone(),
        sub: identity.sub,
    })
}

pub fn unlink_self(paths: &Paths, user: &str) -> Result<bool, AuthctlError> {
    let file = load_auth(paths)?;
    if !file.policy.allow_self_link {
        return Err(AuthctlError::Invalid(
            "this computer does not allow users to unlink their own work or school account".into(),
        ));
    }
    crate::links::unlink(paths, user)
}

fn load_auth(paths: &Paths) -> Result<metis_config::auth::AuthFile, AuthctlError> {
    metis_config::auth::load(&paths.auth_json)
        .map_err(|e| AuthctlError::Config(e.to_string()))?
        .ok_or_else(|| AuthctlError::Invalid("sign-in is not configured yet".into()))
}

fn configured_idp(file: &metis_config::auth::AuthFile) -> Option<String> {
    file.mode()
        .idp()
        .map(str::to_string)
        .or_else(|| file.idps.keys().next().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Paths;

    fn scratch() -> (std::path::PathBuf, Paths) {
        let dir = std::env::temp_dir().join(format!(
            "metis-authctl-self-link-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("etc/metis")).unwrap();
        let paths = Paths::under(&dir, metis_authctl_euid());
        (dir, paths)
    }

    fn metis_authctl_euid() -> u32 {
        crate::euid()
    }

    #[test]
    fn self_link_can_be_disabled() {
        let (dir, paths) = scratch();
        std::fs::write(
            &paths.auth_json,
            r#"{"version":1,"methods":["local","okta"],"policy":{"allow_self_link":false},
                "idps":{"okta":{"issuer":"https://acme.okta.com","client_id":"0oa1"}}}"#,
        )
        .unwrap();
        let err = unlink_self(&paths, "drose").unwrap_err();
        assert!(err.to_string().contains("does not allow"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn status_reports_idp_without_a_link() {
        let (dir, paths) = scratch();
        std::fs::write(
            &paths.auth_json,
            r#"{"version":1,"methods":["local"],
                "idps":{"okta":{"issuer":"https://acme.okta.com","client_id":"0oa1","label":"Okta"}}}"#,
        )
        .unwrap();
        let report = status(&paths, "drose").unwrap();
        assert_eq!(report.idp_name.as_deref(), Some("okta"));
        assert_eq!(report.idp_label.as_deref(), Some("Okta"));
        assert!(report.allow_self_link);
        assert!(report.link.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
