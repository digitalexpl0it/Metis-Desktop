//! `metis-authctl`: configure how the Metis login screen signs people in.
//! Run with `sudo` (also over SSH) or through `pkexec` from Settings.

use std::io::{IsTerminal, Read as _};
use std::process::ExitCode;
use std::time::Duration;

use metis_authctl::apply::{self, ApplyOptions};
use metis_authctl::client::{ErrorBody, Reply};
use metis_authctl::model::{AuthChange, Flavor, MAX_REQUEST_BYTES};
use metis_authctl::probe::{self, DeviceCode, ProbeEnv};
use metis_authctl::{
    AuthMode, AuthctlError, Paths, links, login_screen, render, require_root, status,
};
use metis_oidc::config::IdpConfig;
use serde::Serialize;

const USAGE: &str = "\
metis-authctl — configure sign-in for the Metis login screen

USAGE:
  metis-authctl status [--json]
  metis-authctl set-mode local|local-idp|idp [--idp NAME] [APPLY OPTIONS]
  metis-authctl idp set NAME --issuer URL --client-id ID [IDP OPTIONS] [APPLY OPTIONS]
  metis-authctl apply --stdin [APPLY OPTIONS]      (JSON request, as sent by Settings)
  metis-authctl links [--json]
  metis-authctl link USER --idp NAME --sub SUBJECT [--json]
  metis-authctl unlink USER [--json]
  metis-authctl my-link [--json]                    (the caller's own link)
  metis-authctl link-self --stdin [--json]         (bind the caller after sign-in)
  metis-authctl unlink-self [--json]
  metis-authctl backups [--json]
  metis-authctl rollback [STAMP] [--json]
  metis-authctl test [--idp NAME] [--json]         (device-flow sign-in, writes nothing)
  metis-authctl login-screen [status|install|setup|on|off] [--json]
                                                   (greetd + metis-greeter as the
                                                   display manager; see below)
  metis-authctl upgrade [--dry-run] [--json]        (refresh greetd + managed PAM
                                                   after a package install)
  metis-authctl greeter-background --stdin [--json]
                                                   (login screen picture, colour,
                                                   or gradient; Settings sends JSON)
  metis-authctl render-stack MODE --flavor debian|arch [--idp NAME]
                                                   (print a PAM stack; packaging)

MODES:
  local       local passwords only
  local-idp   the login screen offers both (pick on the login screen)
  idp         work or school account only (text consoles keep local passwords)

APPLY OPTIONS:
  --dry-run            show what would change, write nothing
  --greetd             also point greetd at the metis-greeter PAM service
  --force              replace a hand-edited /etc/pam.d/metis-greeter (backed
                       up) and ignore \"managed\": true
  --confirm-no-local   allow work-account-only without any account link or
                       claim_regex mapping
  --json               machine-readable output

IDP OPTIONS:
  --label TEXT  --icon NAME|/path/logo.svg  --domain DOMAIN (repeatable)  --group GROUP (repeatable)
  --claim-field NAME  --claim-regex REGEX  --require-mfa | --no-require-mfa

LOGIN SCREEN:
  status    what is installed, set up, and which display manager boots
  install   install greetd and cage with apt-get / pacman
  setup     point /etc/greetd/config.toml at metis-greeter (backed up)
  on        boot greetd with the Metis login screen; remembers the current
            display manager (e.g. GDM). Takes effect after a restart
  off       go back to the remembered display manager (after a restart).
            From a text console: sudo metis-authctl login-screen off

Changes need root. Every change is backed up under /var/lib/metis/auth/backups
and can be undone with `metis-authctl rollback`.";

#[derive(Debug, Default)]
struct Opts {
    json: bool,
    dry_run: bool,
    greetd: bool,
    force: bool,
    confirm_no_local: bool,
    stdin: bool,
    idp: Option<String>,
    flavor: Option<String>,
    sub: Option<String>,
    issuer: Option<String>,
    client_id: Option<String>,
    label: Option<String>,
    icon: Option<String>,
    domains: Vec<String>,
    groups: Vec<String>,
    claim_field: Option<String>,
    claim_regex: Option<String>,
    require_mfa: Option<bool>,
    positional: Vec<String>,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Opts, String> {
    let mut opts = Opts::default();
    let mut it = args.peekable();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--json" => opts.json = true,
            "--dry-run" => opts.dry_run = true,
            "--greetd" => opts.greetd = true,
            "--force" => opts.force = true,
            "--confirm-no-local" => opts.confirm_no_local = true,
            "--stdin" => opts.stdin = true,
            "--idp" => opts.idp = Some(value("--idp")?),
            "--sub" => opts.sub = Some(value("--sub")?),
            "--flavor" => opts.flavor = Some(value("--flavor")?),
            "--issuer" => opts.issuer = Some(value("--issuer")?),
            "--client-id" => opts.client_id = Some(value("--client-id")?),
            "--label" => opts.label = Some(value("--label")?),
            "--icon" => opts.icon = Some(value("--icon")?),
            "--domain" => opts.domains.push(value("--domain")?),
            "--group" => opts.groups.push(value("--group")?),
            "--claim-field" => opts.claim_field = Some(value("--claim-field")?),
            "--claim-regex" => opts.claim_regex = Some(value("--claim-regex")?),
            "--require-mfa" => opts.require_mfa = Some(true),
            "--no-require-mfa" => opts.require_mfa = Some(false),
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            _ => opts.positional.push(arg),
        }
    }
    Ok(opts)
}

