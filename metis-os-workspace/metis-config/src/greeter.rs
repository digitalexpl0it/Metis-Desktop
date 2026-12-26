//! Login-screen settings stored in `/etc/metis/greeter.json`.
//!
//! The greeter runs as an unprivileged user and cannot read home directories,
//! so picture backgrounds point at a root-installed copy under
//! [`GREETER_WALLPAPER_DIR`]. Settings writes this file only through
//! `metis-authctl`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ThemeMode;
use crate::wallpaper::GradientDirection;

/// System greeter config. World-readable; written by `metis-authctl`.
pub const GREETER_CONFIG_PATH: &str = "/etc/metis/greeter.json";
/// Root-owned copies of login-screen pictures (0644).
pub const GREETER_WALLPAPER_DIR: &str = "/var/lib/metis/greeter";

/// Where the login screen gets its background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GreeterBackgroundSource {
    /// Bundled Metis wallpaper (the historical default).
    #[default]
    Default,
    /// Snapshot of the desktop background at the last apply.
    Wallpaper,
    /// A picture chosen for the login screen.
    Picture,
    /// A solid colour.
    Solid,
    /// A two-stop linear gradient.
    Gradient,
}

/// How the greeter should paint the login background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GreeterPaint {
    Picture,
    Solid,
    Gradient,
}

/// `/etc/metis/greeter.json`. Unknown keys are ignored on read; writers merge
/// into the existing object so unrelated fields stay put.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GreeterFile {
    /// Session command, e.g. `"metis-session"`.
    pub default_session: Option<String>,
    /// Username preselected in the user list.
    pub last_user: Option<String>,
    /// `light` / `dark` / `system` (defaults to the Metis UI default).
    pub theme: Option<ThemeMode>,
    /// Picture the greeter loads. For [`GreeterBackgroundSource::Default`] this
    /// is unset and the greeter uses the bundled wallpaper.
    pub wallpaper: Option<PathBuf>,
    /// Original path shown in Settings (desktop or chosen picture).
    pub wallpaper_source: Option<String>,
    /// Show the identity provider's sign-in page in the code panel.
    pub idp_web_view: Option<bool>,
    /// `"managed": true` makes the file read-only in Settings.
    pub managed: bool,
    /// Background style. Missing means [`GreeterBackgroundSource::Default`],
    /// unless [`Self::wallpaper`] is set (then [`GreeterBackgroundSource::Picture`]).
    pub background: Option<GreeterBackgroundSource>,
    /// Solid background colour (`#rrggbb`).
    pub color: Option<String>,
    pub gradient_start: Option<String>,
    pub gradient_end: Option<String>,
    pub gradient_direction: Option<GradientDirection>,
}

impl GreeterFile {
    /// Resolved background style, including older files that only set `wallpaper`.
    pub fn background_source(&self) -> GreeterBackgroundSource {
        match self.background {
            Some(source) => source,
            None if self.wallpaper.is_some() => GreeterBackgroundSource::Picture,
            None => GreeterBackgroundSource::Default,
        }
    }

    pub fn solid_color(&self) -> &str {
        self.color.as_deref().unwrap_or("#0b0d12")
    }

    pub fn gradient_start_color(&self) -> &str {
        self.gradient_start.as_deref().unwrap_or("#0f172a")
    }

    pub fn gradient_end_color(&self) -> &str {
        self.gradient_end.as_deref().unwrap_or("#1e293b")
    }

    pub fn gradient_direction(&self) -> GradientDirection {
        self.gradient_direction.unwrap_or_default()
    }

    /// Installed picture, if the greeter can open it.
    pub fn picture_file(&self) -> Option<&Path> {
        self.wallpaper.as_deref().filter(|path| path.is_file())
    }

    /// Paint style after resolving a desktop snapshot that is a colour or gradient.
    pub fn paint(&self) -> GreeterPaint {
        match self.background_source() {
            GreeterBackgroundSource::Solid => GreeterPaint::Solid,
            GreeterBackgroundSource::Gradient => GreeterPaint::Gradient,
            GreeterBackgroundSource::Wallpaper if self.picture_file().is_none() => {
                if self.gradient_start.is_some() {
                    GreeterPaint::Gradient
                } else if self.color.is_some() {
                    GreeterPaint::Solid
                } else {
                    GreeterPaint::Picture
                }
            }
            GreeterBackgroundSource::Default
            | GreeterBackgroundSource::Wallpaper
            | GreeterBackgroundSource::Picture => GreeterPaint::Picture,
        }
    }
}

/// Read `path`. A missing or invalid file yields defaults.
pub fn load_greeter_file(path: impl AsRef<Path>) -> GreeterFile {
    let path = path.as_ref();
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => GreeterFile::default(),
    }
}

pub fn load_system_greeter_file() -> GreeterFile {
    load_greeter_file(GREETER_CONFIG_PATH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_background_keeps_legacy_wallpaper_path() {
        let file: GreeterFile =
            serde_json::from_str(r#"{"wallpaper":"/usr/share/pixmaps/login.png"}"#).expect("json");
        assert_eq!(file.background_source(), GreeterBackgroundSource::Picture);
        assert_eq!(
            file.wallpaper.as_deref(),
            Some(Path::new("/usr/share/pixmaps/login.png"))
        );
    }

    #[test]
    fn empty_object_is_the_bundled_default() {
        let file: GreeterFile = serde_json::from_str("{}").expect("json");
        assert_eq!(file.background_source(), GreeterBackgroundSource::Default);
        assert!(file.wallpaper.is_none());
        assert_eq!(file.paint(), GreeterPaint::Picture);
    }

    #[test]
    fn desktop_snapshot_without_a_picture_paints_the_stored_colour() {
        let file: GreeterFile = serde_json::from_str(
            r##"{"background":"wallpaper","color":"#112233","wallpaper_source":"desktop"}"##,
        )
        .expect("json");
        assert_eq!(file.paint(), GreeterPaint::Solid);
        assert_eq!(file.solid_color(), "#112233");
    }
}
