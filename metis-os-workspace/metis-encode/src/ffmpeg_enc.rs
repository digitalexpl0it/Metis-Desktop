//! FFmpeg VAAPI / NVENC encoder fed from LINEAR compositor dmabufs.
//!
//! Upload paths, chosen per frame format (Phase 24 E / J4):
//! 1. **Zero-copy (VAAPI):** NV12 exports are imported as VA surfaces; XRGB
//!    exports go through `hwmap` + `scale_vaapi` where the driver has a video
//!    processor. Each importer opens on first use and latches off on failure.
//! 2. **Upload:** NV12 is mapped and copied once with
//!    `av_hwframe_transfer_data` (NVENC; VAAPI without import).
//! 3. **CPU:** XRGB is mapped, converted with swscale, then uploaded.
//!
//! DRM_PRIME frames always live on a DRM device owned by the importer; never
//! map them through the encoder's destination pool (that path segfaults).
//!
//! Used inside the isolated `metis-encode-probe worker`, and in-process only
//! with `METIS_RUDP_NATIVE_ENCODE=1`.

use std::ffi::CString;
use std::ptr;

use ffmpeg_next::Dictionary;
use ffmpeg_next::ffi;
use ffmpeg_next::format::Pixel;

use crate::HwEncoder;
use crate::convert::{
    DRM_FORMAT_NV12, DmabufConverter, check, drain_packets, ensure_ffmpeg, fourcc_to_sw_pixel,
    tag_stream_color_ctx, tag_stream_color_frame, with_mapped_nv12,
};
use crate::types::{
    EncodeError, EncodeInput, EncodeResult, EncodedPacket, EncoderBackend, EncoderConfig,
    EncoderInfo, RudpCodec, UploadPath,
};
use crate::zerocopy::{ZerocopyPreference, zerocopy_preference};
use crate::zerocopy_vaapi::{VaapiNv12Import, VaapiVppUpload};

/// FFmpeg hardware encoder name; `None` for [`EncoderBackend::Soft`] (see `soft_enc`).
fn encoder_codec_name(backend: EncoderBackend, codec: RudpCodec) -> Option<&'static str> {
    Some(match (backend, codec) {
        (EncoderBackend::Soft, _) => return None,
        (EncoderBackend::Vaapi | EncoderBackend::Auto, RudpCodec::Hevc) => "hevc_vaapi",
        (EncoderBackend::Vaapi | EncoderBackend::Auto, RudpCodec::H264) => "h264_vaapi",
        (EncoderBackend::Vaapi | EncoderBackend::Auto, RudpCodec::Av1) => "av1_vaapi",
        (EncoderBackend::Nvenc, RudpCodec::Hevc) => "hevc_nvenc",
        (EncoderBackend::Nvenc, RudpCodec::H264) => "h264_nvenc",
        (EncoderBackend::Nvenc, RudpCodec::Av1) => "av1_nvenc",
    })
}

/// `Soft` never reaches device creation (rejected in [`FfmpegHwEncoder::open`]).
fn hw_device_type(backend: EncoderBackend) -> ffi::AVHWDeviceType {
    match backend {
        EncoderBackend::Nvenc => ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA,
        EncoderBackend::Vaapi | EncoderBackend::Auto | EncoderBackend::Soft => {
            ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI
        }
    }
}

/// Map target bitrate to a VAAPI CQP quantizer (lower = higher quality).
///
/// Bands align with [`metis_config::RudpStreamQuality`] bitrates so Low /
/// Medium / High / Performance are visibly distinct (older ladder collapsed
/// High 50 Mbps and Performance 80 Mbps onto the same QP 20).
fn bitrate_kbps_to_vaapi_qp(bitrate_kbps: u32) -> i32 {
    match bitrate_kbps {
        0..=9_999 => 34,       // Low (~8 Mbps)
        10_000..=34_999 => 28, // Medium (~25 Mbps)
        35_000..=64_999 => 22, // High (~50 Mbps)
        _ => 16,               // Performance (~80 Mbps)
    }
}

