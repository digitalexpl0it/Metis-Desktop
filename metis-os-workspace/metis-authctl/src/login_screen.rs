//! The Metis login screen as this computer's display manager.
//!
//! - [`collect`] (unprivileged): are greetd, cage and `metis-greeter`
//!   installed, does greetd's config start the Metis greeter, which display
//!   manager boots, and which one to go back to.
//! - [`install`]: the missing distro packages (greetd, cage) with apt-get or
//!   pacman. `metis-greeter` itself comes from the Metis package.
//! - [`setup`]: writes `/etc/greetd/config.toml` for the Metis greeter and the
//!   `metis-greeter` PAM stack, through the same backup / rollback as every
//!   other change.
//! - [`upgrade`]: after a package or from-source install, refresh a greetd
//!   config that already starts `metis-greeter` and rewrite a managed PAM
//!   stack so it matches the current templates. Never switches the display
//!   manager and never replaces a hand-edited stack.
//! - [`turn_on`] / [`turn_off`]: switch `display-manager.service` between
//!   greetd and the display manager that was there before (remembered in
//!   `/var/lib/metis/login-screen.json`).
//!
//! Switching only changes what starts at the next boot; the running display
//! manager is never stopped, because that would end the caller's session.
//! Nothing here runs unless an administrator asks: packages never switch the
//! display manager.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use serde::{Deserialize, Serialize};

use crate::apply::{self, Applied, ApplyOptions, Plan};
use crate::greetd::{self, GreetdHookup};
use crate::model::{AuthChange, Flavor};
use crate::paths::Paths;
use crate::render;
use crate::{AuthMode, AuthctlError};

/// First line of a greetd config written by [`setup`].
const GREETD_WRITTEN_BY: &str = "# Written by metis-authctl";

pub const GREETD_UNIT: &str = "greetd.service";

/// Display managers Metis can go back to, most common first.
pub const KNOWN_DISPLAY_MANAGERS: &[&str] = &[
    "gdm.service",
    "gdm3.service",
    "sddm.service",
    "plasmalogin.service",
    "lightdm.service",
    "cosmic-greeter.service",
    "lxdm.service",
    "ly.service",
];

/// Account greetd runs the greeter as: Debian / Ubuntu, then Arch and others.
pub const GREETER_USERS: &[&str] = &["_greetd", "greeter"];

/// Binaries the login screen needs from the distro, with their packages
/// (same names on Debian / Ubuntu and Arch).
const DISTRO_COMPONENTS: &[(&str, &str)] = &[("greetd", "greetd"), ("cage", "cage")];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoginScreen {
    pub greetd: Option<PathBuf>,
    pub cage: Option<PathBuf>,
    pub greeter: Option<PathBuf>,
    /// greetd's config starts `metis-greeter` and authenticates with the
    /// `metis-greeter` PAM service.
    pub configured: bool,
    /// The greetd command pins the cursor and sends cage logs to the journal.
    pub command_current: bool,
    /// Display manager systemd starts at boot (`display-manager.service`).
    pub boot_dm: Option<String>,
    /// greetd is running right now.
    pub greetd_running: bool,
    /// Display manager turning the Metis login screen off goes back to.
    pub previous_dm: Option<String>,
    /// Distro packages [`install`] would add.
    pub missing_packages: Vec<String>,
    /// [`install`] works on this distribution (Debian / Ubuntu, Arch).
    pub can_install: bool,
    /// NixOS: greetd is configured in `configuration.nix` instead.
    pub nixos: bool,
}

impl LoginScreen {
    /// The Metis login screen starts at the next boot.
    pub fn enabled(&self) -> bool {
        self.boot_dm.as_deref() == Some(GREETD_UNIT) && self.configured
    }

    /// Everything [`turn_on`] needs is installed and set up.
    pub fn ready(&self) -> bool {
        self.greetd.is_some() && self.cage.is_some() && self.greeter.is_some() && self.configured
    }

    /// The running display manager is not the one that boots next.
    pub fn restart_pending(&self) -> bool {
        (self.boot_dm.as_deref() == Some(GREETD_UNIT)) != self.greetd_running
    }
}

/// What [`turn_on`] remembers so [`turn_off`] can undo it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct LoginState {
    /// Unit that was `display-manager.service` before greetd.
    previous: Option<String>,
    /// Debian's `/etc/X11/default-display-manager` before greetd.
    default_display_manager: Option<String>,
}

impl LoginState {
    fn load(paths: &Paths) -> Self {
        fs::read_to_string(&paths.login_state)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self, paths: &Paths) -> Result<(), AuthctlError> {
        let mut json =
            serde_json::to_vec_pretty(self).map_err(|e| AuthctlError::Config(e.to_string()))?;
        json.push(b'\n');
        apply::ensure_state_layout(paths)?;
        apply::write_atomic(&paths.login_state, &json, 0o644)
    }
}

/// Human name of a display manager unit for the UI.
pub fn display_manager_label(unit: &str) -> String {
    let stem = unit.strip_suffix(".service").unwrap_or(unit);
    match stem {
        "gdm" | "gdm3" => "GDM".into(),
        "sddm" => "SDDM".into(),
        "plasmalogin" => "Plasma Login".into(),
        "lightdm" => "LightDM".into(),
        "cosmic-greeter" => "COSMIC Greeter".into(),
        "lxdm" => "LXDM".into(),
        "ly" => "Ly".into(),
        "greetd" => "greetd".into(),
        other => other.to_string(),
    }
}

/// A plain `name.service` unit name (no paths, no option-looking names).
pub fn valid_unit(unit: &str) -> bool {
    unit.len() <= 64
        && unit.ends_with(".service")
        && !unit.starts_with(['-', '.'])
        && unit
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b'-'))
}

fn boot_display_manager(paths: &Paths) -> Option<String> {
    let target = fs::read_link(&paths.display_manager_link).ok()?;
    let unit = target.file_name()?.to_str()?.to_string();
    valid_unit(&unit).then_some(unit)
}

fn usable_fallback(paths: &Paths, unit: &str) -> bool {
    unit != GREETD_UNIT && valid_unit(unit) && paths.unit_file(unit).is_some()
}

fn missing_packages(paths: &Paths) -> Vec<String> {
    DISTRO_COMPONENTS
        .iter()
        .filter(|(bin, _)| paths.binary(bin).is_none())
        .map(|(_, package)| (*package).to_string())
        .collect()
}

