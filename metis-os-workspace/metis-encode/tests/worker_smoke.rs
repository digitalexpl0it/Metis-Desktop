//! Isolated encode worker smoke tests.
//!
//! The protocol / crash-isolation tests run everywhere (no GPU needed: the
//! worker fails Init or is aborted on purpose). Hardware tests are opt-in:
//! - VAAPI (Intel/AMD): `METIS_TEST_RENDER_NODE=/dev/dri/renderD12x`
//! - NVENC (NVIDIA): `METIS_TEST_NVENC=1` (optional `METIS_TEST_NVENC_NODE`)

use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use metis_encode::{
    EncodeError, EncodeInput, EncoderBackend, EncoderConfig, HwEncoder, PacketData, ProcessEncoder,
    RudpCodec,
};

const XRGB8888: u32 = 0x3432_5258;

/// Tests mutate process env inherited by workers — run them one at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

fn use_built_probe() {
    // SAFETY: tests in this binary only read this variable; set before any spawn.
    unsafe {
        std::env::set_var(
            "METIS_ENCODE_PROBE",
            env!("CARGO_BIN_EXE_metis-encode-probe"),
        )
    };
}

fn memfd_frame(width: u32, height: u32, stride: u32, frame: u32) -> OwnedFd {
    let name = c"metis-encode-test";
    // SAFETY: plain syscall; result checked.
    let raw = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    assert!(raw >= 0, "memfd_create failed");
    // SAFETY: fresh fd we own.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut buf = vec![0u8; (stride * height) as usize];
    for y in 0..height {
        for x in 0..width {
            let i = (y * stride + x * 4) as usize;
            buf[i] = ((x + frame) & 0xff) as u8;
            buf[i + 1] = (y & 0xff) as u8;
            buf[i + 2] = ((x ^ y) & 0xff) as u8;
        }
    }
    let file = std::fs::File::from(fd);
    std::io::Write::write_all(&mut &file, &buf).expect("write frame");
    OwnedFd::from(file)
}

fn submit(
    enc: &mut dyn HwEncoder,
    fd: &OwnedFd,
    seq: u64,
    w: u32,
    h: u32,
    stride: u32,
) -> Result<(), EncodeError> {
    let fds = [fd.as_fd()];
    let input = EncodeInput {
        seq,
        width: w,
        height: h,
        stride,
        fourcc: XRGB8888,
        modifier: 0,
        fds: &fds,
        offsets: &[0],
        strides: &[stride],
        damage_full: true,
        damage: &[],
    };
    enc.submit(&input)
}

fn cfg(w: u32, h: u32, backend: EncoderBackend) -> EncoderConfig {
    EncoderConfig {
        backend,
        codec: RudpCodec::H264,
        width: w,
        height: h,
        fps_hint: 30,
        bitrate_kbps: 4_000,
        gop_secs: 0,
    }
}

#[test]
fn bad_render_node_fails_cleanly() {
    let _g = serial();
    use_built_probe();
    let started = Instant::now();
    let res = ProcessEncoder::spawn(
        &cfg(64, 64, EncoderBackend::Vaapi),
        "/dev/dri/does-not-exist",
        None,
    );
    assert!(res.is_err());
    assert!(started.elapsed() < Duration::from_secs(25));
}

#[test]
fn cancel_aborts_init_quickly() {
    let _g = serial();
    use_built_probe();
    let cancel = Arc::new(AtomicBool::new(true));
    let started = Instant::now();
    let res = ProcessEncoder::spawn(
        &cfg(64, 64, EncoderBackend::Nvenc),
        "/dev/dri/renderD128",
        Some(cancel.clone()),
    );
    // Either the worker failed fast or we cancelled; must never hang.
    assert!(res.is_err() || cancel.load(Ordering::Relaxed));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancel took {:?}",
        started.elapsed()
    );
}

fn hw_node() -> Option<String> {
    std::env::var("METIS_TEST_RENDER_NODE").ok()
}

#[test]
fn hardware_encode_produces_keyframe() {
    let Some(node) = hw_node() else {
        eprintln!("skipped: set METIS_TEST_RENDER_NODE");
        return;
    };
    encode_roundtrip(EncoderBackend::Vaapi, RudpCodec::H264, &node);
}

