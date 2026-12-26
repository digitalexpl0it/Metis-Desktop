//! `METIS-AUTH/1` rich PAM prompts.
//!
//! PAM has only four message styles. A Metis PAM module (`pam_metis`) that was
//! loaded with `ui=metis` encodes richer prompts as one line: [`PREFIX`]
//! followed by a JSON object tagged by `type`. Metis UIs decode them with
//! [`decode`]; everything else (TTY, SSH) gets plain text instead. Answers to
//! visible prompts are JSON too ([`AuthAnswer`]); answers to `secret` prompts
//! are the raw secret. Contract: `docs/decisions/enterprise-login.md`
//! § Conversation protocol.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Marks a PAM message as a `METIS-AUTH/1` JSON prompt.
pub const PREFIX: &str = "METIS-AUTH/1 ";
/// Hard cap on an encoded prompt or answer, prefix included.
pub const MAX_MESSAGE: usize = 8 * 1024;
/// Longest single display string kept after sanitising.
pub const MAX_FIELD_CHARS: usize = 1024;
/// Most entries kept in a list field (`methods`, `allowed_domains`).
pub const MAX_LIST: usize = 16;

const KNOWN_TYPES: [&str; 9] = [
    "select_method",
    "username",
    "device_flow",
    "browser_sign_in",
    "waiting",
    "touch_key",
    "secret",
    "banner",
    "error",
];

/// Redirect the greeter intercepts after Okta finishes. Register this exact
/// URI on the Okta app. Kept here so the greeter does not need `metis-oidc`.
pub const GREETER_REDIRECT_URI: &str = "com.metis.greeter:/callback";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PromptError {
    #[error("METIS-AUTH message is larger than {MAX_MESSAGE} bytes")]
    TooLarge,
    #[error("malformed METIS-AUTH message: {0}")]
    Malformed(String),
    #[error("METIS-AUTH device_flow URL must use https")]
    InsecureUrl,
}

/// PAM message style a prompt must travel as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PamStyle {
    /// `PAM_PROMPT_ECHO_OFF`
    SecretPrompt,
    /// `PAM_PROMPT_ECHO_ON`
    VisiblePrompt,
    /// `PAM_TEXT_INFO`
    Info,
    /// `PAM_ERROR_MSG`
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthPrompt {
    /// Pick a sign-in method (`local`, `yubikey`, `okta`, …).
    SelectMethod {
        methods: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
    },
    /// Ask for the IdP username / email before contacting the IdP.
    Username {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allowed_domains: Vec<String>,
    },
    /// Open the IdP authorize page in the greeter and wait for the redirect.
    BrowserSignIn {
        url: String,
        redirect_uri: String,
        expires_in: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idp_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        login_hint: Option<String>,
    },
    /// Show the device-flow page (web view / QR) and wait for the user.
    DeviceFlow {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url_complete: Option<String>,
        code: String,
        expires_in: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idp_label: Option<String>,
    },
    Waiting {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seconds_left: Option<u64>,
    },
    TouchKey {
        message: String,
    },
    /// Password / PIN / OTP; the answer is the raw secret, not JSON.
    Secret {
        label: String,
    },
    Banner {
        title: String,
        body: String,
    },
    Error {
        code: String,
        message: String,
    },
    /// A `type` this build does not know; render `message` as text.
    Unknown {
        message: String,
    },
}

impl AuthPrompt {
    /// The PAM style this prompt is sent with. `Unknown` may arrive as any.
    pub fn style(&self) -> Option<PamStyle> {
        Some(match self {
            Self::SelectMethod { .. }
            | Self::Username { .. }
            | Self::DeviceFlow { .. }
            | Self::BrowserSignIn { .. }
            | Self::Banner { .. } => PamStyle::VisiblePrompt,
            Self::Secret { .. } => PamStyle::SecretPrompt,
            Self::Waiting { .. } | Self::TouchKey { .. } => PamStyle::Info,
            Self::Error { .. } => PamStyle::Error,
            Self::Unknown { .. } => return None,
        })
    }

