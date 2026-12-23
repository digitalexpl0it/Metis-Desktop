//! greetd IPC protocol (greeter ↔ `greetd`).
//!
//! Metis's own MIT implementation of the wire format documented in greetd's
//! `greetd-ipc(7)`: each message is a 4-byte **native-endian** length followed
//! by that many bytes of JSON. The upstream `greetd_ipc` crate is GPL-3.0-only
//! and is intentionally not used (see `docs/decisions/enterprise-login.md`).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

/// Largest frame we accept from greetd. Real messages are well under 1 KiB.
pub const GREETD_MAX_FRAME: usize = 64 * 1024;

/// Default socket timeout. PAM modules may take a while before the first
/// prompt (faillock delay, network-backed modules), so this is generous.
pub const GREETD_DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// Greeter → greetd.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GreetdRequest {
    /// Start authenticating `username`. greetd answers with the first PAM
    /// prompt, `success` (no prompts needed) or `error`.
    CreateSession { username: String },
    /// Answer the last `auth_message`. `None` acknowledges `info` / `error`.
    PostAuthMessageResponse { response: Option<String> },
    /// After `success`: run `cmd` as the user once the greeter exits.
    StartSession {
        cmd: Vec<String>,
        #[serde(default)]
        env: Vec<String>,
    },
    /// Abort the in-progress session (required before a new `create_session`).
    CancelSession,
}

impl std::fmt::Debug for GreetdRequest {
    // Never print PAM answers (passwords, PINs, OTPs).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CreateSession { username } => f
                .debug_struct("CreateSession")
                .field("username", username)
                .finish(),
            Self::PostAuthMessageResponse { response } => f
                .debug_struct("PostAuthMessageResponse")
                .field("response", &response.as_ref().map(|_| "<redacted>"))
                .finish(),
            Self::StartSession { cmd, env } => f
                .debug_struct("StartSession")
                .field("cmd", cmd)
                .field("env", env)
                .finish(),
            Self::CancelSession => f.write_str("CancelSession"),
        }
    }
}

/// greetd → greeter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GreetdResponse {
    Success,
    Error {
        error_type: GreetdErrorType,
        description: String,
    },
    AuthMessage {
        auth_message_type: AuthMessageType,
        auth_message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GreetdErrorType {
    /// PAM rejected the credentials.
    AuthError,
    /// Anything else (bad request, session failure, …).
    Error,
}

/// Mirrors PAM's message styles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMessageType {
    /// `PAM_PROMPT_ECHO_ON` — show what the user types.
    Visible,
    /// `PAM_PROMPT_ECHO_OFF` — password-style input.
    Secret,
    /// `PAM_TEXT_INFO` — informational; acknowledge with `None`.
    Info,
    /// `PAM_ERROR_MSG` — error text; acknowledge with `None`.
    Error,
}

