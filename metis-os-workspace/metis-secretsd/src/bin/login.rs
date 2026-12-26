//! Root helper: after greetd authenticates, drop a one-shot unlock ticket
//! for `metis-secretsd`. Invoked by `pam_metis` session open.

use std::io::Read;
use std::process::ExitCode;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use metis_secretsd::login::prepare_ticket;
use zeroize::Zeroizing;

fn main() -> ExitCode {
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("metis-secrets-login: must run as root");
        return ExitCode::from(1);
    }
    let mut user = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--user" {
            user = args.next();
        }
    }
    let Some(user) = user else {
        eprintln!("usage: metis-secrets-login --user NAME");
        return ExitCode::from(2);
    };
    let Some((uid, gid, home)) = account_of(&user) else {
        eprintln!("metis-secrets-login: unknown user");
        return ExitCode::from(1);
    };
    let mut password = Zeroizing::new(String::new());
    let _ = std::io::stdin().read_to_string(&mut password);
    let password = password.trim_end_matches(['\n', '\r']);
    let password = if password.is_empty() {
        None
    } else {
        Some(password)
    };
    let runtime = PathBuf::from(format!("/run/user/{uid}"));
    if !wait_for_runtime(&runtime) {
        eprintln!("metis-secrets-login: runtime directory is missing");
        return ExitCode::from(1);
    }
    match prepare_ticket(&user, uid, gid, &home, &runtime, password) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("metis-secrets-login: {err}");
            ExitCode::from(1)
        }
    }
}

fn wait_for_runtime(runtime: &std::path::Path) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if runtime.is_dir() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    runtime.is_dir()
}

fn account_of(user: &str) -> Option<(u32, u32, PathBuf)> {
    let name = std::ffi::CString::new(user).ok()?;
    let mut buf = vec![0u8; 4096];
    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut found = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwnam_r(
            name.as_ptr(),
            pwd.as_mut_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut found,
        )
    };
    if rc != 0 || found.is_null() {
        return None;
    }
    let pwd = unsafe { &*found };
    if pwd.pw_dir.is_null() {
        return None;
    }
    let home = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) }
        .to_str()
        .ok()?;
    Some((pwd.pw_uid, pwd.pw_gid, PathBuf::from(home)))
}
