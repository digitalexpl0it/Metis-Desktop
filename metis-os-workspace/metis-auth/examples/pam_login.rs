//! Run one PAM login from the terminal, the way the greeter or lock screen
//! would. Meant for trying `pam_metis` against a real tenant without root,
//! under cwrap's `pam_wrapper` (see `docs/OKTA_SETUP.md`):
//!
//! ```text
//! cargo build -p pam-metis
//! mkdir -p /tmp/pm/services && cat > /tmp/pm/services/metis-test <<EOF
//! auth required $PWD/target/debug/libpam_metis.so config=/tmp/pm/auth.json links=/tmp/pm/users.json ui=metis
//! EOF
//! PAM_WRAPPER=1 PAM_WRAPPER_SERVICE_DIR=/tmp/pm/services \
//!   LD_PRELOAD=/usr/lib/x86_64-linux-gnu/libpam_wrapper.so \
//!   cargo run -p metis-auth --example pam_login -- metis-test drose
//! ```
//!
//! `ui=metis` shows the rich `METIS-AUTH/1` prompts decoded; drop it to see
//! the plain-text messages SSH and TTY logins get. With `"methods": ["local",
//! "okta"]` in `auth.json` the module first asks for a method; put
//! `pam_matrix.so` after it (the jump rule from `metis-authctl render-stack
//! local-idp`) to try the local branch. Secret prompts are read
//! from stdin with echo, so this is a test tool, not a login program.

use std::io::{BufRead, Write};

use metis_auth::{
    AuthAnswer, AuthOptions, AuthPrompt, AuthUi, Cancelled, DeviceAction, Info, Prompt,
    authenticate,
};
use zeroize::Zeroizing;

struct TerminalUi;

fn read_line(label: &str) -> Result<Zeroizing<String>, Cancelled> {
    eprint!("{label} ");
    let _ = std::io::stderr().flush();
    let mut line = Zeroizing::new(String::new());
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => Err(Cancelled),
        Ok(_) => {
            let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
            Ok(Zeroizing::new(trimmed))
        }
    }
}

impl AuthUi for TerminalUi {
    fn on_prompt(&mut self, prompt: Prompt) -> Result<Zeroizing<String>, Cancelled> {
        match prompt {
            Prompt::Secret { label } | Prompt::Visible { label } => read_line(&label),
            Prompt::Metis(AuthPrompt::BrowserSignIn {
                url, login_hint, ..
            }) => {
                eprintln!("\n[browser_sign_in] {url}");
                if let Some(hint) = login_hint {
                    eprintln!("  login_hint {hint}");
                }
                eprintln!("  this terminal cannot capture the redirect; using the device flow");
                Ok(Zeroizing::new(AuthAnswer::UseDevice.encode()))
            }
            Prompt::Metis(AuthPrompt::DeviceFlow {
                url,
                url_complete,
                code,
                expires_in,
                idp_label,
            }) => {
                eprintln!(
                    "\n[device_flow] sign in with {}",
                    idp_label.as_deref().unwrap_or("the identity provider")
                );
                eprintln!("  open  {}", url_complete.as_deref().unwrap_or(&url));
                eprintln!("  code  {code}   (valid {expires_in}s)");
                Ok(Zeroizing::new(
                    AuthAnswer::Action(DeviceAction::Continue).encode(),
                ))
            }
            Prompt::Metis(AuthPrompt::SelectMethod { methods, default }) => {
                let label = format!(
                    "[method] {} (default {}):",
                    methods.join(" / "),
                    default.as_deref().unwrap_or("none")
                );
                let line = read_line(&label)?;
                let method = match (line.trim(), default) {
                    ("", Some(default)) => default,
                    (picked, _) => picked.to_string(),
                };
                Ok(Zeroizing::new(AuthAnswer::Method(method).encode()))
            }
            Prompt::Metis(AuthPrompt::Username { .. }) => read_line("[username]")
                .map(|name| Zeroizing::new(AuthAnswer::Username(name.to_string()).encode())),
            Prompt::Metis(other) => {
                eprintln!("[unsupported prompt, cancelling] {other:?}");
                Err(Cancelled)
            }
        }
    }

    fn on_info(&mut self, info: Info) {
        match info {
            Info::Text(text) => eprintln!("{text}"),
            Info::Error(text) => eprintln!("error: {text}"),
            Info::Metis(AuthPrompt::Waiting { seconds_left, .. }) => {
                eprintln!("[waiting] {}s left", seconds_left.unwrap_or(0));
            }
            Info::Metis(other) => eprintln!("[info] {other:?}"),
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(service) = args.next() else {
        eprintln!("usage: pam_login <pam-service> [user]");
        std::process::exit(2);
    };
    let user = args.next().unwrap_or_default();
    let started = std::time::Instant::now();
    match authenticate(
        &service,
        &user,
        &mut TerminalUi,
        AuthOptions {
            check_account: false,
            ..AuthOptions::default()
        },
    ) {
        Ok(outcome) => {
            println!(
                "signed in as local user {:?} after {:.1}s",
                outcome.user,
                started.elapsed().as_secs_f32()
            );
        }
        Err(err) => {
            println!("failed: {err} (pam code {:?})", err.pam_code());
            std::process::exit(1);
        }
    }
}
