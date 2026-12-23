//! Video encode for Metis Remote (RUDP): hardware (VAAPI / NVENC) plus a CPU
//! software fallback (`libx264` / Soft AV1).
//!
//! Compositor frames arrive as LINEAR dmabufs, either NV12 (already BT.601
//! limited YUV, the default export) or XRGB. VAAPI imports NV12 as a VA
//! surface with no copy, and XRGB through `scale_vaapi` where the driver has a
//! video processor. Everything else maps the dmabuf (`DMA_BUF_IOCTL_SYNC`):
//! NV12 is uploaded once with no conversion, XRGB goes through swscale first.
//! Set `METIS_ENCODE_ZEROCOPY=0` to force the mmap path.
//!
//! Driver code (libva / CUDA / FFmpeg) can segfault or abort. The compositor
//! default — every preset, Performance included — is [`open_isolated_encoder`]
//! (worker; packet data comes back through a sealed shared-memory ring).
//! [`open_encoder`] runs in-process inside that worker, and in the compositor
//! encode thread only with `METIS_RUDP_NATIVE_ENCODE=1`.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod convert;
mod detect;
mod ffmpeg_enc;
mod gpu_probe;
pub mod ipc;
mod null;
mod probe;
mod process;
mod soft_enc;
mod types;
mod worker;
mod zerocopy;
mod zerocopy_drm;
mod zerocopy_vaapi;

pub use convert::{DRM_FORMAT_NV12, NV12_EXPORT_ROW_ALIGN, Nv12ExportLayout};

pub use detect::{
    EncodeAttempt, detect_preferred_backend, encode_candidates, encode_ladder,
    preferred_render_node, resolve_backend,
};
pub use ffmpeg_enc::FfmpegHwEncoder;
pub use gpu_probe::{
    EncodePlan, GpuDevice, enumerate_gpus, ffmpeg_version, plan_encode, probe_gpu,
    refresh_encode_gpus,
};
pub use null::NullEncoder;
pub use probe::{codec_ladder, probe_binary_path, probe_encoder_open, probe_vaapi_vpp};
pub use process::{ProcessEncoder, open_isolated_encoder, open_isolated_encoder_ladder};
pub use soft_enc::{FfmpegSoftEncoder, soft_av1_encoder_name, soft_h264_encoder_name};
pub use types::{
    DEFAULT_BITRATE_KBPS, DEFAULT_FPS_HINT, DamageRect, EncodeError, EncodeInput, EncodedPacket,
    EncoderBackend, EncoderConfig, EncoderInfo, PacketData, RudpCodec, UploadPath,
};
pub use worker::run_worker;
#[doc(hidden)]
pub use zerocopy_vaapi::probe_vaapi_vpp_in_process;

use std::os::fd::BorrowedFd;

use types::EncodeResult;

/// Hardware encoder: submit dmabuf frames, drain compressed packets.
pub trait HwEncoder: Send {
    fn info(&self) -> &EncoderInfo;
    fn submit(&mut self, frame: &EncodeInput<'_>) -> EncodeResult<()>;
    fn drain(&mut self) -> EncodeResult<Vec<EncodedPacket>>;
    /// Flush delayed packets (end of stream / reconfigure).
    fn flush(&mut self) -> EncodeResult<Vec<EncodedPacket>> {
        self.drain()
    }
    /// Request that the next submitted frame be encoded as a keyframe / IDR.
    fn request_keyframe(&mut self) {}
    /// False when the encoder can no longer produce output (e.g. its worker
    /// process died) and must be replaced.
    fn is_healthy(&self) -> bool {
        true
    }
    /// Start encoding `frame` without waiting for its packets. The caller
    /// keeps the frame's buffers alive until [`Self::try_finish`] returns
    /// `Some`. Default: synchronous [`Self::submit`].
    fn begin_frame(&mut self, frame: &EncodeInput<'_>) -> EncodeResult<()> {
        self.submit(frame)
    }
    /// Fd that turns readable when the frame started by
    /// [`Self::begin_frame`] is done (`None`: results are ready immediately).
    fn completion_fd(&self) -> Option<BorrowedFd<'_>> {
        None
    }
    /// Non-blocking: packets of the frame started by [`Self::begin_frame`]
    /// once it completed, `None` while it is still encoding.
    fn try_finish(&mut self) -> EncodeResult<Option<Vec<EncodedPacket>>> {
        self.drain().map(Some)
    }
    /// µs between the worker writing its last reply and now (the IPC hop);
    /// `None` for in-process encoders or before the first reply.
    fn ipc_latency_us(&self) -> Option<u64> {
        None
    }
    /// How the most recent frame reached the encoder (`None` before the
    /// first frame or when unknown).
    fn upload_path(&self) -> Option<UploadPath> {
        None
    }
}

