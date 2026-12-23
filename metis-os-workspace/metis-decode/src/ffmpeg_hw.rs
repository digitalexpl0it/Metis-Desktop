//! FFmpeg VAAPI / NVDEC (cuvid) decode.
//!
//! With zero-copy enabled ([`VideoDecoder::set_zero_copy`]), VAAPI surfaces
//! are exported as DRM PRIME dmabufs ([`DecodedFrame::Dmabuf`]) for the
//! presenter to import directly. Otherwise — NVDEC, export failure, or
//! zero-copy off — surfaces are downloaded with `av_hwframe_transfer_data`
//! and converted to pooled RGBA ([`DecodedFrame::Rgba`]).

use std::ffi::CString;
use std::path::Path;
use std::ptr;
use std::sync::Once;

use ffmpeg_next::ffi;
use ffmpeg_next::format::Pixel;
use metis_encode::RudpCodec;

use crate::VideoDecoder;
use crate::drm::{self, FrameHold};
use crate::rgba::RgbaConverter;
use crate::types::{
    DecodeError, DecodeResult, DecodedFrame, DecoderBackend, DecoderInfo, DmabufFrame,
};

static FFMPEG_INIT: Once = Once::new();

fn ensure_ffmpeg() {
    FFMPEG_INIT.call_once(|| {
        ffmpeg_next::init().ok();
    });
}

fn ffmpeg_err(code: i32) -> DecodeError {
    DecodeError::Ffmpeg(format!("libav error {code}"))
}

fn check(code: i32) -> DecodeResult<()> {
    if code < 0 {
        Err(ffmpeg_err(code))
    } else {
        Ok(())
    }
}

/// FFmpeg decoders to try. VAAPI and NVDEC are hwaccels of the native
/// decoders (there is no `h264_vaapi` / `h264_nvdec` *decoder*); `*_cuvid`
/// is NVIDIA's standalone wrapper, kept as the NVDEC fallback.
fn hw_decoder_names(backend: DecoderBackend, codec: RudpCodec) -> &'static [&'static str] {
    match (backend, codec) {
        (DecoderBackend::Vaapi, RudpCodec::H264) => &["h264"],
        (DecoderBackend::Vaapi, RudpCodec::Hevc) => &["hevc"],
        (DecoderBackend::Vaapi, RudpCodec::Av1) => &["av1"],
        (DecoderBackend::Nvdec, RudpCodec::H264) => &["h264", "h264_cuvid"],
        (DecoderBackend::Nvdec, RudpCodec::Hevc) => &["hevc", "hevc_cuvid"],
        (DecoderBackend::Nvdec, RudpCodec::Av1) => &["av1", "av1_cuvid"],
        _ => &[],
    }
}

/// HUD / log label: `h264` + VAAPI → `h264_vaapi`; wrappers keep their name.
fn decoder_label(name: &str, backend: DecoderBackend) -> String {
    match backend {
        _ if name.contains('_') => name.to_string(),
        DecoderBackend::Vaapi => format!("{name}_vaapi"),
        DecoderBackend::Nvdec => format!("{name}_nvdec"),
        DecoderBackend::Auto | DecoderBackend::Soft => name.to_string(),
    }
}

/// Whether `codec` can decode on a `device_type` device context.
///
/// # Safety
/// `codec` must be a valid `AVCodec` pointer.
unsafe fn supports_hw_device(codec: *const ffi::AVCodec, device_type: ffi::AVHWDeviceType) -> bool {
    let method = ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32;
    (0..)
        .map_while(|i| {
            // SAFETY: valid codec; returns null past the last config.
            let cfg = unsafe { ffi::avcodec_get_hw_config(codec, i) };
            (!cfg.is_null()).then_some(cfg)
        })
        // SAFETY: non-null config from FFmpeg.
        .any(|cfg| unsafe { (*cfg).device_type == device_type && (*cfg).methods & method != 0 })
}