/// What Settings and `login-screen status` show. Reads only.
pub fn collect(
    paths: &Paths,
    flavor: Flavor,
    hookup: &GreetdHookup,
    systemd: &dyn Systemd,
) -> LoginScreen {
    let boot_dm = boot_display_manager(paths);
    let previous_dm = LoginState::load(paths)
        .previous
        .filter(|unit| usable_fallback(paths, unit))
        .or_else(|| boot_dm.clone().filter(|unit| usable_fallback(paths, unit)))
        .or_else(|| {
            KNOWN_DISPLAY_MANAGERS
                .iter()
                .find(|unit| usable_fallback(paths, unit))
                .map(|unit| (*unit).to_string())
        });
    LoginScreen {
        greetd: paths.binary("greetd"),
        cage: paths.binary("cage"),
        greeter: paths.binary("metis-greeter"),
        configured: hookup.runs_metis_greeter && hookup.uses_metis_service(),
        command_current: hookup
            .command
            .as_deref()
            .is_some_and(|cmd| command_matches(paths, cmd)),
        boot_dm,
        greetd_running: paths.live && systemd.is_active(GREETD_UNIT),
        previous_dm,
        missing_packages: missing_packages(paths),
        can_install: matches!(flavor, Flavor::Debian | Flavor::Arch),
        nixos: flavor == Flavor::Nixos,
    }
}

/// systemd as far as switching display managers goes.
pub trait Systemd {
    fn is_active(&self, unit: &str) -> bool;
    /// `systemctl enable --force` (replaces a stale `display-manager.service`
    /// alias left by another display manager).
    fn enable(&self, unit: &str) -> Result<(), AuthctlError>;
    fn disable(&self, unit: &str) -> Result<(), AuthctlError>;
}

/// The real `systemctl`, found only in root-owned directories.
pub struct Systemctl;

impl Systemctl {
    fn run(args: &[&str]) -> Result<Output, AuthctlError> {
        let what = format!("systemctl {}", args.join(" "));
        let bin = metis_config::system_bin::find_system_binary("systemctl").ok_or_else(|| {
            AuthctlError::Command {
                what: what.clone(),
                detail: "systemctl not found".into(),
            }
        })?;
        std::process::Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| AuthctlError::Command {
                what,
                detail: e.to_string(),
            })
    }

    fn checked(args: &[&str]) -> Result<(), AuthctlError> {
        let output = Self::run(args)?;
        if output.status.success() {
            Ok(())
        } else {
            Err(AuthctlError::Command {
                what: format!("systemctl {}", args.join(" ")),
                detail: output_tail(&output),
            })
        }
    }
}

impl Systemd for Systemctl {
    fn is_active(&self, unit: &str) -> bool {
        Self::run(&["is-active", "--quiet", unit]).is_ok_and(|o| o.status.success())
    }

    fn enable(&self, unit: &str) -> Result<(), AuthctlError> {
        Self::checked(&["enable", "--force", unit])
    }

    fn disable(&self, unit: &str) -> Result<(), AuthctlError> {
        Self::checked(&["disable", unit])
    }
}

/// Last few lines of a failed command (stderr, else stdout) for the UI.
fn output_tail(output: &Output) -> String {
    let text = if output.stderr.iter().any(|b| !b.is_ascii_whitespace()) {
        String::from_utf8_lossy(&output.stderr)
    } else {
        String::from_utf8_lossy(&output.stdout)
    };
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(4)..].join("\n");
    if tail.is_empty() {
        format!("exited with {}", output.status)
    } else {
        tail.chars().take(800).collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    /// Packages installed (empty: nothing was missing).
    pub packages: Vec<String>,
}

/// Package manager and arguments that install `packages` (fixed names from
/// [`DISTRO_COMPONENTS`], never user input).
pub fn install_command(flavor: Flavor, packages: &[String]) -> Option<(&'static str, Vec<String>)> {
    let (tool, base): (&str, &[&str]) = match flavor {
        Flavor::Debian => (
            "apt-get",
            &["-o", "DPkg::Lock::Timeout=120", "install", "-y", "--"],
        ),
        Flavor::Arch => ("pacman", &["-S", "--needed", "--noconfirm", "--"]),
        _ => return None,
    };
    let mut args: Vec<String> = base.iter().map(|s| (*s).to_string()).collect();
    args.extend(packages.iter().cloned());
    Some((tool, args))
}

/// Install the missing distro packages (root).
pub fn install(paths: &Paths) -> Result<Installed, AuthctlError> {
    let flavor = Flavor::detect(paths);
    if flavor == Flavor::Nixos {
        return Err(AuthctlError::NixManaged(paths.greetd_config.clone()));
    }
    let packages = missing_packages(paths);
    if packages.is_empty() {
        return Ok(Installed::default());
    }
    let (tool, args) = install_command(flavor, &packages).ok_or(
        AuthctlError::UnsupportedFlavor("installing greetd and cage"),
    )?;
    let bin = metis_config::system_bin::find_system_binary(tool).ok_or_else(|| {
        AuthctlError::Command {
            what: tool.into(),
            detail: format!("{tool} not found"),
        }
    })?;
    let run = |args: &[String]| {
        std::process::Command::new(&bin)
            .args(args)
            .env("DEBIAN_FRONTEND", "noninteractive")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| AuthctlError::Command {
                what: tool.into(),
                detail: e.to_string(),
            })
    };
    let mut output = run(&args)?;
    if !output.status.success() && flavor == Flavor::Debian {
        // Stale package lists are the usual cause; refresh once and retry.
        let update = ["-o", "DPkg::Lock::Timeout=120", "update"].map(String::from);
        if run(&update)?.status.success() {
            output = run(&args)?;
        }
    }
    if !output.status.success() {
        return Err(AuthctlError::Command {
            what: format!("installing {}", packages.join(" ")),
            detail: output_tail(&output),
        });
    }
    Ok(Installed { packages })
}

fn toml_path(path: &Path) -> Result<&str, AuthctlError> {
    path.to_str()
        .filter(|s| {
            s.starts_with('/')
                && !s
                    .chars()
                    .any(|c| c == '"' || c == '\\' || c.is_whitespace() || c.is_control())
        })
        .ok_or_else(|| AuthctlError::Invalid(format!("unusable path {}", path.display())))
}

