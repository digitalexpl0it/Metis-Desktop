//! Map a verified IdP identity to a local account.
//!
//! Precedence: an explicit link (IdP `sub` → local user, written by a
//! privileged helper after a verified sign-in) beats the admin's claim rule
//! (`claim_field` + `claim_regex` + `allowed_domains`). Typed emails are
//! never trusted on their own.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::jwt::VerifiedIdentity;

const REGEX_SIZE_LIMIT: usize = 64 * 1024;
const MAX_USERNAME_LEN: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MappingRules {
    /// Claim holding the account name (`email`, `preferred_username`, `upn`).
    pub claim_field: String,
    /// Regex applied to the claim; capture group 1 (or the whole match)
    /// becomes the local username. Without it the claim is used verbatim.
    pub claim_regex: Option<String>,
    /// If non-empty, the claim must be `user@<one of these>`.
    pub allowed_domains: Vec<String>,
}

impl Default for MappingRules {
    fn default() -> Self {
        Self {
            claim_field: "email".into(),
            claim_regex: None,
            allowed_domains: Vec::new(),
        }
    }
}

/// One entry of `/var/lib/metis/auth/users.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub idp: String,
    pub sub: String,
    /// Last known IdP email / username, used as `login_hint` at the greeter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

/// `{ "<local user>": { "idp": "okta", "sub": "00u...", "email": "…" } }`.
/// `email` is optional and is only a `login_hint`; the bind is still `sub`.
pub type LinkTable = BTreeMap<String, Link>;