/// Open an encoder **in the calling process** for `cfg` using
/// `drm_render_node` (e.g. `/dev/dri/renderD128`) and the vendor
/// [`encode_ladder`].
///
/// Prefer [`open_isolated_encoder`] from the compositor; in-process encode is
/// only the `METIS_RUDP_NATIVE_ENCODE=1` escape hatch. `Soft` prefers H.264
/// (`libx264`) then AV1.
pub fn open_encoder(
    cfg: &EncoderConfig,
    drm_render_node: &str,
) -> EncodeResult<Box<dyn HwEncoder>> {
    open_encoder_ladder(cfg, &encode_ladder(cfg.backend, cfg.codec, drm_render_node))
}

/// Open the first rung of `ladder` that works (e.g. [`plan_encode`]'s scored
/// ladder). Each rung is probed in a child first so an abort on open doesn't
/// lose the rest of the ladder.
pub fn open_encoder_ladder(
    cfg: &EncoderConfig,
    ladder: &[EncodeAttempt],
) -> EncodeResult<Box<dyn HwEncoder>> {
    let mut attempts: Vec<String> = Vec::new();
    for rung in ladder {
        let device = rung.device.to_string_lossy();
        let mut try_cfg = cfg.clone();
        try_cfg.backend = rung.backend;
        try_cfg.codec = rung.codec;
        let label = format!(
            "{}/{} on {device}",
            backend_name(rung.backend),
            rung.codec.as_str()
        );

        if !probe_encoder_open(&try_cfg, device.as_ref()) {
            tracing::warn!(attempt = %label, "metis-encode: probe failed — skipping");
            attempts.push(format!("{label}: probe failed"));
            continue;
        }

        let opened: EncodeResult<Box<dyn HwEncoder>> = match rung.backend {
            EncoderBackend::Soft => {
                FfmpegSoftEncoder::open(&try_cfg).map(|e| Box::new(e) as Box<dyn HwEncoder>)
            }
            _ => FfmpegHwEncoder::open(&try_cfg, device.as_ref())
                .map(|e| Box::new(e) as Box<dyn HwEncoder>),
        };
        match opened {
            Ok(enc) => {
                if rung.backend == EncoderBackend::Soft {
                    if rung.codec == RudpCodec::Av1 {
                        tracing::warn!(
                            attempt = %label,
                            encoder = %enc.info().encoder_name,
                            width = cfg.width,
                            height = cfg.height,
                            "metis-encode: using CPU software AV1 (high CPU load)"
                        );
                    } else {
                        tracing::warn!(
                            attempt = %label,
                            encoder = %enc.info().encoder_name,
                            width = cfg.width,
                            height = cfg.height,
                            "metis-encode: using CPU software encode (Soft)"
                        );
                    }
                } else {
                    tracing::info!(
                        attempt = %label,
                        width = cfg.width,
                        height = cfg.height,
                        "metis-encode: hardware encoder ready"
                    );
                }
                return Ok(enc);
            }
            Err(err) => {
                tracing::warn!(attempt = %label, %err, "metis-encode: open failed after probe");
                attempts.push(format!("{label}: {err}"));
            }
        }
    }

    Err(EncodeError::Unavailable(if attempts.is_empty() {
        "no encoder candidates".into()
    } else {
        format!("no encoder opened ({})", attempts.join("; "))
    }))
}

fn backend_name(backend: EncoderBackend) -> &'static str {
    match backend {
        EncoderBackend::Auto => "auto",
        EncoderBackend::Vaapi => "vaapi",
        EncoderBackend::Nvenc => "nvenc",
        EncoderBackend::Soft => "soft",
    }
}
