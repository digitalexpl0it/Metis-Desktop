//! Plan → back up → write → (on failure) restore.
//!
//! [`plan`] reads the current files and decides everything up front (and is
//! all `--dry-run` does); [`commit`] backs up every file it is about to
//! replace, writes them atomically in a fixed order (`auth.json`, the PAM
//! stack, greetd's config) and restores the backup if any write fails.
//! [`rollback`] restores an earlier backup, after backing up the current
//! state so the rollback itself can be undone.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use metis_config::auth::AuthMode;
use serde::{Deserialize, Serialize};

use crate::greetd::{self, GreetdHookup};
use crate::model::{AuthChange, Flavor};
use crate::paths::Paths;
use crate::render;
use crate::{AuthctlError, GREETER_SERVICE};

/// Backups kept under `/var/lib/metis/auth/backups/`.
pub const KEEP_BACKUPS: usize = 10;
const MANIFEST: &str = "manifest.json";

#[derive(Debug, Clone, Copy, Default)]
pub struct ApplyOptions {
    /// Replace a hand-edited stack / ignore `"managed": true`.
    pub force: bool,
    /// Allow work-account-only without any link or claim rule.
    pub confirm_no_local: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlannedFile {
    pub path: PathBuf,
    pub contents: String,
    pub mode: u32,
    /// Differs from what is on disk.
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub flavor: Flavor,
    pub mode: AuthMode,
    pub summary: String,
    pub files: Vec<PlannedFile>,
    pub warnings: Vec<String>,
    /// NixOS: lines for `configuration.nix` (the stack is not written).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nix_snippet: Option<String>,
}

impl Plan {
    pub fn changes_anything(&self) -> bool {
        self.files.iter().any(|f| f.changed)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Applied {
    /// Backup holding the replaced files (`None`: nothing changed).
    pub backup: Option<String>,
    pub changed: Vec<PathBuf>,
}

pub(crate) fn read_optional(path: &Path) -> Result<Option<String>, AuthctlError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(AuthctlError::io(path, e)),
    }
}

/// Refuse to write through symlinks; on NixOS they point at the store.
pub(crate) fn check_not_symlink(path: &Path) -> Result<(), AuthctlError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let target = fs::read_link(path).unwrap_or_default();
            if target.starts_with("/nix/store") || target.starts_with("/etc/static") {
                Err(AuthctlError::NixManaged(path.to_path_buf()))
            } else {
                Err(AuthctlError::Invalid(format!(
                    "{} is a symlink; refusing to write through it",
                    path.display()
                )))
            }
        }
        _ => Ok(()),
    }
}

pub(crate) fn planned(
    path: &Path,
    contents: String,
    mode: u32,
    current: Option<&str>,
) -> PlannedFile {
    PlannedFile {
        path: path.to_path_buf(),
        changed: current != Some(contents.as_str()),
        contents,
        mode,
    }
}

pub fn greetd_hookup(paths: &Paths) -> GreetdHookup {
    match fs::read_to_string(&paths.greetd_config) {
        Ok(text) => greetd::inspect(&text),
        Err(_) => GreetdHookup::default(),
    }
}