/// Codecs whose VAAPI encoders are known to accept the NV12 export layout as
/// an imported surface. A layout the driver doesn't expect hangs the video
/// engine instead of failing cleanly, so HEVC / AV1 take the single-copy
/// upload until verified on hardware.
pub(crate) fn nv12_import_verified(codec: RudpCodec) -> bool {
    codec == RudpCodec::H264
}

/// Zero-copy importer opened on the first frame that needs it, with a
/// permanent per-encoder failure latch (one warning, then the mmap path).
enum Lazy<T> {
    Untried,
    Ready(T),
    Failed,
}

pub struct FfmpegHwEncoder {
    info: EncoderInfo,
    ctx: *mut ffi::AVCodecContext,
    hw_device: *mut ffi::AVBufferRef,
    hw_frames: *mut ffi::AVBufferRef,
    /// Hardware encode surface (VAAPI / CUDA).
    hw_frame: *mut ffi::AVFrame,
    /// Software NV12 staging frame (mmap path).
    sw_frame: *mut ffi::AVFrame,
    packet: *mut ffi::AVPacket,
    pts: i64,
    pending_seq: u64,
    force_keyframe: bool,
    pending_damage_full: bool,
    pending_damage: Vec<crate::DamageRect>,
    converter: DmabufConverter,
    /// Render node the encoder device lives on (DRM import device).
    render_node: CString,
    /// VAAPI zero-copy allowed (`METIS_ENCODE_ZEROCOPY` and backend).
    zero_copy: bool,
    nv12: Lazy<VaapiNv12Import>,
    vpp: Lazy<VaapiVppUpload>,
    /// How the last frame reached the encoder.
    path: Option<UploadPath>,
}

// Safety: the encoder is owned and used by exactly one thread at a time.
unsafe impl Send for FfmpegHwEncoder {}

