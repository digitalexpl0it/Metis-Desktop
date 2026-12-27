//! Installed desktop sessions the login screen can start.
//!
//! Reads Freedesktop session files from `wayland-sessions` and `xsessions`
//! under the standard data directories. The greeter only launches an `Exec`
//! taken from one of those files.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use metis_config::find_system_binary;

/// Largest session file the greeter will read.
const MAX_SESSION_BYTES: u64 = 64 * 1024;
const LAST_SESSION_FILE: &str = "metis/greeter-session";

/// Wayland or X11 session list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionKind {
    Wayland,
    X11,
}

impl SessionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
        }
    }

    fn session_type(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
        }
    }

    fn dir_name(self) -> &'static str {
        match self {
            Self::Wayland => "wayland-sessions",
            Self::X11 => "xsessions",
        }
    }
}

/// One installed session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// Desktop-file stem, e.g. `metis`.
    pub id: String,
    pub kind: SessionKind,
    pub name: String,
    pub cmd: Vec<String>,
    desktop_names: Vec<String>,
}

impl Session {
    /// Stable key stored as the last selected session.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.id)
    }

    /// Label for the picker. X11 entries are marked so a dual install is clear.
    pub fn label(&self) -> String {
        match self.kind {
            SessionKind::Wayland => self.name.clone(),
            SessionKind::X11 => format!("{} (Xorg)", self.name),
        }
    }

    /// Environment greetd should set for this session.
    pub fn env(&self) -> Vec<String> {
        let desktop = self
            .desktop_names
            .first()
            .cloned()
            .unwrap_or_else(|| self.id.clone());
        let current = if self.desktop_names.is_empty() {
            desktop.clone()
        } else {
            self.desktop_names.join(":")
        };
        vec![
            format!("XDG_SESSION_TYPE={}", self.kind.session_type()),
            format!("XDG_SESSION_DESKTOP={desktop}"),
            format!("XDG_CURRENT_DESKTOP={current}"),
            "XDG_SESSION_CLASS=user".into(),
        ]
    }

    /// Metis desktop, including a session whose command is `metis-session`.
    pub fn is_metis(&self) -> bool {
        self.id == "metis"
            || self
                .cmd
                .first()
                .is_some_and(|bin| bin_stem(bin) == "metis-session")
    }
}

/// Sessions to offer, plus the one selected at start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMenu {
    pub sessions: Vec<Session>,
    pub selected: usize,
    /// `--session` pinned the command; the picker stays hidden.
    pub locked: bool,
}

impl SessionMenu {
    pub fn selected_session(&self) -> Option<&Session> {
        self.sessions.get(self.selected)
    }

    pub fn show_picker(&self) -> bool {
        !self.locked && self.sessions.len() > 1
    }
}

/// Discover sessions and choose the default entry.
pub fn load_menu(
    fallback_cmd: &[String],
    default_session: Option<&str>,
    locked: bool,
) -> SessionMenu {
    if locked {
        let session = session_from_command("custom", fallback_cmd);
        return SessionMenu {
            sessions: vec![session],
            selected: 0,
            locked: true,
        };
    }
    let mut sessions = discover(&session_dirs());
    if sessions.is_empty() {
        sessions.push(session_from_command("metis", fallback_cmd));
    }
    let last = read_last_session();
    let selected = pick_default(&sessions, last.as_deref(), default_session, fallback_cmd);
    SessionMenu {
        sessions,
        selected,
        locked: false,
    }
}

/// Remember the chosen session for the next login screen.
pub fn remember(session: &Session) {
    let Some(path) = last_session_path() else {
        return;
    };
    if let Some(dir) = path.parent()
        && let Err(err) = fs::create_dir_all(dir)
    {
        tracing::debug!(path = %dir.display(), %err, "cannot store last session");
        return;
    }
    if let Err(err) = fs::write(&path, format!("{}\n", session.key())) {
        tracing::debug!(path = %path.display(), %err, "cannot store last session");
    }
}

fn last_session_path() -> Option<PathBuf> {
    if let Some(state) = std::env::var_os("XDG_STATE_HOME") {
        return Some(PathBuf::from(state).join(LAST_SESSION_FILE));
    }
    std::env::var_os("HOME").map(|home| {
        PathBuf::from(home)
            .join(".local/state")
            .join(LAST_SESSION_FILE)
    })
}