fn apply_options(opts: &Opts) -> ApplyOptions {
    ApplyOptions {
        force: opts.force,
        confirm_no_local: opts.confirm_no_local,
    }
}

/// Print `result` (or the error) as JSON or text; map to the exit code.
fn finish<T: Serialize>(
    json: bool,
    result: Result<T, AuthctlError>,
    text: impl FnOnce(&T) -> String,
) -> ExitCode {
    match result {
        Ok(value) => {
            if json {
                print_json(&Reply {
                    ok: true,
                    result: Some(value),
                    error: None,
                });
            } else {
                let out = text(&value);
                if !out.is_empty() {
                    println!("{out}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            if json {
                print_json(&Reply::<()> {
                    ok: false,
                    result: None,
                    error: Some(ErrorBody::new(err.code(), err.to_string())),
                });
            } else {
                eprintln!("metis-authctl: {err}");
            }
            ExitCode::FAILURE
        }
    }
}

fn print_json<T: Serialize>(value: &T) {
    match serde_json::to_string(value) {
        Ok(text) => println!("{text}"),
        Err(e) => eprintln!("metis-authctl: cannot encode the reply: {e}"),
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if matches!(command.as_str(), "-h" | "--help" | "help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let opts = match parse(args) {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("metis-authctl: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let paths = Paths::system();
    let json = opts.json;
    match command.as_str() {
        "status" => {
            let status = status::collect(&paths);
            finish(json, Ok(status), status_text)
        }
        "apply" => {
            let change = read_request(&opts);
            run_change(&paths, &opts, change)
        }
        "set-mode" => {
            let change = mode_change(&paths, &opts);
            run_change(&paths, &opts, change)
        }
        "idp" => {
            let change = idp_change(&paths, &opts);
            run_change(&paths, &opts, change)
        }
        "links" => finish(
            json,
            require_root().and_then(|()| links::list(&paths)),
            |entries| {
                if entries.is_empty() {
                    return "No linked accounts.".into();
                }
                entries
                    .iter()
                    .map(|e| {
                        let missing = if e.account_exists {
                            ""
                        } else {
                            "  (no such local account)"
                        };
                        format!("{:<16} {}:{}{missing}", e.user, e.idp, e.sub)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            },
        ),
        "link" => {
            let result = require_root().and_then(|()| {
                let [user] = opts.positional.as_slice() else {
                    return Err(AuthctlError::Invalid(
                        "usage: link USER --idp NAME --sub SUBJECT".into(),
                    ));
                };
                let (Some(idp), Some(sub)) = (&opts.idp, &opts.sub) else {
                    return Err(AuthctlError::Invalid("link needs --idp and --sub".into()));
                };
                links::link(&paths, user, idp, sub).map(|()| true)
            });
            finish(json, result, |_| "Linked.".into())
        }
        "unlink" => {
            let result = require_root().and_then(|()| match opts.positional.as_slice() {
                [user] => links::unlink(&paths, user),
                _ => Err(AuthctlError::Invalid("usage: unlink USER".into())),
            });
            finish(json, result, |removed| {
                if *removed {
                    "Unlinked."
                } else {
                    "That account was not linked."
                }
                .into()
            })
        }
        "my-link" => {
            let result = require_root().and_then(|()| {
                let (_, user) = metis_authctl::self_link::caller_account()?;
                metis_authctl::self_link::status(&paths, &user)
            });
            finish(json, result, |report| match &report.link {
                Some(link) => format!("{} is linked to {} ({})", report.user, link.idp, link.sub),
                None => format!("{} is not linked to a work or school account.", report.user),
            })
        }
        "link-self" => {
            let result = require_root().and_then(|()| {
                let request = read_link_self_request(&opts)?;
                let (_, user) = metis_authctl::self_link::caller_account()?;
                metis_authctl::self_link::link_self(&paths, &user, &request.id_token)
            });
            finish(json, result, |linked| {
                format!(
                    "Linked {} to {} as {}.",
                    linked.user, linked.idp, linked.display_name
                )
            })
        }
        "unlink-self" => {
            let result = require_root().and_then(|()| {
                let (_, user) = metis_authctl::self_link::caller_account()?;
                metis_authctl::self_link::unlink_self(&paths, &user)
            });
            finish(json, result, |removed| {
                if *removed {
                    "Unlinked."
                } else {
                    "That account was not linked."
                }
                .into()
            })
        }
        "backups" => finish(
            json,
            require_root().map(|()| apply::list_backups(&paths)),
            |stamps| {
                if stamps.is_empty() {
                    "No backups yet.".into()
                } else {
                    stamps.join("\n")
                }
            },
        ),
        "rollback" => {
            let result = require_root().and_then(|()| {
                apply::rollback(&paths, opts.positional.first().map(String::as_str))
            });
            finish(json, result, |r| {
                format!(
                    "Restored backup {}. To undo: metis-authctl rollback {}",
                    r.restored, r.undo_backup
                )
            })
        }
        "test" => run_test(&paths, &opts),
        "upgrade" => run_upgrade(&paths, &opts),
        "login-screen" => run_login_screen(&paths, &opts),
        "greeter-background" => {
            let result = require_root().and_then(|()| {
                let change = read_background_request(&opts)?;
                metis_authctl::greeter_background::apply(&paths, &change, opts.force)
            });
            finish(json, result, |applied| {
                format!("Login screen background: {:?}", applied.background)
            })
        }
        "render-stack" => match render_stack(&opts) {
            Ok(stack) => {
                print!("{stack}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("metis-authctl: {e}");
                ExitCode::FAILURE
            }
        },
        other => {
            eprintln!("metis-authctl: unknown command {other}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run_login_screen(paths: &Paths, opts: &Opts) -> ExitCode {
    let systemd = login_screen::Systemctl;
    let json = opts.json;
    match opts
        .positional
        .first()
        .map(String::as_str)
        .unwrap_or("status")
    {
        "status" => {
            let flavor = Flavor::detect(paths);
            let hookup = apply::greetd_hookup(paths);
            let ls = login_screen::collect(paths, flavor, &hookup, &systemd);
            finish(json, Ok(ls), login_screen_text)
        }
        "install" => finish(
            json,
            require_root().and_then(|()| login_screen::install(paths)),
            |r| {
                if r.packages.is_empty() {
                    "Nothing to install.".into()
                } else {
                    format!("Installed {}.", r.packages.join(", "))
                }
            },
        ),
        "setup" => finish(
            json,
            require_root().and_then(|()| {
                login_screen::setup(paths, apply_options(opts), &|user| {
                    metis_authctl::accounts::account_uid(user).is_some()
                })
            }),
            |r| match &r.backup {
                Some(stamp) => format!(
                    "greetd now starts the Metis greeter. Backup {stamp}; undo with: \
                     metis-authctl rollback {stamp}"
                ),
                None => "Already set up.".into(),
            },
        ),
        verb @ ("on" | "off") => {
            let result = require_root().and_then(|()| {
                if verb == "on" {
                    login_screen::turn_on(paths, &systemd)
                } else {
                    login_screen::turn_off(paths, &systemd)
                }
            });
            finish(json, result, switched_text)
        }
        other => finish(
            json,
            Err::<(), _>(AuthctlError::Invalid(format!(
                "unknown login-screen command {other:?} (status, install, setup, on, off)"
            ))),
            |_| String::new(),
        ),
    }
}

fn found(path: &Option<std::path::PathBuf>) -> String {
    path.as_ref()
        .map_or_else(|| "not installed".into(), |p| p.display().to_string())
}

fn login_screen_text(ls: &login_screen::LoginScreen) -> String {
    let label = |unit: &Option<String>| {
        unit.as_deref()
            .map_or_else(|| "none".into(), login_screen::display_manager_label)
    };
    let mut out = format!(
        "Metis login screen: {}\n",
        if ls.enabled() { "on" } else { "off" }
    );
    out.push_str(&format!("  greetd:         {}\n", found(&ls.greetd)));
    out.push_str(&format!("  cage:           {}\n", found(&ls.cage)));
    out.push_str(&format!("  metis-greeter:  {}\n", found(&ls.greeter)));
    out.push_str(&format!(
        "  set up:         {}\n",
        if ls.configured { "yes" } else { "no" }
    ));
    out.push_str(&format!("  boots:          {}\n", label(&ls.boot_dm)));
    out.push_str(&format!("  turning off:    {}\n", label(&ls.previous_dm)));
    if ls.restart_pending() {
        out.push_str("  restart to switch display managers\n");
    }
    if !ls.missing_packages.is_empty() {
        out.push_str(&format!(
            "  install:        sudo metis-authctl login-screen install ({})\n",
            ls.missing_packages.join(", ")
        ));
    }
    out.trim_end().to_string()
}

fn switched_text(s: &login_screen::Switched) -> String {
    let dm = s.boot_dm.as_deref().map_or_else(
        || "no display manager".into(),
        login_screen::display_manager_label,
    );
    let mut out = match (s.changed, s.enabled) {
        (false, true) => "The Metis login screen is already on.".to_string(),
        (false, false) => "The Metis login screen is already off.".to_string(),
        (true, true) => format!(
            "The Metis login screen starts at the next boot (turning it off goes back to {}).",
            s.previous_dm
                .as_deref()
                .map_or_else(|| "nothing".into(), login_screen::display_manager_label)
        ),
        (true, false) => format!("{dm} starts at the next boot."),
    };
    if s.restart_required {
        out.push_str(" Restart to switch.");
    }
    out
}

fn read_background_request(
    opts: &Opts,
) -> Result<metis_authctl::greeter_background::GreeterBackgroundChange, AuthctlError> {
    if !opts.stdin {
        return Err(AuthctlError::Invalid(
            "greeter-background needs --stdin with a JSON request".into(),
        ));
    }
    let mut buf = Vec::new();
    std::io::stdin()
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| AuthctlError::Invalid(format!("cannot read the request: {e}")))?;
    if buf.len() > MAX_REQUEST_BYTES {
        return Err(AuthctlError::Invalid("request is too large".into()));
    }
    serde_json::from_slice(&buf)
        .map_err(|e| AuthctlError::Invalid(format!("invalid login screen background: {e}")))
}

fn read_link_self_request(
    opts: &Opts,
) -> Result<metis_authctl::self_link::LinkSelfRequest, AuthctlError> {
    if !opts.stdin {
        return Err(AuthctlError::Invalid(
            "link-self needs --stdin with a JSON ID token".into(),
        ));
    }
    let mut buf = Vec::new();
    std::io::stdin()
        .take(metis_authctl::self_link::MAX_TOKEN_BYTES as u64 + 256)
        .read_to_end(&mut buf)
        .map_err(|e| AuthctlError::Invalid(format!("cannot read the request: {e}")))?;
    if buf.len() > metis_authctl::self_link::MAX_TOKEN_BYTES + 255 {
        return Err(AuthctlError::Invalid("request is too large".into()));
    }
    serde_json::from_slice(&buf)
        .map_err(|e| AuthctlError::Invalid(format!("invalid link-self request: {e}")))
}

fn read_request(opts: &Opts) -> Result<AuthChange, AuthctlError> {
    if !opts.stdin {
        return Err(AuthctlError::Invalid(
            "apply reads its request from --stdin".into(),
        ));
    }
    let mut body = String::new();
    std::io::stdin()
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_string(&mut body)
        .map_err(|e| AuthctlError::Invalid(format!("cannot read the request: {e}")))?;
    let mut change = AuthChange::parse(&body)?;
    change.greetd_service |= opts.greetd;
    Ok(change)
}

fn current_status(paths: &Paths) -> status::Status {
    status::collect(paths)
}

fn mode_change(paths: &Paths, opts: &Opts) -> Result<AuthChange, AuthctlError> {
    let [kind] = opts.positional.as_slice() else {
        return Err(AuthctlError::Invalid(
            "usage: set-mode local|local-idp|idp".into(),
        ));
    };
    let current = current_status(paths);
    let idp = || {
        opts.idp
            .clone()
            .or_else(|| current.idp_name.clone())
            .ok_or_else(|| {
                AuthctlError::Invalid(
                    "no identity provider configured yet: run `metis-authctl idp set` first".into(),
                )
            })
    };
    let mode = match kind.as_str() {
        "local" => AuthMode::Local,
        "local-idp" => AuthMode::LocalIdp(idp()?),
        "idp" => AuthMode::Idp(idp()?),
        other => return Err(AuthctlError::Invalid(format!("unknown mode {other:?}"))),
    };
    Ok(AuthChange {
        greetd_service: opts.greetd,
        ..AuthChange::mode_only(mode)
    })
}

fn idp_change(paths: &Paths, opts: &Opts) -> Result<AuthChange, AuthctlError> {
    let [verb, name] = opts.positional.as_slice() else {
        return Err(AuthctlError::Invalid(
            "usage: idp set NAME --issuer URL --client-id ID".into(),
        ));
    };
    if verb != "set" {
        return Err(AuthctlError::Invalid(format!(
            "unknown idp command {verb:?}"
        )));
    }
    let current = current_status(paths);
    let mut idp = current
        .idp
        .filter(|_| current.idp_name.as_deref() == Some(name.as_str()))
        .unwrap_or_else(|| IdpConfig {
            label: Some(capitalised(name)),
            ..IdpConfig::default()
        });
    if let Some(v) = &opts.issuer {
        idp.issuer = v.clone();
    }
    if let Some(v) = &opts.client_id {
        idp.client_id = v.clone();
    }
    if let Some(v) = &opts.label {
        idp.label = Some(v.clone()).filter(|l| !l.trim().is_empty());
    }
    if let Some(v) = &opts.icon {
        idp.icon = Some(v.trim().to_string()).filter(|i| !i.is_empty());
    }
    if !opts.domains.is_empty() {
        idp.allowed_domains = opts.domains.clone();
    }
    if !opts.groups.is_empty() {
        idp.allowed_groups = opts.groups.clone();
    }
    if let Some(v) = &opts.claim_field {
        idp.claim_field = v.clone();
    }
    if let Some(v) = &opts.claim_regex {
        idp.claim_regex = Some(v.clone()).filter(|r| !r.is_empty());
    }
    // Keep the current mode; a new IdP is stored alongside local sign-in.
    let mode = match current.mode {
        AuthMode::LocalIdp(_) => AuthMode::LocalIdp(name.clone()),
        AuthMode::Idp(_) => AuthMode::Idp(name.clone()),
        AuthMode::Local => AuthMode::Local,
    };
    Ok(AuthChange {
        mode,
        idp_name: Some(name.clone()),
        idp: Some(idp),
        require_mfa: opts.require_mfa,
        greetd_service: opts.greetd,
    })
}

/// Packaging: print the stack for a mode and flavour (no files read).
fn render_stack(opts: &Opts) -> Result<String, AuthctlError> {
    let [kind] = opts.positional.as_slice() else {
        return Err(AuthctlError::Invalid(
            "usage: render-stack local|local-idp|idp --flavor debian|arch [--idp NAME]".into(),
        ));
    };
    let flavor = match opts.flavor.as_deref() {
        Some("debian") => Flavor::Debian,
        Some("arch") => Flavor::Arch,
        _ => {
            return Err(AuthctlError::Invalid(
                "--flavor must be debian or arch".into(),
            ));
        }
    };
    let idp = opts.idp.clone().unwrap_or_else(|| "okta".into());
    metis_authctl::model::validate_idp_name(&idp)?;
    let mode = match kind.as_str() {
        "local" => AuthMode::Local,
        "local-idp" => AuthMode::LocalIdp(idp),
        "idp" => AuthMode::Idp(idp),
        other => return Err(AuthctlError::Invalid(format!("unknown mode {other:?}"))),
    };
    render::pam_stack(&mode, flavor)
}

fn capitalised(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[derive(Serialize)]
struct ChangeResult {
    plan: apply::Plan,
    #[serde(skip_serializing_if = "Option::is_none")]
    applied: Option<apply::Applied>,
}

fn run_change(paths: &Paths, opts: &Opts, change: Result<AuthChange, AuthctlError>) -> ExitCode {
    let result = change.and_then(|change| {
        let plan = apply::plan(paths, &change, apply_options(opts))?;
        if opts.dry_run {
            return Ok(ChangeResult {
                plan,
                applied: None,
            });
        }
        require_root()?;
        let applied = apply::commit(paths, &plan)?;
        Ok(ChangeResult {
            plan,
            applied: Some(applied),
        })
    });
    let dry_run = opts.dry_run;
    // Settings decodes `apply --json` as `Applied`. Dry-run keeps the plan so
    // CLI `--json` can still show what would change.
    if opts.json && !dry_run {
        return finish(
            true,
            result.and_then(|r| {
                r.applied.ok_or_else(|| {
                    AuthctlError::Config("apply finished without a commit result".into())
                })
            }),
            |_| String::new(),
        );
    }
    finish(opts.json, result, |r| {
        change_text(&r.plan, r.applied.as_ref(), dry_run)
    })
}

fn run_upgrade(paths: &Paths, opts: &Opts) -> ExitCode {
    let result = (|| {
        let plan = login_screen::plan_upgrade(paths, apply_options(opts), &|user| {
            metis_authctl::accounts::account_uid(user).is_some()
        })?;
        if opts.dry_run {
            return Ok(ChangeResult {
                plan,
                applied: None,
            });
        }
        require_root()?;
        let applied = apply::commit(paths, &plan)?;
        Ok(ChangeResult {
            plan,
            applied: Some(applied),
        })
    })();
    let dry_run = opts.dry_run;
    if opts.json && !dry_run {
        return finish(
            true,
            result.and_then(|r| {
                r.applied.ok_or_else(|| {
                    AuthctlError::Config("upgrade finished without a commit result".into())
                })
            }),
            |_| String::new(),
        );
    }
    finish(opts.json, result, |r| {
        if r.applied.as_ref().is_some_and(|a| a.changed.is_empty()) {
            let mut out = "Sign-in files are already current.".to_string();
            for warning in &r.plan.warnings {
                out.push_str(&format!("\nwarning: {warning}"));
            }
            out
        } else {
            change_text(&r.plan, r.applied.as_ref(), dry_run)
        }
    })
}

fn change_text(plan: &apply::Plan, applied: Option<&apply::Applied>, dry_run: bool) -> String {
    let mut out = format!("Sign-in: {}\n", plan.summary);
    for file in &plan.files {
        let state = if file.changed { "changes" } else { "unchanged" };
        out.push_str(&format!("  {} ({state})\n", file.path.display()));
        if dry_run && file.changed {
            for line in file.contents.lines() {
                out.push_str(&format!("    | {line}\n"));
            }
        }
    }
    if let Some(snippet) = &plan.nix_snippet {
        out.push_str("\nAdd to configuration.nix:\n");
        for line in snippet.lines() {
            out.push_str(&format!("    {line}\n"));
        }
    }
    for warning in &plan.warnings {
        out.push_str(&format!("warning: {warning}\n"));
    }
    match (dry_run, applied) {
        (true, _) => out.push_str("Dry run: nothing was written."),
        (
            false,
            Some(apply::Applied {
                backup: Some(stamp),
                ..
            }),
        ) => out.push_str(&format!(
            "Applied. Backup {stamp}; undo with: metis-authctl rollback {stamp}"
        )),
        (false, _) => out.push_str("Nothing to change."),
    }
    out
}

fn status_text(s: &status::Status) -> String {
    let mut out = format!("Sign-in mode:   {}\n", render::describe(&s.mode));
    if let (Some(name), Some(idp)) = (&s.idp_name, &s.idp) {
        out.push_str(&format!(
            "Identity:       {} ({name}) {} client {}\n",
            s.idp_label.as_deref().unwrap_or(name),
            idp.issuer,
            idp.client_id
        ));
        if !idp.allowed_domains.is_empty() {
            out.push_str(&format!(
                "  domains:      {}\n",
                idp.allowed_domains.join(", ")
            ));
        }
        if !idp.allowed_groups.is_empty() {
            out.push_str(&format!(
                "  groups:       {}\n",
                idp.allowed_groups.join(", ")
            ));
        }
        if let Some(regex) = &idp.claim_regex {
            out.push_str(&format!("  claim rule:   {} =~ {regex}\n", idp.claim_field));
        }
    }
    out.push_str(&format!(
        "Require MFA:    {}\n",
        if s.require_mfa { "yes" } else { "no" }
    ));
    out.push_str(&format!("Distribution:   {:?}\n", s.flavor));
    out.push_str(&format!(
        "pam_metis.so:   {}\n",
        s.pam_module
            .as_ref()
            .map_or_else(|| "not installed".into(), |p| p.display().to_string())
    ));
    out.push_str(&format!(
        "greetd:         {}\n",
        if !s.greetd.present {
            "not configured".to_string()
        } else {
            format!(
                "service {:?}{}",
                s.greetd.service.as_deref().unwrap_or("greetd"),
                if s.greetd.runs_metis_greeter {
                    ", runs metis-greeter"
                } else {
                    ""
                }
            )
        }
    ));
    if let Some(n) = s.links {
        out.push_str(&format!("Linked accounts: {n}\n"));
    }
    if s.managed {
        out.push_str("Managed by configuration management (read-only in Settings)\n");
    }
    for problem in &s.problems {
        out.push_str(&format!("problem: {problem}\n"));
    }
    out.trim_end().to_string()
}

fn run_test(paths: &Paths, opts: &Opts) -> ExitCode {
    let status = status::collect(paths);
    let name = opts.idp.clone().or(status.idp_name.clone());
    let idp = name.as_deref().and_then(|n| {
        metis_config::auth::load(&paths.auth_json)
            .ok()
            .flatten()
            .and_then(|file| render::idp_config(&file, n))
    });
    let (Some(name), Some(idp)) = (name, idp) else {
        return finish(
            opts.json,
            Err::<(), _>(AuthctlError::Invalid(
                "no identity provider configured: run `metis-authctl idp set` first".into(),
            )),
            |_| String::new(),
        );
    };
    let json = opts.json;
    let mut on_code = |code: &DeviceCode| {
        let mut text = format!(
            "Sign in with {}\n  1. Open  {}\n  2. Enter the code  {}\n",
            code.idp_label, code.url, code.code
        );
        if !json
            && std::io::stderr().is_terminal()
            && let Ok(qr) = metis_oidc::qr::render(code.open_url())
        {
            text.push_str("Or scan this QR code:\n");
            text.push_str(&qr);
            text.push('\n');
        }
        text.push_str("Waiting for approval (Ctrl+C to cancel)...");
        eprintln!("{text}");
    };
    let http = metis_oidc::http::UreqClient::new(metis_oidc::http::DEFAULT_TIMEOUT);
    // Ctrl+C ends the process; nothing is written, so there is nothing to undo.
    let cancelled = || false;
    let sleep = |d: Duration| std::thread::sleep(d);
    let account_uid = |u: &str| metis_authctl::accounts::account_uid(u);
    let now = metis_oidc::now_unix;
    let links_table = (metis_authctl::euid() == 0)
        .then(|| pam_metis::links::load(&paths.links, 0).ok())
        .flatten();
    let mut env = ProbeEnv {
        http: &http,
        on_code: &mut on_code,
        cancelled: &cancelled,
        sleep: &sleep,
        account_uid: &account_uid,
        now: &now,
    };
    let result = probe::run(
        &mut env,
        &name,
        &idp,
        status.require_mfa,
        links_table.as_ref(),
    )
    .map_err(|e| AuthctlError::Config(e.to_string()));
    finish(json, result, |r| {
        let mut out = format!(
            "Signed in as {} (sub {})\n  email:   {}\n  groups:  {}\n  MFA:     {}\n",
            r.display_name,
            r.sub,
            r.email.as_deref().unwrap_or("-"),
            if r.groups.is_empty() {
                "-".into()
            } else {
                r.groups.join(", ")
            },
            if r.mfa { "yes" } else { "no" },
        );
        if let Some(reason) = &r.not_authorized {
            out.push_str(&format!("  groups:  NOT ALLOWED ({reason})\n"));
        }
        match (&r.mapped_user, &r.mapping_error) {
            (Some(user), _) => out.push_str(&format!(
                "  account: {user}{}\n",
                if r.account_exists {
                    ""
                } else {
                    " (does not exist)"
                }
            )),
            (None, Some(e)) => out.push_str(&format!("  account: not mapped ({e})\n")),
            _ => {}
        }
        if !r.links_checked {
            out.push_str("  (account links not checked: run with sudo to include them)\n");
        }
        out.push_str(if r.would_sign_in() {
            "Result: this person can sign in on the login screen."
        } else {
            "Result: this person could NOT sign in."
        });
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(args: &[&str]) -> Opts {
        parse(args.iter().map(|s| s.to_string())).unwrap()
    }

    #[test]
    fn parses_flags_and_positionals() {
        let o = opts(&[
            "local-idp",
            "--idp",
            "okta",
            "--dry-run",
            "--greetd",
            "--json",
        ]);
        assert_eq!(o.positional, ["local-idp"]);
        assert_eq!(o.idp.as_deref(), Some("okta"));
        assert!(o.dry_run && o.greetd && o.json);
        let o = opts(&[
            "set",
            "okta",
            "--domain",
            "a.com",
            "--domain",
            "b.com",
            "--no-require-mfa",
        ]);
        assert_eq!(o.domains, ["a.com", "b.com"]);
        assert_eq!(o.require_mfa, Some(false));
        assert!(parse(["--idp".to_string()].into_iter()).is_err());
        assert!(parse(["--bogus".to_string()].into_iter()).is_err());
    }

    #[test]
    fn set_mode_requests() {
        let dir = std::env::temp_dir().join(format!("metis-authctl-cli-{}", std::process::id()));
        let paths = Paths::under(&dir, metis_authctl::euid());
        let change = mode_change(&paths, &opts(&["local"])).unwrap();
        assert_eq!(change.mode, AuthMode::Local);
        let change = mode_change(&paths, &opts(&["idp", "--idp", "okta", "--greetd"])).unwrap();
        assert_eq!(change.mode, AuthMode::Idp("okta".into()));
        assert!(change.greetd_service);
        assert!(
            mode_change(&paths, &opts(&["local-idp"])).is_err(),
            "no IdP yet"
        );
        assert!(mode_change(&paths, &opts(&["sometimes"])).is_err());
    }

    #[test]
    fn idp_set_request() {
        let dir = std::env::temp_dir().join(format!("metis-authctl-cli2-{}", std::process::id()));
        let paths = Paths::under(&dir, metis_authctl::euid());
        let change = idp_change(
            &paths,
            &opts(&[
                "set",
                "okta",
                "--issuer",
                "https://acme.okta.com",
                "--client-id",
                "0oa1",
                "--group",
                "metis-users",
            ]),
        )
        .unwrap();
        assert_eq!(change.mode, AuthMode::Local, "keeps the mode");
        assert_eq!(change.idp_name.as_deref(), Some("okta"));
        let idp = change.idp.unwrap();
        assert_eq!(idp.label.as_deref(), Some("Okta"));
        assert_eq!(idp.allowed_groups, ["metis-users"]);
    }
}
