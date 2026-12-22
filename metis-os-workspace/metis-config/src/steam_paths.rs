//! Locating Steam installs, installed games and per-account `localconfig.vdf`.
//! Read-only; editing launch options lives in `steam_launch`.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::steam_vdf;

pub const STEAM_FLATPAK_ID: &str = "com.valvesoftware.Steam";

/// SteamID64 of account id 0 (`steamid64 - this = accountid`).
const STEAMID64_BASE: u64 = 76_561_197_960_265_728;

/// Steam tooling that shows up as "installed apps" but is not a game.
const NON_GAME_APP_IDS: &[u32] = &[
    228_980,   // Steamworks Common Redistributables
    1_070_560, // Steam Linux Runtime 1.0 (scout)
    1_391_110, // Steam Linux Runtime 2.0 (soldier)
    1_628_350, // Steam Linux Runtime 3.0 (sniper)
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SteamFlavor {
    Native,
    Flatpak,
}

/// One Steam install: its flavor and its data root (holds `steamapps/`,
/// `config/`, `userdata/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamRoot {
    pub flavor: SteamFlavor,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledGame {
    pub app_id: u32,
    pub name: String,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn data_home() -> Option<PathBuf> {
    match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => home_dir().map(|h| h.join(".local/share")),
    }
}

/// `~/.var/app/com.valvesoftware.Steam`, when Flatpak Steam has been run.
pub fn flatpak_steam_home() -> Option<PathBuf> {
    let dir = home_dir()?.join(".var/app").join(STEAM_FLATPAK_ID);
    dir.is_dir().then_some(dir)
}

fn looks_like_steam_root(dir: &Path) -> bool {
    dir.join("steamapps").is_dir() || dir.join("config").is_dir()
}

/// Every Steam install for this user, native first, deduplicated by real path.
pub fn steam_roots() -> Vec<SteamRoot> {
    let mut candidates: Vec<SteamRoot> = Vec::new();
    if let Some(data) = data_home() {
        candidates.push(SteamRoot {
            flavor: SteamFlavor::Native,
            path: data.join("Steam"),
        });
    }
    if let Some(home) = home_dir() {
        for rel in [".steam/steam", ".steam/debian-installation", ".steam/root"] {
            candidates.push(SteamRoot {
                flavor: SteamFlavor::Native,
                path: home.join(rel),
            });
        }
    }
    if let Some(fp) = flatpak_steam_home() {
        for rel in [".local/share/Steam", "data/Steam", ".steam/steam"] {
            candidates.push(SteamRoot {
                flavor: SteamFlavor::Flatpak,
                path: fp.join(rel),
            });
        }
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    candidates
        .into_iter()
        .filter(|root| looks_like_steam_root(&root.path))
        .filter_map(|root| {
            let real = std::fs::canonicalize(&root.path).ok()?;
            if seen.contains(&real) {
                return None;
            }
            seen.push(real.clone());
            Some(SteamRoot {
                flavor: root.flavor,
                path: real,
            })
        })
        .collect()
}

/// Library folders of a Steam root (the root itself plus `libraryfolders.vdf`).
pub fn library_folders(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![root.to_path_buf()];
    let file = root.join("steamapps/libraryfolders.vdf");
    let Ok(text) = std::fs::read_to_string(&file) else {
        return out;
    };
    let doc = match steam_vdf::parse(&text) {
        Ok(doc) => doc,
        Err(e) => {
            tracing::debug!(path = %file.display(), error = %e, "steam: libraryfolders.vdf unreadable");
            return out;
        }
    };
    if let Some(folders) = doc.get_obj("libraryfolders") {
        for (_, value) in &folders.0 {
            let path = match value {
                steam_vdf::VdfValue::Obj(o) => o.get_str("path").map(PathBuf::from),
                // Older format: "1" "/path/to/library"
                steam_vdf::VdfValue::Str(s) => Some(PathBuf::from(s)),
            };
            if let Some(path) = path.filter(|p| p.is_absolute() && p.is_dir())
                && !out.contains(&path)
            {
                out.push(path);
            }
        }
    }
    out
}

/// Parse an `appmanifest_<id>.acf` into an installed game, skipping tooling.
pub fn parse_app_manifest(text: &str) -> Option<InstalledGame> {
    let doc = steam_vdf::parse(text).ok()?;
    let state = doc.get_obj("AppState")?;
    let app_id: u32 = state.get_str("appid")?.trim().parse().ok()?;
    let name = state.get_str("name")?.trim().to_string();
    if app_id == 0 || name.is_empty() || NON_GAME_APP_IDS.contains(&app_id) {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("proton ")
        || lower == "proton experimental"
        || lower.starts_with("steam linux runtime")
    {
        return None;
    }
    Some(InstalledGame { app_id, name })
}

/// Installed games across every Steam install and library, sorted by name.
pub fn installed_games() -> Vec<InstalledGame> {
    let mut games: Vec<InstalledGame> = Vec::new();
    for root in steam_roots() {
        for lib in library_folders(&root.path) {
            let Ok(entries) = std::fs::read_dir(lib.join("steamapps")) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(entry.path()) else {
                    continue;
                };
                if let Some(game) = parse_app_manifest(&text)
                    && !games.iter().any(|g| g.app_id == game.app_id)
                {
                    games.push(game);
                }
            }
        }
    }
    games.sort_by_key(|g| g.name.to_lowercase());
    games
}

/// Account id of the most recently signed-in user from `loginusers.vdf`.
pub fn most_recent_account_id(loginusers: &str) -> Option<u32> {
    let doc = steam_vdf::parse(loginusers).ok()?;
    let users = doc.get_obj("users")?;
    let mut fallback = None;
    for (steamid, value) in &users.0 {
        let steam_vdf::VdfValue::Obj(user) = value else {
            continue;
        };
        let Some(account) = steamid
            .parse::<u64>()
            .ok()
            .and_then(|id| id.checked_sub(STEAMID64_BASE))
            .and_then(|id| u32::try_from(id).ok())
        else {
            continue;
        };
        if user.get_str("MostRecent") == Some("1") {
            return Some(account);
        }
        fallback.get_or_insert(account);
    }
    fallback
}

/// `localconfig.vdf` of the most recent account of `root`, falling back to the
/// most recently modified one under `userdata/`.
pub fn localconfig_path(root: &Path) -> Option<PathBuf> {
    if let Ok(text) = std::fs::read_to_string(root.join("config/loginusers.vdf"))
        && let Some(account) = most_recent_account_id(&text)
    {
        let path = root
            .join("userdata")
            .join(account.to_string())
            .join("config/localconfig.vdf");
        if path.is_file() {
            return Some(path);
        }
    }
    std::fs::read_dir(root.join("userdata"))
        .ok()?
        .flatten()
        .map(|e| e.path().join("config/localconfig.vdf"))
        .filter_map(|p| {
            let modified = std::fs::metadata(&p).ok()?.modified().ok()?;
            Some((modified, p))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, p)| p)
}

/// Whether a Steam client process runs for this user (native or Flatpak; both
/// show up as `steam` in `/proc`). Steam rewrites `localconfig.vdf` on exit, so
/// edits made while it runs would be lost.
pub fn steam_running() -> bool {
    let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        if !name.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let path = entry.path();
        std::fs::metadata(&path).is_ok_and(|m| m.uid() == me)
            && std::fs::read_to_string(path.join("comm")).is_ok_and(|c| c.trim() == "steam")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_parsing_skips_tooling() {
        let game = parse_app_manifest(
            "\"AppState\"\n{\n\t\"appid\"\t\t\"1091500\"\n\t\"name\"\t\t\"Cyberpunk 2077\"\n}\n",
        );
        assert_eq!(
            game,
            Some(InstalledGame {
                app_id: 1_091_500,
                name: "Cyberpunk 2077".into()
            })
        );
        assert!(parse_app_manifest("\"AppState\" { \"appid\" \"228980\" \"name\" \"Steamworks Common Redistributables\" }").is_none());
        assert!(
            parse_app_manifest("\"AppState\" { \"appid\" \"2805730\" \"name\" \"Proton 9.0\" }")
                .is_none()
        );
        assert!(parse_app_manifest("\"AppState\" { \"appid\" \"x\" \"name\" \"Bad\" }").is_none());
        assert!(parse_app_manifest("garbage {").is_none());
    }

    #[test]
    fn loginusers_prefers_most_recent() {
        let text = r#""users"
{
	"76561197960265829"
	{
		"AccountName"		"old"
		"MostRecent"		"0"
	}
	"76561197962812781"
	{
		"AccountName"		"me"
		"MostRecent"		"1"
	}
}"#;
        assert_eq!(most_recent_account_id(text), Some(2_547_053));
        let none_recent = r#""users" { "76561197960265829" { "MostRecent" "0" } }"#;
        assert_eq!(most_recent_account_id(none_recent), Some(101));
        assert_eq!(most_recent_account_id("\"users\" { \"bogus\" { } }"), None);
    }

    #[test]
    fn library_folders_reads_vdf() {
        let dir = std::env::temp_dir().join(format!("metis-steam-libs-{}", std::process::id()));
        let extra = dir.join("extra-lib");
        std::fs::create_dir_all(dir.join("steamapps")).expect("mkdir");
        std::fs::create_dir_all(&extra).expect("mkdir");
        let vdf = format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"/nonexistent/lib\"\n\t}}\n}}\n",
            extra.display()
        );
        std::fs::write(dir.join("steamapps/libraryfolders.vdf"), vdf).expect("write");
        let libs = library_folders(&dir);
        assert_eq!(libs, vec![dir.clone(), extra]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