fn hw_device_type(backend: DecoderBackend) -> DecodeResult<ffi::AVHWDeviceType> {
    match backend {
        DecoderBackend::Vaapi => Ok(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI),
        DecoderBackend::Nvdec => Ok(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA),
        DecoderBackend::Auto | DecoderBackend::Soft => Err(DecodeError::InvalidInput(
            "hw decoder requires Vaapi or Nvdec backend".into(),
        )),
    }
}

fn hw_pix_fmt(backend: DecoderBackend) -> DecodeResult<ffi::AVPixelFormat> {
    match backend {
        DecoderBackend::Vaapi => Ok(Pixel::VAAPI.into()),
        DecoderBackend::Nvdec => Ok(Pixel::CUDA.into()),
        DecoderBackend::Auto | DecoderBackend::Soft => Err(DecodeError::InvalidInput(
            "hw decoder requires Vaapi or Nvdec backend".into(),
        )),
    }
}

/// Surfaces the presenter may hold beyond the decoder's own reference set
/// (queued + on screen + previous), so the pool never recycles one in use.
const EXTRA_HW_FRAMES: i32 = 4;
/// Consecutive dmabuf export failures before latching the download path.
const MAX_MAP_FAILURES: u32 = 3;

/// Prefer the hardware pixel format stored in `AVCodecContext.opaque`.
unsafe extern "C" fn get_hw_format(
    ctx: *mut ffi::AVCodecContext,
    pix_fmts: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    // SAFETY: FFmpeg invokes this with a live codec context and a
    // `AV_PIX_FMT_NONE`-terminated format list; `opaque` is our boxed format.
    unsafe {
        if ctx.is_null() || pix_fmts.is_null() || (*ctx).opaque.is_null() {
            return ffi::AVPixelFormat::AV_PIX_FMT_NONE;
        }
        let want = *((*ctx).opaque as *const ffi::AVPixelFormat);
        let mut p = pix_fmts;
        while *p != ffi::AVPixelFormat::AV_PIX_FMT_NONE {
            if *p == want {
                return want;
            }
            p = p.add(1);
        }
        ffi::AVPixelFormat::AV_PIX_FMT_NONE
    }
}

pub struct FfmpegHwDecoder {
    info: DecoderInfo,
    ctx: *mut ffi::AVCodecContext,
    hw_device: *mut ffi::AVBufferRef,
    /// Boxed `AVPixelFormat` pointed at by `ctx.opaque` for `get_format`.
    opaque_fmt: *mut ffi::AVPixelFormat,
    packet: *mut ffi::AVPacket,
    hw_frame: *mut ffi::AVFrame,
    sw_frame: *mut ffi::AVFrame,
    rgba: RgbaConverter,
    /// Export VAAPI surfaces as dmabufs instead of downloading them.
    zero_copy: bool,
    map_failures: u32,
}

// Safety: decoder is used from a single Tokio/worker thread.
unsafe impl Send for FfmpegHwDecoder {}

impl FfmpegHwDecoder {
    /// Try to open a hardware decoder for `backend` on `device` (VAAPI render
    /// node path, or `None` for CUDA default).
    pub fn try_open(
        backend: DecoderBackend,
        device: Option<&Path>,
        codec: RudpCodec,
        width: u32,
        height: u32,
    ) -> DecodeResult<Self> {
        ensure_ffmpeg();
        let width_i = width.max(1) as i32;
        let height_i = height.max(1) as i32;
        let names = hw_decoder_names(backend, codec);
        if names.is_empty() {
            return Err(DecodeError::InvalidInput(format!(
                "no HW decoder names for {backend:?}/{codec:?}"
            )));
        }

        let mut last_err = DecodeError::Unavailable("no HW decoder candidates".into());
        for name in names {
            match Self::try_open_named(backend, device, codec, name, width_i, height_i) {
                Ok(dec) => return Ok(dec),
                Err(err) => {
                    tracing::debug!(%name, %err, "metis-decode: HW decoder candidate failed");
                    last_err = err;
                }
            }
        }
        Err(last_err)
    }

