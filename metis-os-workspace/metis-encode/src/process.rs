//! Compositor side of the isolated encode worker.
//!
//! All FFmpeg / libva / CUDA code runs in `metis-encode-probe worker`. A driver
//! segfault, abort, or hang there costs one encoder restart — never the
//! compositor (release builds use `panic = "abort"`, so in-process isolation
//! is impossible for C crashes).

use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use metis_protocol::shm_ring::{RingReader, RingRef, create_ring, ring_size_for, seal_ring};

use crate::HwEncoder;
use crate::detect::EncodeAttempt;
use crate::ipc::{self, FrameMeta, Message, RecvError, RecvLimits, Reply, Request};
use crate::probe::probe_binary_path;
use crate::types::{
    EncodeError, EncodeInput, EncodeResult, EncodedPacket, EncoderConfig, EncoderInfo, PacketData,
};

/// Worst case for Init: per-codec probes (3 s each, up to 4) plus the real open.
const INIT_TIMEOUT: Duration = Duration::from_secs(20);
/// One frame round-trip. A healthy hardware encode is single-digit ms.
const FRAME_TIMEOUT: Duration = Duration::from_secs(2);
const SEND_TIMEOUT: Duration = Duration::from_secs(2);
const EXIT_GRACE: Duration = Duration::from_millis(300);

/// [`HwEncoder`] backed by a child process.
pub struct ProcessEncoder {
    sock: UnixStream,
    child: Option<Child>,
    info: EncoderInfo,
    pending: Vec<EncodedPacket>,
    keyframe_next: bool,
    healthy: bool,
    cancel: Option<Arc<AtomicBool>>,
    /// Shared-memory ring the worker writes packet data into (sealed).
    ring: Option<Arc<RingReader>>,
    /// Frame sent with [`HwEncoder::begin_frame`] whose reply is outstanding:
    /// send time and whether it asked for a keyframe.
    in_flight: Option<(Instant, bool)>,
    /// IPC hop of the last reply (worker send → parsed here), µs.
    last_ipc_us: Option<u64>,
    /// Upload path the worker reported for the latest frame.
    last_upload_path: Option<crate::UploadPath>,
}

static NEXT_RING_ID: AtomicU64 = AtomicU64::new(1);

/// `METIS_ENCODE_RING=0` keeps packet data inline on the socket (debug /
/// benchmark baseline).
fn ring_enabled() -> bool {
    std::env::var("METIS_ENCODE_RING").map_or(true, |v| v != "0")
}

fn create_worker_ring(cfg: &EncoderConfig) -> Option<OwnedFd> {
    if !ring_enabled() {
        return None;
    }
    let size = ring_size_for(cfg.bitrate_kbps, cfg.width, cfg.height);
    match create_ring(size) {
        Ok(fd) => Some(fd),
        Err(err) => {
            tracing::warn!(%err, "metis-encode: ring unavailable — inline packets");
            None
        }
    }
}

fn set_send_timeout(sock: &UnixStream, timeout: Duration) {
    if let Err(err) = sock.set_write_timeout(Some(timeout)) {
        tracing::warn!(%err, "metis-encode: could not set worker send timeout");
    }
}

fn spawn_worker(child_end: &UnixStream) -> EncodeResult<Child> {
    let bin = probe_binary_path().ok_or_else(|| {
        EncodeError::Unavailable(
            "metis-encode-probe not found (install it next to metis-compositor)".into(),
        )
    })?;
    let child_fd: RawFd = child_end.as_raw_fd();
    let target = ipc::WORKER_SOCKET_FD;
    let mut cmd = Command::new(&bin);
    cmd.arg("worker")
        .arg(target.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    // SAFETY: only async-signal-safe calls (dup2, fcntl, close_range, prctl,
    // getppid) between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if child_fd == target {
                let flags = libc::fcntl(target, libc::F_GETFD);
                if flags < 0 || libc::fcntl(target, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            } else if libc::dup2(child_fd, target) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Mark every other fd (DRM master, libinput, Wayland clients…)
            // close-on-exec so the worker never inherits them. CLOEXEC rather
            // than close keeps std's exec-error pipe working. Failure on
            // pre-5.11 kernels only means fewer fds are scrubbed.
            const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
            let _ = libc::syscall(
                libc::SYS_close_range,
                (target + 1) as libc::c_uint,
                libc::c_uint::MAX,
                CLOSE_RANGE_CLOEXEC,
            );
            // Worker must never outlive the compositor.
            if libc::prctl(
                libc::PR_SET_PDEATHSIG,
                libc::SIGKILL as libc::c_ulong,
                0,
                0,
                0,
            ) < 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() == 1 {
                return Err(std::io::Error::other("parent exited before worker start"));
            }
            Ok(())
        });
    }
    cmd.spawn()
        .map_err(|err| EncodeError::Unavailable(format!("spawn {}: {err}", bin.display())))
}