impl FfmpegHwEncoder {
    pub fn open(cfg: &EncoderConfig, drm_render_node: &str) -> EncodeResult<Self> {
        ensure_ffmpeg();
        let cfg = cfg.clone().sanitize();
        let backend = match cfg.backend {
            EncoderBackend::Auto => EncoderBackend::Vaapi,
            b => b,
        };
        let Some(name) = encoder_codec_name(backend, cfg.codec) else {
            return Err(EncodeError::Unavailable(
                "software backend is not a hardware encoder (use FfmpegSoftEncoder)".into(),
            ));
        };
        let c_name = CString::new(name).map_err(|e| EncodeError::InvalidInput(e.to_string()))?;
        let width = i32::try_from(cfg.width)
            .map_err(|_| EncodeError::InvalidInput("width out of range".into()))?;
        let height = i32::try_from(cfg.height)
            .map_err(|_| EncodeError::InvalidInput("height out of range".into()))?;
        let fps = i32::try_from(cfg.fps_hint.clamp(1, 1000)).unwrap_or(60);

        unsafe {
            let codec = ffi::avcodec_find_encoder_by_name(c_name.as_ptr());
            if codec.is_null() {
                return Err(EncodeError::Unavailable(format!(
                    "FFmpeg encoder `{name}` not found (install VAAPI/NVENC-capable FFmpeg)"
                )));
            }

            let mut hw_device: *mut ffi::AVBufferRef = ptr::null_mut();
            let device_path = CString::new(drm_render_node)
                .map_err(|e| EncodeError::InvalidInput(e.to_string()))?;
            // VAAPI: pass render node. CUDA/NVENC: let FFmpeg pick the default device.
            let open_path = if backend == EncoderBackend::Nvenc {
                ptr::null()
            } else {
                device_path.as_ptr()
            };
            let err = ffi::av_hwdevice_ctx_create(
                &mut hw_device,
                hw_device_type(backend),
                open_path,
                ptr::null_mut(),
                0,
            );
            if err < 0 {
                return Err(EncodeError::Unavailable(format!(
                    "hwdevice_ctx_create({name}) failed ({err}); check drivers / render node {drm_render_node}"
                )));
            }

            let mut ctx = ffi::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                ffi::av_buffer_unref(&mut hw_device);
                return Err(EncodeError::Ffmpeg("avcodec_alloc_context3 failed".into()));
            }

            (*ctx).width = width;
            (*ctx).height = height;
            (*ctx).time_base = ffi::AVRational { num: 1, den: fps };
            (*ctx).framerate = ffi::AVRational { num: fps, den: 1 };
            // VAAPI on many Intel iGPUs only supports CQP — a bit_rate forces
            // CBR/VBR and the open fails. NVENC uses the bitrate.
            match backend {
                EncoderBackend::Vaapi | EncoderBackend::Auto | EncoderBackend::Soft => {
                    (*ctx).bit_rate = 0;
                    (*ctx).rc_max_rate = 0;
                    (*ctx).global_quality = bitrate_kbps_to_vaapi_qp(cfg.bitrate_kbps);
                }
                EncoderBackend::Nvenc => {
                    (*ctx).bit_rate = i64::from(cfg.bitrate_kbps.saturating_mul(1000));
                }
            }
            let gop_secs = if cfg.gop_secs == 0 {
                2
            } else {
                cfg.gop_secs.min(8)
            };
            let gop_secs = i32::try_from(gop_secs).unwrap_or(2);
            (*ctx).gop_size = fps.saturating_mul(gop_secs);
            (*ctx).max_b_frames = 0;
            // Encoders require their native hw pixel formats.
            (*ctx).pix_fmt = match backend {
                EncoderBackend::Nvenc => Pixel::CUDA.into(),
                EncoderBackend::Vaapi | EncoderBackend::Auto | EncoderBackend::Soft => {
                    Pixel::VAAPI.into()
                }
            };
            tag_stream_color_ctx(ctx);
            (*ctx).hw_device_ctx = ffi::av_buffer_ref(hw_device);

            // hw_frames_ctx MUST exist before avcodec_open2 for VAAPI/NVENC.
            let mut hw_frames = ffi::av_hwframe_ctx_alloc(hw_device);
            if hw_frames.is_null() {
                ffi::avcodec_free_context(&mut ctx);
                ffi::av_buffer_unref(&mut hw_device);
                return Err(EncodeError::Ffmpeg("av_hwframe_ctx_alloc failed".into()));
            }
            {
                let frames_ctx = (*hw_frames).data as *mut ffi::AVHWFramesContext;
                (*frames_ctx).format = (*ctx).pix_fmt;
                (*frames_ctx).sw_format = Pixel::NV12.into();
                (*frames_ctx).width = width;
                (*frames_ctx).height = height;
                (*frames_ctx).initial_pool_size = 8;
            }
            if ffi::av_hwframe_ctx_init(hw_frames) < 0 {
                ffi::av_buffer_unref(&mut hw_frames);
                ffi::avcodec_free_context(&mut ctx);
                ffi::av_buffer_unref(&mut hw_device);
                return Err(EncodeError::Unavailable(format!(
                    "av_hwframe_ctx_init failed for {name} on {drm_render_node}"
                )));
            }
            (*ctx).hw_frames_ctx = ffi::av_buffer_ref(hw_frames);

            let mut opts = Dictionary::new();
            match backend {
                EncoderBackend::Vaapi | EncoderBackend::Auto | EncoderBackend::Soft => {
                    opts.set("async_depth", "1");
                    opts.set("rc_mode", "CQP");
                    let qp = bitrate_kbps_to_vaapi_qp(cfg.bitrate_kbps);
                    opts.set("qp", &qp.to_string());
                }
                EncoderBackend::Nvenc => {
                    opts.set("delay", "0");
                    opts.set("zerolatency", "1");
                    opts.set("preset", "p1");
                    opts.set("tune", "ull");
                }
            }

            // avcodec_open2 may free / replace the AVDictionary and update the
            // caller's pointer; ffmpeg-next's Dictionary Drop would not see that
            // and double-free. Disown before open and free leftovers here.
            let mut opts_ptr = opts.disown();
            let open_err = ffi::avcodec_open2(ctx, codec, &mut opts_ptr);
            if !opts_ptr.is_null() {
                ffi::av_dict_free(&mut opts_ptr);
            }
            if open_err < 0 {
                ffi::av_buffer_unref(&mut hw_frames);
                ffi::avcodec_free_context(&mut ctx);
                ffi::av_buffer_unref(&mut hw_device);
                return Err(EncodeError::Unavailable(format!(
                    "avcodec_open2({name}) failed ({open_err})"
                )));
            }

            let mut hw_frame = ffi::av_frame_alloc();
            let mut sw_frame = ffi::av_frame_alloc();
            let mut packet = ffi::av_packet_alloc();
            if hw_frame.is_null() || sw_frame.is_null() || packet.is_null() {
                if !packet.is_null() {
                    ffi::av_packet_free(&mut packet);
                }
                if !sw_frame.is_null() {
                    ffi::av_frame_free(&mut sw_frame);
                }
                if !hw_frame.is_null() {
                    ffi::av_frame_free(&mut hw_frame);
                }
                ffi::av_buffer_unref(&mut hw_frames);
                ffi::avcodec_free_context(&mut ctx);
                ffi::av_buffer_unref(&mut hw_device);
                return Err(EncodeError::Ffmpeg("av_frame/packet alloc failed".into()));
            }

            Ok(Self {
                info: EncoderInfo {
                    backend,
                    codec: cfg.codec,
                    encoder_name: name.to_string(),
                    width: cfg.width,
                    height: cfg.height,
                    device: drm_render_node.to_string(),
                },
                ctx,
                hw_device,
                hw_frames,
                hw_frame,
                sw_frame,
                packet,
                pts: 0,
                pending_seq: 0,
                force_keyframe: true,
                pending_damage_full: true,
                pending_damage: Vec::new(),
                converter: DmabufConverter::new(Pixel::NV12),
                render_node: device_path,
                zero_copy: zerocopy_preference() == ZerocopyPreference::Try
                    && backend != EncoderBackend::Nvenc,
                nv12: Lazy::Untried,
                vpp: Lazy::Untried,
                path: None,
            })
        }
    }

    /// CPU path: NV12 exports are mapped and uploaded once (no conversion);
    /// XRGB goes through swscale first.
    unsafe fn upload_frame_mmap(&mut self, input: &EncodeInput<'_>) -> EncodeResult<UploadPath> {
        let (w, h) = (self.info.width, self.info.height);
        let (hw_frames, hw_frame) = (self.hw_frames, self.hw_frame);
        // SAFETY: encoder-owned frames / pool.
        unsafe {
            ffi::av_frame_unref(hw_frame);
            check(ffi::av_hwframe_get_buffer(hw_frames, hw_frame, 0))?;
        }
        if input.fourcc == DRM_FORMAT_NV12 {
            with_mapped_nv12(input, w, h, |sw| {
                // SAFETY: `sw` views the live mapping; `hw_frame` is ours.
                check(unsafe { ffi::av_hwframe_transfer_data(hw_frame, sw, 0) })
            })?;
            return Ok(UploadPath::Upload);
        }
        // SAFETY: encoder-owned staging frame.
        unsafe {
            self.converter.convert(input, w, h, self.sw_frame)?;
            check(ffi::av_hwframe_transfer_data(hw_frame, self.sw_frame, 0))?;
        }
        Ok(UploadPath::Cpu)
    }

    /// VAAPI zero-copy for this frame's format, opening the importer on first
    /// use. `None` when unavailable (latched) so the caller maps instead.
    unsafe fn upload_frame_zero_copy(&mut self, input: &EncodeInput<'_>) -> Option<UploadPath> {
        let (pts, key, hw) = (self.pts, self.force_keyframe, self.hw_frame);
        let (w, h) = (self.info.width, self.info.height);
        let device = self.hw_device;
        let node = self.render_node.as_c_str();
        let result = if input.fourcc == DRM_FORMAT_NV12 {
            if !nv12_import_verified(self.info.codec) {
                return None;
            }
            if let Lazy::Untried = self.nv12 {
                // SAFETY: live VAAPI device.
                self.nv12 = match unsafe { VaapiNv12Import::open(device, node, w, h) } {
                    Ok(z) => Lazy::Ready(z),
                    Err(err) => {
                        tracing::warn!(%err, "metis-encode: VAAPI NV12 import unavailable — mmap upload");
                        Lazy::Failed
                    }
                };
            }
            match &mut self.nv12 {
                // SAFETY: `hw` is encoder-owned.
                Lazy::Ready(z) => Some(unsafe { z.import(input, hw, pts, key) }),
                _ => None,
            }
        } else {
            if let Lazy::Untried = self.vpp {
                let sw = fourcc_to_sw_pixel(input.fourcc).unwrap_or(Pixel::BGRZ);
                // SAFETY: live VAAPI device.
                self.vpp = match unsafe { VaapiVppUpload::open(device, node, w, h, sw) } {
                    Ok(z) => Lazy::Ready(z),
                    Err(err) => {
                        tracing::warn!(%err, "metis-encode: VAAPI VPP unavailable — swscale upload");
                        Lazy::Failed
                    }
                };
            }
            match &mut self.vpp {
                // SAFETY: `hw` is encoder-owned.
                Lazy::Ready(z) => Some(unsafe { z.upload(input, hw, pts, key) }),
                _ => None,
            }
        };
        match result? {
            Ok(()) => Some(UploadPath::ZeroCopy),
            Err(err) => {
                tracing::warn!(
                    %err,
                    fourcc = format_args!("0x{:08x}", input.fourcc),
                    "metis-encode: VAAPI zero-copy failed — mmap for this encoder"
                );
                if input.fourcc == DRM_FORMAT_NV12 {
                    self.nv12 = Lazy::Failed;
                } else {
                    self.vpp = Lazy::Failed;
                }
                None
            }
        }
    }

    /// Get `input` into `hw_frame`: zero-copy when possible, else mmap.
    unsafe fn upload_frame(&mut self, input: &EncodeInput<'_>) -> EncodeResult<()> {
        let zero_copy = if self.zero_copy {
            // SAFETY: forwarded encoder invariants.
            unsafe { self.upload_frame_zero_copy(input) }
        } else {
            None
        };
        let path = match zero_copy {
            Some(p) => p,
            // SAFETY: forwarded encoder invariants.
            None => unsafe { self.upload_frame_mmap(input)? },
        };
        // SAFETY: `hw_frame` now holds this frame's surface.
        unsafe {
            (*self.hw_frame).pts = self.pts;
            (*self.hw_frame).pict_type = if self.force_keyframe {
                ffi::AVPictureType::AV_PICTURE_TYPE_I
            } else {
                ffi::AVPictureType::AV_PICTURE_TYPE_NONE
            };
        }
        if self.path != Some(path) {
            tracing::info!(
                path = path.as_str(),
                encoder = %self.info.encoder_name,
                "metis-encode: frame upload path"
            );
            self.path = Some(path);
        }
        Ok(())
    }
}

