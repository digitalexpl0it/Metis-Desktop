//! Transport behind the auth worker: real greetd, or an in-process demo.

use std::time::Duration;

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

/// Fake greetd for `--demo`: any user, password `demo`.
pub struct DemoBackend {
    delay: Duration,
    active: bool,
}

impl DemoBackend {
    pub fn new(delay: Duration) -> Self {
        Self {
            delay,
            active: false,
        }
    }
}

impl Backend for DemoBackend {
    fn request(&mut self, req: &GreetdRequest) -> Result<GreetdResponse, GreetdError> {
        Ok(match req {
            GreetdRequest::CreateSession { username } if username.trim().is_empty() => {
                GreetdResponse::Error {
                    error_type: GreetdErrorType::Error,
                    description: "empty username".into(),
                }
            }
            GreetdRequest::CreateSession { .. } => {
                self.active = true;
                GreetdResponse::AuthMessage {
                    auth_message_type: AuthMessageType::Secret,
                    auth_message: "Password: ".into(),
                }
            }
            GreetdRequest::PostAuthMessageResponse { response } if self.active => {
                std::thread::sleep(self.delay);
                self.active = false;
                if response.as_deref() == Some(DEMO_PASSWORD) {
                    GreetdResponse::Success
                } else {
                    GreetdResponse::Error {
                        error_type: GreetdErrorType::AuthError,
                        description: "pam_authenticate: AUTH_ERR".into(),
                    }
                }
            }
            GreetdRequest::PostAuthMessageResponse { .. } => GreetdResponse::Error {
                error_type: GreetdErrorType::Error,
                description: "no active session".into(),
            },
            GreetdRequest::StartSession { .. } | GreetdRequest::CancelSession => {
                self.active = false;
                GreetdResponse::Success
            }
        })
    }
}
