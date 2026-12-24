//! Interactive PAM conversation engine for Metis.
//!
//! Every Metis caller of libpam (lock screen, Metis Remote host, secrets
//! vault, and later `pam_metis` / the greeter) goes through [`authenticate`]
//! with an [`AuthUi`] that answers prompts. Plain PAM text arrives as
//! [`Prompt::Secret`] / [`Prompt::Visible`]; `METIS-AUTH/1` rich prompts
//! (`metis_protocol::auth_prompt`) arrive decoded as [`Prompt::Metis`].
//!
//! Password-only callers use [`pam_check`], which reproduces the historical
//! behaviour: the password answers hidden prompts, the username answers
//! visible ones, and rich prompts are cancelled.
//!
//! `unsafe` is confined to the private `ffi` module.
#![deny(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod conversation;
mod ffi;
mod password;

use std::ffi::CString;

pub use metis_protocol::auth_prompt::{AuthAnswer, AuthPrompt, DeviceAction};
pub use password::{PasswordUi, current_username, pam_check, pam_service};
use zeroize::Zeroizing;

/// A message that needs an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    /// `PAM_PROMPT_ECHO_OFF` (password, PIN, OTP). Label is sanitised.
    Secret { label: String },
    /// `PAM_PROMPT_ECHO_ON` (username, "login:"). Label is sanitised.
    Visible { label: String },
    /// A `METIS-AUTH/1` prompt. Answer [`AuthPrompt::Secret`] with the raw
    /// secret and the others with [`AuthAnswer::encode`].
    Metis(AuthPrompt),
}

/// A message to show without an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Info {
    /// `PAM_TEXT_INFO`, e.g. "Place your finger on the reader". Sanitised,
    /// line breaks kept (it may be a terminal QR code); render it as-is.
    Text(String),
    /// `PAM_ERROR_MSG`. Sanitised, line breaks kept.
    Error(String),
    Metis(AuthPrompt),
}

/// The user (or the UI) gave up; PAM sees a conversation error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("authentication cancelled")]
pub struct Cancelled;

/// Answers PAM prompts. Called on the thread running [`authenticate`], which
/// blocks while the UI waits for the user.
pub trait AuthUi {
    fn on_prompt(&mut self, prompt: Prompt) -> Result<Zeroizing<String>, Cancelled>;
    fn on_info(&mut self, info: Info);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthOptions {
    /// Pass `PAM_DISALLOW_NULL_AUTHTOK` so `pam_unix nullok` cannot accept an
    /// empty password.
    pub disallow_null_authtok: bool,
    /// Run `pam_acct_mgmt` after authentication (expired / locked accounts).
    pub check_account: bool,
}

impl Default for AuthOptions {
    fn default() -> Self {
        Self {
            disallow_null_authtok: true,
            check_account: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthOutcome {
    /// `PAM_USER` after authentication. A module may have changed it (an IdP
    /// sign-in mapped to a local account), so callers must use this, not the
    /// name they passed in.
    pub user: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthError {
    #[error("{0} contains a NUL byte")]
    InvalidInput(&'static str),
    #[error("could not start PAM service {service}: {reason}")]
    Start {
        service: String,
        code: i32,
        reason: String,
    },
    #[error("authentication failed: {reason}")]
    Auth { code: i32, reason: String },
    #[error("account not usable: {reason}")]
    Account { code: i32, reason: String },
    #[error("authentication cancelled")]
    Cancelled,
}

impl AuthError {
    /// Raw PAM return code, when PAM produced one.
    pub fn pam_code(&self) -> Option<i32> {
        match self {
            Self::Start { code, .. } | Self::Auth { code, .. } | Self::Account { code, .. } => {
                Some(*code)
            }
            Self::InvalidInput(_) | Self::Cancelled => None,
        }
    }
}

/// Run `pam_authenticate` (and `pam_acct_mgmt`) for `user` against `service`.
///
/// An empty `user` lets the PAM stack ask for it. Blocking: call from a
/// worker thread, never from a UI or async executor thread.
pub fn authenticate(
    service: &str,
    user: &str,
    ui: &mut dyn AuthUi,
    opts: AuthOptions,
) -> Result<AuthOutcome, AuthError> {
    let c_service = CString::new(service).map_err(|_| AuthError::InvalidInput("service"))?;
    let c_user = if user.is_empty() {
        None
    } else {
        Some(CString::new(user).map_err(|_| AuthError::InvalidInput("user"))?)
    };
    let mut conversation = conversation::Conversation::new(ui);
    let user = ffi::run(&c_service, c_user.as_deref(), &mut conversation, opts)?;
    Ok(AuthOutcome { user })
}
