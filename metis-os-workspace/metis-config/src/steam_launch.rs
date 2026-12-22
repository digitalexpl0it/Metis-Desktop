//! Opt-in editing of a game's Steam launch options to add or remove the
//! `metis-game-run` wrapper. Only runs while Steam is closed (Steam rewrites
//! `localconfig.vdf` on exit), backs the file up first and writes atomically.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;

use crate::steam_paths::{self, SteamFlavor, SteamRoot};
use crate::steam_vdf::{self, VdfError};
use crate::steam_wrapper::{self, WRAPPER_NAME};

const APPS_PATH: &[&str] = &["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"];
const BACKUPS_KEPT: usize = 3;

#[derive(Debug, Error)]
pub enum SteamLaunchError {
    #[error("Steam is running; quit Steam first so it does not overwrite the change")]
    SteamRunning,
    #[error("no Steam account configuration found (sign in to Steam once)")]
    NoLocalConfig,
    #[error("the wrapper path cannot be used in a Steam launch option")]
    UnsafeWrapperPath,
    #[error("could not read Steam config {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("Steam config {path} is not valid: {source}")]
    Parse { path: PathBuf, source: VdfError },
    #[error("could not write Steam config {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Whether a game's launch options currently use the wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchOptionStatus {
    Active,
    NotSet,
    /// No readable Steam account config.
    Unknown,
}

/// Byte range of the first launch-option token that invokes the wrapper
/// (including surrounding quotes), if any.
fn wrapper_token_range(options: &str) -> Option<(usize, usize)> {
    let hit = options.find(WRAPPER_NAME)?;
    // Inside a quoted token when an odd number of quotes precede the name
    // (paths may contain spaces).
    let quoted = options[..hit].matches('"').count() % 2 == 1;
    let start = if quoted {
        options[..hit].rfind('"').unwrap_or(0)
    } else {
        options[..hit]
            .rfind(char::is_whitespace)
            .map_or(0, |i| i + 1)
    };
    let after = hit + WRAPPER_NAME.len();
    let end = if quoted {
        options[after..]
            .find('"')
            .map_or(options.len(), |i| after + i + 1)
    } else {
        options[after..]
            .find(char::is_whitespace)
            .map_or(options.len(), |i| after + i)
    };
    Some((start, end))
}

pub fn options_use_wrapper(options: &str) -> bool {
    wrapper_token_range(options).is_some()
}

/// Add `wrapper` (e.g. `"/path/metis-game-run"`) in front of `%command%`,
/// keeping everything the user already had. Applying twice changes nothing.
pub fn merge_wrapper(existing: &str, wrapper: &str) -> String {
    let existing = existing.trim();
    if options_use_wrapper(existing) {
        return existing.to_string();
    }
    if existing.is_empty() {
        return format!("{wrapper} %command%");
    }
    if existing.contains("%command%") {
        return existing.replacen("%command%", &format!("{wrapper} %command%"), 1);
    }
    format!("{wrapper} %command% {existing}")
}

/// Remove the wrapper token. A bare `%command%` left behind becomes empty.
pub fn strip_wrapper(existing: &str) -> String {
    let Some((start, end)) = wrapper_token_range(existing) else {
        return existing.trim().to_string();
    };
    let mut out = String::with_capacity(existing.len());
    out.push_str(existing[..start].trim_end());
    let rest = existing[end..].trim_start();
    if !out.is_empty() && !rest.is_empty() {
        out.push(' ');
    }
    out.push_str(rest);
    let out = out.trim().to_string();
    if out == "%command%" {
        String::new()
    } else {
        out
    }
}