/// Cursor, keyboard, touchpad tap and log wrapper around cage. greetd starts
/// the greeter with a minimal environment, and cage 0.2.1 writes coloured logs
/// to the VT and never turns libinput tap-to-click on.
pub fn command_is_current(cmd: &str) -> bool {
    let logs =
        metis_config::find_system_binary("systemd-cat").is_none() || cmd.contains("systemd-cat");
    let env_bin = metis_config::find_system_binary("env");
    let env = env_bin.is_none()
        || (cmd.contains("XCURSOR_THEME=Adwaita")
            && cmd.contains("XCURSOR_SIZE=24")
            && cmd.contains("WLR_NO_HARDWARE_CURSORS=1")
            && cmd.contains("XKB_DEFAULT_LAYOUT="));
    let tap = env_bin.is_none()
        || greeter_input_preload().is_none_or(|path| {
            path.to_str()
                .is_some_and(|lib| cmd.contains(&format!("LD_PRELOAD={lib}")))
        });
    cmd.contains("metis-greeter") && env && logs && tap
}

/// Login-screen helper library file name.
const GREETER_INPUT_LIB: &str = "libmetis-greeter-input.so";

/// Directories that may hold [`GREETER_INPUT_LIB`], from-source first.
const GREETER_INPUT_DIRS: &[&str] = &[
    "/usr/local/lib/metis",
    "/usr/lib/metis",
    "/usr/lib/x86_64-linux-gnu/metis",
    "/run/current-system/sw/lib/metis",
];

/// Root-owned helper that enables touchpad taps for cage, if it is installed.
fn greeter_input_preload() -> Option<PathBuf> {
    GREETER_INPUT_DIRS
        .iter()
        .map(|dir| Path::new(dir).join(GREETER_INPUT_LIB))
        .find(|path| preload_is_safe(path))
}

/// A preload object must be a root-owned regular file that others cannot write.
fn preload_is_safe(path: &Path) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    meta.is_file() && meta.uid() == 0 && meta.permissions().mode() & 0o022 == 0
}

/// Keyboard settings cage reads at start (`XKB_DEFAULT_*`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct XkbDefaults {
    model: String,
    layout: String,
    variant: String,
    options: String,
}

impl Default for XkbDefaults {
    fn default() -> Self {
        Self {
            model: "pc105".into(),
            layout: "us".into(),
            variant: String::new(),
            options: String::new(),
        }
    }
}

fn xkb_token_ok(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ',' | ':' | '+'))
}

fn unquote_keyboard_value(raw: &str) -> &str {
    let raw = raw.trim();
    raw.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(raw)
}

/// Parse Debian / Ubuntu `/etc/default/keyboard` (`XKBLAYOUT=…`).
fn parse_default_keyboard(text: &str) -> XkbDefaults {
    let mut xkb = XkbDefaults::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = unquote_keyboard_value(value);
        match key.trim() {
            "XKBMODEL" if xkb_token_ok(value) => xkb.model = value.to_string(),
            "XKBLAYOUT" if xkb_token_ok(value) => xkb.layout = value.to_string(),
            "XKBVARIANT" if value.is_empty() || xkb_token_ok(value) => {
                xkb.variant = value.to_string();
            }
            "XKBOPTIONS" if value.is_empty() || xkb_token_ok(value) => {
                xkb.options = value.to_string();
            }
            _ => {}
        }
    }
    xkb
}

/// Parse an Xorg keyboard snippet (`Option "XkbLayout" "de"`).
fn parse_xorg_keyboard(text: &str) -> XkbDefaults {
    let mut xkb = XkbDefaults::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("Option") else {
            continue;
        };
        let rest = rest.trim();
        let Some((key, value)) = rest.split_once(char::is_whitespace) else {
            continue;
        };
        let key = unquote_keyboard_value(key);
        let value = unquote_keyboard_value(value);
        match key {
            "XkbModel" if xkb_token_ok(value) => xkb.model = value.to_string(),
            "XkbLayout" if xkb_token_ok(value) => xkb.layout = value.to_string(),
            "XkbVariant" if value.is_empty() || xkb_token_ok(value) => {
                xkb.variant = value.to_string();
            }
            "XkbOptions" if value.is_empty() || xkb_token_ok(value) => {
                xkb.options = value.to_string();
            }
            _ => {}
        }
    }
    xkb
}

fn system_xkb() -> XkbDefaults {
    if let Ok(text) = fs::read_to_string("/etc/default/keyboard") {
        return parse_default_keyboard(&text);
    }
    for path in [
        "/etc/X11/xorg.conf.d/00-keyboard.conf",
        "/usr/share/X11/xorg.conf.d/00-keyboard.conf",
    ] {
        if let Ok(text) = fs::read_to_string(path) {
            return parse_xorg_keyboard(&text);
        }
    }
    XkbDefaults::default()
}

fn greetd_command(cage: &str, greeter: &str) -> Result<String, AuthctlError> {
    let mut parts = Vec::new();
    if let Some(cat) = metis_config::find_system_binary("systemd-cat") {
        parts.push(toml_path(&cat)?.to_string());
        parts.push("-t".into());
        parts.push("metis-greeter".into());
    }
    if let Some(env) = metis_config::find_system_binary("env") {
        let xkb = system_xkb();
        parts.push(toml_path(&env)?.to_string());
        parts.push("XCURSOR_THEME=Adwaita".into());
        parts.push("XCURSOR_SIZE=24".into());
        parts.push("WLR_NO_HARDWARE_CURSORS=1".into());
        parts.push(format!("XKB_DEFAULT_MODEL={}", xkb.model));
        parts.push(format!("XKB_DEFAULT_LAYOUT={}", xkb.layout));
        if !xkb.variant.is_empty() {
            parts.push(format!("XKB_DEFAULT_VARIANT={}", xkb.variant));
        }
        if !xkb.options.is_empty() {
            parts.push(format!("XKB_DEFAULT_OPTIONS={}", xkb.options));
        }
        if let Some(preload) = greeter_input_preload() {
            parts.push(format!("LD_PRELOAD={}", toml_path(&preload)?));
        }
    }
    parts.push(cage.to_string());
    parts.push("-s".into());
    parts.push("--".into());
    parts.push(greeter.to_string());
    Ok(parts.join(" "))
}

