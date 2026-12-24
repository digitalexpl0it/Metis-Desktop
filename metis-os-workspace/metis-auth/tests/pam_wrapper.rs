//! End-to-end test against real libpam using cwrap's `pam_wrapper` and its
//! `pam_matrix` module (no root, no system PAM files touched).
//!
//! Ignored by default because `pam_wrapper` is not a build dependency:
//!
//! ```text
//! sudo apt install libpam-wrapper        # Arch: pam_wrapper
//! cargo test -p metis-auth --test pam_wrapper -- --ignored
//! ```
//!
//! Set `PAM_WRAPPER_LIB_DIR` to a directory holding `libpam_wrapper.so` and
//! `pam_wrapper/pam_matrix.so` to use an unpacked copy instead.

use std::path::{Path, PathBuf};
use std::process::Command;

use metis_auth::{
    AuthError, AuthOptions, AuthUi, Cancelled, Info, Prompt, authenticate, pam_check,
};
use zeroize::Zeroizing;

const CHILD_ENV: &str = "METIS_AUTH_PAM_WRAPPER_CHILD";
const SERVICE: &str = "metis-auth-test";

fn find_lib_dir() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = std::env::var_os("PAM_WRAPPER_LIB_DIR")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    candidates.extend(
        [
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
            "/usr/lib64",
            "/usr/lib",
        ]
        .map(PathBuf::from),
    );
    candidates.into_iter().find(|dir| {
        dir.join("libpam_wrapper.so").exists() && dir.join("pam_wrapper/pam_matrix.so").exists()
    })
}

fn write_service(root: &Path, matrix: &Path) -> std::io::Result<PathBuf> {
    let services = root.join("services");
    std::fs::create_dir_all(&services)?;
    let passdb = root.join("passdb");
    std::fs::write(&passdb, format!("alice:secret:{SERVICE}\n"))?;
    let line = |kind: &str| {
        format!(
            "{kind} required {} passdb={}\n",
            matrix.display(),
            passdb.display()
        )
    };
    std::fs::write(
        services.join(SERVICE),
        format!("{}{}", line("auth"), line("account")),
    )?;
    Ok(services)
}

/// Re-runs this test binary with `pam_wrapper` preloaded (it must be loaded
/// before libpam initialises, so it cannot be enabled in-process).
#[test]
#[ignore = "needs libpam-wrapper; see module docs"]
fn pam_matrix_end_to_end() {
    let Some(lib_dir) = find_lib_dir() else {
        panic!("libpam_wrapper.so not found; install libpam-wrapper or set PAM_WRAPPER_LIB_DIR");
    };
    let root = std::env::temp_dir().join(format!("metis-auth-pamwrap-{}", std::process::id()));
    let services = write_service(&root, &lib_dir.join("pam_wrapper/pam_matrix.so"))
        .expect("write pam_wrapper service");
    let exe = std::env::current_exe().expect("test binary path");
    let status = Command::new(exe)
        .args(["--ignored", "--exact", "child_checks", "--nocapture"])
        .env("LD_PRELOAD", lib_dir.join("libpam_wrapper.so"))
        .env("PAM_WRAPPER", "1")
        .env("PAM_WRAPPER_SERVICE_DIR", &services)
        .env(CHILD_ENV, "1")
        .status()
        .expect("spawn child test");
    let _ = std::fs::remove_dir_all(&root);
    assert!(status.success(), "child checks failed: {status}");
}

#[derive(Default)]
struct RecordingUi {
    answer: Option<&'static str>,
    prompts: Vec<Prompt>,
    infos: Vec<Info>,
}

impl AuthUi for RecordingUi {
    fn on_prompt(&mut self, prompt: Prompt) -> Result<Zeroizing<String>, Cancelled> {
        self.prompts.push(prompt);
        self.answer
            .map(|a| Zeroizing::new(a.to_string()))
            .ok_or(Cancelled)
    }

    fn on_info(&mut self, info: Info) {
        self.infos.push(info);
    }
}

#[test]
#[ignore = "run by pam_matrix_end_to_end under pam_wrapper"]
fn child_checks() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    assert!(pam_check(SERVICE, "alice", "secret"));
    assert!(!pam_check(SERVICE, "alice", "wrong"));
    assert!(!pam_check(SERVICE, "mallory", "secret"));

    let mut ui = RecordingUi {
        answer: Some("secret"),
        ..Default::default()
    };
    let outcome = authenticate(SERVICE, "alice", &mut ui, AuthOptions::default())
        .expect("interactive sign-in");
    assert_eq!(outcome.user, "alice");
    assert!(
        ui.prompts
            .iter()
            .any(|p| matches!(p, Prompt::Secret { .. })),
        "expected a hidden prompt, got {:?}",
        ui.prompts
    );

    let mut ui = RecordingUi::default();
    let err = authenticate(SERVICE, "alice", &mut ui, AuthOptions::default()).unwrap_err();
    assert_eq!(err, AuthError::Cancelled);
}
