//! Whole-flow tests: scripted IdP (`metis_oidc::testing`), scripted
//! application conversation, real config/link files in a scratch directory.

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::rc::Rc;

use metis_oidc::now_unix;
use metis_oidc::testing::{
    CLIENT_ID, DEVICE, DISCOVERY, FakeHttp, ISSUER, JWKS, KID, TOKEN, id_token, jwks_json,
    metadata_json, valid_claims,
};
use metis_protocol::auth_prompt::{self, AuthAnswer, AuthPrompt};
use serde_json::{Value, json};

use super::*;
use crate::audit::memory::MemoryAudit;
use crate::secure_file::testing::{TempDir, write_private};

const AUTHORIZE: &str = r#"{"device_code":"dc-secret-123","user_code":"ABCD-EFGH",
    "verification_uri":"https://example.okta.com/activate",
    "verification_uri_complete":"https://example.okta.com/activate?user_code=ABCDEFGH",
    "expires_in":600,"interval":5}"#;

fn oauth_error(code: &str) -> String {
    json!({ "error": code, "error_description": "x" }).to_string()
}

struct FakeConv {
    /// Everything shown: `(None, text)` for a prompt, `(Some(notice), text)`.
    log: Vec<(Option<Notice>, String)>,
    /// Answers used first, in order (then `prompt_answer`).
    queued: std::collections::VecDeque<String>,
    prompt_answer: Option<String>,
    /// Fail every notify once this many Info messages were delivered.
    infos_before_failure: Option<usize>,
    infos: usize,
    /// Shared with [`FakeHttp`] so the late ID token carries this nonce.
    browser_nonce: Rc<RefCell<Option<String>>>,
}

impl Default for FakeConv {
    fn default() -> Self {
        Self {
            log: Vec::new(),
            queued: Default::default(),
            prompt_answer: Some(r#"{"action":"continue"}"#.into()),
            infos_before_failure: None,
            infos: 0,
            browser_nonce: Rc::new(RefCell::new(None)),
        }
    }
}

impl FakeConv {
    fn texts(&self, notice: Notice) -> Vec<&str> {
        self.log
            .iter()
            .filter(|(n, _)| *n == Some(notice))
            .map(|(_, t)| t.as_str())
            .collect()
    }
}

impl Conversation for FakeConv {
    fn prompt_visible(&mut self, text: &str) -> Result<Zeroizing<String>, ConvError> {
        self.log.push((None, text.to_string()));
        if let Some(answer) = self.queued.pop_front() {
            return Ok(Zeroizing::new(answer));
        }
        if let Some(Ok(AuthPrompt::BrowserSignIn { url, .. })) = auth_prompt::decode(text) {
            return match self.prompt_answer.as_deref() {
                Some(r#"{"action":"continue"}"#) => {
                    let state = query_param(&url, "state").unwrap_or_default();
                    *self.browser_nonce.borrow_mut() = query_param(&url, "nonce");
                    Ok(Zeroizing::new(
                        AuthAnswer::Authorization {
                            code: "auth-code-1".into(),
                            state,
                        }
                        .encode(),
                    ))
                }
                Some(answer) => Ok(Zeroizing::new(answer.to_string())),
                None => Err(ConvError),
            };
        }
        self.prompt_answer
            .clone()
            .map(Zeroizing::new)
            .ok_or(ConvError)
    }

    fn notify(&mut self, notice: Notice, text: &str) -> Result<(), ConvError> {
        if notice == Notice::Info {
            if self.infos_before_failure.is_some_and(|n| self.infos >= n) {
                return Err(ConvError);
            }
            self.infos += 1;
        }
        self.log.push((Some(notice), text.to_string()));
        Ok(())
    }
}

#[derive(Default)]
struct FakeHost {
    user: Option<String>,
    accounts: HashMap<String, u32>,
    set: Option<String>,
    sleeps: RefCell<Vec<Duration>>,
}

impl FakeHost {
    fn new(typed: &str, accounts: &[(&str, u32)]) -> Self {
        Self {
            user: Some(typed.to_string()),
            accounts: accounts.iter().map(|(n, u)| (n.to_string(), *u)).collect(),
            ..Self::default()
        }
    }
}

impl Host for FakeHost {
    fn user(&mut self) -> Option<String> {
        self.user.clone()
    }

    fn set_user(&mut self, user: &str) -> bool {
        self.set = Some(user.to_string());
        self.user = Some(user.to_string());
        true
    }

