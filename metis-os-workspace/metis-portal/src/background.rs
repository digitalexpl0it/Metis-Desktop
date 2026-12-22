//! `org.freedesktop.impl.portal.Background` backend.
//!
//! Background runs are always allowed. Autostart requests from Flatpak apps are
//! stored as `portal` entries in `startup.json`; the compositor launches them
//! after sign-in with `flatpak run --command=… <app_id> …`, so the app stays in
//! its sandbox. The xdg-desktop-portal frontend asks the user for consent before
//! it calls `EnableAutostart`, so this backend only records the decision.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ashpd::{
    MaybeAppID, PortalError,
    backend::{
        background::{
            Activity, AppState, AutoStartFlags, Background, BackgroundImpl, BackgroundSignalEmitter,
        },
        request::RequestImpl,
    },
    desktop::HandleToken,
};
use async_trait::async_trait;
use metis_config::{PortalAutostart, StartupConfig};

pub struct MetisBackground;

#[async_trait]
impl RequestImpl for MetisBackground {
    async fn close(&self, _token: HandleToken) {}
}

#[async_trait]
impl BackgroundImpl for MetisBackground {
    async fn get_app_state(&self) -> Result<HashMap<MaybeAppID, AppState>, PortalError> {
        Ok(HashMap::new())
    }

    async fn notify_background(
        &self,
        _token: HandleToken,
        _app_id: MaybeAppID,
        _name: &str,
    ) -> Result<Background, PortalError> {
        Ok(Background::new(Activity::Allow))
    }

    async fn enable_autostart(
        &self,
        app_id: MaybeAppID,
        enable: bool,
        commandline: Vec<String>,
        flags: AutoStartFlags,
    ) -> Result<bool, PortalError> {
        let app_id = match app_id.inner() {
            Ok(id) => id.to_string(),
            Err(raw) => {
                tracing::warn!(app_id = %raw, "background: autostart refused (invalid app id)");
                return Ok(false);
            }
        };
        let change = match autostart_change(
            &app_id,
            enable,
            commandline,
            flags.contains(AutoStartFlags::DBUS_ACTIVATION),
            flatpak_app_installed,
        ) {
            Ok(change) => change,
            Err(reason) => {
                tracing::warn!(%app_id, %reason, "background: autostart refused");
                return Ok(false);
            }
        };
        let result = tokio::task::spawn_blocking(move || {
            metis_config::update_startup_config_locked(|cfg| change.apply(cfg))
        })
        .await
        .map_err(|e| PortalError::Failed(format!("autostart task failed: {e}")))?;
        match result {
            Ok(changed) => {
                tracing::info!(%app_id, enable, changed, "background: autostart updated");
                // The portal reports whether autostart is now enabled.
                Ok(enable)
            }
            Err(e) => {
                tracing::warn!(%app_id, error = %e, "background: could not save startup.json");
                Err(PortalError::Failed(format!(
                    "could not save startup.json: {e}"
                )))
            }
        }
    }

    fn set_signal_emitter(&mut self, _signal_emitter: Arc<dyn BackgroundSignalEmitter>) {}
}

/// What an accepted `EnableAutostart` call does to `startup.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AutostartChange {
    Enable(PortalAutostart),
    Disable(String),
}

impl AutostartChange {
    fn apply(&self, cfg: &mut StartupConfig) -> bool {
        match self {
            Self::Enable(request) => metis_config::upsert_portal_autostart(cfg, request),
            Self::Disable(app_id) => metis_config::remove_portal_autostart(cfg, app_id),
        }
    }
}

/// Decide what to do with an autostart request. Only installed Flatpak apps with
/// a safe command line are accepted; host (unsandboxed) callers have no app id.
fn autostart_change(
    app_id: &str,
    enable: bool,
    commandline: Vec<String>,
    dbus_activatable: bool,
    installed: impl Fn(&str) -> bool,
) -> Result<AutostartChange, &'static str> {
    if !metis_config::is_valid_flatpak_app_id(app_id) {
        return Err("not a Flatpak app id (host apps use Settings → Startup)");
    }
    if !enable {
        return Ok(AutostartChange::Disable(app_id.to_string()));
    }
    if !installed(app_id) {
        return Err("Flatpak app is not installed");
    }
    let request = PortalAutostart {
        app_id: app_id.to_string(),
        commandline,
        dbus_activatable,
    };
    metis_config::sanitize_portal_autostart(&request)
        .map(AutostartChange::Enable)
        .ok_or("unsafe or empty command line")
}

fn flatpak_install_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(data) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(data).join("flatpak/app"));
    } else if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".local/share/flatpak/app"));
    }
    roots.push(PathBuf::from("/var/lib/flatpak/app"));
    roots
}

fn flatpak_app_installed(app_id: &str) -> bool {
    flatpak_install_roots()
        .iter()
        .any(|root| Path::new(root).join(app_id).is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd() -> Vec<String> {
        vec!["telegram-desktop".into(), "-startintray".into()]
    }

    #[test]
    fn enable_requires_installed_flatpak() {
        let change = autostart_change("org.telegram.desktop", true, cmd(), false, |_| true);
        let Ok(AutostartChange::Enable(p)) = change else {
            panic!("expected enable, got {change:?}");
        };
        assert_eq!(p.commandline, cmd());
        assert!(autostart_change("org.telegram.desktop", true, cmd(), false, |_| false).is_err());
    }

    #[test]
    fn host_and_bad_requests_are_refused() {
        assert!(autostart_change("", true, cmd(), false, |_| true).is_err());
        assert!(autostart_change("firefox", true, cmd(), false, |_| true).is_err());
        assert!(autostart_change("org.telegram.desktop", true, vec![], false, |_| true).is_err());
        assert!(
            autostart_change(
                "org.telegram.desktop",
                true,
                vec!["--filesystem=host".into()],
                false,
                |_| true
            )
            .is_err()
        );
    }

    #[test]
    fn disable_needs_no_install_check() {
        assert_eq!(
            autostart_change("org.telegram.desktop", false, vec![], false, |_| false),
            Ok(AutostartChange::Disable("org.telegram.desktop".into()))
        );
    }

    #[test]
    fn change_applies_to_config() {
        let mut cfg = StartupConfig::default();
        let enable = autostart_change("org.telegram.desktop", true, cmd(), true, |_| true)
            .expect("accepted");
        assert!(enable.apply(&mut cfg));
        assert_eq!(cfg.entries[0].id, "org.telegram.desktop.desktop");
        assert!(
            cfg.entries[0]
                .portal
                .as_ref()
                .is_some_and(|p| p.dbus_activatable)
        );
        assert!(!enable.apply(&mut cfg));
        assert!(AutostartChange::Disable("org.telegram.desktop".into()).apply(&mut cfg));
        assert!(cfg.entries.is_empty());
    }
}
