//! Session startup applications (`~/.config/metis/startup.json`).
//!
//! Empty by default. Entries are desktop app ids only (no free-form command
//! lines). The compositor resolves Exec from XDG `.desktop` files and spawns
//! argv-only after the shell is up.
//!
//! The one exception is entries a sandboxed app requested through the
//! Background portal (`portal`): those launch with the app's requested command
//! line, always wrapped in `flatpak run` so they stay inside the sandbox.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::widget_ext::is_safe_launch_id;

const MAX_ENTRIES: usize = 64;
const MAX_DELAY_SECS: u32 = 120;
const MAX_PORTAL_ARGS: usize = 32;
const MAX_PORTAL_ARG_BYTES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartupEntry {
    /// Desktop file id, e.g. `firefox.desktop` or `org.mozilla.firefox`.
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Extra delay after the compositor's base startup wait (0–120 s).
    #[serde(default)]
    pub delay_seconds: u32,
    /// Set when a Flatpak app enabled autostart through the Background portal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portal: Option<PortalAutostart>,
}

/// Autostart requested by a sandboxed app (`org.freedesktop.portal.Background`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortalAutostart {
    /// Flatpak application id (reverse-DNS), e.g. `org.telegram.desktop`.
    pub app_id: String,
    /// Command line inside the sandbox; `commandline[0]` is the program.
    pub commandline: Vec<String>,
    /// The app asked to be started through D-Bus activation.
    #[serde(default)]
    pub dbus_activatable: bool,
}

/// Validate a Flatpak application id: 3+ dot-separated elements of
/// `[A-Za-z0-9_-]` (not starting with a digit), at most 255 bytes.
pub fn is_valid_flatpak_app_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 255 {
        return false;
    }
    let parts: Vec<&str> = id.split('.').collect();
    parts.len() >= 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && !p.starts_with(|c: char| c.is_ascii_digit())
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
}

/// Validate a portal autostart request. Returns the cleaned value, or `None`
/// when the app id or command line is unsafe (fail closed).
pub fn sanitize_portal_autostart(p: &PortalAutostart) -> Option<PortalAutostart> {
    let app_id = p.app_id.trim();
    if !is_valid_flatpak_app_id(app_id) {
        return None;
    }
    let cmd = p.commandline.first()?;
    if cmd.is_empty() || cmd.starts_with('-') {
        return None;
    }
    if p.commandline.len() > MAX_PORTAL_ARGS
        || p.commandline
            .iter()
            .any(|a| a.len() > MAX_PORTAL_ARG_BYTES || a.contains(['\0', '\n', '\r']))
    {
        return None;
    }
    Some(PortalAutostart {
        app_id: app_id.to_string(),
        commandline: p.commandline.clone(),
        dbus_activatable: p.dbus_activatable,
    })
}

/// Sandboxed launch argv for a portal autostart entry:
/// `flatpak run --command=<cmd> <app_id> <args…>`.
pub fn portal_autostart_argv(p: &PortalAutostart) -> Option<Vec<String>> {
    let p = sanitize_portal_autostart(p)?;
    let mut argv = vec![
        "flatpak".to_string(),
        "run".to_string(),
        format!("--command={}", p.commandline[0]),
        p.app_id.clone(),
    ];
    argv.extend(p.commandline[1..].iter().cloned());
    Some(argv)
}

/// Desktop id under which a portal autostart entry is stored.
pub fn portal_entry_id(app_id: &str) -> String {
    format!("{app_id}.desktop")
}

/// Add or update a portal autostart entry. An existing entry for the same app
/// keeps the user's `enabled` / `delay_seconds`. Returns whether `cfg` changed.
pub fn upsert_portal_autostart(cfg: &mut StartupConfig, request: &PortalAutostart) -> bool {
    let Some(request) = sanitize_portal_autostart(request) else {
        return false;
    };
    let id = portal_entry_id(&request.app_id);
    if let Some(entry) = cfg.entries.iter_mut().find(|e| e.id == id) {
        if entry.portal.as_ref() == Some(&request) {
            return false;
        }
        entry.portal = Some(request);
        return true;
    }
    if cfg.entries.len() >= MAX_ENTRIES {
        return false;
    }
    cfg.entries.push(StartupEntry {
        id,
        enabled: true,
        delay_seconds: 0,
        portal: Some(request),
    });
    true
}