/// Decide every write for `change`. Reads only; safe for `--dry-run`.
pub fn plan(paths: &Paths, change: &AuthChange, opts: ApplyOptions) -> Result<Plan, AuthctlError> {
    change.validate()?;
    check_not_symlink(&paths.auth_json)?;
    let current_text = read_optional(&paths.auth_json)?;
    let current = current_text
        .as_deref()
        .map(metis_config::auth::AuthFile::parse)
        .transpose()
        .map_err(|e| AuthctlError::Config(format!("{}: {e}", paths.auth_json.display())))?;
    if current.as_ref().is_some_and(|c| c.managed) && !opts.force {
        return Err(AuthctlError::Managed);
    }
    let file = render::merged_auth_file(current.as_ref(), change)?;
    let mode = change.mode.clone();

    if mode.idp().is_some() && paths.pam_module().is_none() {
        return Err(AuthctlError::PamModuleMissing(paths.module_dirs_display()));
    }
    if let AuthMode::Idp(name) = &mode
        && !opts.confirm_no_local
    {
        let has_rule = render::idp_config(&file, name)
            .and_then(|idp| idp.claim_regex)
            .is_some();
        if !has_rule && crate::links::count_for(paths, name)? == 0 {
            return Err(AuthctlError::NoWayIn);
        }
    }

    let mut files = Vec::new();
    let mut warnings = Vec::new();
    let auth_json = file
        .to_pretty_json()
        .map_err(|e| AuthctlError::Config(e.to_string()))?;
    files.push(planned(
        &paths.auth_json,
        auth_json,
        0o644,
        current_text.as_deref(),
    ));

    let flavor = Flavor::detect(paths);
    let mut nix_snippet = None;
    if flavor == Flavor::Nixos {
        nix_snippet = Some(render::nix_snippet(&mode));
        warnings.push(
            "NixOS generates /etc/pam.d: add the snippet to configuration.nix and run \
             nixos-rebuild switch"
                .into(),
        );
    } else {
        let stack = render::pam_stack(&mode, flavor)?;
        check_not_symlink(&paths.pam_stack)?;
        let existing = read_optional(&paths.pam_stack)?;
        if let Some(text) = &existing
            && !render::is_managed(text)
            && *text != stack
        {
            if !opts.force {
                return Err(AuthctlError::HandEdited(paths.pam_stack.clone()));
            }
            warnings.push(format!(
                "replacing the hand-edited {} (kept in the backup)",
                paths.pam_stack.display()
            ));
        }
        files.push(planned(&paths.pam_stack, stack, 0o644, existing.as_deref()));
    }

    let greetd_text = read_optional(&paths.greetd_config)?;
    match &greetd_text {
        Some(text) => {
            let hookup = greetd::inspect(text);
            if change.greetd_service {
                check_not_symlink(&paths.greetd_config)?;
                let mode_bits = fs::metadata(&paths.greetd_config)
                    .map_or(0o644, |m| m.permissions().mode() & 0o7777);
                files.push(planned(
                    &paths.greetd_config,
                    greetd::with_service(text, GREETER_SERVICE),
                    mode_bits,
                    Some(text),
                ));
            } else if !hookup.uses_metis_service() {
                warnings.push(format!(
                    "greetd authenticates with the {:?} PAM service, so the login screen \
                     ignores this setting until it uses \"{GREETER_SERVICE}\" \
                     (turn on \"Use for the login screen\", or pass --greetd)",
                    hookup.service.as_deref().unwrap_or("greetd")
                ));
            }
            if !hookup.runs_metis_greeter {
                warnings.push("greetd does not run metis-greeter".into());
            }
        }
        None if change.greetd_service => {
            warnings.push(format!(
                "{} not found: is greetd installed?",
                paths.greetd_config.display()
            ));
        }
        None => {}
    }

    Ok(Plan {
        flavor,
        summary: render::describe(&mode),
        mode,
        files,
        warnings,
        nix_snippet,
    })
}

