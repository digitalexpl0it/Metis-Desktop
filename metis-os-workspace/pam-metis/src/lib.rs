//! `pam_metis`: sign in through an OIDC identity provider (Okta device flow).
//!
//! A PAM `auth` module for the Metis greeter (greetd), TTY logins and SSH.
//! Sign-in itself never uses the local password: it asks the IdP for a
//! device code, shows the verification URL and code through the PAM
//! conversation, polls until the user approves in a browser, verifies the
//! signed ID token (MFA, freshness, group policy) and maps it to a local
//! account. After a greeter login the session hook drops a ticket so
//! `metis-secretsd` can unlock with no extra password prompt (see [`keyring`]).
//!
//! The crate is both the module (`cdylib` → `pam_metis.so`) and a library:
//! [`flow::authenticate`] holds the whole state machine behind small traits
//! ([`flow::Conversation`], [`flow::Host`], [`audit::Audit`]) so it is tested
//! without libpam. `unsafe` is confined to the private `ffi` module (the
//! module-side half of the libpam ABI; the client half lives in
//! `metis-auth`). Design and threat model: `docs/decisions/enterprise-login.md`.
#![deny(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod args;
pub mod audit;
pub mod config;
pub mod flow;
pub mod keyring;
pub mod links;

mod ffi;
mod secure_file;
