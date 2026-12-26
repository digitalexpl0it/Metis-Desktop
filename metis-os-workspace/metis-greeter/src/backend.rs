//! Transport behind the auth worker: real greetd, or an in-process demo.

use std::time::Duration;

use metis_protocol::auth_prompt::{self, AuthAnswer, AuthPrompt, DeviceAction};
use metis_protocol::greetd::{
    AuthMessageType, GreetdClient, GreetdError, GreetdErrorType, GreetdRequest, GreetdResponse,
};

pub trait Backend: Send {
    fn request(&mut self, req: &GreetdRequest) -> Result<GreetdResponse, GreetdError>;
}

impl Backend for GreetdClient {
    fn request(&mut self, req: &GreetdRequest) -> Result<GreetdResponse, GreetdError> {
        GreetdClient::request(self, req)
    }
}

pub const DEMO_PASSWORD: &str = "demo";
/// IdP name the demo offers next to local passwords.
pub const DEMO_IDP: &str = "okta";
/// Polls before the demo IdP "approves".
const DEMO_POLLS: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    /// Sent `select_method`.
    Method,
    /// Sent the password prompt.
    Password,
    /// Sent `device_flow`.
    Device,
    /// Sent `waiting` number n.
    Waiting(u32),
}

/// Fake greetd + `pam_metis` for `--demo`: any user; the card's method picker
/// offers local (password `demo`) or a scripted Okta device flow that
/// approves after a few seconds.
pub struct DemoBackend {
    delay: Duration,
    /// Wait between `waiting` polls (a real IdP asks for 5 s).
    poll: Duration,
    state: State,
}

impl DemoBackend {
    pub fn new(delay: Duration) -> Self {
        Self {
            delay,
            poll: delay,
            state: State::Idle,
        }
    }

    /// Poll as slowly as a real IdP so the sign-in page can be tried.
    pub fn poll_every(mut self, poll: Duration) -> Self {
        self.poll = poll;
        self
    }

    fn prompt(kind: AuthMessageType, prompt: &AuthPrompt) -> GreetdResponse {
        GreetdResponse::AuthMessage {
            auth_message_type: kind,
            auth_message: auth_prompt::encode(prompt).unwrap_or_default(),
        }
    }

    fn error(kind: GreetdErrorType, text: &str) -> GreetdResponse {
        GreetdResponse::Error {
            error_type: kind,
            description: text.into(),
        }
    }

    fn password_prompt(&mut self) -> GreetdResponse {
        self.state = State::Password;
        GreetdResponse::AuthMessage {
            auth_message_type: AuthMessageType::Secret,
            auth_message: "Password: ".into(),
        }
    }

    fn waiting(&mut self, n: u32) -> GreetdResponse {
        self.state = State::Waiting(n);
        Self::prompt(
            AuthMessageType::Info,
            &AuthPrompt::Waiting {
                message: "Waiting for approval".into(),
                seconds_left: Some(300 - u64::from(n) * 5),
            },
        )
    }

    fn answer(&mut self, response: Option<&str>) -> GreetdResponse {
        match self.state {
            State::Idle => Self::error(GreetdErrorType::Error, "no active session"),
            State::Method => match response.map(AuthAnswer::parse) {
                Some(AuthAnswer::Method(m)) if m == "local" => self.password_prompt(),
                Some(AuthAnswer::Method(m)) if m == DEMO_IDP => {
                    self.state = State::Device;
                    Self::prompt(
                        AuthMessageType::Visible,
                        &AuthPrompt::DeviceFlow {
                            url: "https://example.okta.com/activate".into(),
                            url_complete: Some(
                                "https://example.okta.com/activate?user_code=WDJBMJHT".into(),
                            ),
                            code: "WDJB-MJHT".into(),
                            expires_in: 300,
                            idp_label: Some("Okta".into()),
                        },
                    )
                }
                _ => {
                    self.state = State::Idle;
                    Self::error(GreetdErrorType::AuthError, "pam_authenticate: AUTH_ERR")
                }
            },
            State::Password => {
                std::thread::sleep(self.delay);
                self.state = State::Idle;
                if response == Some(DEMO_PASSWORD) {
                    GreetdResponse::Success
                } else {
                    Self::error(GreetdErrorType::AuthError, "pam_authenticate: AUTH_ERR")
                }
            }
            State::Device => {
                if response.map(AuthAnswer::parse)
                    == Some(AuthAnswer::Action(DeviceAction::Continue))
                {
                    self.waiting(1)
                } else {
                    self.state = State::Idle;
                    Self::error(GreetdErrorType::AuthError, "pam_authenticate: AUTH_ERR")
                }
            }
            State::Waiting(n) if n < DEMO_POLLS => {
                std::thread::sleep(self.poll);
                self.waiting(n + 1)
            }
            State::Waiting(_) => {
                self.state = State::Idle;
                GreetdResponse::Success
            }
        }
    }
}

impl Backend for DemoBackend {
    fn request(&mut self, req: &GreetdRequest) -> Result<GreetdResponse, GreetdError> {
        Ok(match req {
            GreetdRequest::CreateSession { username } if username.trim().is_empty() => {
                Self::error(GreetdErrorType::Error, "empty username")
            }
            GreetdRequest::CreateSession { .. } => {
                self.state = State::Method;
                Self::prompt(
                    AuthMessageType::Visible,
                    &AuthPrompt::SelectMethod {
                        methods: vec!["local".into(), DEMO_IDP.into()],
                        default: Some(DEMO_IDP.into()),
                    },
                )
            }
            GreetdRequest::PostAuthMessageResponse { response } => self.answer(response.as_deref()),
            GreetdRequest::StartSession { .. } | GreetdRequest::CancelSession => {
                self.state = State::Idle;
                GreetdResponse::Success
            }
        })
    }
}
