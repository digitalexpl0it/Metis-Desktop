//! Login-screen background: copy a picture the greeter user can read and
//! merge the choice into `/etc/metis/greeter.json`.

use std::fs;
use std::path::{Path, PathBuf};

use metis_config::{GreeterBackgroundSource, GreeterFile, WALLPAPER_IMAGE_EXTS, load_greeter_file};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::AuthctlError;
use crate::apply::{self, write_atomic};
use crate::paths::Paths;

/// Largest picture `greeter-background` will install.
pub const MAX_WALLPAPER_BYTES: u64 = 32 * 1024 * 1024;

/// Settings request. Picture paths are copied; the greeter never reads `$HOME`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GreeterBackgroundChange {
    pub background: GreeterBackgroundSource,
    /// Source picture for [`GreeterBackgroundSource::Picture`] and for a
    /// desktop snapshot whose background is a picture.
    #[serde(default)]
    pub picture_path: Option<PathBuf>,
    /// Desktop background kind when [`GreeterBackgroundSource::Wallpaper`].
    #[serde(default)]
    pub snapshot: Option<metis_config::BackgroundKind>,
    #[serde(default = "default_solid")]
    pub color: String,
    #[serde(default = "default_grad_start")]
    pub gradient_start: String,
    #[serde(default = "default_grad_end")]
    pub gradient_end: String,
    #[serde(default)]
    pub gradient_direction: metis_config::GradientDirection,
}

fn default_solid() -> String {
    "#0b0d12".into()
}
fn default_grad_start() -> String {
    "#0f172a".into()
}
fn default_grad_end() -> String {
    "#1e293b".into()
}

/// Result of a successful apply, returned to Settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GreeterBackgroundApplied {
    pub background: GreeterBackgroundSource,
    pub wallpaper: Option<PathBuf>,
    pub wallpaper_source: Option<String>,
}

pub fn apply(
    paths: &Paths,
    change: &GreeterBackgroundChange,
    force: bool,
) -> Result<GreeterBackgroundApplied, AuthctlError> {
    if paths.nixos_marker.exists() {
        return Err(AuthctlError::Config(
            "the login screen background is managed by NixOS; set it in configuration.nix".into(),
        ));
    }
    apply::check_not_symlink(&paths.greeter_json)?;
    apply::ensure_state_layout(paths)?;
    let current = load_greeter_file(&paths.greeter_json);
    if current.managed && !force {
        return Err(AuthctlError::Managed);
    }

    let mut file = read_object(&paths.greeter_json)?;
    let (wallpaper, source) = match change.background {
        GreeterBackgroundSource::Default => {
            file.remove("wallpaper");
            file.remove("wallpaper_source");
            (None, None)
        }
        GreeterBackgroundSource::Solid => {
            validate_hex(&change.color)?;
            file.remove("wallpaper");
            file.remove("wallpaper_source");
            (None, None)
        }
        GreeterBackgroundSource::Gradient => {
            validate_hex(&change.gradient_start)?;
            validate_hex(&change.gradient_end)?;
            file.remove("wallpaper");
            file.remove("wallpaper_source");
            (None, None)
        }
        GreeterBackgroundSource::Picture => install_change_picture(paths, change, &mut file)?,
        GreeterBackgroundSource::Wallpaper => {
            match change
                .snapshot
                .unwrap_or(metis_config::BackgroundKind::Image)
            {
                metis_config::BackgroundKind::Image => {
                    install_change_picture(paths, change, &mut file)?
                }
                metis_config::BackgroundKind::Solid => {
                    validate_hex(&change.color)?;
                    file.remove("wallpaper");
                    file.insert("wallpaper_source".into(), Value::String("desktop".into()));
                    (None, Some("desktop".into()))
                }
                metis_config::BackgroundKind::Gradient => {
                    validate_hex(&change.gradient_start)?;
                    validate_hex(&change.gradient_end)?;
                    file.remove("wallpaper");
                    file.insert("wallpaper_source".into(), Value::String("desktop".into()));
                    (None, Some("desktop".into()))
                }
            }
        }
    };

    file.insert(
        "background".into(),
        serde_json::to_value(change.background).map_err(|e| AuthctlError::Config(e.to_string()))?,
    );
    let paint_solid = change.background == GreeterBackgroundSource::Solid
        || (change.background == GreeterBackgroundSource::Wallpaper
            && change.snapshot == Some(metis_config::BackgroundKind::Solid));
    let paint_gradient = change.background == GreeterBackgroundSource::Gradient
        || (change.background == GreeterBackgroundSource::Wallpaper
            && change.snapshot == Some(metis_config::BackgroundKind::Gradient));
    if paint_solid {
        file.insert("color".into(), Value::String(normalize_hex(&change.color)?));
    }
    if paint_gradient {
        file.insert(
            "gradient_start".into(),
            Value::String(normalize_hex(&change.gradient_start)?),
        );
        file.insert(
            "gradient_end".into(),
            Value::String(normalize_hex(&change.gradient_end)?),
        );
        file.insert(
            "gradient_direction".into(),
            serde_json::to_value(change.gradient_direction)
                .map_err(|e| AuthctlError::Config(e.to_string()))?,
        );
    }

    let text = serde_json::to_string_pretty(&Value::Object(file))
        .map_err(|e| AuthctlError::Config(e.to_string()))?;
    write_atomic(&paths.greeter_json, format!("{text}\n").as_bytes(), 0o644)?;
    Ok(GreeterBackgroundApplied {
        background: change.background,
        wallpaper,
        wallpaper_source: source,
    })
}

