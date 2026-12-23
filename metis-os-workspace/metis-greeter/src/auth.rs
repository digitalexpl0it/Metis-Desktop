//! Auth worker thread: owns the greetd connection so blocking socket I/O never
//! touches the GTK main loop. The UI sends [`UiCommand`]s and receives
//! [`UiEvent`]s on an async channel.

use std::sync::mpsc;
use std::time::Duration;

use metis_protocol::greetd::{
    AuthMessageType, GreetdClient, GreetdError, GreetdErrorType, GreetdRequest, GreetdResponse,
};
use zeroize::{Zeroize, Zeroizing};

use crate::backend::{Backend, DemoBackend};

pub enum UiCommand {
    /// Start a login for `username`.
    Login { username: String },
    /// Answer the current prompt (`None` acknowledges / skips).
    Answer(Option<Zeroizing<String>>),
    /// Abort the in-progress login.
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEvent {
    /// PAM wants input; `secret` hides it.
    Prompt { secret: bool, text: String },
    /// PAM info / error text (already acknowledged by the worker).
    Message { error: bool, text: String },
    /// Login attempt ended; `auth` = credentials were rejected.
    Failed { auth: bool, text: String },
    /// Credentials accepted; asking greetd to start the session.
    Starting,
    /// greetd accepted the session; the greeter should exit now.
    Started,
    /// Could not reach greetd at all.
    Unavailable(String),
}

pub struct WorkerConfig {
    pub demo: bool,
    pub session_cmd: Vec<String>,
    pub session_env: Vec<String>,
}

type MakeBackend = Box<dyn Fn() -> Result<Box<dyn Backend>, GreetdError> + Send>;

struct Worker {
    make_backend: MakeBackend,
    backend: Option<Box<dyn Backend>>,
    in_session: bool,
    session_cmd: Vec<String>,
    session_env: Vec<String>,
    events: async_channel::Sender<UiEvent>,
}

impl Worker {
    fn emit(&self, event: UiEvent) {
        let _ = self.events.send_blocking(event);
    }

    fn request(&mut self, req: &GreetdRequest) -> Result<GreetdResponse, GreetdError> {
        if self.backend.is_none() {
            self.backend = Some((self.make_backend)()?);
        }
        let Some(backend) = self.backend.as_mut() else {
            return Err(GreetdError::MissingSocketEnv);
        };
        let result = backend.request(req);
        if result.is_err() {
            // Broken socket: reconnect on the next attempt.
            self.backend = None;
            self.in_session = false;
        }
        result
    }

    fn cancel(&mut self) {
        if self.in_session {
            let _ = self.request(&GreetdRequest::CancelSession);
            self.in_session = false;
        }
    }

    fn handle(&mut self, cmd: UiCommand) {
        match cmd {
            UiCommand::Login { username } => {
                self.cancel();
                match self.request(&GreetdRequest::CreateSession { username }) {
                    Ok(resp) => {
                        self.in_session = true;
                        self.drive(Ok(resp));
                    }
                    Err(err) => self.emit(UiEvent::Unavailable(err.to_string())),
                }
            }
            UiCommand::Answer(answer) => {
                if !self.in_session {
                    return;
                }
                let mut req = GreetdRequest::PostAuthMessageResponse {
                    response: answer.map(|a| a.as_str().to_owned()),
                };
                let resp = self.request(&req);
                if let GreetdRequest::PostAuthMessageResponse {
                    response: Some(secret),
                } = &mut req
                {
                    secret.zeroize();
                }
                self.drive(resp);
            }
            UiCommand::Cancel => self.cancel(),
        }
    }

    /// Follow greetd responses until input is needed or the attempt ends.
    fn drive(&mut self, mut resp: Result<GreetdResponse, GreetdError>) {
        loop {
            match resp {
                Ok(GreetdResponse::AuthMessage {
                    auth_message_type,
                    auth_message,
                }) => {
                    if auth_message_type.expects_input() {
                        self.emit(UiEvent::Prompt {
                            secret: auth_message_type == AuthMessageType::Secret,
                            text: auth_message,
                        });
                        return;
                    }
                    self.emit(UiEvent::Message {
                        error: auth_message_type == AuthMessageType::Error,
                        text: auth_message,
                    });
                    resp = self.request(&GreetdRequest::PostAuthMessageResponse { response: None });
                }
                Ok(GreetdResponse::Success) => {
                    self.start_session();
                    return;
                }
                Ok(GreetdResponse::Error {
                    error_type,
                    description,
                }) => {
                    tracing::info!(?error_type, %description, "login attempt failed");
                    self.cancel();
                    self.emit(UiEvent::Failed {
                        auth: error_type == GreetdErrorType::AuthError,
                        text: description,
                    });
                    return;
                }
                Err(err) => {
                    tracing::warn!(%err, "greetd request failed");
                    self.in_session = false;
                    self.emit(UiEvent::Failed {
                        auth: false,
                        text: err.to_string(),
                    });
                    return;
                }
            }
        }
    }

