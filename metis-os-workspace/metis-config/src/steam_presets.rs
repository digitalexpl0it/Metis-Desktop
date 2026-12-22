//! Per-game Steam fix presets (`gaming.json` `steam_launch_presets`).
//!
//! A preset is a packaged set of environment variables and game arguments that
//! works around a known problem on Metis. Presets reach the game two ways:
//! the `metis-game-run %command%` Steam launch option (see `steam_wrapper`),
//! which covers every launch path, and Metis-spawned `steam -applaunch <id>`
//! (see `launch_tweaks`), which can only pass arguments once Steam is running.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::GamingConfig;

/// A packaged fix. Labels and descriptions are English source strings; the
/// Settings UI translates them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SteamFixPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// Titles this preset was built for (offered first in Settings).
    pub suggested_app_ids: &'static [u32],
    pub env: &'static [(&'static str, &'static str)],
    /// Arguments appended after the game command (`%command% <args>`).
    pub args_after: &'static [&'static str],
    /// Add the hybrid-GPU PRIME offload variables for this machine.
    pub dgpu_offload: bool,
}

/// Cyberpunk 2077.
pub const CYBERPUNK_2077_APP_ID: u32 = 1_091_500;

pub const STEAM_FIX_PRESETS: &[SteamFixPreset] = &[
    SteamFixPreset {
        id: "cyberpunk-red-engine",
        label: "Cyberpunk 2077 / RED Engine",
        description: "Skips REDlauncher, runs Proton on Wayland on the discrete GPU and \
                      disables the VKD3D extensions behind the NVIDIA flash-exit.",
        suggested_app_ids: &[CYBERPUNK_2077_APP_ID],
        env: &[
            (
                "VKD3D_DISABLE_EXTENSIONS",
                "VK_KHR_opacity_micromap,VK_KHR_present_wait",
            ),
            ("PROTON_ENABLE_WAYLAND", "1"),
        ],
        args_after: &["--launcher-skip"],
        dgpu_offload: true,
    },
    SteamFixPreset {
        id: "dgpu-offload",
        label: "Discrete GPU (PRIME)",
        description: "Render on the discrete GPU of a hybrid laptop.",
        suggested_app_ids: &[],
        env: &[],
        args_after: &[],
        dgpu_offload: true,
    },
    SteamFixPreset {
        id: "proton-wayland",
        label: "Proton native Wayland",
        description: "Run Proton with its Wayland driver instead of XWayland. Fixes mouse \
                      lock in some titles and breaks others.",
        suggested_app_ids: &[],
        env: &[("PROTON_ENABLE_WAYLAND", "1")],
        args_after: &[],
        dgpu_offload: false,
    },
    SteamFixPreset {
        id: "mangohud",
        label: "MangoHud overlay",
        description: "Show the MangoHud performance overlay (needs MangoHud installed).",
        suggested_app_ids: &[],
        env: &[("MANGOHUD", "1")],
        args_after: &[],
        dgpu_offload: false,
    },
];

pub fn steam_fix_preset(id: &str) -> Option<&'static SteamFixPreset> {
    STEAM_FIX_PRESETS.iter().find(|p| p.id == id)
}

/// The preset built for `app_id`, if the catalog has one.
pub fn suggested_steam_fix_preset(app_id: u32) -> Option<&'static SteamFixPreset> {
    STEAM_FIX_PRESETS
        .iter()
        .find(|p| p.suggested_app_ids.contains(&app_id))
}

/// One game's preset choice in `gaming.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamLaunchPreset {
    pub steam_app_id: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Catalog id from [`STEAM_FIX_PRESETS`].
    pub preset: String,
}

fn default_true() -> bool {
    true
}

/// Environment variable names: `[A-Za-z_][A-Za-z0-9_]*`, at most 64 bytes.
pub fn is_safe_env_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Values and arguments written to preset files: no whitespace, quotes or
/// shell metacharacters (`[A-Za-z0-9_.,:=/+-]`), at most 512 bytes.
pub fn is_safe_launch_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ',' | ':' | '=' | '/' | '+' | '-')
        })
}