/// Drop the portal request for `app_id`. An entry the user added by hand (no
/// `portal`) stays. Returns whether `cfg` changed.
pub fn remove_portal_autostart(cfg: &mut StartupConfig, app_id: &str) -> bool {
    let id = portal_entry_id(app_id.trim());
    let before = cfg.entries.len();
    cfg.entries.retain(|e| !(e.id == id && e.portal.is_some()));
    cfg.entries.len() != before
}

/// Load, modify and save `startup.json` while holding an exclusive lock on
/// `startup.json.lock`, so the portal and Settings never overwrite each
/// other's changes. `edit` returns whether it changed anything; the file is
/// only written when it did.
pub fn update_startup_config_locked(
    edit: impl FnOnce(&mut StartupConfig) -> bool,
) -> std::io::Result<bool> {
    super::ensure_config_dirs()?;
    let lock_path = startup_config_path().with_extension("json.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)?;
    lock.lock()?;
    let mut cfg = load_startup_config();
    let changed = edit(&mut cfg);
    if changed {
        save_startup_config(&cfg)?;
    }
    lock.unlock()?;
    Ok(changed)
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartupConfig {
    /// Master switch — when false, no startup apps launch.
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub entries: Vec<StartupEntry>,
}

impl Default for StartupConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            entries: Vec::new(),
        }
    }
}

pub fn startup_config_path() -> PathBuf {
    super::config_dir().join("startup.json")
}

pub fn load_startup_config() -> StartupConfig {
    let path = startup_config_path();
    if path.exists()
        && let Ok(text) = std::fs::read_to_string(&path)
    {
        match serde_json::from_str::<StartupConfig>(&text) {
            Ok(cfg) => return sanitize_startup_config(cfg),
            Err(err) => tracing::warn!(%err, "startup.json parse failed — using defaults"),
        }
    }
    StartupConfig::default()
}

pub fn save_startup_config(cfg: &StartupConfig) -> std::io::Result<()> {
    super::ensure_config_dirs()?;
    let clean = sanitize_startup_config(cfg.clone());
    crate::persist::write_json_atomic(&startup_config_path(), &clean)
}

/// Drop invalid ids, clamp delays, dedupe by id (first wins), cap list length.
pub fn sanitize_startup_config(mut cfg: StartupConfig) -> StartupConfig {
    let mut seen = std::collections::HashSet::new();
    cfg.entries.retain(|e| {
        let id = e.id.trim();
        is_safe_launch_id(id) && seen.insert(id.to_string())
    });
    for e in &mut cfg.entries {
        e.id = e.id.trim().to_string();
        e.delay_seconds = e.delay_seconds.min(MAX_DELAY_SECS);
        // A portal request must be valid and belong to this entry's app.
        e.portal = e
            .portal
            .as_ref()
            .and_then(sanitize_portal_autostart)
            .filter(|p| portal_entry_id(&p.app_id) == e.id);
    }
    if cfg.entries.len() > MAX_ENTRIES {
        cfg.entries.truncate(MAX_ENTRIES);
    }
    cfg
}

/// Resolve a desktop app id to an argv vector (field codes stripped). No shell.
pub fn resolve_desktop_launch_argv(id: &str) -> Option<Vec<String>> {
    let id = id.trim();
    if !is_safe_launch_id(id) {
        return None;
    }
    let path = find_desktop_file_for_id(id)?;
    let exec = read_desktop_exec(&path)?;
    let argv = clean_exec_argv(&exec);
    if argv.is_empty() {
        return None;
    }
    if is_stub_exec(&argv[0]) {
        return None;
    }
    Some(argv)
}

/// Locate a `.desktop` file for `id` (with or without `.desktop` suffix).
pub fn find_desktop_file_for_id(id: &str) -> Option<PathBuf> {
    find_desktop_file(id)
}

/// XDG applications directories used for desktop-file lookup (session restore).
pub fn applications_dirs_for_lookup() -> Vec<PathBuf> {
    applications_dirs()
}

fn find_desktop_file(id: &str) -> Option<PathBuf> {
    let candidates = desktop_name_candidates(id);
    for dir in applications_dirs() {
        for name in &candidates {
            let path = dir.join(name);
            if path.is_file() {
                return Some(path);
            }
            // Flatpak / vendor subdirs: applications/foo/bar.desktop
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        let nested = p.join(name);
                        if nested.is_file() {
                            return Some(nested);
                        }
                    }
                }
            }
        }
    }
    None
}

