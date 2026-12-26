//! Pure rendering: the `metis-greeter` PAM stack for a mode, the NixOS
//! snippet, and the merged `auth.json`.

use metis_config::auth::{AuthFile, AuthMode};
use metis_oidc::config::IdpConfig;
use serde_json::{Map, Value};

use crate::AuthctlError;
use crate::model::{AuthChange, Flavor};

/// First comment of every stack this tool writes; a stack without it was
/// edited by hand and is only replaced with `--force`.
pub const MANAGED_MARKER: &str = "# Managed by metis-authctl";

const DEBIAN: &str = include_str!("../templates/metis-greeter.debian");
const ARCH: &str = include_str!("../templates/metis-greeter.arch");

/// Human description used in the stack header and summaries.
pub fn describe(mode: &AuthMode) -> String {
    match mode {
        AuthMode::Local => "local passwords only".into(),
        AuthMode::LocalIdp(idp) => format!("local password or {idp} (picker on the login screen)"),
        AuthMode::Idp(idp) => format!("{idp} only"),
    }
}

/// `auth` lines for a mode. `local` is the distro's own password stack.
///
/// Local + IdP is a jump stack, not `sufficient`: picking the local password
/// makes `pam_metis` return `PAM_IGNORE` (or `PAM_AUTHINFO_UNAVAIL` if its
/// configuration is unusable) and the password stack runs; an IdP sign-in
/// that fails ends the attempt (`default=die`) instead of falling through.
fn auth_lines(mode: &AuthMode, local: &str) -> String {
    match mode {
        AuthMode::Local => local.to_string(),
        AuthMode::LocalIdp(idp) => format!(
            "auth       [success=done ignore=ignore authinfo_unavail=ignore default=die] pam_metis.so ui=metis idp={idp}\n{local}"
        ),
        AuthMode::Idp(idp) => format!("auth       required   pam_metis.so ui=metis idp={idp}"),
    }
}

pub fn pam_stack(mode: &AuthMode, flavor: Flavor) -> Result<String, AuthctlError> {
    let (template, local) = match flavor {
        Flavor::Debian => (DEBIAN, "@include common-auth"),
        Flavor::Arch => (ARCH, "auth       include      system-local-login"),
        Flavor::Nixos => return Err(AuthctlError::UnsupportedFlavor("NixOS")),
        Flavor::Unknown => return Err(AuthctlError::UnsupportedFlavor("this distribution")),
    };
    Ok(template
        .replace("@MODE@", &describe(mode))
        .replace("@AUTH@", &auth_lines(mode, local)))
}

pub fn is_managed(stack: &str) -> bool {
    stack.lines().any(|line| line.starts_with(MANAGED_MARKER))
}

/// Mode recorded in a managed stack (for drift detection in `status`).
pub fn stack_mode(stack: &str) -> Option<AuthMode> {
    let idp_arg = |line: &str| {
        line.split_whitespace()
            .find_map(|w| w.strip_prefix("idp="))
            .map(str::to_string)
            .unwrap_or_else(|| "okta".into())
    };
    let metis = stack
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .find(|l| l.starts_with("auth") && l.contains("pam_metis.so"));
    match metis {
        None => Some(AuthMode::Local),
        Some(line) if line.contains("default=die") => Some(AuthMode::LocalIdp(idp_arg(line))),
        Some(line) if line.split_whitespace().nth(1) == Some("required") => {
            Some(AuthMode::Idp(idp_arg(line)))
        }
        Some(_) => None,
    }
}

/// `configuration.nix` lines matching a mode (NixOS generates `/etc/pam.d`).
pub fn nix_snippet(mode: &AuthMode) -> String {
    let (kind, idp) = match mode {
        AuthMode::Local => ("local", None),
        AuthMode::LocalIdp(idp) => ("local-idp", Some(idp)),
        AuthMode::Idp(idp) => ("idp", Some(idp)),
    };
    let mut text = format!("programs.metis.greeter.signIn.mode = \"{kind}\";\n");
    if let Some(idp) = idp {
        text.push_str(&format!("programs.metis.greeter.signIn.idp = \"{idp}\";\n"));
    }
    text
}

