use serde::{Deserialize, Serialize};

/// How the session routes GPU work on hybrid laptops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsMode {
    /// Desktop on iGPU; games/launchers on dGPU when detected.
    #[default]
    Auto,
    /// Same as `auto` (explicit alias for Settings copy).
    DesktopIgpuGamesDgpu,
    /// Force discrete GPU for all compositor spawns.
    AlwaysDgpu,
    /// Never PRIME-offload; pin clients to the display GPU.
    AlwaysIgpu,
    /// Disable automatic dGPU offload (per-game Steam options still work).
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameScopeProfile {
    pub steam_app_id: u32,
    /// Extra `gamescope` flags before `--` (space-separated; no shell).
    /// Empty means wrap with bare `gamescope -- <steam…>`.
    #[serde(default)]
    pub args: String,
}

/// Validate Gamescope flag text stored in `gaming.json`.
///
/// Rejects shell metacharacters so spawn stays argv-only (never `sh -c`).
/// Returns a whitespace-normalized string, or `None` when unsafe.
pub fn sanitize_gamescope_args(args: &str) -> Option<String> {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return Some(String::new());
    }
    if trimmed.chars().any(|c| {
        matches!(
            c,
            ';' | '|'
                | '&'
                | '`'
                | '$'
                | '('
                | ')'
                | '<'
                | '>'
                | '\n'
                | '\r'
                | '\''
                | '"'
                | '\\'
                | '\0'
        )
    }) {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_graphic() || b == b' ' || b == b'\t')
    {
        return None;
    }
    Some(trimmed.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GamingConfig {
    #[serde(default)]
    pub graphics_mode: GraphicsMode,
    /// When on battery, skip dGPU offload unless the launch is explicitly a game.
    #[serde(default = "default_true")]
    pub on_battery_prefer_igpu: bool,
    /// Switch to Performance power profile while a game session is active.
    #[serde(default = "default_true")]
    pub auto_performance_profile: bool,
    /// Register GameMode for detected game sessions when `gamemoded` is installed.
    #[serde(default = "default_true")]
    pub auto_gamemode: bool,
    /// Inject NVIDIA/Mesa offload environment into Flatpak gaming app overrides.
    #[serde(default = "default_true")]
    pub flatpak_gpu_env: bool,
    /// Recommend native `.deb` Steam over Flatpak in setup wizards.
    #[serde(default = "default_true")]
    pub steam_prefer_native: bool,
    /// Per-title Gamescope wrap for Metis-spawned Steam launches
    /// (`steam -applaunch <id>` / `steam://rungameid/<id>`). Never writes Steam VDF.
    #[serde(default)]
    pub gamescope_profiles: Vec<GameScopeProfile>,
    /// Extra host directories granted to Flatpak Steam via `--filesystem`
    /// (canonical paths under `$HOME`, `/mnt`, `/media`, or `/run/media`).
    #[serde(default)]
    pub extra_steam_paths: Vec<String>,
    /// When Metis launches Steam / Big Picture and `mangohud` is on PATH, set
    /// `MANGOHUD=1` for that spawn only (never writes Steam Properties).
    #[serde(default)]
    pub mangohud_for_games: bool,
    /// When Metis launches Big Picture and `gamescope` is on PATH, prefix
    /// `gamescope --` for that spawn only.
    #[serde(default)]
    pub gamescope_big_picture: bool,
    /// Per-game fix presets (catalog in `steam_presets`), applied through the
    /// `metis-game-run` launch option and Metis-spawned Steam launches.
    #[serde(default)]
    pub steam_launch_presets: Vec<crate::SteamLaunchPreset>,
}

fn default_true() -> bool {
    true
}

impl Default for GamingConfig {
    fn default() -> Self {
        Self {
            graphics_mode: GraphicsMode::default(),
            on_battery_prefer_igpu: true,
            auto_performance_profile: true,
            auto_gamemode: true,
            flatpak_gpu_env: true,
            steam_prefer_native: true,
            gamescope_profiles: Vec::new(),
            extra_steam_paths: Vec::new(),
            mangohud_for_games: false,
            gamescope_big_picture: false,
            steam_launch_presets: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GamingFlatpakState {
    #[serde(default)]
    pub optimized_apps: Vec<String>,
    #[serde(default)]
    pub last_run_unix: Option<u64>,
}

pub fn gaming_config_path() -> std::path::PathBuf {
    super::config_dir().join("gaming.json")
}

pub fn gaming_flatpak_state_path() -> std::path::PathBuf {
    super::config_dir().join("gaming-flatpak.json")
}

pub fn load_gaming_config() -> GamingConfig {
    let path = gaming_config_path();
    if path.exists()
        && let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(cfg) = serde_json::from_str(&text)
    {
        return sanitize(cfg);
    }
    GamingConfig::default()
}

pub fn save_gaming_config(cfg: &GamingConfig) -> std::io::Result<()> {
    super::ensure_config_dirs()?;
    crate::persist::write_json_atomic(&gaming_config_path(), &sanitize(cfg.clone()))
}

pub fn save_default_gaming_config() -> std::io::Result<()> {
    let path = gaming_config_path();
    if path.exists() {
        return Ok(());
    }
    save_gaming_config(&GamingConfig::default())
}

pub fn load_gaming_flatpak_state() -> GamingFlatpakState {
    let path = gaming_flatpak_state_path();
    if path.exists()
        && let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(state) = serde_json::from_str(&text)
    {
        return state;
    }
    GamingFlatpakState::default()
}

pub fn save_gaming_flatpak_state(state: &GamingFlatpakState) -> std::io::Result<()> {
    super::ensure_config_dirs()?;
    crate::persist::write_json_atomic(&gaming_flatpak_state_path(), state)
}

fn sanitize(cfg: GamingConfig) -> GamingConfig {
    let mut out = cfg;
    let mut paths = Vec::new();
    for raw in out.extra_steam_paths.drain(..) {
        match crate::gaming_paths::validate_steam_library_path(&raw) {
            Some(canon) => {
                let s = canon.to_string_lossy().into_owned();
                if !paths.contains(&s) {
                    paths.push(s);
                }
            }
            None => {
                tracing::warn!(
                    path = %raw,
                    "rejected gaming.json extra_steam_paths entry (fail-closed)"
                );
            }
        }
    }
    out.extra_steam_paths = paths;

    let mut profiles: Vec<GameScopeProfile> = Vec::new();
    for mut profile in out.gamescope_profiles.drain(..) {
        if profile.steam_app_id == 0 {
            tracing::warn!("rejected gaming.json gamescope_profiles entry (app id 0)");
            continue;
        }
        match sanitize_gamescope_args(&profile.args) {
            Some(args) => profile.args = args,
            None => {
                tracing::warn!(
                    app_id = profile.steam_app_id,
                    args = %profile.args,
                    "rejected gaming.json gamescope_profiles args (fail-closed)"
                );
                continue;
            }
        }
        if let Some(existing) = profiles
            .iter_mut()
            .find(|p| p.steam_app_id == profile.steam_app_id)
        {
            *existing = profile;
        } else {
            profiles.push(profile);
        }
    }
    profiles.sort_by_key(|p| p.steam_app_id);
    out.gamescope_profiles = profiles;
    out.steam_launch_presets = crate::steam_presets::sanitize_steam_launch_presets(std::mem::take(
        &mut out.steam_launch_presets,
    ));
    out
}

/// Whether `program` looks like a game or game launcher (shared with compositor).
pub fn command_prefers_dgpu(program: &str) -> bool {
    let p = program.to_ascii_lowercase();
    const NEEDLES: &[&str] = &[
        "steam",
        "gamepadui",
        "gamescope",
        "lutris",
        "heroic",
        "bottles",
        "proton",
        "wine",
        ".exe",
        "mangohud",
        "gamemoderun",
        "steam_app_",
    ];
    NEEDLES.iter().any(|n| p.contains(n))
}

/// Older Electron shells whose native Wayland GPU path crash-loops on Metis
/// (Electron 32 / Chrome 128: `RGBA_8888` SCANOUT → Intel `ENOMEM` → GPU exit
/// 134). Newer Electron (Cursor 42) is fine on Wayland. Prefer XWayland for
/// these so they open as quickly as under GNOME.
pub fn command_prefers_x11_ozone(program: &str) -> bool {
    let p = program.to_ascii_lowercase();
    const NEEDLES: &[&str] = &[
        "github-desktop",
        "github desktop",
        // Shift / old Slack Electron builds share the same SCANOUT bug class.
        "github.com.desktop",
    ];
    NEEDLES.iter().any(|n| p.contains(n))
}

/// Chromium/Electron/Ozone desktop shells (GitHub Desktop, Cursor, VS Code, …).
///
/// These speak Wayland dmabuf feedback for device selection. Forcing
/// `DRI_PRIME` / NVIDIA PRIME offload onto a different GPU than the compositor
/// causes GBM `SCANOUT` failures and Intel `ENOMEM` GPU-process crash loops
/// (multi-second / multi-minute launches under Metis that work fine on GNOME).
pub fn command_is_ozone_client(program: &str) -> bool {
    let p = program.to_ascii_lowercase();
    if p.contains("chromedriver") {
        return false;
    }
    const NEEDLES: &[&str] = &[
        "github-desktop",
        "github desktop",
        "/electron",
        "electron ",
        "electron-",
        "/cursor",
        "cursor-",
        "code -",
        "/code ",
        "code-insiders",
        "slack",
        "discord",
        "figma",
        "spotify",
        "1password",
        "obsidian",
        "notion",
        "signal-desktop",
        "element-desktop",
        "teams",
        "zoom",
    ];
    if NEEDLES.iter().any(|n| p.contains(n)) {
        return true;
    }
    // Chromium / Chrome / Edge / Brave / Opera / Vivaldi — Ozone Wayland.
    command_is_web_browser(program)
        && (p.contains("chrom")
            || p.contains("brave")
            || p.contains("msedge")
            || p.contains("microsoft-edge")
            || p.contains("opera")
            || p.contains("vivaldi"))
}

/// Whether `program` looks like a web browser (Chrome / Firefox / Edge / …).
///
/// Browsers stay on the compositor GPU in Auto mode (Wayland dmabuf). Steering
/// them onto a discrete GPU while Metis scans out on the iGPU causes cross-GPU
/// buffer pressure and slow / crashing launches. They do **not** count as a
/// "game session" for GameMode / performance-profile hooks.
pub fn command_is_web_browser(program: &str) -> bool {
    let p = program.to_ascii_lowercase();
    if p.contains("chromedriver")
        || p.contains("electron")
        || p.contains("/cursor")
        || p.contains("cursor-")
        || p.contains("code -")
        || p.contains("/code ")
        || p.contains("slack")
        || p.contains("discord")
        || p.contains("github-desktop")
    {
        return false;
    }
    // Flatpak / desktop-id style.
    if p.contains("org.mozilla.firefox")
        || p.contains("com.google.chrome")
        || p.contains("com.brave.browser")
        || p.contains("com.microsoft.edge")
        || p.contains("org.chromium.chromium")
        || p.contains("com.opera.opera")
        || p.contains("com.vivaldi.vivaldi")
    {
        return true;
    }
    let base = p
        .rsplit(['/', ' '])
        .next()
        .unwrap_or(p.as_str())
        .trim_end_matches(".desktop");
    const BROWSERS: &[&str] = &[
        "firefox",
        "google-chrome",
        "chromium",
        "chromium-browser",
        "brave",
        "brave-browser",
        "microsoft-edge",
        "msedge",
        "vivaldi",
        "vivaldi-bin",
        "opera",
        "chrome",
    ];
    BROWSERS.iter().any(|b| {
        base == *b || base.starts_with(&format!("{b}-")) || base.starts_with(&format!("{b}."))
    })
}

/// Resolve whether a compositor spawn should prefer the discrete GPU.
pub fn prefer_dgpu_for_launch(program: &str, cfg: &GamingConfig) -> bool {
    // Chromium / Electron must share the compositor's GPU for Wayland dmabuf
    // import — never steer them onto a discrete card (breaks even with
    // AlwaysDgpu / METIS_GAME_GPU=dgpu).
    if command_is_ozone_client(program) {
        return false;
    }
    if let Ok(v) = std::env::var("METIS_GAME_GPU") {
        return match v.as_str() {
            "dgpu" => true,
            "igpu" | "off" => false,
            _ => resolve_graphics_mode(program, cfg),
        };
    }
    resolve_graphics_mode(program, cfg)
}

fn resolve_graphics_mode(program: &str, cfg: &GamingConfig) -> bool {
    match cfg.graphics_mode {
        GraphicsMode::Off | GraphicsMode::AlwaysIgpu => false,
        GraphicsMode::AlwaysDgpu => true,
        GraphicsMode::Auto | GraphicsMode::DesktopIgpuGamesDgpu => {
            // Games / launchers only (browsers stay on the compositor GPU).
            let wants_dgpu = command_prefers_dgpu(program);
            wants_dgpu && !(cfg.on_battery_prefer_igpu && on_battery())
        }
    }
}

/// Best-effort: laptop on battery (not charging / full).
pub fn on_battery() -> bool {
    let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") else {
        return false;
    };
    for entry in dir.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("BAT") {
            continue;
        }
        if let Ok(status) = std::fs::read_to_string(entry.path().join("status")) {
            let s = status.trim();
            return s != "Charging" && s != "Full" && s != "Not charging";
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_web_browsers() {
        assert!(command_is_web_browser("firefox"));
        assert!(command_is_web_browser("/usr/bin/google-chrome-stable"));
        assert!(command_is_web_browser("chromium-browser"));
        assert!(command_is_web_browser("flatpak run com.google.Chrome"));
        assert!(command_is_web_browser("brave-browser"));
        assert!(!command_is_web_browser("cursor"));
        assert!(!command_is_web_browser("/usr/share/cursor/chrome-sandbox"));
        assert!(!command_is_web_browser("steam"));
        assert!(!command_is_web_browser("chromedriver"));
    }

    #[test]
    fn ozone_and_browsers_stay_on_compositor_gpu_in_auto() {
        let cfg = GamingConfig {
            graphics_mode: GraphicsMode::Auto,
            on_battery_prefer_igpu: false,
            ..GamingConfig::default()
        };
        assert!(command_is_ozone_client("github-desktop"));
        assert!(command_prefers_x11_ozone("github-desktop"));
        assert!(!command_prefers_x11_ozone("/usr/share/cursor/cursor"));
        assert!(command_is_ozone_client("/usr/share/cursor/cursor"));
        assert!(command_is_ozone_client("/snap/bin/chromium"));
        assert!(!prefer_dgpu_for_launch("github-desktop", &cfg));
        assert!(!prefer_dgpu_for_launch("google-chrome-stable", &cfg));
        assert!(!prefer_dgpu_for_launch("firefox", &cfg));
        assert!(!prefer_dgpu_for_launch("gedit", &cfg));
        // Games still prefer dGPU.
        assert!(prefer_dgpu_for_launch("steam", &cfg));
        // AlwaysDgpu must still leave Ozone on the compositor GPU.
        let always = GamingConfig {
            graphics_mode: GraphicsMode::AlwaysDgpu,
            ..GamingConfig::default()
        };
        assert!(!prefer_dgpu_for_launch("github-desktop", &always));
        assert!(prefer_dgpu_for_launch("steam", &always));
    }

    #[test]
    fn gamescope_args_sanitize() {
        assert_eq!(
            sanitize_gamescope_args("  -W 1920 -H 1080 -f  "),
            Some("-W 1920 -H 1080 -f".into())
        );
        assert_eq!(sanitize_gamescope_args(""), Some(String::new()));
        assert!(sanitize_gamescope_args("-W 1920; rm -rf /").is_none());
        assert!(sanitize_gamescope_args("$(reboot)").is_none());
        assert!(sanitize_gamescope_args("-e 'evil'").is_none());
    }

    #[test]
    fn gamescope_profiles_dedupe_and_drop_bad() {
        let cfg = GamingConfig {
            gamescope_profiles: vec![
                GameScopeProfile {
                    steam_app_id: 570,
                    args: "-f".into(),
                },
                GameScopeProfile {
                    steam_app_id: 570,
                    args: "-W 1280 -H 720".into(),
                },
                GameScopeProfile {
                    steam_app_id: 0,
                    args: "-f".into(),
                },
                GameScopeProfile {
                    steam_app_id: 730,
                    args: "-f; id".into(),
                },
            ],
            ..GamingConfig::default()
        };
        let clean = sanitize(cfg);
        assert_eq!(clean.gamescope_profiles.len(), 1);
        assert_eq!(clean.gamescope_profiles[0].steam_app_id, 570);
        assert_eq!(clean.gamescope_profiles[0].args, "-W 1280 -H 720");
    }
}
