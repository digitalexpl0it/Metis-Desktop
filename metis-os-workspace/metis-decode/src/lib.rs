//! Video decode for Metis Remote (RUDP).
//!
//! Decodes H.264 / HEVC / AV1 access units via system FFmpeg.
//! [`open_decoder`] tries VAAPI → NVDEC/cuvid → software;
//! [`open_decoder_prefer_nvdec`] puts NVDEC first when an NVIDIA GPU is present
//! (Phase 24 J / Performance).
//!
//! Output is a [`DecodedFrame`]: with [`VideoDecoder::set_zero_copy`], VAAPI
//! surfaces are exported as NV12 / P010 dmabufs the presenter imports without
//! a CPU round-trip; everything else (NVDEC, software, export failure) is
//! converted once into a pooled RGBA buffer.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod detect;
mod drm;
mod ffmpeg_dec;
mod ffmpeg_hw;
mod rgba;
#[cfg(any(test, feature = "test-util"))]
pub mod testing;
mod types;

pub use detect::{decode_candidates, decode_candidates_prefer_nvdec, has_nvidia_render_node};
pub use drm::{DRM_FORMAT_NV12, DRM_FORMAT_P010};
pub use ffmpeg_dec::FfmpegSoftDecoder;
pub use ffmpeg_hw::FfmpegHwDecoder;
pub use types::{
    ColorInfo, DecodeError, DecodeResult, DecodedFrame, DecoderBackend, DecoderInfo, DmabufFrame,
    DmabufPlane, RgbaBuffer, RgbaFrame, RudpCodec,
};

use std::path::PathBuf;

/// Video decoder: push compressed AUs, pull decoded frames.
pub trait VideoDecoder: Send {
    fn info(&self) -> &DecoderInfo;
    /// Ask for dmabuf output where the backend supports it (VAAPI); others
    /// ignore it. The decoder may still fall back to RGBA on its own.
    fn set_zero_copy(&mut self, _enabled: bool) {}
    /// Whether frames are currently exported as dmabufs.
    fn zero_copy(&self) -> bool {
        false
    }
    /// Feed one access unit. Returns the latest fully decoded frame, if any.
    fn push_au(&mut self, data: &[u8]) -> DecodeResult<Option<DecodedFrame>>;
    /// Flush delayed frames (end of stream).
    fn flush(&mut self) -> DecodeResult<Vec<DecodedFrame>> {
        Ok(Vec::new())
    }
}

/// Open a decoder with the Auto ladder (VAAPI → NVDEC → software).
pub fn open_decoder(
    codec: RudpCodec,
    width: u32,
    height: u32,
) -> DecodeResult<Box<dyn VideoDecoder>> {
    open_decoder_with(DecoderBackend::Auto, codec, width, height)
}

/// Open a decoder preferring NVDEC when an NVIDIA render node exists
/// (Phase 24 J — Viewer Performance). Falls back to Auto order otherwise.
pub fn open_decoder_prefer_nvdec(
    codec: RudpCodec,
    width: u32,
    height: u32,
) -> DecodeResult<Box<dyn VideoDecoder>> {
    open_from_candidates(decode_candidates_prefer_nvdec(), codec, width, height)
}

/// Open a decoder for `backend` (Auto expands to the candidate ladder).
pub fn open_decoder_with(
    backend: DecoderBackend,
    codec: RudpCodec,
    width: u32,
    height: u32,
) -> DecodeResult<Box<dyn VideoDecoder>> {
    open_from_candidates(detect::decode_candidates(backend), codec, width, height)
}

