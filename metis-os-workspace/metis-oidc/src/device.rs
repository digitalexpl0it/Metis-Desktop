//! RFC 8628 device authorization grant with optional PKCE (S256).

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::discovery::{DEVICE_CODE_GRANT, ProviderMetadata};
use crate::http::{HttpClient, HttpResponse, require_https};
use crate::{OAuthErrorBody, OidcError, now_unix, sanitize_display};

const DEFAULT_INTERVAL: u64 = 5;
const SLOW_DOWN_STEP: u64 = 5;
/// Never poll faster than this, whatever the IdP says.
const MIN_INTERVAL: u64 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PkceMode {
    /// No PKCE for the device grant. RFC 8628 does not define it, and
    /// discovery's `code_challenge_methods_supported` describes the
    /// authorization-code flow. Okta accepts a challenge on the device
    /// request, then rejects the verifier at the token endpoint *and burns the
    /// device code*, so there is no safe retry. The secret device code is what
    /// binds the tokens to this attempt.
    #[default]
    Auto,
    /// Send S256 PKCE; for IdPs known to bind it to the device grant.
    Always,
    Never,
}

/// What the user must do: open `verification_uri` and enter `user_code`.
#[derive(Debug, Clone)]
pub struct DeviceAuthorization {
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    pub interval: u64,
}

impl DeviceAuthorization {
    /// Best URL to open in a web view or encode as a QR code.
    pub fn open_url(&self) -> &str {
        self.verification_uri_complete
            .as_deref()
            .unwrap_or(&self.verification_uri)
    }
}

#[derive(Deserialize)]
struct AuthorizeResponse {
    device_code: Zeroizing<String>,
    user_code: String,
    #[serde(alias = "verification_url")]
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: Option<String>,
    expires_in: u64,
    #[serde(default)]
    interval: Option<u64>,
}

/// Tokens from a successful poll. Wiped on drop; `Debug` never prints them.
#[derive(Deserialize)]
pub struct TokenSet {
    pub id_token: Zeroizing<String>,
    #[serde(default)]
    pub access_token: Option<Zeroizing<String>>,
    #[serde(default)]
    pub refresh_token: Option<Zeroizing<String>>,
    #[serde(default)]
    pub expires_in: Option<u64>,
    #[serde(default)]
    pub scope: Option<String>,
}

impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet")
            .field("id_token", &"<redacted>")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish()
    }
}

#[derive(Debug)]
pub enum PollOutcome {
    Approved(TokenSet),
    /// The user (or policy) refused the request (`access_denied`).
    Denied,
    /// The device code expired, or our own polling limit was reached.
    Expired,
    Cancelled,
}

/// One token-endpoint round trip.
#[derive(Debug)]
pub enum PollStep {
    Pending,
    SlowDown,
    Done(PollOutcome),
}

pub struct DeviceFlow<'a> {
    http: &'a dyn HttpClient,
    token_endpoint: String,
    client_id: String,
    device_code: Zeroizing<String>,
    code_verifier: Option<Zeroizing<String>>,
    authorization: DeviceAuthorization,
    started_unix: u64,
    started: Instant,
    interval: Duration,
    limit: Duration,
    waited: Duration,
}

impl std::fmt::Debug for DeviceFlow<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceFlow")
            .field("authorization", &self.authorization)
            .field("pkce", &self.code_verifier.is_some())
            .field("interval", &self.interval)
            .finish_non_exhaustive()
    }
}