    fn sanitized(self) -> Self {
        let s = |text: String| sanitize_display(&text, MAX_FIELD_CHARS);
        let o = |text: Option<String>| text.map(s);
        let list = |items: Vec<String>| items.into_iter().take(MAX_LIST).map(s).collect();
        match self {
            Self::SelectMethod { methods, default } => Self::SelectMethod {
                methods: list(methods),
                default: o(default),
            },
            Self::Username {
                hint,
                allowed_domains,
            } => Self::Username {
                hint: o(hint),
                allowed_domains: list(allowed_domains),
            },
            Self::BrowserSignIn {
                url,
                redirect_uri,
                expires_in,
                idp_label,
                login_hint,
            } => Self::BrowserSignIn {
                url: s(url),
                redirect_uri: s(redirect_uri),
                expires_in,
                idp_label: o(idp_label),
                login_hint: o(login_hint),
            },
            Self::DeviceFlow {
                url,
                url_complete,
                code,
                expires_in,
                idp_label,
            } => Self::DeviceFlow {
                url: s(url),
                url_complete: o(url_complete),
                code: s(code),
                expires_in,
                idp_label: o(idp_label),
            },
            Self::Waiting {
                message,
                seconds_left,
            } => Self::Waiting {
                message: s(message),
                seconds_left,
            },
            Self::TouchKey { message } => Self::TouchKey {
                message: s(message),
            },
            Self::Secret { label } => Self::Secret { label: s(label) },
            Self::Banner { title, body } => Self::Banner {
                title: s(title),
                body: s(body),
            },
            Self::Error { code, message } => Self::Error {
                code: s(code),
                message: s(message),
            },
            Self::Unknown { message } => Self::Unknown {
                message: s(message),
            },
        }
    }

    fn check_urls(&self) -> Result<(), PromptError> {
        let https = |u: &str| u.starts_with("https://") && u.len() > "https://".len();
        match self {
            Self::DeviceFlow {
                url, url_complete, ..
            } => {
                if !https(url) || url_complete.as_deref().is_some_and(|u| !https(u)) {
                    return Err(PromptError::InsecureUrl);
                }
            }
            Self::BrowserSignIn {
                url, redirect_uri, ..
            } if !https(url) || redirect_uri != GREETER_REDIRECT_URI => {
                return Err(PromptError::InsecureUrl);
            }
            _ => {}
        }
        Ok(())
    }
}

/// Decode a PAM message. `None`: plain PAM text (no [`PREFIX`]).
pub fn decode(text: &str) -> Option<Result<AuthPrompt, PromptError>> {
    let payload = text.strip_prefix(PREFIX)?;
    Some(decode_payload(text.len(), payload))
}

fn decode_payload(total_len: usize, payload: &str) -> Result<AuthPrompt, PromptError> {
    if total_len > MAX_MESSAGE {
        return Err(PromptError::TooLarge);
    }
    let value: Value =
        serde_json::from_str(payload).map_err(|e| PromptError::Malformed(e.to_string()))?;
    let Some(kind) = value.get("type").and_then(Value::as_str) else {
        return Err(PromptError::Malformed("missing \"type\"".into()));
    };
    let prompt = if KNOWN_TYPES.contains(&kind) {
        serde_json::from_value::<AuthPrompt>(value)
            .map_err(|e| PromptError::Malformed(e.to_string()))?
    } else {
        AuthPrompt::Unknown {
            message: value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }
    };
    let prompt = prompt.sanitized();
    prompt.check_urls()?;
    Ok(prompt)
}

/// Encode a prompt for a PAM message (module side).
pub fn encode(prompt: &AuthPrompt) -> Result<String, PromptError> {
    prompt.check_urls()?;
    let json = serde_json::to_string(prompt).map_err(|e| PromptError::Malformed(e.to_string()))?;
    let line = format!("{PREFIX}{json}");
    if line.len() > MAX_MESSAGE {
        return Err(PromptError::TooLarge);
    }
    Ok(line)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceAction {
    Continue,
    Cancel,
}

/// Answer to a visible `METIS-AUTH/1` prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthAnswer {
    Method(String),
    Username(String),
    Action(DeviceAction),
    /// Greeter finished the authorize redirect.
    Authorization {
        code: String,
        state: String,
    },
    /// Greeter asked to fall back to the device-code / QR page.
    UseDevice,
    /// Banner acknowledged (`true`) or declined (`false`).
    Ack(bool),
}

