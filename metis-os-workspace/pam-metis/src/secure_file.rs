//! Read root-owned configuration safely from inside a PAM module.
//!
//! The module runs as root, in whatever process the PAM stack lives in, so a
//! config or link file an unprivileged user can influence is a privilege
//! escalation. A file is accepted only when, checked on the opened
//! descriptor (no check/use race):
//!
//! * it was not reached through a final symlink,
//! * it is a regular file of at most [`MAX_FILE_BYTES`],
//! * it is owned by `owner` (root, or the caller when not running as root:
//!   development and tests), and
//! * neither group nor others can write it.

use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SecureFileError {
    #[error("{path}: not found")]
    NotFound { path: String },
    #[error("{path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("{path}: refusing to use it: {reason}")]
    Insecure { path: String, reason: String },
}

pub fn read(path: &Path, owner: u32) -> Result<String, SecureFileError> {
    let bytes = read_bytes(path, owner, MAX_FILE_BYTES)?;
    String::from_utf8(bytes).map_err(|_| SecureFileError::Insecure {
        path: path.display().to_string(),
        reason: "it is not UTF-8 text".into(),
    })
}

/// Same checks as [`read`], for small binary files (wrapped login secrets).
pub fn read_bytes(path: &Path, owner: u32, max_bytes: u64) -> Result<Vec<u8>, SecureFileError> {
    let shown = path.display().to_string();
    let file = OpenOptions::new()
        .read(true)
        // NONBLOCK so a FIFO planted at the path cannot hang the login.
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|source| match source.raw_os_error() {
            Some(libc::ELOOP) => SecureFileError::Insecure {
                path: shown.clone(),
                reason: "it is a symlink".into(),
            },
            _ if source.kind() == std::io::ErrorKind::NotFound => SecureFileError::NotFound {
                path: shown.clone(),
            },
            _ => SecureFileError::Io {
                path: shown.clone(),
                source,
            },
        })?;
    let meta = file.metadata().map_err(|source| SecureFileError::Io {
        path: shown.clone(),
        source,
    })?;
    let insecure = |reason: String| SecureFileError::Insecure {
        path: shown.clone(),
        reason,
    };
    if !meta.file_type().is_file() {
        return Err(insecure("it is not a regular file".into()));
    }
    if meta.uid() != owner {
        return Err(insecure(format!(
            "it is owned by uid {}, expected {owner}",
            meta.uid()
        )));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(insecure(format!(
            "it is writable by group or others (mode {:o})",
            meta.mode() & 0o7777
        )));
    }
    if meta.len() > max_bytes {
        return Err(insecure(format!("it is larger than {max_bytes} bytes")));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| SecureFileError::Io {
            path: shown.clone(),
            source,
        })?;
    if bytes.len() as u64 > max_bytes {
        return Err(insecure(format!("it is larger than {max_bytes} bytes")));
    }
    Ok(bytes)
}

#[cfg(test)]
pub(crate) mod testing {
    //! Scratch directories owned by the test user.
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    pub struct TempDir(pub PathBuf);

    /// Write a 0600 file (the umask of the machine running the tests must
    /// not decide whether the security checks pass).
    pub fn write_private(path: &Path, contents: impl AsRef<[u8]>) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, contents).expect("write test file");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .expect("chmod test file");
    }

    impl TempDir {
        pub fn new(tag: &str) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "pam-metis-{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }

        /// The uid that owns files created here (the caller's euid).
        pub fn owner(&self) -> u32 {
            std::fs::metadata(&self.0).expect("stat temp dir").uid()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::testing::TempDir;
    use super::*;

    fn write(dir: &TempDir, name: &str, mode: u32) -> std::path::PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, "{}").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn accepts_private_and_world_readable() {
        let dir = TempDir::new("ok");
        for mode in [0o600, 0o640, 0o644] {
            let path = write(&dir, "a.json", mode);
            assert_eq!(read(&path, dir.owner()).unwrap(), "{}", "{mode:o}");
        }
    }

    #[test]
    fn rejects_writable_by_group_or_others() {
        let dir = TempDir::new("w");
        for mode in [0o620, 0o602, 0o666, 0o777] {
            let path = write(&dir, "a.json", mode);
            assert!(
                matches!(
                    read(&path, dir.owner()),
                    Err(SecureFileError::Insecure { .. })
                ),
                "{mode:o}"
            );
        }
    }

    #[test]
    fn rejects_wrong_owner_symlink_and_non_regular() {
        let dir = TempDir::new("o");
        let path = write(&dir, "a.json", 0o600);
        assert!(matches!(
            read(&path, dir.owner() + 1),
            Err(SecureFileError::Insecure { .. })
        ));
        let link = dir.path().join("link.json");
        symlink(&path, &link).unwrap();
        assert!(matches!(
            read(&link, dir.owner()),
            Err(SecureFileError::Insecure { .. })
        ));
        assert!(matches!(
            read(dir.path(), dir.owner()),
            Err(SecureFileError::Io { .. } | SecureFileError::Insecure { .. })
        ));
    }

    #[test]
    fn missing_and_oversized() {
        let dir = TempDir::new("m");
        assert!(matches!(
            read(&dir.path().join("nope"), dir.owner()),
            Err(SecureFileError::NotFound { .. })
        ));
        let big = dir.path().join("big");
        std::fs::write(&big, vec![b' '; MAX_FILE_BYTES as usize + 1]).unwrap();
        assert!(matches!(
            read(&big, dir.owner()),
            Err(SecureFileError::Insecure { .. })
        ));
    }
}
