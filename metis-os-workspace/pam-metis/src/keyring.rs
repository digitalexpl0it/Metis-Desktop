//! Session unlock ticket for the Metis Secret Service.
//!
//! After greetd authenticates (local password or Okta), `open_session` runs
//! the root helper `metis-secrets-login`. That helper writes a one-shot ticket
//! under `$XDG_RUNTIME_DIR/metis/session-unlock`. `metis-secretsd` reads the
//! ticket and unlocks with no extra password prompt.
//!
//! A password login also wraps the password under a root-only key in
//! `/var/lib/metis/auth/` so a later IdP login can merge the old
//! password-wrapped vault. Disk encryption is what keeps a stolen disk from
//! recovering that password. Root on a running machine can already read
//! process memory.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use metis_oidc::mapping::is_valid_username;
use zeroize::Zeroizing;

use crate::secure_file::{self, SecureFileError};

const MAGIC: &[u8; 4] = b"MKR1";
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const MAX_PASSWORD: usize = 1024;
const MAX_BLOB: u64 = 4096;
const KEY_FILE: &str = "login-wrap.key";
const BLOB_DIR: &str = "login-wrap";

/// Check a local account password without a second PAM conversation.
pub trait PasswordCheck {
    fn check(&self, user: &str, password: &str) -> Check;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Ok,
    Bad,
    /// Helper missing or not usable; do not stash an unverified password.
    Unavailable,
}

/// `unix_chkpwd`, the same helper `pam_unix` uses.
pub struct UnixChkpwd;

impl PasswordCheck for UnixChkpwd {
    fn check(&self, user: &str, password: &str) -> Check {
        let Some(bin) = find_unix_chkpwd() else {
            return Check::Unavailable;
        };
        let mut child = match Command::new(bin)
            .args([user, "nullok"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => return Check::Unavailable,
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(password.as_bytes());
            let _ = stdin.write_all(b"\n");
        }
        match child.wait() {
            Ok(status) if status.success() => Check::Ok,
            Ok(_) => Check::Bad,
            Err(_) => Check::Unavailable,
        }
    }
}

/// Session hook: drop a login ticket so `metis-secretsd` can unlock with no
/// extra password prompt. Password logins also stash the password for a later
/// merge of the old password-wrapped vault.
pub fn open_session(
    links: &Path,
    owner: u32,
    user: &str,
    authtok: Option<&str>,
    check: &dyn PasswordCheck,
) {
    if !is_valid_username(user) {
        return;
    }
    let store = Store::from_links(links);
    let mut password = authtok
        .filter(|p| !p.is_empty() && p.len() <= MAX_PASSWORD)
        .map(|p| Zeroizing::new(p.to_string()));
    if let Some(current) = password.as_ref()
        && check.check(user, current) == Check::Ok
    {
        let _ = store.save(user, owner, current);
    }
    if password.is_none()
        && let Some(saved) = store.load(user, owner)
        && check.check(user, &saved) == Check::Ok
    {
        password = Some(saved);
    }
    let _ = run_login_helper(user, password.as_ref().map(|p| p.as_str()));
}

fn run_login_helper(user: &str, password: Option<&str>) -> Result<(), String> {
    let helper =
        find_login_helper().ok_or_else(|| "metis-secrets-login is not installed".to_string())?;
    let mut child = Command::new(helper)
        .args(["--user", user])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take()
        && let Some(password) = password
    {
        stdin
            .write_all(password.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("metis-secrets-login exited {status}"))
    }
}

fn find_login_helper() -> Option<PathBuf> {
    [
        "/usr/local/bin/metis-secrets-login",
        "/usr/bin/metis-secrets-login",
        "/run/current-system/sw/bin/metis-secrets-login",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|path| path.is_file())
}

struct Store {
    auth_dir: PathBuf,
}

impl Store {
    fn from_links(links: &Path) -> Self {
        let auth_dir = links
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("/var/lib/metis/auth"));
        Self { auth_dir }
    }

    fn key_path(&self) -> PathBuf {
        self.auth_dir.join(KEY_FILE)
    }

    fn blob_path(&self, user: &str) -> PathBuf {
        self.auth_dir.join(BLOB_DIR).join(user)
    }

    fn load(&self, user: &str, owner: u32) -> Option<Zeroizing<String>> {
        let key = read_key(&self.key_path(), owner).ok()?;
        let blob = secure_file::read_bytes(&self.blob_path(user), owner, MAX_BLOB).ok()?;
        unwrap_password(&key, user, &blob).ok()
    }

    fn save(&self, user: &str, owner: u32, password: &str) -> Result<(), String> {
        if password.len() > MAX_PASSWORD {
            return Err("password too long".into());
        }
        ensure_private_dir(&self.auth_dir)?;
        let blob_dir = self.auth_dir.join(BLOB_DIR);
        ensure_private_dir(&blob_dir)?;
        let key = load_or_create_key(&self.key_path(), owner)?;
        let blob = wrap_password(&key, user, password)?;
        write_private(&self.blob_path(user), &blob)
    }
}

