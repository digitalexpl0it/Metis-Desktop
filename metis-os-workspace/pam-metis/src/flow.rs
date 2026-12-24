//! The sign-in state machine behind `pam_sm_authenticate`.
//!
//! Everything the module needs from the outside world is behind a trait
//! ([`Conversation`], [`Host`], [`Audit`], `HttpClient`), so the whole flow is
//! exercised in unit tests with a scripted IdP and no libpam.
//!
//! Order of events (every step fails closed):
//!
//! 1. configuration and link table (unusable → [`Verdict::Unavailable`], so
//!    the PAM stack can fall through to another method),
//! 2. pre-flight on the typed name, *before* any network call,
//! 3. discovery and device code,
//! 4. show the URL and code (rich prompt for the greeter, text otherwise),
//! 5. poll until approved, denied, expired or cancelled,
//! 6. verify the ID token (signature, issuer, audience, freshness, MFA) and
//!    the group policy,
//! 7. map the identity to a local account and set `PAM_USER`.

use std::time::Duration;

use metis_oidc::OidcError;
use metis_oidc::device::{DeviceAuthorization, DeviceFlow, PollOutcome};
use metis_oidc::discovery::discover;
use metis_oidc::http::HttpClient;
use metis_oidc::jwt::{JwksCache, VerifiedIdentity, VerifyPolicy, verify_id_token};
use metis_oidc::mapping::{MappedVia, is_valid_username, map_identity};
use metis_protocol::auth_prompt::{AuthAnswer, AuthPrompt, DeviceAction, encode, sanitize_display};
use zeroize::Zeroizing;

use crate::args::ModuleArgs;
use crate::audit::{Audit, Level, log_name};
use crate::config::{self, AuthConfig};
use crate::links;

/// Pause before rejecting a name that is not a local account, so it is not
/// much faster than a rejected IdP sign-in.
pub const UNKNOWN_USER_DELAY: Duration = Duration::from_secs(2);
/// First UID of regular accounts. Claim-rule mapping never reaches below it;
/// system accounts (including root) need an explicit link.
pub const MIN_UID: u32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Info,
    Error,
}

/// The application's conversation function failed (it went away, or the user
/// cancelled).
#[derive(Debug, thiserror::Error)]
#[error("the conversation with the application failed")]
pub struct ConvError;

pub trait Conversation {
    /// Show `text` and wait for a visible answer.
    fn prompt_visible(&mut self, text: &str) -> Result<Zeroizing<String>, ConvError>;
    /// Show `text`; no answer. Also the way to notice a cancelled login.
    fn notify(&mut self, notice: Notice, text: &str) -> Result<(), ConvError>;
}

pub trait Host {
    /// `PAM_USER`, prompting if the application has not set it.
    fn user(&mut self) -> Option<String>;
    fn set_user(&mut self, user: &str) -> bool;
    /// UID of a local account, if it exists.
    fn account_uid(&self, user: &str) -> Option<u32>;
    fn now(&self) -> u64;
    fn sleep(&self, duration: Duration);
}

pub struct Env<'a> {
    pub http: &'a dyn HttpClient,
    pub conv: &'a mut dyn Conversation,
    pub host: &'a mut dyn Host,
    pub audit: &'a dyn Audit,
}

pub struct Settings {
    pub args: ModuleArgs,
    /// uid that must own the config and link files (root; the caller when
    /// not root).
    pub file_owner: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Signed in; `PAM_USER` is the local account.
    Success,
    /// Module not usable here (no or bad configuration): `PAM_AUTHINFO_UNAVAIL`.
    Unavailable,
    /// Anything else: `PAM_AUTH_ERR`.
    Failed,
}

enum Typed {
    Local(String),
    Email(String),
}

impl Typed {
    fn classify(raw: &str) -> Option<Self> {
        let name = raw.trim();
        if name.contains('@') {
            let mut parts = name.split('@');
            let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next())
            else {
                return None;
            };
            let clean = name.len() <= 254
                && !local.is_empty()
                && !domain.is_empty()
                && !name.chars().any(|c| c.is_control() || c.is_whitespace());
            clean.then(|| Self::Email(name.to_string()))
        } else if is_valid_username(name) {
            Some(Self::Local(name.to_string()))
        } else {
            None
        }
    }
}

