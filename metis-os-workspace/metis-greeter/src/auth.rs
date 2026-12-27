//! Auth worker thread: owns the greetd connection so blocking socket I/O never
//! touches the GTK main loop. The UI sends [`UiCommand`]s and receives
//! [`UiEvent`]s on an async channel.
//!
//! PAM messages starting with `METIS-AUTH/1` (from `pam_metis ui=metis`) are
//! decoded here into typed events; the method chosen on the login card
//! answers `select_method` without a second step, and the device-flow prompt
//! is acknowledged at once so `pam_metis` starts polling while the panel
//! shows the code. Cancelling mid-poll uses a shared flag, because the worker
//! is busy relaying `waiting` messages and cannot read the command queue.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use metis_protocol::auth_prompt::{self, AuthAnswer, AuthPrompt, DeviceAction};
use metis_protocol::greetd::{
    AuthMessageType, GreetdClient, GreetdError, GreetdErrorType, GreetdRequest, GreetdResponse,
};
use zeroize::{Zeroize, Zeroizing};

use crate::backend::{Backend, DemoBackend};

pub enum UiCommand {
    /// Start a login for `username`; `method` answers `select_method`.
    Login {
        username: String,
        method: Option<String>,
        session_cmd: Vec<String>,
        session_env: Vec<String>,
    },
    /// Answer the current prompt (`None` acknowledges / skips).
    Answer(Option<Zeroizing<String>>),
    /// Abort the in-progress login.
    Cancel,
}

/// The device-flow step `pam_metis` is waiting on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCode {
    pub url: String,
    pub url_complete: Option<String>,
    pub code: String,
    pub expires_in: u64,
    pub idp_label: Option<String>,
}

impl DeviceCode {
    /// URL for the QR code (code prefilled when the IdP supports it).
    pub fn open_url(&self) -> &str {
        self.url_complete.as_deref().unwrap_or(&self.url)
    }
}

/// Greeter authorize-page step. PAM keeps the PKCE verifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserSignIn {
    pub url: String,
    pub redirect_uri: String,
    pub expires_in: u64,
    pub idp_label: Option<String>,
    pub login_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEvent {
    /// PAM wants input; `secret` hides it.
    Prompt { secret: bool, text: String },
    /// PAM info / error text (already acknowledged by the worker).
    Message { error: bool, text: String },
    /// `pam_metis` asks for a method the card did not preselect.
    SelectMethod {
        methods: Vec<String>,
        default: Option<String>,
    },
    /// Show the URL / code / QR panel; polling has started.
    DeviceFlow(DeviceCode),
    /// Open the IdP authorize page; PAM waits for the redirect.
    BrowserSignIn(BrowserSignIn),
    /// Still waiting for approval in the browser.
    Waiting { seconds_left: Option<u64> },
    /// A legal banner the user must acknowledge (answer with any text).
    Banner { title: String, body: String },
    /// Sent once per [`UiCommand::Cancel`], after every event of the
    /// cancelled attempt; the UI drops events until it arrives.
    Cancelled,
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

/// Handle the UI uses to talk to the worker.
#[derive(Clone)]
pub struct WorkerHandle {
    commands: mpsc::Sender<UiCommand>,
    cancel: Arc<AtomicBool>,
}

impl WorkerHandle {
    pub fn send(&self, cmd: UiCommand) -> Result<(), mpsc::SendError<UiCommand>> {
        if matches!(cmd, UiCommand::Cancel) {
            self.cancel.store(true, Ordering::SeqCst);
        }
        self.commands.send(cmd)
    }
}

type MakeBackend = Box<dyn Fn() -> Result<Box<dyn Backend>, GreetdError> + Send>;

/// How the answer to the pending prompt is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    /// Plain PAM prompt: the text as typed.
    Raw,
    /// `select_method`: `{"method": …}`.
    Method,
    /// `banner`: `{"ack": true}`.
    Ack,
}

struct Worker {
    make_backend: MakeBackend,
    backend: Option<Box<dyn Backend>>,
    in_session: bool,
    session_cmd: Vec<String>,
    session_env: Vec<String>,
    events: async_channel::Sender<UiEvent>,
    cancel: Arc<AtomicBool>,
    username: String,
    method: Option<String>,
    expect: Expect,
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