fn read_last_session() -> Option<String> {
    let path = last_session_path()?;
    let text = fs::read_to_string(path).ok()?;
    let key = text.trim();
    if key.is_empty() {
        None
    } else {
        Some(key.to_string())
    }
}

fn session_dirs() -> Vec<(SessionKind, PathBuf)> {
    let mut roots = Vec::new();
    if let Some(home) = std::env::var_os("XDG_DATA_HOME") {
        roots.push(PathBuf::from(home));
    } else if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".local/share"));
    }
    match std::env::var_os("XDG_DATA_DIRS") {
        Some(dirs) => {
            for dir in std::env::split_paths(&dirs) {
                if !dir.as_os_str().is_empty() {
                    roots.push(dir);
                }
            }
        }
        None => {
            roots.push(PathBuf::from("/usr/local/share"));
            roots.push(PathBuf::from("/usr/share"));
        }
    }
    for extra in [
        "/usr/local/share",
        "/usr/share",
        "/run/current-system/sw/share",
    ] {
        let path = PathBuf::from(extra);
        if !roots.iter().any(|root| root == &path) {
            roots.push(path);
        }
    }
    let mut dirs = Vec::new();
    for kind in [SessionKind::Wayland, SessionKind::X11] {
        for root in &roots {
            dirs.push((kind, root.join(kind.dir_name())));
        }
    }
    dirs
}

fn discover(dirs: &[(SessionKind, PathBuf)]) -> Vec<Session> {
    let mut sessions = Vec::new();
    let mut seen = HashSet::new();
    for (kind, dir) in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("desktop"))
            .collect();
        files.sort();
        for path in files {
            let Some(session) = read_session_file(&path, *kind) else {
                continue;
            };
            if seen.insert((session.kind, session.id.clone())) {
                sessions.push(session);
            }
        }
    }
    sessions.sort_by(|a, b| {
        b.is_metis()
            .cmp(&a.is_metis())
            .then_with(|| match (a.kind, b.kind) {
                (SessionKind::Wayland, SessionKind::X11) => std::cmp::Ordering::Less,
                (SessionKind::X11, SessionKind::Wayland) => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
    sessions
}

fn read_session_file(path: &Path, kind: SessionKind) -> Option<Session> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SESSION_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let id = path.file_stem()?.to_str()?.to_string();
    if !session_id_ok(&id) {
        return None;
    }
    parse_session(&id, kind, &text)
}

fn session_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Parse one session desktop file. `None` means the session should stay hidden.
pub fn parse_session(id: &str, kind: SessionKind, text: &str) -> Option<Session> {
    let mut in_desktop = false;
    let mut name = None;
    let mut localized = Vec::new();
    let mut exec = None;
    let mut try_exec = None;
    let mut hidden = false;
    let mut no_display = false;
    let mut desktop_names = Vec::new();
    let mut entry_type = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_desktop = line.eq_ignore_ascii_case("[Desktop Entry]");
            continue;
        }
        if !in_desktop {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = unescape_desktop(value);
        match key {
            "Type" => entry_type = Some(value),
            "Name" => name = Some(value),
            "Exec" => exec = Some(value),
            "TryExec" => try_exec = Some(value),
            "Hidden" => hidden = value.eq_ignore_ascii_case("true"),
            "NoDisplay" => no_display = value.eq_ignore_ascii_case("true"),
            "DesktopNames" => {
                desktop_names = value
                    .split(';')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            other if other.starts_with("Name[") && other.ends_with(']') => {
                localized.push((other.to_string(), value));
            }
            _ => {}
        }
    }
    if hidden || no_display {
        return None;
    }
    if entry_type
        .as_deref()
        .is_some_and(|ty| !ty.eq_ignore_ascii_case("Application"))
    {
        return None;
    }
    if let Some(try_exec) = try_exec.as_deref()
        && !try_exec_ok(try_exec)
    {
        return None;
    }
    let cmd = split_exec(exec.as_deref()?)?;
    if cmd.is_empty() || !exec_ok(&cmd) {
        return None;
    }
    let name = localized_name(name, &localized).unwrap_or_else(|| id.to_string());
    Some(Session {
        id: id.to_string(),
        kind,
        name,
        cmd: resolve_cmd(cmd),
        desktop_names,
    })
}

fn session_from_command(id: &str, cmd: &[String]) -> Session {
    let cmd = if cmd.is_empty() {
        vec!["metis-session".into()]
    } else {
        cmd.to_vec()
    };
    let name = if cmd
        .first()
        .is_some_and(|bin| bin_stem(bin) == "metis-session")
    {
        "Metis".into()
    } else {
        cmd.first().cloned().unwrap_or_else(|| "Session".into())
    };
    Session {
        id: id.into(),
        kind: SessionKind::Wayland,
        name,
        cmd: resolve_cmd(cmd),
        desktop_names: vec![id.into()],
    }
}

fn pick_default(
    sessions: &[Session],
    last: Option<&str>,
    default_session: Option<&str>,
    fallback_cmd: &[String],
) -> usize {
    if let Some(last) = last
        && let Some(index) = sessions.iter().position(|session| session.key() == last)
    {
        return index;
    }
    if let Some(wanted) = default_session
        && let Some(index) = sessions
            .iter()
            .position(|session| session_matches(session, wanted))
    {
        return index;
    }
    if let Some(wanted) = fallback_cmd.first()
        && let Some(index) = sessions
            .iter()
            .position(|session| session_matches(session, wanted))
    {
        return index;
    }
    sessions.iter().position(Session::is_metis).unwrap_or(0)
}

fn session_matches(session: &Session, wanted: &str) -> bool {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return false;
    }
    if session.id == wanted || session.key() == wanted {
        return true;
    }
    let stem = bin_stem(wanted.split_whitespace().next().unwrap_or(wanted));
    session.cmd.first().is_some_and(|bin| bin_stem(bin) == stem)
}

fn bin_stem(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}

fn localized_name(name: Option<String>, localized: &[(String, String)]) -> Option<String> {
    let locale = current_locale();
    if !locale.is_empty() {
        let lang = locale.split(['_', '.', '@']).next().unwrap_or(&locale);
        for key in [format!("Name[{locale}]"), format!("Name[{lang}]")] {
            if let Some((_, value)) = localized.iter().find(|(k, _)| k == &key)
                && !value.is_empty()
            {
                return Some(value.clone());
            }
        }
    }
    name.filter(|value| !value.is_empty())
}

fn current_locale() -> String {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() && value != "C" && value != "POSIX" {
                return value.split('.').next().unwrap_or(value).replace('-', "_");
            }
        }
    }
    String::new()
}

