//! Subprocess probe + isolated encode worker for VAAPI/NVENC/software AV1.
//!
//! libva / CUDA / FFmpeg can abort or segfault the calling process (missing
//! encode entrypoints, driver bugs). The compositor never runs that code
//! in-process: it probes with this binary, then encodes through `worker` mode.
//!
//! Usage:
//! - `metis-encode-probe <backend> <codec> <width> <height> <render_node>`
//!   Exit 0 = open OK, 1 = unavailable / error, 2 = bad arguments.
//! - `metis-encode-probe worker <fd>` — serve encode requests on socket `fd`
//!   (spawned by `metis_encode::open_isolated_encoder`).
//! - `metis-encode-probe vpp <render_node>` — exit 0 when the VAAPI video
//!   processor (`scale_vaapi`) works there.
//! - `metis-encode-probe gpus [render_node] [--force]` — refresh
//!   `$XDG_CACHE_HOME/metis/encode-gpus.json` (probing only GPUs whose
//!   driver / FFmpeg changed, or all with `--force`) and print it as JSON.
//!   Settings runs this for "Probe GPUs".

use metis_encode::{
    EncodeError, EncoderBackend, EncoderConfig, FfmpegHwEncoder, FfmpegSoftEncoder, RudpCodec,
};

/// Exit without running C `atexit` handlers. NVIDIA's `libnvcuvid` registers
/// one that joins an internal thread and deadlocks when a CUDA context was
/// ever created (the probe then "times out" even though NVENC opened fine).
/// Rust state is already dropped by the caller; stdout is unused.
fn hard_exit(code: i32) -> ! {
    use std::io::Write;
    let _ = std::io::stderr().flush();
    // SAFETY: `_exit` is always safe to call; it never returns.
    unsafe { libc::_exit(code) }
}

fn usage_exit(msg: &str) -> ! {
    eprintln!("metis-encode-probe: {msg}");
    eprintln!(
        "usage: metis-encode-probe <vaapi|nvenc|soft> <h264|hevc|av1> <width> <height> <render_node>\n       \
         metis-encode-probe worker <fd>\n       \
         metis-encode-probe vpp <render_node>\n       \
         metis-encode-probe gpus [render_node] [--force]"
    );
    std::process::exit(2);
}

fn init_worker_logging() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("worker") {
        let fd = args
            .get(1)
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or_else(|| usage_exit("worker requires a socket fd"));
        init_worker_logging();
        // run_worker drops its encoder (CUDA / VA contexts) before returning.
        hard_exit(metis_encode::run_worker(fd));
    }
    match args.first().map(String::as_str) {
        Some("vpp") => vpp_main(args.get(1)),
        Some("gpus") => gpus_main(&args[1..]),
        _ => probe_main(&args),
    }
}

fn vpp_main(render_node: Option<&String>) -> ! {
    let Some(node) = render_node else {
        usage_exit("vpp requires a render node");
    };
    let code = match metis_encode::probe_vaapi_vpp_in_process(node) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("metis-encode-probe: {err}");
            1
        }
    };
    hard_exit(code);
}

fn gpus_main(args: &[String]) -> ! {
    init_worker_logging();
    let force = args.iter().any(|a| a == "--force");
    let node = args
        .iter()
        .find(|a| a.starts_with("/dev/dri/"))
        .cloned()
        .or_else(|| metis_config::load_encode_gpu_cache().and_then(|c| c.render_node))
        .or_else(|| {
            let gpus = metis_encode::enumerate_gpus();
            gpus.iter()
                .find(|g| g.boot_vga)
                .or(gpus.first())
                .map(|g| g.node.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| usage_exit("no render node found"));
    let cache = metis_encode::refresh_encode_gpus(&node, force);
    let code = match serde_json::to_string_pretty(&cache) {
        Ok(json) => {
            println!("{json}");
            0
        }
        Err(err) => {
            eprintln!("metis-encode-probe: {err}");
            1
        }
    };
    use std::io::Write;
    let _ = std::io::stdout().flush();
    hard_exit(code);
}

fn probe_main(args: &[String]) -> ! {
    let mut args = args.iter().map(String::as_str);
    let backend = match args.next() {
        Some("vaapi") | Some("auto") => EncoderBackend::Vaapi,
        Some("nvenc") => EncoderBackend::Nvenc,
        Some("soft") => EncoderBackend::Soft,
        other => usage_exit(&format!("unknown backend {other:?}")),
    };
    let codec = match args.next() {
        Some("hevc") | Some("h265") => RudpCodec::Hevc,
        Some("h264") | Some("avc") => RudpCodec::H264,
        Some("av1") => RudpCodec::Av1,
        other => usage_exit(&format!("unknown codec {other:?}")),
    };
    let width = match args.next().and_then(|s| s.parse::<u32>().ok()) {
        Some(w) if w > 0 => w,
        _ => usage_exit("width required"),
    };
    let height = match args.next().and_then(|s| s.parse::<u32>().ok()) {
        Some(h) if h > 0 => h,
        _ => usage_exit("height required"),
    };
    let Some(render_node) = args.next() else {
        usage_exit("render_node path required");
    };

    let cfg = EncoderConfig {
        backend,
        codec,
        width,
        height,
        fps_hint: 30,
        bitrate_kbps: 2_000,
        gop_secs: 0,
    };

    // Drop (closes the codec + hw contexts) before exit, not after.
    let opened: Result<(), EncodeError> = match backend {
        EncoderBackend::Soft => FfmpegSoftEncoder::open(&cfg).map(drop),
        _ => FfmpegHwEncoder::open(&cfg, render_node).map(drop),
    };
    let code = match opened {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("metis-encode-probe: {err}");
            1
        }
    };
    hard_exit(code);
}
