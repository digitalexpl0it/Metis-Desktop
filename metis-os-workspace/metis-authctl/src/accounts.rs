//! Local account lookups through NSS (`getent passwd`), so LDAP / SSSD /
//! systemd-homed users count like `/etc/passwd` ones.

use std::process::{Command, Stdio};

use metis_oidc::mapping::is_valid_username;

/// Login name of a local account, if it exists.
pub fn account_name(uid: u32) -> Option<String> {
    let getent = metis_config::system_bin::find_system_binary("getent")?;
    let output = Command::new(getent)
        .args(["passwd", "--", &uid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_name(&String::from_utf8_lossy(&output.stdout), uid)
}

fn parse_name(line: &str, uid: u32) -> Option<String> {
    let mut fields = line.trim_end().split(':');
    let name = fields.next()?.to_string();
    if !is_valid_username(&name) {
        return None;
    }
    let found: u32 = fields.nth(1)?.parse().ok()?;
    (found == uid).then_some(name)
}

/// UID of a local account, if it exists.
pub fn account_uid(user: &str) -> Option<u32> {
    if !is_valid_username(user) {
        return None;
    }
    let getent = metis_config::system_bin::find_system_binary("getent")?;
    let output = Command::new(getent)
        .args(["passwd", "--", user])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_uid(&String::from_utf8_lossy(&output.stdout), user)
}

fn parse_uid(line: &str, user: &str) -> Option<u32> {
    let mut fields = line.trim_end().split(':');
    if fields.next()? != user {
        return None;
    }
    fields.nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_passwd_lines() {
        assert_eq!(
            parse_uid("drose:x:1000:1000:D:/home/drose:/bin/bash\n", "drose"),
            Some(1000)
        );
        assert_eq!(parse_uid("other:x:1:1::/:/bin/sh", "drose"), None);
        assert_eq!(parse_uid("drose:x:nope", "drose"), None);
        assert_eq!(account_uid("../etc"), None);
        assert_eq!(
            parse_name("drose:x:1000:1000:D:/home/drose:/bin/bash\n", 1000).as_deref(),
            Some("drose")
        );
        assert_eq!(
            parse_name("drose:x:1000:1000:D:/home/drose:/bin/bash\n", 1),
            None
        );
        assert_eq!(
            parse_name("root:x:0:0:root:/root:/bin/bash\n", 0).as_deref(),
            Some("root")
        );
    }
}
