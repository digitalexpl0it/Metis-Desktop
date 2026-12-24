//! Safe side of the PAM conversation: classify one message and ask the UI.

use metis_protocol::auth_prompt::{
    self, MAX_FIELD_CHARS, MAX_TEXT_CHARS, PamStyle, sanitize_display, sanitize_multiline,
};
use zeroize::Zeroizing;

use crate::{AuthUi, Cancelled, Info, Prompt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Style {
    Secret,
    Visible,
    Info,
    Error,
}

impl Style {
    fn pam(self) -> PamStyle {
        match self {
            Self::Secret => PamStyle::SecretPrompt,
            Self::Visible => PamStyle::VisiblePrompt,
            Self::Info => PamStyle::Info,
            Self::Error => PamStyle::Error,
        }
    }
}

pub(crate) struct Conversation<'a> {
    ui: &'a mut dyn AuthUi,
    /// Set once the UI cancels, so a later PAM failure reports `Cancelled`.
    pub(crate) cancelled: bool,
}

impl<'a> Conversation<'a> {
    pub(crate) fn new(ui: &'a mut dyn AuthUi) -> Self {
        Self {
            ui,
            cancelled: false,
        }
    }

    /// `Ok(Some(answer))` for prompts, `Ok(None)` for info / error text.
    pub(crate) fn handle(
        &mut self,
        style: Style,
        text: &str,
    ) -> Result<Option<Zeroizing<String>>, Cancelled> {
        let rich = match auth_prompt::decode(text) {
            None => None,
            Some(Ok(prompt)) if prompt.style().is_none_or(|s| s == style.pam()) => Some(prompt),
            Some(Ok(_)) => {
                tracing::warn!(?style, "METIS-AUTH prompt sent with the wrong PAM style");
                return self.fail(style);
            }
            Some(Err(err)) => {
                tracing::warn!(%err, "rejected METIS-AUTH prompt");
                return self.fail(style);
            }
        };
        // Prompt labels stay single-line; info / error text keeps its line
        // breaks (a terminal QR code is laid out in lines).
        let plain = || sanitize_display(text, MAX_FIELD_CHARS);
        let lines = || sanitize_multiline(text, MAX_TEXT_CHARS);
        match style {
            Style::Secret | Style::Visible => {
                let prompt = match (rich, style) {
                    (Some(prompt), _) => Prompt::Metis(prompt),
                    (None, Style::Secret) => Prompt::Secret { label: plain() },
                    (None, _) => Prompt::Visible { label: plain() },
                };
                match self.ui.on_prompt(prompt) {
                    Ok(answer) => Ok(Some(answer)),
                    Err(cancelled) => {
                        self.cancelled = true;
                        Err(cancelled)
                    }
                }
            }
            Style::Info | Style::Error => {
                self.ui.on_info(match (rich, style) {
                    (Some(prompt), _) => Info::Metis(prompt),
                    (None, Style::Info) => Info::Text(lines()),
                    (None, _) => Info::Error(lines()),
                });
                Ok(None)
            }
        }
    }

    /// A bad rich prompt: refuse to answer it, but never abort on info text.
    fn fail(&mut self, style: Style) -> Result<Option<Zeroizing<String>>, Cancelled> {
        match style {
            Style::Secret | Style::Visible => {
                self.cancelled = true;
                Err(Cancelled)
            }
            Style::Info | Style::Error => Ok(None),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::AuthPrompt;

    /// Scripted UI: answers prompts in order, records everything it saw.
    #[derive(Default)]
    pub(crate) struct ScriptUi {
        pub answers: Vec<Result<&'static str, Cancelled>>,
        pub prompts: Vec<Prompt>,
        pub infos: Vec<Info>,
        pub panic_on_prompt: bool,
    }

    impl AuthUi for ScriptUi {
        fn on_prompt(&mut self, prompt: Prompt) -> Result<Zeroizing<String>, Cancelled> {
            assert!(!self.panic_on_prompt, "UI bug");
            self.prompts.push(prompt);
            if self.answers.is_empty() {
                return Err(Cancelled);
            }
            self.answers
                .remove(0)
                .map(|a| Zeroizing::new(a.to_string()))
        }

        fn on_info(&mut self, info: Info) {
            self.infos.push(info);
        }
    }

    #[test]
    fn routes_plain_messages() {
        let mut ui = ScriptUi {
            answers: vec![Ok("hunter2"), Ok("jane")],
            ..Default::default()
        };
        let mut conv = Conversation::new(&mut ui);
        let pw = conv.handle(Style::Secret, "Password: ").unwrap().unwrap();
        assert_eq!(pw.as_str(), "hunter2");
        let user = conv.handle(Style::Visible, "login:").unwrap().unwrap();
        assert_eq!(user.as_str(), "jane");
        assert!(conv.handle(Style::Info, "Touch\nkey").unwrap().is_none());
        assert!(
            conv.handle(Style::Error, "\u{1b}[31mBad")
                .unwrap()
                .is_none()
        );
        assert!(!conv.cancelled);
        assert_eq!(
            ui.prompts,
            vec![
                Prompt::Secret {
                    label: "Password: ".into()
                },
                Prompt::Visible {
                    label: "login:".into()
                }
            ]
        );
        assert_eq!(
            ui.infos,
            vec![Info::Text("Touch\nkey".into()), Info::Error("Bad".into())]
        );
    }

    #[test]
    fn decodes_rich_prompts() {
        let mut ui = ScriptUi {
            answers: vec![Ok(r#"{"method":"okta"}"#)],
            ..Default::default()
        };
        let mut conv = Conversation::new(&mut ui);
        let line = r#"METIS-AUTH/1 {"type":"select_method","methods":["local","okta"]}"#;
        conv.handle(Style::Visible, line).unwrap();
        let waiting = r#"METIS-AUTH/1 {"type":"waiting","message":"Waiting","seconds_left":3}"#;
        conv.handle(Style::Info, waiting).unwrap();
        assert!(matches!(
            ui.prompts[0],
            Prompt::Metis(AuthPrompt::SelectMethod { .. })
        ));
        assert!(matches!(
            ui.infos[0],
            Info::Metis(AuthPrompt::Waiting { .. })
        ));
    }

    #[test]
    fn bad_rich_prompts_cancel_without_asking() {
        for (style, line) in [
            (Style::Visible, "METIS-AUTH/1 {not json"),
            (
                Style::Secret,
                r#"METIS-AUTH/1 {"type":"select_method","methods":[]}"#,
            ),
        ] {
            let mut ui = ScriptUi {
                answers: vec![Ok("x")],
                ..Default::default()
            };
            let mut conv = Conversation::new(&mut ui);
            assert_eq!(conv.handle(style, line), Err(Cancelled));
            assert!(conv.cancelled);
            assert!(ui.prompts.is_empty());
        }
        let mut ui = ScriptUi::default();
        let mut conv = Conversation::new(&mut ui);
        assert_eq!(conv.handle(Style::Info, "METIS-AUTH/1 {bad"), Ok(None));
        assert!(!conv.cancelled && ui.infos.is_empty());
    }

    #[test]
    fn ui_cancel_is_recorded() {
        let mut ui = ScriptUi {
            answers: vec![Err(Cancelled)],
            ..Default::default()
        };
        let mut conv = Conversation::new(&mut ui);
        assert_eq!(conv.handle(Style::Secret, "OTP: "), Err(Cancelled));
        assert!(conv.cancelled);
    }
}
