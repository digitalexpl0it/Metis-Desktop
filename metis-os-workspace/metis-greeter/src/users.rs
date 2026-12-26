//! Local accounts shown in the user list (read from `/etc/passwd`, no
//! AccountsService dependency).

use std::path::{Path, PathBuf};

const PASSWD_PATH: &str = "/etc/passwd";
const MIN_UID: u32 = 1000;
const MAX_UID: u32 = 60000;
/// Login-screen photos larger than this are ignored so a bad file cannot stall
/// the greeter. Settings already caps uploads at 2 MiB.
const AVATAR_MAX_BYTES: u64 = 8 * 1024 * 1024;
const ACCOUNTS_SERVICE_ICONS: &str = "/var/lib/AccountsService/icons";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalUser {
    pub name: String,
    pub display_name: String,
    pub uid: u32,
    pub home: String,
}

fn is_login_shell(shell: &str) -> bool {
    let shell = shell.trim();
    !shell.is_empty() && !shell.ends_with("/nologin") && !shell.ends_with("/false")
}

/// Regular users (UID 1000–60000 with a login shell), sorted by display name.
pub fn parse_passwd(text: &str) -> Vec<LocalUser> {
    let mut users: Vec<LocalUser> = text
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            if fields.len() < 7 {
                return None;
            }
            let name = fields[0].trim();
            let uid: u32 = fields[2].parse().ok()?;
            if name.is_empty() || !(MIN_UID..=MAX_UID).contains(&uid) || !is_login_shell(fields[6])
            {
                return None;
            }
            let gecos = fields[4].split(',').next().unwrap_or("").trim();
            let home = fields[5].trim();
            Some(LocalUser {
                name: name.to_string(),
                display_name: if gecos.is_empty() {
                    name.to_string()
                } else {
                    gecos.to_string()
                },
                uid,
                home: home.to_string(),
            })
        })
        .collect();
    users.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
    });
    users.dedup_by(|a, b| a.name == b.name);
    users
}

pub fn load_local_users() -> Vec<LocalUser> {
    match std::fs::read_to_string(PASSWD_PATH) {
        Ok(text) => parse_passwd(&text),
        Err(err) => {
            tracing::warn!(%err, "cannot read {PASSWD_PATH}; user list empty");
            Vec::new()
        }
    }
}

/// Picture for the login card: `~/.face`, `~/.face.icon`, then the
/// AccountsService icon GDM uses.
///
/// The greeter user often cannot enter a home directory (`0750`), so an
/// unreadable `~/.face` falls through to `/var/lib/AccountsService/icons`.
pub fn avatar_path_for(username: &str, home: Option<&str>) -> Option<PathBuf> {
    let username = username.trim();
    if username.is_empty() {
        return None;
    }
    if let Some(home) = home.map(str::trim).filter(|home| !home.is_empty()) {
        for candidate in [
            Path::new(home).join(".face"),
            Path::new(home).join(".face.icon"),
        ] {
            if usable_avatar(&candidate) {
                return Some(candidate);
            }
        }
    }
    accounts_service_icon(username).filter(|path| usable_avatar(path))
}

fn accounts_service_icon(username: &str) -> Option<PathBuf> {
    if username.contains(['/', '\\', '\0']) {
        return None;
    }
    let path = Path::new(ACCOUNTS_SERVICE_ICONS).join(username);
    path.is_file().then_some(path)
}

fn usable_avatar(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > AVATAR_MAX_BYTES {
        return false;
    }
    std::fs::File::open(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "\
root:x:0:0:root:/root:/bin/bash
greeter:x:964:964::/var/lib/greetd:/usr/bin/nologin
# comment
zoe:x:1001:1001::/home/zoe:/usr/bin/zsh
drose:x:1000:1000:Derrick Rose,,,:/home/drose:/bin/bash
svc:x:1002:1002::/home/svc:/bin/false
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
broken:x:abc:1:::/bin/bash
short:x:1003
";

    #[test]
    fn keeps_regular_login_users_sorted() {
        let users = parse_passwd(PASSWD);
        let names: Vec<&str> = users.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, ["drose", "zoe"]);
        assert_eq!(users[0].display_name, "Derrick Rose");
        assert_eq!(users[0].uid, 1000);
        assert_eq!(users[0].home, "/home/drose");
        assert_eq!(users[1].display_name, "zoe");
        assert_eq!(users[1].home, "/home/zoe");
    }

    #[test]
    fn avatar_falls_back_to_accounts_service_when_home_is_missing() {
        let path = avatar_path_for("drose", None);
        if Path::new("/var/lib/AccountsService/icons/drose").is_file() {
            assert_eq!(
                path.as_deref(),
                Some(Path::new("/var/lib/AccountsService/icons/drose"))
            );
        } else {
            assert_eq!(path, None);
        }
        assert_eq!(avatar_path_for("", Some("/home/drose")), None);
        assert_eq!(avatar_path_for("../etc/passwd", None), None);
    }

    #[test]
    fn avatar_prefers_readable_home_face() {
        let dir = std::env::temp_dir().join(format!(
            "metis-greeter-avatar-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp home");
        let face = dir.join(".face");
        std::fs::write(&face, b"png").expect("write face");
        let found = avatar_path_for("nobody-metis-avatar", Some(dir.to_str().expect("utf8")));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found.as_deref(), Some(face.as_path()));
    }
}