enum Failure {
    UnknownUser,
    DomainNotAllowed,
    Discovery,
    Provider,
    Denied,
    Expired,
    Cancelled,
    Conversation,
    Token(String),
    NotAuthorized(String),
    Mapping(String),
    WrongAccount { signed_in: String, expected: String },
    NoAccount,
    ProtectedAccount,
    Internal(&'static str),
}

impl Failure {
    /// Stable reason for the audit log (never contains personal data).
    fn code(&self) -> &'static str {
        match self {
            Self::UnknownUser => "unknown_user",
            Self::DomainNotAllowed => "domain_not_allowed",
            Self::Discovery => "idp_unreachable",
            Self::Provider => "idp_error",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
            Self::Conversation => "conversation_failed",
            Self::Token(_) => "token_rejected",
            Self::NotAuthorized(_) => "not_authorized",
            Self::Mapping(_) => "mapping_failed",
            Self::WrongAccount { .. } => "wrong_account",
            Self::NoAccount => "no_local_account",
            Self::ProtectedAccount => "protected_account",
            Self::Internal(_) => "internal_error",
        }
    }

    /// What the user is told. `None`: say nothing (they cancelled).
    fn message(&self) -> Option<String> {
        let shown = |text: &str| sanitize_display(text, 240);
        Some(match self {
            Self::Cancelled | Self::Conversation => return None,
            Self::UnknownUser => "Sign-in failed.".into(),
            Self::DomainNotAllowed => "That e-mail domain is not allowed to sign in here.".into(),
            Self::Discovery => {
                "Cannot reach the identity provider. Check the network connection.".into()
            }
            Self::Provider | Self::Internal(_) => {
                "The identity provider could not complete the sign-in.".into()
            }
            Self::Denied => "The sign-in was denied.".into(),
            Self::Expired => "The code expired before the sign-in was approved. If you never \
                              saw an approval page, ask an administrator whether your account \
                              is assigned to this application."
                .into(),
            Self::Token(reason) => format!("The sign-in was rejected: {}.", shown(reason)),
            Self::NotAuthorized(reason) => shown(reason),
            Self::Mapping(reason) => shown(reason),
            Self::WrongAccount {
                signed_in,
                expected,
            } => format!(
                "Signed in as {}, but this sign-in was for {}.",
                shown(signed_in),
                shown(expected)
            ),
            Self::NoAccount => "No local account exists for this identity. Ask an \
                                administrator to create or link it."
                .into(),
            Self::ProtectedAccount => {
                "This account cannot sign in through the identity provider.".into()
            }
        })
    }
}

fn debug_log(env: &Env<'_>, args: &ModuleArgs, message: &str) {
    if args.debug {
        env.audit.log(Level::Debug, message);
    }
}

/// Run one sign-in. See the module docs for the sequence.
pub fn authenticate(settings: &Settings, env: &mut Env<'_>) -> Verdict {
    let args = &settings.args;
    let cfg = match config::load(&args.config, &args.idp, settings.file_owner) {
        Ok(cfg) => cfg,
        Err(err) => {
            env.audit.log(
                Level::Error,
                &format!("configuration unusable, skipping: {err}"),
            );
            return Verdict::Unavailable;
        }
    };
    let link_table = match links::load(&args.links, settings.file_owner) {
        Ok(table) => table,
        Err(err) => {
            env.audit.log(
                Level::Error,
                &format!("link table unusable, skipping: {err}"),
            );
            return Verdict::Unavailable;
        }
    };

    let typed_raw = env.host.user();
    let typed_name = typed_raw
        .as_deref()
        .map_or_else(|| "<none>".to_string(), log_name);

    let result = sign_in(settings, &cfg, &link_table, typed_raw.as_deref(), env);
    match result {
        Ok(done) => {
            env.audit.log(
                Level::Info,
                &format!(
                    "sign-in succeeded user={} idp={} via={} mfa={}",
                    log_name(&done.local_user),
                    cfg.idp_name,
                    match done.via {
                        MappedVia::Link => "link",
                        MappedVia::ClaimRule => "claim_rule",
                    },
                    done.mfa,
                ),
            );
            Verdict::Success
        }
        Err(failure) => {
            let level = if matches!(failure, Failure::Cancelled | Failure::Conversation) {
                Level::Info
            } else {
                Level::Warning
            };
            let detail = match &failure {
                Failure::Internal(what) => format!(" ({what})"),
                _ => String::new(),
            };
            env.audit.log(
                level,
                &format!(
                    "sign-in failed user={typed_name} idp={} reason={}{detail}",
                    cfg.idp_name,
                    failure.code()
                ),
            );
            if let Some(message) = failure.message() {
                // Best effort: the application may already be gone.
                let _ = env.conv.notify(Notice::Error, &message);
            }
            Verdict::Failed
        }
    }
}

