//! OAuth 2.0 authorization-code grant with PKCE (S256), for the greeter
//! web view. The PAM module keeps the verifier, `state` and `nonce`; the
//! greeter only returns the redirect. A stolen code cannot be redeemed
//! without the verifier.

use zeroize::Zeroizing;

use crate::device::{TokenSet, code_challenge, new_code_verifier, new_random_token};
use crate::discovery::ProviderMetadata;
use crate::http::HttpClient;
use crate::{OidcError, now_unix};

/// Redirect the greeter intercepts. Register this exact URI on the Okta app.
pub const GREETER_REDIRECT_URI: &str = "com.metis.greeter:/callback";

/// One greeter sign-in: authorize URL plus the secrets PAM keeps.
pub struct AuthCode {
    pub authorize_url: String,
    pub redirect_uri: String,
    pub state: String,
    pub nonce: String,
    verifier: Zeroizing<String>,
    started_unix: u64,
    token_endpoint: String,
    client_id: String,
}

impl AuthCode {
    pub fn start(
        metadata: &ProviderMetadata,
        client_id: &str,
        scopes: &[String],
        login_hint: Option<&str>,
        fresh: bool,
    ) -> Result<Self, OidcError> {
        let endpoint = metadata.authorize_endpoint()?;
        let verifier = new_code_verifier()?;
        let state = new_random_token()?;
        let nonce = new_random_token()?;
        let challenge = code_challenge(verifier.as_str());
        let mut url = format!(
            "{endpoint}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&nonce={}&code_challenge={}&code_challenge_method=S256",
            enc(client_id),
            enc(GREETER_REDIRECT_URI),
            enc(&scopes.join(" ")),
            enc(&state),
            enc(&nonce),
            enc(&challenge),
        );
        if let Some(hint) = login_hint.filter(|h| usable_hint(h)) {
            url.push_str("&login_hint=");
            url.push_str(&enc(hint));
        }
        if fresh {
            url.push_str("&prompt=login");
        }
        Ok(Self {
            authorize_url: url,
            redirect_uri: GREETER_REDIRECT_URI.to_string(),
            state,
            nonce,
            verifier,
            started_unix: now_unix(),
            token_endpoint: metadata.token_endpoint.clone(),
            client_id: client_id.to_string(),
        })
    }

    pub fn started_unix(&self) -> u64 {
        self.started_unix
    }

    /// Exchange the greeter's redirect for tokens. `state` must match.
    pub fn redeem(
        &self,
        http: &dyn HttpClient,
        code: &str,
        state: &str,
    ) -> Result<TokenSet, OidcError> {
        if state != self.state {
            return Err(OidcError::Token("state does not match this sign-in".into()));
        }
        if code.is_empty() || code.len() > 2048 || code.chars().any(char::is_control) {
            return Err(OidcError::Token("authorization code is missing".into()));
        }
        let response = http.post_form(
            &self.token_endpoint,
            &[
                ("grant_type", "authorization_code"),
                ("client_id", self.client_id.as_str()),
                ("code", code),
                ("redirect_uri", self.redirect_uri.as_str()),
                ("code_verifier", self.verifier.as_str()),
            ],
        )?;
        if !response.is_success() {
            return Err(crate::device::error_from_response(
                &self.token_endpoint,
                &response,
            ));
        }
        serde_json::from_slice(&response.body).map_err(|e| OidcError::Json {
            url: self.token_endpoint.clone(),
            message: format!("token response without an id_token: {e}"),
        })
    }
}

fn usable_hint(hint: &str) -> bool {
    !hint.is_empty()
        && hint.len() <= 254
        && !hint.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn enc(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Parse `code` / `state` / `error` from the greeter redirect URI.
pub fn parse_redirect(uri: &str, redirect_uri: &str) -> Result<Redirect, OidcError> {
    let Some(query) = uri
        .strip_prefix(redirect_uri)
        .and_then(|rest| rest.strip_prefix('?').or_else(|| rest.strip_prefix("/?")))
        .or_else(|| {
            uri.split_once('?')
                .filter(|(base, _)| {
                    base.trim_end_matches('/') == redirect_uri.trim_end_matches('/')
                })
                .map(|(_, q)| q)
        })
    else {
        return Err(OidcError::Token("redirect is not this sign-in".into()));
    };
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = decode(value);
        match key {
            "code" => code = Some(value),
            "state" => state = Some(value),
            "error" => error = Some(value),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Ok(Redirect::Denied(error));
    }
    match (code, state) {
        (Some(code), Some(state)) if !code.is_empty() && !state.is_empty() => {
            Ok(Redirect::Code { code, state })
        }
        _ => Err(OidcError::Token(
            "redirect is missing the authorization code".into(),
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redirect {
    Code { code: String, state: String },
    Denied(String),
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (from_hex(bytes[i + 1]), from_hex(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn from_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{CLIENT_ID, FakeHttp, metadata};

    #[test]
    fn authorize_url_carries_pkce_hint_and_fresh_login() {
        let flow = AuthCode::start(
            &metadata(),
            CLIENT_ID,
            &["openid".into(), "email".into()],
            Some("jane@example.com"),
            true,
        )
        .unwrap();
        assert!(flow.authorize_url.starts_with(crate::testing::AUTHORIZE));
        assert!(flow.authorize_url.contains("code_challenge_method=S256"));
        assert!(flow.authorize_url.contains("login_hint=jane%40example.com"));
        assert!(flow.authorize_url.contains("prompt=login"));
        assert!(
            flow.authorize_url
                .contains(&format!("state={}", flow.state))
        );
        assert!(!flow.authorize_url.contains(flow.verifier.as_str()));
    }

    #[test]
    fn redeem_rejects_wrong_state() {
        let flow =
            AuthCode::start(&metadata(), CLIENT_ID, &["openid".into()], None, false).unwrap();
        let http = FakeHttp::default();
        let err = flow.redeem(&http, "abc", "other").unwrap_err();
        assert!(matches!(err, OidcError::Token(_)));
    }

    #[test]
    fn parse_redirect_reads_code_and_state() {
        let uri = format!("{GREETER_REDIRECT_URI}?code=a%2Fb&state=xyz");
        assert_eq!(
            parse_redirect(&uri, GREETER_REDIRECT_URI).unwrap(),
            Redirect::Code {
                code: "a/b".into(),
                state: "xyz".into(),
            }
        );
    }
}