/// Write the planned files (root). Restores the backup if any write fails.
pub fn commit(paths: &Paths, plan: &Plan) -> Result<Applied, AuthctlError> {
    let changed: Vec<&PlannedFile> = plan.files.iter().filter(|f| f.changed).collect();
    if changed.is_empty() {
        return Ok(Applied {
            backup: None,
            changed: Vec::new(),
        });
    }
    let all: Vec<PathBuf> = plan.files.iter().map(|f| f.path.clone()).collect();
    let stamp = create_backup(paths, &all)?;
    for file in &changed {
        #[cfg(test)]
        let injected = tests::injected_failure(&file.path);
        #[cfg(not(test))]
        let injected: Option<AuthctlError> = None;
        let result = match injected {
            Some(err) => Err(err),
            None => write_atomic(&file.path, file.contents.as_bytes(), file.mode),
        };
        if let Err(err) = result {
            return match restore(paths, &stamp) {
                Ok(()) => Err(AuthctlError::RolledBack {
                    cause: err.to_string(),
                    backup: stamp,
                }),
                Err(restore_err) => Err(AuthctlError::Config(format!(
                    "{err}; restoring backup {stamp} also failed: {restore_err}"
                ))),
            };
        }
    }
    prune_backups(paths);
    Ok(Applied {
        backup: Some(stamp),
        changed: changed.iter().map(|f| f.path.clone()).collect(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RolledBack {
    pub restored: String,
    /// Backup of the state just before the rollback.
    pub undo_backup: String,
}

/// Restore backup `stamp` (latest when `None`).
pub fn rollback(paths: &Paths, stamp: Option<&str>) -> Result<RolledBack, AuthctlError> {
    let stamp = match stamp {
        Some(s) => {
            validate_stamp(s)?;
            s.to_string()
        }
        None => list_backups(paths)
            .pop()
            .ok_or_else(|| AuthctlError::NoBackup("(none made yet)".into()))?,
    };
    let manifest = read_manifest(paths, &stamp)?;
    let files: Vec<PathBuf> = manifest.files.iter().map(|f| f.path.clone()).collect();
    let undo_backup = create_backup(paths, &files)?;
    restore(paths, &stamp)?;
    prune_backups(paths);
    Ok(RolledBack {
        restored: stamp,
        undo_backup,
    })
}

/// Backup stamps, oldest first.
pub fn list_backups(paths: &Paths) -> Vec<String> {
    let mut stamps: Vec<String> = fs::read_dir(&paths.backups)
        .map(|dir| {
            dir.flatten()
                .filter(|e| e.path().join(MANIFEST).is_file())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|s| validate_stamp(s).is_ok())
                .collect()
        })
        .unwrap_or_default();
    stamps.sort();
    stamps
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    files: Vec<BackedUp>,
}

#[derive(Debug, Serialize, Deserialize)]
struct BackedUp {
    path: PathBuf,
    existed: bool,
    mode: u32,
    /// File name of the copy inside the backup directory.
    blob: String,
}

fn validate_stamp(stamp: &str) -> Result<(), AuthctlError> {
    let ok = (1..=40).contains(&stamp.len())
        && stamp
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'T' | 'Z' | '-'));
    if ok {
        Ok(())
    } else {
        Err(AuthctlError::NoBackup(stamp.to_string()))
    }
}

fn new_stamp(paths: &Paths) -> String {
    let base = chrono::Utc::now().format("%Y%m%dT%H%M%S%3fZ").to_string();
    let mut stamp = base.clone();
    let mut n = 1;
    while paths.backups.join(&stamp).exists() {
        stamp = format!("{base}-{n}");
        n += 1;
    }
    stamp
}

fn create_private_dir(dir: &Path) -> Result<(), AuthctlError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| AuthctlError::io(dir, e))
}

/// Create `dir` if needed and force `mode`, even when it already exists.
pub(crate) fn ensure_dir(dir: &Path, mode: u32) -> Result<(), AuthctlError> {
    check_not_symlink(dir)?;
    if !dir.is_dir() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(mode)
            .create(dir)
            .map_err(|e| AuthctlError::io(dir, e))?;
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(mode)).map_err(|e| AuthctlError::io(dir, e))
}

/// `/var/lib/metis` must be traversable (0755) so the greeter can read picture
/// copies and Settings can read `login-screen.json`. Account links and backups
/// stay in `/var/lib/metis/auth` (0700). Repairs installs that created the
/// parent as 0700.
pub(crate) fn ensure_state_layout(paths: &Paths) -> Result<(), AuthctlError> {
    ensure_dir(paths.state_dir(), 0o755)?;
    let auth = paths.auth_dir();
    match fs::symlink_metadata(auth) {
        Ok(meta) if meta.file_type().is_symlink() => check_not_symlink(auth),
        Ok(meta) if meta.is_dir() => fs::set_permissions(auth, fs::Permissions::from_mode(0o700))
            .map_err(|e| AuthctlError::io(auth, e)),
        Ok(_) => Err(AuthctlError::Invalid(format!(
            "{} is not a directory",
            auth.display()
        ))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AuthctlError::io(auth, err)),
    }
}