/// Apply `change` to the current file (or a fresh one). IdP keys this tool
/// owns are replaced; any other key (later features) is preserved.
pub fn merged_auth_file(
    current: Option<&AuthFile>,
    change: &AuthChange,
) -> Result<AuthFile, AuthctlError> {
    change.validate()?;
    let mut file = current.cloned().unwrap_or_default();
    let target = change.target_idp()?;
    if let (Some(name), Some(idp)) = (&target, &change.idp) {
        let entry = file.idps.entry(name.clone()).or_default();
        merge_idp(entry, idp)?;
    }
    if let Some(mfa) = change.require_mfa {
        file.policy.require_mfa = mfa;
    }
    if let Some(name) = change.mode.idp()
        && !file.idps.contains_key(name)
    {
        return Err(AuthctlError::Invalid(format!(
            "no settings for identity provider {name:?}: fill in the issuer and client ID first"
        )));
    }
    file.set_mode(&change.mode);
    // What pam_metis will load must parse and validate exactly as it will.
    if let Some(name) = change.mode.idp() {
        let json = file
            .to_pretty_json()
            .map_err(|e| AuthctlError::Config(e.to_string()))?;
        pam_metis::config::parse(&json, name)
            .map_err(|e| AuthctlError::Config(format!("idps.{name}: {e}")))?;
    }
    Ok(file)
}

fn merge_idp(entry: &mut Map<String, Value>, idp: &IdpConfig) -> Result<(), AuthctlError> {
    for key in IdpConfig::FIELDS {
        entry.remove(*key);
    }
    let Value::Object(fields) =
        serde_json::to_value(idp).map_err(|e| AuthctlError::Config(e.to_string()))?
    else {
        return Err(AuthctlError::Config(
            "IdP settings are not an object".into(),
        ));
    };
    entry.extend(fields);
    Ok(())
}

