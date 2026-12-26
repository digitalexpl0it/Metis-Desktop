//! Test doubles for code built on this crate (enabled by the `test-util`
//! feature, and always in this crate's own tests): a scripted HTTP transport
//! and a fake identity provider that signs ID tokens with a key generated per
//! process, so no private key is ever committed.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::OnceLock;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{self, KeyPair, RsaKeyPair};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::OidcError;
use crate::discovery::{DEVICE_CODE_GRANT, ProviderMetadata};
use crate::http::{HttpClient, HttpResponse};

pub const ISSUER: &str = "https://example.okta.com/oauth2/default";
pub const AUTHORIZE: &str = "https://example.okta.com/oauth2/default/v1/authorize";
pub const DEVICE: &str = "https://example.okta.com/oauth2/default/v1/device/authorize";
pub const TOKEN: &str = "https://example.okta.com/oauth2/default/v1/token";
pub const JWKS: &str = "https://example.okta.com/oauth2/default/v1/keys";
pub const DISCOVERY: &str =
    "https://example.okta.com/oauth2/default/.well-known/openid-configuration";
pub const CLIENT_ID: &str = "client-1";
pub const KID: &str = "test-key-1";

pub type Form = Vec<(String, String)>;

/// Scripted transport: each URL answers with its queued responses in order.
pub struct FakeHttp {
    routes: RefCell<HashMap<String, VecDeque<(u16, String)>>>,
    pub forms: RefCell<Vec<(String, Form)>>,
    pub gets: RefCell<Vec<String>>,
    /// Shared with the fake greeter so the token can carry the authorize nonce.
    pub browser_nonce: Rc<RefCell<Option<String>>>,
    late_claims: RefCell<Option<Value>>,
}

impl Default for FakeHttp {
    fn default() -> Self {
        Self {
            routes: RefCell::new(HashMap::new()),
            forms: RefCell::new(Vec::new()),
            gets: RefCell::new(Vec::new()),
            browser_nonce: Rc::new(RefCell::new(None)),
            late_claims: RefCell::new(None),
        }
    }
}

impl FakeHttp {
    pub fn push(&self, url: &str, status: u16, body: impl Into<String>) {
        self.routes
            .borrow_mut()
            .entry(url.to_string())
            .or_default()
            .push_back((status, body.into()));
    }

    /// Sign these claims when the authorization-code token request arrives.
    pub fn push_browser_token(&self, claims: Value) {
        *self.late_claims.borrow_mut() = Some(claims);
    }

    fn late_token(&self) -> Option<(u16, String)> {
        let mut claims = self.late_claims.borrow_mut().take()?;
        if let Some(nonce) = self.browser_nonce.borrow().clone() {
            claims["nonce"] = json!(nonce);
        }
        let body = json!({
            "id_token": id_token(&claims),
            "access_token": "at-secret",
            "token_type": "Bearer",
        })
        .to_string();
        Some((200, body))
    }

    /// Requests made so far (GET and POST).
    pub fn request_count(&self) -> usize {
        self.gets.borrow().len() + self.forms.borrow().len()
    }

    fn next(&self, url: &str) -> Result<HttpResponse, OidcError> {
        let (status, body) = if url == TOKEN {
            if let Some(late) = self.late_token() {
                late
            } else {
                self.pop(url)?
            }
        } else {
            self.pop(url)?
        };
        Ok(HttpResponse {
            status,
            body: Zeroizing::new(body.into_bytes()),
        })
    }

    fn pop(&self, url: &str) -> Result<(u16, String), OidcError> {
        self.routes
            .borrow_mut()
            .get_mut(url)
            .and_then(VecDeque::pop_front)
            .ok_or_else(|| OidcError::Http {
                url: url.to_string(),
                message: "no scripted response".into(),
            })
    }
}

impl HttpClient for FakeHttp {
    fn get(&self, url: &str) -> Result<HttpResponse, OidcError> {
        self.gets.borrow_mut().push(url.to_string());
        self.next(url)
    }

    fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<HttpResponse, OidcError> {
        self.forms.borrow_mut().push((
            url.to_string(),
            form.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        ));
        self.next(url)
    }
}

pub fn metadata_json(issuer: &str, token: &str) -> String {
    json!({
        "issuer": issuer,
        "authorization_endpoint": AUTHORIZE,
        "device_authorization_endpoint": DEVICE,
        "token_endpoint": token,
        "jwks_uri": JWKS,
        "code_challenge_methods_supported": ["S256"],
        "grant_types_supported": ["authorization_code", DEVICE_CODE_GRANT],
    })
    .to_string()
}

pub fn metadata() -> ProviderMetadata {
    serde_json::from_str(&metadata_json(ISSUER, TOKEN)).expect("static metadata is valid")
}

/// Generated per process; no private key is committed to the repo.
fn key() -> &'static RsaKeyPair {
    static KEY: OnceLock<RsaKeyPair> = OnceLock::new();
    KEY.get_or_init(|| {
        RsaKeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).expect("RSA key generation")
    })
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// JWKS document holding the test key under `kid`.
pub fn jwks_json(kid: &str) -> String {
    let public = key().public_key();
    json!({"keys": [{
        "kty": "RSA", "alg": "RS256", "use": "sig", "kid": kid,
        "n": b64(public.modulus().big_endian_without_leading_zero()),
        "e": b64(public.exponent().big_endian_without_leading_zero()),
    }]})
    .to_string()
}

/// RS256-sign arbitrary header and claims with the test key.
pub fn sign(header: &Value, claims: &Value) -> String {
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
        .expect("RSA signing");
    format!("{message}.{}", b64(&sig))
}

/// ID token signed with the test key under [`KID`].
pub fn id_token(claims: &Value) -> String {
    sign(&json!({"alg": "RS256", "kid": KID}), claims)
}

/// Claims of a valid, fresh, MFA-backed sign-in for [`CLIENT_ID`].
pub fn valid_claims(sub: &str, email: &str, auth_time: u64) -> Value {
    let now = crate::now_unix();
    json!({
        "sub": sub, "iss": ISSUER, "aud": CLIENT_ID, "iat": now, "exp": now + 3600,
        "auth_time": auth_time, "amr": ["pwd", "otp", "mfa"],
        "email": email, "preferred_username": email, "name": "Jane Example",
    })
}