fn unescape_desktop(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('s') => out.push(' '),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn try_exec_ok(try_exec: &str) -> bool {
    let try_exec = try_exec.trim();
    if try_exec.is_empty() {
        return true;
    }
    if try_exec.contains('/') {
        return Path::new(try_exec).is_file();
    }
    find_system_binary(try_exec).is_some() || binary_on_path(try_exec)
}

fn binary_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

fn split_exec(exec: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut chars = exec.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    push_exec_arg(&mut args, &current);
                    current.clear();
                }
            }
            other => current.push(other),
        }
    }
    if quoted {
        return None;
    }
    if !current.is_empty() {
        push_exec_arg(&mut args, &current);
    }
    if args.is_empty() { None } else { Some(args) }
}

fn push_exec_arg(args: &mut Vec<String>, raw: &str) {
    if is_field_code(raw) {
        return;
    }
    let cleaned = raw.replace("%%", "%");
    if !cleaned.is_empty() {
        args.push(cleaned);
    }
}

fn is_field_code(arg: &str) -> bool {
    matches!(
        arg,
        "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%i" | "%c" | "%k" | "%v" | "%m"
    )
}

fn exec_ok(cmd: &[String]) -> bool {
    let Some(bin) = cmd.first() else {
        return false;
    };
    if bin.is_empty() || bin.contains('\0') || bin.contains("..") {
        return false;
    }
    if bin.contains('/') {
        Path::new(bin).is_file()
    } else {
        find_system_binary(bin).is_some() || binary_on_path(bin)
    }
}

