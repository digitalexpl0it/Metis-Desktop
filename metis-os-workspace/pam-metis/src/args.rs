//! Module arguments from the PAM stack line:
//! `auth sufficient pam_metis.so ui=metis config=/etc/metis/auth.json`.

use std::path::PathBuf;

pub const DEFAULT_CONFIG: &str = "/etc/metis/auth.json";
pub const DEFAULT_LINKS: &str = "/var/lib/metis/auth/users.json";
pub const DEFAULT_IDP: &str = "okta";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleArgs {
    /// `ui=metis`: send `METIS-AUTH/1` rich prompts (the Metis greeter).
    /// Without it the module speaks plain PAM text (TTY, SSH).
    pub ui_metis: bool,
    pub config: PathBuf,
    pub links: PathBuf,
    /// Which `idps.<name>` entry to use.
    pub idp: String,
    pub debug: bool,
}

impl Default for ModuleArgs {
    fn default() -> Self {
        Self {
            ui_metis: false,
            config: PathBuf::from(DEFAULT_CONFIG),
            links: PathBuf::from(DEFAULT_LINKS),
            idp: DEFAULT_IDP.to_string(),
            debug: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArgError {
    #[error("{0}")]
    Invalid(String),
}

impl ModuleArgs {
    /// Parse the module arguments.
    ///
    /// Unknown arguments are returned (for the log) rather than ignored
    /// silently; a recognised argument with a bad value is an error, so a
    /// typo in the stack file never weakens the configuration.
    pub fn parse<I, S>(args: I) -> Result<(Self, Vec<String>), ArgError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut out = Self::default();
        let mut unknown = Vec::new();
        for arg in args {
            let arg = arg.as_ref();
            match arg.split_once('=') {
                None if arg == "debug" => out.debug = true,
                Some(("ui", "metis")) => out.ui_metis = true,
                Some(("ui", "text")) => out.ui_metis = false,
                Some(("ui", other)) => {
                    return Err(ArgError::Invalid(format!(
                        "ui={other}: expected ui=metis or ui=text"
                    )));
                }
                Some(("config", path)) => out.config = absolute(path, "config")?,
                Some(("links", path)) => out.links = absolute(path, "links")?,
                Some(("idp", name)) => {
                    if name.is_empty()
                        || name.len() > 64
                        || !name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                    {
                        return Err(ArgError::Invalid(format!("idp={name}: invalid IdP name")));
                    }
                    out.idp = name.to_string();
                }
                _ => unknown.push(arg.to_string()),
            }
        }
        Ok((out, unknown))
    }
}

/// Relative paths would resolve against the host application's working
/// directory, which the stack author never chose.
fn absolute(path: &str, arg: &str) -> Result<PathBuf, ArgError> {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(ArgError::Invalid(format!(
            "{arg}={}: path must be absolute",
            path.display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let (args, unknown) = ModuleArgs::parse(Vec::<&str>::new()).unwrap();
        assert_eq!(args, ModuleArgs::default());
        assert!(unknown.is_empty());
        assert!(!args.ui_metis);
    }

    #[test]
    fn parses_every_argument() {
        let (args, unknown) = ModuleArgs::parse([
            "ui=metis",
            "config=/tmp/a.json",
            "links=/tmp/u.json",
            "idp=okta-prod",
            "debug",
            "nullok",
        ])
        .unwrap();
        assert!(args.ui_metis && args.debug);
        assert_eq!(args.config, PathBuf::from("/tmp/a.json"));
        assert_eq!(args.links, PathBuf::from("/tmp/u.json"));
        assert_eq!(args.idp, "okta-prod");
        assert_eq!(unknown, vec!["nullok"]);
    }

    #[test]
    fn bad_values_are_errors() {
        for bad in [
            "ui=fancy",
            "config=relative.json",
            "links=../u.json",
            "idp=",
            "idp=../x",
        ] {
            assert!(ModuleArgs::parse([bad]).is_err(), "{bad}");
        }
    }
}
