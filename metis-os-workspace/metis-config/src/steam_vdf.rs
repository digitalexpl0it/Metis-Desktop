//! Minimal reader/writer for Valve's text KeyValues (VDF) format, enough for
//! `libraryfolders.vdf`, `appmanifest_*.acf`, `loginusers.vdf` and
//! `localconfig.vdf`. Key order and duplicate keys are preserved; key lookups
//! are case-insensitive like Steam's own.

use thiserror::Error;

/// Deepest nesting accepted (Steam files stay well under this).
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VdfValue {
    Str(String),
    Obj(VdfObject),
}

/// An ordered list of key/value pairs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VdfObject(pub Vec<(String, VdfValue)>);

#[derive(Debug, Error, PartialEq, Eq)]
pub enum VdfError {
    #[error("unterminated string at byte {0}")]
    UnterminatedString(usize),
    #[error("unexpected '{found}' at byte {at}")]
    Unexpected { found: char, at: usize },
    #[error("missing value for key \"{0}\"")]
    MissingValue(String),
    #[error("unbalanced braces")]
    Unbalanced,
    #[error("nesting deeper than {MAX_DEPTH} levels")]
    TooDeep,
}

impl VdfObject {
    pub fn get(&self, key: &str) -> Option<&VdfValue> {
        self.0
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut VdfValue> {
        self.0
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            VdfValue::Str(s) => Some(s),
            VdfValue::Obj(_) => None,
        }
    }

    pub fn get_obj(&self, key: &str) -> Option<&VdfObject> {
        match self.get(key)? {
            VdfValue::Obj(o) => Some(o),
            VdfValue::Str(_) => None,
        }
    }

    /// Follow a path of object keys.
    pub fn path(&self, keys: &[&str]) -> Option<&VdfObject> {
        keys.iter().try_fold(self, |obj, key| obj.get_obj(key))
    }

    /// Follow (creating as needed) a path of object keys. A string found where
    /// an object is expected is replaced by an empty object, so this only
    /// returns `None` if that replacement somehow did not take.
    pub fn path_mut(&mut self, keys: &[&str]) -> Option<&mut VdfObject> {
        let Some((key, rest)) = keys.split_first() else {
            return Some(self);
        };
        let idx = match self.0.iter().position(|(k, _)| k.eq_ignore_ascii_case(key)) {
            Some(i) => i,
            None => {
                self.0
                    .push(((*key).to_string(), VdfValue::Obj(VdfObject::default())));
                self.0.len() - 1
            }
        };
        let slot = &mut self.0[idx].1;
        if matches!(slot, VdfValue::Str(_)) {
            *slot = VdfValue::Obj(VdfObject::default());
        }
        match slot {
            VdfValue::Obj(obj) => obj.path_mut(rest),
            VdfValue::Str(_) => None,
        }
    }

    /// Set (or add) a string value, keeping the key's original position.
    pub fn set_str(&mut self, key: &str, value: &str) {
        match self.get_mut(key) {
            Some(slot) => *slot = VdfValue::Str(value.to_string()),
            None => self
                .0
                .push((key.to_string(), VdfValue::Str(value.to_string()))),
        }
    }

    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|(k, _)| !k.eq_ignore_ascii_case(key));
        self.0.len() != before
    }
}

/// Parse a whole VDF document (one or more top-level pairs).
pub fn parse(text: &str) -> Result<VdfObject, VdfError> {
    let mut lexer = Lexer {
        src: text.as_bytes(),
        text,
        pos: 0,
    };
    let root = parse_object(&mut lexer, 0, false)?;
    Ok(root)
}

/// Serialize in Steam's layout (tabs, quoted keys and values).
pub fn to_string(root: &VdfObject) -> String {
    let mut out = String::new();
    write_object(&mut out, root, 0);
    out
}

fn write_object(out: &mut String, obj: &VdfObject, depth: usize) {
    for (key, value) in &obj.0 {
        indent(out, depth);
        push_quoted(out, key);
        match value {
            VdfValue::Str(s) => {
                out.push_str("\t\t");
                push_quoted(out, s);
                out.push('\n');
            }
            VdfValue::Obj(child) => {
                out.push('\n');
                indent(out, depth);
                out.push_str("{\n");
                write_object(out, child, depth + 1);
                indent(out, depth);
                out.push_str("}\n");
            }
        }
    }
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push('\t');
    }
}

fn push_quoted(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('"');
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Str(String),
    Open,
    Close,
}

struct Lexer<'a> {
    src: &'a [u8],
    text: &'a str,
    pos: usize,
}

