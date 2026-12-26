//! Shared Metis configuration: pure serde + filesystem types consumed by both the
//! shell (`metis-shell`) and the settings app (`metis-settings`). No GTK here so
//! the settings binary can link it without pulling in the shell.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod accessibility;
pub mod auth;
pub mod bar;
pub mod calendars;
pub mod clocks;
pub mod css;
pub mod dashboard;
pub mod datetime;
pub mod decorations;
pub mod defaults;
pub mod desktop_widgets;
pub mod encode_gpus;
pub mod game_rules;
pub mod gaming;
pub mod gaming_paths;
pub mod gpu_offload;
pub mod graphics;
pub mod greeter;
pub mod icons;
pub mod input;
pub mod keybinds;
pub mod kitty;
pub mod launch_tweaks;
pub mod locale;
pub mod lock;
pub mod menu;
pub mod output_identity;
pub mod output_profiles;
pub mod outputs;
pub mod persist;
pub mod power;
pub mod remote;
pub mod reset;
pub mod rudp;
pub mod sanitize;
pub mod scratchpad;
pub mod screenshot;
pub mod search;
pub mod session;
pub mod startup;
pub mod steam_launch;
pub mod steam_paths;
pub mod steam_presets;
pub mod steam_vdf;
pub mod steam_wrapper;
pub mod system_bin;
pub mod theme;
pub mod updates;
pub mod viewer;
pub mod wallpaper;
pub mod weather;
pub mod widget_ext;
pub mod xwayland_policy;

pub use defaults::{
    DefaultAppRole, candidate_apps_for_role, query_default_app, set_default_app,
    sync_default_from_menu_executable,
};
pub use icons::{
    CURSOR_SIZE_MAX, CURSOR_SIZE_MIN, DEFAULT_CURSOR_SIZE, IconThemeInfo, IconsConfig,
    apply_session_cursor_theme, apply_session_icon_theme, configured_cursor_size,
    configured_cursor_theme, discover_cursor_themes, discover_icon_themes,
    install_icon_theme_archive, load_icons_config, remove_user_icon_theme,
    resolve_app_icon_override, resolve_brand_launcher_path, resolve_brand_settings_path,
    save_icons_config, sync_session_cursor_theme_from_config, sync_session_icon_theme_from_config,
};
pub use output_identity::{output_identity, topology_fingerprint};
pub use output_profiles::{
    OutputProfilesConfig, OutputTopologyProfile, ProfileMonitor, load_output_profiles_config,
    materialize_to_outputs, new_profile_id, output_profiles_config_path, profile_from_live,
    save_output_profiles_config,
};
pub use scratchpad::{
    ScratchpadConfig, load_scratchpad_config, save_scratchpad_config, scratchpad_config_path,
};
pub use session::{
    SESSION_SNAPSHOT_VERSION, SessionConfig, SessionOutputSnapshot, SessionPixelRect,
    SessionSnapshot, SessionTileRect, SessionWindowSnapshot, is_metis_chrome_app_id,
    load_session_config, load_session_snapshot, mark_session_snapshot_ineligible,
    match_restore_slot, metis_state_dir, resolve_desktop_id_for_app_id, save_session_config,
    save_session_snapshot, session_clean_exit_marker_path, session_config_path,
    session_snapshot_path, startup_id_covered_by_restore, unique_desktop_ids_for_restore,
    unix_now_secs, write_session_clean_exit_marker,
};

use serde::{Deserialize, Serialize};

// `ThemeMode` is re-exported below via `pub use theme::{...}`, which also brings it
// into this module's scope for the path helpers.

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    pub onboarding_complete: bool,
    /// Current wizard step (0-based) while [`Self::onboarding_complete`] is false.
    /// Restored after a mid-wizard session restart; cleared on finish/skip.
    #[serde(default)]
    pub onboarding_step: u32,
    #[serde(default)]
    pub gaming_setup_complete: bool,
    #[serde(default = "default_show_briefing")]
    pub show_briefing_on_login: bool,
    /// Session UI graphics profile (Auto / Compatibility / Normal). Independent of
    /// Gaming's PRIME `graphics_mode`.
    #[serde(default)]
    pub graphics_profile: graphics::GraphicsProfile,
    /// When true, XWayland also listens on the abstract Unix socket
    /// (`@/tmp/.X11-unix/...`). Default false for slightly tighter local exposure;
    /// one shared X11 server remains either way unless `xwayland_mode` is isolated.
    #[serde(default = "default_false")]
    pub xwayland_abstract_socket: bool,
    /// X11 isolation mode (Phase 15 §E / 18 D). `shared` (default) = one XWayland
    /// for all X11 clients. `isolated` = soft second bucket for gaming-class
    /// launches (lazy-spawned). Not a sandbox — same-UID can still open either
    /// display.
    #[serde(default)]
    pub xwayland_mode: XwaylandMode,
    /// Which launches use the gaming XWayland bucket when isolated (Phase 18 D).
    #[serde(default)]
    pub xwayland_policy: xwayland_policy::XwaylandPolicy,
}