/// Force mmap upload (`METIS_ENCODE_ZEROCOPY=0`) — must still produce an IDR.
#[test]
fn hardware_encode_mmap_zerocopy_off() {
    let Some(node) = hw_node() else {
        eprintln!("skipped: set METIS_TEST_RENDER_NODE");
        return;
    };
    let _g = serial();
    use_built_probe();
    // SAFETY: test-only env inherited by the worker child.
    unsafe { std::env::set_var("METIS_ENCODE_ZEROCOPY", "0") };
    let result = std::panic::catch_unwind(|| {
        encode_roundtrip_unlocked(EncoderBackend::Vaapi, RudpCodec::H264, &node);
    });
    unsafe { std::env::remove_var("METIS_ENCODE_ZEROCOPY") };
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

/// Prefer zero-copy VPP when the render node can open VAAPI (falls back to mmap).
#[test]
fn hardware_encode_zerocopy_try() {
    let Some(node) = hw_node() else {
        eprintln!("skipped: set METIS_TEST_RENDER_NODE");
        return;
    };
    let _g = serial();
    use_built_probe();
    unsafe { std::env::set_var("METIS_ENCODE_ZEROCOPY", "1") };
    let result = std::panic::catch_unwind(|| {
        encode_roundtrip_unlocked(EncoderBackend::Vaapi, RudpCodec::H264, &node);
    });
    unsafe { std::env::remove_var("METIS_ENCODE_ZEROCOPY") };
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

/// NVENC device: `METIS_TEST_NVENC_NODE`, else the first NVIDIA render node.
/// Opt in with `METIS_TEST_NVENC=1` (needs the proprietary driver + an FFmpeg
/// built with NVENC; run inside a desktop session that can see `/dev/nvidia*`).
fn nvenc_node() -> Option<String> {
    std::env::var_os("METIS_TEST_NVENC")?;
    if let Ok(node) = std::env::var("METIS_TEST_NVENC_NODE") {
        return Some(node);
    }
    Some(
        metis_encode::preferred_render_node("/dev/dri/renderD128", EncoderBackend::Nvenc)
            .to_string_lossy()
            .into_owned(),
    )
}

#[test]
fn nvenc_h264_encode_produces_keyframe() {
    let Some(node) = nvenc_node() else {
        eprintln!("skipped: set METIS_TEST_NVENC=1");
        return;
    };
    encode_roundtrip(EncoderBackend::Nvenc, RudpCodec::H264, &node);
}

#[test]
fn nvenc_hevc_encode_produces_keyframe() {
    let Some(node) = nvenc_node() else {
        eprintln!("skipped: set METIS_TEST_NVENC=1");
        return;
    };
    encode_roundtrip(EncoderBackend::Nvenc, RudpCodec::Hevc, &node);
}

/// Software AV1 needs no GPU; skipped when FFmpeg lacks libsvtav1 / libaom-av1.
#[test]
fn soft_av1_encode_produces_keyframe() {
    let Some(name) = metis_encode::soft_av1_encoder_name() else {
        eprintln!("skipped: no software AV1 encoder (libsvtav1 / libaom-av1) in FFmpeg");
        return;
    };
    eprintln!("soft AV1 encoder: {name}");
    encode_roundtrip(EncoderBackend::Soft, RudpCodec::Av1, "/dev/null");
}

/// Explicit `Soft` prefers interactive H.264 (`libx264`) when that is the
/// configured codec (default); Soft AV1 remains available when Av1 is preferred.
#[test]
fn soft_backend_prefers_h264_for_interactive() {
    if metis_encode::soft_h264_encoder_name().is_none() {
        eprintln!("skipped: no software H.264 encoder (libx264) in FFmpeg");
        return;
    }
    let _g = serial();
    use_built_probe();
    let config = cfg(320, 240, EncoderBackend::Soft); // codec = H264
    let enc = ProcessEncoder::spawn(&config, "/dev/null", None).expect("soft worker init");
    assert_eq!(enc.info().backend, EncoderBackend::Soft);
    assert_eq!(enc.info().codec, RudpCodec::H264);
}

/// J5 on real GPUs: probe → score → the worker opens the top-ranked rung.
/// `METIS_TEST_RENDER_NODE` is the desktop's render GPU.
#[test]
#[ignore = "probes real GPUs; METIS_TEST_RENDER_NODE=/dev/dri/renderD12x"]
fn scored_ladder_opens_top_ranked_gpu() {
    let Some(node) = hw_node() else {
        return;
    };
    let _g = serial();
    use_built_probe();
    let cache_dir = std::env::temp_dir().join(format!("metis-j5-{}", std::process::id()));
    // SAFETY: serial() holds every env mutation in this binary.
    unsafe { std::env::set_var("XDG_CACHE_HOME", &cache_dir) };
    let plan = metis_encode::plan_encode(
        EncoderBackend::Auto,
        RudpCodec::H264,
        &node,
        &metis_config::EncodeGpuPreference::Auto,
    );
    let best = plan.best().expect("probe found a hardware encoder").clone();
    eprintln!("plan: {best:?}\nladder: {:?}", plan.ladder);
    assert!(plan.scored);
    assert_eq!(plan.ladder[0].device.to_string_lossy(), best.node);
    let enc = ProcessEncoder::spawn_with_ladder(
        &cfg(640, 360, EncoderBackend::Auto),
        &node,
        Some(plan.ladder),
        None,
    )
    .expect("worker opens the scored ladder");
    assert_eq!(enc.info().device, best.node);
    assert!(metis_config::encode_gpu_cache_path().starts_with(&cache_dir));
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// The compositor's NV12 export (two planes, one dmabuf, padded layout)
/// crosses the worker boundary and encodes; the worker reports the path.
#[test]
fn soft_worker_encodes_nv12_export() {
    if metis_encode::soft_h264_encoder_name().is_none() {
        eprintln!("skipped: no software H.264 encoder (libx264) in FFmpeg");
        return;
    }
    let _g = serial();
    use_built_probe();
    let (w, h) = (322, 182);
    let layout = metis_encode::Nv12ExportLayout::new(w, h);
    let pitch = layout.buffer_width.div_ceil(64) * 64;
    // SAFETY: plain syscall; result checked.
    let raw = unsafe { libc::memfd_create(c"metis-nv12-test".as_ptr(), libc::MFD_CLOEXEC) };
    assert!(raw >= 0, "memfd_create failed");
    // SAFETY: fresh fd we own.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut buf = vec![128u8; (pitch * layout.buffer_height) as usize];
    buf[..(pitch * layout.uv_row()) as usize].fill(81);
    let file = std::fs::File::from(fd);
    std::io::Write::write_all(&mut &file, &buf).expect("write frame");
    let fd = OwnedFd::from(file);

    let mut enc = ProcessEncoder::spawn(&cfg(w, h, EncoderBackend::Soft), "/dev/null", None)
        .expect("soft worker init");
    let fds = [fd.as_fd(), fd.as_fd()];
    let uv = u32::try_from(layout.uv_offset(pitch)).expect("uv offset");
    let input = EncodeInput {
        seq: 1,
        width: w,
        height: h,
        stride: pitch,
        fourcc: metis_encode::DRM_FORMAT_NV12,
        modifier: 0,
        fds: &fds,
        offsets: &[0, uv],
        strides: &[pitch, pitch],
        damage_full: true,
        damage: &[],
    };
    enc.submit(&input).expect("submit NV12");
    let mut packets = enc.drain().expect("drain");
    packets.extend(enc.flush().expect("flush"));
    assert!(
        packets.first().is_some_and(|p| p.is_keyframe),
        "first packet must be IDR"
    );
    assert_eq!(enc.upload_path(), Some(metis_encode::UploadPath::Cpu));
}

/// Spawn a worker for exactly `backend`/`codec`, encode 10 frames (padded
/// stride, moving pattern), and require an IDR first with no silent fallback.
fn encode_roundtrip(backend: EncoderBackend, codec: RudpCodec, node: &str) {
    let _g = serial();
    use_built_probe();
    encode_roundtrip_unlocked(backend, codec, node);
}

/// Like [`encode_roundtrip`] but assumes the caller already holds [`serial`]
/// and set `METIS_ENCODE_PROBE` (for env-flagged zero-copy tests).
fn encode_roundtrip_unlocked(backend: EncoderBackend, codec: RudpCodec, node: &str) {
    let (w, h, stride) = (640, 360, 640 * 4 + 64);
    let mut config = cfg(w, h, backend);
    config.codec = codec;
    let started = Instant::now();
    let mut enc = match ProcessEncoder::spawn(&config, node, None) {
        Ok(enc) => enc,
        Err(err) => panic!(
            "{backend:?}/{codec:?} on {node}: worker init failed after {:?}: {err}",
            started.elapsed()
        ),
    };
    let info = enc.info().clone();
    eprintln!(
        "{backend:?}/{codec:?} on {node}: opened {} in {:?}",
        info.encoder_name,
        started.elapsed()
    );
    assert_eq!(info.backend, backend, "fell back to another backend");
    assert_eq!(info.codec, codec, "fell back to another codec");

    let mut packets = Vec::new();
    let encode_started = Instant::now();
    for seq in 0..10u64 {
        let fd = memfd_frame(w, h, stride, seq as u32);
        submit(&mut enc, &fd, seq, w, h, stride).expect("submit");
        packets.extend(enc.drain().expect("drain"));
    }
    packets.extend(enc.flush().expect("flush"));
    let bytes: usize = packets.iter().map(|p| p.data.len()).sum();
    eprintln!(
        "{backend:?}/{codec:?}: {} packets, {bytes} bytes, 10 frames in {:?}",
        packets.len(),
        encode_started.elapsed()
    );
    assert!(!packets.is_empty(), "no packets");
    assert!(packets[0].is_keyframe, "first packet must be IDR");
    assert!(packets.iter().all(|p| p.codec == codec));
    assert!(enc.is_healthy());
}

#[test]
fn worker_crash_is_contained() {
    let Some(node) = hw_node() else {
        eprintln!("skipped: set METIS_TEST_RENDER_NODE");
        return;
    };
    let _g = serial();
    use_built_probe();
    // SAFETY: test-only env, read by the child at startup.
    unsafe { std::env::set_var("METIS_ENCODE_WORKER_ABORT_AFTER", "2") };
    let (w, h, stride) = (320, 240, 320 * 4);
    let spawned = ProcessEncoder::spawn(&cfg(w, h, EncoderBackend::Vaapi), &node, None);
    unsafe { std::env::remove_var("METIS_ENCODE_WORKER_ABORT_AFTER") };
    let mut enc = spawned.expect("worker init");
    let fd = memfd_frame(w, h, stride, 0);
    submit(&mut enc, &fd, 0, w, h, stride).expect("frame 0");
    submit(&mut enc, &fd, 1, w, h, stride).expect("frame 1");
    let started = Instant::now();
    let err = submit(&mut enc, &fd, 2, w, h, stride).expect_err("worker aborted");
    assert!(matches!(err, EncodeError::Worker(_)), "got {err:?}");
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(!enc.is_healthy());
    // Further submits fail fast instead of blocking.
    assert!(submit(&mut enc, &fd, 3, w, h, stride).is_err());
}

/// Run `f` with env vars set for the spawned worker, then restore them.
/// Caller holds [`serial`].
fn with_env<R>(vars: &[(&str, &str)], f: impl FnOnce() -> R + std::panic::UnwindSafe) -> R {
    for (k, v) in vars {
        // SAFETY: tests in this binary are serialised by `serial()`.
        unsafe { std::env::set_var(k, v) };
    }
    let result = std::panic::catch_unwind(f);
    for (k, _) in vars {
        // SAFETY: see above.
        unsafe { std::env::remove_var(k) };
    }
    result.unwrap_or_else(|payload| std::panic::resume_unwind(payload))
}

/// Null-encoder worker (`METIS_ENCODE_WORKER_NULL_BYTES`): no GPU needed.
fn null_worker(payload: usize, ring: bool) -> ProcessEncoder {
    let bytes = payload.to_string();
    let ring = if ring { "1" } else { "0" };
    with_env(
        &[
            ("METIS_ENCODE_WORKER_NULL_BYTES", bytes.as_str()),
            ("METIS_ENCODE_RING", ring),
        ],
        || ProcessEncoder::spawn(&cfg(64, 64, EncoderBackend::Auto), "/dev/null", None),
    )
    .expect("null worker init")
}

fn encode_null(enc: &mut ProcessEncoder, seq: u64) -> Vec<metis_encode::EncodedPacket> {
    let fd = memfd_frame(4, 4, 16, 0);
    submit(enc, &fd, seq, 4, 4, 16).expect("submit");
    enc.drain().expect("drain")
}

#[test]
fn ring_carries_packets_intact() {
    let _g = serial();
    use_built_probe();
    let mut enc = null_worker(100_000, true);
    for seq in 0..20u64 {
        let packets = encode_null(&mut enc, seq);
        assert_eq!(packets.len(), 1);
        let p = packets.into_iter().next().expect("packet");
        assert!(
            matches!(p.data, PacketData::Ring(_)),
            "expected ring packet"
        );
        assert_eq!(p.data.into_vec().expect("read"), vec![seq as u8; 100_000]);
    }
}

#[test]
fn ring_off_and_oversized_packets_stay_inline() {
    let _g = serial();
    use_built_probe();
    let mut enc = null_worker(1_000, false);
    let p = encode_null(&mut enc, 3).remove(0);
    assert!(matches!(&p.data, PacketData::Inline(v) if *v == vec![3u8; 1_000]));

    // Larger than half the (4 MiB minimum) ring → inline fallback.
    let mut enc = null_worker(3 * 1024 * 1024, true);
    let p = encode_null(&mut enc, 9).remove(0);
    assert!(matches!(&p.data, PacketData::Inline(v) if v.len() == 3 * 1024 * 1024));
}

#[test]
fn begin_frame_completes_without_blocking() {
    let _g = serial();
    use_built_probe();
    let mut enc = null_worker(10_000, true);
    let fd = memfd_frame(4, 4, 16, 0);
    let fds = [fd.as_fd()];
    let input = EncodeInput {
        seq: 5,
        width: 4,
        height: 4,
        stride: 16,
        fourcc: XRGB8888,
        modifier: 0,
        fds: &fds,
        offsets: &[0],
        strides: &[16],
        damage_full: true,
        damage: &[],
    };
    enc.begin_frame(&input).expect("begin");
    assert!(enc.completion_fd().is_some());
    // A second frame while one is in flight is refused, not queued.
    assert!(matches!(
        enc.begin_frame(&input),
        Err(EncodeError::InvalidInput(_))
    ));
    let started = Instant::now();
    let packets = loop {
        if let Some(p) = enc.try_finish().expect("finish") {
            break p;
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "never completed"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(packets.len(), 1);
    assert!(packets[0].is_keyframe);
    assert!(enc.completion_fd().is_none());
    assert!(enc.is_healthy());
}

#[test]
fn null_worker_crash_is_contained() {
    let _g = serial();
    use_built_probe();
    let mut enc = with_env(&[("METIS_ENCODE_WORKER_ABORT_AFTER", "1")], || {
        null_worker(1_000, true)
    });
    encode_null(&mut enc, 0);
    let fd = memfd_frame(4, 4, 16, 0);
    let err = submit(&mut enc, &fd, 1, 4, 4, 16).expect_err("worker aborted");
    assert!(matches!(err, EncodeError::Worker(_)), "got {err:?}");
    assert!(!enc.is_healthy());
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// Per-frame cost of getting `payload` bytes back from an encoder and into an
/// owned buffer (what the network process needs): isolated worker with the
/// inline socket blob, isolated worker with the ring, and in-process.
///
/// `cargo test -p metis-encode --release --test worker_smoke -- --ignored bench_ --nocapture`
#[test]
#[ignore = "benchmark; run with --ignored --nocapture"]
fn bench_ipc_paths() {
    const FRAMES: usize = 600;
    let _g = serial();
    use_built_probe();
    let fd = memfd_frame(4, 4, 16, 0);
    for payload in [100_000usize, 1_000_000] {
        let mut report = Vec::new();
        for (label, ring) in [
            ("worker inline", Some(false)),
            ("worker ring", Some(true)),
            ("in-process", None),
        ] {
            let mut native = metis_encode::NullEncoder::with_payload(64, 64, payload);
            let mut worker = ring.map(|r| null_worker(payload, r));
            let mut times = Vec::with_capacity(FRAMES);
            for seq in 0..FRAMES as u64 {
                let t0 = Instant::now();
                let enc: &mut dyn HwEncoder = match worker.as_mut() {
                    Some(w) => w,
                    None => &mut native,
                };
                submit(enc, &fd, seq, 4, 4, 16).expect("submit");
                for p in enc.drain().expect("drain") {
                    let bytes = p.data.into_vec().expect("bytes");
                    assert_eq!(bytes.len(), payload);
                }
                times.push(t0.elapsed());
            }
            times.sort();
            report.push(format!(
                "{label:>14}: p50 {:>6.0}µs  p95 {:>6.0}µs",
                percentile(&times, 0.50).as_secs_f64() * 1e6,
                percentile(&times, 0.95).as_secs_f64() * 1e6,
            ));
        }
        eprintln!("payload {payload} bytes:\n  {}", report.join("\n  "));
    }
}