fn read_object(path: &Path) -> Result<Map<String, Value>, AuthctlError> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(Map::new()),
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => Ok(map),
            Ok(_) => Err(AuthctlError::Config(format!(
                "{} is not a JSON object",
                path.display()
            ))),
            Err(err) => Err(AuthctlError::Config(format!("{}: {err}", path.display()))),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(err) => Err(AuthctlError::io(path, err)),
    }
}

fn install_change_picture(
    paths: &Paths,
    change: &GreeterBackgroundChange,
    file: &mut Map<String, Value>,
) -> Result<(Option<PathBuf>, Option<String>), AuthctlError> {
    let src = change
        .picture_path
        .as_deref()
        .ok_or_else(|| AuthctlError::Invalid("login screen picture path is missing".into()))?;
    let installed = install_picture(paths, src)?;
    let source = src.to_string_lossy().into_owned();
    file.insert(
        "wallpaper".into(),
        Value::String(installed.to_string_lossy().into_owned()),
    );
    file.insert("wallpaper_source".into(), Value::String(source.clone()));
    Ok((Some(installed), Some(source)))
}

fn install_picture(paths: &Paths, src: &Path) -> Result<PathBuf, AuthctlError> {
    if !src.is_absolute() {
        return Err(AuthctlError::Invalid(
            "login screen picture path must be absolute".into(),
        ));
    }
    let meta = fs::symlink_metadata(src).map_err(|e| AuthctlError::io(src, e))?;
    if !meta.file_type().is_file() {
        return Err(AuthctlError::Invalid(format!(
            "{} is not a picture file",
            src.display()
        )));
    }
    if meta.len() == 0 || meta.len() > MAX_WALLPAPER_BYTES {
        return Err(AuthctlError::Invalid(
            "login screen picture must be between 1 byte and 32 MiB".into(),
        ));
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| WALLPAPER_IMAGE_EXTS.contains(&e.as_str()))
        .ok_or_else(|| {
            AuthctlError::Invalid("login screen picture must be a jpg, png, or webp".into())
        })?;

    apply::ensure_dir(&paths.greeter_wallpaper_dir, 0o755)?;
    let dest = paths.greeter_wallpaper_dir.join(format!("wallpaper.{ext}"));
    let bytes = fs::read(src).map_err(|e| AuthctlError::io(src, e))?;
    write_atomic(&dest, &bytes, 0o644)?;
    remove_other_wallpapers(&paths.greeter_wallpaper_dir, &dest)?;
    Ok(dest)
}

fn remove_other_wallpapers(dir: &Path, keep: &Path) -> Result<(), AuthctlError> {
    let entries = fs::read_dir(dir).map_err(|e| AuthctlError::io(dir, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| AuthctlError::io(dir, e))?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path != keep && name.starts_with("wallpaper.") {
            fs::remove_file(&path).map_err(|e| AuthctlError::io(&path, e))?;
        }
    }
    Ok(())
}

fn validate_hex(value: &str) -> Result<(), AuthctlError> {
    normalize_hex(value).map(|_| ())
}

fn normalize_hex(value: &str) -> Result<String, AuthctlError> {
    let hex = value.trim().trim_start_matches('#');
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(format!("#{}", hex.to_ascii_lowercase()))
    } else {
        Err(AuthctlError::Invalid(format!(
            "colour {value:?} must be #rrggbb"
        )))
    }
}

