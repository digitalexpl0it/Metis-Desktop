use std::fs;
use std::os::unix::fs::PermissionsExt;

use metis_oidc::config::IdpConfig;

use super::*;

thread_local! {
    static FAIL_WRITE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Make [`commit`]'s write of `path` fail (this thread only).
pub(super) fn injected_failure(path: &Path) -> Option<AuthctlError> {
    FAIL_WRITE.with(|f| {
        (f.borrow().as_deref() == Some(path))
            .then(|| AuthctlError::io(path, std::io::Error::other("injected failure")))
    })
}

struct Root {
    dir: PathBuf,
    paths: Paths,
}

impl Root {
    fn new(tag: &str, os: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "metis-authctl-{tag}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("etc/pam.d")).unwrap();
        fs::create_dir_all(dir.join("usr/lib/security")).unwrap();
        fs::write(dir.join("etc/os-release"), os).unwrap();
        fs::write(dir.join("usr/lib/security/pam_metis.so"), b"").unwrap();
        let paths = Paths::under(&dir, crate::euid());
        Self { dir, paths }
    }

    fn debian(tag: &str) -> Self {
        Self::new(tag, "ID=ubuntu\nID_LIKE=debian\n")
    }

    fn read(&self, path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn greetd(&self, text: &str) {
        fs::create_dir_all(self.paths.greetd_config.parent().unwrap()).unwrap();
        fs::write(&self.paths.greetd_config, text).unwrap();
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn okta() -> IdpConfig {
    IdpConfig {
        label: Some("Okta".into()),
        issuer: "https://acme.okta.com/oauth2/default".into(),
        client_id: "0oa-example".into(),
        ..IdpConfig::default()
    }
}

fn local_idp() -> AuthChange {
    AuthChange {
        idp: Some(okta()),
        ..AuthChange::mode_only(AuthMode::LocalIdp("okta".into()))
    }
}

const GREETD: &str = "[default_session]\ncommand = \"cage -s -- metis-greeter\"\n\n[general]\nservice = \"greetd\"\n";

#[test]
fn writes_auth_json_and_stack_with_backup() {
    let root = Root::debian("write");
    root.greetd(GREETD);
    let mut change = local_idp();
    change.greetd_service = true;
    let plan = plan(&root.paths, &change, ApplyOptions::default()).unwrap();
    assert_eq!(plan.flavor, Flavor::Debian);
    assert_eq!(plan.files.len(), 3);
    assert!(plan.files.iter().all(|f| f.changed));
    assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);

    let applied = commit(&root.paths, &plan).unwrap();
    assert_eq!(applied.changed.len(), 3);
    let auth = root.read(&root.paths.auth_json);
    assert!(
        auth.contains("\"methods\": [\n    \"local\",\n    \"okta\"\n  ]"),
        "{auth}"
    );
    let mode = fs::metadata(&root.paths.auth_json)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o644);
    assert_eq!(
        fs::metadata(root.paths.state_dir())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    assert_eq!(
        fs::metadata(root.paths.auth_dir())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let stack = root.read(&root.paths.pam_stack);
    assert!(stack.contains("pam_metis.so ui=metis idp=okta"));
    assert!(greetd::inspect(&root.read(&root.paths.greetd_config)).uses_metis_service());
    assert_eq!(
        list_backups(&root.paths),
        vec![applied.backup.clone().unwrap()]
    );

    // Same request again: nothing to do, no new backup.
    let again = super::plan(&root.paths, &change, ApplyOptions::default()).unwrap();
    assert!(!again.changes_anything());
    assert!(commit(&root.paths, &again).unwrap().backup.is_none());
}

#[test]
fn rollback_restores_and_can_be_undone() {
    let root = Root::debian("rollback");
    let first = plan(
        &root.paths,
        &AuthChange::mode_only(AuthMode::Local),
        ApplyOptions::default(),
    )
    .unwrap();
    commit(&root.paths, &first).unwrap();
    let local_stack = root.read(&root.paths.pam_stack);
    let local_auth = root.read(&root.paths.auth_json);

    let second = plan(&root.paths, &local_idp(), ApplyOptions::default()).unwrap();
    let applied = commit(&root.paths, &second).unwrap();
    assert_ne!(root.read(&root.paths.pam_stack), local_stack);

    let undone = rollback(&root.paths, None).unwrap();
    assert_eq!(Some(undone.restored.clone()), applied.backup);
    assert_eq!(root.read(&root.paths.pam_stack), local_stack);
    assert_eq!(root.read(&root.paths.auth_json), local_auth);

    // Undo the rollback.
    rollback(&root.paths, Some(&undone.undo_backup)).unwrap();
    assert!(root.read(&root.paths.pam_stack).contains("pam_metis.so"));

    // The very first backup recorded "did not exist": restoring removes.
    let oldest = list_backups(&root.paths).remove(0);
    rollback(&root.paths, Some(&oldest)).unwrap();
    assert!(!root.paths.auth_json.exists());
    assert!(!root.paths.pam_stack.exists());

    assert!(rollback(&root.paths, Some("../../etc")).is_err());
    assert!(rollback(&root.paths, Some("20990101T000000000Z")).is_err());
}

#[test]
fn failed_write_restores_everything() {
    let root = Root::debian("fail");
    let local = plan(
        &root.paths,
        &AuthChange::mode_only(AuthMode::Local),
        ApplyOptions::default(),
    )
    .unwrap();
    commit(&root.paths, &local).unwrap();
    let before_auth = root.read(&root.paths.auth_json);
    let before_stack = root.read(&root.paths.pam_stack);

    let bad = plan(&root.paths, &local_idp(), ApplyOptions::default()).unwrap();
    // The stack write fails after auth.json was replaced.
    FAIL_WRITE.with(|f| *f.borrow_mut() = Some(root.paths.pam_stack.clone()));
    let err = commit(&root.paths, &bad).unwrap_err();
    FAIL_WRITE.with(|f| *f.borrow_mut() = None);
    assert!(matches!(err, AuthctlError::RolledBack { .. }), "{err}");
    assert_eq!(root.read(&root.paths.auth_json), before_auth);
    assert_eq!(root.read(&root.paths.pam_stack), before_stack);
}

#[test]
fn refuses_hand_edited_stack_without_force() {
    let root = Root::debian("hand");
    fs::write(&root.paths.pam_stack, "auth required pam_unix.so\n").unwrap();
    let err = plan(&root.paths, &local_idp(), ApplyOptions::default()).unwrap_err();
    assert!(matches!(err, AuthctlError::HandEdited(_)), "{err}");
    let forced = plan(
        &root.paths,
        &local_idp(),
        ApplyOptions {
            force: true,
            ..ApplyOptions::default()
        },
    )
    .unwrap();
    assert!(forced.warnings.iter().any(|w| w.contains("hand-edited")));
    commit(&root.paths, &forced).unwrap();
    let stamp = list_backups(&root.paths).pop().unwrap();
    assert_eq!(
        fs::read_to_string(root.paths.backups.join(stamp).join("1")).unwrap(),
        "auth required pam_unix.so\n"
    );
}

#[test]
fn idp_only_needs_a_way_in() {
    let root = Root::debian("guard");
    let change = AuthChange {
        idp: Some(okta()),
        ..AuthChange::mode_only(AuthMode::Idp("okta".into()))
    };
    let err = plan(&root.paths, &change, ApplyOptions::default()).unwrap_err();
    assert!(matches!(err, AuthctlError::NoWayIn), "{err}");

    let confirmed = ApplyOptions {
        confirm_no_local: true,
        ..ApplyOptions::default()
    };
    assert!(plan(&root.paths, &change, confirmed).is_ok());

    let mut with_rule = change.clone();
    with_rule.idp.as_mut().unwrap().claim_regex = Some(r"^([a-z]+)@acme\.com$".into());
    assert!(plan(&root.paths, &with_rule, ApplyOptions::default()).is_ok());

    pam_metis::links::link_account(&root.paths.links, root.paths.owner, "drose", "okta", "00u1")
        .unwrap();
    assert!(plan(&root.paths, &change, ApplyOptions::default()).is_ok());
}

#[test]
fn other_refusals_and_warnings() {
    let root = Root::debian("refuse");
    fs::remove_file(root.dir.join("usr/lib/security/pam_metis.so")).unwrap();
    let err = plan(&root.paths, &local_idp(), ApplyOptions::default()).unwrap_err();
    assert!(matches!(err, AuthctlError::PamModuleMissing(_)), "{err}");
    // Local only never needs the module.
    let local = AuthChange::mode_only(AuthMode::Local);
    assert!(plan(&root.paths, &local, ApplyOptions::default()).is_ok());

    fs::create_dir_all(root.paths.auth_json.parent().unwrap()).unwrap();
    fs::write(&root.paths.auth_json, r#"{"version":1,"managed":true}"#).unwrap();
    let err = plan(&root.paths, &local, ApplyOptions::default()).unwrap_err();
    assert!(matches!(err, AuthctlError::Managed));

    fs::write(&root.paths.auth_json, "{}").unwrap();
    root.greetd(GREETD);
    let warned = plan(&root.paths, &local, ApplyOptions::default()).unwrap();
    assert!(
        warned
            .warnings
            .iter()
            .any(|w| w.contains("\"greetd\" PAM service"))
    );
}

#[test]
fn nixos_prints_a_snippet_instead_of_a_stack() {
    let root = Root::new("nix", "ID=nixos\n");
    let plan = plan(&root.paths, &local_idp(), ApplyOptions::default()).unwrap();
    assert_eq!(plan.flavor, Flavor::Nixos);
    assert_eq!(plan.files.len(), 1, "auth.json only");
    assert!(
        plan.nix_snippet
            .unwrap()
            .contains("signIn.mode = \"local-idp\"")
    );

    std::os::unix::fs::symlink("/etc/static/metis/auth.json", &root.paths.auth_json)
        .or_else(|_| {
            fs::create_dir_all(root.paths.auth_json.parent().unwrap())?;
            std::os::unix::fs::symlink("/etc/static/metis/auth.json", &root.paths.auth_json)
        })
        .unwrap();
    let err = super::plan(&root.paths, &local_idp(), ApplyOptions::default()).unwrap_err();
    assert!(matches!(err, AuthctlError::NixManaged(_)), "{err}");
}

#[test]
fn prunes_old_backups() {
    let root = Root::debian("prune");
    for i in 0..(KEEP_BACKUPS + 3) {
        let mut change = local_idp();
        change.idp.as_mut().unwrap().label = Some(format!("Okta {i}"));
        let plan = plan(&root.paths, &change, ApplyOptions::default()).unwrap();
        commit(&root.paths, &plan).unwrap();
    }
    assert_eq!(list_backups(&root.paths).len(), KEEP_BACKUPS);
}
