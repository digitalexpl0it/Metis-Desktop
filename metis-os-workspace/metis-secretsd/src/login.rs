//! Login ticket and machine-wrapped vault DEK.
//!
//! After greetd authenticates (password or Okta), root writes a one-shot
//! ticket under `$XDG_RUNTIME_DIR/metis/session-unlock`. `metis-secretsd`
//! reads it, unlocks, and deletes it. The DEK itself is machine-wrapped in
//! `/var/lib/metis/auth/vault-dek/<user>` so an Okta login can unlock without
//! the local password.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use zeroize::Zeroizing;

const AUTH_DIR: &str = "/var/lib/metis/auth";
const KEY_FILE: &str = "login-wrap.key";
const DEK_DIR: &str = "vault-dek";
const MAGIC: &[u8; 4] = b"MKD1";
const NONCE_LEN: usize = 12;
const TICKET_NAME: &str = "session-unlock";

#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    #[error("{0}")]
    Failed(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub struct Ticket {
    pub dek: Zeroizing<[u8; 32]>,
    pub password: Option<Zeroizing<String>>,
}

pub fn auth_dir() -> PathBuf {
    PathBuf::from(AUTH_DIR)
}

pub fn ticket_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("metis").join(TICKET_NAME)
}

pub fn prepare_ticket(
    user: &str,
    uid: u32,
    gid: u32,
    home: &Path,
    runtime_dir: &Path,
    password: Option<&str>,
) -> Result<(), LoginError> {
    if !valid_user(user) {
        return Err(LoginError::Failed("invalid username".into()));
    }
    let secrets_dir = home.join(".local/share/metis/secrets");
    let dek = resolve_dek(user, password, &secrets_dir)?;
    write_ticket(uid, gid, runtime_dir, &dek, password)
}

pub fn take_ticket(runtime_dir: &Path) -> Result<Option<Ticket>, LoginError> {
    let path = ticket_path(runtime_dir);
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&path)?;
    let _ = fs::remove_file(&path);
    parse_ticket(&bytes).map(Some)
}

fn resolve_dek(
    user: &str,
    password: Option<&str>,
    secrets_dir: &Path,
) -> Result<Zeroizing<[u8; 32]>, LoginError> {
    let dek_path = auth_dir().join(DEK_DIR).join(user);
    if dek_path.is_file() {
        return load_dek(user, &dek_path);
    }
    if let Some(password) = password.filter(|p| !p.is_empty())
        && let Some(dek) = dek_from_password_vault(password, secrets_dir)?
    {
        store_dek(user, &dek)?;
        return Ok(dek);
    }
    let mut dek = Zeroizing::new([0u8; 32]);
    getrandom::fill(dek.as_mut()).map_err(|e| LoginError::Failed(e.to_string()))?;
    store_dek(user, &dek)?;
    Ok(dek)
}

fn dek_from_password_vault(
    password: &str,
    secrets_dir: &Path,
) -> Result<Option<Zeroizing<[u8; 32]>>, LoginError> {
    if !secrets_dir.join("vault.wrap").is_file() {
        return Ok(None);
    }
    let mut vault = crate::vault::Vault::open_in(secrets_dir.to_path_buf())
        .map_err(|e| LoginError::Failed(e.to_string()))?;
    match vault.unlock_with_login_password(password) {
        Ok(()) => Ok(vault.dek_bytes().map(Zeroizing::new)),
        Err(crate::vault::VaultError::AuthFailed) => Ok(None),
        Err(err) => Err(LoginError::Failed(err.to_string())),
    }
}

fn load_dek(user: &str, path: &Path) -> Result<Zeroizing<[u8; 32]>, LoginError> {
    let key = load_or_create_machine_key()?;
    let blob = fs::read(path)?;
    unwrap_dek(&key, user, &blob)
}

fn store_dek(user: &str, dek: &[u8; 32]) -> Result<(), LoginError> {
    let dir = auth_dir().join(DEK_DIR);
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let key = load_or_create_machine_key()?;
    let blob = wrap_dek(&key, user, dek)?;
    let path = dir.join(user);
    atomic_write(&path, &blob, 0o600)
}

fn wrap_dek(key: &[u8; 32], user: &str, dek: &[u8; 32]) -> Result<Vec<u8>, LoginError> {
    let cipher =
        ChaCha20Poly1305::new_from_slice(key).map_err(|e| LoginError::Failed(e.to_string()))?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce_bytes).map_err(|e| LoginError::Failed(e.to_string()))?;
    let cipher_text = cipher
        .encrypt(
            &Nonce::from(nonce_bytes),
            Payload {
                msg: dek,
                aad: user.as_bytes(),
            },
        )
        .map_err(|_| LoginError::Failed("dek wrap failed".into()))?;
    let mut out = Vec::with_capacity(4 + NONCE_LEN + cipher_text.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&cipher_text);
    Ok(out)
}

