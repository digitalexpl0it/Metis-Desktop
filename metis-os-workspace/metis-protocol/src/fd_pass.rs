//! `SCM_RIGHTS` file-descriptor passing over `AF_UNIX` stream sockets.
//!
//! Shared by the encode-worker link (`metis-encode`) and the compositor ↔
//! `metis-rudp-host` link. Fds are attached to the first byte of a message;
//! the kernel delivers them with the read that returns that byte.

use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

/// Upper bound on fds accepted in one `recvmsg` (control buffer size).
pub const MAX_FDS_PER_RECV: usize = 4;

/// Send all of `bytes`, attaching `fds` to the first byte. Blocking; bounded
/// by the socket's `SO_SNDTIMEO` when set. `MSG_NOSIGNAL` keeps a dead peer
/// from raising `SIGPIPE`.
pub fn send_with_fds(sock: RawFd, bytes: &[u8], fds: &[RawFd]) -> io::Result<()> {
    if fds.len() > MAX_FDS_PER_RECV {
        return Err(io::Error::other("too many fds"));
    }
    if !fds.is_empty() && bytes.is_empty() {
        return Err(io::Error::other("fds need at least one data byte"));
    }
    let mut sent = 0usize;
    if !fds.is_empty() {
        sent = sendmsg_with_fds(sock, bytes, fds)?;
    }
    while sent < bytes.len() {
        let rest = &bytes[sent..];
        // SAFETY: valid buffer slice; MSG_NOSIGNAL avoids SIGPIPE killing us.
        let n = unsafe {
            libc::send(
                sock,
                rest.as_ptr() as *const libc::c_void,
                rest.len(),
                libc::MSG_NOSIGNAL,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "socket closed"));
        }
        sent += n as usize;
    }
    Ok(())
}

fn sendmsg_with_fds(sock: RawFd, bytes: &[u8], fds: &[RawFd]) -> io::Result<usize> {
    let fd_bytes = std::mem::size_of_val(fds);
    // SAFETY: CMSG_SPACE is a pure size computation.
    let space = unsafe { libc::CMSG_SPACE(fd_bytes as u32) } as usize;
    let mut cmsg_buf = vec![0u8; space];
    let mut iov = libc::iovec {
        iov_base: bytes.as_ptr() as *mut libc::c_void,
        iov_len: bytes.len(),
    };
    // SAFETY: zeroed msghdr is a valid initial state.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = space as _;
    // SAFETY: msg_control points at `space` bytes, enough for one cmsg of fds.
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        if cmsg.is_null() {
            return Err(io::Error::other("CMSG_FIRSTHDR null"));
        }
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(fd_bytes as u32) as _;
        std::ptr::copy_nonoverlapping(fds.as_ptr() as *const u8, libc::CMSG_DATA(cmsg), fd_bytes);
    }
    loop {
        // SAFETY: msg fully initialised above.
        let n = unsafe { libc::sendmsg(sock, &msg, libc::MSG_NOSIGNAL) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "socket closed"));
        }
        return Ok(n as usize);
    }
}

/// One `recvmsg` into `buf`, taking ownership of any `SCM_RIGHTS` fds into
/// `fds`. Returns the byte count (`0` = peer closed). Truncated ancillary data
/// or more than `max_fds` collected fds is an `InvalidData` error (received
/// fds are still owned, so nothing leaks).
pub fn recv_with_fds(
    sock: RawFd,
    buf: &mut [u8],
    fds: &mut Vec<OwnedFd>,
    max_fds: usize,
) -> io::Result<usize> {
    let fd_bytes = MAX_FDS_PER_RECV * std::mem::size_of::<RawFd>();
    // SAFETY: size computation only.
    let space = unsafe { libc::CMSG_SPACE(fd_bytes as u32) } as usize;
    let mut cmsg_buf = vec![0u8; space];
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr() as *mut libc::c_void,
        iov_len: buf.len(),
    };
    // SAFETY: zeroed msghdr is a valid initial state.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = space as _;

    let n = loop {
        // SAFETY: msg initialised; MSG_CMSG_CLOEXEC keeps received fds out of exec'd children.
        let n = unsafe { libc::recvmsg(sock, &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        break n as usize;
    };

    // Take ownership of every received fd first so nothing leaks on error paths.
    // SAFETY: walking the control buffer the kernel just filled.
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(cmsg);
                let header = libc::CMSG_LEN(0) as usize;
                let payload = ((*cmsg).cmsg_len as usize).saturating_sub(header);
                let count = payload / std::mem::size_of::<RawFd>();
                for i in 0..count {
                    let mut raw: RawFd = -1;
                    std::ptr::copy_nonoverlapping(
                        data.add(i * std::mem::size_of::<RawFd>()),
                        &mut raw as *mut RawFd as *mut u8,
                        std::mem::size_of::<RawFd>(),
                    );
                    if raw >= 0 {
                        fds.push(OwnedFd::from_raw_fd(raw));
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    if msg.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ancillary data truncated (too many fds)",
        ));
    }
    if fds.len() > max_fds {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "too many fds"));
    }
    Ok(n)
}

/// [`io::Read`] over a Unix stream that queues received `SCM_RIGHTS` fds, so
/// framed readers (e.g. `read_host_ipc_frame`) work unchanged and the caller
/// pops fds for messages that carry them.
pub struct FdReader {
    sock: UnixStream,
    fds: VecDeque<OwnedFd>,
    max_queued: usize,
}

impl FdReader {
    /// `max_queued` bounds fds held but not yet claimed (a peer flooding fds
    /// is a protocol error, not a resource leak).
    pub fn new(sock: UnixStream, max_queued: usize) -> Self {
        Self {
            sock,
            fds: VecDeque::new(),
            max_queued,
        }
    }

    /// Next received fd, in arrival order.
    pub fn take_fd(&mut self) -> Option<OwnedFd> {
        self.fds.pop_front()
    }

    /// Fds received but not claimed by any message.
    pub fn pending_fds(&self) -> usize {
        self.fds.len()
    }
}

impl io::Read for FdReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut got = Vec::new();
        let n = recv_with_fds(self.sock.as_raw_fd(), buf, &mut got, MAX_FDS_PER_RECV)?;
        self.fds.extend(got);
        if self.fds.len() > self.max_queued {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many unclaimed fds",
            ));
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn fd_rides_first_byte_and_reader_queues_it() {
        let (a, b) = UnixStream::pair().expect("pair");
        let (x, _y) = UnixStream::pair().expect("pair");
        send_with_fds(a.as_raw_fd(), b"hello", &[x.as_raw_fd()]).expect("send");
        let mut r = FdReader::new(b, 2);
        let mut buf = [0u8; 5];
        r.read_exact(&mut buf).expect("read");
        assert_eq!(&buf, b"hello");
        assert!(r.take_fd().is_some());
        assert!(r.take_fd().is_none());
    }

    #[test]
    fn reader_rejects_fd_flood() {
        let (a, b) = UnixStream::pair().expect("pair");
        let (x, _y) = UnixStream::pair().expect("pair");
        let fd = x.as_raw_fd();
        send_with_fds(a.as_raw_fd(), b"a", &[fd, fd]).expect("send");
        let mut r = FdReader::new(b, 1);
        let mut buf = [0u8; 1];
        let err = r.read(&mut buf).expect_err("flood");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn refuses_fds_without_data() {
        let (a, _b) = UnixStream::pair().expect("pair");
        assert!(send_with_fds(a.as_raw_fd(), b"", &[a.as_raw_fd()]).is_err());
    }
}