fn wrap_password(key: &[u8; KEY_LEN], user: &str, password: &str) -> Result<Vec<u8>, String> {
    let cipher = ChaCha20Poly1305::new_from_slice(key).map_err(|e| e.to_string())?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce_bytes).map_err(|e| e.to_string())?;
    let nonce = Nonce::from(nonce_bytes);
    let cipher_text = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: password.as_bytes(),
                aad: user.as_bytes(),
            },
        )
        .map_err(|_| "wrap failed".to_string())?;
    let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + cipher_text.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&cipher_text);
    Ok(out)
}

fn unwrap_password(
    key: &[u8; KEY_LEN],
    user: &str,
    blob: &[u8],
) -> Result<Zeroizing<String>, String> {
    if blob.len() < MAGIC.len() + NONCE_LEN + 16 || blob.get(..4) != Some(MAGIC) {
        return Err("wrapped login secret is corrupt".into());
    }
    let nonce_bytes: [u8; NONCE_LEN] = blob[4..4 + NONCE_LEN]
        .try_into()
        .map_err(|_| "wrapped login secret is corrupt".to_string())?;
    let cipher = ChaCha20Poly1305::new_from_slice(key).map_err(|e| e.to_string())?;
    let plain = cipher
        .decrypt(
            &Nonce::from(nonce_bytes),
            Payload {
                msg: &blob[4 + NONCE_LEN..],
                aad: user.as_bytes(),
            },
        )
        .map_err(|_| "wrapped login secret could not be opened".to_string())?;
    let text =
        String::from_utf8(plain).map_err(|_| "wrapped login secret is corrupt".to_string())?;
    if text.len() > MAX_PASSWORD {
        return Err("wrapped login secret is corrupt".into());
    }
    Ok(Zeroizing::new(text))
}

fn read_key(path: &Path, owner: u32) -> Result<[u8; KEY_LEN], SecureFileError> {
    let bytes = secure_file::read_bytes(path, owner, KEY_LEN as u64)?;
    bytes.try_into().map_err(|_| SecureFileError::Insecure {
        path: path.display().to_string(),
        reason: "wrap key has the wrong length".into(),
    })
}

fn load_or_create_key(path: &Path, owner: u32) -> Result<[u8; KEY_LEN], String> {
    match read_key(path, owner) {
        Ok(key) => Ok(key),
        Err(SecureFileError::NotFound { .. }) => create_key(path, owner),
        Err(err) => Err(err.to_string()),
    }
}

fn create_key(path: &Path, owner: u32) -> Result<[u8; KEY_LEN], String> {
    let mut key = [0u8; KEY_LEN];
    getrandom::fill(&mut key).map_err(|e| e.to_string())?;
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            return read_key(path, owner).map_err(|e| e.to_string());
        }
        Err(err) => return Err(err.to_string()),
    };
    file.write_all(&key).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    Ok(key)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| "wrapped login secret path has no parent".to_string())?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("login-wrap"),
        std::process::id()
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| e.to_string())?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())
}

fn find_unix_chkpwd() -> Option<&'static Path> {
    [
        "/usr/sbin/unix_chkpwd",
        "/sbin/unix_chkpwd",
        "/run/wrappers/bin/unix_chkpwd",
        "/run/current-system/sw/bin/unix_chkpwd",
    ]
    .into_iter()
    .map(Path::new)
    .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secure_file::testing::TempDir;

    struct Allow(&'static str);
    impl PasswordCheck for Allow {
        fn check(&self, _user: &str, password: &str) -> Check {
            if password == self.0 {
                Check::Ok
            } else {
                Check::Bad
            }
        }
    }

    #[test]
    fn wrap_round_trip_is_bound_to_the_user() {
        let mut key = [7u8; KEY_LEN];
        key[0] = 9;
        let blob = wrap_password(&key, "drose", "secret").unwrap();
        assert_eq!(&*unwrap_password(&key, "drose", &blob).unwrap(), "secret");
        assert!(unwrap_password(&key, "other", &blob).is_err());
    }

    #[test]
    fn save_and_load_are_private() {
        let dir = TempDir::new("kr");
        let links = dir.path().join("auth/users.json");
        let store = Store::from_links(&links);
        store.save("drose", dir.owner(), "secret").unwrap();
        let loaded = store.load("drose", dir.owner()).unwrap();
        assert_eq!(&*loaded, "secret");
        let blob = store.blob_path("drose");
        let mode = std::fs::metadata(&blob).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let key_mode = std::fs::metadata(store.key_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(key_mode, 0o400);
    }

    #[test]
    fn session_stashes_a_verified_password() {
        let dir = TempDir::new("sess");
        let links = dir.path().join("auth/users.json");
        open_session(
            &links,
            dir.owner(),
            "drose",
            Some("secret"),
            &Allow("secret"),
        );
        let loaded = Store::from_links(&links)
            .load("drose", dir.owner())
            .unwrap();
        assert_eq!(&*loaded, "secret");
    }
}
