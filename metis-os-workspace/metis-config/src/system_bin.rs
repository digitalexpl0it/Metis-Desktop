//! Locate third-party system binaries (FreeRDP, RustDesk, …) without trusting
//! `PATH`: only root-owned directories, so a privileged caller can't be steered
//! to a user-writable copy.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Root-owned binary directories across supported distros, in lookup order.
/// `/run/current-system/sw/bin` is NixOS's system profile (no `/usr/bin`).
pub const SYSTEM_BIN_DIRS: &[&str] = &[
    "/usr/local/bin",
    "/usr/bin",
    "/usr/local/sbin",
    "/usr/sbin",
    "/run/current-system/sw/bin",
];

/// First executable `name` in [`SYSTEM_BIN_DIRS`]. `name` must be a bare file
/// name (no `/`).
pub fn find_system_binary(name: &str) -> Option<PathBuf> {
    find_in_dirs(name, SYSTEM_BIN_DIRS.iter().map(Path::new))
}

fn find_in_dirs<'a>(name: &str, dirs: impl IntoIterator<Item = &'a Path>) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name.contains('\0') {
        return None;
    }
    dirs.into_iter()
        .map(|dir| dir.join(name))
        .find(|path| is_executable(path))
}

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_first_executable_and_skips_plain_files() {
        let tmp = std::env::temp_dir().join(format!("metis-sysbin-{}", std::process::id()));
        let (a, b) = (tmp.join("a"), tmp.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("tool"), "").unwrap();
        std::fs::write(b.join("tool"), "").unwrap();
        std::fs::set_permissions(b.join("tool"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            find_in_dirs("tool", [a.as_path(), b.as_path()]),
            Some(b.join("tool"))
        );
        assert_eq!(find_in_dirs("../tool", [b.as_path()]), None);
        assert_eq!(find_in_dirs("", [b.as_path()]), None);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
