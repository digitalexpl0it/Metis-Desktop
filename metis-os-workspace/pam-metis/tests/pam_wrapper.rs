//! ABI tests: the real `pam_metis.so` loaded by real libpam under cwrap's
//! `pam_wrapper` (no root, no system PAM files touched), driven through
//! `metis_auth::authenticate`, the same client the lock screen and greeter use.
//!
//! These cover everything that does not need an identity provider: argument
//! and configuration failures, pre-flight rejection, conversation message
//! delivery and panic containment. The full sign-in is covered by the
//! scripted-IdP tests in `src/flow/tests.rs` and, against a real tenant, by
//! `cargo run -p metis-auth --example pam_login` (docs/OKTA_SETUP.md).
//!
//! Ignored by default (`pam_wrapper` is not a build dependency, and the
//! cdylib is not built by `cargo test`):
//!
//! ```text
//! sudo apt install libpam-wrapper        # Arch: pam_wrapper
//! cargo build -p pam-metis
//! cargo test -p pam-metis --test pam_wrapper -- --ignored
//! ```
//!
//! Set `PAM_WRAPPER_LIB_DIR` to a directory holding `libpam_wrapper.so` to
//! use an unpacked copy instead.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use metis_auth::{AuthError, AuthOptions, AuthUi, Cancelled, Info, Prompt, authenticate};
use zeroize::Zeroizing;

const CHILD_ENV: &str = "PAM_METIS_WRAPPER_CHILD";
const PANIC_ENV: &str = "PAM_METIS_TEST_PANIC";

const PAM_SYSTEM_ERR: i32 = 4;
const PAM_AUTH_ERR: i32 = 7;
const PAM_AUTHINFO_UNAVAIL: i32 = 9;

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
    candidates
        .into_iter()
        .find(|dir| dir.join("libpam_wrapper.so").exists())
}

/// `target/<profile>/libpam_metis.so`, next to the `deps/` directory this
/// test binary lives in.
fn find_module() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let profile_dir = exe.parent()?.parent()?;
    let module = profile_dir.join("libpam_metis.so");
    module.exists().then_some(module)
}

fn write_private(path: &Path, text: &str) {
    std::fs::write(path, text).expect("write file");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
}

const AUTH_JSON: &str = r#"{
  "policy": { "require_mfa": true },
  "idps": { "okta": {
    "label": "Okta",
    "issuer": "https://127.0.0.1:9/oauth2/default",
    "client_id": "0oa-test",
    "allowed_domains": ["acme.com"]
  } }
}"#;

/// A service file per scenario; `args` is the module argument string.
fn write_services(root: &Path, module: &Path) -> PathBuf {
    let services = root.join("services");
    std::fs::create_dir_all(&services).expect("services dir");
    let config = root.join("auth.json");
    write_private(&config, AUTH_JSON);
    let links = root.join("users.json");
    let module = module.display();
    let scenarios = [
        (
            "metis-ok-config",
            format!(
                "config={} links={} ui=metis",
                config.display(),
                links.display()
            ),
        ),
        (
            "metis-missing-config",
            format!(
                "config={}/absent.json links={}",
                root.display(),
                links.display()
            ),
        ),
        ("metis-bad-arg", "ui=fancy".to_string()),
        (
            "metis-unknown-arg",
            format!("config={}/absent.json frobnicate", root.display()),
        ),
    ];
    for (name, args) in scenarios {
        std::fs::write(
            services.join(name),
            format!("auth required {module} {args}\n"),
        )
        .expect("write service");
    }
    services
}

fn spawn_child(test: &str, lib_dir: &Path, services: &Path, extra_env: &[(&str, &str)]) -> bool {
    let exe = std::env::current_exe().expect("test binary path");
    Command::new(exe)
        .args(["--ignored", "--exact", test, "--nocapture"])
        .env("LD_PRELOAD", lib_dir.join("libpam_wrapper.so"))
        .env("PAM_WRAPPER", "1")
        .env("PAM_WRAPPER_SERVICE_DIR", services)
        .env(CHILD_ENV, "1")
        .envs(extra_env.iter().copied())
        .status()
        .expect("spawn child test")
        .success()
}