impl HwEncoder for FfmpegHwEncoder {
    fn info(&self) -> &EncoderInfo {
        &self.info
    }

    fn submit(&mut self, frame: &EncodeInput<'_>) -> EncodeResult<()> {
        unsafe {
            self.upload_frame(frame)?;
            tag_stream_color_frame(self.hw_frame);
            check(ffi::avcodec_send_frame(self.ctx, self.hw_frame))?;
        }
        self.force_keyframe = false;
        self.pts = self.pts.saturating_add(1);
        self.pending_seq = frame.seq;
        self.pending_damage_full = frame.damage_full;
        self.pending_damage = frame.damage.to_vec();
        Ok(())
    }

    fn drain(&mut self) -> EncodeResult<Vec<EncodedPacket>> {
        // SAFETY: `ctx` is opened and `packet` allocated for the encoder's lifetime.
        unsafe {
            drain_packets(
                self.ctx,
                self.packet,
                self.info.codec,
                self.pending_seq,
                self.pending_damage_full,
                &self.pending_damage,
            )
        }
    }

    fn flush(&mut self) -> EncodeResult<Vec<EncodedPacket>> {
        unsafe {
            check(ffi::avcodec_send_frame(self.ctx, ptr::null()))?;
        }
        self.drain()
    }

    fn request_keyframe(&mut self) {
        self.force_keyframe = true;
    }