fn desktop_name_candidates(id: &str) -> Vec<String> {
    let mut out = Vec::new();
    out.push(id.to_string());
    if !id.ends_with(".desktop") {
        out.push(format!("{id}.desktop"));
    }
    out
}

fn applications_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = std::env::var("XDG_DATA_HOME") {
        if !home.is_empty() {
            dirs.push(PathBuf::from(home).join("applications"));
        }
    } else if let Ok(home) = std::env::var("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    let data_dirs =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    for dir in data_dirs.split(':').filter(|s| !s.is_empty()) {
        dirs.push(PathBuf::from(dir).join("applications"));
    }
    // Common Flatpak export roots (also often on XDG_DATA_DIRS in Metis sessions).
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/flatpak/exports/share/applications"));
    }
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs
}

fn read_desktop_exec(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut in_desktop = false;
    let mut exec = None;
    let mut try_exec = None;
    let mut hidden = false;
    let mut no_display = false;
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
        if let Some(rest) = line.strip_prefix("Exec=") {
            exec = Some(unescape_desktop(rest));
        } else if let Some(rest) = line.strip_prefix("TryExec=") {
            try_exec = Some(unescape_desktop(rest.trim()));
        } else if let Some(rest) = line.strip_prefix("Hidden=") {
            hidden = rest.eq_ignore_ascii_case("true");
        } else if let Some(rest) = line.strip_prefix("NoDisplay=") {
            no_display = rest.eq_ignore_ascii_case("true");
        }
    }
    if hidden || no_display {
        // Still allow explicit user startup picks of NoDisplay helpers; only skip Hidden.
        if hidden {
            return None;
        }
    }
    if let Some(te) = try_exec
        && !try_exec_ok(&te)
    {
        return None;
    }
    exec.filter(|s| !s.trim().is_empty())
}

fn unescape_desktop(s: &str) -> String {
    // Desktop Entry spec: \s \n \t \r \\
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

fn try_exec_ok(te: &str) -> bool {
    let te = te.trim();
    if te.is_empty() {
        return true;
    }
    if te.contains('/') {
        return Path::new(te).is_file();
    }
    binary_on_path(te)
}

fn binary_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(name);
        candidate.is_file()
    })
}

fn clean_exec_argv(exec: &str) -> Vec<String> {
    split_exec(exec)
        .into_iter()
        .filter(|tok| !(tok.len() == 2 && tok.starts_with('%')))
        .collect()
}

