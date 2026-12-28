//! Ownership of the compositor's Unix sockets under `$XDG_RUNTIME_DIR/metis`.
//!
//! Every Metis client finds the compositor at one fixed path per user, so only
//! one compositor may serve it. A second instance is refused before it touches
//! the display, and the owner re-creates its sockets if something unlinks them.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LOCK_NAME: &str = "compositor.lock";
const HEALTH_INTERVAL: Duration = Duration::from_secs(1);

/// Held for the lifetime of the compositor process.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    pub fn acquire() -> io::Result<Self> {
        let dir = metis_protocol::ensure_runtime_dir()?;
        Self::acquire_in(&dir)
    }

    fn acquire_in(dir: &Path) -> io::Result<Self> {
        let path = dir.join(LOCK_NAME);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let mut holder = String::new();
                let _ = (&file).take(32).read_to_string(&mut holder);
                let holder = holder.trim();
                let who = if holder.parse::<u32>().is_ok() {
                    format!(" (PID {holder})")
                } else {
                    String::new()
                };
                return Err(already_running(dir, &who));
            }
            Err(TryLockError::Error(err)) => return Err(err),
        }
        // A compositor from before this lock existed still answers on its socket.
        for name in ["compositor.sock", "compositor-events.sock"] {
            if socket_is_live(&dir.join(name)) {
                return Err(already_running(dir, ""));
            }
        }
        file.set_len(0)?;
        writeln!(file, "{}", std::process::id())?;
        Ok(Self { _file: file })
    }
}

fn already_running(dir: &Path, who: &str) -> io::Error {
    io::Error::new(
        ErrorKind::AddrInUse,
        format!(
            "another Metis compositor is already running for this user{who} in {}; \
             refusing to take over its IPC sockets",
            dir.display()
        ),
    )
}

/// True when a listener accepts connections at `path`.
pub fn socket_is_live(path: &Path) -> bool {
    match UnixStream::connect(path) {
        Ok(_) => true,
        // A full backlog still means somebody is listening.
        Err(err) => err.kind() == ErrorKind::WouldBlock,
    }
}

/// Bind a private, non-blocking listener, replacing only a stale socket.
pub fn bind_private(path: &Path) -> io::Result<UnixListener> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_socket() && socket_is_live(path) {
                return Err(io::Error::new(
                    ErrorKind::AddrInUse,
                    format!("{} is in use by another process", path.display()),
                ));
            }
            std::fs::remove_file(path)?;
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let listener = UnixListener::bind(path)?;
    metis_protocol::set_mode(path, 0o600)?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Identity of a socket this process bound.
#[derive(Debug, Clone)]
struct OwnedSocket {
    path: PathBuf,
    id: (u64, u64),
}

impl OwnedSocket {
    fn record(path: PathBuf) -> io::Result<Self> {
        let meta = std::fs::symlink_metadata(&path)?;
        Ok(Self {
            path,
            id: (meta.dev(), meta.ino()),
        })
    }

    fn still_ours(&self) -> bool {
        std::fs::symlink_metadata(&self.path).is_ok_and(|m| (m.dev(), m.ino()) == self.id)
    }

    /// Rebind when the path is gone or holds a dead socket. A live foreign
    /// listener is left alone.
    fn heal(&mut self) -> Option<UnixListener> {
        if self.still_ours() || socket_is_live(&self.path) {
            return None;
        }
        if let Some(parent) = self.path.parent()
            && !parent.is_dir()
        {
            std::fs::create_dir_all(parent).ok()?;
            let _ = metis_protocol::set_mode(parent, 0o700);
        }
        match bind_private(&self.path) {
            Ok(listener) => {
                let meta = std::fs::symlink_metadata(&self.path).ok()?;
                self.id = (meta.dev(), meta.ino());
                tracing::warn!(path = %self.path.display(), "IPC socket was removed; re-created it");
                Some(listener)
            }
            Err(err) => {
                tracing::debug!(%err, path = %self.path.display(), "IPC socket re-create failed");
                None
            }
        }
    }

    fn release(&self) {
        if self.still_ours() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Watches both compositor sockets.
#[derive(Debug)]
pub struct SocketGuard {
    command: OwnedSocket,
    events: OwnedSocket,
    next_check: Instant,
}

impl SocketGuard {
    pub fn new(command: PathBuf, events: PathBuf) -> io::Result<Self> {
        Ok(Self {
            command: OwnedSocket::record(command)?,
            events: OwnedSocket::record(events)?,
            next_check: Instant::now() + HEALTH_INTERVAL,
        })
    }

    /// Replacement listeners for any socket that had to be re-created.
    pub fn check(&mut self, now: Instant) -> (Option<UnixListener>, Option<UnixListener>) {
        if now < self.next_check {
            return (None, None);
        }
        self.next_check = now + HEALTH_INTERVAL;
        (self.command.heal(), self.events.heal())
    }
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        self.command.release();
        self.events.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("metis-ipc-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn second_instance_is_refused_until_first_exits() {
        let dir = TempDir::new("lock");
        let first = InstanceLock::acquire_in(&dir.0).unwrap();
        let err = InstanceLock::acquire_in(&dir.0).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AddrInUse);
        assert!(err.to_string().contains(&std::process::id().to_string()));
        drop(first);
        assert!(InstanceLock::acquire_in(&dir.0).is_ok());
    }

    #[test]
    fn live_legacy_socket_is_not_stolen() {
        let dir = TempDir::new("legacy");
        let path = dir.0.join("compositor.sock");
        let legacy = UnixListener::bind(&path).unwrap();
        assert!(InstanceLock::acquire_in(&dir.0).is_err());
        assert_eq!(
            bind_private(&path).unwrap_err().kind(),
            ErrorKind::AddrInUse
        );
        drop(legacy);
        assert!(InstanceLock::acquire_in(&dir.0).is_ok());
        assert!(bind_private(&path).is_ok());
    }

    #[test]
    fn removed_sockets_come_back_and_are_cleaned_up() {
        let dir = TempDir::new("heal");
        let cmd = dir.0.join("compositor.sock");
        let evt = dir.0.join("compositor-events.sock");
        let _a = bind_private(&cmd).unwrap();
        let _b = bind_private(&evt).unwrap();
        let mut guard = SocketGuard::new(cmd.clone(), evt.clone()).unwrap();

        std::fs::remove_file(&cmd).unwrap();
        let (a, b) = guard.check(Instant::now() + HEALTH_INTERVAL * 2);
        assert!(a.is_some());
        assert!(b.is_none());
        assert!(socket_is_live(&cmd));

        drop(guard);
        assert!(!cmd.exists());
        assert!(!evt.exists());
    }
}
