//! `metis-oidc-probe`: run a real device-flow sign-in against an IdP, verify
//! the ID token like `pam_metis` will, show the local-account mapping, and
//! optionally save redacted responses as test fixtures.

use std::cell::RefCell;
use std::io::{IsTerminal, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use metis_oidc::OidcError;
use metis_oidc::config::{DEFAULT_AUTH_CONFIG, IdpConfig, load_idp};
use metis_oidc::device::{DeviceFlow, PkceMode, PollOutcome};
use metis_oidc::discovery::{self, discovery_url};
use metis_oidc::http::{HttpClient, HttpResponse, UreqClient, https_host};
use metis_oidc::jwt::{JwksCache, VerifiedIdentity, VerifyPolicy, verify_id_token};
use metis_oidc::mapping::{LinkTable, MappedVia, map_identity, parse_links};
use metis_oidc::redact::{Scrubber, redacted_jwt_claims};
use serde_json::{Value, json};
use zeroize::Zeroizing;

const USAGE: &str = "\
metis-oidc-probe — test Metis sign-in against an OIDC identity provider

USAGE:
  metis-oidc-probe --issuer URL --client-id ID [options]
  metis-oidc-probe --config /etc/metis/auth.json [--idp okta] [options]

OPTIONS:
  --issuer URL            Issuer, e.g. https://acme.okta.com/oauth2/default
  --client-id ID          OAuth client ID (public client)
  --config PATH           Read idps.<name> from an auth.json file
  --idp NAME              Entry in the config file (default: okta)
  --scope SCOPE           Requested scope (repeatable; default: openid profile email)
  --pkce auto|always|never
                          auto (default) omits PKCE: RFC 8628 has none and
                          Okta burns the device code if a verifier is sent
  --require-mfa           Fail unless the token's amr contains \"mfa\"
  --allow-stale-session   Accept an IdP session older than this sign-in
  --expect-user NAME      Local account this sign-in is for (mismatch = failure)
  --links PATH            Links file (users.json: {\"user\":{\"idp\":..,\"sub\":..}})
  --claim-field NAME      Claim used for mapping (default: email)
  --claim-regex REGEX     Regex; capture group 1 becomes the local username
  --allowed-domain DOMAIN Allowed email domain (repeatable)
  --save-fixtures DIR     Save redacted IdP responses as test fixtures
  --no-qr                 Don't print a QR code
  --json                  Print a JSON summary on stdout
  -h, --help              Show this help

Tokens are never printed. Exit codes: 0 verified, 1 error,
2 denied/expired/cancelled, 3 token or account check failed.";

const EXIT_ERROR: u8 = 1;
const EXIT_NOT_APPROVED: u8 = 2;
const EXIT_REJECTED: u8 = 3;

#[derive(Debug, Default)]
struct Args {
    issuer: Option<String>,
    client_id: Option<String>,
    config: Option<PathBuf>,
    idp: Option<String>,
    scopes: Vec<String>,
    pkce: Option<PkceMode>,
    require_mfa: bool,
    allow_stale_session: bool,
    expect_user: Option<String>,
    links: Option<PathBuf>,
    claim_field: Option<String>,
    claim_regex: Option<String>,
    allowed_domains: Vec<String>,
    save_fixtures: Option<PathBuf>,
    no_qr: bool,
    json: bool,
    help: bool,
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut args = Args::default();
    while let Some(flag) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match flag.as_str() {
            "--issuer" => args.issuer = Some(value("--issuer")?),
            "--client-id" => args.client_id = Some(value("--client-id")?),
            "--config" => args.config = Some(PathBuf::from(value("--config")?)),
            "--idp" => args.idp = Some(value("--idp")?),
            "--scope" => args.scopes.push(value("--scope")?),
            "--pkce" => {
                args.pkce = Some(match value("--pkce")?.as_str() {
                    "auto" => PkceMode::Auto,
                    "always" => PkceMode::Always,
                    "never" => PkceMode::Never,
                    other => return Err(format!("unknown --pkce mode {other}")),
                })
            }
            "--require-mfa" => args.require_mfa = true,
            "--allow-stale-session" => args.allow_stale_session = true,
            "--expect-user" => args.expect_user = Some(value("--expect-user")?),
            "--links" => args.links = Some(PathBuf::from(value("--links")?)),
            "--claim-field" => args.claim_field = Some(value("--claim-field")?),
            "--claim-regex" => args.claim_regex = Some(value("--claim-regex")?),
            "--allowed-domain" => args.allowed_domains.push(value("--allowed-domain")?),
            "--save-fixtures" => {
                args.save_fixtures = Some(PathBuf::from(value("--save-fixtures")?))
            }
            "--no-qr" => args.no_qr = true,
            "--json" => args.json = true,
            "-h" | "--help" => args.help = true,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(args)
}

/// Merge the config file (if any) with command-line overrides.
fn resolve_config(args: &Args) -> Result<(String, IdpConfig), OidcError> {
    let name = args.idp.clone().unwrap_or_else(|| "okta".into());
    let mut idp = match &args.config {
        Some(path) => load_idp(path, &name)?,
        None if args.issuer.is_none() && Path::new(DEFAULT_AUTH_CONFIG).is_file() => {
            load_idp(Path::new(DEFAULT_AUTH_CONFIG), &name)?
        }
        None => IdpConfig::default(),
    };
    if let Some(issuer) = &args.issuer {
        idp.issuer = issuer.clone();
    }
    if let Some(client_id) = &args.client_id {
        idp.client_id = client_id.clone();
    }
    if !args.scopes.is_empty() {
        idp.scopes = args.scopes.clone();
    }
    if let Some(pkce) = args.pkce {
        idp.use_pkce = pkce;
    }
    if args.require_mfa {
        idp.require_mfa = true;
    }
    if args.allow_stale_session {
        idp.require_fresh_auth = false;
    }
    if let Some(field) = &args.claim_field {
        idp.claim_field = field.clone();
    }
    if let Some(regex) = &args.claim_regex {
        idp.claim_regex = Some(regex.clone());
    }
    if !args.allowed_domains.is_empty() {
        idp.allowed_domains = args.allowed_domains.clone();
    }
    idp.validate()?;
    Ok((name, idp))
}

struct Exchange {
    url: String,
    status: u16,
    body: Zeroizing<Vec<u8>>,
}

/// Wraps the real transport and keeps every exchange for `--save-fixtures`.
struct Recorder {
    inner: UreqClient,
    log: RefCell<Vec<Exchange>>,
}

impl Recorder {
    fn keep(&self, url: &str, response: &HttpResponse) {
        self.log.borrow_mut().push(Exchange {
            url: url.to_string(),
            status: response.status,
            body: Zeroizing::new(response.body.to_vec()),
        });
    }
}

impl HttpClient for Recorder {
    fn get(&self, url: &str) -> Result<HttpResponse, OidcError> {
        let response = self.inner.get(url)?;
        self.keep(url, &response);
        Ok(response)
    }

    fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<HttpResponse, OidcError> {
        let response = self.inner.post_form(url, form)?;
        self.keep(url, &response);
        Ok(response)
    }
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}\n\n{USAGE}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    if args.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match run(&args) {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

fn run(args: &Args) -> Result<u8, OidcError> {
    let (idp_name, idp) = resolve_config(args)?;
    let links = match &args.links {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|e| OidcError::Config(format!("{}: {e}", path.display())))?;
            parse_links(&text).map_err(|e| OidcError::Config(format!("{}: {e}", path.display())))?
        }
        None => LinkTable::new(),
    };
    let http = Recorder {
        inner: UreqClient::default(),
        log: RefCell::new(Vec::new()),
    };

    eprintln!("Issuer     {}", idp.issuer);
    let metadata = discovery::discover(&http, &idp.issuer, &idp.extra_endpoint_hosts)?;
    eprintln!(
        "Discovery  OK (device flow; PKCE S256 advertised for auth-code: {})",
        yes_no(metadata.supports_pkce_s256())
    );

    let mut flow = DeviceFlow::start(
        &http,
        &metadata,
        &idp.client_id,
        &idp.scopes,
        idp.use_pkce,
        Duration::from_secs(idp.max_poll_seconds),
    )?;
    let auth = flow.authorization().clone();
    eprintln!(
        "PKCE       {}",
        if flow.uses_pkce() {
            "sent (--pkce always)"
        } else {
            "not used (device grant)"
        }
    );
    eprintln!();
    eprintln!("Open       {}", auth.open_url());
    eprintln!("Code       {}", auth.user_code);
    if !args.no_qr {
        print_qr(auth.open_url());
    }
    eprintln!("Approve in a private browser window, signed in as the intended user.");

    let interactive = std::io::stderr().is_terminal();
    let outcome = {
        let mut left = Duration::from_secs(idp.max_poll_seconds.min(auth.expires_in));
        flow.poll(&mut |pause| {
            let mut slept = Duration::ZERO;
            while slept < pause {
                if interactive {
                    let secs = left.saturating_sub(slept).as_secs();
                    eprint!("\rWaiting    {}:{:02} left ", secs / 60, secs % 60);
                    let _ = std::io::stderr().flush();
                }
                let step = Duration::from_secs(1).min(pause - slept);
                std::thread::sleep(step);
                slept += step;
            }
            left = left.saturating_sub(pause);
            true
        })
    };
    if interactive {
        eprintln!();
    }
    let outcome = outcome?;

    let result = match outcome {
        PollOutcome::Approved(tokens) => {
            let mut policy = VerifyPolicy::new(&idp.issuer, &idp.client_id);
            policy.require_mfa = idp.require_mfa;
            policy.not_authenticated_before = idp.require_fresh_auth.then(|| flow.started_unix());
            let verified = verify_id_token(
                &http,
                &metadata,
                &mut JwksCache::default(),
                &policy,
                &tokens.id_token,
                now_unix(),
            );
            report(
                args,
                &idp_name,
                &idp,
                &links,
                verified,
                flow.started_unix(),
                flow.uses_pkce(),
            )
        }
        PollOutcome::Denied => not_approved(
            args,
            "denied",
            "The sign-in was denied at the identity provider.",
        ),
        PollOutcome::Expired => {
            not_approved(args, "expired", "The code expired before it was approved.")
        }
        PollOutcome::Cancelled => not_approved(args, "cancelled", "Cancelled."),
    };

    if let Some(dir) = &args.save_fixtures {
        let host = https_host(&idp.issuer)?;
        save_fixtures(
            dir,
            &http,
            &Scrubber::new(&host, &idp.client_id),
            &idp.issuer,
            &metadata,
        )?;
        eprintln!(
            "Fixtures   saved to {} (redacted; review before committing)",
            dir.display()
        );
    }
    Ok(result)
}

fn report(
    args: &Args,
    idp_name: &str,
    idp: &IdpConfig,
    links: &LinkTable,
    verified: Result<VerifiedIdentity, OidcError>,
    started_unix: u64,
    pkce: bool,
) -> u8 {
    let identity = match verified {
        Ok(identity) => identity,
        Err(err) => {
            eprintln!("REJECTED   {err}");
            if args.json {
                println!(
                    "{}",
                    json!({"result": "rejected", "error": err.to_string()})
                );
            }
            return EXIT_REJECTED;
        }
    };

    eprintln!(
        "Verified   signature {} (key {}), issuer, audience, expiry",
        identity.alg,
        identity.kid.as_deref().unwrap_or("-")
    );
    eprintln!("Subject    {}", identity.sub);
    eprintln!(
        "Account    {}{}",
        identity.display_name(),
        identity
            .name
            .as_deref()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default()
    );
    let mfa = identity.amr.iter().any(|m| m == "mfa");
    eprintln!(
        "MFA        {} (amr: {})",
        yes_no(mfa),
        identity.amr.join(", ")
    );
    if let Some(auth_time) = identity.auth_time {
        let delta = auth_time as i64 - started_unix as i64;
        let when = if delta >= 0 {
            format!("{delta}s after the code was requested")
        } else {
            format!("{}s before the code was requested", -delta)
        };
        eprintln!("Signed in  {when}");
    }

    let mapping = map_identity(
        &identity,
        idp_name,
        &idp.mapping_rules(),
        links,
        args.expect_user.as_deref(),
    );
    let (code, mapping_json) = match &mapping {
        Ok(mapped) => {
            let via = match mapped.via {
                MappedVia::Link => "linked account",
                MappedVia::ClaimRule => "claim rule",
            };
            eprintln!("Local user {} (via {via})", mapped.local_user);
            (0, json!(mapped))
        }
        Err(err) => {
            eprintln!("Local user not mapped: {err}");
            let code = if args.expect_user.is_some() {
                EXIT_REJECTED
            } else {
                0
            };
            (code, json!({"error": err.to_string()}))
        }
    };
    if code == 0 {
        eprintln!("RESULT     OK");
    } else {
        eprintln!("RESULT     REJECTED");
    }
    if args.json {
        println!(
            "{}",
            json!({
                "result": if code == 0 { "verified" } else { "rejected" },
                "pkce": pkce,
                "identity": identity,
                "mapping": mapping_json,
            })
        );
    }
    code
}

fn not_approved(args: &Args, result: &str, message: &str) -> u8 {
    eprintln!("RESULT     {message}");
    if args.json {
        println!("{}", json!({"result": result}));
    }
    EXIT_NOT_APPROVED
}

fn print_qr(url: &str) {
    use qrcode::render::unicode::Dense1x2;
    match qrcode::QrCode::new(url.as_bytes()) {
        Ok(code) => {
            let image = code
                .render::<Dense1x2>()
                .dark_color(Dense1x2::Light)
                .light_color(Dense1x2::Dark)
                .quiet_zone(true)
                .build();
            eprintln!("{image}");
        }
        Err(err) => eprintln!("(QR code unavailable: {err})"),
    }
}

/// One file per distinct response kind, redacted and scrubbed.
fn save_fixtures(
    dir: &Path,
    http: &Recorder,
    scrubber: &Scrubber,
    issuer: &str,
    metadata: &discovery::ProviderMetadata,
) -> Result<(), OidcError> {
    let io = |e: std::io::Error| OidcError::Config(format!("{}: {e}", dir.display()));
    std::fs::create_dir_all(dir).map_err(io)?;
    let mut written = std::collections::BTreeSet::new();
    for Exchange { url, status, body } in http.log.borrow().iter() {
        let Ok(value) = serde_json::from_slice::<Value>(body) else {
            continue;
        };
        let name = if *url == discovery_url(issuer) {
            "discovery".to_string()
        } else if *url == metadata.jwks_uri {
            "jwks".to_string()
        } else if Some(url.as_str()) == metadata.device_authorization_endpoint.as_deref() {
            format!("device-authorize-{status}")
        } else if *url == metadata.token_endpoint {
            match value.get("error").and_then(Value::as_str) {
                Some(error) => format!("token-{error}"),
                None => "token-success".to_string(),
            }
        } else {
            continue;
        };
        if !written.insert(name.clone()) {
            continue;
        }
        let mut out = json!({ "status": status, "body": scrubber.json(&value) });
        if name == "token-success"
            && let Some(id_token) = value.get("id_token").and_then(Value::as_str)
            && let Some(claims) = redacted_jwt_claims(id_token, scrubber)
        {
            out["id_token_claims"] = claims;
        }
        let text =
            serde_json::to_string_pretty(&out).map_err(|e| OidcError::Config(e.to_string()))?;
        std::fs::write(dir.join(format!("{name}.json")), text + "\n").map_err(io)?;
    }
    Ok(())
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn parses_flags_and_overrides() {
        let args = parse(&[
            "--issuer",
            "https://acme.okta.com/oauth2/default",
            "--client-id",
            "0oa1",
            "--require-mfa",
            "--expect-user",
            "drose",
            "--allowed-domain",
            "acme.com",
            "--pkce",
            "never",
        ])
        .unwrap();
        let (name, idp) = resolve_config(&args).unwrap();
        assert_eq!(name, "okta");
        assert!(idp.require_mfa);
        assert_eq!(idp.use_pkce, PkceMode::Never);
        assert_eq!(idp.allowed_domains, vec!["acme.com"]);
        assert_eq!(args.expect_user.as_deref(), Some("drose"));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["--issuer"]).is_err());
        assert!(parse(&["--pkce", "maybe"]).is_err());
        let args = parse(&["--issuer", "http://acme.okta.com", "--client-id", "x"]).unwrap();
        assert!(resolve_config(&args).is_err());
    }
}