fn command_matches(paths: &Paths, cmd: &str) -> bool {
    if !command_is_current(cmd) {
        return false;
    }
    let has = |name: &str| {
        paths
            .binary(name)
            .as_deref()
            .and_then(Path::to_str)
            .is_some_and(|path| cmd.contains(path))
    };
    has("cage") && has("metis-greeter")
}

/// greetd's config for the Metis greeter hosted by cage.
pub fn render_config(
    vt: &str,
    cage: &Path,
    greeter: &Path,
    user: &str,
) -> Result<String, AuthctlError> {
    let cage = toml_path(cage)?;
    let greeter = toml_path(greeter)?;
    if !GREETER_USERS.contains(&user) {
        return Err(AuthctlError::Invalid(format!(
            "unexpected greeter user {user:?}"
        )));
    }
    let command = greetd_command(cage, greeter)?;
    let vt = if vt.bytes().all(|b| b.is_ascii_digit()) && !vt.is_empty() {
        vt.to_string()
    } else if matches!(vt, "next" | "current") {
        format!("\"{vt}\"")
    } else {
        "1".into()
    };
    Ok(format!(
        "# Written by metis-authctl (Settings -> Sign-in & Identity -> Login screen).\n\
         # The previous file is kept under /var/lib/metis/auth/backups;\n\
         # `sudo metis-authctl rollback` restores it.\n\
         \n\
         [terminal]\n\
         vt = {vt}\n\
         \n\
         [default_session]\n\
         # cage is a single-window kiosk compositor; -s keeps Ctrl+Alt+F<n> VT\n\
         # switching for a rescue console login. systemd-cat keeps cage and\n\
         # xkbcomp output off the VT; the cursor env stops a huge pointer.\n\
         # LD_PRELOAD turns on touchpad tap-to-click; cage leaves it off.\n\
         command = \"{command}\"\n\
         user = \"{user}\"\n\
         \n\
         [general]\n\
         # /etc/pam.d/metis-greeter, managed by metis-authctl.\n\
         service = \"{service}\"\n",
        service = crate::GREETER_SERVICE,
    ))
}

/// Point greetd at the Metis greeter (root). `user_exists` looks up the
/// greeter account (NSS in production).
pub fn setup(
    paths: &Paths,
    opts: ApplyOptions,
    user_exists: &dyn Fn(&str) -> bool,
) -> Result<Applied, AuthctlError> {
    if Flavor::detect(paths) == Flavor::Nixos {
        return Err(AuthctlError::NixManaged(paths.greetd_config.clone()));
    }
    let greetd = paths.binary("greetd");
    let cage = paths.binary("cage");
    let greeter = paths.binary("metis-greeter");
    let (Some(_), Some(cage), Some(greeter)) = (&greetd, &cage, &greeter) else {
        let missing = [
            ("greetd", &greetd),
            ("cage", &cage),
            ("metis-greeter", &greeter),
        ]
        .into_iter()
        .filter(|(_, found)| found.is_none())
        .map(|(name, _)| name.to_string())
        .collect();
        return Err(AuthctlError::Missing(missing));
    };
    let user = GREETER_USERS
        .iter()
        .copied()
        .find(|user| user_exists(user))
        .ok_or_else(|| {
            AuthctlError::Config(
                "greetd's greeter account (_greetd or greeter) does not exist; reinstall greetd"
                    .into(),
            )
        })?;
    apply::check_not_symlink(&paths.greetd_config)?;
    let existing = apply::read_optional(&paths.greetd_config)?;
    let vt = existing
        .as_deref()
        .and_then(greetd::terminal_vt)
        .unwrap_or_else(|| "1".into());
    let config = render_config(&vt, cage, greeter, user)?;

    let mode = metis_config::auth::load(&paths.auth_json)
        .ok()
        .flatten()
        .map_or(AuthMode::Local, |file| file.mode());
    let mut plan = apply::plan(paths, &AuthChange::mode_only(mode), opts)?;
    plan.files.retain(|f| f.path != paths.greetd_config);
    plan.files.push(apply::planned(
        &paths.greetd_config,
        config,
        0o644,
        existing.as_deref(),
    ));
    apply::commit(paths, &plan)
}

fn upgrade_mode(paths: &Paths, warnings: &mut Vec<String>) -> Option<AuthMode> {
    match metis_config::auth::load(&paths.auth_json) {
        Ok(Some(file)) => Some(file.mode()),
        Ok(None) => Some(AuthMode::Local),
        Err(err) => {
            warnings.push(format!(
                "{}: {err}; leaving the PAM stack unchanged",
                paths.auth_json.display()
            ));
            None
        }
    }
}

fn plan_pam_refresh(
    paths: &Paths,
    flavor: Flavor,
    mode: &AuthMode,
    hookup: &GreetdHookup,
    opts: ApplyOptions,
    files: &mut Vec<apply::PlannedFile>,
    warnings: &mut Vec<String>,
) -> Result<(), AuthctlError> {
    if !matches!(flavor, Flavor::Debian | Flavor::Arch) {
        return Ok(());
    }
    apply::check_not_symlink(&paths.pam_stack)?;
    let existing = apply::read_optional(&paths.pam_stack)?;
    let needed = hookup.runs_metis_greeter || hookup.uses_metis_service();
    let Some(text) = existing.as_deref() else {
        if needed {
            let stack = render::pam_stack(mode, flavor)?;
            files.push(apply::planned(&paths.pam_stack, stack, 0o644, None));
        }
        return Ok(());
    };
    if !render::is_managed(text) {
        if opts.force {
            warnings.push(format!(
                "replacing the hand-edited {} (kept in the backup)",
                paths.pam_stack.display()
            ));
        } else {
            warnings.push(format!(
                "{} was edited by hand; left unchanged",
                paths.pam_stack.display()
            ));
            return Ok(());
        }
    }
    let stack = render::pam_stack(mode, flavor)?;
    files.push(apply::planned(
        &paths.pam_stack,
        stack,
        0o644,
        existing.as_deref(),
    ));
    Ok(())
}