impl<'a> DeviceFlow<'a> {
    /// Request a device code. `max_poll` caps how long [`Self::poll`] waits,
    /// even if the IdP grants a longer `expires_in`.
    pub fn start(
        http: &'a dyn HttpClient,
        metadata: &ProviderMetadata,
        client_id: &str,
        scopes: &[String],
        pkce: PkceMode,
        max_poll: Duration,
    ) -> Result<Self, OidcError> {
        let endpoint = metadata.device_endpoint()?;
        let scope = scopes.join(" ");
        let started_unix = now_unix();
        let started = Instant::now();
        let verifier = match pkce {
            PkceMode::Always => Some(new_code_verifier()?),
            PkceMode::Auto | PkceMode::Never => None,
        };
        let response = authorize(
            http,
            endpoint,
            client_id,
            &scope,
            verifier.as_ref().map(|v| v.as_str()),
        )?;
        if !response.is_success() {
            return Err(error_from_response(endpoint, &response));
        }
        let parsed: AuthorizeResponse =
            serde_json::from_slice(&response.body).map_err(|e| OidcError::Json {
                url: endpoint.to_string(),
                message: e.to_string(),
            })?;
        require_https(&parsed.verification_uri)?;
        if let Some(complete) = &parsed.verification_uri_complete {
            require_https(complete)?;
        }

        let interval = parsed
            .interval
            .unwrap_or(DEFAULT_INTERVAL)
            .max(MIN_INTERVAL);
        let limit = Duration::from_secs(parsed.expires_in).min(max_poll);
        Ok(Self {
            http,
            token_endpoint: metadata.token_endpoint.clone(),
            client_id: client_id.to_string(),
            device_code: parsed.device_code,
            code_verifier: verifier,
            authorization: DeviceAuthorization {
                user_code: sanitize_display(&parsed.user_code, 32),
                verification_uri: parsed.verification_uri,
                verification_uri_complete: parsed.verification_uri_complete,
                expires_in: parsed.expires_in,
                interval,
            },
            started_unix,
            started,
            interval: Duration::from_secs(interval),
            limit,
            waited: Duration::ZERO,
        })
    }

    pub fn authorization(&self) -> &DeviceAuthorization {
        &self.authorization
    }

    /// Unix time just before the device code was requested; ID tokens whose
    /// `auth_time` predates this were not produced for this sign-in.
    pub fn started_unix(&self) -> u64 {
        self.started_unix
    }

    pub fn uses_pkce(&self) -> bool {
        self.code_verifier.is_some()
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Time left before we stop polling.
    pub fn remaining(&self) -> Duration {
        self.limit.saturating_sub(self.elapsed())
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed().max(self.waited)
    }

    /// Ask the token endpoint once.
    pub fn poll_once(&mut self) -> Result<PollStep, OidcError> {
        let mut form = vec![
            ("grant_type", DEVICE_CODE_GRANT),
            ("device_code", self.device_code.as_str()),
            ("client_id", self.client_id.as_str()),
        ];
        if let Some(verifier) = &self.code_verifier {
            form.push(("code_verifier", verifier.as_str()));
        }
        let response = self.http.post_form(&self.token_endpoint, &form)?;
        if response.is_success() {
            let tokens: TokenSet =
                serde_json::from_slice(&response.body).map_err(|e| OidcError::Json {
                    url: self.token_endpoint.clone(),
                    message: format!("token response without an id_token: {e}"),
                })?;
            return Ok(PollStep::Done(PollOutcome::Approved(tokens)));
        }
        let Ok(body) = serde_json::from_slice::<OAuthErrorBody>(&response.body) else {
            return Err(OidcError::Status {
                url: self.token_endpoint.clone(),
                status: response.status,
            });
        };
        Ok(match body.error.as_str() {
            "authorization_pending" => PollStep::Pending,
            "slow_down" => {
                self.interval += Duration::from_secs(SLOW_DOWN_STEP);
                PollStep::SlowDown
            }
            "access_denied" => PollStep::Done(PollOutcome::Denied),
            "expired_token" => PollStep::Done(PollOutcome::Expired),
            _ => return Err(body.into_error()),
        })
    }

    /// Poll until approved, denied, expired or cancelled.
    ///
    /// `wait` sleeps for the given interval and returns `false` to cancel
    /// (the greeter's Cancel button, Ctrl+C in the probe).
    pub fn poll(
        &mut self,
        wait: &mut dyn FnMut(Duration) -> bool,
    ) -> Result<PollOutcome, OidcError> {
        loop {
            if self.elapsed() >= self.limit {
                return Ok(PollOutcome::Expired);
            }
            let pause = self.interval.min(self.remaining());
            if !wait(pause) {
                return Ok(PollOutcome::Cancelled);
            }
            self.waited += pause;
            if let PollStep::Done(outcome) = self.poll_once()? {
                return Ok(outcome);
            }
        }
    }
}

fn authorize(
    http: &dyn HttpClient,
    endpoint: &str,
    client_id: &str,
    scope: &str,
    verifier: Option<&str>,
) -> Result<HttpResponse, OidcError> {
    let challenge = verifier.map(code_challenge);
    let mut form = vec![("client_id", client_id), ("scope", scope)];
    if let Some(challenge) = &challenge {
        form.push(("code_challenge", challenge.as_str()));
        form.push(("code_challenge_method", "S256"));
    }
    http.post_form(endpoint, &form)
}

pub(crate) fn error_from_response(url: &str, response: &HttpResponse) -> OidcError {
    match serde_json::from_slice::<OAuthErrorBody>(&response.body) {
        Ok(body) => body.into_error(),
        Err(_) => OidcError::Status {
            url: url.to_string(),
            status: response.status,
        },
    }
}

/// 32 random bytes, base64url: a 43-character verifier (RFC 7636 §4.1).
pub(crate) fn new_code_verifier() -> Result<Zeroizing<String>, OidcError> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::fill(bytes.as_mut()).map_err(|e| OidcError::Random(e.to_string()))?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(bytes.as_ref())))
}

