//! Caller authorization for the Mutter shims.
//!
//! `org.gnome.Mutter.ScreenCast` / `RemoteDesktop` hand out live screen streams,
//! clipboard contents and input injection with no user prompt (GNOME relies on
//! the bus policy for that). On Metis any session-bus client could reach them,
//! so sessions may only be created by `gnome-remote-desktop` running unsandboxed
//! in this session while the user has remote access enabled, and every later
//! call must come from the same bus connection that created the session.

use std::path::Path;

use zbus::fdo;
use zbus::message::Header;
use zbus::names::{BusName, OwnedUniqueName};

/// Executable names of gnome-remote-desktop's session daemon.
const GRD_BINARIES: &[&str] = &["gnome-remote-desktop-daemon", "gnome-remote-desktop"];

/// `true` when `exe` (a `/proc/<pid>/exe` target) is gnome-remote-desktop.
/// Tolerates the ` (deleted)` suffix the kernel adds after a package upgrade.
fn is_grd_exe(exe: &Path) -> bool {
    exe.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.trim_end_matches(" (deleted)"))
        .is_some_and(|n| GRD_BINARIES.contains(&n))
}

/// Same mount namespace as this process: a Flatpak / bubblewrap sandbox runs in
/// its own, so it cannot pass by naming its binary `gnome-remote-desktop-daemon`.
fn same_mount_namespace(pid: u32) -> bool {
    match (
        std::fs::read_link("/proc/self/ns/mnt"),
        std::fs::read_link(format!("/proc/{pid}/ns/mnt")),
    ) {
        (Ok(ours), Ok(theirs)) => ours == theirs,
        _ => false,
    }
}

/// `/proc/<pid>/exe` and `ns/mnt` are only readable for our own uid, so a
/// successful match also pins the caller to the session user.
fn is_trusted_grd_process(pid: u32) -> bool {
    same_mount_namespace(pid)
        && std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| is_grd_exe(&exe))
}

fn sender(header: &Header<'_>) -> fdo::Result<OwnedUniqueName> {
    header
        .sender()
        .map(|s| OwnedUniqueName::from(s.to_owned()))
        .ok_or_else(|| fdo::Error::AccessDenied("message has no sender".into()))
}

/// Authorize a new Mutter session; returns the caller's unique name to bind it to.
pub(crate) async fn authorize_session_owner(
    conn: &zbus::Connection,
    header: &Header<'_>,
) -> fdo::Result<OwnedUniqueName> {
    if !metis_config::load_remote_config().enabled {
        return Err(fdo::Error::AccessDenied(
            "Remote Desktop is disabled in Metis Settings".into(),
        ));
    }
    let owner = sender(header)?;
    let dbus = fdo::DBusProxy::new(conn)
        .await
        .map_err(|e| fdo::Error::Failed(format!("org.freedesktop.DBus proxy: {e}")))?;
    let pid = dbus
        .get_connection_unix_process_id(BusName::from(owner.as_ref()))
        .await?;
    if !is_trusted_grd_process(pid) {
        tracing::warn!(%owner, pid, "mutter shim: refusing non-GRD caller");
        return Err(fdo::Error::AccessDenied(
            "only gnome-remote-desktop may use the Mutter remote desktop shim".into(),
        ));
    }
    Ok(owner)
}

/// Reject calls on a session object from any connection other than its owner.
pub(crate) fn ensure_owner(owner: &OwnedUniqueName, header: &Header<'_>) -> fdo::Result<()> {
    if sender(header)? == *owner {
        Ok(())
    } else {
        Err(fdo::Error::AccessDenied(
            "session belongs to another client".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grd_exe_match() {
        assert!(is_grd_exe(Path::new(
            "/usr/libexec/gnome-remote-desktop-daemon"
        )));
        assert!(is_grd_exe(Path::new(
            "/usr/libexec/gnome-remote-desktop-daemon (deleted)"
        )));
        assert!(!is_grd_exe(Path::new("/usr/bin/python3")));
        assert!(!is_grd_exe(Path::new(
            "/tmp/gnome-remote-desktop-daemon-evil"
        )));
    }

    #[test]
    fn own_process_shares_mount_namespace_but_is_not_grd() {
        let pid = std::process::id();
        assert!(same_mount_namespace(pid));
        assert!(!is_trusted_grd_process(pid));
    }
}