impl Lexer<'_> {
    fn next(&mut self) -> Result<Option<(Token, usize)>, VdfError> {
        loop {
            while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.src[self.pos..].starts_with(b"//") {
                while self.pos < self.src.len() && self.src[self.pos] != b'\n' {
                    self.pos += 1;
                }
                continue;
            }
            // Platform conditionals (`[$WIN32]`) are ignored.
            if self.src.get(self.pos) == Some(&b'[') {
                while self.pos < self.src.len() && self.src[self.pos] != b']' {
                    self.pos += 1;
                }
                self.pos = (self.pos + 1).min(self.src.len());
                continue;
            }
            break;
        }
        let start = self.pos;
        let Some(&b) = self.src.get(self.pos) else {
            return Ok(None);
        };
        match b {
            b'{' => {
                self.pos += 1;
                Ok(Some((Token::Open, start)))
            }
            b'}' => {
                self.pos += 1;
                Ok(Some((Token::Close, start)))
            }
            b'"' => {
                self.pos += 1;
                let mut s = String::new();
                let mut seg = self.pos;
                loop {
                    match self.src.get(self.pos) {
                        None => return Err(VdfError::UnterminatedString(start)),
                        Some(b'"') => {
                            s.push_str(&self.text[seg..self.pos]);
                            self.pos += 1;
                            break;
                        }
                        Some(b'\\') => {
                            s.push_str(&self.text[seg..self.pos]);
                            let esc = self.src.get(self.pos + 1).copied();
                            match esc {
                                Some(b'n') => s.push('\n'),
                                Some(b't') => s.push('\t'),
                                Some(b'\\') => s.push('\\'),
                                Some(b'"') => s.push('"'),
                                // Unknown escape: keep it literally (Steam does).
                                Some(other) if other.is_ascii() => {
                                    s.push('\\');
                                    s.push(other as char);
                                }
                                _ => {
                                    s.push('\\');
                                    self.pos += 1;
                                    seg = self.pos;
                                    continue;
                                }
                            }
                            self.pos += 2;
                            seg = self.pos;
                        }
                        Some(_) => self.pos += 1,
                    }
                }
                Ok(Some((Token::Str(s), start)))
            }
            _ => {
                while self.pos < self.src.len() {
                    let c = self.src[self.pos];
                    if c.is_ascii_whitespace() || c == b'{' || c == b'}' || c == b'"' {
                        break;
                    }
                    self.pos += 1;
                }
                Ok(Some((
                    Token::Str(self.text[start..self.pos].to_string()),
                    start,
                )))
            }
        }
    }
}

fn parse_object(lexer: &mut Lexer<'_>, depth: usize, nested: bool) -> Result<VdfObject, VdfError> {
    if depth > MAX_DEPTH {
        return Err(VdfError::TooDeep);
    }
    let mut obj = VdfObject::default();
    loop {
        let Some((tok, at)) = lexer.next()? else {
            return if nested {
                Err(VdfError::Unbalanced)
            } else {
                Ok(obj)
            };
        };
        let key = match tok {
            Token::Str(k) => k,
            Token::Close if nested => return Ok(obj),
            Token::Close => return Err(VdfError::Unbalanced),
            Token::Open => return Err(VdfError::Unexpected { found: '{', at }),
        };
        match lexer.next()? {
            Some((Token::Str(v), _)) => obj.0.push((key, VdfValue::Str(v))),
            Some((Token::Open, _)) => {
                let child = parse_object(lexer, depth + 1, true)?;
                obj.0.push((key, VdfValue::Obj(child)));
            }
            Some((Token::Close, at)) => return Err(VdfError::Unexpected { found: '}', at }),
            None => return Err(VdfError::MissingValue(key)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
// comment
"UserLocalConfigStore"
{
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"apps"
				{
					"1091500"
					{
						"LaunchOptions"		"PROTON_LOG=1 %command% --launcher-skip"
						"LastPlayed"		"1795320466"
					}
					"440"
					{
						"LaunchOptions"		"echo \"quoted\" \\path"
					}
				}
			}
		}
	}
	"unquoted_key" value [$WIN32]
}
"#;

    #[test]
    fn parses_nested_and_escapes() {
        let root = parse(SAMPLE).expect("parse");
        let apps = root
            .path(&["UserLocalConfigStore", "software", "valve", "steam", "Apps"])
            .expect("apps");
        assert_eq!(
            apps.get_obj("1091500")
                .and_then(|a| a.get_str("LaunchOptions")),
            Some("PROTON_LOG=1 %command% --launcher-skip")
        );
        assert_eq!(
            apps.get_obj("440").and_then(|a| a.get_str("launchoptions")),
            Some(r#"echo "quoted" \path"#)
        );
        assert_eq!(
            root.get_obj("UserLocalConfigStore")
                .and_then(|o| o.get_str("unquoted_key")),
            Some("value")
        );
    }

    #[test]
    fn round_trips() {
        let root = parse(SAMPLE).expect("parse");
        let text = to_string(&root);
        assert_eq!(parse(&text).expect("reparse"), root);
        assert_eq!(to_string(&parse(&text).expect("reparse")), text);
    }

    #[test]
    fn path_mut_creates_and_set_str_keeps_position() {
        let mut root = parse(SAMPLE).expect("parse");
        let app = root
            .path_mut(&[
                "UserLocalConfigStore",
                "Software",
                "Valve",
                "Steam",
                "apps",
                "570",
            ])
            .expect("created");
        app.set_str("LaunchOptions", "x");
        let app = root
            .path_mut(&[
                "UserLocalConfigStore",
                "Software",
                "Valve",
                "Steam",
                "apps",
                "1091500",
            ])
            .expect("existing");
        app.set_str("launchoptions", "y");
        assert_eq!(
            app.0[0],
            ("LaunchOptions".into(), VdfValue::Str("y".into()))
        );
        assert!(app.remove("LaunchOptions"));
        let apps = root
            .path(&["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"])
            .expect("apps");
        assert_eq!(
            apps.get_obj("570").and_then(|a| a.get_str("LaunchOptions")),
            Some("x")
        );
    }

    #[test]
    fn rejects_malformed() {
        assert_eq!(parse("\"a\" { \"b\" \"c\""), Err(VdfError::Unbalanced));
        assert!(matches!(
            parse("\"a\" \"unterminated"),
            Err(VdfError::UnterminatedString(_))
        ));
        assert_eq!(parse("\"a\""), Err(VdfError::MissingValue("a".into())));
        assert_eq!(parse("}"), Err(VdfError::Unbalanced));
        let deep = "\"k\" {".repeat(MAX_DEPTH + 2);
        assert_eq!(parse(&deep), Err(VdfError::TooDeep));
    }
}