    fn start_session(&mut self) {
        self.emit(UiEvent::Starting);
        let req = GreetdRequest::StartSession {
            cmd: self.session_cmd.clone(),
            env: self.session_env.clone(),
        };
        match self.request(&req) {
            Ok(GreetdResponse::Success) => {
                self.in_session = false;
                self.emit(UiEvent::Started);
            }
            Ok(GreetdResponse::Error { description, .. }) => {
                self.cancel();
                self.emit(UiEvent::Failed {
                    auth: false,
                    text: description,
                });
            }
            Ok(GreetdResponse::AuthMessage { .. }) => {
                self.cancel();
                self.emit(UiEvent::Failed {
                    auth: false,
                    text: "unexpected prompt while starting the session".into(),
                });
            }
            Err(err) => self.emit(UiEvent::Failed {
                auth: false,
                text: err.to_string(),
            }),
        }
    }
}

/// Spawn the worker; returns the command sender and event receiver.
pub fn spawn(
    config: WorkerConfig,
) -> std::io::Result<(mpsc::Sender<UiCommand>, async_channel::Receiver<UiEvent>)> {
    let make_backend: MakeBackend = if config.demo {
        Box::new(|| Ok(Box::new(DemoBackend::new(Duration::from_millis(400))) as Box<dyn Backend>))
    } else {
        Box::new(|| Ok(Box::new(GreetdClient::connect()?) as Box<dyn Backend>))
    };
    spawn_with(config, make_backend)
}

fn spawn_with(
    config: WorkerConfig,
    make_backend: MakeBackend,
) -> std::io::Result<(mpsc::Sender<UiCommand>, async_channel::Receiver<UiEvent>)> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<UiCommand>();
    let (event_tx, event_rx) = async_channel::unbounded::<UiEvent>();
    let mut worker = Worker {
        make_backend,
        backend: None,
        in_session: false,
        session_cmd: config.session_cmd,
        session_env: config.session_env,
        events: event_tx,
    };
    std::thread::Builder::new()
        .name("metis-greeter-auth".into())
        .spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                worker.handle(cmd);
            }
            worker.cancel();
        })?;
    Ok((cmd_tx, event_rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_worker() -> (mpsc::Sender<UiCommand>, async_channel::Receiver<UiEvent>) {
        spawn_with(
            WorkerConfig {
                demo: true,
                session_cmd: vec!["metis-session".into()],
                session_env: Vec::new(),
            },
            Box::new(|| Ok(Box::new(DemoBackend::new(Duration::ZERO)) as Box<dyn Backend>)),
        )
        .unwrap()
    }

    fn secret(s: &str) -> Option<Zeroizing<String>> {
        Some(Zeroizing::new(s.to_string()))
    }

    #[test]
    fn wrong_then_right_password() {
        let (tx, rx) = demo_worker();
        tx.send(UiCommand::Login {
            username: "jane".into(),
        })
        .unwrap();
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Prompt { secret: true, .. }
        ));
        tx.send(UiCommand::Answer(secret("nope"))).unwrap();
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Failed { auth: true, .. }
        ));

        tx.send(UiCommand::Login {
            username: "jane".into(),
        })
        .unwrap();
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Prompt { .. }
        ));
        tx.send(UiCommand::Answer(secret("demo"))).unwrap();
        assert_eq!(rx.recv_blocking().unwrap(), UiEvent::Starting);
        assert_eq!(rx.recv_blocking().unwrap(), UiEvent::Started);
    }

    #[test]
    fn unreachable_greetd_reports_unavailable() {
        let (tx, rx) = spawn_with(
            WorkerConfig {
                demo: false,
                session_cmd: vec!["metis-session".into()],
                session_env: Vec::new(),
            },
            Box::new(|| Err(GreetdError::MissingSocketEnv)),
        )
        .unwrap();
        tx.send(UiCommand::Login {
            username: "jane".into(),
        })
        .unwrap();
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Unavailable(_)
        ));
    }

    #[test]
    fn answer_without_session_is_ignored() {
        let (tx, rx) = demo_worker();
        tx.send(UiCommand::Answer(secret("demo"))).unwrap();
        tx.send(UiCommand::Login {
            username: "jane".into(),
        })
        .unwrap();
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Prompt { .. }
        ));
    }
}