/// Drop entries with app id 0 or an unknown preset, keep the last entry per
/// app, and sort by app id. Converges: sanitizing twice changes nothing.
pub(crate) fn sanitize_steam_launch_presets(
    list: Vec<SteamLaunchPreset>,
) -> Vec<SteamLaunchPreset> {
    let mut out: Vec<SteamLaunchPreset> = Vec::with_capacity(list.len());
    for entry in list {
        if entry.steam_app_id == 0 || steam_fix_preset(&entry.preset).is_none() {
            tracing::warn!(
                app_id = entry.steam_app_id,
                preset = %entry.preset,
                "rejected gaming.json steam_launch_presets entry (fail-closed)"
            );
            continue;
        }
        match out
            .iter_mut()
            .find(|e| e.steam_app_id == entry.steam_app_id)
        {
            Some(existing) => *existing = entry,
            None => out.push(entry),
        }
    }
    out.sort_by_key(|e| e.steam_app_id);
    out
}

/// What to add around one game's command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameLaunchPlan {
    pub env: Vec<(String, String)>,
    /// Wrapper command placed before the game (e.g. `gamescope … --`).
    pub prefix: Vec<String>,
    /// Arguments appended after the game command.
    pub suffix: Vec<String>,
}

impl GameLaunchPlan {
    pub fn is_empty(&self) -> bool {
        self.env.is_empty() && self.prefix.is_empty() && self.suffix.is_empty()
    }

    fn set_env(&mut self, key: &str, value: &str) {
        if !is_safe_env_key(key) || !is_safe_launch_token(value) {
            tracing::warn!(key, "steam preset: unsafe env entry skipped");
            return;
        }
        match self.env.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value.to_string(),
            None => self.env.push((key.to_string(), value.to_string())),
        }
    }
}

/// Combine everything Metis applies to `app_id`: its enabled preset, its
/// Gamescope profile, and the global MangoHud toggle. `offload_env` is this
/// machine's PRIME offload variables (from `offload_env_vars`), used by presets
/// that ask for the discrete GPU.
pub fn resolve_game_launch(
    app_id: u32,
    cfg: &GamingConfig,
    offload_env: Option<&BTreeMap<String, String>>,
) -> GameLaunchPlan {
    let mut plan = GameLaunchPlan::default();
    let preset = cfg
        .steam_launch_presets
        .iter()
        .find(|p| p.enabled && p.steam_app_id == app_id)
        .and_then(|p| steam_fix_preset(&p.preset));
    if let Some(preset) = preset {
        if preset.dgpu_offload
            && let Some(offload) = offload_env
        {
            for (k, v) in offload {
                plan.set_env(k, v);
            }
        }
        for (k, v) in preset.env {
            plan.set_env(k, v);
        }
        plan.suffix = preset
            .args_after
            .iter()
            .filter(|a| is_safe_launch_token(a))
            .map(|a| (*a).to_string())
            .collect();
    }
    if cfg.mangohud_for_games && (preset.is_some() || has_gamescope_profile(cfg, app_id)) {
        plan.set_env("MANGOHUD", "1");
    }
    if let Some(profile) = cfg
        .gamescope_profiles
        .iter()
        .find(|p| p.steam_app_id == app_id)
    {
        plan.prefix.push("gamescope".into());
        plan.prefix
            .extend(profile.args.split_whitespace().map(str::to_string));
        plan.prefix.push("--".into());
    }
    plan
}

fn has_gamescope_profile(cfg: &GamingConfig, app_id: u32) -> bool {
    cfg.gamescope_profiles
        .iter()
        .any(|p| p.steam_app_id == app_id)
}

