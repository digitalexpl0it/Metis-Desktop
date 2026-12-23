//! FFmpeg software H.264 / HEVC / AV1 decode → packed RGBA8 (pooled).

use std::ffi::CString;
use std::ptr;
use std::sync::Once;

use ffmpeg_next::ffi;
use metis_encode::RudpCodec;

use crate::VideoDecoder;
use crate::rgba::RgbaConverter;
use crate::types::{DecodeError, DecodeResult, DecodedFrame, DecoderBackend, DecoderInfo};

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

fn decoder_name(codec: RudpCodec) -> &'static str {
    match codec {
        RudpCodec::H264 => "h264",
        RudpCodec::Hevc => "hevc",
        RudpCodec::Av1 => "av1",
    }
}

pub struct FfmpegSoftDecoder {
    info: DecoderInfo,
    ctx: *mut ffi::AVCodecContext,
    packet: *mut ffi::AVPacket,
    frame: *mut ffi::AVFrame,
    rgba: RgbaConverter,
}

// Safety: decoder is used from a single Tokio/worker thread.
unsafe impl Send for FfmpegSoftDecoder {}

impl FfmpegSoftDecoder {
    pub fn open(codec: RudpCodec, width: u32, height: u32) -> DecodeResult<Self> {
        ensure_ffmpeg();
        let width = width.max(1) as i32;
        let height = height.max(1) as i32;
        let name = decoder_name(codec);
        let c_name = CString::new(name).map_err(|e| DecodeError::InvalidInput(e.to_string()))?;

        unsafe {
            let codec_ptr = ffi::avcodec_find_decoder_by_name(c_name.as_ptr());
            if codec_ptr.is_null() {
                return Err(DecodeError::Unavailable(format!(
                    "FFmpeg decoder `{name}` not found"
                )));
            }

            let ctx = ffi::avcodec_alloc_context3(codec_ptr);
            if ctx.is_null() {
                return Err(DecodeError::Ffmpeg("avcodec_alloc_context3 failed".into()));
            }
            (*ctx).width = width;
            (*ctx).height = height;
            (*ctx).pix_fmt = ffi::AVPixelFormat::AV_PIX_FMT_YUV420P;
            (*ctx).thread_count = 2;

            if let Err(err) = check(ffi::avcodec_open2(ctx, codec_ptr, ptr::null_mut())) {
                ffi::avcodec_free_context(&mut (ctx as *mut _));
                return Err(err);
            }

            let packet = ffi::av_packet_alloc();
            let frame = ffi::av_frame_alloc();
            if packet.is_null() || frame.is_null() {
                if !packet.is_null() {
                    ffi::av_packet_free(&mut (packet as *mut _));
                }
                if !frame.is_null() {
                    ffi::av_frame_free(&mut (frame as *mut _));
                }
                ffi::avcodec_free_context(&mut (ctx as *mut _));
                return Err(DecodeError::Ffmpeg("alloc frame/packet failed".into()));
            }

            Ok(Self {
                info: DecoderInfo {
                    backend: DecoderBackend::Soft,
                    codec,
                    decoder_name: name.to_string(),
                    width: width as u32,
                    height: height as u32,
                },
                ctx,
                packet,
                frame,
                rgba: RgbaConverter::new(),
            })
        }
    }

    fn take_decoded(&mut self) -> DecodeResult<Option<DecodedFrame>> {
        unsafe {
            loop {
                let ret = ffi::avcodec_receive_frame(self.ctx, self.frame);
                if ret == ffi::AVERROR(ffi::EAGAIN) || ret == ffi::AVERROR_EOF {
                    return Ok(None);
                }
                check(ret)?;
                if (*self.frame).width <= 0 || (*self.frame).height <= 0 {
                    ffi::av_frame_unref(self.frame);
                    continue;
                }
                let frame = self.rgba.convert(self.frame);
                if let Ok(f) = &frame {
                    self.info.width = f.width;
                    self.info.height = f.height;
                }
                ffi::av_frame_unref(self.frame);
                return frame.map(|f| Some(DecodedFrame::Rgba(f)));
            }
        }
    }
}

impl VideoDecoder for FfmpegSoftDecoder {
    fn info(&self) -> &DecoderInfo {
        &self.info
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

impl Drop for FfmpegSoftDecoder {
    fn drop(&mut self) {
        unsafe {
            if !self.frame.is_null() {
                ffi::av_frame_free(&mut self.frame);
            }
            if !self.packet.is_null() {
                ffi::av_packet_free(&mut self.packet);
            }
            if !self.ctx.is_null() {
                ffi::avcodec_free_context(&mut self.ctx);
            }
        }
    }
}
