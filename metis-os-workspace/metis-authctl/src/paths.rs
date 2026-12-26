//! Every file `metis-authctl` reads or writes, injectable so tests run
//! against a scratch root.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    pub auth_json: PathBuf,
    /// `/etc/metis/greeter.json`.
    pub greeter_json: PathBuf,
    /// `/var/lib/metis/greeter` (login-screen picture copies).
    pub greeter_wallpaper_dir: PathBuf,
    /// `/etc/pam.d/metis-greeter`.
    pub pam_stack: PathBuf,
    /// `/var/lib/metis/auth/users.json`.
    pub links: PathBuf,
    /// `/var/lib/metis/auth/backups/<timestamp>/`.
    pub backups: PathBuf,
    pub greetd_config: PathBuf,
    pub os_release: PathBuf,
    /// Exists on NixOS (`/etc/NIXOS`).
    pub nixos_marker: PathBuf,
    /// Directories searched for `pam_metis.so`.
    pub pam_module_dirs: Vec<PathBuf>,
    /// Root-owned directories searched for greetd, cage and metis-greeter.
    pub bin_dirs: Vec<PathBuf>,
    /// Where systemd unit files live (enabled units are symlinked in the first).
    pub unit_dirs: Vec<PathBuf>,
    /// `/etc/systemd/system/display-manager.service`: the display manager
    /// systemd starts at boot.
    pub display_manager_link: PathBuf,
    /// Debian / Ubuntu's `/etc/X11/default-display-manager`.
    pub default_display_manager: PathBuf,
    /// `/var/lib/metis/login-screen.json` (0644, nothing secret, so Settings
    /// can read it): the display manager to go back to when the Metis login
    /// screen is turned off.
    pub login_state: PathBuf,
    /// uid that must own the link table (root in production).
    pub owner: u32,
    /// The real system (may ask systemd what is running); false for scratch
    /// roots in tests and staged images.
    pub live: bool,
}

impl Paths {
    pub fn system() -> Self {
        Self {
            live: true,
            ..Self::under(Path::new("/"), 0)
        }
    }

    /// The same layout below `root` (tests, staged images).
    pub fn under(root: &Path, owner: u32) -> Self {
        let p = |rel: &str| root.join(rel);
        let triplet = format!("{}-linux-gnu", std::env::consts::ARCH);
        let mut dirs = vec![
            p(&format!("usr/lib/{triplet}/security")),
            p(&format!("lib/{triplet}/security")),
            p("usr/lib/security"),
            p("usr/lib64/security"),
            p("lib/security"),
            p("run/current-system/sw/lib/security"),
        ];
        dirs.dedup();
        let bin_dirs = metis_config::system_bin::SYSTEM_BIN_DIRS
            .iter()
            .map(|dir| p(dir.trim_start_matches('/')))
            .collect();
        Self {
            auth_json: p("etc/metis/auth.json"),
            greeter_json: p("etc/metis/greeter.json"),
            greeter_wallpaper_dir: p("var/lib/metis/greeter"),
            pam_stack: p("etc/pam.d/metis-greeter"),
            links: p("var/lib/metis/auth/users.json"),
            backups: p("var/lib/metis/auth/backups"),
            greetd_config: p("etc/greetd/config.toml"),
            os_release: p("etc/os-release"),
            nixos_marker: p("etc/NIXOS"),
            pam_module_dirs: dirs,
            bin_dirs,
            unit_dirs: vec![
                p("etc/systemd/system"),
                p("usr/lib/systemd/system"),
                p("lib/systemd/system"),
            ],
            display_manager_link: p("etc/systemd/system/display-manager.service"),
            default_display_manager: p("etc/X11/default-display-manager"),
            login_state: p("var/lib/metis/login-screen.json"),
            owner,
            live: false,
        }
    }

    pub fn pam_dir(&self) -> &Path {
        self.pam_stack.parent().unwrap_or(Path::new("/etc/pam.d"))
    }

    /// Installed `pam_metis.so`, if any.
    pub fn pam_module(&self) -> Option<PathBuf> {
        self.pam_module_dirs
            .iter()
            .map(|dir| dir.join("pam_metis.so"))
            .find(|path| path.is_file())
    }

    pub fn module_dirs_display(&self) -> String {
        self.pam_module_dirs
            .iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// First executable `name` in [`Self::bin_dirs`].
    pub fn binary(&self, name: &str) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        if name.is_empty() || name.contains('/') {
            return None;
        }
        self.bin_dirs.iter().map(|dir| dir.join(name)).find(|path| {
            std::fs::metadata(path)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    }

    /// `/var/lib/metis` (0755: the greeter and Settings must be able to
    /// traverse it; secrets stay in [`Self::auth_dir`]).
    pub fn state_dir(&self) -> &Path {
        self.login_state
            .parent()
            .unwrap_or_else(|| Path::new("/var/lib/metis"))
    }

    /// `/var/lib/metis/auth` (0700).
    pub fn auth_dir(&self) -> &Path {
        self.links
            .parent()
            .unwrap_or_else(|| Path::new("/var/lib/metis/auth"))
    }

    /// The unit file for `unit` (e.g. `gdm.service`) shipped by a package or
    /// the admin, ignoring enablement symlinks' targets.
    pub fn unit_file(&self, unit: &str) -> Option<PathBuf> {
        self.unit_dirs
            .iter()
            .map(|dir| dir.join(unit))
            .find(|path| path.is_file())
    }
}