pub(crate) fn code_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// URL-safe random token for OAuth `state` and OIDC `nonce`.
pub(crate) fn new_random_token() -> Result<String, OidcError> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| OidcError::Random(e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{DEVICE, FakeHttp, TOKEN, metadata};

    const AUTHORIZE: &str = r#"{"device_code":"dc-123","user_code":"ABCD-EFGH",
        "verification_uri":"https://example.okta.com/activate",
        "verification_uri_complete":"https://example.okta.com/activate?user_code=ABCDEFGH",
        "expires_in":600,"interval":5}"#;

    fn err(code: &str) -> String {
        format!(r#"{{"error":"{code}","error_description":"x"}}"#)
    }

    fn scopes() -> Vec<String> {
        vec!["openid".into(), "email".into()]
    }

    fn start(http: &FakeHttp) -> DeviceFlow<'_> {
        http.push(DEVICE, 200, AUTHORIZE);
        DeviceFlow::start(
            http,
            &metadata(),
            "client-1",
            &scopes(),
            PkceMode::Auto,
            Duration::from_secs(300),
        )
        .unwrap()
    }

    #[test]
    fn rfc7636_challenge_vector() {
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    fn start_with(http: &FakeHttp, pkce: PkceMode) -> Result<DeviceFlow<'_>, OidcError> {
        DeviceFlow::start(
            http,
            &metadata(),
            "client-1",
            &scopes(),
            pkce,
            Duration::from_secs(300),
        )
    }

    #[test]
    fn auto_omits_pkce_even_when_advertised() {
        let http = FakeHttp::default();
        let flow = start(&http);
        assert!(metadata().supports_pkce_s256());
        assert!(!flow.uses_pkce());
        let forms = http.forms.borrow();
        assert!(
            !forms[0]
                .1
                .iter()
                .any(|(k, _)| k.starts_with("code_challenge"))
        );
    }

    #[test]
    fn always_sends_pkce() {
        let http = FakeHttp::default();
        http.push(DEVICE, 200, AUTHORIZE);
        let flow = start_with(&http, PkceMode::Always).unwrap();
        assert!(flow.uses_pkce());
        assert_eq!(flow.authorization().user_code, "ABCD-EFGH");
        assert_eq!(
            flow.authorization().open_url(),
            "https://example.okta.com/activate?user_code=ABCDEFGH"
        );
        let forms = http.forms.borrow();
        let (_, form) = &forms[0];
        assert!(
            form.iter()
                .any(|(k, v)| k == "code_challenge_method" && v == "S256")
        );
        assert!(
            form.iter()
                .any(|(k, v)| k == "scope" && v == "openid email")
        );
    }

    #[test]
    fn authorize_error_is_reported() {
        let http = FakeHttp::default();
        http.push(DEVICE, 400, err("invalid_request"));
        let result = start_with(&http, PkceMode::Always);
        assert!(matches!(result, Err(OidcError::Provider { .. })));
    }

    #[test]
    fn rejects_insecure_verification_uri() {
        let http = FakeHttp::default();
        http.push(
            DEVICE,
            200,
            AUTHORIZE.replace("https://example.okta.com/activate\"", "http://evil/\""),
        );
        let result = DeviceFlow::start(
            &http,
            &metadata(),
            "c",
            &scopes(),
            PkceMode::Never,
            Duration::from_secs(300),
        );
        assert!(matches!(result, Err(OidcError::UntrustedUrl { .. })));
    }

    #[test]
    fn pending_slow_down_then_approved() {
        let http = FakeHttp::default();
        let mut flow = start(&http);
        http.push(TOKEN, 400, err("authorization_pending"));
        http.push(TOKEN, 400, err("slow_down"));
        http.push(
            TOKEN,
            200,
            r#"{"id_token":"a.b.c","access_token":"at","expires_in":900}"#,
        );
        let mut waits = Vec::new();
        let outcome = flow
            .poll(&mut |d| {
                waits.push(d.as_secs());
                true
            })
            .unwrap();
        assert!(matches!(outcome, PollOutcome::Approved(ref t) if t.id_token.as_str() == "a.b.c"));
        assert_eq!(waits, vec![5, 5, 10]);
        let forms = http.forms.borrow();
        let (_, poll) = &forms[1];
        assert!(
            poll.iter()
                .any(|(k, v)| k == "grant_type" && v == DEVICE_CODE_GRANT)
        );
        assert!(!poll.iter().any(|(k, _)| k == "code_verifier"));
    }

    #[test]
    fn always_sends_verifier_and_fails_closed() {
        let http = FakeHttp::default();
        http.push(DEVICE, 200, AUTHORIZE);
        let mut flow = start_with(&http, PkceMode::Always).unwrap();
        http.push(TOKEN, 400, err("invalid_request"));
        assert!(matches!(
            flow.poll(&mut |_| true),
            Err(OidcError::Provider { .. })
        ));
        let forms = http.forms.borrow();
        assert!(forms[1].1.iter().any(|(k, _)| k == "code_verifier"));
    }

    #[test]
    fn denied_and_expired() {
        for (code, expect_denied) in [("access_denied", true), ("expired_token", false)] {
            let http = FakeHttp::default();
            let mut flow = start(&http);
            http.push(TOKEN, 400, err(code));
            let outcome = flow.poll(&mut |_| true).unwrap();
            if expect_denied {
                assert!(matches!(outcome, PollOutcome::Denied));
            } else {
                assert!(matches!(outcome, PollOutcome::Expired));
            }
        }
    }

    #[test]
    fn unknown_error_is_reported() {
        let http = FakeHttp::default();
        let mut flow = start(&http);
        http.push(TOKEN, 400, err("invalid_client"));
        assert!(matches!(
            flow.poll(&mut |_| true),
            Err(OidcError::Provider { code, .. }) if code == "invalid_client"
        ));
    }

    #[test]
    fn max_poll_caps_waiting() {
        let http = FakeHttp::default();
        http.push(DEVICE, 200, AUTHORIZE);
        let mut flow = DeviceFlow::start(
            &http,
            &metadata(),
            "c",
            &scopes(),
            PkceMode::Never,
            Duration::from_secs(12),
        )
        .unwrap();
        for _ in 0..3 {
            http.push(TOKEN, 400, err("authorization_pending"));
        }
        let mut waits = Vec::new();
        let outcome = flow
            .poll(&mut |d| {
                waits.push(d.as_secs());
                true
            })
            .unwrap();
        assert!(matches!(outcome, PollOutcome::Expired));
        assert_eq!(waits, vec![5, 5, 2]);
    }

    #[test]
    fn cancel_stops_polling() {
        let http = FakeHttp::default();
        let mut flow = start(&http);
        assert!(matches!(
            flow.poll(&mut |_| false).unwrap(),
            PollOutcome::Cancelled
        ));
        assert_eq!(http.forms.borrow().len(), 1);
    }

    #[test]
    fn debug_never_shows_tokens() {
        let tokens: TokenSet = serde_json::from_str(
            r#"{"id_token":"secret-id","access_token":"secret-at","refresh_token":"secret-rt"}"#,
        )
        .unwrap();
        let text = format!("{tokens:?}");
        assert!(!text.contains("secret"));
        let http = FakeHttp::default();
        let flow = start(&http);
        assert!(!format!("{flow:?}").contains("dc-123"));
    }
}
