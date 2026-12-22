//! Installs the `metis-game-run` Steam launch-option wrapper and renders one
//! preset file per configured game next to it.
//!
//! Native Steam uses `$XDG_DATA_HOME/metis/steam/`. Flatpak Steam cannot see
//! host paths, so it gets a copy under its own data dir
//! (`~/.var/app/com.valvesoftware.Steam/data/metis/steam/`), which is mounted
//! at the same path inside the sandbox. The wrapper is a POSIX `sh` script so
//! it runs inside the Steam runtime too.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::steam_paths::{self, SteamFlavor};
use crate::{GameLaunchPlan, GamingConfig};

pub const WRAPPER_NAME: &str = "metis-game-run";
const WRAPPER_SCRIPT: &str = include_str!("../../assets/steam/metis-game-run");
const PRESETS_DIR: &str = "presets";

/// Directory holding the wrapper and its `presets/` for a Steam flavor.
pub fn wrapper_dir(flavor: SteamFlavor) -> Option<PathBuf> {
    match flavor {
        SteamFlavor::Native => steam_paths::data_home().map(|d| d.join("metis/steam")),
        SteamFlavor::Flatpak => {
            steam_paths::flatpak_steam_home().map(|d| d.join("data/metis/steam"))
        }
    }
}

pub fn wrapper_path(flavor: SteamFlavor) -> Option<PathBuf> {
    wrapper_dir(flavor).map(|d| d.join(WRAPPER_NAME))
}

/// The Steam launch option for `flavor`: `"<wrapper>" %command%`. `None` when
/// the path cannot be quoted safely for Steam's shell-style parsing.
pub fn wrapper_launch_option(flavor: SteamFlavor) -> Option<String> {
    let path = wrapper_path(flavor)?;
    let path = path.to_str()?;
    if path.contains(['"', '\\', '$', '`', '\n']) {
        return None;
    }
    Some(format!("\"{path}\" %command%"))
}

/// Steam flavors to install the wrapper for: every detected install, or
/// native when none is found yet (so the launch option can still be copied).
pub fn target_flavors() -> Vec<SteamFlavor> {
    let mut flavors: Vec<SteamFlavor> = Vec::new();
    for root in steam_paths::steam_roots() {
        if !flavors.contains(&root.flavor) {
            flavors.push(root.flavor);
        }
    }
    if flavors.is_empty() {
        flavors.push(SteamFlavor::Native);
    }
    flavors
}

/// Preset file contents for one game (see the wrapper's header for the format).
pub fn render_preset_conf(app_id: u32, plan: &GameLaunchPlan) -> String {
    let mut out =
        format!("# Metis game fixes for Steam app {app_id}. Generated; edits are overwritten.\n");
    for (k, v) in &plan.env {
        out.push_str(&format!("env {k}={v}\n"));
    }
    for tok in &plan.prefix {
        out.push_str(&format!("pre {tok}\n"));
    }
    for tok in &plan.suffix {
        out.push_str(&format!("post {tok}\n"));
    }
    out
}

/// This machine's PRIME offload variables, if it has a hybrid GPU.
fn offload_env() -> Option<BTreeMap<String, String>> {
    let display = crate::display_gpu_pci();
    crate::detect_hybrid_gpu(display.as_deref()).map(|info| crate::offload_env_vars(&info))
}

/// Install the wrapper and presets for every target flavor. Returns the
/// directories written.
pub fn render_steam_wrappers(cfg: &GamingConfig) -> io::Result<Vec<PathBuf>> {
    let offload = offload_env();
    let mut written = Vec::new();
    for flavor in target_flavors() {
        let Some(dir) = wrapper_dir(flavor) else {
            continue;
        };
        render_into(&dir, cfg, offload.as_ref())?;
        written.push(dir);
    }
    Ok(written)
}