/// Re-runs this binary with `pam_wrapper` preloaded (it must be loaded before
/// libpam initialises, so it cannot be enabled in-process).
#[test]
#[ignore = "needs libpam-wrapper and a built cdylib; see module docs"]
fn pam_metis_abi() {
    let Some(lib_dir) = find_lib_dir() else {
        panic!("libpam_wrapper.so not found; install libpam-wrapper or set PAM_WRAPPER_LIB_DIR");
    };
    let Some(module) = find_module() else {
        panic!("libpam_metis.so not found; run `cargo build -p pam-metis` first");
    };
    let root = std::env::temp_dir().join(format!("pam-metis-wrap-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("scratch dir");
    let services = write_services(&root, &module);

    let ok = spawn_child("child_checks", &lib_dir, &services, &[]);
    // Debug builds only: a panic inside the module must come back as
    // PAM_SYSTEM_ERR and leave the host process alive.
    let panic_ok = if cfg!(debug_assertions) {
        spawn_child("child_panic", &lib_dir, &services, &[(PANIC_ENV, "1")])
    } else {
        true
    };
    let _ = std::fs::remove_dir_all(&root);
    assert!(ok, "child checks failed");
    assert!(panic_ok, "panic containment check failed");
}

#[derive(Default)]
struct RecordingUi {
    prompts: Vec<Prompt>,
    infos: Vec<Info>,
}

impl AuthUi for RecordingUi {
    fn on_prompt(&mut self, prompt: Prompt) -> Result<Zeroizing<String>, Cancelled> {
        self.prompts.push(prompt);
        Err(Cancelled)
    }

    fn on_info(&mut self, info: Info) {
        self.infos.push(info);
    }
}

fn no_account_check() -> AuthOptions {
    // No `account` stack in the scenarios.
    AuthOptions {
        check_account: false,
        ..AuthOptions::default()
    }
}

fn pam_code(result: Result<metis_auth::AuthOutcome, AuthError>) -> Option<i32> {
    result.err().and_then(|e| e.pam_code())
}

#[test]
#[ignore = "run by pam_metis_abi under pam_wrapper"]
fn child_checks() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }

    // Pre-flight: an e-mail outside allowed_domains is refused with a message
    // and without a prompt or a network call (the issuer is unroutable).
    let mut ui = RecordingUi::default();
    let result = authenticate(
        "metis-ok-config",
        "x@evil.example",
        &mut ui,
        no_account_check(),
    );
    assert_eq!(pam_code(result), Some(PAM_AUTH_ERR));
    assert!(ui.prompts.is_empty(), "{:?}", ui.prompts);
    assert!(
        ui.infos.iter().any(|i| matches!(
            i,
            Info::Error(text) if text.contains("domain is not allowed")
        )),
        "expected the domain message, got {:?}",
        ui.infos
    );

    // Unknown local account: indistinguishable generic failure.
    let mut ui = RecordingUi::default();
    let started = std::time::Instant::now();
    let result = authenticate(
        "metis-ok-config",
        "no-such-user-pam-metis",
        &mut ui,
        no_account_check(),
    );
    assert_eq!(pam_code(result), Some(PAM_AUTH_ERR));
    assert!(started.elapsed() >= std::time::Duration::from_secs(2));
    assert!(ui.infos.iter().any(|i| matches!(
        i,
        Info::Error(text) if text == "Sign-in failed."
    )));

    // Missing configuration: "module unavailable", silently, so a stack
    // with a fallback keeps working.
    for service in ["metis-missing-config", "metis-bad-arg", "metis-unknown-arg"] {
        let mut ui = RecordingUi::default();
        let result = authenticate(service, "alice", &mut ui, no_account_check());
        assert_eq!(pam_code(result), Some(PAM_AUTHINFO_UNAVAIL), "{service}");
        assert!(ui.prompts.is_empty() && ui.infos.is_empty(), "{service}");
    }
}

#[test]
#[ignore = "run by pam_metis_abi under pam_wrapper (debug builds)"]
fn child_panic() {
    if std::env::var_os(CHILD_ENV).is_none() || std::env::var_os(PANIC_ENV).is_none() {
        return;
    }
    let mut ui = RecordingUi::default();
    let result = authenticate("metis-ok-config", "alice", &mut ui, no_account_check());
    assert_eq!(pam_code(result), Some(PAM_SYSTEM_ERR));
    // Still alive and usable afterwards.
    let again = authenticate("metis-missing-config", "alice", &mut ui, no_account_check());
    assert_eq!(
        pam_code(again),
        Some(PAM_SYSTEM_ERR),
        "panic hook still set"
    );
}