    fn try_open_named(
        backend: DecoderBackend,
        device: Option<&Path>,
        codec: RudpCodec,
        name: &str,
        width: i32,
        height: i32,
    ) -> DecodeResult<Self> {
        let c_name = CString::new(name).map_err(|e| DecodeError::InvalidInput(e.to_string()))?;
        let device_type = hw_device_type(backend)?;
        let pix_fmt = hw_pix_fmt(backend)?;

        unsafe {
            let codec_ptr = ffi::avcodec_find_decoder_by_name(c_name.as_ptr());
            if codec_ptr.is_null() {
                return Err(DecodeError::Unavailable(format!(
                    "FFmpeg decoder `{name}` not found"
                )));
            }
            if !supports_hw_device(codec_ptr, device_type) {
                return Err(DecodeError::Unavailable(format!(
                    "FFmpeg decoder `{name}` has no {backend:?} hwaccel"
                )));
            }

            let mut hw_device: *mut ffi::AVBufferRef = ptr::null_mut();
            let device_cstr = match (backend, device) {
                (DecoderBackend::Vaapi, Some(path)) => {
                    let s = path
                        .to_str()
                        .ok_or_else(|| DecodeError::InvalidInput("device path not UTF-8".into()))?;
                    Some(CString::new(s).map_err(|e| DecodeError::InvalidInput(e.to_string()))?)
                }
                _ => None,
            };
            let open_path = device_cstr
                .as_ref()
                .map(|c| c.as_ptr())
                .unwrap_or(ptr::null());
            let err = ffi::av_hwdevice_ctx_create(
                &mut hw_device,
                device_type,
                open_path,
                ptr::null_mut(),
                0,
            );
            if err < 0 {
                let hint = device
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "default".into());
                return Err(DecodeError::Unavailable(format!(
                    "hwdevice_ctx_create({name}) failed ({err}); check drivers / device {hint}"
                )));
            }

            let ctx = ffi::avcodec_alloc_context3(codec_ptr);
            if ctx.is_null() {
                ffi::av_buffer_unref(&mut hw_device);
                return Err(DecodeError::Ffmpeg("avcodec_alloc_context3 failed".into()));
            }

            (*ctx).width = width;
            (*ctx).height = height;
            // HW decoders generally dislike frame threading.
            (*ctx).thread_count = 1;
            (*ctx).hw_device_ctx = ffi::av_buffer_ref(hw_device);
            if backend == DecoderBackend::Vaapi {
                (*ctx).extra_hw_frames = EXTRA_HW_FRAMES;
            }

            let opaque_fmt = Box::into_raw(Box::new(pix_fmt));
            (*ctx).opaque = opaque_fmt as *mut _;
            (*ctx).get_format = Some(get_hw_format);

            if let Err(err) = check(ffi::avcodec_open2(ctx, codec_ptr, ptr::null_mut())) {
                (*ctx).opaque = ptr::null_mut();
                drop(Box::from_raw(opaque_fmt));
                ffi::avcodec_free_context(&mut (ctx as *mut _));
                ffi::av_buffer_unref(&mut hw_device);
                return Err(err);
            }

            let packet = ffi::av_packet_alloc();
            let hw_frame = ffi::av_frame_alloc();
            let sw_frame = ffi::av_frame_alloc();
            if packet.is_null() || hw_frame.is_null() || sw_frame.is_null() {
                if !packet.is_null() {
                    ffi::av_packet_free(&mut (packet as *mut _));
                }
                if !hw_frame.is_null() {
                    ffi::av_frame_free(&mut (hw_frame as *mut _));
                }
                if !sw_frame.is_null() {
                    ffi::av_frame_free(&mut (sw_frame as *mut _));
                }
                (*ctx).opaque = ptr::null_mut();
                drop(Box::from_raw(opaque_fmt));
                ffi::avcodec_free_context(&mut (ctx as *mut _));
                ffi::av_buffer_unref(&mut hw_device);
                return Err(DecodeError::Ffmpeg("alloc frame/packet failed".into()));
            }

            Ok(Self {
                info: DecoderInfo {
                    backend,
                    codec,
                    decoder_name: decoder_label(name, backend),
                    width: width as u32,
                    height: height as u32,
                },
                ctx,
                hw_device,
                opaque_fmt,
                packet,
                hw_frame,
                sw_frame,
                rgba: RgbaConverter::new(),
                zero_copy: false,
                map_failures: 0,
            })
        }
    }

    /// Export the decoded surface in `hw_frame` as a DRM PRIME dmabuf.
    ///
    /// # Safety
    /// `self.hw_frame` must hold a decoded VAAPI frame.
    unsafe fn map_dmabuf(&self) -> DecodeResult<DmabufFrame> {
        unsafe {
            let mut drm_frame = ffi::av_frame_alloc();
            if drm_frame.is_null() {
                return Err(DecodeError::Ffmpeg("av_frame_alloc failed".into()));
            }
            (*drm_frame).format = ffi::AVPixelFormat::AV_PIX_FMT_DRM_PRIME as i32;
            let ret =
                ffi::av_hwframe_map(drm_frame, self.hw_frame, ffi::AV_HWFRAME_MAP_READ as i32);
            if ret < 0 {
                ffi::av_frame_free(&mut drm_frame);
                return Err(DecodeError::Unavailable(format!(
                    "av_hwframe_map(DRM_PRIME) failed ({ret})"
                )));
            }
            // The mapped frame references the VAAPI surface and owns the fds.
            let hold = FrameHold::new(drm_frame);
            let desc = (*drm_frame).data[0] as *const ffi::AVDRMFrameDescriptor;
            if desc.is_null() {
                return Err(DecodeError::Unavailable(
                    "DRM_PRIME frame has no descriptor".into(),
                ));
            }
            let parsed = drm::parse_layout(&drm::layout_from_descriptor(&*desc)?)?;
            let (w, h) = ((*self.hw_frame).width, (*self.hw_frame).height);
            let pts = (*self.hw_frame).pts;
            Ok(DmabufFrame {
                fourcc: parsed.fourcc,
                modifier: parsed.modifier,
                width: u32::try_from(w).unwrap_or(0),
                height: u32::try_from(h).unwrap_or(0),
                pts_us: if pts == ffi::AV_NOPTS_VALUE { 0 } else { pts },
                color: drm::color_info(self.hw_frame),
                planes: parsed.planes(),
                _hold: hold,
            })
        }
    }

    fn take_decoded(&mut self) -> DecodeResult<Option<DecodedFrame>> {
        unsafe {
            let ret = ffi::avcodec_receive_frame(self.ctx, self.hw_frame);
            if ret == ffi::AVERROR(ffi::EAGAIN) || ret == ffi::AVERROR_EOF {
                return Ok(None);
            }
            check(ret)?;
            let (w, h) = ((*self.hw_frame).width, (*self.hw_frame).height);
            if w > 0 && h > 0 {
                self.info.width = w as u32;
                self.info.height = h as u32;
            }

            if self.zero_copy && !(*self.hw_frame).hw_frames_ctx.is_null() {
                match self.map_dmabuf() {
                    Ok(frame) => {
                        self.map_failures = 0;
                        ffi::av_frame_unref(self.hw_frame);
                        return Ok(Some(DecodedFrame::Dmabuf(frame)));
                    }
                    Err(err) => {
                        self.map_failures += 1;
                        if self.map_failures >= MAX_MAP_FAILURES {
                            self.zero_copy = false;
                            tracing::warn!(
                                %err,
                                decoder = %self.info.decoder_name,
                                "metis-decode: dmabuf export keeps failing — using CPU download"
                            );
                        } else {
                            tracing::debug!(%err, "metis-decode: dmabuf export failed; downloading");
                        }
                    }
                }
            }

            if (*self.hw_frame).hw_frames_ctx.is_null() {
                // The hwaccel handed back a software frame (e.g. it bailed on
                // an unsupported profile): convert it as-is.
                let frame = self.rgba.convert(self.hw_frame);
                ffi::av_frame_unref(self.hw_frame);
                return frame.map(|f| Some(DecodedFrame::Rgba(f)));
            }
            ffi::av_frame_unref(self.sw_frame);
            let xfer = ffi::av_hwframe_transfer_data(self.sw_frame, self.hw_frame, 0);
            if xfer < 0 {
                ffi::av_frame_unref(self.hw_frame);
                return Err(DecodeError::Ffmpeg(format!(
                    "av_hwframe_transfer_data failed ({xfer})"
                )));
            }
            (*self.sw_frame).pts = (*self.hw_frame).pts;
            let frame = self.rgba.convert(self.sw_frame);
            ffi::av_frame_unref(self.sw_frame);
            ffi::av_frame_unref(self.hw_frame);
            frame.map(|f| Some(DecodedFrame::Rgba(f)))
        }
    }
}

