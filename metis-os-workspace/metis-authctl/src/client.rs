//! Unprivileged side: run `pkexec metis-authctl … --json` and decode the
//! reply. Settings calls this from a worker thread (it blocks while the
//! PolicyKit dialog is up) after making sure a polkit agent is running.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::apply::{Applied, RolledBack};
use crate::links::LinkEntry;
use crate::login_screen::{Installed, Switched};
use crate::model::AuthChange;

/// [`ErrorBody::code`] when the privileged helper binary is not installed.
pub const HELPER_MISSING: &str = "helper_missing";

/// How long to wait for the admin to answer the PolicyKit dialog.
pub const PKEXEC_WAIT: Duration = Duration::from_secs(180);

/// `--json` reply of every command.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply<T> {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct ErrorBody {
    /// [`crate::AuthctlError::code`], or `cancelled` / `pkexec` / `protocol` /
    /// [`HELPER_MISSING`].
    pub code: String,
    pub message: String,
}

impl ErrorBody {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.code == "cancelled"
    }
}

/// Installed helper (the polkit actions name `/usr/bin/metis-authctl`); a
/// development build next to the caller is the fallback. pkexec needs an
/// absolute path, so `None` when neither exists.
pub fn privileged_exe() -> Option<PathBuf> {
    for path in ["/usr/bin/metis-authctl", "/usr/local/bin/metis-authctl"] {
        if Path::new(path).is_file() {
            return Some(PathBuf::from(path));
        }
    }
    std::env::current_exe().ok().and_then(|exe| {
        let sibling = exe.parent()?.join("metis-authctl");
        sibling.is_file().then_some(sibling)
    })
}

/// `pkexec <helper> <args…>`, piping `stdin` (a JSON request, never a
/// secret). Killed after `wait`.
pub fn run_pkexec(
    args: &[&str],
    stdin: Option<&[u8]>,
    wait: Duration,
) -> Result<Output, ErrorBody> {
    let helper = privileged_exe().ok_or_else(|| {
        ErrorBody::new(
            HELPER_MISSING,
            "metis-authctl is not installed (expected /usr/bin/metis-authctl)",
        )
    })?;
    let mut child = Command::new("pkexec")
        .arg(helper)
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            ErrorBody::new(
                "pkexec",
                format!("cannot start pkexec ({e}); install polkit / pkexec"),
            )
        })?;
    if let Some(bytes) = stdin
        && let Some(mut pipe) = child.stdin.take()
    {
        let written = pipe.write_all(bytes);
        drop(pipe);
        if let Err(e) = written {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ErrorBody::new(
                "pkexec",
                format!("cannot send the request: {e}"),
            ));
        }
    }
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(wait) {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(e)) => Err(ErrorBody::new("pkexec", format!("pkexec failed: {e}"))),
        Err(_) => {
            let _ = Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status();
            Err(ErrorBody::new(
                "cancelled",
                "Timed out waiting for administrator approval",
            ))
        }
    }
}

/// Decode a `--json` reply; pkexec's own exit codes (126 dismissed, 127 not
/// authorised) become `cancelled`.
pub fn decode<T: DeserializeOwned>(output: &Output) -> Result<T, ErrorBody> {
    match output.status.code() {
        Some(126) => {
            return Err(ErrorBody::new(
                "cancelled",
                "Administrator approval was cancelled",
            ));
        }
        Some(127) if output.stdout.is_empty() => {
            return Err(ErrorBody::new(
                "cancelled",
                "Not authorised: enter an administrator password in the PolicyKit dialog",
            ));
        }
        _ => {}
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    match serde_json::from_str::<Reply<T>>(stdout.trim()) {
        Ok(Reply {
            ok: true,
            result: Some(result),
            ..
        }) => Ok(result),
        Ok(Reply {
            error: Some(error), ..
        }) => Err(error),
        _ => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            if !detail.is_empty() {
                return Err(ErrorBody::new("protocol", detail.to_string()));
            }
            let stdout = stdout.trim();
            if stdout.is_empty() {
                return Err(ErrorBody::new(
                    "protocol",
                    format!("metis-authctl exited with {}", output.status),
                ));
            }
            let snippet: String = stdout.chars().take(180).collect();
            Err(ErrorBody::new(
                "protocol",
                format!("could not read the helper reply: {snippet}"),
            ))
        }
    }
}

fn call<T: DeserializeOwned>(args: &[&str], stdin: Option<&[u8]>) -> Result<T, ErrorBody> {
    call_waiting(args, stdin, PKEXEC_WAIT)
}

fn call_waiting<T: DeserializeOwned>(
    args: &[&str],
    stdin: Option<&[u8]>,
    wait: Duration,
) -> Result<T, ErrorBody> {
    let output = run_pkexec(args, stdin, wait)?;
    decode(&output)
}

/// Package downloads can be slow; the PolicyKit dialog counts too.
pub const INSTALL_WAIT: Duration = Duration::from_secs(20 * 60);

/// `login-screen install --json`: greetd and cage from the distro.
pub fn login_screen_install() -> Result<Installed, ErrorBody> {
    call_waiting(&["login-screen", "install", "--json"], None, INSTALL_WAIT)
}