    fn account_uid(&self, user: &str) -> Option<u32> {
        self.accounts.get(user).copied()
    }

    fn now(&self) -> u64 {
        now_unix()
    }

    fn sleep(&self, duration: Duration) {
        self.sleeps.borrow_mut().push(duration);
    }
}

struct Rig {
    _dir: TempDir,
    http: FakeHttp,
    audit: MemoryAudit,
    settings: Settings,
}

const ACME_RULE: &str = r#""claim_regex": "^([a-z0-9._-]+)@acme\\.com$""#;

impl Rig {
    /// `idp_extra` is spliced into the `idps.okta` object.
    fn new(idp_extra: &str, policy_mfa: bool, links: Option<&str>) -> Self {
        let dir = TempDir::new("flow");
        let config = format!(
            r#"{{ "policy": {{ "require_mfa": {policy_mfa} }},
                 "idps": {{ "okta": {{
                   "label": "Okta", "issuer": "{ISSUER}", "client_id": "{CLIENT_ID}",
                   "scopes": ["openid", "email", "groups"] {idp_extra} }} }} }}"#
        );
        let config_path = dir.path().join("auth.json");
        write_private(&config_path, config);
        let links_path = dir.path().join("users.json");
        if let Some(links) = links {
            write_private(&links_path, links);
        }
        let settings = Settings {
            args: ModuleArgs {
                config: config_path,
                links: links_path,
                ..ModuleArgs::default()
            },
            file_owner: dir.owner(),
        };
        Self {
            _dir: dir,
            http: FakeHttp::default(),
            audit: MemoryAudit::default(),
            settings,
        }
    }

    fn standard() -> Self {
        Self::new(&format!(", {ACME_RULE}"), true, None)
    }

    /// No HTTP request was made.
    fn offline(&self) -> bool {
        self.http.gets.borrow().is_empty() && self.http.forms.borrow().is_empty()
    }

    /// Add `methods` / `default_method` to the config file.
    fn methods(self, methods: &str, default: &str) -> Self {
        let path = &self.settings.args.config;
        let text = std::fs::read_to_string(path).expect("read config");
        let text = text.replacen(
            '{',
            &format!(r#"{{ "methods": {methods}, "default_method": "{default}","#),
            1,
        );
        write_private(path, &text);
        self
    }

    fn metis_ui(mut self) -> Self {
        self.settings.args.ui_metis = true;
        self
    }

    /// Discovery, device code, `pending` pending polls, then the outcome.
    fn script(&self, pending: usize, outcome: Outcome) {
        self.http.push(DISCOVERY, 200, metadata_json(ISSUER, TOKEN));
        self.http.push(DEVICE, 200, AUTHORIZE);
        for _ in 0..pending {
            self.http
                .push(TOKEN, 400, oauth_error("authorization_pending"));
        }
        match outcome {
            Outcome::Approve(claims) => {
                let body = json!({
                    "id_token": id_token(&claims),
                    "access_token": "at-secret",
                    "token_type": "Bearer",
                });
                self.http.push(TOKEN, 200, body.to_string());
                self.http.push(JWKS, 200, jwks_json(KID));
            }
            Outcome::Error(code) => self.http.push(TOKEN, 400, oauth_error(code)),
        }
    }

    fn approve(&self, claims: Value) {
        if self.settings.args.ui_metis {
            self.approve_browser(claims);
        } else {
            self.script(1, Outcome::Approve(claims));
        }
    }

    fn approve_browser(&self, claims: Value) {
        self.http.push(DISCOVERY, 200, metadata_json(ISSUER, TOKEN));
        self.http.push_browser_token(claims);
        self.http.push(JWKS, 200, jwks_json(KID));
    }

    fn run(&self, conv: &mut FakeConv, host: &mut FakeHost) -> Verdict {
        conv.browser_nonce = Rc::clone(&self.http.browser_nonce);
        let mut env = Env {
            http: &self.http,
            conv,
            host,
            audit: &self.audit,
        };
        authenticate(&self.settings, &mut env)
    }
}

fn query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name == key {
            return Some(value.replace("%40", "@"));
        }
    }
    None
}

