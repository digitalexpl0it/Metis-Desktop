//! System-wide greeter settings (`/etc/metis/greeter.json`).
//!
//! The greeter runs as the `greeter` user, which has no `~/.config/metis`, so
//! admins configure it here. Every field is optional; a missing or invalid file
//! means defaults.

use std::path::PathBuf;

pub use metis_config::GreeterFile as GreeterConfig;

const CONFIG_PATH: &str = metis_config::GREETER_CONFIG_PATH;

/// Should the code panel embed the IdP's page?
pub fn web_view_enabled(config: &GreeterConfig) -> bool {
    let env_off = std::env::var_os("METIS_GREETER_NO_WEBVIEW").is_some_and(|v| v == "1");
    crate::webview::available() && config.idp_web_view.unwrap_or(true) && !env_off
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
    use metis_config::ThemeMode;

    #[test]
    fn parses_partial_config() {
        let cfg = parse(r#"{"last_user":"jane","theme":"light"}"#).unwrap();
        assert_eq!(cfg.last_user.as_deref(), Some("jane"));
        assert_eq!(cfg.theme, Some(ThemeMode::Light));
        assert!(cfg.default_session.is_none());
    }

    #[test]
    fn web_view_can_be_turned_off() {
        let cfg = parse(r#"{"idp_web_view":false}"#).unwrap();
        assert!(!web_view_enabled(&cfg));
    }

    #[test]
    fn empty_object_is_default() {
        assert_eq!(parse("{}").unwrap(), GreeterConfig::default());
    }
}
