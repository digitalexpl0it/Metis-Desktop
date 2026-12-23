//! Local accounts shown in the user list (read from `/etc/passwd`, no
//! AccountsService dependency).

const PASSWD_PATH: &str = "/etc/passwd";
const MIN_UID: u32 = 1000;
const MAX_UID: u32 = 60000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalUser {
    pub name: String,
    pub display_name: String,
    pub uid: u32,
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
            Some(LocalUser {
                name: name.to_string(),
                display_name: if gecos.is_empty() {
                    name.to_string()
                } else {
                    gecos.to_string()
                },
                uid,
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
        assert_eq!(users[1].display_name, "zoe");
    }
}