    fn respond(&mut self, answer: Option<String>) -> Result<GreetdResponse, GreetdError> {
        let mut req = GreetdRequest::PostAuthMessageResponse { response: answer };
        let resp = self.request(&req);
        if let GreetdRequest::PostAuthMessageResponse {
            response: Some(secret),
        } = &mut req
        {
            secret.zeroize();
        }
        resp
    }

    fn handle(&mut self, cmd: UiCommand) {
        match cmd {
            UiCommand::Login {
                username,
                method,
                session_cmd,
                session_env,
            } => {
                self.cancel();
                self.cancel.store(false, Ordering::SeqCst);
                self.username.clone_from(&username);
                self.method = method;
                if !session_cmd.is_empty() {
                    self.session_cmd = session_cmd;
                    self.session_env = session_env;
                }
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
                let encoded = match (self.expect, answer) {
                    (Expect::Raw, answer) => answer.map(|a| a.as_str().to_owned()),
                    (Expect::Method, Some(method)) => {
                        self.method = Some(method.as_str().to_owned());
                        Some(AuthAnswer::Method(method.as_str().to_owned()).encode())
                    }
                    (Expect::Ack, Some(_)) => Some(AuthAnswer::Ack(true).encode()),
                    (_, None) => Some(AuthAnswer::CANCEL.encode()),
                };
                self.expect = Expect::Raw;
                let resp = self.respond(encoded);
                self.drive(resp);
            }
            UiCommand::Cancel => {
                self.cancel();
                self.cancel.store(false, Ordering::SeqCst);
                self.emit(UiEvent::Cancelled);
            }
        }
    }

    /// The UI pressed Cancel while we were relaying messages. The queued
    /// [`UiCommand::Cancel`] then reports [`UiEvent::Cancelled`] exactly once.
    fn cancelled_midway(&mut self) -> bool {
        if !self.cancel.load(Ordering::SeqCst) {
            return false;
        }
        self.cancel();
        true
    }