struct SignedIn {
    local_user: String,
    via: MappedVia,
    mfa: bool,
}

fn sign_in(
    settings: &Settings,
    cfg: &AuthConfig,
    link_table: &metis_oidc::mapping::LinkTable,
    typed_raw: Option<&str>,
    env: &mut Env<'_>,
) -> Result<SignedIn, Failure> {
    let args = &settings.args;
    let idp = &cfg.idp;

    // 2. Pre-flight: nothing below talks to the network until the name is
    // plausible, so the module cannot be used to probe the IdP.
    let typed = typed_raw
        .and_then(Typed::classify)
        .ok_or(Failure::UnknownUser)?;
    match &typed {
        Typed::Local(name) => {
            if env.host.account_uid(name).is_none() {
                env.host.sleep(UNKNOWN_USER_DELAY);
                return Err(Failure::UnknownUser);
            }
        }
        Typed::Email(email) => {
            if !idp.allowed_domains.is_empty() {
                let domain = email.rsplit('@').next().unwrap_or_default();
                if !idp
                    .allowed_domains
                    .iter()
                    .any(|d| d.eq_ignore_ascii_case(domain))
                {
                    return Err(Failure::DomainNotAllowed);
                }
            }
        }
    }

    // 3. Discovery and device code.
    let http = env.http;
    let metadata = discover(http, &idp.issuer, &idp.extra_endpoint_hosts).map_err(|e| {
        debug_log(env, args, &format!("discovery failed: {e}"));
        Failure::Discovery
    })?;
    let limit = Duration::from_secs(idp.max_poll_seconds);
    let mut flow = DeviceFlow::start(
        http,
        &metadata,
        &idp.client_id,
        &idp.scopes,
        idp.use_pkce,
        limit,
    )
    .map_err(|e| {
        debug_log(env, args, &format!("device authorization failed: {e}"));
        Failure::Provider
    })?;
    let wait_secs = flow.authorization().expires_in.min(idp.max_poll_seconds);

    // 4. Tell the user what to do.
    let label = idp.label.as_deref().unwrap_or("your identity provider");
    present(env, args, label, flow.authorization(), wait_secs)?;

    // 5. Poll.
    let mut left = wait_secs;
    let mut conversation_lost = false;
    let polled = {
        let mut wait = |pause: Duration| {
            if args.ui_metis
                && let Ok(line) = encode(&AuthPrompt::Waiting {
                    message: "Waiting for approval".into(),
                    seconds_left: Some(left),
                })
                && env.conv.notify(Notice::Info, &line).is_err()
            {
                conversation_lost = true;
                return false;
            }
            env.host.sleep(pause);
            left = left.saturating_sub(pause.as_secs());
            true
        };
        flow.poll(&mut wait)
    };
    let outcome = polled.map_err(|e| {
        debug_log(env, args, &format!("polling failed: {e}"));
        Failure::Provider
    })?;
    let tokens = match outcome {
        PollOutcome::Approved(tokens) => tokens,
        PollOutcome::Denied => return Err(Failure::Denied),
        PollOutcome::Expired => return Err(Failure::Expired),
        PollOutcome::Cancelled if conversation_lost => return Err(Failure::Conversation),
        PollOutcome::Cancelled => return Err(Failure::Cancelled),
    };

    // 6. Verify.
    let mut policy = VerifyPolicy::new(&idp.issuer, &idp.client_id);
    policy.require_mfa = cfg.require_mfa;
    policy.not_authenticated_before = idp.require_fresh_auth.then(|| flow.started_unix());
    let identity = verify_id_token(
        http,
        &metadata,
        &mut JwksCache::default(),
        &policy,
        &tokens.id_token,
        env.host.now(),
    )
    .map_err(|e| match e {
        OidcError::Token(reason) => Failure::Token(reason),
        other => {
            debug_log(env, args, &format!("token verification failed: {other}"));
            Failure::Provider
        }
    })?;
    drop(tokens);
    idp.authorize(&identity).map_err(|e| match e {
        OidcError::NotAuthorized(reason) => Failure::NotAuthorized(reason),
        other => Failure::Mapping(other.to_string()),
    })?;

    // 7. Map to a local account.
    if let Typed::Email(email) = &typed
        && !identity_has_name(&identity, &idp.claim_field, email)
    {
        return Err(Failure::WrongAccount {
            signed_in: identity.display_name().to_string(),
            expected: email.clone(),
        });
    }
    let expect_user = match &typed {
        Typed::Local(name) => Some(name.as_str()),
        Typed::Email(_) => None,
    };
    let mapped = map_identity(
        &identity,
        &cfg.idp_name,
        &idp.mapping_rules(),
        link_table,
        expect_user,
    )
    .map_err(|e| Failure::Mapping(e.to_string()))?;
    let uid = env
        .host
        .account_uid(&mapped.local_user)
        .ok_or(Failure::NoAccount)?;
    if mapped.via == MappedVia::ClaimRule && uid < MIN_UID {
        return Err(Failure::ProtectedAccount);
    }
    if !env.host.set_user(&mapped.local_user) {
        return Err(Failure::Internal("cannot set PAM_USER"));
    }
    Ok(SignedIn {
        local_user: mapped.local_user,
        via: mapped.via,
        mfa: identity.amr.iter().any(|m| m == "mfa"),
    })
}