pub fn parse_links(json: &str) -> Result<LinkTable, serde_json::Error> {
    serde_json::from_str(json)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MappedVia {
    Link,
    ClaimRule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MappedUser {
    pub local_user: String,
    pub via: MappedVia,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MappingError {
    #[error("the ID token has no `{0}` claim")]
    MissingClaim(String),
    #[error("{value} is not in an allowed domain")]
    DomainNotAllowed { value: String },
    #[error("{value} does not match the configured claim_regex")]
    NoMatch { value: String },
    #[error("invalid claim_regex: {0}")]
    InvalidRegex(String),
    #[error("{value} does not map to a valid local username; set claim_regex or link the account")]
    InvalidLocalUser { value: String },
    #[error(
        "signed in as {signed_in} (local account {mapped}), but this sign-in was for {expected}"
    )]
    Mismatch {
        signed_in: String,
        mapped: String,
        expected: String,
    },
    #[error("signed in as {signed_in}, which is already linked to {linked}, not {expected}")]
    LinkedElsewhere {
        signed_in: String,
        linked: String,
        expected: String,
    },
}

pub fn map_identity(
    identity: &VerifiedIdentity,
    idp: &str,
    rules: &MappingRules,
    links: &LinkTable,
    expect_user: Option<&str>,
) -> Result<MappedUser, MappingError> {
    let signed_in = identity.display_name().to_string();

    let linked = links
        .iter()
        .find(|(_, link)| link.idp == idp && link.sub == identity.sub)
        .map(|(user, _)| user.clone());
    if let Some(local_user) = linked {
        if let Some(expected) = expect_user
            && expected != local_user
        {
            return Err(MappingError::LinkedElsewhere {
                signed_in,
                linked: local_user,
                expected: expected.to_string(),
            });
        }
        return Ok(MappedUser {
            local_user,
            via: MappedVia::Link,
        });
    }

    let local_user = apply_rules(identity, rules)?;
    // A local account linked to a different IdP identity must not be
    // reachable through the claim rule.
    if links
        .get(&local_user)
        .is_some_and(|link| link.idp == idp && link.sub != identity.sub)
    {
        return Err(MappingError::Mismatch {
            signed_in,
            mapped: local_user.clone(),
            expected: expect_user.unwrap_or(&local_user).to_string(),
        });
    }
    if let Some(expected) = expect_user
        && expected != local_user
    {
        return Err(MappingError::Mismatch {
            signed_in,
            mapped: local_user,
            expected: expected.to_string(),
        });
    }
    Ok(MappedUser {
        local_user,
        via: MappedVia::ClaimRule,
    })
}

fn apply_rules(identity: &VerifiedIdentity, rules: &MappingRules) -> Result<String, MappingError> {
    let value = identity
        .claim_str(&rules.claim_field)
        .ok_or_else(|| MappingError::MissingClaim(rules.claim_field.clone()))?;

    if !rules.allowed_domains.is_empty() {
        let domain = value.rsplit_once('@').map(|(_, d)| d).unwrap_or_default();
        if !rules
            .allowed_domains
            .iter()
            .any(|d| d.eq_ignore_ascii_case(domain))
        {
            return Err(MappingError::DomainNotAllowed {
                value: value.to_string(),
            });
        }
    }

    let candidate = match &rules.claim_regex {
        Some(pattern) => {
            let re = regex::RegexBuilder::new(pattern)
                .size_limit(REGEX_SIZE_LIMIT)
                .build()
                .map_err(|e| MappingError::InvalidRegex(e.to_string()))?;
            let caps = re.captures(value).ok_or_else(|| MappingError::NoMatch {
                value: value.to_string(),
            })?;
            caps.get(1)
                .or_else(|| caps.get(0))
                .map(|m| m.as_str().to_string())
                .unwrap_or_default()
        }
        None => value.to_string(),
    };

    let local = candidate.to_ascii_lowercase();
    if is_valid_username(&local) {
        Ok(local)
    } else {
        Err(MappingError::InvalidLocalUser {
            value: value.to_string(),
        })
    }
}

/// Conservative POSIX-portable username: `[a-z_][a-z0-9_-]*`, max 32.
pub fn is_valid_username(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    name.len() <= MAX_USERNAME_LEN
        && (first.is_ascii_lowercase() || first == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value, json};

    use super::*;

    fn identity(sub: &str, email: &str) -> VerifiedIdentity {
        let claims: Map<String, Value> =
            json!({ "sub": sub, "email": email, "preferred_username": email })
                .as_object()
                .cloned()
                .unwrap();
        VerifiedIdentity {
            sub: sub.into(),
            email: Some(email.into()),
            email_verified: None,
            preferred_username: Some(email.into()),
            name: None,
            amr: vec![],
            auth_time: None,
            iat: 0,
            exp: 0,
            alg: "RS256".into(),
            kid: None,
            claims,
        }
    }

    fn acme_rules() -> MappingRules {
        MappingRules {
            claim_field: "email".into(),
            claim_regex: Some(r"^([a-z0-9._-]+)@acme\.com$".into()),
            allowed_domains: vec!["acme.com".into()],
        }
    }

    #[test]
    fn regex_capture_maps_user() {
        let id = identity("00u1", "jane@acme.com");
        let mapped =
            map_identity(&id, "okta", &acme_rules(), &LinkTable::new(), Some("jane")).unwrap();
        assert_eq!(mapped.local_user, "jane");
        assert_eq!(mapped.via, MappedVia::ClaimRule);
    }

    #[test]
    fn domain_allowlist() {
        let id = identity("00u1", "jane@evil.com");
        assert!(matches!(
            map_identity(&id, "okta", &acme_rules(), &LinkTable::new(), None),
            Err(MappingError::DomainNotAllowed { .. })
        ));
    }

    #[test]
    fn email_without_rule_is_not_a_username() {
        let id = identity("00u1", "dr@digitalexpl0it.com");
        assert!(matches!(
            map_identity(
                &id,
                "okta",
                &MappingRules::default(),
                &LinkTable::new(),
                None
            ),
            Err(MappingError::InvalidLocalUser { .. })
        ));
    }

    #[test]
    fn link_beats_rule_and_names_differ() {
        let mut links = LinkTable::new();
        links.insert(
            "drose".into(),
            Link {
                idp: "okta".into(),
                sub: "00u-dr".into(),
                email: None,
            },
        );
        let id = identity("00u-dr", "dr@digitalexpl0it.com");
        let mapped =
            map_identity(&id, "okta", &MappingRules::default(), &links, Some("drose")).unwrap();
        assert_eq!(mapped.local_user, "drose");
        assert_eq!(mapped.via, MappedVia::Link);
    }

    #[test]
    fn other_okta_account_cannot_reach_linked_user() {
        let mut links = LinkTable::new();
        links.insert(
            "drose".into(),
            Link {
                idp: "okta".into(),
                sub: "00u-derrickrose".into(),
                email: None,
            },
        );
        let id = identity("00u-dr", "dr@digitalexpl0it.com");
        let err =
            map_identity(&id, "okta", &MappingRules::default(), &links, Some("drose")).unwrap_err();
        assert!(matches!(err, MappingError::InvalidLocalUser { .. }));

        let rules = MappingRules {
            claim_regex: Some("^(drose)".into()),
            ..MappingRules::default()
        };
        let rogue = identity("00u-rogue", "drose@other.com");
        assert!(matches!(
            map_identity(&rogue, "okta", &rules, &links, None),
            Err(MappingError::Mismatch { .. })
        ));
    }

    #[test]
    fn two_accounts_mismatch_names_both_sides() {
        let id = identity("00u1", "jane@acme.com");
        let err =
            map_identity(&id, "okta", &acme_rules(), &LinkTable::new(), Some("bob")).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("jane@acme.com") && text.contains("bob"),
            "{text}"
        );

        let mut links = LinkTable::new();
        links.insert(
            "jane".into(),
            Link {
                idp: "okta".into(),
                sub: "00u1".into(),
                email: None,
            },
        );
        assert!(matches!(
            map_identity(&id, "okta", &acme_rules(), &links, Some("bob")),
            Err(MappingError::LinkedElsewhere { .. })
        ));
    }

    #[test]
    fn links_are_per_idp() {
        let mut links = LinkTable::new();
        links.insert(
            "drose".into(),
            Link {
                idp: "entra".into(),
                sub: "00u-dr".into(),
                email: None,
            },
        );
        let id = identity("00u-dr", "dr@acme.com");
        let mapped = map_identity(&id, "okta", &acme_rules(), &links, None).unwrap();
        assert_eq!(mapped.local_user, "dr");
    }

    #[test]
    fn bad_regex_and_usernames() {
        let rules = MappingRules {
            claim_regex: Some("(".into()),
            ..MappingRules::default()
        };
        let id = identity("00u1", "jane@acme.com");
        assert!(matches!(
            map_identity(&id, "okta", &rules, &LinkTable::new(), None),
            Err(MappingError::InvalidRegex(_))
        ));
        assert!(is_valid_username("jane_doe-2"));
        assert!(!is_valid_username("2jane"));
        assert!(!is_valid_username("root;rm"));
        assert!(!is_valid_username(""));
        assert!(!is_valid_username(&"a".repeat(33)));
    }

    #[test]
    fn parses_links_file() {
        let links = parse_links(r#"{"drose":{"idp":"okta","sub":"00u1"}}"#).unwrap();
        assert_eq!(links["drose"].sub, "00u1");
    }
}