    /// Follow greetd responses until input is needed or the attempt ends.
    fn drive(&mut self, mut resp: Result<GreetdResponse, GreetdError>) {
        loop {
            if self.cancelled_midway() {
                return;
            }
            match resp {
                Ok(GreetdResponse::AuthMessage {
                    auth_message_type,
                    auth_message,
                }) => match self.on_message(auth_message_type, &auth_message) {
                    Next::Respond(answer) => resp = self.respond(answer),
                    Next::WaitForUi => return,
                },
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

    fn on_message(&mut self, kind: AuthMessageType, text: &str) -> Next {
        let expects_input = kind.expects_input();
        let Some(decoded) = auth_prompt::decode(text) else {
            if expects_input {
                self.expect = Expect::Raw;
                self.emit(UiEvent::Prompt {
                    secret: kind == AuthMessageType::Secret,
                    text: text.to_string(),
                });
                return Next::WaitForUi;
            }
            self.emit(UiEvent::Message {
                error: kind == AuthMessageType::Error,
                text: text.to_string(),
            });
            return Next::Respond(None);
        };
        let prompt = match decoded {
            Ok(prompt) => prompt,
            Err(err) => {
                tracing::warn!(%err, "unreadable METIS-AUTH message");
                self.emit(UiEvent::Message {
                    error: true,
                    text: "The sign-in service sent a request this login screen cannot show."
                        .into(),
                });
                return Next::Respond(expects_input.then(|| AuthAnswer::CANCEL.encode()));
            }
        };
        match prompt {
            AuthPrompt::SelectMethod { methods, default } => {
                if let Some(method) = self.method.clone().filter(|m| methods.contains(m)) {
                    return Next::Respond(Some(AuthAnswer::Method(method).encode()));
                }
                self.expect = Expect::Method;
                self.emit(UiEvent::SelectMethod { methods, default });
                Next::WaitForUi
            }
            AuthPrompt::BrowserSignIn {
                url,
                redirect_uri,
                expires_in,
                idp_label,
                login_hint,
            } => {
                self.expect = Expect::Raw;
                self.emit(UiEvent::BrowserSignIn(BrowserSignIn {
                    url,
                    redirect_uri,
                    expires_in,
                    idp_label,
                    login_hint,
                }));
                Next::WaitForUi
            }
            AuthPrompt::DeviceFlow {
                url,
                url_complete,
                code,
                expires_in,
                idp_label,
            } => {
                self.emit(UiEvent::DeviceFlow(DeviceCode {
                    url,
                    url_complete,
                    code,
                    expires_in,
                    idp_label,
                }));
                Next::Respond(Some(AuthAnswer::Action(DeviceAction::Continue).encode()))
            }
            AuthPrompt::Waiting { seconds_left, .. } => {
                self.emit(UiEvent::Waiting { seconds_left });
                Next::Respond(expects_input.then(|| AuthAnswer::CANCEL.encode()))
            }
            AuthPrompt::Username { .. } => {
                Next::Respond(Some(AuthAnswer::Username(self.username.clone()).encode()))
            }
            AuthPrompt::Banner { title, body } => {
                self.expect = Expect::Ack;
                self.emit(UiEvent::Banner { title, body });
                Next::WaitForUi
            }
            AuthPrompt::Secret { label } => {
                self.expect = Expect::Raw;
                self.emit(UiEvent::Prompt {
                    secret: true,
                    text: label,
                });
                Next::WaitForUi
            }
            AuthPrompt::Error { message, .. } => {
                self.emit(UiEvent::Message {
                    error: true,
                    text: message,
                });
                Next::Respond(expects_input.then(|| AuthAnswer::CANCEL.encode()))
            }
            AuthPrompt::TouchKey { message } | AuthPrompt::Unknown { message } => {
                if expects_input {
                    self.expect = Expect::Raw;
                    self.emit(UiEvent::Prompt {
                        secret: kind == AuthMessageType::Secret,
                        text: message,
                    });
                    return Next::WaitForUi;
                }
                self.emit(UiEvent::Message {
                    error: false,
                    text: message,
                });
                Next::Respond(None)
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

enum Next {
    Respond(Option<String>),
    WaitForUi,
}

/// Spawn the worker; returns its handle and the event receiver.
pub fn spawn(
    config: WorkerConfig,
) -> std::io::Result<(WorkerHandle, async_channel::Receiver<UiEvent>)> {
    let make_backend: MakeBackend = if config.demo {
        Box::new(|| {
            Ok(Box::new(
                DemoBackend::new(Duration::from_millis(400)).poll_every(Duration::from_secs(5)),
            ) as Box<dyn Backend>)
        })
    } else {
        Box::new(|| Ok(Box::new(GreetdClient::connect()?) as Box<dyn Backend>))
    };
    spawn_with(config, make_backend)
}

fn spawn_with(
    config: WorkerConfig,
    make_backend: MakeBackend,
) -> std::io::Result<(WorkerHandle, async_channel::Receiver<UiEvent>)> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<UiCommand>();
    let (event_tx, event_rx) = async_channel::unbounded::<UiEvent>();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut worker = Worker {
        make_backend,
        backend: None,
        in_session: false,
        session_cmd: config.session_cmd,
        session_env: config.session_env,
        events: event_tx,
        cancel: cancel.clone(),
        username: String::new(),
        method: None,
        expect: Expect::Raw,
    };
    std::thread::Builder::new()
        .name("metis-greeter-auth".into())
        .spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                worker.handle(cmd);
            }
            worker.cancel();
        })?;
    Ok((
        WorkerHandle {
            commands: cmd_tx,
            cancel,
        },
        event_rx,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_worker() -> (WorkerHandle, async_channel::Receiver<UiEvent>) {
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

    fn login(tx: &WorkerHandle, method: Option<&str>) {
        tx.send(UiCommand::Login {
            username: "jane".into(),
            method: method.map(str::to_string),
            session_cmd: vec!["metis-session".into()],
            session_env: Vec::new(),
        })
        .unwrap();
    }

    #[test]
    fn wrong_then_right_password() {
        let (tx, rx) = demo_worker();
        login(&tx, Some("local"));
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Prompt { secret: true, .. }
        ));
        tx.send(UiCommand::Answer(secret("nope"))).unwrap();
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Failed { auth: true, .. }
        ));

        login(&tx, Some("local"));
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Prompt { .. }
        ));
        tx.send(UiCommand::Answer(secret("demo"))).unwrap();
        assert_eq!(rx.recv_blocking().unwrap(), UiEvent::Starting);
        assert_eq!(rx.recv_blocking().unwrap(), UiEvent::Started);
    }