/// How many XWayland servers Metis runs (Phase 15 §E).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XwaylandMode {
    #[default]
    Shared,
    Isolated,
}

fn default_theme() -> String {
    "dark".into()
}

fn default_show_briefing() -> bool {
    true
}

fn default_false() -> bool {
    false
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            onboarding_complete: false,
            onboarding_step: 0,
            gaming_setup_complete: false,
            show_briefing_on_login: default_show_briefing(),
            graphics_profile: graphics::GraphicsProfile::default(),
            xwayland_abstract_socket: default_false(),
            xwayland_mode: XwaylandMode::default(),
            xwayland_policy: xwayland_policy::XwaylandPolicy::default(),
        }
    }
}

fn sanitize_app_config(mut cfg: AppConfig) -> AppConfig {
    cfg.xwayland_policy = cfg.xwayland_policy.sanitize();
    cfg
}

pub fn config_dir() -> std::path::PathBuf {
    // On Linux, ProjectDirs uses only the `application` component for the path,
    // so `application = "metis"` yields ~/.config/metis (the documented location).
    directories::ProjectDirs::from("com", "metis", "metis")
        .map(|dirs| dirs.config_dir().to_path_buf())
        .unwrap_or_else(|| {
            std::env::var("HOME")
                .map(|h| std::path::PathBuf::from(h).join(".config/metis"))
                .unwrap_or_else(|_| std::path::PathBuf::from(".config/metis"))
        })
}

/// Process-wide lock for tests that mutate `XDG_*` / `HOME` env vars.
///
/// Per-module `Mutex`es are not enough: `calendars` / `clocks` / `viewer` tests
/// must not interleave `set_var("XDG_CONFIG_HOME", …)` or load/save can resolve
/// different paths mid-call.
#[cfg(test)]
pub mod test_env {
    use std::sync::{Mutex, MutexGuard};

    static LOCK: Mutex<()> = Mutex::new(());

