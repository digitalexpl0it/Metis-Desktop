//! OIDC core for Metis sign-in (Okta, Entra, generic OIDC).
//!
//! Blocking and runtime-free so it can run inside a PAM module (`pam_metis`)
//! as well as in the greeter, Settings and `metis-oidc-probe`. Design and
//! threat model: `docs/decisions/enterprise-login.md`.
//!
//! Flow: [`discovery::discover`] → [`authorize::AuthCode`] or
//! [`device::DeviceFlow`] → [`jwt::verify_id_token`] → [`mapping::map_identity`].

pub mod authorize;
pub mod config;
pub mod device;
pub mod discovery;
mod error;
pub mod http;
pub mod jwt;
pub mod mapping;
pub mod qr;
pub mod redact;
#[cfg(any(test, feature = "test-util"))]
pub mod testing;

pub use error::OidcError;

use serde::Deserialize;

/// OAuth error body (`{"error": "...", "error_description": "..."}`).
#[derive(Debug, Deserialize)]
pub(crate) struct OAuthErrorBody {
    pub error: String,
    #[serde(default)]
    pub error_description: Option<String>,
}

impl OAuthErrorBody {
    pub fn into_error(self) -> OidcError {
        OidcError::Provider {
            code: sanitize_display(&self.error, 64),
            description: sanitize_display(self.error_description.as_deref().unwrap_or(""), 300),
        }
    }
}

/// Strip control / ANSI characters from IdP-supplied text before showing it
/// on a login screen or terminal, and cap its length.
pub fn sanitize_display(text: &str, max_chars: usize) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .take(max_chars)
        .collect()
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_escapes_and_caps() {
        assert_eq!(sanitize_display("ok\u{1b}[31mred\n", 100), "ok[31mred ");
        assert_eq!(
            sanitize_display("in the\nauthorize", 100),
            "in the authorize"
        );
        assert_eq!(sanitize_display("abcdef", 3), "abc");
    }
}