fn open_from_candidates(
    candidates: Vec<(DecoderBackend, Option<PathBuf>)>,
    codec: RudpCodec,
    width: u32,
    height: u32,
) -> DecodeResult<Box<dyn VideoDecoder>> {
    let mut last_err = DecodeError::Unavailable("no decoder candidates".into());

    for (cand_backend, device) in candidates {
        match cand_backend {
            DecoderBackend::Soft => match FfmpegSoftDecoder::open(codec, width, height) {
                Ok(dec) => {
                    tracing::info!(
                        ?codec,
                        width,
                        height,
                        name = %dec.info().decoder_name,
                        "metis-decode: software decoder ready"
                    );
                    return Ok(Box::new(dec));
                }
                Err(err) => {
                    tracing::warn!(%err, "metis-decode: software decoder open failed");
                    last_err = err;
                }
            },
            DecoderBackend::Vaapi | DecoderBackend::Nvdec => {
                let device_ref = device.as_deref();
                match FfmpegHwDecoder::try_open(cand_backend, device_ref, codec, width, height) {
                    Ok(dec) => {
                        tracing::info!(
                            ?codec,
                            width,
                            height,
                            backend = ?cand_backend,
                            name = %dec.info().decoder_name,
                            device = ?device,
                            "metis-decode: hardware decoder ready"
                        );
                        return Ok(Box::new(dec));
                    }
                    Err(err) => {
                        tracing::info!(
                            backend = ?cand_backend,
                            device = ?device,
                            %err,
                            "metis-decode: hardware decoder unavailable; trying next"
                        );
                        last_err = err;
                    }
                }
            }
            DecoderBackend::Auto => {
                // Candidates are always concrete backends.
                last_err = DecodeError::InvalidInput("unexpected Auto candidate".into());
            }
        }
    }

    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::encode_tiny_h264;
    use std::sync::Once;

    static INIT: Once = Once::new();

    fn ensure_ffmpeg() {
        INIT.call_once(|| {
            ffmpeg_next::init().ok();
        });
    }

    /// Soft open must work without DRM / HW drivers.
    #[test]
    fn software_open_without_drm() {
        ensure_ffmpeg();
        let dec = open_decoder_with(DecoderBackend::Soft, RudpCodec::H264, 16, 16)
            .expect("soft h264 open");
        assert_eq!(dec.info().backend, DecoderBackend::Soft);
        assert_eq!(dec.info().decoder_name, "h264");
    }

    /// Encode one solid-color frame with libx264 (Annex-B), then decode via
    /// soft path. Skips when the host FFmpeg lacks `libx264`.
    #[test]
    fn software_h264_roundtrip_rgba() {
        ensure_ffmpeg();
        let Some(au) = encode_tiny_h264() else {
            eprintln!("skip: libx264 not available");
            return;
        };
        assert!(!au.is_empty());

        let mut dec = open_decoder_with(DecoderBackend::Soft, RudpCodec::H264, 16, 16)
            .expect("open h264 decoder");
        // Zero-copy is a no-op for software decode.
        dec.set_zero_copy(true);
        assert!(!dec.zero_copy());
        let mut decode = || {
            dec.push_au(&au)
                .expect("push")
                .or_else(|| {
                    // Some builds need a flush / second push to emit.
                    dec.flush().ok().and_then(|mut v| v.pop())
                })
                .expect("decoded frame")
        };
        let DecodedFrame::Rgba(frame) = decode() else {
            panic!("software decode must produce RGBA");
        };
        assert_eq!(frame.width, 16);
        assert_eq!(frame.height, 16);
        assert_eq!(frame.data.len(), 16 * 16 * 4);
        // Non-zero pixels (green-ish solid).
        assert!(frame.data.iter().any(|&b| b > 0));
    }

    /// VAAPI dmabuf export end to end. Needs a VAAPI GPU + libx264:
    /// `cargo test -p metis-decode -- --ignored vaapi_dmabuf --nocapture`.
    #[test]
    #[ignore = "needs a VAAPI render node"]
    fn vaapi_dmabuf_export() {
        ensure_ffmpeg();
        let au = encode_tiny_h264().expect("libx264");
        let mut dec = open_decoder_with(DecoderBackend::Vaapi, RudpCodec::H264, 16, 16)
            .expect("vaapi h264 open");
        dec.set_zero_copy(true);
        assert!(dec.zero_copy());
        let frame = dec
            .push_au(&au)
            .expect("push")
            .or_else(|| dec.flush().ok().and_then(|mut v| v.pop()))
            .expect("decoded frame");
        let DecodedFrame::Dmabuf(f) = frame else {
            panic!("expected dmabuf, got {frame:?}");
        };
        eprintln!("{f:?}");
        assert_eq!(f.planes().len(), 2);
        assert!(f.fourcc == DRM_FORMAT_NV12 || f.fourcc == DRM_FORMAT_P010);
        assert_eq!((f.width, f.height), (16, 16));
        assert_eq!(f.color, ColorInfo::METIS_REMOTE);

        // Zero-copy off: same decoder downloads into exact-size RGBA.
        dec.set_zero_copy(false);
        let frame = dec
            .push_au(&au)
            .expect("push")
            .or_else(|| dec.flush().ok().and_then(|mut v| v.pop()))
            .expect("decoded frame");
        let DecodedFrame::Rgba(rgba) = frame else {
            panic!("expected RGBA download, got {frame:?}");
        };
        assert_eq!(rgba.data.len(), 16 * 16 * 4);
    }

    /// Auto ladder must still yield a usable decoder (soft last).
    #[test]
    fn auto_open_falls_back_to_usable_decoder() {
        ensure_ffmpeg();
        let dec = open_decoder(RudpCodec::H264, 64, 64).expect("auto open");
        assert!(!dec.info().decoder_name.is_empty());
    }
}
