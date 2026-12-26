//! "Test sign-in": run the device flow as the calling user with the IdP
//! settings being edited, verify the ID token exactly like `pam_metis`, and
//! report who signed in and which local account they would get. Writes
//! nothing and never touches PAM.

use std::time::Duration;

use metis_oidc::OidcError;
use metis_oidc::config::IdpConfig;
use metis_oidc::device::{DeviceFlow, PollOutcome};
use metis_oidc::discovery::discover;
use metis_oidc::http::HttpClient;
use metis_oidc::jwt::{JwksCache, VerifiedIdentity, VerifyPolicy, verify_id_token};
use metis_oidc::mapping::{LinkTable, MappedVia, map_identity};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// What the user must do (shown as URL, code and QR code).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCode {
    pub url: String,
    pub url_complete: Option<String>,
    pub code: String,
    pub expires_in: u64,
    pub idp_label: String,
}

impl DeviceCode {
    pub fn open_url(&self) -> &str {
        self.url_complete.as_deref().unwrap_or(&self.url)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestReport {
    pub sub: String,
    pub display_name: String,
    pub email: Option<String>,
    pub groups: Vec<String>,
    pub mfa: bool,
    /// Group policy refusal, if any.
    pub not_authorized: Option<String>,
    pub mapped_user: Option<String>,
    pub mapped_via: Option<MappedVia>,
    pub mapping_error: Option<String>,
    /// The mapped account exists locally.
    pub account_exists: bool,
    /// Claim-rule mapping to a system account (uid < 1000) is refused.
    pub protected_account: bool,
    /// `users.json` was consulted (needs root; Settings tests without it).
    pub links_checked: bool,
}

impl TestReport {
    /// `pam_metis` would sign this person in.
    pub fn would_sign_in(&self) -> bool {
        self.not_authorized.is_none()
            && self.mapped_user.is_some()
            && self.account_exists
            && !self.protected_account
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TestError {
    #[error("{0}")]
    Oidc(#[from] OidcError),
    #[error("the sign-in was denied")]
    Denied,
    #[error("the code expired before the sign-in was approved")]
    Expired,
    #[error("cancelled")]
    Cancelled,
}

pub struct ProbeEnv<'a> {
    pub http: &'a dyn HttpClient,
    /// Called once with the code to show.
    pub on_code: &'a mut dyn FnMut(&DeviceCode),
    /// Polled about every 250 ms while waiting.
    pub cancelled: &'a dyn Fn() -> bool,
    pub sleep: &'a dyn Fn(Duration),
    pub account_uid: &'a dyn Fn(&str) -> Option<u32>,
    pub now: &'a dyn Fn() -> u64,
}

const SLICE: Duration = Duration::from_millis(250);

/// A completed device-flow sign-in. The ID token is kept so a privileged
/// helper can re-verify it; callers must not log it.
pub struct ApprovedSignIn {
    pub identity: VerifiedIdentity,
    pub id_token: Zeroizing<String>,
}

pub fn run(
    env: &mut ProbeEnv<'_>,
    idp_name: &str,
    idp: &IdpConfig,
    require_mfa: bool,
    links: Option<&LinkTable>,
) -> Result<TestReport, TestError> {
    let approved = approve(env, idp, require_mfa)?;
    let identity = approved.identity;

    let empty = LinkTable::new();
    let mapped = map_identity(
        &identity,
        idp_name,
        &idp.mapping_rules(),
        links.unwrap_or(&empty),
        None,
    );
    let (mapped_user, mapped_via, mapping_error) = match mapped {
        Ok(m) => (Some(m.local_user), Some(m.via), None),
        Err(e) => (None, None, Some(e.to_string())),
    };
    let uid = mapped_user.as_deref().and_then(|u| (env.account_uid)(u));
    Ok(TestReport {
        sub: identity.sub.clone(),
        display_name: identity.display_name().to_string(),
        email: identity.email.clone(),
        groups: identity.groups(&idp.groups_claim),
        mfa: identity.amr.iter().any(|m| m == "mfa"),
        not_authorized: idp.authorize(&identity).err().map(|e| match e {
            OidcError::NotAuthorized(reason) => reason,
            other => other.to_string(),
        }),
        protected_account: mapped_via == Some(MappedVia::ClaimRule)
            && uid.is_some_and(|uid| uid < pam_metis::flow::MIN_UID),
        account_exists: uid.is_some(),
        mapped_user,
        mapped_via,
        mapping_error,
        links_checked: links.is_some(),
    })
}

/// Run the device flow and verify the ID token. Writes nothing.
pub fn approve(
    env: &mut ProbeEnv<'_>,
    idp: &IdpConfig,
    require_mfa: bool,
) -> Result<ApprovedSignIn, TestError> {
    idp.validate()?;
    let metadata = discover(env.http, &idp.issuer, &idp.extra_endpoint_hosts)?;
    let mut flow = DeviceFlow::start(
        env.http,
        &metadata,
        &idp.client_id,
        &idp.scopes,
        idp.use_pkce,
        Duration::from_secs(idp.max_poll_seconds),
    )?;
    let auth = flow.authorization();
    (env.on_code)(&DeviceCode {
        url: auth.verification_uri.clone(),
        url_complete: auth.verification_uri_complete.clone(),
        code: auth.user_code.clone(),
        expires_in: auth.expires_in.min(idp.max_poll_seconds),
        idp_label: idp
            .label
            .clone()
            .unwrap_or_else(|| "your identity provider".into()),
    });

    let cancelled = env.cancelled;
    let sleep = env.sleep;
    let mut wait = |pause: Duration| {
        let mut left = pause;
        while !left.is_zero() {
            if cancelled() {
                return false;
            }
            let step = left.min(SLICE);
            sleep(step);
            left -= step;
        }
        !cancelled()
    };
    let tokens = match flow.poll(&mut wait)? {
        PollOutcome::Approved(tokens) => tokens,
        PollOutcome::Denied => return Err(TestError::Denied),
        PollOutcome::Expired => return Err(TestError::Expired),
        PollOutcome::Cancelled => return Err(TestError::Cancelled),
    };

    let mut policy = VerifyPolicy::new(&idp.issuer, &idp.client_id);
    policy.require_mfa = require_mfa || idp.require_mfa;
    policy.not_authenticated_before = idp.require_fresh_auth.then(|| flow.started_unix());
    let identity = verify_id_token(
        env.http,
        &metadata,
        &mut JwksCache::default(),
        &policy,
        &tokens.id_token,
        (env.now)(),
    )?;
    Ok(ApprovedSignIn {
        identity,
        id_token: tokens.id_token,
    })
}

/// Re-verify an ID token the unprivileged UI obtained. The helper never
/// trusts a subject claimed by Settings.
pub fn verify_presented_token(
    http: &dyn HttpClient,
    idp: &IdpConfig,
    require_mfa: bool,
    id_token: &str,
    now: u64,
) -> Result<VerifiedIdentity, TestError> {
    idp.validate()?;
    let metadata = discover(http, &idp.issuer, &idp.extra_endpoint_hosts)?;
    let mut policy = VerifyPolicy::new(&idp.issuer, &idp.client_id);
    policy.require_mfa = require_mfa || idp.require_mfa;
    if idp.require_fresh_auth {
        policy.not_authenticated_before = Some(now.saturating_sub(idp.max_poll_seconds));
    }
    Ok(verify_id_token(
        http,
        &metadata,
        &mut JwksCache::default(),
        &policy,
        id_token,
        now,
    )?)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use metis_oidc::now_unix;
    use metis_oidc::testing::{
        CLIENT_ID, DEVICE, DISCOVERY, FakeHttp, ISSUER, JWKS, KID, TOKEN, id_token, jwks_json,
        metadata_json, valid_claims,
    };
    use serde_json::json;

    use super::*;

    const AUTHORIZE: &str = r#"{"device_code":"dc","user_code":"ABCD-EFGH",
        "verification_uri":"https://example.okta.com/activate","expires_in":600,"interval":5}"#;

    fn idp() -> IdpConfig {
        IdpConfig {
            label: Some("Okta".into()),
            issuer: ISSUER.into(),
            client_id: CLIENT_ID.into(),
            scopes: vec!["openid".into(), "email".into(), "groups".into()],
            claim_regex: Some(r"^([a-z0-9._-]+)@acme\.com$".into()),
            allowed_groups: vec!["metis-users".into()],
            ..IdpConfig::default()
        }
    }

    fn script(http: &FakeHttp, token: Option<serde_json::Value>) {
        http.push(DISCOVERY, 200, metadata_json(ISSUER, TOKEN));
        http.push(DEVICE, 200, AUTHORIZE);
        http.push(TOKEN, 400, r#"{"error":"authorization_pending"}"#);
        if let Some(claims) = token {
            let body = json!({ "id_token": id_token(&claims), "token_type": "Bearer" });
            http.push(TOKEN, 200, body.to_string());
            http.push(JWKS, 200, jwks_json(KID));
        }
    }

    fn run_with(
        http: &FakeHttp,
        cancel_after: Option<usize>,
    ) -> (Result<TestReport, TestError>, Option<DeviceCode>) {
        let mut shown = None;
        let mut on_code = |code: &DeviceCode| shown = Some(code.clone());
        let sleeps = Cell::new(0usize);
        let cancelled = || cancel_after.is_some_and(|n| sleeps.get() >= n);
        let sleep = |_: Duration| sleeps.set(sleeps.get() + 1);
        let account_uid = |user: &str| (user == "drose").then_some(1000);
        let now = now_unix;
        let mut env = ProbeEnv {
            http,
            on_code: &mut on_code,
            cancelled: &cancelled,
            sleep: &sleep,
            account_uid: &account_uid,
            now: &now,
        };
        let result = run(&mut env, "okta", &idp(), false, None);
        (result, shown)
    }

    #[test]
    fn reports_identity_groups_and_mapping() {
        let http = FakeHttp::default();
        let mut claims = valid_claims("00u1", "drose@acme.com", now_unix() + 5);
        claims["groups"] = json!(["everyone", "metis-users"]);
        script(&http, Some(claims));
        let (report, code) = run_with(&http, None);
        let report = report.unwrap();
        let code = code.unwrap();
        assert_eq!(code.code, "ABCD-EFGH");
        assert_eq!(code.idp_label, "Okta");
        assert_eq!(report.sub, "00u1");
        assert_eq!(report.groups, ["everyone", "metis-users"]);
        assert_eq!(report.mapped_user.as_deref(), Some("drose"));
        assert_eq!(report.mapped_via, Some(MappedVia::ClaimRule));
        assert!(report.would_sign_in(), "{report:?}");
        assert!(!report.links_checked);
    }

    #[test]
    fn reports_group_refusal_and_missing_account() {
        let http = FakeHttp::default();
        script(
            &http,
            Some(valid_claims("00u2", "jane@acme.com", now_unix() + 5)),
        );
        let report = run_with(&http, None).0.unwrap();
        assert!(report.not_authorized.is_some());
        assert_eq!(report.mapped_user.as_deref(), Some("jane"));
        assert!(!report.account_exists);
        assert!(!report.would_sign_in());
    }

    #[test]
    fn cancel_stops_polling() {
        let http = FakeHttp::default();
        script(&http, None);
        let (result, code) = run_with(&http, Some(2));
        assert!(matches!(result, Err(TestError::Cancelled)), "{result:?}");
        assert!(code.is_some());
    }
}