fn identity_has_name(identity: &VerifiedIdentity, claim_field: &str, wanted: &str) -> bool {
    [
        identity.email.as_deref(),
        identity.preferred_username.as_deref(),
        identity.claim_str(claim_field),
    ]
    .into_iter()
    .flatten()
    .any(|have| have.eq_ignore_ascii_case(wanted))
}

fn present(
    env: &mut Env<'_>,
    args: &ModuleArgs,
    label: &str,
    auth: &DeviceAuthorization,
    wait_secs: u64,
) -> Result<(), Failure> {
    if args.ui_metis {
        let line = encode(&AuthPrompt::DeviceFlow {
            url: auth.verification_uri.clone(),
            url_complete: auth.verification_uri_complete.clone(),
            code: auth.user_code.clone(),
            expires_in: wait_secs,
            idp_label: Some(label.to_string()),
        })
        .map_err(|_| Failure::Internal("cannot encode the device_flow prompt"))?;
        let answer = env
            .conv
            .prompt_visible(&line)
            .map_err(|_| Failure::Conversation)?;
        return match AuthAnswer::parse(&answer) {
            AuthAnswer::Action(DeviceAction::Continue) => Ok(()),
            _ => Err(Failure::Cancelled),
        };
    }

    let url = sanitize_display(&auth.verification_uri, 512);
    let code = sanitize_display(&auth.user_code, 64);
    let mut text = format!(
        "Sign in with {}\n  1. Open  {url}\n  2. Enter the code  {code}",
        sanitize_display(label, 64)
    );
    if let Ok(qr) = metis_oidc::qr::render(auth.open_url()) {
        text.push_str("\nOr scan this QR code:\n");
        text.push_str(&qr);
    }
    text.push_str(&format!(
        "\nWaiting for approval (expires in {} min)...",
        wait_secs.div_ceil(60)
    ));
    env.conv
        .notify(Notice::Info, &text)
        .map_err(|_| Failure::Conversation)
}

#[cfg(test)]
mod tests;