fn recv_err_to_encode(err: RecvError, what: &str) -> EncodeError {
    match err {
        RecvError::Cancelled => EncodeError::Cancelled,
        other => EncodeError::Worker(format!("{what}: {other}")),
    }
}

impl ProcessEncoder {
    /// Spawn a worker and open an encoder in it. Blocks up to ~20 s (probe
    /// ladder); returns early with [`EncodeError::Cancelled`] when `cancel` is set.
    pub fn spawn(
        cfg: &EncoderConfig,
        render_node: &str,
        cancel: Option<Arc<AtomicBool>>,
    ) -> EncodeResult<Self> {
        Self::spawn_with_ladder(cfg, render_node, None, cancel)
    }

    /// [`Self::spawn`] walking `ladder` (e.g. [`crate::plan_encode`]'s scored
    /// ladder) instead of the worker's vendor ladder.
    pub fn spawn_with_ladder(
        cfg: &EncoderConfig,
        render_node: &str,
        ladder: Option<Vec<EncodeAttempt>>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> EncodeResult<Self> {
        let (parent_end, child_end) = UnixStream::pair()?;
        let child = spawn_worker(&child_end)?;
        drop(child_end);
        set_send_timeout(&parent_end, SEND_TIMEOUT);

        let ring_fd = create_worker_ring(cfg);
        let mut this = Self {
            sock: parent_end,
            child: Some(child),
            info: EncoderInfo {
                backend: cfg.backend,
                codec: cfg.codec,
                encoder_name: String::new(),
                width: cfg.width,
                height: cfg.height,
                device: String::new(),
            },
            pending: Vec::new(),
            keyframe_next: true,
            healthy: true,
            cancel,
            ring: None,
            in_flight: None,
            last_ipc_us: None,
            last_upload_path: None,
        };

        let init = Request::Init {
            cfg: cfg.clone(),
            render_node: render_node.to_string(),
            ring: ring_fd.is_some(),
            ladder,
        };
        let init_fds: Vec<RawFd> = ring_fd.iter().map(|fd| fd.as_raw_fd()).collect();
        this.send(&init, &init_fds)?;
        let limits = RecvLimits::within(INIT_TIMEOUT, this.cancel.clone());
        let reply: Message<Reply> = ipc::recv_message(&this.sock, &limits)
            .map_err(|e| this.fail(recv_err_to_encode(e, "init")))?;
        match reply.header {
            Reply::Ready { info, ring } => {
                if let (true, Some(fd)) = (ring, ring_fd) {
                    // The worker mapped it writable; seal before anyone else maps it.
                    let id = NEXT_RING_ID.fetch_add(1, Ordering::Relaxed);
                    let reader = seal_ring(fd.as_fd()).and_then(|()| RingReader::from_fd(fd, id));
                    match reader {
                        Ok(reader) => this.ring = Some(Arc::new(reader)),
                        Err(err) => {
                            return Err(
                                this.fail(EncodeError::Worker(format!("ring setup: {err}")))
                            );
                        }
                    }
                }
                tracing::info!(
                    backend = ?info.backend,
                    codec = ?info.codec,
                    encoder = %info.encoder_name,
                    width = info.width,
                    height = info.height,
                    ring_bytes = this.ring.as_ref().map(|r| r.capacity()),
                    "metis-encode: isolated encode worker ready"
                );
                this.info = info;
                Ok(this)
            }
            Reply::Error { message, .. } => Err(this.fail(EncodeError::Unavailable(message))),
            Reply::Packets { .. } => Err(this.fail(EncodeError::Worker(
                "unexpected packets before ready".into(),
            ))),
        }
    }

    fn fail(&mut self, err: EncodeError) -> EncodeError {
        self.healthy = false;
        self.kill_child();
        err
    }

    fn send(&mut self, req: &Request, fds: &[RawFd]) -> EncodeResult<()> {
        let bytes = ipc::encode_message(req, &[])?;
        ipc::send_message(self.sock.as_raw_fd(), &bytes, fds)
            .map_err(|e| self.fail(EncodeError::Worker(format!("send: {e}"))))
    }

    /// Turn a `Packets` reply into packets (ring refs or inline bytes).
    fn parse_reply(&mut self, reply: Message<Reply>) -> EncodeResult<Vec<EncodedPacket>> {
        match reply.header {
            Reply::Packets {
                packets,
                sent_mono_us,
                upload_path,
            } => {
                if upload_path.is_some() {
                    self.last_upload_path = upload_path;
                }
                if sent_mono_us != 0 {
                    self.last_ipc_us = Some(ipc::monotonic_us().saturating_sub(sent_mono_us));
                }
                let mut blob = reply.blob;
                let single_inline =
                    packets.len() == 1 && packets[0].ring.is_none() && !blob.is_empty();
                let mut out = Vec::with_capacity(packets.len());
                let mut offset = 0usize;
                for meta in packets {
                    let data = match meta.ring {
                        Some(slice) => {
                            let Some(reader) = self.ring.as_ref() else {
                                return Err(self.fail(EncodeError::Worker(
                                    "ring packet but no ring is mapped".into(),
                                )));
                            };
                            if slice.len != meta.len {
                                return Err(self.fail(EncodeError::Worker(
                                    "ring slice length mismatch".into(),
                                )));
                            }
                            PacketData::Ring(RingRef {
                                reader: Arc::clone(reader),
                                slice,
                            })
                        }
                        None => {
                            let end = offset
                                .checked_add(meta.len as usize)
                                .filter(|end| *end <= blob.len())
                                .ok_or_else(|| {
                                    self.fail(EncodeError::Worker(
                                        "packet blob out of range".into(),
                                    ))
                                })?;
                            let bytes = if single_inline && offset == 0 && end == blob.len() {
                                std::mem::take(&mut blob)
                            } else {
                                blob[offset..end].to_vec()
                            };
                            offset = end;
                            PacketData::Inline(bytes)
                        }
                    };
                    out.push(EncodedPacket {
                        seq: meta.seq,
                        codec: meta.codec,
                        is_keyframe: meta.is_keyframe,
                        data,
                        pts_us: meta.pts_us,
                        damage_full: meta.damage_full,
                        damage: meta.damage,
                    });
                }
                Ok(out)
            }
            Reply::Error { message, fatal } => {
                if fatal {
                    Err(self.fail(EncodeError::Worker(message)))
                } else {
                    Err(EncodeError::Ffmpeg(message))
                }
            }
            Reply::Ready { .. } => Err(self.fail(EncodeError::Worker("unexpected ready".into()))),
        }
    }

    fn recv_reply(&mut self, timeout: Duration, what: &str) -> EncodeResult<Vec<EncodedPacket>> {
        let limits = RecvLimits::within(timeout, self.cancel.clone());
        let reply: Message<Reply> = ipc::recv_message(&self.sock, &limits)
            .map_err(|e| self.fail(recv_err_to_encode(e, what)))?;
        self.parse_reply(reply)
    }

    fn round_trip(&mut self, req: &Request, fds: &[RawFd]) -> EncodeResult<Vec<EncodedPacket>> {
        if !self.healthy {
            return Err(EncodeError::Worker("worker is not running".into()));
        }
        self.send(req, fds)?;
        self.recv_reply(FRAME_TIMEOUT, "frame")
    }

    /// Collect the in-flight frame's reply; `wait` = block until it arrives
    /// (bounded by [`FRAME_TIMEOUT`] since it was sent).
    fn finish_in_flight(&mut self, wait: bool) -> EncodeResult<Option<Vec<EncodedPacket>>> {
        let Some((sent_at, keyframe)) = self.in_flight else {
            return Ok(Some(std::mem::take(&mut self.pending)));
        };
        let left = FRAME_TIMEOUT.saturating_sub(sent_at.elapsed());
        if !wait {
            if left.is_zero() {
                self.in_flight = None;
                self.keyframe_next |= keyframe;
                return Err(self.fail(EncodeError::Worker("frame: timed out".into())));
            }
            if self
                .cancel
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Relaxed))
            {
                self.in_flight = None;
                return Err(self.fail(EncodeError::Cancelled));
            }
            if !socket_readable(&self.sock) {
                return Ok(None);
            }
        }
        self.in_flight = None;
        match self.recv_reply(left.max(Duration::from_millis(1)), "frame") {
            Ok(mut packets) => {
                let mut out = std::mem::take(&mut self.pending);
                out.append(&mut packets);
                Ok(Some(out))
            }
            Err(err) => {
                // Retry the IDR on the next frame if this one never encoded.
                self.keyframe_next |= keyframe;
                Err(err)
            }
        }
    }

    fn kill_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl HwEncoder for ProcessEncoder {
    fn info(&self) -> &EncoderInfo {
        &self.info
    }

    fn submit(&mut self, frame: &EncodeInput<'_>) -> EncodeResult<()> {
        self.begin_frame(frame)?;
        if let Some(packets) = self.finish_in_flight(true)? {
            self.pending.extend(packets);
        }
        Ok(())
    }

    fn begin_frame(&mut self, frame: &EncodeInput<'_>) -> EncodeResult<()> {
        if !self.healthy {
            return Err(EncodeError::Worker("worker is not running".into()));
        }
        if self.in_flight.is_some() {
            return Err(EncodeError::InvalidInput(
                "previous frame still encoding".into(),
            ));
        }
        if frame.fds.is_empty() || frame.fds.len() > ipc::MAX_FDS {
            return Err(EncodeError::InvalidInput(format!(
                "unsupported plane count {}",
                frame.fds.len()
            )));
        }
        let keyframe = std::mem::take(&mut self.keyframe_next);
        let meta = FrameMeta {
            seq: frame.seq,
            width: frame.width,
            height: frame.height,
            stride: frame.stride,
            fourcc: frame.fourcc,
            modifier: frame.modifier,
            offsets: frame.offsets.to_vec(),
            strides: frame.strides.to_vec(),
            damage_full: frame.damage_full,
            damage: frame.damage.to_vec(),
            keyframe,
            planes: frame.fds.len() as u32,
        };
        let fds: Vec<RawFd> = frame.fds.iter().map(|f| f.as_raw_fd()).collect();
        if let Err(err) = self.send(&Request::Frame(meta), &fds) {
            self.keyframe_next |= keyframe;
            return Err(err);
        }
        self.in_flight = Some((Instant::now(), keyframe));
        Ok(())
    }

    fn completion_fd(&self) -> Option<BorrowedFd<'_>> {
        self.in_flight.map(|_| self.sock.as_fd())
    }

    fn try_finish(&mut self) -> EncodeResult<Option<Vec<EncodedPacket>>> {
        self.finish_in_flight(false)
    }

    fn drain(&mut self) -> EncodeResult<Vec<EncodedPacket>> {
        Ok(std::mem::take(&mut self.pending))
    }

    fn flush(&mut self) -> EncodeResult<Vec<EncodedPacket>> {
        let mut out = self.finish_in_flight(true)?.unwrap_or_default();
        if self.healthy {
            out.extend(self.round_trip(&Request::Flush, &[])?);
        }
        Ok(out)
    }

    fn request_keyframe(&mut self) {
        self.keyframe_next = true;
    }

    fn is_healthy(&self) -> bool {
        self.healthy
    }

    fn ipc_latency_us(&self) -> Option<u64> {
        self.last_ipc_us
    }

    fn upload_path(&self) -> Option<crate::UploadPath> {
        self.last_upload_path
    }
}