fn plan_greetd_refresh(
    paths: &Paths,
    user_exists: &dyn Fn(&str) -> bool,
    files: &mut Vec<apply::PlannedFile>,
    warnings: &mut Vec<String>,
) -> Result<(), AuthctlError> {
    apply::check_not_symlink(&paths.greetd_config)?;
    let Some(existing) = apply::read_optional(&paths.greetd_config)? else {
        return Ok(());
    };
    let hookup = greetd::inspect(&existing);
    if !hookup.runs_metis_greeter {
        return Ok(());
    }
    let cage = paths.binary("cage");
    let greeter = paths.binary("metis-greeter");
    let (Some(cage), Some(greeter)) = (cage.as_deref(), greeter.as_deref()) else {
        warnings.push("cage or metis-greeter is missing; greetd config left unchanged".into());
        return Ok(());
    };
    let Some(user) = GREETER_USERS.iter().copied().find(|user| user_exists(user)) else {
        warnings.push(
            "greetd's greeter account (_greetd or greeter) does not exist; greetd config left unchanged"
                .into(),
        );
        return Ok(());
    };
    let vt = greetd::terminal_vt(&existing).unwrap_or_else(|| "1".into());
    let rendered = render_config(&vt, cage, greeter, user)?;
    let command = greetd_command(toml_path(cage)?, toml_path(greeter)?)?;
    let next = if existing.starts_with(GREETD_WRITTEN_BY) {
        rendered
    } else if hookup
        .command
        .as_deref()
        .is_some_and(|cmd| command_matches(paths, cmd))
    {
        existing.clone()
    } else {
        greetd::with_command(&existing, &command)
    };
    let mode_bits = fs::metadata(&paths.greetd_config).map_or(0o644, |m| {
        std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o7777
    });
    files.push(apply::planned(
        &paths.greetd_config,
        next,
        mode_bits,
        Some(&existing),
    ));
    Ok(())
}

/// Plan an upgrade refresh. Reads only; safe for `--dry-run`.
pub fn plan_upgrade(
    paths: &Paths,
    opts: ApplyOptions,
    user_exists: &dyn Fn(&str) -> bool,
) -> Result<Plan, AuthctlError> {
    let flavor = Flavor::detect(paths);
    let mut warnings = Vec::new();
    let mut files = Vec::new();
    if flavor == Flavor::Nixos {
        warnings.push(
            "NixOS generates greetd and PAM from configuration.nix; rebuild the system".into(),
        );
        return Ok(Plan {
            flavor,
            mode: AuthMode::Local,
            summary: "upgrade".into(),
            files,
            warnings,
            nix_snippet: None,
        });
    }
    let hookup = apply::greetd_hookup(paths);
    let loaded = upgrade_mode(paths, &mut warnings);
    if let Some(mode) = &loaded {
        plan_pam_refresh(
            paths,
            flavor,
            mode,
            &hookup,
            opts,
            &mut files,
            &mut warnings,
        )?;
    }
    let mode = loaded.unwrap_or(AuthMode::Local);
    plan_greetd_refresh(paths, user_exists, &mut files, &mut warnings)?;
    Ok(Plan {
        flavor,
        mode,
        summary: "upgrade".into(),
        files,
        warnings,
        nix_snippet: None,
    })
}