impl AuthAnswer {
    pub const CANCEL: Self = Self::Action(DeviceAction::Cancel);

    pub fn encode(&self) -> String {
        match self {
            Self::Method(method) => json!({ "method": method }),
            Self::Username(username) => json!({ "username": username }),
            Self::Action(DeviceAction::Continue) => json!({ "action": "continue" }),
            Self::Action(DeviceAction::Cancel) => json!({ "action": "cancel" }),
            Self::Authorization { code, state } => json!({ "code": code, "state": state }),
            Self::UseDevice => json!({ "action": "device_flow" }),
            Self::Ack(ack) => json!({ "ack": ack }),
        }
        .to_string()
    }

    /// Parse an answer (module side). Anything malformed, oversized or with
    /// extra fields is a cancel, so a confused UI can never pass a value.
    pub fn parse(text: &str) -> Self {
        if text.len() > MAX_MESSAGE {
            return Self::CANCEL;
        }
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) else {
            return Self::CANCEL;
        };
        Self::from_map(&map).unwrap_or(Self::CANCEL)
    }

    fn from_map(map: &Map<String, Value>) -> Option<Self> {
        let text = |value: &Value| {
            value
                .as_str()
                .filter(|v| !v.is_empty() && v.len() <= 2048 && !v.chars().any(char::is_control))
                .map(str::to_string)
        };
        if map.len() == 2 && map.contains_key("code") && map.contains_key("state") {
            return Some(Self::Authorization {
                code: text(map.get("code")?)?,
                state: text(map.get("state")?)?,
            });
        }
        if map.len() != 1 {
            return None;
        }
        let (key, value) = map.iter().next()?;
        Some(match key.as_str() {
            "method" => Self::Method(text(value)?),
            "username" => Self::Username(text(value)?),
            "action" => match value.as_str()? {
                "continue" => Self::Action(DeviceAction::Continue),
                "device_flow" => Self::UseDevice,
                "cancel" => Self::CANCEL,
                _ => return None,
            },
            "ack" => Self::Ack(value.as_bool()?),
            _ => return None,
        })
    }
}

/// Make untrusted text safe to show: drop ANSI escape sequences and control
/// characters, turn line breaks / tabs into spaces, cap at `max_chars`.
pub fn sanitize_display(text: &str, max_chars: usize) -> String {
    sanitize(text, max_chars, false)
}

/// Like [`sanitize_display`] but keeps line breaks (`\n`; `\r\n` becomes
/// `\n`), for plain PAM info / error text that is laid out in lines, such as
/// the terminal QR code `pam_metis` sends to non-Metis clients. Use
/// [`MAX_TEXT_CHARS`] as the cap.
pub fn sanitize_multiline(text: &str, max_chars: usize) -> String {
    sanitize(text, max_chars, true)
}

/// Cap for multi-line plain text (a terminal QR code is ~1,100 characters).
pub const MAX_TEXT_CHARS: usize = 4096;