    fn upload_path(&self) -> Option<UploadPath> {
        self.path
    }
}

impl Drop for FfmpegHwEncoder {
    fn drop(&mut self) {
        self.converter.reset();
        // Drop importers before tearing down the device they borrow.
        self.nv12 = Lazy::Failed;
        self.vpp = Lazy::Failed;
        unsafe {
            if !self.packet.is_null() {
                ffi::av_packet_free(&mut self.packet);
            }
            if !self.sw_frame.is_null() {
                ffi::av_frame_free(&mut self.sw_frame);
            }
            if !self.hw_frame.is_null() {
                ffi::av_frame_free(&mut self.hw_frame);
            }
            if !self.ctx.is_null() {
                ffi::avcodec_free_context(&mut self.ctx);
            }
            if !self.hw_frames.is_null() {
                ffi::av_buffer_unref(&mut self.hw_frames);
            }
            if !self.hw_device.is_null() {
                ffi::av_buffer_unref(&mut self.hw_device);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vaapi_qp_monotonic() {
        assert!(bitrate_kbps_to_vaapi_qp(1_000) > bitrate_kbps_to_vaapi_qp(50_000));
    }

    #[test]
    fn vaapi_qp_distinct_for_stream_quality_bitrates() {
        let low = bitrate_kbps_to_vaapi_qp(8_000);
        let medium = bitrate_kbps_to_vaapi_qp(25_000);
        let high = bitrate_kbps_to_vaapi_qp(50_000);
        let performance = bitrate_kbps_to_vaapi_qp(80_000);
        assert!(low > medium);
        assert!(medium > high);
        assert!(high > performance);
    }

    use crate::convert::color_check::{TestBuffer, encode_frame, red_nv12, red_xrgb};

    /// What to feed the encoder in a hardware colour check.
    #[derive(Clone, Copy)]
    enum Input {
        Xrgb,
        Nv12Gbm,
    }

    /// Encode red through `backend`/`codec`, decode it back, check tags + Y
    /// and that the frame took `want` (skips when the encoder is missing).
    fn hw_color_check(backend: EncoderBackend, codec: RudpCodec, input: Input, want: UploadPath) {
        const W: u32 = 250;
        const H: u32 = 200;
        let cfg = EncoderConfig {
            backend,
            codec,
            width: W,
            height: H,
            fps_hint: 30,
            bitrate_kbps: 8_000,
            gop_secs: 1,
        };
        let node = crate::detect::preferred_render_node("/dev/dri/renderD128", backend);
        let node = node.to_string_lossy().into_owned();
        let mut enc = match FfmpegHwEncoder::open(&cfg, &node) {
            Ok(enc) => enc,
            Err(err) => {
                eprintln!("skipped: {backend:?} {codec:?} unavailable: {err}");
                return;
            }
        };
        // The export lives on the compositor's GPU; on this test that is the
        // integrated (non-NVIDIA) node when there is one.
        let export_node = crate::detect::preferred_render_node(&node, EncoderBackend::Vaapi);
        let export_node = export_node.to_string_lossy().into_owned();
        let frame = match input {
            Input::Xrgb => red_xrgb(W, H),
            Input::Nv12Gbm => red_nv12(W, H, TestBuffer::Gbm(&export_node)),
        };
        encode_frame(&mut enc, W, H, &frame).assert_stream_tags();
        assert_eq!(
            enc.upload_path(),
            Some(want),
            "{backend:?} {codec:?} upload path"
        );
        eprintln!("ok: {backend:?} {codec:?} on {node} via {}", want.as_str());
    }

    /// Needs a VAAPI GPU: `cargo test -p metis-encode -- --ignored hw_color --nocapture`.
    #[test]
    #[ignore = "needs a VAAPI GPU"]
    fn vaapi_hw_color_tags() {
        hw_color_check(
            EncoderBackend::Vaapi,
            RudpCodec::H264,
            Input::Xrgb,
            UploadPath::Cpu,
        );
        hw_color_check(
            EncoderBackend::Vaapi,
            RudpCodec::Hevc,
            Input::Xrgb,
            UploadPath::Cpu,
        );
    }

    /// NV12 export imported as a VA surface (H.264: no copy, no video
    /// processor); HEVC takes the single-copy upload until verified.
    #[test]
    #[ignore = "needs a VAAPI GPU"]
    fn vaapi_hw_color_nv12_zero_copy() {
        hw_color_check(
            EncoderBackend::Vaapi,
            RudpCodec::H264,
            Input::Nv12Gbm,
            UploadPath::ZeroCopy,
        );
        hw_color_check(
            EncoderBackend::Vaapi,
            RudpCodec::Hevc,
            Input::Nv12Gbm,
            UploadPath::Upload,
        );
    }

    #[test]
    fn nv12_export_layout_pads_to_macroblocks() {
        let l = crate::Nv12ExportLayout::new(1366, 768);
        assert_eq!((l.surface_width, l.surface_height), (1376, 768));
        assert_eq!((l.uv_width, l.uv_height), (688, 384));
        assert_eq!(l.buffer_height, 768 + 384);
        let l = crate::Nv12ExportLayout::new(1920, 1080);
        assert_eq!((l.surface_width, l.surface_height), (1920, 1088));
        assert_eq!(l.uv_offset(2048), 2048 * 1088);
        assert_eq!(l.required_len(2048, 2048 * 1088), 2048 * (1088 + 544));
        let l = crate::Nv12ExportLayout::new(2560, 1080);
        assert_eq!((l.surface_width, l.surface_height), (2560, 1088));
        assert_eq!((l.uv_width, l.uv_height), (1280, 544));
        let l = crate::Nv12ExportLayout::new(3840, 2160);
        assert_eq!((l.surface_width, l.surface_height), (3840, 2160));
        assert_eq!(l.buffer_height, 2160 + 1080);
        let l = crate::Nv12ExportLayout::new(1, 1);
        assert_eq!(
            (l.surface_width, l.surface_height, l.uv_height),
            (16, 16, 8)
        );
    }

    /// Needs an NVIDIA GPU: `cargo test -p metis-encode -- --ignored hw_color --nocapture`.
    #[test]
    #[ignore = "needs an NVENC GPU"]
    fn nvenc_hw_color_tags() {
        hw_color_check(
            EncoderBackend::Nvenc,
            RudpCodec::H264,
            Input::Xrgb,
            UploadPath::Cpu,
        );
        hw_color_check(
            EncoderBackend::Nvenc,
            RudpCodec::Hevc,
            Input::Xrgb,
            UploadPath::Cpu,
        );
    }

    /// NV12 export uploaded once to CUDA (no swscale).
    #[test]
    #[ignore = "needs an NVENC GPU"]
    fn nvenc_hw_color_nv12_upload() {
        hw_color_check(
            EncoderBackend::Nvenc,
            RudpCodec::H264,
            Input::Nv12Gbm,
            UploadPath::Upload,
        );
        hw_color_check(
            EncoderBackend::Nvenc,
            RudpCodec::Hevc,
            Input::Nv12Gbm,
            UploadPath::Upload,
        );
    }
}