impl AuthMessageType {
    /// Whether the greeter must collect input (vs. just acknowledging).
    pub fn expects_input(self) -> bool {
        matches!(self, Self::Visible | Self::Secret)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GreetdError {
    #[error("GREETD_SOCK is not set (not running under greetd)")]
    MissingSocketEnv,
    #[error("greetd socket I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("greetd frame of {0} bytes exceeds the {GREETD_MAX_FRAME}-byte limit")]
    FrameTooLarge(usize),
    #[error("greetd JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// Write one length-prefixed JSON frame. The serialised buffer is zeroised
/// afterwards because requests can carry PAM answers.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> Result<(), GreetdError> {
    let mut body = serde_json::to_vec(msg)?;
    let result = write_body(writer, &body);
    body.zeroize();
    result
}

fn write_body<W: Write>(writer: &mut W, body: &[u8]) -> Result<(), GreetdError> {
    if body.len() > GREETD_MAX_FRAME {
        return Err(GreetdError::FrameTooLarge(body.len()));
    }
    let len = u32::try_from(body.len()).map_err(|_| GreetdError::FrameTooLarge(body.len()))?;
    writer.write_all(&len.to_ne_bytes())?;
    writer.write_all(body)?;
    writer.flush()?;
    Ok(())
}

/// Read one length-prefixed JSON frame.
pub fn read_frame<R: Read, T: DeserializeOwned>(reader: &mut R) -> Result<T, GreetdError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_ne_bytes(len_buf) as usize;
    if len > GREETD_MAX_FRAME {
        return Err(GreetdError::FrameTooLarge(len));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let parsed = serde_json::from_slice(&body);
    body.zeroize();
    Ok(parsed?)
}

/// Blocking client for greetd's Unix socket. Use from a worker thread, never
/// from the GTK main loop.
pub struct GreetdClient {
    stream: UnixStream,
}

impl GreetdClient {
    /// Connect to `$GREETD_SOCK` (set by greetd for the greeter process).
    pub fn connect() -> Result<Self, GreetdError> {
        let path = std::env::var_os("GREETD_SOCK").ok_or(GreetdError::MissingSocketEnv)?;
        Self::connect_path(Path::new(&path))
    }

    pub fn connect_path(path: &Path) -> Result<Self, GreetdError> {
        Self::from_stream(UnixStream::connect(path)?)
    }

    pub fn from_stream(stream: UnixStream) -> Result<Self, GreetdError> {
        let client = Self { stream };
        client.set_timeout(Some(GREETD_DEFAULT_TIMEOUT))?;
        Ok(client)
    }

    /// Read/write timeout; `None` blocks indefinitely.
    pub fn set_timeout(&self, timeout: Option<Duration>) -> Result<(), GreetdError> {
        self.stream.set_read_timeout(timeout)?;
        self.stream.set_write_timeout(timeout)?;
        Ok(())
    }

    /// Send one request and wait for greetd's answer.
    pub fn request(&mut self, req: &GreetdRequest) -> Result<GreetdResponse, GreetdError> {
        write_frame(&mut self.stream, req)?;
        read_frame(&mut self.stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json<T: Serialize>(v: &T) -> serde_json::Value {
        serde_json::to_value(v).unwrap()
    }

    #[test]
    fn request_wire_shapes_match_greetd() {
        assert_eq!(
            json(&GreetdRequest::CreateSession {
                username: "jane".into()
            }),
            serde_json::json!({"type": "create_session", "username": "jane"})
        );
        assert_eq!(
            json(&GreetdRequest::PostAuthMessageResponse {
                response: Some("pw".into())
            }),
            serde_json::json!({"type": "post_auth_message_response", "response": "pw"})
        );
        assert_eq!(
            json(&GreetdRequest::PostAuthMessageResponse { response: None }),
            serde_json::json!({"type": "post_auth_message_response", "response": null})
        );
        assert_eq!(
            json(&GreetdRequest::StartSession {
                cmd: vec!["metis-session".into()],
                env: vec!["XDG_SESSION_TYPE=wayland".into()],
            }),
            serde_json::json!({
                "type": "start_session",
                "cmd": ["metis-session"],
                "env": ["XDG_SESSION_TYPE=wayland"]
            })
        );
        assert_eq!(
            json(&GreetdRequest::CancelSession),
            serde_json::json!({"type": "cancel_session"})
        );
    }

    #[test]
    fn response_wire_shapes_parse() {
        let ok: GreetdResponse = serde_json::from_str(r#"{"type":"success"}"#).unwrap();
        assert_eq!(ok, GreetdResponse::Success);

        let err: GreetdResponse = serde_json::from_str(
            r#"{"type":"error","error_type":"auth_error","description":"pam_authenticate: AUTH_ERR"}"#,
        )
        .unwrap();
        assert_eq!(
            err,
            GreetdResponse::Error {
                error_type: GreetdErrorType::AuthError,
                description: "pam_authenticate: AUTH_ERR".into()
            }
        );

        let prompt: GreetdResponse = serde_json::from_str(
            r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password: "}"#,
        )
        .unwrap();
        assert_eq!(
            prompt,
            GreetdResponse::AuthMessage {
                auth_message_type: AuthMessageType::Secret,
                auth_message: "Password: ".into()
            }
        );
        assert!(AuthMessageType::Secret.expects_input());
        assert!(!AuthMessageType::Info.expects_input());
    }

    #[test]
    fn debug_redacts_auth_responses() {
        let req = GreetdRequest::PostAuthMessageResponse {
            response: Some("hunter2".into()),
        };
        let text = format!("{req:?}");
        assert!(!text.contains("hunter2"));
        assert!(text.contains("<redacted>"));
    }

    #[test]
    fn frame_round_trip_uses_native_endian_length() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &GreetdRequest::CancelSession).unwrap();
        let body = br#"{"type":"cancel_session"}"#;
        assert_eq!(&buf[..4], &(body.len() as u32).to_ne_bytes());
        assert_eq!(&buf[4..], body);
        let back: GreetdRequest = read_frame(&mut buf.as_slice()).unwrap();
        assert_eq!(back, GreetdRequest::CancelSession);
    }

    #[test]
    fn oversized_frame_is_rejected() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&((GREETD_MAX_FRAME as u32) + 1).to_ne_bytes());
        let err = read_frame::<_, GreetdResponse>(&mut buf.as_slice()).unwrap_err();
        assert!(matches!(err, GreetdError::FrameTooLarge(_)));
    }

    /// Minimal fake greetd: one user, password "pw", an info message before
    /// the password prompt, auth_error on a wrong password.
    fn fake_greetd(mut stream: UnixStream) {
        let mut user_ok = false;
        let mut stage = 0;
        loop {
            let req: GreetdRequest = match read_frame(&mut stream) {
                Ok(r) => r,
                Err(_) => return,
            };
            let resp = match req {
                GreetdRequest::CreateSession { username } => {
                    user_ok = username == "jane";
                    stage = 1;
                    GreetdResponse::AuthMessage {
                        auth_message_type: AuthMessageType::Info,
                        auth_message: "Welcome".into(),
                    }
                }
                GreetdRequest::PostAuthMessageResponse { response } if stage == 1 => {
                    assert!(response.is_none());
                    stage = 2;
                    GreetdResponse::AuthMessage {
                        auth_message_type: AuthMessageType::Secret,
                        auth_message: "Password: ".into(),
                    }
                }
                GreetdRequest::PostAuthMessageResponse { response } => {
                    stage = 0;
                    if user_ok && response.as_deref() == Some("pw") {
                        GreetdResponse::Success
                    } else {
                        GreetdResponse::Error {
                            error_type: GreetdErrorType::AuthError,
                            description: "authentication failed".into(),
                        }
                    }
                }
                GreetdRequest::StartSession { .. } | GreetdRequest::CancelSession => {
                    GreetdResponse::Success
                }
            };
            if write_frame(&mut stream, &resp).is_err() {
                return;
            }
        }
    }

    fn login(client: &mut GreetdClient, user: &str, password: &str) -> GreetdResponse {
        let mut resp = client
            .request(&GreetdRequest::CreateSession {
                username: user.into(),
            })
            .unwrap();
        loop {
            match resp {
                GreetdResponse::AuthMessage {
                    auth_message_type, ..
                } => {
                    let response = auth_message_type
                        .expects_input()
                        .then(|| password.to_string());
                    resp = client
                        .request(&GreetdRequest::PostAuthMessageResponse { response })
                        .unwrap();
                }
                other => return other,
            }
        }
    }

    #[test]
    fn client_drives_fake_greetd() {
        let (a, b) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || fake_greetd(b));
        let mut client = GreetdClient::from_stream(a).unwrap();

        let bad = login(&mut client, "jane", "wrong");
        assert!(matches!(
            bad,
            GreetdResponse::Error {
                error_type: GreetdErrorType::AuthError,
                ..
            }
        ));
        assert_eq!(
            client.request(&GreetdRequest::CancelSession).unwrap(),
            GreetdResponse::Success
        );

        assert_eq!(login(&mut client, "jane", "pw"), GreetdResponse::Success);
        assert_eq!(
            client
                .request(&GreetdRequest::StartSession {
                    cmd: vec!["metis-session".into()],
                    env: Vec::new(),
                })
                .unwrap(),
            GreetdResponse::Success
        );

        drop(client);
        server.join().unwrap();
    }
}