/// Every app id Metis has launch settings for (enabled presets and Gamescope
/// profiles), sorted and deduplicated.
pub fn configured_steam_app_ids(cfg: &GamingConfig) -> Vec<u32> {
    let mut ids: Vec<u32> = cfg
        .steam_launch_presets
        .iter()
        .filter(|p| p.enabled)
        .map(|p| p.steam_app_id)
        .chain(cfg.gamescope_profiles.iter().map(|p| p.steam_app_id))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GameScopeProfile;

    fn cfg_with(preset: &str, app_id: u32) -> GamingConfig {
        GamingConfig {
            steam_launch_presets: vec![SteamLaunchPreset {
                steam_app_id: app_id,
                enabled: true,
                preset: preset.into(),
            }],
            ..GamingConfig::default()
        }
    }

    #[test]
    fn catalog_is_valid() {
        let mut ids = std::collections::HashSet::new();
        for p in STEAM_FIX_PRESETS {
            assert!(ids.insert(p.id), "duplicate preset id {}", p.id);
            assert!(!p.label.is_empty() && !p.description.is_empty());
            for (k, v) in p.env {
                assert!(is_safe_env_key(k), "{}: bad key {k}", p.id);
                assert!(is_safe_launch_token(v), "{}: bad value {v}", p.id);
            }
            for a in p.args_after {
                assert!(is_safe_launch_token(a), "{}: bad arg {a}", p.id);
            }
        }
        assert_eq!(
            suggested_steam_fix_preset(CYBERPUNK_2077_APP_ID).map(|p| p.id),
            Some("cyberpunk-red-engine")
        );
    }

    #[test]
    fn token_and_key_validation() {
        assert!(is_safe_env_key("PROTON_ENABLE_WAYLAND"));
        assert!(!is_safe_env_key("1BAD"));
        assert!(!is_safe_env_key("A-B"));
        assert!(is_safe_launch_token("VK_KHR_a,VK_KHR_b"));
        assert!(is_safe_launch_token("--launcher-skip"));
        assert!(!is_safe_launch_token("a b"));
        assert!(!is_safe_launch_token("$(id)"));
        assert!(!is_safe_launch_token("'x'"));
        assert!(!is_safe_launch_token(""));
    }

    #[test]
    fn sanitize_drops_unknown_and_converges() {
        let list = vec![
            SteamLaunchPreset {
                steam_app_id: 1_091_500,
                enabled: true,
                preset: "mangohud".into(),
            },
            SteamLaunchPreset {
                steam_app_id: 0,
                enabled: true,
                preset: "mangohud".into(),
            },
            SteamLaunchPreset {
                steam_app_id: 570,
                enabled: true,
                preset: "no-such-preset".into(),
            },
            SteamLaunchPreset {
                steam_app_id: 1_091_500,
                enabled: false,
                preset: "cyberpunk-red-engine".into(),
            },
            SteamLaunchPreset {
                steam_app_id: 440,
                enabled: true,
                preset: "proton-wayland".into(),
            },
        ];
        let once = sanitize_steam_launch_presets(list);
        assert_eq!(once.len(), 2);
        assert_eq!(once[0].steam_app_id, 440);
        assert_eq!(once[1].preset, "cyberpunk-red-engine");
        assert!(!once[1].enabled);
        assert_eq!(sanitize_steam_launch_presets(once.clone()), once);
    }

    #[test]
    fn cyberpunk_plan_includes_offload_env_and_args() {
        let cfg = cfg_with("cyberpunk-red-engine", CYBERPUNK_2077_APP_ID);
        let mut offload = BTreeMap::new();
        offload.insert("__NV_PRIME_RENDER_OFFLOAD".to_string(), "1".to_string());
        let plan = resolve_game_launch(CYBERPUNK_2077_APP_ID, &cfg, Some(&offload));
        assert!(
            plan.env
                .contains(&("__NV_PRIME_RENDER_OFFLOAD".into(), "1".into()))
        );
        assert!(
            plan.env
                .contains(&("PROTON_ENABLE_WAYLAND".into(), "1".into()))
        );
        assert_eq!(plan.suffix, vec!["--launcher-skip"]);
        assert!(plan.prefix.is_empty());

        let no_gpu = resolve_game_launch(CYBERPUNK_2077_APP_ID, &cfg, None);
        assert!(!no_gpu.env.iter().any(|(k, _)| k.starts_with("__NV")));
    }

    #[test]
    fn disabled_or_unconfigured_games_get_nothing() {
        let mut cfg = cfg_with("proton-wayland", 440);
        assert!(resolve_game_launch(570, &cfg, None).is_empty());
        cfg.steam_launch_presets[0].enabled = false;
        assert!(resolve_game_launch(440, &cfg, None).is_empty());
        assert!(configured_steam_app_ids(&cfg).is_empty());
    }

    #[test]
    fn gamescope_profile_becomes_prefix_and_mangohud_applies() {
        let cfg = GamingConfig {
            gamescope_profiles: vec![GameScopeProfile {
                steam_app_id: 570,
                args: "-W 1280 -H 720".into(),
            }],
            mangohud_for_games: true,
            ..cfg_with("proton-wayland", 440)
        };
        let plan = resolve_game_launch(570, &cfg, None);
        assert_eq!(
            plan.prefix,
            vec!["gamescope", "-W", "1280", "-H", "720", "--"]
        );
        assert_eq!(plan.env, vec![("MANGOHUD".to_string(), "1".to_string())]);
        assert_eq!(configured_steam_app_ids(&cfg), vec![440, 570]);
    }
}
