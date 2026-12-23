//! ID token verification against the provider's JWKS.
//!
//! The device flow has no `nonce`, so a token is tied to this sign-in by
//! the device code / PKCE verifier we hold, plus `auth_time`: the user must
//! have authenticated at the IdP after we requested the device code.

use jsonwebtoken::jwk::{Jwk, JwkSet, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::OidcError;
use crate::discovery::ProviderMetadata;
use crate::http::HttpClient;

/// Asymmetric algorithms only: never `none` or HMAC (an HS256 token "signed"
/// with the public key is the classic JWT confusion attack).
const ALLOWED_ALGS: [Algorithm; 6] = [
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::ES256,
    Algorithm::ES384,
];

pub const DEFAULT_LEEWAY_SECS: u64 = 60;
/// Tokens are minted when the poll succeeds; anything older is a replay.
pub const DEFAULT_MAX_TOKEN_AGE_SECS: u64 = 600;

#[derive(Debug, Clone)]
pub struct VerifyPolicy {
    pub issuer: String,
    pub client_id: String,
    pub leeway: u64,
    pub max_token_age: u64,
    /// `amr` must contain `mfa`.
    pub require_mfa: bool,
    /// Reject tokens whose `auth_time` predates this Unix time (normally
    /// [`crate::device::DeviceFlow::started_unix`]): the IdP reused an
    /// older browser session instead of authenticating for this sign-in.
    pub not_authenticated_before: Option<u64>,
}

impl VerifyPolicy {
    pub fn new(issuer: &str, client_id: &str) -> Self {
        Self {
            issuer: issuer.to_string(),
            client_id: client_id.to_string(),
            leeway: DEFAULT_LEEWAY_SECS,
            max_token_age: DEFAULT_MAX_TOKEN_AGE_SECS,
            require_mfa: false,
            not_authenticated_before: None,
        }
    }
}

/// Claims Metis relies on, after signature and policy checks.
#[derive(Debug, Clone, Serialize)]
pub struct VerifiedIdentity {
    pub sub: String,
    pub email: Option<String>,
    pub email_verified: Option<bool>,
    pub preferred_username: Option<String>,
    pub name: Option<String>,
    pub amr: Vec<String>,
    pub auth_time: Option<u64>,
    pub iat: u64,
    pub exp: u64,
    pub alg: String,
    pub kid: Option<String>,
    /// All claims, for `claim_field` lookups.
    #[serde(skip)]
    pub claims: Map<String, Value>,
}

impl VerifiedIdentity {
    /// String value of a claim (`email`, `preferred_username`, `upn`, ...).
    pub fn claim_str(&self, field: &str) -> Option<&str> {
        self.claims.get(field).and_then(Value::as_str)
    }

    /// Best human-readable account name for messages.
    pub fn display_name(&self) -> &str {
        self.preferred_username
            .as_deref()
            .or(self.email.as_deref())
            .unwrap_or(&self.sub)
    }
}

/// JWKS fetched lazily and refreshed at most once per verification when the
/// token names an unknown `kid` (key rotation).
#[derive(Debug, Default)]
pub struct JwksCache {
    keys: Option<JwkSet>,
}

impl JwksCache {
    pub fn with_keys(keys: JwkSet) -> Self {
        Self { keys: Some(keys) }
    }

    fn fetch(&mut self, http: &dyn HttpClient, jwks_uri: &str) -> Result<&JwkSet, OidcError> {
        let response = http.get(jwks_uri)?;
        if !response.is_success() {
            return Err(OidcError::Status {
                url: jwks_uri.to_string(),
                status: response.status,
            });
        }
        let set: JwkSet = serde_json::from_slice(&response.body).map_err(|e| OidcError::Json {
            url: jwks_uri.to_string(),
            message: e.to_string(),
        })?;
        Ok(self.keys.insert(set))
    }

    fn key_for(
        &mut self,
        http: &dyn HttpClient,
        jwks_uri: &str,
        kid: Option<&str>,
    ) -> Result<Jwk, OidcError> {
        let mut refreshed = false;
        loop {
            let set = match &self.keys {
                Some(set) => set,
                None => {
                    refreshed = true;
                    self.fetch(http, jwks_uri)?
                }
            };
            let found = match kid {
                Some(kid) => set.find(kid),
                None if set.keys.len() == 1 => set.keys.first(),
                None => None,
            };
            if let Some(jwk) = found {
                return Ok(jwk.clone());
            }
            if refreshed {
                return Err(OidcError::Token(format!(
                    "no signing key {} in the provider's JWKS",
                    kid.unwrap_or("(no kid)")
                )));
            }
            self.keys = None;
        }
    }
}

fn reject(reason: impl Into<String>) -> OidcError {
    OidcError::Token(reason.into())
}

pub fn verify_id_token(
    http: &dyn HttpClient,
    metadata: &ProviderMetadata,
    jwks: &mut JwksCache,
    policy: &VerifyPolicy,
    id_token: &str,
    now: u64,
) -> Result<VerifiedIdentity, OidcError> {
    let header = jsonwebtoken::decode_header(id_token)
        .map_err(|e| reject(format!("malformed token header: {e}")))?;
    if !ALLOWED_ALGS.contains(&header.alg) {
        return Err(reject(format!(
            "signing algorithm {:?} is not allowed",
            header.alg
        )));
    }

    let jwk = jwks.key_for(http, &metadata.jwks_uri, header.kid.as_deref())?;
    if matches!(jwk.common.public_key_use, Some(PublicKeyUse::Encryption)) {
        return Err(reject("JWKS key is an encryption key"));
    }
    if let Some(key_alg) = jwk.common.key_algorithm
        && Algorithm::try_from(key_alg).ok() != Some(header.alg)
    {
        return Err(reject("token algorithm does not match the JWKS key"));
    }
    let key = DecodingKey::from_jwk(&jwk).map_err(|e| reject(format!("unusable JWKS key: {e}")))?;

    let mut validation = Validation::new(header.alg);
    validation.leeway = policy.leeway;
    validation.validate_nbf = true;
    validation.set_issuer(&[policy.issuer.as_str()]);
    validation.set_audience(&[policy.client_id.as_str()]);
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    let data = jsonwebtoken::decode::<Map<String, Value>>(id_token, &key, &validation)
        .map_err(|e| reject(e.to_string()))?;
    let claims = data.claims;

    let num = |name: &str| claims.get(name).and_then(Value::as_u64);
    let text = |name: &str| claims.get(name).and_then(Value::as_str).map(str::to_string);

    let iat = num("iat").ok_or_else(|| reject("missing iat"))?;
    let exp = num("exp").ok_or_else(|| reject("missing exp"))?;
    if iat > now + policy.leeway {
        return Err(reject("issued in the future (check the system clock)"));
    }
    if now.saturating_sub(iat) > policy.max_token_age + policy.leeway {
        return Err(reject("token is too old"));
    }

    let audiences = match claims.get("aud") {
        Some(Value::Array(items)) => items.len(),
        _ => 1,
    };
    match text("azp") {
        Some(azp) if azp != policy.client_id => {
            return Err(reject("token was issued to a different client (azp)"));
        }
        None if audiences > 1 => {
            return Err(reject("multi-audience token without azp"));
        }
        _ => {}
    }

    let auth_time = num("auth_time");
    if let Some(started) = policy.not_authenticated_before {
        let auth_time = auth_time.ok_or_else(|| reject("missing auth_time"))?;
        if auth_time + policy.leeway < started {
            return Err(reject(
                "the identity provider reused an earlier sign-in; require \
                 re-authentication on every sign-in in its app policy",
            ));
        }
    }

    let amr: Vec<String> = claims
        .get("amr")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if policy.require_mfa && !amr.iter().any(|m| m == "mfa") {
        return Err(reject("multi-factor authentication was not performed"));
    }

    Ok(VerifiedIdentity {
        sub: text("sub").ok_or_else(|| reject("missing sub"))?,
        email: text("email"),
        email_verified: claims.get("email_verified").and_then(Value::as_bool),
        preferred_username: text("preferred_username"),
        name: text("name"),
        amr,
        auth_time,
        iat,
        exp,
        alg: format!("{:?}", header.alg),
        kid: header.kid,
        claims,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::signature::{self, KeyPair, RsaKeyPair};
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use serde_json::json;

    use super::*;
    use crate::discovery::tests::{ISSUER, JWKS, metadata};
    use crate::http::fake::FakeHttp;

    const CLIENT: &str = "client-1";
    const KID: &str = "test-key-1";

    /// Generated per test run; no private key is committed to the repo.
    fn key() -> &'static RsaKeyPair {
        static KEY: OnceLock<RsaKeyPair> = OnceLock::new();
        KEY.get_or_init(|| RsaKeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).unwrap())
    }

    fn b64(bytes: &[u8]) -> String {
        URL_SAFE_NO_PAD.encode(bytes)
    }

    fn jwks_json(kid: &str) -> String {
        let public = key().public_key();
        json!({"keys": [{
            "kty": "RSA", "alg": "RS256", "use": "sig", "kid": kid,
            "n": b64(public.modulus().big_endian_without_leading_zero()),
            "e": b64(public.exponent().big_endian_without_leading_zero()),
        }]})
        .to_string()
    }

    fn sign(header: Value, claims: &Value) -> String {
        let message = format!(
            "{}.{}",
            b64(header.to_string().as_bytes()),
            b64(claims.to_string().as_bytes())
        );
        let mut sig = vec![0; key().public_modulus_len()];
        key()
            .sign(
                &signature::RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                message.as_bytes(),
                &mut sig,
            )
            .unwrap();
        format!("{message}.{}", b64(&sig))
    }

    fn now() -> u64 {
        crate::now_unix()
    }

    fn claims() -> Value {
        let now = now();
        json!({
            "sub": "00u1", "iss": ISSUER, "aud": CLIENT, "iat": now, "exp": now + 3600,
            "auth_time": now - 30, "amr": ["pwd", "otp", "mfa"],
            "email": "jane@example.com", "preferred_username": "jane@example.com",
            "name": "Jane Example",
        })
    }

    fn token(claims: &Value) -> String {
        sign(json!({"alg": "RS256", "kid": KID}), claims)
    }

    fn policy() -> VerifyPolicy {
        let mut p = VerifyPolicy::new(ISSUER, CLIENT);
        p.require_mfa = true;
        p.not_authenticated_before = Some(now() - 60);
        p
    }

    fn verify(policy: &VerifyPolicy, token: &str) -> Result<VerifiedIdentity, OidcError> {
        let http = FakeHttp::default();
        http.push(JWKS, 200, jwks_json(KID));
        verify_id_token(
            &http,
            &metadata(),
            &mut JwksCache::default(),
            policy,
            token,
            now(),
        )
    }

    fn with(mut claims: Value, key: &str, value: Value) -> Value {
        claims[key] = value;
        claims
    }

    #[test]
    fn valid_token_verifies() {
        let id = verify(&policy(), &token(&claims())).unwrap();
        assert_eq!(id.sub, "00u1");
        assert_eq!(id.display_name(), "jane@example.com");
        assert_eq!(id.claim_str("email"), Some("jane@example.com"));
        assert!(id.amr.contains(&"mfa".to_string()));
    }

    #[test]
    fn rejects_wrong_issuer_audience_and_azp() {
        let bad = [
            with(claims(), "iss", json!("https://evil.example.com")),
            with(claims(), "aud", json!("other-client")),
            with(claims(), "azp", json!("other-client")),
            with(claims(), "aud", json!([CLIENT, "other"])),
        ];
        for c in bad {
            assert!(verify(&policy(), &token(&c)).is_err(), "{c}");
        }
        let multi = with(
            with(claims(), "aud", json!([CLIENT, "other"])),
            "azp",
            json!(CLIENT),
        );
        assert!(verify(&policy(), &token(&multi)).is_ok());
    }

    #[test]
    fn rejects_bad_times() {
        let n = now();
        let bad = [
            with(claims(), "exp", json!(n - 3600)),
            with(claims(), "iat", json!(n + 3600)),
            with(claims(), "iat", json!(n - 7200)),
            with(claims(), "auth_time", json!(n - 7200)),
            with(claims(), "nbf", json!(n + 3600)),
        ];
        for c in bad {
            assert!(verify(&policy(), &token(&c)).is_err(), "{c}");
        }
    }

    #[test]
    fn stale_session_only_rejected_when_bound() {
        let c = with(claims(), "auth_time", json!(now() - 7200));
        let mut p = policy();
        p.not_authenticated_before = None;
        assert!(verify(&p, &token(&c)).is_ok());
    }

    #[test]
    fn mfa_requirement() {
        let c = with(claims(), "amr", json!(["pwd"]));
        let err = verify(&policy(), &token(&c)).unwrap_err();
        assert!(err.to_string().contains("multi-factor"));
        let mut p = policy();
        p.require_mfa = false;
        assert!(verify(&p, &token(&c)).is_ok());
    }

    #[test]
    fn rejects_tampered_signature() {
        let good = token(&claims());
        let forged_claims = b64(with(claims(), "sub", json!("admin")).to_string().as_bytes());
        let mut parts: Vec<&str> = good.split('.').collect();
        parts[1] = &forged_claims;
        assert!(verify(&policy(), &parts.join(".")).is_err());
    }

    #[test]
    fn rejects_none_and_hmac() {
        let body = b64(claims().to_string().as_bytes());
        let none = format!("{}.{body}.", b64(br#"{"alg":"none"}"#));
        assert!(verify(&policy(), &none).is_err());
        let hs = format!(
            "{}.{body}.c2ln",
            b64(br#"{"alg":"HS256","kid":"test-key-1"}"#)
        );
        let err = verify(&policy(), &hs).unwrap_err();
        assert!(err.to_string().contains("not allowed"), "{err}");
    }

    #[test]
    fn unknown_kid_refetches_once() {
        let http = FakeHttp::default();
        http.push(JWKS, 200, jwks_json("rotated-key"));
        let mut cache = JwksCache::default();
        let t = sign(json!({"alg": "RS256", "kid": "rotated-key"}), &claims());
        verify_id_token(&http, &metadata(), &mut cache, &policy(), &t, now()).unwrap();
        assert_eq!(http.gets.borrow().len(), 1);

        let stale: JwkSet = serde_json::from_str(&jwks_json("old-key")).unwrap();
        let mut cache = JwksCache::with_keys(stale);
        http.push(JWKS, 200, jwks_json("rotated-key"));
        verify_id_token(&http, &metadata(), &mut cache, &policy(), &t, now()).unwrap();
        assert_eq!(http.gets.borrow().len(), 2);

        let missing = sign(json!({"alg": "RS256", "kid": "nope"}), &claims());
        http.push(JWKS, 200, jwks_json("rotated-key"));
        let err = verify_id_token(&http, &metadata(), &mut cache, &policy(), &missing, now())
            .unwrap_err();
        assert!(err.to_string().contains("no signing key"));
        assert_eq!(http.gets.borrow().len(), 3);
    }
}