    #[test]
    fn idp_method_shows_device_flow_then_signs_in() {
        let (tx, rx) = demo_worker();
        login(&tx, Some("okta"));
        let UiEvent::DeviceFlow(code) = rx.recv_blocking().unwrap() else {
            panic!("expected the device-flow panel");
        };
        assert!(code.open_url().starts_with("https://"));
        assert!(!code.code.is_empty());
        let mut waits = 0;
        loop {
            match rx.recv_blocking().unwrap() {
                UiEvent::Waiting { .. } => waits += 1,
                UiEvent::Starting => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(waits > 0);
        assert_eq!(rx.recv_blocking().unwrap(), UiEvent::Started);
    }

    #[test]
    fn no_preselected_method_asks_the_ui() {
        let (tx, rx) = demo_worker();
        login(&tx, None);
        let UiEvent::SelectMethod { methods, .. } = rx.recv_blocking().unwrap() else {
            panic!("expected select_method");
        };
        assert_eq!(methods, ["local", "okta"]);
        tx.send(UiCommand::Answer(secret("local"))).unwrap();
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Prompt { secret: true, .. }
        ));
    }

    #[test]
    fn cancel_during_polling_stops_the_attempt() {
        let (tx, rx) = spawn_with(
            WorkerConfig {
                demo: true,
                session_cmd: vec!["metis-session".into()],
                session_env: Vec::new(),
            },
            Box::new(|| {
                Ok(Box::new(DemoBackend::new(Duration::from_millis(30))) as Box<dyn Backend>)
            }),
        )
        .unwrap();
        login(&tx, Some("okta"));
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::DeviceFlow(_)
        ));
        tx.send(UiCommand::Cancel).unwrap();
        loop {
            match rx.recv_blocking().unwrap() {
                UiEvent::Waiting { .. } => {}
                UiEvent::Cancelled => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        // A new attempt works after a cancel.
        login(&tx, Some("local"));
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Prompt { secret: true, .. }
        ));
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
        login(&tx, None);
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Unavailable(_)
        ));
    }

    #[test]
    fn answer_without_session_is_ignored() {
        let (tx, rx) = demo_worker();
        tx.send(UiCommand::Answer(secret("demo"))).unwrap();
        login(&tx, Some("local"));
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            UiEvent::Prompt { .. }
        ));
    }

    #[test]
    fn plain_and_rich_messages() {
        let (events, rx) = async_channel::unbounded();
        let mut worker = Worker {
            make_backend: Box::new(|| Err(GreetdError::MissingSocketEnv)),
            backend: None,
            in_session: false,
            session_cmd: Vec::new(),
            session_env: Vec::new(),
            events,
            cancel: Arc::new(AtomicBool::new(false)),
            username: "jane@acme.com".into(),
            method: None,
            expect: Expect::Raw,
        };
        assert!(matches!(
            worker.on_message(AuthMessageType::Info, "hello"),
            Next::Respond(None)
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiEvent::Message { error: false, .. }
        ));
        let username = auth_prompt::encode(&AuthPrompt::Username {
            hint: None,
            allowed_domains: Vec::new(),
        })
        .unwrap();
        let Next::Respond(Some(answer)) = worker.on_message(AuthMessageType::Visible, &username)
        else {
            panic!("username is answered automatically");
        };
        assert_eq!(answer, r#"{"username":"jane@acme.com"}"#);
        let Next::Respond(Some(answer)) =
            worker.on_message(AuthMessageType::Visible, "METIS-AUTH/1 not json")
        else {
            panic!("garbage is cancelled");
        };
        assert_eq!(AuthAnswer::parse(&answer), AuthAnswer::CANCEL);
        assert!(matches!(
            rx.try_recv().unwrap(),
            UiEvent::Message { error: true, .. }
        ));
    }
}