fn create_backup(paths: &Paths, files: &[PathBuf]) -> Result<String, AuthctlError> {
    let stamp = new_stamp(paths);
    let dir = paths.backups.join(&stamp);
    ensure_state_layout(paths)?;
    create_private_dir(&dir)?;
    let mut manifest = Manifest { files: Vec::new() };
    for (i, path) in files.iter().enumerate() {
        let blob = i.to_string();
        let (existed, mode) = match fs::metadata(path) {
            Ok(meta) => {
                let bytes = fs::read(path).map_err(|e| AuthctlError::io(path, e))?;
                write_atomic(&dir.join(&blob), &bytes, 0o600)?;
                (true, meta.mode() & 0o7777)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, 0o644),
            Err(e) => return Err(AuthctlError::io(path, e)),
        };
        manifest.files.push(BackedUp {
            path: path.clone(),
            existed,
            mode,
            blob,
        });
    }
    let json =
        serde_json::to_vec_pretty(&manifest).map_err(|e| AuthctlError::Config(e.to_string()))?;
    write_atomic(&dir.join(MANIFEST), &json, 0o600)?;
    Ok(stamp)
}

fn read_manifest(paths: &Paths, stamp: &str) -> Result<Manifest, AuthctlError> {
    let path = paths.backups.join(stamp).join(MANIFEST);
    let text = fs::read_to_string(&path).map_err(|_| AuthctlError::NoBackup(stamp.to_string()))?;
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|e| AuthctlError::Config(format!("{stamp}: {e}")))?;
    // Only ever restore the files this tool manages.
    let allowed = [&paths.auth_json, &paths.pam_stack, &paths.greetd_config];
    for file in &manifest.files {
        if !allowed.contains(&&file.path) || validate_blob(&file.blob).is_err() {
            return Err(AuthctlError::Config(format!(
                "backup {stamp} names an unexpected file"
            )));
        }
    }
    Ok(manifest)
}

fn validate_blob(blob: &str) -> Result<(), ()> {
    if !blob.is_empty() && blob.len() <= 4 && blob.chars().all(|c| c.is_ascii_digit()) {
        Ok(())
    } else {
        Err(())
    }
}

fn restore(paths: &Paths, stamp: &str) -> Result<(), AuthctlError> {
    let manifest = read_manifest(paths, stamp)?;
    let dir = paths.backups.join(stamp);
    for file in &manifest.files {
        if file.existed {
            let blob = dir.join(&file.blob);
            let bytes = fs::read(&blob).map_err(|e| AuthctlError::io(&blob, e))?;
            write_atomic(&file.path, &bytes, file.mode)?;
        } else {
            match fs::remove_file(&file.path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(AuthctlError::io(&file.path, e)),
            }
        }
    }
    Ok(())
}

fn prune_backups(paths: &Paths) {
    let stamps = list_backups(paths);
    let excess = stamps.len().saturating_sub(KEEP_BACKUPS);
    for stamp in &stamps[..excess] {
        let _ = fs::remove_dir_all(paths.backups.join(stamp));
    }
}

/// Atomic replace with an explicit mode: temp file in the same directory
/// (created with `mode`, so never more open), fsync, rename, fsync the dir.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<(), AuthctlError> {
    let fail = |e| AuthctlError::io(path, e);
    let dir = path.parent().ok_or_else(|| {
        fail(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path has no parent directory",
        ))
    })?;
    if !dir.is_dir() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(dir)
            .map_err(fail)?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.metis-authctl.{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(fail(e));
    }
    if let Ok(dir) = fs::File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests;
