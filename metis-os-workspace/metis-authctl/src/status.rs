//! Read-only report of the sign-in setup. Works unprivileged (`auth.json`,
//! the PAM stack and greetd's config are world-readable); the link count and
//! backup list need root and are `None` / empty otherwise.

use std::path::PathBuf;

use metis_config::auth::{AuthFile, AuthMode};
use metis_oidc::config::IdpConfig;
use serde::{Deserialize, Serialize};

use crate::apply::{greetd_hookup, list_backups};
use crate::greetd::GreetdHookup;
use crate::login_screen::{self, LoginScreen, Systemctl};
use crate::model::Flavor;
use crate::paths::Paths;
use crate::render;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackState {
    pub present: bool,
    /// Written by `metis-authctl` (not hand-edited).
    pub managed: bool,
    /// Mode the stack implements, if recognisable.
    pub mode: Option<AuthMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub mode: AuthMode,
    /// IdP the page edits: the mode's, else the first configured one.
    pub idp_name: Option<String>,
    pub idp_label: Option<String>,
    pub idp: Option<IdpConfig>,
    pub require_mfa: bool,
    /// `"managed": true`: read-only in Settings.
    pub managed: bool,
    /// Users may bind their own IdP identity (`policy.allow_self_link`).
    #[serde(default = "default_true")]
    pub allow_self_link: bool,
    pub flavor: Flavor,
    pub pam_module: Option<PathBuf>,
    pub stack: StackState,
    pub greetd: GreetdHookup,
    /// greetd / cage / greeter installed, set up, and the boot display manager.
    #[serde(default)]
    pub login: LoginScreen,
    /// Account links (root only).
    pub links: Option<usize>,
    pub backups: Vec<String>,
    /// Things an administrator should fix, in plain language.
    pub problems: Vec<String>,
}

impl Status {
    /// The login screen actually follows `auth.json` right now.
    pub fn login_screen_follows(&self) -> bool {
        self.greetd.uses_metis_service() && self.stack.mode.as_ref() == Some(&self.mode)
    }
}

pub fn collect(paths: &Paths) -> Status {
    let mut problems = Vec::new();
    let file = match metis_config::auth::load(&paths.auth_json) {
        Ok(file) => file,
        Err(e) => {
            problems.push(format!(
                "{e}; the login screen falls back to local passwords"
            ));
            None
        }
    };
    let file = file.unwrap_or_else(AuthFile::default);
    let mode = file.mode();
    let idp_name = mode
        .idp()
        .map(str::to_string)
        .or_else(|| file.idps.keys().next().cloned());
    let idp = idp_name
        .as_deref()
        .and_then(|name| render::idp_config(&file, name));
    let idp_label = idp_name.as_deref().map(|name| file.idp_label(name));

    let flavor = Flavor::detect(paths);
    let pam_module = paths.pam_module();
    let stack = match std::fs::read_to_string(&paths.pam_stack) {
        Ok(text) => StackState {
            present: true,
            managed: render::is_managed(&text),
            mode: render::stack_mode(&text),
        },
        Err(_) => StackState::default(),
    };
    let greetd = greetd_hookup(paths);

    if mode.idp().is_some() && pam_module.is_none() {
        problems.push("pam_metis.so is not installed".into());
    }
    if flavor != Flavor::Nixos {
        match &stack.mode {
            _ if !stack.present => {
                problems.push(format!("{} is missing", paths.pam_stack.display()));
            }
            Some(stack_mode) if *stack_mode != mode => problems.push(format!(
                "{} implements \"{}\" but auth.json says \"{}\"; apply again to fix",
                paths.pam_stack.display(),
                render::describe(stack_mode),
                render::describe(&mode)
            )),
            None => problems.push(format!(
                "{} has an unrecognised shape (edited by hand?)",
                paths.pam_stack.display()
            )),
            _ => {}
        }
    }
    if greetd.present && !greetd.uses_metis_service() {
        problems.push(format!(
            "greetd uses the {:?} PAM service, not \"{}\"",
            greetd.service.as_deref().unwrap_or("greetd"),
            crate::GREETER_SERVICE
        ));
    }

    let links = mode
        .idp()
        .or(idp_name.as_deref())
        .and_then(|name| crate::links::count_for(paths, name).ok());
    let login = login_screen::collect(paths, flavor, &greetd, &Systemctl);
    Status {
        mode,
        idp_name,
        idp_label,
        idp,
        require_mfa: file.policy.require_mfa,
        managed: file.managed,
        allow_self_link: file.policy.allow_self_link,
        flavor,
        pam_module,
        stack,
        greetd,
        login,
        links,
        backups: list_backups(paths),
        problems,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::{ApplyOptions, commit, plan};
    use crate::model::AuthChange;

    #[test]
    fn reports_a_fresh_system_and_drift() {
        let dir = std::env::temp_dir().join(format!("metis-authctl-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("etc/pam.d")).unwrap();
        std::fs::write(dir.join("etc/os-release"), "ID=arch\n").unwrap();
        let paths = Paths::under(&dir, crate::euid());

        let fresh = collect(&paths);
        assert_eq!(fresh.mode, AuthMode::Local);
        assert_eq!(fresh.flavor, Flavor::Arch);
        assert!(!fresh.stack.present);
        assert!(fresh.problems.iter().any(|p| p.contains("missing")));

        let p = plan(
            &paths,
            &AuthChange::mode_only(AuthMode::Local),
            ApplyOptions::default(),
        )
        .unwrap();
        commit(&paths, &p).unwrap();
        let applied = collect(&paths);
        assert!(applied.stack.managed);
        assert_eq!(applied.stack.mode, Some(AuthMode::Local));
        assert!(applied.problems.is_empty(), "{:?}", applied.problems);
        assert_eq!(applied.backups.len(), 1);

        std::fs::write(
            &paths.auth_json,
            r#"{"version":1,"methods":["okta"],"idps":{"okta":{"issuer":"https://a.okta.com","client_id":"x"}}}"#,
        )
        .unwrap();
        let drift = collect(&paths);
        assert_eq!(drift.mode, AuthMode::Idp("okta".into()));
        assert_eq!(drift.idp.as_ref().map(|i| i.client_id.as_str()), Some("x"));
        assert!(drift.problems.iter().any(|p| p.contains("apply again")));
        assert!(drift.problems.iter().any(|p| p.contains("pam_metis.so")));
        assert!(!drift.login_screen_follows());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