    pub fn lock() -> MutexGuard<'static, ()> {
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub fn ensure_config_dirs() -> std::io::Result<()> {
    std::fs::create_dir_all(config_dir())?;
    std::fs::create_dir_all(config_dir().join("themes"))?;
    Ok(())
}

pub fn app_config_path() -> std::path::PathBuf {
    config_dir().join("config.json")
}

pub fn desk_config_path() -> std::path::PathBuf {
    config_dir().join("desk.json")
}

pub fn briefing_config_path() -> std::path::PathBuf {
    config_dir().join("briefing.json")
}

pub fn theme_file_path(mode: &ThemeMode) -> std::path::PathBuf {
    theme_file_path_for_name(match mode {
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
        ThemeMode::System => "system",
    })
}

pub fn theme_file_path_for_name(name: &str) -> std::path::PathBuf {
    config_dir().join("themes").join(format!("{name}.json"))
}

pub fn load_app_config() -> AppConfig {
    let path = app_config_path();
    if path.exists()
        && let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(cfg) = serde_json::from_str(&text)
    {
        return sanitize_app_config(cfg);
    }
    AppConfig::default()
}

pub fn save_app_config(config: &AppConfig) -> std::io::Result<()> {
    ensure_config_dirs()?;
    let path = app_config_path();
    let config = sanitize_app_config(config.clone());
    persist::write_json_atomic(&path, &config)
}

pub fn load_theme_preference() -> Option<ThemeMode> {
    let cfg = load_app_config();
    match cfg.theme.as_str() {
        "light" => Some(ThemeMode::Light),
        "system" => Some(ThemeMode::System),
        _ => Some(ThemeMode::Dark),
    }
}

pub fn save_theme_preference(mode: ThemeMode) -> std::io::Result<()> {
    let mut cfg = load_app_config();
    cfg.theme = match mode {
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
        ThemeMode::System => "system",
    }
    .into();
    let result = save_app_config(&cfg);
    // Always stamp the chosen mode so apps (Metis Viewer) can follow Appearance
    // even when config.json is momentarily unwritable.
    let _ = write_appearance_mode_stamp(mode);
    result
}

/// Sidecar written on every Appearance Light/Dark click (`appearance.mode`).
pub fn write_appearance_mode_stamp(mode: ThemeMode) -> std::io::Result<()> {
    ensure_config_dirs()?;
    let label = match mode {
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
        ThemeMode::System => "system",
    };
    let path = config_dir().join("appearance.mode");
    persist::write_bytes_atomic(&path, format!("{label}\n").as_bytes())
}

/// Read [`write_appearance_mode_stamp`], if present.
pub fn load_appearance_mode_stamp() -> Option<ThemeMode> {
    let path = config_dir().join("appearance.mode");
    let text = std::fs::read_to_string(path).ok()?;
    match text.trim() {
        "light" => Some(ThemeMode::Light),
        "dark" => Some(ThemeMode::Dark),
        "system" => Some(ThemeMode::System),
        _ => None,
    }
}

/// Preference for UI theming: stamp (latest Appearance click) then `config.json`.
pub fn load_theme_preference_for_ui() -> ThemeMode {
    load_appearance_mode_stamp()
        .or_else(load_theme_preference)
        .unwrap_or(ThemeMode::Dark)
}

/// Resolved theme for GTK apps: preference mode, token file name, tokens, dark flag.
///
/// `system_prefers_dark` comes from the host (GTK `prefer-dark`, portal, etc.);
/// this helper stays GTK-free.
#[derive(Debug, Clone)]
pub struct ResolvedUiTheme {
    pub mode: ThemeMode,
    pub name: &'static str,
    pub tokens: ThemeTokens,
    pub is_dark: bool,
}

/// Resolve the active UI theme from [`load_theme_preference_for_ui`].
pub fn resolve_ui_theme(system_prefers_dark: bool) -> ResolvedUiTheme {
    resolve_ui_theme_for_mode(load_theme_preference_for_ui(), system_prefers_dark)
}

/// Resolve tokens for an explicit [`ThemeMode`] (e.g. Settings live preview before save).
pub fn resolve_ui_theme_for_mode(mode: ThemeMode, system_prefers_dark: bool) -> ResolvedUiTheme {
    let is_dark = match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => system_prefers_dark,
    };
    let name = if is_dark { "dark" } else { "light" };
    ResolvedUiTheme {
        mode,
        name,
        tokens: load_theme_tokens(name),
        is_dark,
    }
}

pub fn load_graphics_profile() -> graphics::GraphicsProfile {
    load_app_config().graphics_profile
}

pub fn save_graphics_profile(profile: graphics::GraphicsProfile) -> std::io::Result<()> {
    let mut cfg = load_app_config();
    cfg.graphics_profile = profile;
    save_app_config(&cfg)
}

/// `color-scheme` / `gtk-theme` values for `org.gnome.desktop.interface`.
///
/// Libadwaita follows `color-scheme`. Older GTK / `xdg-desktop-portal-gtk`
/// (FileChooser, etc.) still key off the `gtk-theme` name — keep `Adwaita-dark`
/// for dark mode so portal dialogs match Metis instead of opening light Adwaita.
pub fn appearance_gsettings_values(mode: ThemeMode) -> (&'static str, &'static str) {
    match mode {
        ThemeMode::Dark => ("prefer-dark", "Adwaita-dark"),
        ThemeMode::Light => ("prefer-light", "Adwaita"),
        ThemeMode::System => ("default", "Adwaita"),
    }
}

/// `GTK_THEME` for spawned clients (`Adwaita:dark` / `Adwaita`). Helps GTK4 apps
/// that do not yet read the Settings portal.
pub fn appearance_gtk_theme_env(mode: ThemeMode) -> Option<&'static str> {
    match mode {
        ThemeMode::Dark => Some("Adwaita:dark"),
        ThemeMode::Light => Some("Adwaita"),
        ThemeMode::System => None,
    }
}

/// GNOME WM preference for CSD traffic lights (`org.gnome.desktop.wm.preferences`).
///
/// Fresh Ubuntu images (and some greeter leftovers) ship `appmenu:close`, which
/// hides minimize/maximize on Firefox, Chromium, and GTK headerbars. Metis owns
/// the session, so we normalize to the full Ubuntu/GNOME layout.
pub const SESSION_WM_BUTTON_LAYOUT: &str = "appmenu:minimize,maximize,close";

