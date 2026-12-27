//! `metis-authctl`: the one place that changes how Metis signs people in.
//!
//! Settings (as the user) runs it through `pkexec` (polkit actions
//! `org.metis.auth.*`; admin verbs use `auth_admin`, self-link uses
//! `auth_self`); administrators run it with `sudo`, also
//! over SSH. It owns three root files:
//!
//! - `/etc/metis/auth.json` (methods, policy, IdP sections; see
//!   [`metis_config::auth`]),
//! - `/etc/pam.d/metis-greeter` (generated from per-distro templates; the
//!   `metis`, `login`, `sudo` and `sshd` stacks are never touched, so a TTY
//!   password login always remains as break-glass),
//! - optionally the `service` line of `/etc/greetd/config.toml`, or the whole
//!   file when an admin sets up the Metis login screen ([`login_screen`]),
//!   and [`login_screen::upgrade`] after a package install so an already
//!   configured Metis login screen picks up the current greetd command and
//!   managed PAM stack,
//! - the login-screen background in `/etc/metis/greeter.json`, with picture
//!   copies under `/var/lib/metis/greeter` ([`greeter_background`]),
//!
//! plus the account links in `/var/lib/metis/auth/users.json` (through
//! [`pam_metis::links`]). [`login_screen`] also installs greetd / cage and
//! switches the boot display manager, but only when asked. Every change is planned first ([`apply::plan`]),
//! backed up, written atomically and rolled back if any step fails.
//!
//! The library half also serves the unprivileged Settings page: status
//! ([`status`]), validation ([`model`]), test sign-in ([`probe`]) and the
//! `pkexec` runner ([`client`]).
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod accounts;
pub mod apply;
pub mod client;
pub mod greetd;
pub mod greeter_background;
pub mod links;
pub mod login_screen;
pub mod model;
pub mod paths;
pub mod probe;
pub mod render;
pub mod self_link;
pub mod status;

use std::path::PathBuf;

pub use metis_config::auth::{AuthFile, AuthMode};
pub use model::{AuthChange, FieldError, Flavor};
pub use paths::Paths;

/// PAM service the Metis greeter authenticates against.
pub const GREETER_SERVICE: &str = "metis-greeter";

#[derive(Debug, thiserror::Error)]
pub enum AuthctlError {
    #[error("this command must run as root (use sudo, or pkexec from Settings)")]
    NotRoot,
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("{}", FieldError::join(.0))]
    Fields(Vec<FieldError>),
    #[error("{0}")]
    Config(String),
    #[error(
        "sign-in is managed by configuration management (\"managed\": true in auth.json); \
         change it there or pass --force"
    )]
    Managed,
    #[error("{0} is managed by NixOS; set programs.metis.greeter.signIn in configuration.nix")]
    NixManaged(PathBuf),
    #[error(
        "pam_metis.so is not installed (looked in {0}); install the Metis package that ships it"
    )]
    PamModuleMissing(String),
    #[error("{0} was edited by hand; pass --force to replace it (a backup is kept)")]
    HandEdited(PathBuf),
    #[error(
        "work-account-only sign-in needs a way in: link at least one local account to the \
         identity provider or set a claim_regex mapping (or pass --confirm-no-local)"
    )]
    NoWayIn,
    #[error(
        "unsupported distribution for {0}: write the PAM stack by hand (see docs/OKTA_SETUP.md)"
    )]
    UnsupportedFlavor(&'static str),
    #[error("no backup {0}")]
    NoBackup(String),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{0}")]
    Links(#[from] pam_metis::links::LinkError),
    #[error("could not apply the change ({cause}); every file was restored from backup {backup}")]
    RolledBack { cause: String, backup: String },
    #[error("the Metis login screen needs {}", .0.join(", "))]
    Missing(Vec<String>),
    #[error("{what} failed: {detail}")]
    Command { what: String, detail: String },
    #[error(
        "no other display manager is installed to go back to; install one (for example gdm3 \
         or sddm) or keep the Metis login screen"
    )]
    NoFallback,
}

impl AuthctlError {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    /// Stable machine-readable code for `--json` output and Settings.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotRoot => "not_root",
            Self::Invalid(_) => "invalid",
            Self::Fields(_) => "invalid_fields",
            Self::Config(_) => "config",
            Self::Managed => "managed",
            Self::NixManaged(_) => "nix_managed",
            Self::PamModuleMissing(_) => "pam_module_missing",
            Self::HandEdited(_) => "hand_edited",
            Self::NoWayIn => "no_way_in",
            Self::UnsupportedFlavor(_) => "unsupported_flavor",
            Self::NoBackup(_) => "no_backup",
            Self::Io { .. } => "io",
            Self::Links(_) => "links",
            Self::RolledBack { .. } => "rolled_back",
            Self::Missing(_) => "missing_component",
            Self::Command { .. } => "command_failed",
            Self::NoFallback => "no_fallback",
        }
    }
}

/// Effective uid of this process.
pub fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

pub fn require_root() -> Result<(), AuthctlError> {
    if euid() == 0 {
        Ok(())
    } else {
        Err(AuthctlError::NotRoot)
    }
}