/// Typed view of a stored IdP section (for Settings to prefill its form).
pub fn idp_config(file: &AuthFile, name: &str) -> Option<IdpConfig> {
    let entry = file.idps.get(name)?;
    serde_json::from_value(Value::Object(entry.clone())).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn okta() -> IdpConfig {
        IdpConfig {
            label: Some("Okta".into()),
            issuer: "https://acme.okta.com/oauth2/default".into(),
            client_id: "0oa-example".into(),
            ..IdpConfig::default()
        }
    }

    #[test]
    fn golden_stacks() {
        let local = pam_stack(&AuthMode::Local, Flavor::Debian).unwrap();
        assert!(local.starts_with("#%PAM-1.0\n# Managed by metis-authctl"));
        assert!(local.contains("\n@include common-auth\n"));
        assert!(
            !local
                .lines()
                .any(|l| l.starts_with("auth") && l.contains("pam_metis"))
        );
        assert!(!local.contains("pam_gnome_keyring.so"));
        assert!(local.contains("-session   optional   pam_metis.so ui=metis"));

        let both = pam_stack(&AuthMode::LocalIdp("okta".into()), Flavor::Debian).unwrap();
        let auth: Vec<&str> = both
            .lines()
            .filter(|l| l.starts_with("auth") || l.starts_with("@include common-auth"))
            .collect();
        assert_eq!(
            auth,
            [
                "auth       requisite  pam_nologin.so",
                "auth       [success=done ignore=ignore authinfo_unavail=ignore default=die] pam_metis.so ui=metis idp=okta",
                "@include common-auth",
            ]
        );

        let only = pam_stack(&AuthMode::Idp("okta".into()), Flavor::Arch).unwrap();
        assert!(only.contains("\nauth       required   pam_metis.so ui=metis idp=okta\n"));
        assert!(!only.contains("auth       include      system-local-login"));
        assert!(only.contains("account    include      system-local-login"));

        for flavor in [Flavor::Debian, Flavor::Arch] {
            for mode in [
                AuthMode::Local,
                AuthMode::LocalIdp("corp".into()),
                AuthMode::Idp("corp".into()),
            ] {
                let stack = pam_stack(&mode, flavor).unwrap();
                assert!(is_managed(&stack));
                assert!(!stack.contains("@MODE@") && !stack.contains("@AUTH@"));
                assert!(!stack.contains("sufficient"));
                assert!(!stack.contains("pam_gnome_keyring.so"));
                assert!(stack.contains("pam_metis.so ui=metis"));
                assert_eq!(stack_mode(&stack), Some(mode));
            }
        }
        assert!(pam_stack(&AuthMode::Local, Flavor::Nixos).is_err());
    }

    #[test]
    fn hand_edited_stacks() {
        assert!(!is_managed("auth required pam_unix.so\n"));
        assert_eq!(
            stack_mode("auth sufficient pam_metis.so\n"),
            None,
            "unknown shape"
        );
    }

    #[test]
    fn merge_keeps_unknown_keys_and_clears_removed_fields() {
        let current = AuthFile::parse(
            r#"{"version":1,"methods":["local"],"branding":{"org_name":"Acme"},
                "idps":{"okta":{"issuer":"https://old.okta.com","client_id":"old",
                "claim_regex":"^(.+)@old\\.com$","web_allowed_hosts":["old.okta.com"]}}}"#,
        )
        .unwrap();
        let change = AuthChange {
            mode: AuthMode::LocalIdp("okta".into()),
            idp_name: None,
            idp: Some(okta()),
            require_mfa: Some(true),
            greetd_service: false,
        };
        let file = merged_auth_file(Some(&current), &change).unwrap();
        let entry = &file.idps["okta"];
        assert_eq!(entry["issuer"], "https://acme.okta.com/oauth2/default");
        assert!(entry.get("claim_regex").is_none(), "cleared");
        assert_eq!(entry["web_allowed_hosts"][0], "old.okta.com");
        assert_eq!(file.extra["branding"]["org_name"], "Acme");
        assert!(file.policy.require_mfa);
        assert_eq!(file.methods, ["local", "okta"]);
        assert_eq!(idp_config(&file, "okta"), Some(okta()));
    }

    #[test]
    fn merge_refusals() {
        let change = AuthChange::mode_only(AuthMode::Idp("okta".into()));
        assert!(merged_auth_file(None, &change).is_err(), "no IdP section");
        let mut bad = okta();
        bad.issuer = "http://insecure".into();
        let change = AuthChange {
            idp: Some(bad),
            ..AuthChange::mode_only(AuthMode::Idp("okta".into()))
        };
        assert!(merged_auth_file(None, &change).is_err());
        let local = merged_auth_file(None, &AuthChange::mode_only(AuthMode::Local)).unwrap();
        assert_eq!(local.mode(), AuthMode::Local);
    }

    /// `metis-config` (greeter, Settings) and `pam_metis` read the same file
    /// the same way.
    #[test]
    fn parity_with_pam_metis() {
        for mode in [
            AuthMode::Local,
            AuthMode::LocalIdp("okta".into()),
            AuthMode::Idp("okta".into()),
        ] {
            let change = AuthChange {
                idp_name: Some("okta".into()),
                idp: Some(okta()),
                require_mfa: Some(true),
                ..AuthChange::mode_only(mode.clone())
            };
            let file = merged_auth_file(None, &change).unwrap();
            let json = file.to_pretty_json().unwrap();
            let reread = AuthFile::parse(&json).unwrap();
            assert_eq!(reread.mode(), mode);
            let pam = pam_metis::config::parse(&json, "okta").unwrap();
            assert_eq!(pam.offers_local(), matches!(mode, AuthMode::LocalIdp(_)));
            assert!(pam.require_mfa);
            assert_eq!(pam.idp, okta());
        }
        // Legacy file (no methods): both read "IdP only, no picker".
        let legacy = r#"{"idps":{"okta":{"issuer":"https://acme.okta.com/oauth2/default","client_id":"0oa-example"}}}"#;
        assert_eq!(
            AuthFile::parse(legacy).unwrap().mode(),
            AuthMode::Idp("okta".into())
        );
        assert!(
            !pam_metis::config::parse(legacy, "okta")
                .unwrap()
                .offers_local()
        );
    }

    #[test]
    fn nix() {
        assert_eq!(
            nix_snippet(&AuthMode::Idp("okta".into())),
            "programs.metis.greeter.signIn.mode = \"idp\";\nprograms.metis.greeter.signIn.idp = \"okta\";\n"
        );
    }
}