/// GTK decoration layout string (`org.gnome.desktop.interface gtk-decoration-layout`
/// when the schema key exists) and the Settings portal value for the same idea.
pub const SESSION_GTK_DECORATION_LAYOUT: &str = "icon:minimize,maximize,close";

/// Best-effort sync so non-Metis GTK / browser CSD follows Metis light/dark and
/// shows minimize + maximize + close (not close-only).
pub fn apply_session_appearance_gsettings(mode: ThemeMode) {
    let (scheme, gtk_theme) = appearance_gsettings_values(mode);
    let _ = std::process::Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "color-scheme", scheme])
        .status();
    let _ = std::process::Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "gtk-theme", gtk_theme])
        .status();
    let _ = std::process::Command::new("gsettings")
        .args([
            "set",
            "org.gnome.desktop.wm.preferences",
            "button-layout",
            SESSION_WM_BUTTON_LAYOUT,
        ])
        .status();
    // Present on full GNOME schema installs; missing on some minimal images.
    let _ = std::process::Command::new("gsettings")
        .args([
            "set",
            "org.gnome.desktop.interface",
            "gtk-decoration-layout",
            SESSION_GTK_DECORATION_LAYOUT,
        ])
        .status();
}

/// Apply gsettings from the persisted theme preference (session start / portal).
pub fn sync_session_appearance_from_config() {
    let mode = load_theme_preference().unwrap_or(ThemeMode::Dark);
    apply_session_appearance_gsettings(mode);
    crate::icons::sync_session_icon_theme_from_config();
}

pub fn mark_onboarding_complete() -> std::io::Result<()> {
    let mut cfg = load_app_config();
    cfg.onboarding_complete = true;
    cfg.onboarding_step = 0;
    save_app_config(&cfg)
}

/// Persist the in-progress wizard step (no-op once onboarding is complete).
pub fn save_onboarding_step(step: u32) -> std::io::Result<()> {
    let mut cfg = load_app_config();
    if cfg.onboarding_complete {
        return Ok(());
    }
    if cfg.onboarding_step == step {
        return Ok(());
    }
    cfg.onboarding_step = step;
    save_app_config(&cfg)
}

/// Open (or re-open) the wizard from step 0 — used by Settings "Run setup again".
pub fn reset_onboarding_progress() -> std::io::Result<()> {
    let mut cfg = load_app_config();
    cfg.onboarding_complete = false;
    cfg.onboarding_step = 0;
    save_app_config(&cfg)
}

/// Clamp a saved step into `0..step_count` for resume.
pub fn clamped_onboarding_step(step_count: usize) -> usize {
    if step_count == 0 {
        return 0;
    }
    let step = load_app_config().onboarding_step as usize;
    step.min(step_count - 1)
}

pub fn mark_gaming_setup_complete() -> std::io::Result<()> {
    let mut cfg = load_app_config();
    cfg.gaming_setup_complete = true;
    save_app_config(&cfg)
}

/// Persist a theme token set to `themes/<name>.json` (used by the settings app's
/// Appearance page). The shell's file watcher re-applies it live.
pub fn save_theme_tokens(name: &str, tokens: &theme::ThemeTokens) -> std::io::Result<()> {
    ensure_config_dirs()?;
    let path = theme_file_path_for_name(name);
    // Atomic replace so a crash mid-write cannot leave a corrupt theme that
    // falls back to stock accents.
    persist::write_json_atomic(&path, tokens)
}

/// Load a theme token set from `themes/<name>.json`, falling back to the embedded
/// default for that name (dark/light) when missing or unparsable.
pub fn load_theme_tokens(name: &str) -> theme::ThemeTokens {
    let path = theme_file_path_for_name(name);
    let mut tokens = if path.exists()
        && let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(parsed) = serde_json::from_str(&text)
    {
        parsed
    } else {
        match name {
            "light" => theme::ThemeTokens::light_default(),
            _ => theme::ThemeTokens::dark_default(),
        }
    };
    // Accessibility overrides (high contrast / invert / colour filters) apply on
    // top of the saved theme so chrome stays readable without rewriting theme files.
    tokens.apply_accessibility(&load_accessibility_config());
    tokens
}

