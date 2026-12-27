//! Metis greeter — GTK4 login screen launched by greetd.
//!
//! Runs as the unprivileged `greeter` user inside a kiosk compositor
//! (`cage -s -- metis-greeter`). It only draws the UI and relays PAM prompts;
//! greetd does authentication and session start. `--demo` runs without greetd
//! for UI work on a normal desktop (password `demo`).
//!
//! Design: `docs/decisions/enterprise-login.md`.

mod auth;
mod backend;
mod config;
mod sessions;
mod status;
mod theme;
mod ui;
mod users;
mod webview;

use std::process::ExitCode;

use crate::config::GreeterConfig;

const DEFAULT_SESSION: &str = "metis-session";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub demo: bool,
    pub session_cmd: Vec<String>,
    /// `--session` pinned the command, so the session picker stays hidden.
    pub session_locked: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Cli {
    Run(Options),
    Help,
}

const USAGE: &str = "\
Usage: metis-greeter [--demo] [--session <command>]

  --demo               Run without greetd (password: demo); exits on success.
  --session <command>  Session to start after login (default: the session
                       chosen on the login screen, metis-session, or
                       default_session in /etc/metis/greeter.json).
  -h, --help           Show this help.";

fn parse_args(
    args: impl IntoIterator<Item = String>,
    config: &GreeterConfig,
) -> Result<Cli, String> {
    let mut demo = false;
    let mut session: Option<String> = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => demo = true,
            "--session" => {
                session = Some(args.next().ok_or("--session needs a command")?);
            }
            "-h" | "--help" => return Ok(Cli::Help),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let session_locked = session.is_some();
    let session = session
        .or_else(|| config.default_session.clone())
        .unwrap_or_else(|| DEFAULT_SESSION.to_string());
    let session_cmd: Vec<String> = session.split_whitespace().map(str::to_string).collect();
    if session_cmd.is_empty() {
        return Err("session command is empty".into());
    }
    Ok(Cli::Run(Options {
        demo,
        session_cmd,
        session_locked,
    }))
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "metis_greeter=info,warn".into()),
        )
        .init();

    let config = config::load();
    let options = match parse_args(std::env::args().skip(1), &config) {
        Ok(Cli::Run(options)) => options,
        Ok(Cli::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("metis-greeter: {err}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    metis_i18n::init();
    if let Err(err) = gtk::init() {
        eprintln!("metis-greeter: gtk init failed: {err}");
        return ExitCode::from(1);
    }
    theme::pin_login_cursor();
    theme::install(config.theme);
    tracing::info!(demo = options.demo, session = ?options.session_cmd, "metis-greeter starting");

    // A plain main loop instead of `gtk::Application`: the greeter user has no
    // session D-Bus, and GApplication registration would fail without one.
    let main_loop = glib::MainLoop::new(None, false);
    if let Err(err) = ui::run(&options, &config, main_loop.clone()) {
        eprintln!("metis-greeter: {err}");
        return ExitCode::from(1);
    }
    main_loop.run();
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn defaults_to_metis_session() {
        let cli = parse_args(args(&[]), &GreeterConfig::default()).unwrap();
        assert_eq!(
            cli,
            Cli::Run(Options {
                demo: false,
                session_cmd: vec!["metis-session".into()],
                session_locked: false,
            })
        );
    }

    #[test]
    fn session_flag_overrides_config() {
        let config = GreeterConfig {
            default_session: Some("sway".into()),
            ..GreeterConfig::default()
        };
        let cli = parse_args(args(&["--demo", "--session", "foo --bar"]), &config).unwrap();
        assert_eq!(
            cli,
            Cli::Run(Options {
                demo: true,
                session_cmd: vec!["foo".into(), "--bar".into()],
                session_locked: true,
            })
        );
        let cli = parse_args(args(&[]), &config).unwrap();
        assert!(matches!(
            cli,
            Cli::Run(o) if o.session_cmd == vec!["sway".to_string()] && !o.session_locked
        ));
    }

    #[test]
    fn rejects_bad_args() {
        assert!(parse_args(args(&["--session"]), &GreeterConfig::default()).is_err());
        assert!(parse_args(args(&["--session", "  "]), &GreeterConfig::default()).is_err());
        assert!(parse_args(args(&["--nope"]), &GreeterConfig::default()).is_err());
        assert_eq!(
            parse_args(args(&["--help"]), &GreeterConfig::default()).unwrap(),
            Cli::Help
        );
    }
}