/// Minimal argv split for Exec= lines (handles double quotes; no shell expansion).
fn split_exec(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quote = !in_quote,
            '\\' if in_quote => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() && !in_quote => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_stub_exec(program: &str) -> bool {
    matches!(program, "false" | "/usr/bin/false" | "/bin/false")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_drops_bad_ids() {
        let cfg = StartupConfig {
            enabled: true,
            entries: vec![
                StartupEntry {
                    id: "firefox.desktop".into(),
                    enabled: true,
                    delay_seconds: 999,
                    portal: None,
                },
                StartupEntry {
                    id: "../evil".into(),
                    enabled: true,
                    delay_seconds: 0,
                    portal: None,
                },
                StartupEntry {
                    id: "firefox.desktop".into(),
                    enabled: false,
                    delay_seconds: 0,
                    portal: None,
                },
            ],
        };
        let clean = sanitize_startup_config(cfg);
        assert_eq!(clean.entries.len(), 1);
        assert_eq!(clean.entries[0].id, "firefox.desktop");
        assert_eq!(clean.entries[0].delay_seconds, MAX_DELAY_SECS);
    }

    #[test]
    fn sanitize_is_idempotent() {
        let cfg = StartupConfig {
            enabled: true,
            entries: vec![
                StartupEntry {
                    id: "  org.mozilla.firefox  ".into(),
                    enabled: true,
                    delay_seconds: 999,
                    portal: None,
                },
                StartupEntry {
                    id: "../evil".into(),
                    enabled: true,
                    delay_seconds: 0,
                    portal: None,
                },
                StartupEntry {
                    id: "org.mozilla.firefox".into(),
                    enabled: false,
                    delay_seconds: 1,
                    portal: None,
                },
            ],
        };
        let once = sanitize_startup_config(cfg);
        let twice = sanitize_startup_config(once.clone());
        assert_eq!(once, twice);
        assert_eq!(once.entries.len(), 1);
        assert_eq!(once.entries[0].id, "org.mozilla.firefox");
        assert_eq!(once.entries[0].delay_seconds, MAX_DELAY_SECS);
    }

    fn telegram() -> PortalAutostart {
        PortalAutostart {
            app_id: "org.telegram.desktop".into(),
            commandline: vec!["telegram-desktop".into(), "-startintray".into()],
            dbus_activatable: false,
        }
    }

    #[test]
    fn flatpak_app_id_validation() {
        assert!(is_valid_flatpak_app_id("org.telegram.desktop"));
        assert!(is_valid_flatpak_app_id("com.valvesoftware.Steam"));
        assert!(is_valid_flatpak_app_id("io.github.foo_bar.App-1"));
        assert!(!is_valid_flatpak_app_id("org.telegram"));
        assert!(!is_valid_flatpak_app_id("org..telegram.desktop"));
        assert!(!is_valid_flatpak_app_id("org.1telegram.desktop"));
        assert!(!is_valid_flatpak_app_id("org/telegram/desktop"));
        assert!(!is_valid_flatpak_app_id(""));
    }

    #[test]
    fn portal_argv_stays_in_flatpak_sandbox() {
        let argv = portal_autostart_argv(&telegram()).expect("valid");
        assert_eq!(
            argv,
            vec![
                "flatpak",
                "run",
                "--command=telegram-desktop",
                "org.telegram.desktop",
                "-startintray"
            ]
        );
    }

    #[test]
    fn portal_rejects_unsafe_commandlines() {
        let mut p = telegram();
        p.commandline = vec![];
        assert!(sanitize_portal_autostart(&p).is_none());
        p.commandline = vec!["--filesystem=host".into()];
        assert!(sanitize_portal_autostart(&p).is_none());
        p.commandline = vec!["app".into(), "a\nb".into()];
        assert!(sanitize_portal_autostart(&p).is_none());
        p.commandline = vec!["app".into(); MAX_PORTAL_ARGS + 1];
        assert!(sanitize_portal_autostart(&p).is_none());
        p.commandline = vec!["app".into(), "x".repeat(MAX_PORTAL_ARG_BYTES + 1)];
        assert!(sanitize_portal_autostart(&p).is_none());
        let mut bad_id = telegram();
        bad_id.app_id = "evil".into();
        assert!(sanitize_portal_autostart(&bad_id).is_none());
    }

    #[test]
    fn upsert_keeps_user_choices_and_remove_keeps_manual_entries() {
        let mut cfg = StartupConfig::default();
        assert!(upsert_portal_autostart(&mut cfg, &telegram()));
        assert!(!upsert_portal_autostart(&mut cfg, &telegram()));
        cfg.entries[0].enabled = false;
        cfg.entries[0].delay_seconds = 10;
        let mut changed = telegram();
        changed.commandline.push("--quiet".into());
        assert!(upsert_portal_autostart(&mut cfg, &changed));
        assert_eq!(cfg.entries.len(), 1);
        assert!(!cfg.entries[0].enabled);
        assert_eq!(cfg.entries[0].delay_seconds, 10);

        assert!(remove_portal_autostart(&mut cfg, "org.telegram.desktop"));
        assert!(cfg.entries.is_empty());

        cfg.entries.push(StartupEntry {
            id: "org.telegram.desktop.desktop".into(),
            enabled: true,
            delay_seconds: 0,
            portal: None,
        });
        assert!(!remove_portal_autostart(&mut cfg, "org.telegram.desktop"));
        assert_eq!(cfg.entries.len(), 1);
    }

    #[test]
    fn sanitize_drops_mismatched_or_bad_portal_and_converges() {
        let mut cfg = StartupConfig::default();
        upsert_portal_autostart(&mut cfg, &telegram());
        cfg.entries.push(StartupEntry {
            id: "firefox.desktop".into(),
            enabled: true,
            delay_seconds: 0,
            portal: Some(telegram()),
        });
        let once = sanitize_startup_config(cfg);
        assert!(once.entries[0].portal.is_some());
        assert!(once.entries[1].portal.is_none());
        assert_eq!(sanitize_startup_config(once.clone()), once);
        let json = serde_json::to_string(&once.entries[1]).expect("json");
        assert!(
            !json.contains("portal"),
            "manual entries omit the field: {json}"
        );
    }

    #[test]
    fn split_exec_strips_field_codes() {
        let argv = clean_exec_argv("firefox %u --new-window");
        assert_eq!(argv, vec!["firefox", "--new-window"]);
    }
}