pub use accessibility::{
    AccessibilityConfig, ColorFilterType, accessibility_config_path, load_accessibility_config,
    save_accessibility_config,
};
pub use bar::{
    BarBorder, BarConfig, BarDisplays, BarFill, BarFillMode, BarGradientDirection, BarPosition,
    BarWidgetId, BorderMode, ClockConfig, DefaultLayout, TitlebarPillBorder, TrayIconMode,
    WindowBorder, WorkspaceMode, bar_config_path, disable_status_widget, enable_status_widget,
    load_bar_config, rebuild_bar_widgets, sanitize_bar_config, save_bar_config,
    save_default_bar_config, split_bar_widget_layout,
};
pub use calendars::{
    AccountKind, CalendarAccount, CalendarsConfig, calendars_config_path, default_local_dir,
    load_calendars_config, save_calendars_config,
};
pub use clocks::{
    ALARM_SOUNDS, Alarm, AlarmSound, ClocksConfig, alarm_sound_canberra_id, clocks_config_path,
    load_clocks_config, save_clocks_config,
};
pub use css::{
    build_appearance_preview_stylesheet, build_settings_app_stylesheet,
    build_settings_chrome_stylesheet, build_settings_opaque_window, build_stylesheet,
};
pub use dashboard::{
    DashboardConfig, DashboardWidgetId, KNOWN_PROCESS_MONITORS, dashboard_config_path,
    load_dashboard_config, process_monitor_needs_terminal, save_dashboard_config,
    save_default_dashboard_config,
};
pub use datetime::{
    DateTimeConfig, FirstDayOfWeek, datetime_config_path, load_datetime_config,
    save_datetime_config,
};
pub use decorations::{
    DecorationsConfig, DecorationsOverride, decorations_config_path, load_decorations_config,
    save_decorations_config, save_default_decorations_config,
};
pub use desktop_widgets::{
    DesktopWidgetChrome, DesktopWidgetChromeOverride, DesktopWidgetInstance, DesktopWidgetKind,
    DesktopWidgetView, DesktopWidgetsConfig, EqualizerBarShape, EqualizerColorMode,
    EqualizerVizStyle, ResolvedDesktopWidgetChrome, WidgetRect, default_desktop_widget_pack,
    desktop_widgets_config_path, load_desktop_widgets_config, place_instance_no_overlap,
    save_desktop_widgets_config,
};
pub use encode_gpus::{
    ENCODE_GPU_CACHE_VERSION, EncodeCandidate, EncodeCopyPath, EncodeGpu, EncodeGpuCache,
    EncodeGpuKey, EncodeGpuPreference, EncodeRanking, EncodeReason, EncodeScoreInput, GpuVendor,
    encode_gpu_cache_path, gpu_runtime_suspended, load_encode_gpu_cache, on_battery_power,
    rank_encode_candidates, save_encode_gpu_cache,
};
pub use game_rules::{
    GameRulesConfig, WindowRule, WindowRuleOutcome, game_rules_config_path,
    is_embedded_store_launcher, load_game_rules_config, save_game_rules_config,
};
pub use gaming::{
    GameScopeProfile, GamingConfig, GamingFlatpakState, GraphicsMode, command_is_ozone_client,
    command_is_web_browser, command_prefers_dgpu, command_prefers_x11_ozone, gaming_config_path,
    gaming_flatpak_state_path, load_gaming_config, load_gaming_flatpak_state, on_battery,
    prefer_dgpu_for_launch, sanitize_gamescope_args, save_default_gaming_config,
    save_gaming_config, save_gaming_flatpak_state,
};
pub use gaming_paths::{
    OFFLOAD_ENV_KEY_ALLOWLIST, flatpak_env_arg, sanitize_offload_env, sanitize_offload_env_pair,
    shell_export_line, validate_steam_library_path,
};
pub use gpu_offload::{
    GpuOffloadKind, HybridGpuInfo, detect_hybrid_gpu, display_gpu_pci, offload_env_vars,
};
pub use graphics::{
    GraphicsProfile, effective_graphics_compatibility, effective_graphics_profile_label,
    is_virtual_machine, session_graphics_compatibility,
};
pub use greeter::{
    GREETER_CONFIG_PATH, GREETER_WALLPAPER_DIR, GreeterBackgroundSource, GreeterFile, GreeterPaint,
    load_greeter_file, load_system_greeter_file,
};
pub use input::{
    AccelProfile, CapsLockBehavior, ComposeKey, InputConfig, KeyboardConfig, MouseConfig,
    NumLockStartup, ScrollStripConfig, TouchpadConfig, input_config_path, load_input_config,
    save_input_config,
};
pub use keybinds::{
    Chord, KeybindAction, KeybindGroup, KeybindsConfig, ModKey, default_chord,
    keybinds_config_path, load_keybinds_config, reserved_chords, reserved_system_rows,
    save_default_keybinds_config, save_keybinds_config,
};
pub use kitty::{KITTY_DEFAULT_CONF, ensure_kitty_defaults, kitty_config_path};
pub use launch_tweaks::{LaunchTweaks, apply_steam_launch_tweaks, steam_app_id_from_argv};
pub use locale::{LocaleConfig, load_locale_config, locale_config_path, save_locale_config};
pub use lock::{
    LockBackgroundSource, LockConfig, load_lock_config, lock_config_path, save_lock_config,
};
pub use menu::{
    KNOWN_FILE_MANAGERS, KNOWN_TERMINALS, MenuConfig, MenuStyle, argv_in_terminal, binary_in_path,
    load_menu_config, menu_config_path, resolve_executable, resolve_file_manager, resolve_terminal,
    resolve_user_avatar_path, save_menu_config,
};
pub use outputs::{
    DisplayLayoutMode, NightLightSchedule, OutputPrefs, OutputsConfig, format_schedule_hhmm,
    format_schedule_minutes, load_outputs_config, load_outputs_config_with_fallback,
    minutes_to_hhmm, night_light_effective, output_prefs, outputs_config_path, parse_hhmm,
    parse_schedule_input, save_outputs_config, schedule_half_hour_presets,
};
pub use persist::{write_bytes_atomic, write_json_atomic, write_private_bytes_atomic};
pub use power::{
    LidCloseAction, PowerConfig, PowerProfile, load_power_config, power_config_path,
    save_power_config,
};
pub use remote::{
    RemoteBackend, RemoteConfig, load_remote_config, remote_config_path, save_remote_config,
};
pub use reset::{ResetOptions, ResetResult, reset_metis_config, reset_metis_config_at};
pub use rudp::{
    DEFAULT_RUDP_BITRATE_KBPS, DEFAULT_RUDP_PORT, RudpConfig, RudpEncoderBackend, RudpIdentityMeta,
    RudpStreamQuality, RudpVideoCodec, detect_auto_encoder_backend, ensure_rudp_dir,
    fingerprint_cert_der, host_cert_exists, known_hosts_lookup, known_hosts_pin,
    known_hosts_remove, load_rudp_config, load_rudp_identity_meta, normalize_fingerprint,
    read_rudp_host_fingerprint, rudp_config_path, rudp_dir, rudp_host_cert_path,
    rudp_host_key_path, rudp_identity_meta_path, rudp_known_hosts_path, save_rudp_config,
    save_rudp_identity_meta,
};
pub use sanitize::{is_safe_nm_token, validate_nm_id, validate_ssid, validate_vpn_data_fragment};
pub use screenshot::{
    AfterCaptureAction, ScreenshotConfig, ScreenshotMode, expand_save_dir, load_screenshot_config,
    save_default_screenshot_config, save_screenshot_config, screenshot_config_path,
};
pub use search::{
    SearchConfig, SearchExtractors, index_effort_delay_ms, index_effort_workers,
    load_search_config, resolved_search_roots, sanitize_search_config, save_search_config,
    search_config_path,
};
pub use startup::{
    PortalAutostart, StartupConfig, StartupEntry, is_valid_flatpak_app_id, load_startup_config,
    portal_autostart_argv, portal_entry_id, remove_portal_autostart, resolve_desktop_launch_argv,
    sanitize_portal_autostart, sanitize_startup_config, save_startup_config, startup_config_path,
    update_startup_config_locked, upsert_portal_autostart,
};
pub use steam_launch::{
    LaunchOptionStatus, SteamLaunchError, apply_wrapper_launch_option, launch_option_status,
    remove_wrapper_launch_option,
};
pub use steam_paths::{InstalledGame, SteamFlavor, installed_games, steam_running};
pub use steam_presets::{
    CYBERPUNK_2077_APP_ID, GameLaunchPlan, STEAM_FIX_PRESETS, SteamFixPreset, SteamLaunchPreset,
    configured_steam_app_ids, is_safe_env_key, is_safe_launch_token, resolve_game_launch,
    steam_fix_preset, suggested_steam_fix_preset,
};
pub use steam_wrapper::{render_steam_wrappers, target_flavors, wrapper_launch_option};
pub use system_bin::{SYSTEM_BIN_DIRS, find_system_binary};
pub use theme::{SemanticColors, ThemeMode, ThemeTokens};
pub use updates::{
    UpdateSources, UpdatesConfig, load_updates_config, sanitize_updates_config,
    save_updates_config, updates_config_path,
};
pub use viewer::{
    ViewerCertPolicy, ViewerColorDepth, ViewerConfig, ViewerDisplayMode, ViewerHost,
    ViewerHostsView, ViewerNetwork, ViewerPlacement, ViewerProtocol, ViewerRdpOptions,
    clear_viewer_pending_placement, load_viewer_config, remember_host, remove_recent,
    save_hide_rudp_dedicated_tips, save_hosts_view, save_viewer_config,
    set_viewer_pending_placement, take_viewer_pending_placement, viewer_config_path,
};
pub use wallpaper::{
    BackgroundKind, GradientDirection, WALLPAPER_IMAGE_EXTS, WallpaperConfig,
    bundled_wallpaper_dir, bundled_wallpaper_dirs, collect_wallpaper_images,
    collect_wallpaper_images_depth, default_wallpaper_path, list_bundled_wallpapers,
    load_wallpaper_config, load_wallpaper_rgba_cache, parse_hex_rgb, save_wallpaper_config,
    store_wallpaper_rgba_cache, system_wallpaper_dirs, wallpaper_config_path,
    wallpaper_rgba_cache_fresh, wallpaper_rgba_cache_path, wallpaper_store_dir,
};
pub use weather::{
    TempUnit, WeatherConfig, WeatherLocation, load_weather_config, save_weather_config,
    weather_config_path,
};
pub use widget_ext::{
    DiscoveredWidgetExt, HostBindValues, WIDGET_EXT_API, WIDGET_EXT_API_V1, WIDGET_EXT_API_V2,
    WIDGET_EXT_HELPER_MAX_STDOUT, WIDGET_EXT_HELPER_TIMEOUT_SECS, WIDGET_EXT_MAX_COPY,
    WIDGET_EXT_MAX_DEPTH, WIDGET_EXT_MAX_JSON_BYTES, WIDGET_EXT_MAX_NODES, WIDGET_EXT_MAX_STRING,
    WIDGET_EXT_MAX_WASM_BYTES, WidgetExtAction, WidgetExtDiscoverResult, WidgetExtHelper,
    WidgetExtLabelStyle, WidgetExtManifest, WidgetExtNode, WidgetExtSetting, WidgetExtSettingType,
    WidgetExtWasm, default_extension_settings, discover_widget_extensions,
    discover_widget_extensions_detailed, find_widget_extension, interpolate_settings,
    interpolate_template, is_safe_icon_name, is_safe_launch_exec, is_safe_launch_id,
    is_safe_node_id, is_safe_open_uri, is_supported_widget_api, is_valid_extension_id,
    load_widget_extension, load_widget_layout, resolve_helper_exec, resolve_wasm_module,
    run_helper_snapshot, template_needs_host, validate_action, validate_widget_layout,
    widget_ext_search_dirs, widget_wasm_enabled,
};
pub use xwayland_policy::{
    DEFAULT_GAMING_XWAYLAND_PATTERNS, XwaylandPolicy, command_uses_gaming_xwayland,
};

#[cfg(test)]
mod resolve_ui_theme_tests {
    use super::*;

    #[test]
    fn resolve_for_mode_light_and_dark() {
        let light = resolve_ui_theme_for_mode(ThemeMode::Light, true);
        assert_eq!(light.name, "light");
        assert!(!light.is_dark);
        let dark = resolve_ui_theme_for_mode(ThemeMode::Dark, false);
        assert_eq!(dark.name, "dark");
        assert!(dark.is_dark);
    }

    #[test]
    fn resolve_system_follows_host_flag() {
        let darkish = resolve_ui_theme_for_mode(ThemeMode::System, true);
        assert_eq!(darkish.name, "dark");
        assert!(darkish.is_dark);
        let lightish = resolve_ui_theme_for_mode(ThemeMode::System, false);
        assert_eq!(lightish.name, "light");
        assert!(!lightish.is_dark);
    }
}
