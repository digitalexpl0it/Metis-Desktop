//! The two lines of `/etc/greetd/config.toml` that matter here: which
//! greeter runs (`[default_session] command`) and which PAM service greetd
//! authenticates against (`[general] service`, default `greetd`).
//!
//! Only the `service` line is ever edited (opt-in), everything else is kept
//! byte for byte, so a hand-written config survives.

use serde::{Deserialize, Serialize};

use crate::GREETER_SERVICE;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GreetdHookup {
    /// `config.toml` exists.
    pub present: bool,
    /// The default session runs `metis-greeter`.
    pub runs_metis_greeter: bool,
    /// `[default_session] command`, when present.
    pub command: Option<String>,
    /// `[general] service` (greetd's default is `greetd`).
    pub service: Option<String>,
}

impl GreetdHookup {
    /// greetd authenticates with `/etc/pam.d/metis-greeter`.
    pub fn uses_metis_service(&self) -> bool {
        self.service.as_deref() == Some(GREETER_SERVICE)
    }
}

fn section(line: &str) -> Option<&str> {
    let line = line.trim();
    line.strip_prefix('[')?.strip_suffix(']').map(str::trim)
}

fn key_value(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    let value = value.split('#').next().unwrap_or_default().trim();
    Some((key.trim(), value.trim_matches(['"', '\''])))
}

pub fn inspect(text: &str) -> GreetdHookup {
    let mut hookup = GreetdHookup {
        present: true,
        ..GreetdHookup::default()
    };
    let mut current = "";
    for line in text.lines() {
        if let Some(name) = section(line) {
            current = name;
            continue;
        }
        match (current, key_value(line)) {
            ("default_session", Some(("command", cmd))) => {
                hookup.runs_metis_greeter = cmd.contains("metis-greeter");
                hookup.command = Some(cmd.to_string());
            }
            ("general", Some(("service", service))) => {
                hookup.service = Some(service.to_string());
            }
            _ => {}
        }
    }
    hookup
}

/// `[terminal] vt` when it is a VT number, `next` or `current`.
pub fn terminal_vt(text: &str) -> Option<String> {
    let mut current = "";
    for line in text.lines() {
        if let Some(name) = section(line) {
            current = name;
            continue;
        }
        if current == "terminal"
            && let Some(("vt", vt)) = key_value(line)
            && (matches!(vt, "next" | "current")
                || (!vt.is_empty() && vt.len() <= 3 && vt.bytes().all(|b| b.is_ascii_digit())))
        {
            return Some(vt.to_string());
        }
    }
    None
}

/// `text` with `[default_session] command = "<command>"`. Other lines stay
/// byte for byte. Missing command or section is appended.
pub fn with_command(text: &str, command: &str) -> String {
    let wanted = format!("command = \"{command}\"");
    let has_line = inspect(text).command.is_some();
    let mut out = Vec::new();
    let mut current = String::new();
    let mut done = false;
    let mut session_seen = false;
    for line in text.lines() {
        if let Some(name) = section(line) {
            current = name.to_string();
            session_seen |= current == "default_session";
            out.push(line.to_string());
            if current == "default_session" && !has_line && !done {
                out.push(wanted.clone());
                done = true;
            }
            continue;
        }
        if current == "default_session" && matches!(key_value(line), Some(("command", _))) {
            if !done {
                out.push(wanted.clone());
                done = true;
            }
            continue;
        }
        out.push(line.to_string());
    }
    if !done {
        if !session_seen {
            if out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push("[default_session]".into());
        }
        out.push(wanted);
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

/// `text` with `[general] service = "<service>"`, adding the line or the
/// section when missing.
pub fn with_service(text: &str, service: &str) -> String {
    let wanted = format!("service = \"{service}\"");
    let has_line = inspect(text).service.is_some();
    let mut out = Vec::new();
    let mut current = String::new();
    let mut done = false;
    let mut general_seen = false;
    for line in text.lines() {
        if let Some(name) = section(line) {
            current = name.to_string();
            general_seen |= current == "general";
            out.push(line.to_string());
            if current == "general" && !has_line && !done {
                out.push(wanted.clone());
                done = true;
            }
            continue;
        }
        if current == "general" && matches!(key_value(line), Some(("service", _))) {
            if !done {
                out.push(wanted.clone());
                done = true;
            }
            continue;
        }
        out.push(line.to_string());
    }
    if !done {
        if !general_seen {
            if out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push("[general]".into());
        }
        out.push(wanted);
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"[terminal]
vt = 1

[default_session]
command = "cage -s -- metis-greeter"
user = "greeter"

[general]
# PAM service
service = "greetd"
"#;

    #[test]
    fn inspects() {
        let hookup = inspect(EXAMPLE);
        assert!(hookup.runs_metis_greeter);
        assert_eq!(hookup.command.as_deref(), Some("cage -s -- metis-greeter"));
        assert_eq!(hookup.service.as_deref(), Some("greetd"));
        assert!(!hookup.uses_metis_service());
        let other = inspect("[default_session]\ncommand = \"tuigreet\"\n");
        assert!(!other.runs_metis_greeter);
        assert_eq!(other.service, None);
    }

    #[test]
    fn reads_the_vt() {
        assert_eq!(terminal_vt(EXAMPLE).as_deref(), Some("1"));
        assert_eq!(
            terminal_vt("[terminal]\nvt = 7 # tty7\n").as_deref(),
            Some("7")
        );
        assert_eq!(
            terminal_vt("[terminal]\nvt = \"next\"\n").as_deref(),
            Some("next")
        );
        assert_eq!(terminal_vt("[terminal]\nvt = \"$(reboot)\"\n"), None);
        assert_eq!(terminal_vt("[general]\nvt = 2\n"), None, "wrong section");
    }

    #[test]
    fn edits_only_the_command_line() {
        let edited = with_command(EXAMPLE, "cage -s -- /usr/bin/metis-greeter");
        assert_eq!(
            edited,
            EXAMPLE.replace(
                "command = \"cage -s -- metis-greeter\"",
                "command = \"cage -s -- /usr/bin/metis-greeter\""
            )
        );
        assert!(inspect(&edited).runs_metis_greeter);
        assert_eq!(
            with_command(&edited, "cage -s -- /usr/bin/metis-greeter"),
            edited,
            "idempotent"
        );
        assert!(edited.contains("user = \"greeter\""));
        assert!(edited.contains("service = \"greetd\""));
    }

    #[test]
    fn edits_only_the_service_line() {
        let edited = with_service(EXAMPLE, GREETER_SERVICE);
        assert_eq!(
            edited,
            EXAMPLE.replace("service = \"greetd\"", "service = \"metis-greeter\"")
        );
        assert!(inspect(&edited).uses_metis_service());
        assert_eq!(with_service(&edited, GREETER_SERVICE), edited, "idempotent");
    }

    #[test]
    fn adds_line_or_section() {
        let no_line = "[general]\nfoo = 1\n\n[default_session]\ncommand = \"metis-greeter\"\n";
        let edited = with_service(no_line, GREETER_SERVICE);
        assert!(inspect(&edited).uses_metis_service(), "{edited}");
        assert!(edited.contains("foo = 1"));

        let no_section = "[default_session]\ncommand = \"metis-greeter\"\n";
        let edited = with_service(no_section, GREETER_SERVICE);
        assert!(
            edited.ends_with("\n\n[general]\nservice = \"metis-greeter\"\n"),
            "{edited}"
        );
        assert!(inspect(&edited).uses_metis_service());
    }
}