/// Write the wrapper (0755) and one preset per configured game into `dir`,
/// removing presets for games no longer configured. Unchanged files are not
/// rewritten.
pub fn render_into(
    dir: &Path,
    cfg: &GamingConfig,
    offload: Option<&BTreeMap<String, String>>,
) -> io::Result<()> {
    let presets = dir.join(PRESETS_DIR);
    std::fs::create_dir_all(&presets)?;

    let script = dir.join(WRAPPER_NAME);
    write_if_changed(&script, WRAPPER_SCRIPT.as_bytes())?;
    let mut perms = std::fs::metadata(&script)?.permissions();
    if perms.mode() & 0o777 != 0o755 {
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms)?;
    }

    let mut keep: BTreeSet<String> = BTreeSet::new();
    for app_id in crate::configured_steam_app_ids(cfg) {
        let plan = crate::resolve_game_launch(app_id, cfg, offload);
        if plan.is_empty() {
            continue;
        }
        let name = format!("{app_id}.conf");
        write_if_changed(
            &presets.join(&name),
            render_preset_conf(app_id, &plan).as_bytes(),
        )?;
        keep.insert(name);
    }
    for entry in std::fs::read_dir(&presets)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".conf") && !keep.contains(&name) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if std::fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    crate::persist::write_bytes_atomic(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameScopeProfile, SteamLaunchPreset};
    use std::process::Command;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("metis-wrapper-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn cfg() -> GamingConfig {
        GamingConfig {
            steam_launch_presets: vec![SteamLaunchPreset {
                steam_app_id: 1_091_500,
                enabled: true,
                preset: "cyberpunk-red-engine".into(),
            }],
            gamescope_profiles: vec![GameScopeProfile {
                steam_app_id: 570,
                args: "-f".into(),
            }],
            ..GamingConfig::default()
        }
    }

    fn run_wrapper(dir: &Path, app_id: &str, cmd: &[&str]) -> String {
        let out = Command::new("sh")
            .arg(dir.join(WRAPPER_NAME))
            .args(cmd)
            .env("SteamAppId", app_id)
            .output()
            .expect("run sh");
        assert!(out.status.success(), "wrapper failed: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn renders_presets_and_prunes_stale() {
        let dir = temp_dir("render");
        render_into(&dir, &cfg(), None).expect("render");
        let mode = std::fs::metadata(dir.join(WRAPPER_NAME))
            .expect("script")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
        let cp = std::fs::read_to_string(dir.join("presets/1091500.conf")).expect("conf");
        assert!(cp.contains("env PROTON_ENABLE_WAYLAND=1\n"));
        assert!(cp.contains("post --launcher-skip\n"));
        let gs = std::fs::read_to_string(dir.join("presets/570.conf")).expect("conf");
        assert!(gs.contains("pre gamescope\npre -f\npre --\n"));

        let mut fewer = cfg();
        fewer.gamescope_profiles.clear();
        render_into(&dir, &fewer, None).expect("render again");
        assert!(!dir.join("presets/570.conf").exists());
        assert!(dir.join("presets/1091500.conf").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrapper_applies_env_and_args_once() {
        let dir = temp_dir("run");
        render_into(&dir, &cfg(), None).expect("render");
        let env_out = run_wrapper(&dir, "1091500", &["sh", "-c", "env"]);
        assert!(env_out.contains("PROTON_ENABLE_WAYLAND=1"));
        assert!(
            env_out
                .contains("VKD3D_DISABLE_EXTENSIONS=VK_KHR_opacity_micromap,VK_KHR_present_wait")
        );

        let args = run_wrapper(&dir, "1091500", &["printf", "%s\\n", "game.exe"]);
        assert_eq!(args, "game.exe\n--launcher-skip\n");
        let dup = run_wrapper(&dir, "1091500", &["printf", "%s\\n", "--launcher-skip"]);
        assert_eq!(dup, "--launcher-skip\n");

        let plain = run_wrapper(&dir, "440", &["printf", "%s\\n", "a b"]);
        assert_eq!(plain, "a b\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrapper_prefix_runs_or_is_skipped_when_missing() {
        let dir = temp_dir("pre");
        std::fs::create_dir_all(dir.join("presets")).expect("mkdir");
        render_into(&dir, &GamingConfig::default(), None).expect("render");
        std::fs::write(dir.join("presets/1.conf"), "pre env\npre PRE_OK=1\n").expect("write");
        let out = run_wrapper(
            &dir,
            "1",
            &["sh", "-c", "echo \"$PRE_OK:$0:$1\"", "x y", "z"],
        );
        assert_eq!(out, "1:x y:z\n");

        std::fs::write(
            dir.join("presets/2.conf"),
            "pre metis-no-such-wrapper-binary\npre --\n",
        )
        .expect("write");
        let out = run_wrapper(&dir, "2", &["printf", "%s\\n", "ok"]);
        assert_eq!(out, "ok\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn launch_option_quotes_path() {
        let _guard = crate::test_env::lock();
        let old = std::env::var_os("XDG_DATA_HOME");
        // SAFETY: tests touching env vars hold `test_env::lock`.
        unsafe { std::env::set_var("XDG_DATA_HOME", "/home/u/.local/share") };
        assert_eq!(
            wrapper_launch_option(SteamFlavor::Native).as_deref(),
            Some("\"/home/u/.local/share/metis/steam/metis-game-run\" %command%")
        );
        unsafe { std::env::set_var("XDG_DATA_HOME", "/home/u/$weird") };
        assert!(wrapper_launch_option(SteamFlavor::Native).is_none());
        match old {
            Some(v) => unsafe { std::env::set_var("XDG_DATA_HOME", v) },
            None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
        }
    }
}