fn unwrap_dek(key: &[u8; 32], user: &str, blob: &[u8]) -> Result<Zeroizing<[u8; 32]>, LoginError> {
    if blob.len() < 4 + NONCE_LEN + 16 || blob.get(..4) != Some(MAGIC) {
        return Err(LoginError::Failed("vault dek wrap is corrupt".into()));
    }
    let nonce_bytes: [u8; NONCE_LEN] = blob[4..4 + NONCE_LEN]
        .try_into()
        .map_err(|_| LoginError::Failed("vault dek wrap is corrupt".into()))?;
    let cipher =
        ChaCha20Poly1305::new_from_slice(key).map_err(|e| LoginError::Failed(e.to_string()))?;
    let plain = cipher
        .decrypt(
            &Nonce::from(nonce_bytes),
            Payload {
                msg: &blob[4 + NONCE_LEN..],
                aad: user.as_bytes(),
            },
        )
        .map_err(|_| LoginError::Failed("vault dek wrap could not be opened".into()))?;
    if plain.len() != 32 {
        return Err(LoginError::Failed("vault dek wrap is corrupt".into()));
    }
    let mut dek = Zeroizing::new([0u8; 32]);
    dek.copy_from_slice(&plain);
    Ok(dek)
}

fn load_or_create_machine_key() -> Result<[u8; 32], LoginError> {
    let path = auth_dir().join(KEY_FILE);
    if path.is_file() {
        let bytes = fs::read(&path)?;
        return bytes
            .try_into()
            .map_err(|_| LoginError::Failed("login wrap key has the wrong length".into()));
    }
    fs::create_dir_all(auth_dir())?;
    fs::set_permissions(auth_dir(), fs::Permissions::from_mode(0o700))?;
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| LoginError::Failed(e.to_string()))?;
    atomic_write(&path, &key, 0o400)?;
    Ok(key)
}

fn write_ticket(
    uid: u32,
    gid: u32,
    runtime_dir: &Path,
    dek: &[u8; 32],
    password: Option<&str>,
) -> Result<(), LoginError> {
    let dir = runtime_dir.join("metis");
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    chown_user(&dir, uid, gid)?;
    let password = password.unwrap_or("");
    let mut body = Vec::new();
    body.extend_from_slice(b"v1\n");
    body.extend_from_slice(hex(dek).as_bytes());
    body.push(b'\n');
    body.extend_from_slice(password.as_bytes());
    let path = ticket_path(runtime_dir);
    atomic_write(&path, &body, 0o600)?;
    chown_user(&path, uid, gid)?;
    body.fill(0);
    Ok(())
}

fn parse_ticket(bytes: &[u8]) -> Result<Ticket, LoginError> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| LoginError::Failed("ticket is corrupt".into()))?;
    let mut lines = text.splitn(3, '\n');
    if lines.next() != Some("v1") {
        return Err(LoginError::Failed("ticket is corrupt".into()));
    }
    let hex_dek = lines
        .next()
        .ok_or_else(|| LoginError::Failed("ticket is corrupt".into()))?;
    let dek = parse_hex(hex_dek)?;
    let password = lines.next().unwrap_or("").to_string();
    Ok(Ticket {
        dek,
        password: if password.is_empty() {
            None
        } else {
            Some(Zeroizing::new(password))
        },
    })
}

fn atomic_write(path: &Path, bytes: &[u8], mode: u32) -> Result<(), LoginError> {
    let tmp = path.with_extension("tmp");
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn chown_user(path: &Path, uid: u32, gid: u32) -> Result<(), LoginError> {
    let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| LoginError::Failed("path is not a C string".into()))?;
    // SAFETY: path is a valid C string; uid/gid are the authenticated account.
    let rc = unsafe { libc::chown(c_path.as_ptr(), uid, gid) };
    if rc == 0 {
        Ok(())
    } else {
        Err(LoginError::Io(std::io::Error::last_os_error()))
    }
}

fn valid_user(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 32
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_hex(text: &str) -> Result<Zeroizing<[u8; 32]>, LoginError> {
    if text.len() != 64 {
        return Err(LoginError::Failed("ticket is corrupt".into()));
    }
    let mut dek = Zeroizing::new([0u8; 32]);
    for (i, chunk) in text.as_bytes().chunks(2).enumerate() {
        let hex = std::str::from_utf8(chunk)
            .map_err(|_| LoginError::Failed("ticket is corrupt".into()))?;
        dek[i] = u8::from_str_radix(hex, 16)
            .map_err(|_| LoginError::Failed("ticket is corrupt".into()))?;
    }
    Ok(dek)
}

pub fn current_runtime_dir(uid: u32) -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_round_trip() {
        let dek = [7u8; 32];
        let mut body = Vec::new();
        body.extend_from_slice(b"v1\n");
        body.extend_from_slice(hex(&dek).as_bytes());
        body.push(b'\n');
        body.extend_from_slice(b"secret");
        let ticket = parse_ticket(&body).unwrap();
        assert_eq!(&*ticket.dek, &dek);
        assert_eq!(
            ticket.password.as_deref().map(String::as_str),
            Some("secret")
        );
    }
}