fn resolve_cmd(mut cmd: Vec<String>) -> Vec<String> {
    if let Some(bin) = cmd.first()
        && !bin.contains('/')
        && let Some(path) = find_system_binary(bin)
        && let Some(resolved) = path.to_str()
    {
        cmd[0] = resolved.to_string();
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    const METIS: &str = "\
[Desktop Entry]
Name=Metis
Name[de]=Metis Desktop
Exec=metis-session
TryExec=metis-session
Type=Application
DesktopNames=Metis
";

    const GNOME: &str = "\
[Desktop Entry]
Name=Ubuntu
Exec=/usr/bin/gnome-session --session=ubuntu
TryExec=/usr/bin/gnome-session
Type=Application
DesktopNames=ubuntu;GNOME
";

    #[test]
    fn parses_exec_and_desktop_names() {
        let session = parse_session("ubuntu", SessionKind::Wayland, GNOME);
        // gnome-session may be absent in CI; then the session stays hidden.
        if Path::new("/usr/bin/gnome-session").is_file() {
            let session = session.expect("ubuntu session");
            assert_eq!(session.cmd, ["/usr/bin/gnome-session", "--session=ubuntu"]);
            assert_eq!(session.label(), "Ubuntu");
            assert!(
                session
                    .env()
                    .iter()
                    .any(|item| item == "XDG_CURRENT_DESKTOP=ubuntu:GNOME")
            );
            assert!(
                session
                    .env()
                    .iter()
                    .any(|item| item == "XDG_SESSION_TYPE=wayland")
            );
        } else {
            assert!(session.is_none());
        }
    }

    #[test]
    fn hides_missing_try_exec_and_quoted_exec_splits() {
        assert!(
            parse_session(
                "missing",
                SessionKind::Wayland,
                "[Desktop Entry]\nName=Missing\nExec=missing-session\nTryExec=definitely-not-a-metis-binary\nType=Application\n",
            )
            .is_none()
        );
        let args = split_exec(r#"/usr/bin/session --name "My Desktop" %u"#).unwrap();
        assert_eq!(args, ["/usr/bin/session", "--name", "My Desktop"]);
    }

    #[test]
    fn prefers_last_then_default_then_metis() {
        let metis = parse_session("metis", SessionKind::Wayland, METIS);
        let metis = match metis {
            Some(session) => session,
            None => session_from_command("metis", &["metis-session".into()]),
        };
        let other = Session {
            id: "sway".into(),
            kind: SessionKind::Wayland,
            name: "Sway".into(),
            cmd: vec!["sway".into()],
            desktop_names: vec!["sway".into()],
        };
        let x11 = Session {
            id: "i3".into(),
            kind: SessionKind::X11,
            name: "i3".into(),
            cmd: vec!["i3".into()],
            desktop_names: vec!["i3".into()],
        };
        assert_eq!(x11.label(), "i3 (Xorg)");
        let sessions = [metis.clone(), other, x11];
        assert_eq!(
            pick_default(&sessions, Some("wayland:sway"), Some("metis-session"), &[]),
            1
        );
        assert_eq!(
            pick_default(
                &sessions,
                None,
                Some("metis-session"),
                &["metis-session".into()]
            ),
            0
        );
        assert_eq!(pick_default(&sessions, None, None, &[]), 0);
        assert!(metis.is_metis());
    }

    #[test]
    fn discover_reads_wayland_and_x11_dirs() {
        let tmp = std::env::temp_dir().join(format!("metis-sessions-{}", std::process::id()));
        let wayland = tmp.join("wayland-sessions");
        let x11 = tmp.join("xsessions");
        fs::create_dir_all(&wayland).unwrap();
        fs::create_dir_all(&x11).unwrap();
        fs::write(
            wayland.join("demo.desktop"),
            "[Desktop Entry]\nName=Demo\nExec=/bin/true\nType=Application\n",
        )
        .unwrap();
        fs::write(
            x11.join("demo.desktop"),
            "[Desktop Entry]\nName=Demo\nExec=/bin/true\nType=Application\n",
        )
        .unwrap();
        fs::write(
            wayland.join("hidden.desktop"),
            "[Desktop Entry]\nName=Hidden\nExec=/bin/true\nHidden=true\nType=Application\n",
        )
        .unwrap();
        let found = discover(&[(SessionKind::Wayland, wayland), (SessionKind::X11, x11)]);
        let _ = fs::remove_dir_all(&tmp);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].kind, SessionKind::Wayland);
        assert_eq!(found[1].label(), "Demo (Xorg)");
    }
}
