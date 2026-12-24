//! `/var/lib/metis/auth/users.json`: which IdP identity (`sub`) may sign in
//! as which local account. A link beats the claim rule, so renaming an
//! e-mail address in the IdP never moves an account.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use metis_oidc::mapping::{Link, LinkTable, is_valid_username, parse_links};

use crate::secure_file::{self, SecureFileError};

const MAX_SUB_LEN: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error(transparent)]
    File(#[from] SecureFileError),
    #[error("invalid users.json: {0}")]
    Json(String),
    #[error("{0:?} is not a valid local username")]
    InvalidUser(String),
    #[error("invalid IdP name or subject")]
    InvalidIdentity,
    #[error("that identity is already linked to {0}")]
    SubjectLinkedTo(String),
    #[error("{0} is already linked to a different identity")]
    UserAlreadyLinked(String),
    #[error("cannot write {path}: {source}")]
    Write {
        path: String,
        source: std::io::Error,
    },
}

/// Load the link table. A missing file is an empty table (claim rules may
/// still map); an unreadable, insecure or malformed file is an error so a
/// tampered table can never silently fall back to weaker mapping.
pub fn load(path: &Path, owner: u32) -> Result<LinkTable, LinkError> {
    match secure_file::read(path, owner) {
        Ok(text) => parse_links(&text).map_err(|e| LinkError::Json(e.to_string())),
        Err(SecureFileError::NotFound { .. }) => Ok(LinkTable::new()),
        Err(err) => Err(err.into()),
    }
}

/// Link `user` to the IdP identity `(idp, sub)`.
///
/// Idempotent: linking the same pair again does not touch the file. Refuses
/// to bind a `sub` that already belongs to another account, or to replace
/// the identity of an already-linked account (unlink it explicitly first).
pub fn link_account(
    path: &Path,
    owner: u32,
    user: &str,
    idp: &str,
    sub: &str,
) -> Result<(), LinkError> {
    if !is_valid_username(user) {
        return Err(LinkError::InvalidUser(user.to_string()));
    }
    let name_ok =
        |s: &str, max: usize| !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control);
    if !name_ok(idp, 64) || !name_ok(sub, MAX_SUB_LEN) {
        return Err(LinkError::InvalidIdentity);
    }
    let mut table = load(path, owner)?;
    if let Some((other, _)) = table
        .iter()
        .find(|(name, l)| l.idp == idp && l.sub == sub && name.as_str() != user)
    {
        return Err(LinkError::SubjectLinkedTo(other.clone()));
    }
    let wanted = Link {
        idp: idp.to_string(),
        sub: sub.to_string(),
    };
    match table.get(user) {
        Some(existing) if *existing == wanted => return Ok(()),
        Some(_) => return Err(LinkError::UserAlreadyLinked(user.to_string())),
        None => {}
    }
    table.insert(user.to_string(), wanted);
    write(path, &table)
}

/// Remove the link of `user`. Returns whether there was one.
pub fn unlink_account(path: &Path, owner: u32, user: &str) -> Result<bool, LinkError> {
    let mut table = load(path, owner)?;
    if table.remove(user).is_none() {
        return Ok(false);
    }
    write(path, &table)?;
    Ok(true)
}

/// Atomic replace: temp file (0600) in the same directory, fsync, rename.
fn write(path: &Path, table: &LinkTable) -> Result<(), LinkError> {
    let fail = |source: std::io::Error| LinkError::Write {
        path: path.display().to_string(),
        source,
    };
    let dir = path.parent().ok_or_else(|| {
        fail(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path has no parent directory",
        ))
    })?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(fail)?;
    let mut json = serde_json::to_string_pretty(table)
        .map_err(|e| fail(std::io::Error::other(e.to_string())))?;
    json.push('\n');
    let tmp = dir.join(format!(".users.json.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        // Best effort: persist the rename itself.
        if let Ok(dir_file) = std::fs::File::open(dir) {
            let _ = dir_file.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(fail)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;
    use crate::secure_file::testing::{TempDir, write_private};

    #[test]
    fn missing_file_is_empty_table() {
        let dir = TempDir::new("l0");
        assert!(
            load(&dir.path().join("none.json"), dir.owner())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn link_round_trip_is_private_and_idempotent() {
        let dir = TempDir::new("l1");
        let path = dir.path().join("auth/users.json");
        link_account(&path, dir.owner(), "drose", "okta", "00u1").unwrap();
        let mode = std::fs::metadata(&path).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let table = load(&path, dir.owner()).unwrap();
        assert_eq!(table["drose"].sub, "00u1");

        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        let inode = std::fs::metadata(&path).unwrap().ino();
        link_account(&path, dir.owner(), "drose", "okta", "00u1").unwrap();
        let after = std::fs::metadata(&path).unwrap();
        assert_eq!(after.ino(), inode, "second identical link must not rewrite");
        assert_eq!(after.modified().unwrap(), before);
        // No temp files left behind.
        let leftovers = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn refuses_rebinding() {
        let dir = TempDir::new("l2");
        let path = dir.path().join("users.json");
        link_account(&path, dir.owner(), "dr", "okta", "00u1").unwrap();
        assert!(matches!(
            link_account(&path, dir.owner(), "drose", "okta", "00u1"),
            Err(LinkError::SubjectLinkedTo(u)) if u == "dr"
        ));
        assert!(matches!(
            link_account(&path, dir.owner(), "dr", "okta", "00u2"),
            Err(LinkError::UserAlreadyLinked(_))
        ));
        // Same sub under another IdP is a different identity.
        link_account(&path, dir.owner(), "drose", "entra", "00u1").unwrap();
        assert!(unlink_account(&path, dir.owner(), "dr").unwrap());
        assert!(!unlink_account(&path, dir.owner(), "dr").unwrap());
        link_account(&path, dir.owner(), "dr", "okta", "00u2").unwrap();
    }

    #[test]
    fn rejects_bad_input_and_tampered_file() {
        let dir = TempDir::new("l3");
        let path = dir.path().join("users.json");
        for (user, idp, sub) in [
            ("Root", "okta", "x"),
            ("a b", "okta", "x"),
            ("ok", "", "x"),
            ("ok", "okta", ""),
            ("ok", "okta", "x\ny"),
        ] {
            assert!(link_account(&path, dir.owner(), user, idp, sub).is_err());
        }
        write_private(&path, "{ nope");
        assert!(matches!(load(&path, dir.owner()), Err(LinkError::Json(_))));
        write_private(&path, "{}");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(load(&path, dir.owner()).is_err());
        assert!(link_account(&path, dir.owner(), "dr", "okta", "1").is_err());
    }
}