impl VideoDecoder for FfmpegHwDecoder {
    fn info(&self) -> &DecoderInfo {
        &self.info
    }

    fn set_zero_copy(&mut self, enabled: bool) {
        self.zero_copy = enabled && self.info.backend == DecoderBackend::Vaapi;
        self.map_failures = 0;
    }

    fn zero_copy(&self) -> bool {
        self.zero_copy
    }

    fn push_au(&mut self, data: &[u8]) -> DecodeResult<Option<DecodedFrame>> {
        if data.is_empty() {
            return Ok(None);
        }
        unsafe {
            ffi::av_packet_unref(self.packet);
            check(ffi::av_new_packet(self.packet, data.len() as i32))?;
            ptr::copy_nonoverlapping(data.as_ptr(), (*self.packet).data, data.len());
            (*self.packet).pts = ffi::AV_NOPTS_VALUE;

            let send = ffi::avcodec_send_packet(self.ctx, self.packet);
            if send == ffi::AVERROR(ffi::EAGAIN) {
                let _ = self.take_decoded()?;
                check(ffi::avcodec_send_packet(self.ctx, self.packet))?;
            } else {
                check(send)?;
            }
            self.take_decoded()
        }
    }

    fn flush(&mut self) -> DecodeResult<Vec<DecodedFrame>> {
        unsafe {
            check(ffi::avcodec_send_packet(self.ctx, ptr::null()))?;
        }
        let mut out = Vec::new();
        while let Some(frame) = self.take_decoded()? {
            out.push(frame);
        }
        Ok(out)
    }
}

impl Drop for FfmpegHwDecoder {
    fn drop(&mut self) {
        unsafe {
            if !self.sw_frame.is_null() {
                ffi::av_frame_free(&mut self.sw_frame);
            }
            if !self.hw_frame.is_null() {
                ffi::av_frame_free(&mut self.hw_frame);
            }
            if !self.packet.is_null() {
                ffi::av_packet_free(&mut self.packet);
            }
            if !self.ctx.is_null() {
                (*self.ctx).opaque = ptr::null_mut();
                (*self.ctx).get_format = None;
                ffi::avcodec_free_context(&mut self.ctx);
            }
            if !self.opaque_fmt.is_null() {
                drop(Box::from_raw(self.opaque_fmt));
                self.opaque_fmt = ptr::null_mut();
            }
            if !self.hw_device.is_null() {
                ffi::av_buffer_unref(&mut self.hw_device);
            }
        }
    }
}