/// Refresh greetd and the managed PAM stack after an install (root).
pub fn upgrade(
    paths: &Paths,
    opts: ApplyOptions,
    user_exists: &dyn Fn(&str) -> bool,
) -> Result<Applied, AuthctlError> {
    let plan = plan_upgrade(paths, opts, user_exists)?;
    apply::commit(paths, &plan)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switched {
    /// The Metis login screen starts at the next boot.
    pub enabled: bool,
    /// Display manager systemd starts at the next boot.
    pub boot_dm: Option<String>,
    /// Display manager turning it off goes back to.
    pub previous_dm: Option<String>,
    pub changed: bool,
    /// The running display manager is not the one that boots next.
    pub restart_required: bool,
}

/// Make greetd (with the Metis greeter) the boot display manager (root).
pub fn turn_on(paths: &Paths, systemd: &dyn Systemd) -> Result<Switched, AuthctlError> {
    let flavor = Flavor::detect(paths);
    if flavor == Flavor::Nixos {
        return Err(AuthctlError::NixManaged(paths.display_manager_link.clone()));
    }
    let ls = collect(paths, flavor, &apply::greetd_hookup(paths), systemd);
    let mut missing = Vec::new();
    for (name, found) in [
        ("greetd", &ls.greetd),
        ("cage", &ls.cage),
        ("metis-greeter", &ls.greeter),
    ] {
        if found.is_none() {
            missing.push(name.to_string());
        }
    }
    if paths.unit_file(GREETD_UNIT).is_none() {
        missing.push(GREETD_UNIT.into());
    }
    if !ls.configured || !paths.pam_stack.is_file() {
        missing
            .push("greetd set up for the Metis greeter (metis-authctl login-screen setup)".into());
    }
    if !missing.is_empty() {
        return Err(AuthctlError::Missing(missing));
    }

    let boot = ls.boot_dm.clone();
    if boot.as_deref() == Some(GREETD_UNIT) {
        return Ok(Switched {
            enabled: true,
            boot_dm: boot,
            previous_dm: ls.previous_dm,
            changed: false,
            restart_required: !ls.greetd_running,
        });
    }

    let mut state = LoginState::load(paths);
    if let Some(prev) = boot.clone().filter(|unit| valid_unit(unit)) {
        state.previous = Some(prev);
    }
    let default_dm = apply::read_optional(&paths.default_display_manager)?;
    if let Some(text) = &default_dm
        && !text.trim().ends_with("/greetd")
        && !text.trim().is_empty()
    {
        state.default_display_manager = Some(text.trim().to_string());
    }
    state.save(paths)?;

    if let Some(prev) = &boot {
        systemd.disable(prev)?;
    }
    if let Err(err) = systemd.enable(GREETD_UNIT) {
        if let Some(prev) = &boot {
            let _ = systemd.enable(prev);
        }
        return Err(err);
    }
    if default_dm.is_some()
        && let Some(greetd) = &ls.greetd
    {
        // Debian convention only; systemd decides what actually starts.
        let _ = apply::write_atomic(
            &paths.default_display_manager,
            format!("{}\n", greetd.display()).as_bytes(),
            0o644,
        );
    }
    Ok(Switched {
        enabled: true,
        boot_dm: Some(GREETD_UNIT.into()),
        previous_dm: state.previous.or(ls.previous_dm),
        changed: true,
        restart_required: !ls.greetd_running,
    })
}

/// Go back to the display manager used before (root).
pub fn turn_off(paths: &Paths, systemd: &dyn Systemd) -> Result<Switched, AuthctlError> {
    let flavor = Flavor::detect(paths);
    if flavor == Flavor::Nixos {
        return Err(AuthctlError::NixManaged(paths.display_manager_link.clone()));
    }
    let ls = collect(paths, flavor, &apply::greetd_hookup(paths), systemd);
    if ls.boot_dm.as_deref() != Some(GREETD_UNIT) {
        return Ok(Switched {
            enabled: false,
            boot_dm: ls.boot_dm,
            previous_dm: ls.previous_dm,
            changed: false,
            restart_required: ls.greetd_running,
        });
    }
    let target = ls.previous_dm.clone().ok_or(AuthctlError::NoFallback)?;
    systemd.disable(GREETD_UNIT)?;
    if let Err(err) = systemd.enable(&target) {
        let _ = systemd.enable(GREETD_UNIT);
        return Err(err);
    }
    if let Some(text) = LoginState::load(paths).default_display_manager
        && paths.default_display_manager.is_file()
    {
        let _ = apply::write_atomic(
            &paths.default_display_manager,
            format!("{text}\n").as_bytes(),
            0o644,
        );
    }
    Ok(Switched {
        enabled: false,
        boot_dm: Some(target.clone()),
        previous_dm: Some(target),
        changed: true,
        restart_required: ls.greetd_running,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    struct Root {
        dir: PathBuf,
        paths: Paths,
    }

    impl Root {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "metis-login-{tag}-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
            ));
            let _ = fs::remove_dir_all(&dir);
            for sub in ["etc/pam.d", "usr/bin", "usr/lib/systemd/system", "etc/X11"] {
                fs::create_dir_all(dir.join(sub)).unwrap();
            }
            fs::write(dir.join("etc/os-release"), "ID=ubuntu\nID_LIKE=debian\n").unwrap();
            fs::write(
                dir.join("etc/X11/default-display-manager"),
                "/usr/sbin/gdm3\n",
            )
            .unwrap();
            let paths = Paths::under(&dir, crate::euid());
            Self { dir, paths }
        }

        fn binary(&self, name: &str) {
            let path = self.dir.join("usr/bin").join(name);
            fs::write(&path, b"#!/bin/sh\n").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }

        fn unit(&self, unit: &str) {
            fs::write(self.dir.join("usr/lib/systemd/system").join(unit), b"").unwrap();
        }

        /// greetd + cage + greeter installed, GDM booting.
        fn ubuntu_with_gdm(tag: &str) -> Self {
            let root = Self::new(tag);
            for bin in ["greetd", "cage", "metis-greeter"] {
                root.binary(bin);
            }
            root.unit("gdm.service");
            root.unit(GREETD_UNIT);
            FakeSystemd::new(&root.paths).enable("gdm.service").unwrap();
            fs::create_dir_all(root.paths.greetd_config.parent().unwrap()).unwrap();
            fs::write(
                &root.paths.greetd_config,
                "[terminal]\nvt = 7\n\n[default_session]\ncommand = \"agreety\"\nuser = \"_greetd\"\n",
            )
            .unwrap();
            root
        }

        fn status(&self) -> LoginScreen {
            let flavor = Flavor::detect(&self.paths);
            collect(
                &self.paths,
                flavor,
                &apply::greetd_hookup(&self.paths),
                &FakeSystemd::new(&self.paths),
            )
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Enabling a display manager points the `display-manager.service`
    /// alias at it, like `systemctl enable` does.
    struct FakeSystemd {
        paths: Paths,
        fail_enable: Option<&'static str>,
        calls: RefCell<Vec<String>>,
    }

    impl FakeSystemd {
        fn new(paths: &Paths) -> Self {
            Self {
                paths: paths.clone(),
                fail_enable: None,
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl Systemd for FakeSystemd {
        fn is_active(&self, _unit: &str) -> bool {
            false
        }

        fn enable(&self, unit: &str) -> Result<(), AuthctlError> {
            self.calls.borrow_mut().push(format!("enable {unit}"));
            if self.fail_enable == Some(unit) {
                return Err(AuthctlError::Command {
                    what: format!("systemctl enable {unit}"),
                    detail: "injected".into(),
                });
            }
            let link = &self.paths.display_manager_link;
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            let _ = fs::remove_file(link);
            symlink(self.paths.unit_dirs[1].join(unit), link).unwrap();
            Ok(())
        }

        fn disable(&self, unit: &str) -> Result<(), AuthctlError> {
            self.calls.borrow_mut().push(format!("disable {unit}"));
            if boot_display_manager(&self.paths).as_deref() == Some(unit) {
                fs::remove_file(&self.paths.display_manager_link).unwrap();
            }
            Ok(())
        }
    }

    fn set_up(root: &Root) {
        setup(&root.paths, ApplyOptions::default(), &|u| u == "_greetd").unwrap();
    }

    #[test]
    fn detects_components_and_fallback() {
        let root = Root::new("detect");
        root.unit("gdm.service");
        let ls = root.status();
        assert_eq!(ls.missing_packages, ["greetd", "cage"]);
        assert!(ls.can_install && !ls.ready() && !ls.enabled());
        assert_eq!(ls.previous_dm.as_deref(), Some("gdm.service"));
        assert_eq!(ls.boot_dm, None);

        let root = Root::ubuntu_with_gdm("detect2");
        let ls = root.status();
        assert!(ls.missing_packages.is_empty());
        assert!(!ls.configured, "agreety, not the Metis greeter");
        assert_eq!(ls.boot_dm.as_deref(), Some("gdm.service"));
    }

    fn stale_command(root: &Root) {
        let config = format!(
            "{GREETD_WRITTEN_BY}\n[terminal]\nvt = 7\n\n[default_session]\ncommand = \"cage -s -- metis-greeter\"\nuser = \"_greetd\"\n\n[general]\nservice = \"metis-greeter\"\n"
        );
        fs::write(&root.paths.greetd_config, config).unwrap();
    }

    #[test]
    fn upgrade_is_noop_when_greetd_runs_another_greeter() {
        let root = Root::ubuntu_with_gdm("upgrade-other");
        let before = fs::read_to_string(&root.paths.greetd_config).unwrap();
        let applied = upgrade(&root.paths, ApplyOptions::default(), &|u| u == "_greetd").unwrap();
        assert!(applied.changed.is_empty());
        assert_eq!(
            fs::read_to_string(&root.paths.greetd_config).unwrap(),
            before
        );
        assert!(!root.paths.pam_stack.exists());
    }

    #[test]
    fn upgrade_refreshes_stale_command_and_managed_stack() {
        let root = Root::ubuntu_with_gdm("upgrade-stale");
        set_up(&root);
        stale_command(&root);
        let old_stack = fs::read_to_string(&root.paths.pam_stack).unwrap();
        let stripped = old_stack
            .lines()
            .filter(|line| !line.contains("pam_metis.so"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(&root.paths.pam_stack, stripped).unwrap();
        assert!(!root.status().command_current);

        let applied = upgrade(&root.paths, ApplyOptions::default(), &|u| u == "_greetd").unwrap();
        assert!(
            applied
                .changed
                .iter()
                .any(|p| p == &root.paths.greetd_config)
        );
        assert!(applied.changed.iter().any(|p| p == &root.paths.pam_stack));
        let ls = root.status();
        assert!(ls.configured && ls.command_current);
        let stack = fs::read_to_string(&root.paths.pam_stack).unwrap();
        assert!(stack.contains("pam_metis.so ui=metis"));
        let config = fs::read_to_string(&root.paths.greetd_config).unwrap();
        assert!(config.starts_with(GREETD_WRITTEN_BY));
        assert!(config.contains("XKB_DEFAULT_LAYOUT="));
        assert!(config.contains("vt = 7"));
        assert_eq!(
            boot_display_manager(&root.paths).as_deref(),
            Some("gdm.service"),
            "upgrade never switches display managers"
        );

        let again = upgrade(&root.paths, ApplyOptions::default(), &|u| u == "_greetd").unwrap();
        assert!(again.changed.is_empty(), "idempotent");
    }

    #[test]
    fn upgrade_leaves_hand_edited_stack_and_patches_custom_greetd() {
        let root = Root::ubuntu_with_gdm("upgrade-custom");
        set_up(&root);
        fs::write(
            &root.paths.pam_stack,
            "# hand written\nauth include common-auth\n",
        )
        .unwrap();
        fs::write(
            &root.paths.greetd_config,
            "[terminal]\nvt = 7\n\n[default_session]\ncommand = \"cage -s -- metis-greeter\"\nuser = \"_greetd\"\n# keep me\n\n[general]\nservice = \"metis-greeter\"\n",
        )
        .unwrap();
        let applied = upgrade(&root.paths, ApplyOptions::default(), &|u| u == "_greetd").unwrap();
        assert!(
            applied
                .changed
                .iter()
                .any(|p| p == &root.paths.greetd_config)
        );
        assert!(!applied.changed.iter().any(|p| p == &root.paths.pam_stack));
        assert_eq!(
            fs::read_to_string(&root.paths.pam_stack).unwrap(),
            "# hand written\nauth include common-auth\n"
        );
        let config = fs::read_to_string(&root.paths.greetd_config).unwrap();
        assert!(config.contains("# keep me"), "{config}");
        assert!(config.contains("XKB_DEFAULT_LAYOUT="), "{config}");
        assert!(root.status().command_current);
    }

    #[test]
    fn setup_writes_greetd_and_the_stack() {
        let root = Root::ubuntu_with_gdm("setup");
        set_up(&root);
        let config = fs::read_to_string(&root.paths.greetd_config).unwrap();
        assert!(config.contains("vt = 7"), "keeps the VT: {config}");
        assert!(config.contains("-s -- "));
        assert!(config.contains("metis-greeter\"\nuser = \"_greetd\""));
        assert!(root.paths.pam_stack.is_file());
        let ls = root.status();
        assert!(ls.configured && ls.command_current && ls.ready());
        assert!(!ls.enabled(), "setup does not switch display managers");
        assert_eq!(ls.boot_dm.as_deref(), Some("gdm.service"));

        let again = setup(&root.paths, ApplyOptions::default(), &|u| u == "_greetd").unwrap();
        assert!(again.changed.is_empty(), "idempotent");
        assert_eq!(apply::list_backups(&root.paths).len(), 1);
    }

    #[test]
    fn setup_needs_the_pieces() {
        let root = Root::new("setup-missing");
        root.binary("greetd");
        let err = setup(&root.paths, ApplyOptions::default(), &|_| true).unwrap_err();
        assert!(matches!(&err, AuthctlError::Missing(m) if m == &["cage", "metis-greeter"]));
        let root = Root::ubuntu_with_gdm("setup-user");
        assert!(setup(&root.paths, ApplyOptions::default(), &|_| false).is_err());
    }

    #[test]
    fn on_then_off_returns_to_the_previous_display_manager() {
        let root = Root::ubuntu_with_gdm("switch");
        let systemd = FakeSystemd::new(&root.paths);
        assert!(matches!(
            turn_on(&root.paths, &systemd),
            Err(AuthctlError::Missing(_))
        ));
        set_up(&root);

        let on = turn_on(&root.paths, &systemd).unwrap();
        assert!(on.enabled && on.changed && on.restart_required);
        assert_eq!(on.previous_dm.as_deref(), Some("gdm.service"));
        assert_eq!(
            boot_display_manager(&root.paths).as_deref(),
            Some(GREETD_UNIT)
        );
        let default_dm = fs::read_to_string(&root.paths.default_display_manager).unwrap();
        assert!(default_dm.trim().ends_with("/greetd"));
        assert!(root.status().enabled());
        assert!(
            !turn_on(&root.paths, &systemd).unwrap().changed,
            "already on"
        );

        let off = turn_off(&root.paths, &systemd).unwrap();
        assert!(!off.enabled && off.changed);
        assert_eq!(
            boot_display_manager(&root.paths).as_deref(),
            Some("gdm.service")
        );
        assert_eq!(
            fs::read_to_string(&root.paths.default_display_manager).unwrap(),
            "/usr/sbin/gdm3\n"
        );
        assert!(
            !turn_off(&root.paths, &systemd).unwrap().changed,
            "already off"
        );
        assert_eq!(
            systemd.calls.borrow().as_slice(),
            [
                "disable gdm.service",
                "enable greetd.service",
                "disable greetd.service",
                "enable gdm.service",
            ]
        );
    }

    #[test]
    fn failed_enable_keeps_the_old_display_manager() {
        let root = Root::ubuntu_with_gdm("rollback");
        set_up(&root);
        let mut systemd = FakeSystemd::new(&root.paths);
        systemd.fail_enable = Some(GREETD_UNIT);
        assert!(turn_on(&root.paths, &systemd).is_err());
        assert_eq!(
            boot_display_manager(&root.paths).as_deref(),
            Some("gdm.service")
        );
    }

    #[test]
    fn off_needs_somewhere_to_go() {
        let root = Root::ubuntu_with_gdm("nofallback");
        set_up(&root);
        let systemd = FakeSystemd::new(&root.paths);
        turn_on(&root.paths, &systemd).unwrap();
        fs::remove_file(root.dir.join("usr/lib/systemd/system/gdm.service")).unwrap();
        assert!(matches!(
            turn_off(&root.paths, &systemd),
            Err(AuthctlError::NoFallback)
        ));
        assert_eq!(
            boot_display_manager(&root.paths).as_deref(),
            Some(GREETD_UNIT),
            "nothing changed"
        );
    }

    #[test]
    fn install_commands_and_units() {
        let pkgs = vec!["greetd".to_string(), "cage".to_string()];
        let (tool, args) = install_command(Flavor::Debian, &pkgs).unwrap();
        assert_eq!(tool, "apt-get");
        assert_eq!(args[args.len() - 3..], ["--", "greetd", "cage"]);
        let (tool, args) = install_command(Flavor::Arch, &pkgs).unwrap();
        assert_eq!((tool, args[0].as_str()), ("pacman", "-S"));
        assert!(install_command(Flavor::Nixos, &pkgs).is_none());

        assert!(valid_unit("gdm.service") && valid_unit("getty@tty1.service"));
        assert!(!valid_unit("--now.service") && !valid_unit("../x.service"));
        assert!(!valid_unit("gdm") && !valid_unit("gdm.service; reboot"));
        assert_eq!(display_manager_label("gdm3.service"), "GDM");
        assert_eq!(display_manager_label("foo.service"), "foo");
    }

    #[test]
    fn config_rejects_odd_paths() {
        let ok = render_config(
            "7",
            Path::new("/usr/bin/cage"),
            Path::new("/usr/bin/metis-greeter"),
            "_greetd",
        )
        .unwrap();
        assert!(ok.contains("/usr/bin/cage -s -- /usr/bin/metis-greeter"));
        assert!(ok.contains("XCURSOR_THEME=Adwaita"));
        assert!(ok.contains("XCURSOR_SIZE=24"));
        assert!(ok.contains("WLR_NO_HARDWARE_CURSORS=1"));
        assert!(ok.contains("XKB_DEFAULT_LAYOUT="));
        if let Some(preload) = greeter_input_preload() {
            assert!(ok.contains(&format!("LD_PRELOAD={}", preload.display())));
        }
        assert!(command_is_current(
            ok.lines()
                .find_map(|line| line.strip_prefix("command = \""))
                .and_then(|line| line.strip_suffix('"'))
                .unwrap_or("")
        ));
        assert!(render_config("1", Path::new("/a b/cage"), Path::new("/g"), "greeter").is_err());
        assert!(render_config("1", Path::new("/c"), Path::new("/g\""), "greeter").is_err());
        assert!(render_config("1", Path::new("/c"), Path::new("/g"), "root").is_err());
        assert!(
            render_config("$(x)", Path::new("/c"), Path::new("/g"), "greeter")
                .unwrap()
                .contains("vt = 1")
        );
    }

    #[test]
    fn default_keyboard_file_sets_layout_and_rejects_shell_tokens() {
        let parsed = parse_default_keyboard(
            "XKBMODEL=\"pc105\"\nXKBLAYOUT=\"de\"\nXKBVARIANT=\"nodeadkeys\"\nXKBOPTIONS=\"ctrl:nocaps\"\n",
        );
        assert_eq!(parsed.layout, "de");
        assert_eq!(parsed.variant, "nodeadkeys");
        assert_eq!(parsed.options, "ctrl:nocaps");
        let rejected = parse_default_keyboard("XKBLAYOUT=\"us;reboot\"\nXKBMODEL=\"pc105\"\n");
        assert_eq!(rejected.layout, "us");
        assert!(!command_is_current(
            "systemd-cat -t metis-greeter env XCURSOR_THEME=Adwaita XCURSOR_SIZE=24 WLR_NO_HARDWARE_CURSORS=1 cage -s -- metis-greeter"
        ));
        assert!(!preload_is_safe(Path::new(
            "/no/such/libmetis-greeter-input.so"
        )));
        let tmp = std::env::temp_dir().join(format!(
            "metis-greeter-input-{}-{}",
            std::process::id(),
            "unsafe.so"
        ));
        fs::write(&tmp, b"not a trusted library").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o666)).unwrap();
        }
        assert!(
            !preload_is_safe(&tmp),
            "a group- or other-writable preload object must be refused"
        );
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();
        }
        // cargo test in CI containers runs as root, so a freshly written temp
        // file is root-owned. Give it away when we can so the owner check still
        // runs, and skip that assertion if chown is refused.
        let owner_is_checked = if crate::euid() == 0 {
            std::os::unix::fs::chown(&tmp, Some(65534), Some(65534)).is_ok()
        } else {
            true
        };
        if owner_is_checked {
            use std::os::unix::fs::MetadataExt;
            let meta = fs::symlink_metadata(&tmp).unwrap();
            if meta.uid() != 0 {
                assert!(
                    !preload_is_safe(&tmp),
                    "a non-root-owned preload object must be refused"
                );
            }
        }
        let _ = fs::remove_file(&tmp);
        let xorg = parse_xorg_keyboard(
            "Option \"XkbLayout\" \"fr\"\nOption \"XkbVariant\" \"oss\"\nOption \"XkbOptions\" \"compose:ralt\"\n",
        );
        assert_eq!(xorg.layout, "fr");
        assert_eq!(xorg.variant, "oss");
        assert_eq!(xorg.options, "compose:ralt");
    }
}