fn sanitize(text: &str, max_chars: usize, keep_newlines: bool) -> String {
    let mut out = String::with_capacity(text.len().min(max_chars));
    let mut chars = text.chars().peekable();
    let mut kept = 0;
    while let Some(c) = chars.next() {
        if kept == max_chars {
            break;
        }
        match c {
            '\u{1b}' => {
                // CSI: ESC [ params… final byte in @..~
                if chars.peek() == Some(&'[') {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                } else {
                    chars.next();
                }
            }
            '\n' if keep_newlines => {
                out.push('\n');
                kept += 1;
            }
            '\r' if keep_newlines && chars.peek() == Some(&'\n') => {}
            '\n' | '\r' | '\t' => {
                out.push(' ');
                kept += 1;
            }
            c if c.is_control() => {}
            c => {
                out.push(c);
                kept += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_prompts() -> Vec<AuthPrompt> {
        vec![
            AuthPrompt::SelectMethod {
                methods: vec!["local".into(), "okta".into()],
                default: Some("okta".into()),
            },
            AuthPrompt::Username {
                hint: Some("you@example.com".into()),
                allowed_domains: vec!["example.com".into()],
            },
            AuthPrompt::BrowserSignIn {
                url: "https://example.okta.com/oauth2/default/v1/authorize?client_id=x".into(),
                redirect_uri: GREETER_REDIRECT_URI.into(),
                expires_in: 300,
                idp_label: Some("Okta".into()),
                login_hint: Some("jane@example.com".into()),
            },
            AuthPrompt::DeviceFlow {
                url: "https://example.okta.com/activate".into(),
                url_complete: Some("https://example.okta.com/activate?user_code=ABCD".into()),
                code: "ABCD-EFGH".into(),
                expires_in: 600,
                idp_label: Some("Okta".into()),
            },
            AuthPrompt::Waiting {
                message: "Waiting for approval".into(),
                seconds_left: Some(42),
            },
            AuthPrompt::TouchKey {
                message: "Touch your key".into(),
            },
            AuthPrompt::Secret {
                label: "PIN".into(),
            },
            AuthPrompt::Banner {
                title: "Notice".into(),
                body: "Authorised use only".into(),
            },
            AuthPrompt::Error {
                code: "expired".into(),
                message: "The code expired".into(),
            },
        ]
    }

    #[test]
    fn round_trips_every_variant() {
        for prompt in all_prompts() {
            let line = encode(&prompt).unwrap();
            assert!(line.starts_with(PREFIX));
            assert_eq!(decode(&line).unwrap().unwrap(), prompt);
            assert!(prompt.style().is_some());
        }
    }

    #[test]
    fn wire_format_matches_adr() {
        let line = r#"METIS-AUTH/1 {"type":"select_method","methods":["local","yubikey","okta","entra"],"default":"okta"}"#;
        let prompt = decode(line).unwrap().unwrap();
        assert!(matches!(
            prompt,
            AuthPrompt::SelectMethod { ref methods, default: Some(ref d) } if methods.len() == 4 && d == "okta"
        ));
        assert_eq!(prompt.style(), Some(PamStyle::VisiblePrompt));
    }

    #[test]
    fn plain_text_is_not_a_prompt() {
        assert!(decode("Password: ").is_none());
        assert!(decode("METIS-AUTH/2 {}").is_none());
    }

    #[test]
    fn rejects_oversized_and_malformed() {
        let big = format!(
            r#"{PREFIX}{{"type":"waiting","message":"{}"}}"#,
            "x".repeat(MAX_MESSAGE)
        );
        assert_eq!(decode(&big).unwrap(), Err(PromptError::TooLarge));
        assert!(matches!(
            decode(&format!("{PREFIX}not json")).unwrap(),
            Err(PromptError::Malformed(_))
        ));
        assert!(matches!(
            decode(&format!(r#"{PREFIX}{{"message":"no type"}}"#)).unwrap(),
            Err(PromptError::Malformed(_))
        ));
        assert!(matches!(
            decode(&format!(r#"{PREFIX}{{"type":"secret"}}"#)).unwrap(),
            Err(PromptError::Malformed(_))
        ));
        let huge = AuthPrompt::Waiting {
            message: "x".repeat(MAX_MESSAGE),
            seconds_left: None,
        };
        assert_eq!(encode(&huge), Err(PromptError::TooLarge));
    }

    #[test]
    fn unknown_type_renders_message() {
        let prompt = decode(&format!(
            r#"{PREFIX}{{"type":"hologram","message":"Look at the \u001b[31mcamera"}}"#
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            prompt,
            AuthPrompt::Unknown {
                message: "Look at the camera".into()
            }
        );
        assert_eq!(prompt.style(), None);
    }

    #[test]
    fn browser_sign_in_requires_https_and_greeter_redirect() {
        let line = format!(
            r#"{PREFIX}{{"type":"browser_sign_in","url":"http://evil.example/","redirect_uri":"{GREETER_REDIRECT_URI}","expires_in":1}}"#
        );
        assert_eq!(decode(&line).unwrap(), Err(PromptError::InsecureUrl));
        let line = format!(
            r#"{PREFIX}{{"type":"browser_sign_in","url":"https://ok.example/authorize","redirect_uri":"https://evil.example/cb","expires_in":1}}"#
        );
        assert_eq!(decode(&line).unwrap(), Err(PromptError::InsecureUrl));
        let prompt = AuthPrompt::BrowserSignIn {
            url: "https://ok.example/authorize".into(),
            redirect_uri: GREETER_REDIRECT_URI.into(),
            expires_in: 300,
            idp_label: Some("Okta".into()),
            login_hint: Some("jane@example.com".into()),
        };
        let encoded = encode(&prompt).unwrap();
        assert_eq!(decode(&encoded).unwrap().unwrap(), prompt);
        assert_eq!(
            AuthAnswer::parse(
                &AuthAnswer::Authorization {
                    code: "abc".into(),
                    state: "xyz".into(),
                }
                .encode()
            ),
            AuthAnswer::Authorization {
                code: "abc".into(),
                state: "xyz".into(),
            }
        );
        assert_eq!(
            AuthAnswer::parse(&AuthAnswer::UseDevice.encode()),
            AuthAnswer::UseDevice
        );
    }

    #[test]
    fn device_flow_requires_https() {
        let line = format!(
            r#"{PREFIX}{{"type":"device_flow","url":"http://evil.example/","code":"A","expires_in":1}}"#
        );
        assert_eq!(decode(&line).unwrap(), Err(PromptError::InsecureUrl));
        let line = format!(
            r#"{PREFIX}{{"type":"device_flow","url":"https://ok.example/","url_complete":"javascript:x","code":"A","expires_in":1}}"#
        );
        assert_eq!(decode(&line).unwrap(), Err(PromptError::InsecureUrl));
    }

    #[test]
    fn sanitises_and_caps_fields() {
        let line = format!(
            r#"{PREFIX}{{"type":"banner","title":"a\u001b[2Jb\u0007c","body":"line1\nline2"}}"#
        );
        assert_eq!(
            decode(&line).unwrap().unwrap(),
            AuthPrompt::Banner {
                title: "abc".into(),
                body: "line1 line2".into()
            }
        );
        let methods: Vec<String> = (0..40).map(|i| format!("m{i}")).collect();
        let line = format!(
            "{PREFIX}{}",
            json!({ "type": "select_method", "methods": methods })
        );
        let AuthPrompt::SelectMethod { methods, .. } = decode(&line).unwrap().unwrap() else {
            panic!("wrong variant");
        };
        assert_eq!(methods.len(), MAX_LIST);
        assert_eq!(sanitize_display("abcdef", 3), "abc");
    }

    #[test]
    fn multiline_keeps_line_breaks_only() {
        assert_eq!(
            sanitize_multiline("a\r\nb\nc\rd\te\u{1b}[31mf\u{7}", MAX_TEXT_CHARS),
            "a\nb\nc d ef"
        );
        assert_eq!(sanitize_display("a\nb", 10), "a b");
        let qr = "\u{2588}\u{2580}\u{2584} ".repeat(12);
        let block = vec![qr.as_str(); 25].join("\n");
        assert_eq!(sanitize_multiline(&block, MAX_TEXT_CHARS), block);
        assert_eq!(
            sanitize_multiline(&"x".repeat(9000), MAX_TEXT_CHARS).len(),
            MAX_TEXT_CHARS
        );
    }

    #[test]
    fn answers_round_trip() {
        for answer in [
            AuthAnswer::Method("okta".into()),
            AuthAnswer::Username("jane@example.com".into()),
            AuthAnswer::Action(DeviceAction::Continue),
            AuthAnswer::CANCEL,
            AuthAnswer::Ack(true),
            AuthAnswer::Ack(false),
        ] {
            assert_eq!(AuthAnswer::parse(&answer.encode()), answer);
        }
        assert_eq!(
            AuthAnswer::parse(r#"{"method":"okta"}"#),
            AuthAnswer::Method("okta".into())
        );
    }

    #[test]
    fn malformed_answers_cancel() {
        for text in [
            "",
            "okta",
            "[]",
            r#"{}"#,
            r#"{"method":""}"#,
            r#"{"method":7}"#,
            r#"{"username":"a\nb"}"#,
            r#"{"method":"okta","username":"x"}"#,
            r#"{"action":"approve"}"#,
            r#"{"ack":"yes"}"#,
            r#"{"other":1}"#,
        ] {
            assert_eq!(AuthAnswer::parse(text), AuthAnswer::CANCEL, "{text}");
        }
        let big = format!(r#"{{"username":"{}"}}"#, "x".repeat(MAX_MESSAGE));
        assert_eq!(AuthAnswer::parse(&big), AuthAnswer::CANCEL);
    }
}