enum Outcome {
    Approve(Value),
    Error(&'static str),
}

fn fresh(sub: &str, email: &str) -> Value {
    valid_claims(sub, email, now_unix() + 5)
}

fn with(mut claims: Value, key: &str, value: Value) -> Value {
    claims[key] = value;
    claims
}

fn error_text(conv: &FakeConv) -> String {
    conv.texts(Notice::Error).join("\n")
}

#[test]
fn text_ui_signs_in_a_typed_local_user() {
    let rig = Rig::standard();
    rig.approve(fresh("00u1", "drose@acme.com"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);
    assert_eq!(host.set.as_deref(), Some("drose"));

    // One plain-text message: URL, code and QR; no rich prompt.
    let info = conv.texts(Notice::Info);
    assert_eq!(info.len(), 1, "{info:?}");
    assert!(info[0].contains("https://example.okta.com/activate"));
    assert!(info[0].contains("ABCD-EFGH"));
    assert!(
        info[0].contains('\u{2580}')
            || info[0].contains('\u{2584}')
            || info[0].contains('\u{2588}')
    );
    assert!(conv.log.iter().all(|(n, _)| n.is_some()), "no prompts");
    assert!(!info[0].starts_with(auth_prompt::PREFIX));

    // PKCE is not sent for the device grant (Okta burns the code).
    assert!(rig.http.forms.borrow().iter().all(|(_, f)| {
        f.iter()
            .all(|(k, _)| !k.contains("verifier") && !k.contains("challenge"))
    }));

    let log = rig.audit.text();
    assert!(
        log.contains("sign-in succeeded user=drose idp=okta via=claim_rule mfa=true"),
        "{log}"
    );
    for secret in ["dc-secret-123", "ABCD-EFGH", "at-secret", "@", "eyJ"] {
        assert!(!log.contains(secret), "audit leaked {secret}: {log}");
    }
}

#[test]
fn typed_email_sets_pam_user_to_the_mapped_account() {
    let rig = Rig::standard();
    rig.approve(fresh("00u1", "drose@acme.com"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("DRose@Acme.com", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);
    assert_eq!(host.set.as_deref(), Some("drose"));
    assert!(!rig.audit.text().contains('@'));
}

#[test]
fn metis_ui_uses_rich_prompts() {
    let rig = Rig::standard().metis_ui();
    rig.approve(fresh("00u1", "drose@acme.com"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);

    let (style, first) = &conv.log[0];
    assert!(style.is_none(), "browser_sign_in is a visible prompt");
    let Some(Ok(AuthPrompt::BrowserSignIn {
        url,
        redirect_uri,
        expires_in,
        idp_label,
        ..
    })) = auth_prompt::decode(first)
    else {
        panic!("not a browser_sign_in prompt: {first}");
    };
    assert!(url.starts_with("https://example.okta.com/oauth2/default/v1/authorize"));
    assert!(url.contains("code_challenge_method=S256"));
    assert_eq!(redirect_uri, GREETER_REDIRECT_URI);
    assert_eq!(expires_in, 300, "capped by max_poll_seconds");
    assert_eq!(idp_label.as_deref(), Some("Okta"));
    assert!(
        rig.http
            .forms
            .borrow()
            .iter()
            .any(|(_, form)| form.iter().any(|(k, _)| k == "code_verifier")),
        "PKCE verifier stays in PAM"
    );
}

#[test]
fn cancelling_the_browser_prompt_stops_before_token_exchange() {
    for answer in [
        Some(r#"{"action":"cancel"}"#.to_string()),
        Some("garbage".to_string()),
        Some(r#"{"action":"continue","extra":1}"#.to_string()),
        None,
    ] {
        let rig = Rig::standard().metis_ui();
        rig.approve(fresh("00u1", "drose@acme.com"));
        let mut conv = FakeConv {
            prompt_answer: answer.clone(),
            ..FakeConv::default()
        };
        let mut host = FakeHost::new("drose", &[("drose", 1000)]);
        assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed, "{answer:?}");
        assert!(host.set.is_none());
        assert!(
            rig.http.forms.borrow().is_empty(),
            "cancel happens before the token request"
        );
        assert!(conv.texts(Notice::Error).is_empty(), "cancel is silent");
    }
}

#[test]
fn losing_the_conversation_mid_poll_cancels() {
    let rig = Rig::standard().metis_ui();
    rig.script(5, Outcome::Approve(fresh("00u1", "drose@acme.com")));
    let mut conv = FakeConv {
        queued: [AuthAnswer::UseDevice.encode()].into(),
        infos_before_failure: Some(1),
        ..FakeConv::default()
    };
    let mut host = FakeHost::new("drose", &[("drose", 1000)]);
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(
        rig.http.forms.borrow().len() <= 2,
        "stops polling once the UI is gone"
    );
    assert!(rig.audit.text().contains("reason=conversation_failed"));
}

#[test]
fn unknown_local_user_never_reaches_the_network() {
    let rig = Rig::standard();
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("nobody", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert_eq!(rig.http.request_count(), 0);
    assert_eq!(error_text(&conv), "Sign-in failed.");
    assert_eq!(*host.sleeps.borrow(), vec![UNKNOWN_USER_DELAY]);
    assert!(rig.audit.text().contains("reason=unknown_user"));
}

#[test]
fn bad_names_and_domains_are_rejected_before_any_request() {
    let rig = Rig::new(
        &format!(r#", "allowed_domains": ["acme.com"], {ACME_RULE}"#),
        false,
        None,
    );
    for typed in [
        "x@evil.com",
        "a@b@acme.com",
        "@acme.com",
        "x@",
        "UPPER",
        "a b",
        "",
        "ro\nt",
    ] {
        let (mut conv, mut host) = (
            FakeConv::default(),
            FakeHost::new(typed, &[("drose", 1000)]),
        );
        assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed, "{typed:?}");
    }
    let (mut conv, mut host) = (FakeConv::default(), FakeHost::default());
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed, "no user");
    assert_eq!(rig.http.request_count(), 0);
}

#[test]
fn signing_in_as_someone_else_is_rejected() {
    // Typed local name vs. mapped account.
    let rig = Rig::standard();
    rig.approve(fresh("00u2", "bob@acme.com"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("alice", &[("alice", 1001), ("bob", 1002)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(host.set.is_none());
    assert!(rig.audit.text().contains("reason=mapping_failed"));

    // Typed e-mail vs. signed-in e-mail.
    let rig = Rig::standard();
    rig.approve(fresh("00u2", "bob@acme.com"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("alice@acme.com", &[("alice", 1001), ("bob", 1002)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(host.set.is_none());
    assert!(error_text(&conv).contains("this sign-in was for alice@acme.com"));
    assert!(rig.audit.text().contains("reason=wrong_account"));
}

#[test]
fn a_link_beats_the_claim_rule() {
    let links = r#"{ "drose": { "idp": "okta", "sub": "00u-linked" } }"#;
    let rig = Rig::new(&format!(", {ACME_RULE}"), false, Some(links));
    rig.approve(fresh("00u-linked", "renamed@acme.com"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);
    assert!(rig.audit.text().contains("via=link"));

    // And a claim rule cannot reach an account linked to someone else.
    let rig = Rig::new(&format!(", {ACME_RULE}"), false, Some(links));
    rig.approve(fresh("00u-other", "drose@acme.com"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(host.set.is_none());
}

#[test]
fn token_policy_failures_fail_closed() {
    let cases: [(&str, Value); 4] = [
        (
            "no mfa",
            with(fresh("00u1", "drose@acme.com"), "amr", json!(["pwd"])),
        ),
        (
            "stale session",
            valid_claims("00u1", "drose@acme.com", now_unix() - 3600),
        ),
        (
            "wrong audience",
            with(fresh("00u1", "drose@acme.com"), "aud", json!("other")),
        ),
        (
            "wrong issuer",
            with(
                fresh("00u1", "drose@acme.com"),
                "iss",
                json!("https://evil.example"),
            ),
        ),
    ];
    for (name, claims) in cases {
        let rig = Rig::standard();
        rig.approve(claims);
        let (mut conv, mut host) = (
            FakeConv::default(),
            FakeHost::new("drose", &[("drose", 1000)]),
        );
        assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed, "{name}");
        assert!(host.set.is_none(), "{name}");
        assert!(rig.audit.text().contains("reason=token_rejected"), "{name}");
    }
}

#[test]
fn a_forged_token_is_rejected() {
    let rig = Rig::standard();
    rig.http.push(DISCOVERY, 200, metadata_json(ISSUER, TOKEN));
    rig.http.push(DEVICE, 200, AUTHORIZE);
    let token = id_token(&fresh("00u1", "drose@acme.com"));
    let mut parts: Vec<&str> = token.split('.').collect();
    parts[2] = "AAAA";
    let forged = parts.join(".");
    rig.http.push(
        TOKEN,
        200,
        json!({ "id_token": forged, "token_type": "Bearer" }).to_string(),
    );
    rig.http.push(JWKS, 200, jwks_json(KID));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(host.set.is_none());
    assert!(rig.audit.text().contains("reason=token_rejected"));
}

#[test]
fn group_policy() {
    let extra = format!(r#", "allowed_groups": ["metis-users"], {ACME_RULE}"#);
    let good = with(
        fresh("00u1", "drose@acme.com"),
        "groups",
        json!(["Everyone", "metis-users"]),
    );
    let rig = Rig::new(&extra, false, None);
    rig.approve(good);
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);

    for claims in [
        with(
            fresh("00u1", "drose@acme.com"),
            "groups",
            json!(["Everyone"]),
        ),
        fresh("00u1", "drose@acme.com"),
    ] {
        let rig = Rig::new(&extra, false, None);
        rig.approve(claims);
        let (mut conv, mut host) = (
            FakeConv::default(),
            FakeHost::new("drose", &[("drose", 1000)]),
        );
        assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
        assert!(host.set.is_none());
        assert!(rig.audit.text().contains("reason=not_authorized"));
    }
}

#[test]
fn expired_denied_and_provider_errors() {
    let rig = Rig::standard();
    rig.script(0, Outcome::Error("expired_token"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(error_text(&conv).contains("assigned to this application"));
    assert!(rig.audit.text().contains("reason=expired"));

    let rig = Rig::standard();
    rig.script(0, Outcome::Error("access_denied"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(rig.audit.text().contains("reason=denied"));

    let rig = Rig::standard();
    rig.script(0, Outcome::Error("invalid_client"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(rig.audit.text().contains("reason=idp_error"));

    // Never approved: our own limit ends the wait.
    let rig = Rig::new(
        &format!(r#", "max_poll_seconds": 10, {ACME_RULE}"#),
        false,
        None,
    );
    rig.script(2, Outcome::Error("authorization_pending"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(rig.audit.text().contains("reason=expired"));
}

#[test]
fn unreachable_idp_fails_without_panicking() {
    let rig = Rig::standard();
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(error_text(&conv).contains("Cannot reach the identity provider"));
    assert!(rig.audit.text().contains("reason=idp_unreachable"));
}

#[test]
fn system_accounts_need_an_explicit_link() {
    // Claim rule to root: refused.
    let rig = Rig::standard();
    rig.approve(fresh("00u1", "root@acme.com"));
    let (mut conv, mut host) = (FakeConv::default(), FakeHost::new("root", &[("root", 0)]));
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(rig.audit.text().contains("reason=protected_account"));

    // Explicitly linked: allowed.
    let links = r#"{ "root": { "idp": "okta", "sub": "00u1" } }"#;
    let rig = Rig::new(&format!(", {ACME_RULE}"), false, Some(links));
    rig.approve(fresh("00u1", "someone@acme.com"));
    let (mut conv, mut host) = (FakeConv::default(), FakeHost::new("root", &[("root", 0)]));
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);
}

#[test]
fn mapped_account_must_exist_locally() {
    let rig = Rig::standard();
    rig.approve(fresh("00u1", "ghost@acme.com"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("ghost@acme.com", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(host.set.is_none());
    assert!(rig.audit.text().contains("reason=no_local_account"));
}

#[test]
fn unusable_configuration_is_unavailable_not_a_failure() {
    // Missing config.
    let mut rig = Rig::standard();
    rig.settings.args.config = rig.settings.args.config.with_file_name("absent.json");
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Unavailable);
    assert_eq!(rig.http.request_count(), 0);
    assert!(
        conv.log.is_empty(),
        "stay silent so the stack can fall through"
    );

    // Group/world-writable config.
    let rig = Rig::standard();
    std::fs::set_permissions(
        &rig.settings.args.config,
        std::fs::Permissions::from_mode(0o666),
    )
    .expect("chmod");
    assert_eq!(
        rig.run(&mut FakeConv::default(), &mut FakeHost::default()),
        Verdict::Unavailable
    );

    // Wrong owner.
    let mut rig = Rig::standard();
    rig.settings.file_owner += 1;
    assert_eq!(
        rig.run(&mut FakeConv::default(), &mut FakeHost::default()),
        Verdict::Unavailable
    );

    // Tampered link table never silently downgrades to claim rules.
    let rig = Rig::new(&format!(", {ACME_RULE}"), false, Some("{ not json"));
    assert_eq!(
        rig.run(
            &mut FakeConv::default(),
            &mut FakeHost::new("drose", &[("drose", 1000)])
        ),
        Verdict::Unavailable
    );
    let rig = Rig::standard();
    write_private(&rig.settings.args.links, "{}");
    std::fs::set_permissions(
        &rig.settings.args.links,
        std::fs::Permissions::from_mode(0o666),
    )
    .expect("chmod");
    assert_eq!(
        rig.run(&mut FakeConv::default(), &mut FakeHost::default()),
        Verdict::Unavailable
    );

    // Missing idp entry.
    let mut rig = Rig::standard();
    rig.settings.args.idp = "entra".into();
    assert_eq!(
        rig.run(&mut FakeConv::default(), &mut FakeHost::default()),
        Verdict::Unavailable
    );
}

#[test]
fn debug_flag_adds_detail_to_the_log_only() {
    let mut rig = Rig::standard();
    rig.settings.args.debug = true;
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed);
    assert!(
        rig.audit
            .records
            .borrow()
            .iter()
            .any(|(level, text)| *level == Level::Debug && text.contains("discovery failed"))
    );
    assert!(!error_text(&conv).contains("discovery failed"));
}

fn conv_answering(answers: &[&str]) -> FakeConv {
    FakeConv {
        queued: answers.iter().map(|a| a.to_string()).collect(),
        ..FakeConv::default()
    }
}

#[test]
fn picker_local_returns_ignore_before_any_network_call() {
    let rig = Rig::standard()
        .methods(r#"["local", "okta"]"#, "okta")
        .metis_ui();
    let mut conv = conv_answering(&[r#"{"method":"local"}"#]);
    let mut host = FakeHost::new("nobody", &[]);
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::UseLocal);
    let prompt = &conv.log[0].1;
    let Some(Ok(AuthPrompt::SelectMethod { methods, default })) = auth_prompt::decode(prompt)
    else {
        panic!("expected select_method, got {prompt}");
    };
    assert_eq!(methods, vec!["local", "okta"]);
    assert_eq!(default.as_deref(), Some("okta"));
    assert!(rig.offline(), "no network");
    assert!(host.sleeps.borrow().is_empty(), "no unknown-user delay");
    assert!(conv.texts(Notice::Error).is_empty());
    assert!(rig.audit.text().contains("local password chosen idp=okta"));
}

#[test]
fn picker_idp_continues_to_the_browser_sign_in() {
    let rig = Rig::standard()
        .methods(r#"["local", "okta"]"#, "okta")
        .metis_ui();
    rig.approve(fresh("00u1", "drose@acme.com"));
    let mut conv = conv_answering(&[r#"{"method":"okta"}"#]);
    let mut host = FakeHost::new("drose", &[("drose", 1000)]);
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);
    let prompts: Vec<_> = conv
        .log
        .iter()
        .filter(|(n, _)| n.is_none())
        .filter_map(|(_, t)| auth_prompt::decode(t).and_then(Result::ok))
        .collect();
    assert!(matches!(prompts[0], AuthPrompt::SelectMethod { .. }));
    assert!(matches!(prompts[1], AuthPrompt::BrowserSignIn { .. }));
}

#[test]
fn picker_garbage_or_unknown_method_cancels() {
    for answer in [
        "",
        "local",
        r#"{"method":"entra"}"#,
        r#"{"action":"cancel"}"#,
    ] {
        let rig = Rig::standard()
            .methods(r#"["local", "okta"]"#, "okta")
            .metis_ui();
        let mut conv = conv_answering(&[answer]);
        let mut host = FakeHost::new("drose", &[("drose", 1000)]);
        assert_eq!(rig.run(&mut conv, &mut host), Verdict::Failed, "{answer}");
        assert!(rig.offline());
    }
    // The application went away.
    let rig = Rig::standard()
        .methods(r#"["local", "okta"]"#, "okta")
        .metis_ui();
    let mut conv = FakeConv {
        prompt_answer: None,
        ..FakeConv::default()
    };
    assert_eq!(
        rig.run(&mut conv, &mut FakeHost::new("drose", &[("drose", 1000)])),
        Verdict::Failed
    );
}

#[test]
fn picker_is_skipped_for_idp_only_and_legacy_files() {
    for rig in [
        Rig::standard(),
        Rig::standard().methods(r#"["okta"]"#, "okta"),
    ] {
        let rig = rig.metis_ui();
        rig.approve(fresh("00u1", "drose@acme.com"));
        let mut conv = FakeConv::default();
        let mut host = FakeHost::new("drose", &[("drose", 1000)]);
        assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);
        let first = &conv
            .log
            .iter()
            .find(|(n, _)| n.is_none())
            .expect("prompt")
            .1;
        assert!(
            matches!(
                auth_prompt::decode(first),
                Some(Ok(AuthPrompt::BrowserSignIn { .. }))
            ),
            "{first}"
        );
    }
}

#[test]
fn text_picker() {
    let cases: [(&str, &str, Option<Verdict>); 7] = [
        ("okta", "local", Some(Verdict::UseLocal)),
        ("okta", "L", Some(Verdict::UseLocal)),
        ("local", "", Some(Verdict::UseLocal)),
        ("okta", "", None),
        ("okta", "OKTA", None),
        ("okta", " Okta ", None),
        ("okta", "maybe", Some(Verdict::Failed)),
    ];
    for (default, answer, want) in cases {
        let rig = Rig::standard().methods(r#"["local", "okta"]"#, default);
        let mut conv = conv_answering(&[answer]);
        let mut host = FakeHost::new("drose", &[("drose", 1000)]);
        let verdict = rig.run(&mut conv, &mut host);
        let prompt = &conv.log[0].1;
        assert!(
            prompt.starts_with("Sign in with Okta or a local password?"),
            "{prompt}"
        );
        assert!(!prompt.starts_with(auth_prompt::PREFIX));
        match want {
            Some(want) => assert_eq!(verdict, want, "{default} {answer:?}"),
            // Chose the IdP: carries on to discovery (not scripted here).
            None => {
                assert_eq!(verdict, Verdict::Failed);
                assert!(!rig.offline(), "{answer:?} went to the IdP");
            }
        }
    }
}

#[test]
fn linked_email_is_sent_as_login_hint() {
    let links = r#"{ "drose": { "idp": "okta", "sub": "00u-linked", "email": "drose@acme.com" } }"#;
    let rig = Rig::new(&format!(", {ACME_RULE}"), false, Some(links)).metis_ui();
    rig.approve(fresh("00u-linked", "drose@acme.com"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);
    let first = &conv.log[0].1;
    let Some(Ok(AuthPrompt::BrowserSignIn {
        url, login_hint, ..
    })) = auth_prompt::decode(first)
    else {
        panic!("not a browser_sign_in prompt: {first}");
    };
    assert_eq!(login_hint.as_deref(), Some("drose@acme.com"));
    assert!(url.contains("login_hint=drose%40acme.com"), "{url}");
}

#[test]
fn successful_link_sign_in_remembers_the_email() {
    let links = r#"{ "drose": { "idp": "okta", "sub": "00u-linked" } }"#;
    let rig = Rig::new(&format!(", {ACME_RULE}"), false, Some(links)).metis_ui();
    rig.approve(fresh("00u-linked", "drose@acme.com"));
    let (mut conv, mut host) = (
        FakeConv::default(),
        FakeHost::new("drose", &[("drose", 1000)]),
    );
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);
    let stored = std::fs::read_to_string(&rig.settings.args.links).expect("links");
    assert!(stored.contains("drose@acme.com"), "{stored}");
}

#[test]
fn use_another_device_falls_back_to_the_device_flow() {
    let rig = Rig::standard().metis_ui();
    rig.script(1, Outcome::Approve(fresh("00u1", "drose@acme.com")));
    let mut conv = FakeConv {
        queued: [AuthAnswer::UseDevice.encode()].into(),
        ..FakeConv::default()
    };
    let mut host = FakeHost::new("drose", &[("drose", 1000)]);
    assert_eq!(rig.run(&mut conv, &mut host), Verdict::Success);
    let prompts: Vec<_> = conv
        .log
        .iter()
        .filter(|(n, _)| n.is_none())
        .filter_map(|(_, t)| auth_prompt::decode(t).and_then(Result::ok))
        .collect();
    assert!(matches!(prompts[0], AuthPrompt::BrowserSignIn { .. }));
    assert!(matches!(prompts[1], AuthPrompt::DeviceFlow { .. }));
}