/// Non-blocking readability check (data, EOF, or error all count: the
/// following receive reports which).
fn socket_readable(sock: &UnixStream) -> bool {
    let mut pfd = libc::pollfd {
        fd: sock.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd, zero timeout.
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    rc > 0
}

impl Drop for ProcessEncoder {
    fn drop(&mut self) {
        // Closing the socket makes a healthy worker exit on its own.
        let _ = self.sock.shutdown(std::net::Shutdown::Both);
        let Some(mut child) = self.child.take() else {
            return;
        };
        let deadline = Instant::now() + EXIT_GRACE;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
            }
        }
    }
}

/// Open an encoder in an isolated worker process (the only path the compositor
/// should use).
pub fn open_isolated_encoder(
    cfg: &EncoderConfig,
    render_node: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> EncodeResult<Box<dyn HwEncoder>> {
    Ok(Box::new(ProcessEncoder::spawn(cfg, render_node, cancel)?))
}

/// [`open_isolated_encoder`] walking an explicit (scored) ladder.
pub fn open_isolated_encoder_ladder(
    cfg: &EncoderConfig,
    render_node: &str,
    ladder: Vec<EncodeAttempt>,
    cancel: Option<Arc<AtomicBool>>,
) -> EncodeResult<Box<dyn HwEncoder>> {
    Ok(Box::new(ProcessEncoder::spawn_with_ladder(
        cfg,
        render_node,
        Some(ladder),
        cancel,
    )?))
}
