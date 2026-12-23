//! System-wide greeter settings (`/etc/metis/greeter.json`).
//!
//! The greeter runs as the `greeter` user, which has no `~/.config/metis`, so
//! admins configure it here. Every field is optional; a missing or invalid file
//! means defaults.

use std::path::PathBuf;

use metis_config::ThemeMode;
use serde::Deserialize;

const CONFIG_PATH: &str = "/etc/metis/greeter.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct GreeterConfig {
    /// Session command, e.g. `"metis-session"`.
    pub default_session: Option<String>,
    /// Username preselected in the user list.
    pub last_user: Option<String>,
    /// `light` / `dark` / `system` (defaults to the Metis UI default).
    pub theme: Option<ThemeMode>,
    /// Wallpaper image path (defaults to the bundled Metis wallpaper).
    pub wallpaper: Option<PathBuf>,
}

fn config_path() -> PathBuf {
    std::env::var_os("METIS_GREETER_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(CONFIG_PATH))
}

pub fn parse(text: &str) -> Result<GreeterConfig, serde_json::Error> {
    serde_json::from_str(text)
}

pub fn load() -> GreeterConfig {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).unwrap_or_else(|err| {
            tracing::warn!(path = %path.display(), %err, "invalid greeter config; using defaults");
            GreeterConfig::default()
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => GreeterConfig::default(),
        Err(err) => {
            tracing::warn!(path = %path.display(), %err, "cannot read greeter config");
            GreeterConfig::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_partial_config() {
        let cfg = parse(r#"{"last_user":"jane","theme":"light"}"#).unwrap();
        assert_eq!(cfg.last_user.as_deref(), Some("jane"));
        assert_eq!(cfg.theme, Some(ThemeMode::Light));
        assert!(cfg.default_session.is_none());
    }

    #[test]
    fn empty_object_is_default() {
        assert_eq!(parse("{}").unwrap(), GreeterConfig::default());
    }
}