/// Current login-screen background, for tests and status text.
pub fn current(paths: &Paths) -> GreeterFile {
    load_greeter_file(&paths.greeter_json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use metis_config::GradientDirection;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(tag: &str) -> (PathBuf, Paths) {
        let dir = std::env::temp_dir().join(format!(
            "metis-authctl-greeter-bg-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        let paths = Paths::under(&dir, 0);
        (dir, paths)
    }

    #[test]
    fn copies_picture_and_preserves_other_keys() {
        let (dir, paths) = scratch("picture");
        fs::create_dir_all(paths.greeter_json.parent().unwrap()).unwrap();
        fs::write(
            &paths.greeter_json,
            r#"{"theme":"dark","last_user":"jane"}"#,
        )
        .unwrap();
        let src = paths.greeter_json.parent().unwrap().join("pick.png");
        fs::write(&src, b"png-bytes").unwrap();
        let applied = apply(
            &paths,
            &GreeterBackgroundChange {
                background: GreeterBackgroundSource::Picture,
                picture_path: Some(src.clone()),
                snapshot: None,
                color: default_solid(),
                gradient_start: default_grad_start(),
                gradient_end: default_grad_end(),
                gradient_direction: GradientDirection::default(),
            },
            false,
        )
        .expect("apply");
        let saved = current(&paths);
        assert_eq!(saved.theme, Some(metis_config::ThemeMode::Dark));
        assert_eq!(saved.last_user.as_deref(), Some("jane"));
        assert_eq!(saved.background_source(), GreeterBackgroundSource::Picture);
        let installed = applied.wallpaper.expect("installed");
        assert_eq!(fs::read(&installed).unwrap(), b"png-bytes");
        assert_eq!(
            fs::metadata(&installed).unwrap().permissions().mode() & 0o777,
            0o644
        );
        assert_eq!(
            saved.wallpaper_source.as_deref(),
            Some(src.to_str().unwrap())
        );
        assert_eq!(
            fs::metadata(paths.state_dir())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert_eq!(
            fs::metadata(&paths.greeter_wallpaper_dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn repairs_a_private_state_dir_so_the_greeter_can_read_the_copy() {
        let (dir, paths) = scratch("repair-mode");
        fs::create_dir_all(paths.state_dir()).unwrap();
        fs::set_permissions(paths.state_dir(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir_all(paths.greeter_json.parent().unwrap()).unwrap();
        let src = paths.greeter_json.parent().unwrap().join("pick.png");
        fs::write(&src, b"png-bytes").unwrap();
        apply(
            &paths,
            &GreeterBackgroundChange {
                background: GreeterBackgroundSource::Picture,
                picture_path: Some(src),
                snapshot: None,
                color: default_solid(),
                gradient_start: default_grad_start(),
                gradient_end: default_grad_end(),
                gradient_direction: GradientDirection::default(),
            },
            false,
        )
        .expect("apply");
        assert_eq!(
            fs::metadata(paths.state_dir())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        let installed = paths.greeter_wallpaper_dir.join("wallpaper.png");
        assert!(installed.is_file());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_relative_and_wrong_extension() {
        let (dir, paths) = scratch("reject");
        let err = apply(
            &paths,
            &GreeterBackgroundChange {
                background: GreeterBackgroundSource::Picture,
                picture_path: Some(PathBuf::from("relative.png")),
                snapshot: None,
                color: default_solid(),
                gradient_start: default_grad_start(),
                gradient_end: default_grad_end(),
                gradient_direction: GradientDirection::default(),
            },
            false,
        )
        .unwrap_err();
        assert!(matches!(err, AuthctlError::Invalid(_)));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn solid_colour_clears_the_picture() {
        let (dir, paths) = scratch("solid");
        apply(
            &paths,
            &GreeterBackgroundChange {
                background: GreeterBackgroundSource::Solid,
                picture_path: None,
                snapshot: None,
                color: "#112233".into(),
                gradient_start: default_grad_start(),
                gradient_end: default_grad_end(),
                gradient_direction: GradientDirection::default(),
            },
            false,
        )
        .expect("solid");
        let saved = current(&paths);
        assert_eq!(saved.background_source(), GreeterBackgroundSource::Solid);
        assert_eq!(saved.solid_color(), "#112233");
        assert!(saved.wallpaper.is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn desktop_solid_snapshot_stores_the_colour() {
        let (dir, paths) = scratch("desktop-solid");
        apply(
            &paths,
            &GreeterBackgroundChange {
                background: GreeterBackgroundSource::Wallpaper,
                picture_path: None,
                snapshot: Some(metis_config::BackgroundKind::Solid),
                color: "#445566".into(),
                gradient_start: default_grad_start(),
                gradient_end: default_grad_end(),
                gradient_direction: GradientDirection::default(),
            },
            false,
        )
        .expect("desktop solid");
        let saved = current(&paths);
        assert_eq!(
            saved.background_source(),
            GreeterBackgroundSource::Wallpaper
        );
        assert_eq!(saved.paint(), metis_config::GreeterPaint::Solid);
        assert_eq!(saved.solid_color(), "#445566");
        assert_eq!(saved.wallpaper_source.as_deref(), Some("desktop"));
        let _ = fs::remove_dir_all(dir);
    }
}
