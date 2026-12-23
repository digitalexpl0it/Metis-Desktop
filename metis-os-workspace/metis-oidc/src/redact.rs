//! Redaction for fixtures and logs: real IdP responses become test data
//! without tokens, device codes, tenant names or personal details.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value};

pub const REDACTED: &str = "<redacted>";
const SECRET_FIELDS: [&str; 5] = [
    "access_token",
    "refresh_token",
    "id_token",
    "device_code",
    "code_verifier",
];
const PERSONAL_FIELDS: [&str; 7] = [
    "email",
    "preferred_username",
    "name",
    "given_name",
    "family_name",
    "upn",
    "unique_name",
];

/// Replaces tenant-specific strings (host, client id) everywhere.
pub struct Scrubber {
    replacements: Vec<(String, String)>,
}

impl Scrubber {
    pub fn new(tenant_host: &str, client_id: &str) -> Self {
        let mut replacements = vec![(tenant_host.to_string(), "example.okta.com".to_string())];
        if !client_id.is_empty() {
            replacements.push((client_id.to_string(), "example-client-id".to_string()));
        }
        Self { replacements }
    }

    pub fn text(&self, input: &str) -> String {
        self.replacements
            .iter()
            .fold(input.to_string(), |acc, (from, to)| acc.replace(from, to))
    }

    /// Redact secrets and personal data in a JSON response, then scrub.
    pub fn json(&self, value: &Value) -> Value {
        let mut value = value.clone();
        redact_value(&mut value);
        scrub_value(&mut value, self);
        value
    }
}

fn redact_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                if SECRET_FIELDS.contains(&key.as_str()) {
                    *v = Value::String(REDACTED.into());
                } else if key == "user_code" {
                    *v = Value::String("ABCD-EFGH".into());
                } else if key == "verification_uri_complete" {
                    if let Some(s) = v.as_str() {
                        let base = s.split('?').next().unwrap_or(s);
                        *v = Value::String(format!("{base}?user_code=ABCDEFGH"));
                    }
                } else if PERSONAL_FIELDS.contains(&key.as_str()) {
                    if let Some(s) = v.as_str() {
                        *v = Value::String(mask_personal(s));
                    }
                } else {
                    redact_value(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_value),
        _ => {}
    }
}

fn scrub_value(value: &mut Value, scrubber: &Scrubber) {
    match value {
        Value::String(s) => *s = scrubber.text(s),
        Value::Object(map) => map.values_mut().for_each(|v| scrub_value(v, scrubber)),
        Value::Array(items) => items.iter_mut().for_each(|v| scrub_value(v, scrubber)),
        _ => {}
    }
}

/// `jane.doe@acme.com` → `j***@example.com`; other values → `J***`.
pub fn mask_personal(value: &str) -> String {
    let first: String = value.chars().take(1).collect();
    if value.contains('@') {
        format!("{first}***@example.com")
    } else {
        format!("{first}***")
    }
}

/// Decoded, redacted claims of a JWT (no signature, so it cannot be replayed).
pub fn redacted_jwt_claims(token: &str, scrubber: &Scrubber) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: Map<String, Value> = serde_json::from_slice(&bytes).ok()?;
    let mut value = Value::Object(claims);
    if let Some(map) = value.as_object_mut() {
        for id_field in ["sub", "uid", "jti", "idp", "at_hash", "sid"] {
            if map.contains_key(id_field) {
                map.insert(id_field.into(), Value::String(REDACTED.into()));
            }
        }
    }
    Some(scrubber.json(&value))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn token_response_has_no_secrets() {
        let s = Scrubber::new("integrator-1.okta.com", "0oa1abc");
        let raw = json!({
            "access_token": "eyJ.secret.at", "refresh_token": "rt-secret",
            "id_token": "eyJ.secret.id", "scope": "openid", "expires_in": 900,
        });
        let out = s.json(&raw).to_string();
        assert!(!out.contains("secret"));
        assert!(out.contains(REDACTED));
        assert!(out.contains("900"));
    }

    #[test]
    fn authorize_response_is_scrubbed() {
        let s = Scrubber::new("integrator-1.okta.com", "0oa1abc");
        let raw = json!({
            "device_code": "7e71-real", "user_code": "MDGQNVQV",
            "verification_uri": "https://integrator-1.okta.com/activate",
            "verification_uri_complete": "https://integrator-1.okta.com/activate?user_code=MDGQNVQV",
            "expires_in": 600, "interval": 5,
        });
        let out = s.json(&raw).to_string();
        for leaked in ["7e71", "MDGQNVQV", "integrator-1"] {
            assert!(!out.contains(leaked), "{leaked} in {out}");
        }
    }

    #[test]
    fn claims_are_masked() {
        let s = Scrubber::new("integrator-1.okta.com", "0oa1abc");
        let claims = json!({
            "sub": "00u1real", "email": "dr@digitalexpl0it.com", "name": "Derrick Rose",
            "iss": "https://integrator-1.okta.com/oauth2/default", "aud": "0oa1abc",
            "amr": ["pwd", "mfa"],
        });
        let token = format!(
            "e30.{}.sig",
            URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes())
        );
        let out = redacted_jwt_claims(&token, &s).unwrap().to_string();
        for leaked in [
            "00u1real",
            "digitalexpl0it",
            "Derrick",
            "integrator-1",
            "0oa1abc",
        ] {
            assert!(!out.contains(leaked), "{leaked} in {out}");
        }
        assert!(out.contains("mfa"));
    }
}
