//! Password-only callers (lock screen, Metis Remote, vault unlock).

use zeroize::Zeroizing;

use crate::{AuthError, AuthOptions, AuthUi, Cancelled, Info, Prompt, authenticate};

/// PAM service to authenticate against. Prefers `/etc/pam.d/metis`, then
/// common login stacks.
pub fn pam_service() -> String {
    for name in ["metis", "system-login", "login"] {
        if std::path::Path::new("/etc/pam.d").join(name).exists() {
            return name.to_string();
        }
    }
    "login".to_string()
}

/// Answers every hidden prompt with the password and every visible prompt
/// with the username; info text is logged without content. `METIS-AUTH/1`
/// prompts are cancelled because these callers cannot show them.
pub struct PasswordUi<'a> {
    user: &'a str,
    password: &'a str,
}

impl<'a> PasswordUi<'a> {
    pub fn new(user: &'a str, password: &'a str) -> Self {
        Self { user, password }
    }
}

impl std::fmt::Debug for PasswordUi<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PasswordUi")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl AuthUi for PasswordUi<'_> {
    fn on_prompt(&mut self, prompt: Prompt) -> Result<Zeroizing<String>, Cancelled> {
        match prompt {
            Prompt::Secret { .. } => Ok(Zeroizing::new(self.password.to_string())),
            Prompt::Visible { .. } => Ok(Zeroizing::new(self.user.to_string())),
            Prompt::Metis(_) => {
                tracing::debug!("password-only PAM caller cannot answer a METIS-AUTH prompt");
                Err(Cancelled)
            }
        }
    }

    fn on_info(&mut self, info: Info) {
        let kind = match info {
            Info::Text(_) => "info",
            Info::Error(_) => "error",
            Info::Metis(_) => "metis",
        };
        tracing::debug!(kind, "PAM message");
    }
}

/// Authenticate `user`/`password` against PAM `service`. Never logs the password.
pub fn pam_check(service: &str, user: &str, password: &str) -> bool {
    let mut ui = PasswordUi::new(user, password);
    match authenticate(service, user, &mut ui, AuthOptions::default()) {
        Ok(_) => true,
        Err(err @ AuthError::Start { .. }) => {
            tracing::warn!(%err, "pam_start failed");
            false
        }
        Err(err) => {
            tracing::debug!(%err, service, "PAM check failed");
            false
        }
    }
}

/// Resolve the current user's login name (env first, then passwd).
pub fn current_username() -> Option<String> {
    for var in ["USER", "LOGNAME"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            return Some(v);
        }
    }
    crate::ffi::passwd_name()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AuthPrompt;

    #[test]
    fn matches_historical_answers() {
        let mut ui = PasswordUi::new("jane", "hunter2");
        let secret = Prompt::Secret {
            label: "Password: ".into(),
        };
        assert_eq!(ui.on_prompt(secret.clone()).unwrap().as_str(), "hunter2");
        // Every hidden prompt gets the password, as before.
        assert_eq!(ui.on_prompt(secret).unwrap().as_str(), "hunter2");
        assert_eq!(
            ui.on_prompt(Prompt::Visible {
                label: "login:".into()
            })
            .unwrap()
            .as_str(),
            "jane"
        );
        ui.on_info(Info::Text("Place your finger".into()));
        assert_eq!(
            ui.on_prompt(Prompt::Metis(AuthPrompt::Secret {
                label: "PIN".into()
            })),
            Err(Cancelled)
        );
        assert!(!format!("{ui:?}").contains("hunter2"));
    }

    #[test]
    fn nul_bytes_fail_closed() {
        assert!(!pam_check("login", "ja\0ne", "x"));
        assert!(!pam_check("log\0in", "jane", "x"));
    }

    #[test]
    fn service_falls_back_to_login() {
        let service = pam_service();
        assert!(["metis", "system-login", "login"].contains(&service.as_str()));
    }
}