/// `login-screen setup --json`: greetd's config for the Metis greeter.
pub fn login_screen_setup() -> Result<Applied, ErrorBody> {
    call(&["login-screen", "setup", "--json"], None)
}

/// `login-screen on|off --json`: switch the boot display manager.
pub fn login_screen_switch(on: bool) -> Result<Switched, ErrorBody> {
    call(
        &["login-screen", if on { "on" } else { "off" }, "--json"],
        None,
    )
}

/// `greeter-background --stdin --json`.
pub fn greeter_background(
    change: &crate::greeter_background::GreeterBackgroundChange,
) -> Result<crate::greeter_background::GreeterBackgroundApplied, ErrorBody> {
    let body = serde_json::to_vec(change).map_err(|e| ErrorBody::new("protocol", e.to_string()))?;
    call(&["greeter-background", "--stdin", "--json"], Some(&body))
}

/// `apply --stdin --json`.
///
/// Current helpers return [`Applied`]. Older ones wrapped it as
/// `{ "plan": …, "applied": … }`; accept both so Settings can save either way.
pub fn apply(change: &AuthChange, confirm_no_local: bool) -> Result<Applied, ErrorBody> {
    let body = serde_json::to_vec(change).map_err(|e| ErrorBody::new("protocol", e.to_string()))?;
    let mut args = vec!["apply", "--stdin", "--json"];
    if confirm_no_local {
        args.push("--confirm-no-local");
    }
    match call::<ApplyReply>(&args, Some(&body))? {
        ApplyReply::Applied(applied) => Ok(applied),
        ApplyReply::Planned {
            applied: Some(applied),
        } => Ok(applied),
        ApplyReply::Planned { applied: None } => Err(ErrorBody::new(
            "protocol",
            "apply finished without a commit result",
        )),
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ApplyReply {
    Applied(Applied),
    Planned { applied: Option<Applied> },
}

pub fn rollback(stamp: &str) -> Result<RolledBack, ErrorBody> {
    call(&["rollback", stamp, "--json"], None)
}

pub fn list_links() -> Result<Vec<LinkEntry>, ErrorBody> {
    call(&["links", "--json"], None)
}

pub fn link(user: &str, idp: &str, sub: &str) -> Result<bool, ErrorBody> {
    call(&["link", user, "--idp", idp, "--sub", sub, "--json"], None)
}

pub fn unlink(user: &str) -> Result<bool, ErrorBody> {
    call(&["unlink", user, "--json"], None)
}

pub fn my_link() -> Result<crate::self_link::SelfLinkStatus, ErrorBody> {
    call(&["my-link", "--json"], None)
}

pub fn link_self(id_token: &str) -> Result<crate::self_link::SelfLinked, ErrorBody> {
    let body = serde_json::to_vec(&serde_json::json!({ "id_token": id_token }))
        .map_err(|e| ErrorBody::new("protocol", e.to_string()))?;
    call(&["link-self", "--stdin", "--json"], Some(&body))
}

pub fn unlink_self() -> Result<bool, ErrorBody> {
    call(&["unlink-self", "--json"], None)
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    use super::*;

    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn decodes_replies() {
        let ok: bool = decode(&output(0, r#"{"ok":true,"result":true}"#, "")).unwrap();
        assert!(ok);
        let err = decode::<bool>(&output(
            1,
            r#"{"ok":false,"error":{"code":"no_way_in","message":"link first"}}"#,
            "",
        ))
        .unwrap_err();
        assert_eq!(err.code, "no_way_in");
        assert!(
            decode::<bool>(&output(126, "", ""))
                .unwrap_err()
                .is_cancelled()
        );
        assert!(
            decode::<bool>(&output(127, "", ""))
                .unwrap_err()
                .is_cancelled()
        );
        let garbage = decode::<bool>(&output(1, "", "boom")).unwrap_err();
        assert_eq!(
            (garbage.code.as_str(), garbage.message.as_str()),
            ("protocol", "boom")
        );
        let mismatch = decode::<Applied>(&output(
            0,
            r#"{"ok":true,"result":{"plan":{"flavor":"debian"},"applied":{"backup":"s","changed":["/etc/metis/auth.json"]}}}"#,
            "",
        ))
        .unwrap_err();
        assert_eq!(mismatch.code, "protocol");
        assert!(
            mismatch.message.contains("could not read the helper reply"),
            "{}",
            mismatch.message
        );
    }

    #[test]
    fn apply_reply_accepts_planned_and_plain_applied() {
        let planned: ApplyReply = serde_json::from_str(
            r#"{"plan":{"summary":"x"},"applied":{"backup":"2026","changed":["/etc/metis/auth.json"]}}"#,
        )
        .unwrap();
        match planned {
            ApplyReply::Planned {
                applied: Some(applied),
            } => {
                assert_eq!(applied.backup.as_deref(), Some("2026"));
                assert_eq!(applied.changed, [PathBuf::from("/etc/metis/auth.json")]);
            }
            other => panic!("{other:?}"),
        }
        let plain: ApplyReply = serde_json::from_str(r#"{"backup":null,"changed":[]}"#).unwrap();
        match plain {
            ApplyReply::Applied(applied) => {
                assert!(applied.backup.is_none());
                assert!(applied.changed.is_empty());
            }
            other => panic!("{other:?}"),
        }
    }
}