fn read_localconfig(path: &Path) -> Result<steam_vdf::VdfObject, SteamLaunchError> {
    let text = std::fs::read_to_string(path).map_err(|source| SteamLaunchError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    steam_vdf::parse(&text).map_err(|source| SteamLaunchError::Parse {
        path: path.to_path_buf(),
        source,
    })
}

fn current_options(doc: &steam_vdf::VdfObject, app_id: u32) -> String {
    doc.path(APPS_PATH)
        .and_then(|apps| apps.get_obj(&app_id.to_string()))
        .and_then(|app| app.get_str("LaunchOptions"))
        .unwrap_or_default()
        .to_string()
}

/// Read-only status across every Steam install.
pub fn launch_option_status(app_id: u32) -> LaunchOptionStatus {
    let mut status = LaunchOptionStatus::Unknown;
    for root in steam_paths::steam_roots() {
        let Some(path) = steam_paths::localconfig_path(&root.path) else {
            continue;
        };
        let Ok(doc) = read_localconfig(&path) else {
            continue;
        };
        if options_use_wrapper(&current_options(&doc, app_id)) {
            return LaunchOptionStatus::Active;
        }
        status = LaunchOptionStatus::NotSet;
    }
    status
}

/// Add the wrapper to `app_id`'s launch options in every Steam install.
/// Returns the files changed.
pub fn apply_wrapper_launch_option(app_id: u32) -> Result<Vec<PathBuf>, SteamLaunchError> {
    edit_all(app_id, |options, flavor| {
        let wrapper = wrapper_token(flavor).ok_or(SteamLaunchError::UnsafeWrapperPath)?;
        Ok(merge_wrapper(options, &wrapper))
    })
}

/// Remove the wrapper from `app_id`'s launch options in every Steam install.
pub fn remove_wrapper_launch_option(app_id: u32) -> Result<Vec<PathBuf>, SteamLaunchError> {
    edit_all(app_id, |options, _| Ok(strip_wrapper(options)))
}

/// `"<wrapper path>"` for a flavor (the launch option minus `%command%`).
fn wrapper_token(flavor: SteamFlavor) -> Option<String> {
    steam_wrapper::wrapper_launch_option(flavor)
        .and_then(|opt| opt.strip_suffix(" %command%").map(str::to_string))
}

fn edit_all(
    app_id: u32,
    edit: impl Fn(&str, SteamFlavor) -> Result<String, SteamLaunchError>,
) -> Result<Vec<PathBuf>, SteamLaunchError> {
    if steam_paths::steam_running() {
        return Err(SteamLaunchError::SteamRunning);
    }
    let targets: Vec<(SteamRoot, PathBuf)> = steam_paths::steam_roots()
        .into_iter()
        .filter_map(|root| {
            let path = steam_paths::localconfig_path(&root.path)?;
            Some((root, path))
        })
        .collect();
    if targets.is_empty() {
        return Err(SteamLaunchError::NoLocalConfig);
    }
    let mut changed = Vec::new();
    for (root, path) in targets {
        if edit_localconfig(&path, app_id, |options| edit(options, root.flavor))? {
            changed.push(path);
        }
    }
    Ok(changed)
}

/// Apply `edit` to one `localconfig.vdf`. Returns whether the file changed.
fn edit_localconfig(
    path: &Path,
    app_id: u32,
    edit: impl FnOnce(&str) -> Result<String, SteamLaunchError>,
) -> Result<bool, SteamLaunchError> {
    let mut doc = read_localconfig(path)?;
    let before = current_options(&doc, app_id);
    let after = edit(&before)?;
    if after == before {
        return Ok(false);
    }
    let mut keys: Vec<&str> = APPS_PATH.to_vec();
    let id = app_id.to_string();
    keys.push(&id);
    let Some(app) = doc.path_mut(&keys) else {
        return Ok(false);
    };
    if after.is_empty() {
        app.remove("LaunchOptions");
    } else {
        app.set_str("LaunchOptions", &after);
    }
    backup(path)?;
    crate::persist::write_bytes_atomic(path, steam_vdf::to_string(&doc).as_bytes()).map_err(
        |source| SteamLaunchError::Write {
            path: path.to_path_buf(),
            source,
        },
    )?;
    tracing::info!(path = %path.display(), app_id, "steam: launch options updated");
    Ok(true)
}

/// Copy `path` to `<path>.metis-bak-<unix>` and keep the newest few backups.
fn backup(path: &Path) -> Result<(), SteamLaunchError> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "localconfig.vdf".into());
    let prefix = format!("{name}.metis-bak-");
    let dest = path.with_file_name(format!("{prefix}{secs}"));
    std::fs::copy(path, &dest).map_err(|source| SteamLaunchError::Write {
        path: dest.clone(),
        source,
    })?;
    let Some(dir) = path.parent() else {
        return Ok(());
    };
    let mut backups: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let file = e.file_name().to_string_lossy().into_owned();
                    let stamp = file.strip_prefix(&prefix)?.parse::<u64>().ok()?;
                    Some((stamp, e.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    backups.sort_unstable_by_key(|(stamp, _)| std::cmp::Reverse(*stamp));
    for (_, old) in backups.into_iter().skip(BACKUPS_KEPT) {
        if let Err(e) = std::fs::remove_file(&old) {
            tracing::debug!(path = %old.display(), error = %e, "steam: old backup not removed");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: &str = "\"/home/u/.local/share/metis/steam/metis-game-run\"";

    #[test]
    fn merge_handles_existing_options() {
        assert_eq!(merge_wrapper("", W), format!("{W} %command%"));
        assert_eq!(
            merge_wrapper("PROTON_LOG=1 %command% -dx11", W),
            format!("PROTON_LOG=1 {W} %command% -dx11")
        );
        assert_eq!(merge_wrapper("-novid", W), format!("{W} %command% -novid"));
        let once = merge_wrapper("FOO=1 %command%", W);
        assert_eq!(merge_wrapper(&once, W), once);
        let other_path = "/opt/x/metis-game-run %command%";
        assert_eq!(merge_wrapper(other_path, W), other_path);
    }

    #[test]
    fn strip_restores_original() {
        for original in ["", "PROTON_LOG=1 %command% -dx11", "FOO=1 %command%"] {
            assert_eq!(strip_wrapper(&merge_wrapper(original, W)), original);
        }
        assert_eq!(
            strip_wrapper(&merge_wrapper("-novid", W)),
            "%command% -novid",
            "equivalent to the original for Steam"
        );
        assert_eq!(strip_wrapper("/opt/x/metis-game-run %command%"), "");
        assert_eq!(strip_wrapper("-novid"), "-novid");
    }

    #[test]
    fn edits_localconfig_with_backup() {
        let dir = std::env::temp_dir().join(format!("metis-steam-launch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("localconfig.vdf");
        std::fs::write(
            &path,
            "\"UserLocalConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"apps\"\n\t\t\t\t{\n\t\t\t\t\t\"440\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-novid\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n",
        )
        .expect("write");

        assert!(edit_localconfig(&path, 1_091_500, |o| Ok(merge_wrapper(o, W))).expect("edit"));
        assert!(!edit_localconfig(&path, 1_091_500, |o| Ok(merge_wrapper(o, W))).expect("noop"));
        let doc = read_localconfig(&path).expect("read");
        assert_eq!(current_options(&doc, 1_091_500), format!("{W} %command%"));
        assert_eq!(current_options(&doc, 440), "-novid");

        assert!(edit_localconfig(&path, 1_091_500, |o| Ok(strip_wrapper(o))).expect("strip"));
        let doc = read_localconfig(&path).expect("read");
        assert_eq!(current_options(&doc, 1_091_500), "");

        let backups = std::fs::read_dir(&dir)
            .expect("ls")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".metis-bak-"))
            .count();
        assert!((1..=BACKUPS_KEPT).contains(&backups));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backups_are_pruned() {
        let dir = std::env::temp_dir().join(format!("metis-steam-bak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("localconfig.vdf");
        std::fs::write(&path, "\"a\" \"b\"").expect("write");
        for stamp in [1u64, 2, 3, 4, 5] {
            std::fs::write(dir.join(format!("localconfig.vdf.metis-bak-{stamp}")), "x").expect("w");
        }
        backup(&path).expect("backup");
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .expect("ls")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".metis-bak-"))
            .collect();
        left.sort();
        assert_eq!(left.len(), BACKUPS_KEPT);
        assert!(!left.iter().any(|n| n.ends_with("-1") || n.ends_with("-2")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
