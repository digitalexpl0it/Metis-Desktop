//! Shared FFmpeg plumbing for the hardware and software encoders.
//!
//! Frame path: `mmap` the LINEAR dmabuf (bracketed by `DMA_BUF_IOCTL_SYNC`) →
//! swscale into a caller-provided CPU frame (NV12 for VAAPI / NVENC upload,
//! YUV420P for software encoders), or for NV12 exports a no-copy `AVFrame`
//! view for a single hardware upload; plus packet draining. Also owns the
//! stream colour description every encoder writes into its bitstream.

use std::os::fd::{AsRawFd, BorrowedFd};
use std::ptr;
use std::sync::Once;

use ffmpeg_next::ffi;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::software::scaling::{context::Context as SwsContext, flag::Flags as SwsFlags};

use crate::DamageRect;
use crate::types::{EncodeError, EncodeInput, EncodeResult, EncodedPacket, RudpCodec};

static FFMPEG_INIT: Once = Once::new();

pub(crate) fn ensure_ffmpeg() {
    FFMPEG_INIT.call_once(|| {
        ffmpeg_next::init().ok();
    });
}

pub(crate) fn ffmpeg_err(code: i32) -> EncodeError {
    EncodeError::Ffmpeg(format!("libav error {code}"))
}

pub(crate) fn check(code: i32) -> EncodeResult<()> {
    if code < 0 {
        Err(ffmpeg_err(code))
    } else {
        Ok(())
    }
}

pub(crate) fn pixel_as_i32(pixel: Pixel) -> i32 {
    ffi::AVPixelFormat::from(pixel) as i32
}

/// Colour description written into every Metis Remote bitstream (H.264/HEVC
/// VUI, AV1 sequence header): sRGB desktop pixels (BT.709 primaries, sRGB
/// transfer) converted to YUV with the BT.601 matrix in limited range. Every
/// RGB→YUV step (swscale, `scale_vaapi`) is pinned to the same matrix/range
/// so the tags stay true. Clients mirror this in `docs/RUDP_CLIENT.md`.
pub(crate) const STREAM_PRIMARIES: ffi::AVColorPrimaries = ffi::AVColorPrimaries::AVCOL_PRI_BT709;
pub(crate) const STREAM_TRANSFER: ffi::AVColorTransferCharacteristic =
    ffi::AVColorTransferCharacteristic::AVCOL_TRC_IEC61966_2_1;
pub(crate) const STREAM_MATRIX: ffi::AVColorSpace = ffi::AVColorSpace::AVCOL_SPC_SMPTE170M;
pub(crate) const STREAM_RANGE: ffi::AVColorRange = ffi::AVColorRange::AVCOL_RANGE_MPEG;
/// `scale_vaapi` options matching [`STREAM_MATRIX`] / [`STREAM_RANGE`].
pub(crate) const VAAPI_VPP_COLOR_ARGS: &str = "out_color_matrix=smpte170m:out_range=limited";

/// Tag an encoder context with the stream colour description (before open).
///
/// # Safety
/// `ctx` must be a valid, not-yet-opened `AVCodecContext`.
pub(crate) unsafe fn tag_stream_color_ctx(ctx: *mut ffi::AVCodecContext) {
    unsafe {
        (*ctx).color_primaries = STREAM_PRIMARIES;
        (*ctx).color_trc = STREAM_TRANSFER;
        (*ctx).colorspace = STREAM_MATRIX;
        (*ctx).color_range = STREAM_RANGE;
    }
}

/// Tag a frame about to be submitted (hwframe transfers drop frame props).
///
/// # Safety
/// `frame` must be a valid `AVFrame`.
pub(crate) unsafe fn tag_stream_color_frame(frame: *mut ffi::AVFrame) {
    unsafe {
        (*frame).color_primaries = STREAM_PRIMARIES;
        (*frame).color_trc = STREAM_TRANSFER;
        (*frame).colorspace = STREAM_MATRIX;
        (*frame).color_range = STREAM_RANGE;
    }
}

/// Pin an RGB→YUV swscale context to [`STREAM_MATRIX`] / [`STREAM_RANGE`]
/// instead of relying on the library default.
///
/// # Safety
/// `sws` must be a valid swscale context with an RGB source.
unsafe fn pin_sws_stream_color(sws: *mut ffi::SwsContext) -> EncodeResult<()> {
    unsafe {
        let coeffs = ffi::sws_getCoefficients(ffi::SWS_CS_ITU601);
        // srcRange 1 = full-range RGB, dstRange 0 = limited YUV; neutral
        // brightness / contrast / saturation (16.16 fixed point).
        let rc = ffi::sws_setColorspaceDetails(sws, coeffs, 1, coeffs, 0, 0, 1 << 16, 1 << 16);
        if rc < 0 {
            return Err(EncodeError::Ffmpeg(format!(
                "sws_setColorspaceDetails(BT.601 limited) failed ({rc})"
            )));
        }
    }
    Ok(())
}

/// `DRM_FORMAT_NV12` ('NV12'): Y plane + interleaved CbCr plane at half
/// resolution. The compositor's NV12 export already holds BT.601 limited YUV.
pub const DRM_FORMAT_NV12: u32 = 0x3231_564E;

/// Width / height padding of the NV12 export (H.264 macroblock). VAAPI
/// encoders read whole macroblocks past the visible frame, and Intel iHD only
/// accepts an imported surface of exactly the macroblock-aligned size with
/// CbCr directly after it — larger padding hangs the video engine (seen on
/// iHD 26.1, Comet Lake). The encoder crops back to the real size.
pub const NV12_EXPORT_ROW_ALIGN: u32 = 16;

/// Layout of the compositor's NV12 export: one single-plane `R8` LINEAR
/// buffer, `buffer_width × buffer_height` bytes, holding a padded
/// `surface_width × surface_height` Y plane at offset 0 and the interleaved
/// CbCr plane at `pitch × surface_height`. Padding repeats the edge pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nv12ExportLayout {
    /// Padded luma size (also the VA surface size).
    pub surface_width: u32,
    pub surface_height: u32,
    /// R8 buffer width in bytes (= `surface_width`).
    pub buffer_width: u32,
    /// R8 buffer rows: padded Y rows + padded CbCr rows.
    pub buffer_height: u32,
    /// CbCr plane size in GR88 texels (half the padded luma size).
    pub uv_width: u32,
    pub uv_height: u32,
}

impl Nv12ExportLayout {
    pub fn new(width: u32, height: u32) -> Self {
        let align = |v: u32| v.max(1).div_ceil(NV12_EXPORT_ROW_ALIGN) * NV12_EXPORT_ROW_ALIGN;
        let (surface_width, surface_height) = (align(width), align(height));
        Self {
            surface_width,
            surface_height,
            buffer_width: surface_width,
            buffer_height: surface_height + surface_height / 2,
            uv_width: surface_width / 2,
            uv_height: surface_height / 2,
        }
    }

    /// First CbCr row of the R8 buffer.
    pub fn uv_row(&self) -> u32 {
        self.surface_height
    }

    /// Byte offset of the CbCr plane for a buffer with `pitch` bytes per row.
    pub fn uv_offset(&self, pitch: u32) -> u64 {
        u64::from(pitch) * u64::from(self.surface_height)
    }

    /// Bytes the padded surface needs in a buffer with `pitch` bytes per row
    /// and the CbCr plane at `uv_offset`.
    pub fn required_len(&self, pitch: u64, uv_offset: u64) -> u64 {
        let y_end = pitch * u64::from(self.surface_height);
        let uv_end = uv_offset + pitch * u64::from(self.uv_height);
        y_end.max(uv_end)
    }
}

/// DRM fourcc → FFmpeg software pixel format (little-endian hosts).
pub(crate) fn fourcc_to_sw_pixel(fourcc: u32) -> Option<Pixel> {
    match fourcc {
        DRM_FORMAT_NV12 => Some(Pixel::NV12),
        // DRM_FORMAT_XRGB8888 ('XR24') → B,G,R,X in memory (FFmpeg BGR0 / BGRZ)
        0x3432_5258 => Some(Pixel::BGRZ),
        // DRM_FORMAT_ARGB8888 ('AR24')
        0x3432_5241 => Some(Pixel::BGRA),
        // DRM_FORMAT_XBGR8888 ('XB24') → R,G,B,X (FFmpeg RGB0 / RGBZ)
        0x3432_4258 => Some(Pixel::RGBZ),
        // DRM_FORMAT_ABGR8888 ('AB24')
        0x3432_4241 => Some(Pixel::RGBA),
        _ => None,
    }
}

pub(crate) fn modifier_is_linear(modifier: u64) -> bool {
    // DRM_FORMAT_MOD_LINEAR == 0. `Invalid` (!0) and tiled layouts are not mmap-safe.
    modifier == 0
}

// linux/dma-buf.h
const DMA_BUF_SYNC_READ: u64 = 1 << 0;
const DMA_BUF_SYNC_START: u64 = 0;
const DMA_BUF_SYNC_END: u64 = 1 << 2;
/// `_IOW('b', 0, struct dma_buf_sync)`.
const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;

#[repr(C)]
struct DmaBufSync {
    flags: u64,
}

fn dma_buf_sync(fd: BorrowedFd<'_>, flags: u64) {
    let arg = DmaBufSync { flags };
    loop {
        // SAFETY: valid fd + correctly sized argument for DMA_BUF_IOCTL_SYNC.
        let rc = unsafe { libc::ioctl(fd.as_raw_fd(), DMA_BUF_IOCTL_SYNC as _, &arg) };
        if rc == 0 {
            return;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted {
            // Not fatal: older kernels / non-dmabuf fds simply skip cache sync.
            tracing::trace!(%err, "metis-encode: DMA_BUF_IOCTL_SYNC failed");
            return;
        }
    }
}

/// Size of the dmabuf behind `fd` (dmabufs support `SEEK_END`), if known.
pub(crate) fn dmabuf_size(fd: BorrowedFd<'_>) -> Option<usize> {
    // SAFETY: lseek on a valid fd; dmabuf offsets are not shared state we rely on.
    let end = unsafe { libc::lseek(fd.as_raw_fd(), 0, libc::SEEK_END) };
    if end <= 0 {
        return None;
    }
    // Restore offset (mmap ignores it, but keep the fd tidy).
    unsafe {
        libc::lseek(fd.as_raw_fd(), 0, libc::SEEK_SET);
    }
    usize::try_from(end).ok()
}

/// True when both fds refer to the same open file (e.g. `dup`s of one dmabuf).
pub(crate) fn same_file(a: BorrowedFd<'_>, b: BorrowedFd<'_>) -> bool {
    if a.as_raw_fd() == b.as_raw_fd() {
        return true;
    }
    let stat = |fd: BorrowedFd<'_>| {
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: fstat on a valid fd into a correctly sized buffer.
        let rc = unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) };
        // SAFETY: fstat succeeded, so `st` is initialised.
        (rc == 0).then(|| unsafe { st.assume_init() })
    };
    match (stat(a), stat(b)) {
        (Some(x), Some(y)) => x.st_dev == y.st_dev && x.st_ino == y.st_ino,
        _ => false,
    }
}

/// One plane of a validated CPU-readable frame (byte offset into the mapping).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlaneLayout {
    pub offset: usize,
    pub stride: usize,
}

/// A validated LINEAR frame: one dmabuf holding every plane.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameLayout<'a> {
    pub sw_pix: Pixel,
    pub fd: BorrowedFd<'a>,
    /// XRGB: one plane. NV12: Y then interleaved CbCr.
    pub planes: [PlaneLayout; 2],
    pub plane_count: usize,
    pub map_len: usize,
}

/// Validate `input` for a CPU read: size, LINEAR, supported fourcc, plane
/// layout and that every plane fits inside the dmabuf.
pub(crate) fn validate_input<'a>(
    input: &EncodeInput<'a>,
    enc_width: u32,
    enc_height: u32,
) -> EncodeResult<FrameLayout<'a>> {
    if input.width != enc_width || input.height != enc_height {
        return Err(EncodeError::InvalidInput(format!(
            "frame {}x{} does not match encoder {enc_width}x{enc_height}",
            input.width, input.height,
        )));
    }
    if !modifier_is_linear(input.modifier) {
        return Err(EncodeError::InvalidInput(format!(
            "dmabuf modifier 0x{:x} is not LINEAR — refusing CPU read",
            input.modifier
        )));
    }
    let sw_pix = fourcc_to_sw_pixel(input.fourcc).ok_or_else(|| {
        EncodeError::InvalidInput(format!("unsupported dmabuf fourcc 0x{:08x}", input.fourcc))
    })?;
    let fd = *input
        .fds
        .first()
        .ok_or_else(|| EncodeError::InvalidInput("no dmabuf planes".into()))?;
    let width = input.width as usize;
    let height = input.height as usize;
    let plane = |i: usize| PlaneLayout {
        offset: input.offsets.get(i).copied().unwrap_or(0) as usize,
        stride: input
            .strides
            .get(i)
            .copied()
            .unwrap_or(if i == 0 { input.stride } else { 0 }) as usize,
    };
    let end = |p: PlaneLayout, rows: usize| {
        p.stride
            .checked_mul(rows)
            .and_then(|n| n.checked_add(p.offset))
            .ok_or_else(|| EncodeError::InvalidInput("frame size overflow".into()))
    };

    let (planes, plane_count, map_len) = if sw_pix == Pixel::NV12 {
        if input.offsets.len() < 2 || input.strides.len() < 2 {
            return Err(EncodeError::InvalidInput(
                "NV12 frame needs two plane offsets/strides".into(),
            ));
        }
        if let Some(&uv_fd) = input.fds.get(1)
            && !same_file(fd, uv_fd)
        {
            return Err(EncodeError::InvalidInput(
                "NV12 planes must share one dmabuf".into(),
            ));
        }
        let (y, uv) = (plane(0), plane(1));
        // Chroma rows/columns round up for odd sizes; CbCr pairs are 2 bytes.
        let chroma_w = width.div_ceil(2) * 2;
        if y.stride < width || uv.stride < chroma_w {
            return Err(EncodeError::InvalidInput(format!(
                "NV12 strides {}/{} too small for {width}px",
                y.stride, uv.stride
            )));
        }
        let y_end = end(y, height)?;
        if uv.offset >= y.offset && uv.offset < y_end {
            return Err(EncodeError::InvalidInput(
                "NV12 CbCr plane overlaps the Y plane".into(),
            ));
        }
        let len = y_end.max(end(uv, height.div_ceil(2))?);
        ([y, uv], 2, len)
    } else {
        let p = plane(0);
        if p.stride < width.saturating_mul(4) {
            return Err(EncodeError::InvalidInput(format!(
                "stride {} too small for {width}px XRGB",
                p.stride
            )));
        }
        let len = end(p, height)?;
        (
            [
                p,
                PlaneLayout {
                    offset: 0,
                    stride: 0,
                },
            ],
            1,
            len,
        )
    };
    // Reading past the end of a dmabuf mapping raises SIGBUS — check first.
    if let Some(size) = dmabuf_size(fd)
        && map_len > size
    {
        return Err(EncodeError::InvalidInput(format!(
            "dmabuf too small: need {map_len} bytes, buffer is {size}"
        )));
    }
    Ok(FrameLayout {
        sw_pix,
        fd,
        planes,
        plane_count,
        map_len,
    })
}

/// Read-only CPU mapping of a validated frame, bracketed by
/// `DMA_BUF_IOCTL_SYNC` (unmapped on drop).
struct Mapping<'a> {
    fd: BorrowedFd<'a>,
    ptr: *mut libc::c_void,
    len: usize,
}

impl<'a> Mapping<'a> {
    fn new(layout: &FrameLayout<'a>) -> EncodeResult<Self> {
        // SAFETY: mapping a validated dmabuf read-only; length checked
        // against the buffer size in `validate_input`.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                layout.map_len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                layout.fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(EncodeError::Ffmpeg(format!(
                "mmap dmabuf failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        dma_buf_sync(layout.fd, DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ);
        Ok(Self {
            fd: layout.fd,
            ptr,
            len: layout.map_len,
        })
    }

    /// Plane pointers / linesizes for swscale or an `AVFrame`.
    fn planes(&self, layout: &FrameLayout<'_>) -> EncodeResult<([*const u8; 4], [i32; 4])> {
        let mut data = [ptr::null::<u8>(); 4];
        let mut linesize = [0i32; 4];
        for i in 0..layout.plane_count {
            let p = layout.planes[i];
            // SAFETY: offset is inside the mapping (validated plane extents).
            data[i] = unsafe { (self.ptr as *const u8).add(p.offset) };
            linesize[i] = i32::try_from(p.stride)
                .map_err(|_| EncodeError::InvalidInput("stride out of range".into()))?;
        }
        Ok((data, linesize))
    }
}

impl Drop for Mapping<'_> {
    fn drop(&mut self) {
        dma_buf_sync(self.fd, DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
        // SAFETY: unmapping our own mapping.
        unsafe { libc::munmap(self.ptr, self.len) };
    }
}

/// mmap a LINEAR NV12 frame and run `f` with a non-refcounted software
/// `AVFrame` whose planes point straight into the mapping (no copy). Used to
/// upload NV12 exports to VAAPI / CUDA with a single `av_hwframe_transfer_data`.
pub(crate) fn with_mapped_nv12<R>(
    input: &EncodeInput<'_>,
    enc_width: u32,
    enc_height: u32,
    f: impl FnOnce(*const ffi::AVFrame) -> EncodeResult<R>,
) -> EncodeResult<R> {
    let layout = validate_input(input, enc_width, enc_height)?;
    if layout.sw_pix != Pixel::NV12 {
        return Err(EncodeError::InvalidInput("expected an NV12 frame".into()));
    }
    let mapping = Mapping::new(&layout)?;
    let (data, linesize) = mapping.planes(&layout)?;
    struct FrameGuard(*mut ffi::AVFrame);
    impl Drop for FrameGuard {
        fn drop(&mut self) {
            // SAFETY: our own frame; its planes are borrowed, never freed here.
            unsafe { ffi::av_frame_free(&mut self.0) };
        }
    }
    // SAFETY: plain allocation; null checked.
    let frame = FrameGuard(unsafe { ffi::av_frame_alloc() });
    if frame.0.is_null() {
        return Err(EncodeError::Ffmpeg("av_frame_alloc failed".into()));
    }
    // SAFETY: populating our own frame; the mapping outlives `f`.
    unsafe {
        (*frame.0).format = pixel_as_i32(Pixel::NV12);
        (*frame.0).width = i32::try_from(input.width)
            .map_err(|_| EncodeError::InvalidInput("width out of range".into()))?;
        (*frame.0).height = i32::try_from(input.height)
            .map_err(|_| EncodeError::InvalidInput("height out of range".into()))?;
        for i in 0..2 {
            (*frame.0).data[i] = data[i] as *mut u8;
            (*frame.0).linesize[i] = linesize[i];
        }
    }
    let out = f(frame.0);
    drop(frame);
    drop(mapping);
    out
}

/// Reads LINEAR dmabufs through the CPU and converts them to `dst` (NV12 or
/// YUV420P) with swscale. The scaler is cached per (source format, size).
pub(crate) struct DmabufConverter {
    dst: Pixel,
    sws: Option<SwsContext>,
    /// (source pixel format, width, height) the cached `sws` was built for.
    sws_key: Option<(Pixel, u32, u32)>,
}

impl DmabufConverter {
    pub(crate) fn new(dst: Pixel) -> Self {
        Self {
            dst,
            sws: None,
            sws_key: None,
        }
    }

    /// Release the cached scaler (call before tearing down libav contexts).
    pub(crate) fn reset(&mut self) {
        self.sws = None;
        self.sws_key = None;
    }

    /// mmap the LINEAR dmabuf (XRGB or NV12) and swscale it into `dst_frame`
    /// (re-allocated here).
    ///
    /// # Safety
    /// `dst_frame` must be a valid, exclusively owned `AVFrame`.
    pub(crate) unsafe fn convert(
        &mut self,
        input: &EncodeInput<'_>,
        enc_width: u32,
        enc_height: u32,
        dst_frame: *mut ffi::AVFrame,
    ) -> EncodeResult<()> {
        let layout = validate_input(input, enc_width, enc_height)?;
        let (width, height) = (input.width, input.height);
        let w_i32 = i32::try_from(width)
            .map_err(|_| EncodeError::InvalidInput("width out of range".into()))?;
        let h_i32 = i32::try_from(height)
            .map_err(|_| EncodeError::InvalidInput("height out of range".into()))?;

        if self.sws_key != Some((layout.sw_pix, width, height)) {
            self.sws = None;
            let mut ctx = SwsContext::get(
                layout.sw_pix,
                width,
                height,
                self.dst,
                width,
                height,
                SwsFlags::BILINEAR,
            )
            .map_err(|e| EncodeError::Ffmpeg(format!("sws_getContext: {e:?}")))?;
            // NV12 exports are already BT.601 limited YUV (plane copy /
            // chroma deinterleave only); RGB sources get the stream matrix.
            if layout.sw_pix != Pixel::NV12 {
                // SAFETY: freshly created context with an RGB source.
                unsafe { pin_sws_stream_color(ctx.as_mut_ptr())? };
            }
            self.sws = Some(ctx);
            self.sws_key = Some((layout.sw_pix, width, height));
        }

        let mapping = Mapping::new(&layout)?;
        let (src_data, src_linesize) = mapping.planes(&layout)?;
        let sws = self
            .sws
            .as_mut()
            .ok_or_else(|| EncodeError::Ffmpeg("sws missing".into()))?;
        // SAFETY: `dst_frame` is exclusively ours; source planes lie inside
        // the live mapping.
        unsafe {
            ffi::av_frame_unref(dst_frame);
            (*dst_frame).format = pixel_as_i32(self.dst);
            (*dst_frame).width = w_i32;
            (*dst_frame).height = h_i32;
            check(ffi::av_frame_get_buffer(dst_frame, 32))?;
            let scaled = ffi::sws_scale(
                sws.as_mut_ptr(),
                src_data.as_ptr(),
                src_linesize.as_ptr(),
                0,
                h_i32,
                (*dst_frame).data.as_ptr(),
                (*dst_frame).linesize.as_ptr(),
            );
            if scaled <= 0 {
                return Err(EncodeError::Ffmpeg(format!("sws_scale failed ({scaled})")));
            }
        }
        Ok(())
    }
}

/// Receive every ready packet from `ctx` (stops on EAGAIN / EOF).
///
/// # Safety
/// `ctx` must be an opened `AVCodecContext` and `packet` a valid `AVPacket`.
pub(crate) unsafe fn drain_packets(
    ctx: *mut ffi::AVCodecContext,
    packet: *mut ffi::AVPacket,
    codec: RudpCodec,
    seq: u64,
    damage_full: bool,
    damage: &[DamageRect],
) -> EncodeResult<Vec<EncodedPacket>> {
    let mut out = Vec::new();
    unsafe {
        let tb = (*ctx).time_base;
        loop {
            ffi::av_packet_unref(packet);
            let err = ffi::avcodec_receive_packet(ctx, packet);
            if err == ffi::AVERROR(ffi::EAGAIN) || err == ffi::AVERROR_EOF {
                break;
            }
            check(err)?;
            let size = usize::try_from((*packet).size).unwrap_or(0);
            let data_ptr = (*packet).data;
            if data_ptr.is_null() || size == 0 {
                continue;
            }
            let data = std::slice::from_raw_parts(data_ptr, size).to_vec();
            let pts = (*packet).pts;
            let pts_us = if tb.den != 0 && pts != ffi::AV_NOPTS_VALUE {
                pts.saturating_mul(1_000_000)
                    .saturating_mul(i64::from(tb.num))
                    / i64::from(tb.den)
            } else {
                0
            };
            out.push(EncodedPacket {
                seq,
                codec,
                is_keyframe: ((*packet).flags & ffi::AV_PKT_FLAG_KEY) != 0,
                data: data.into(),
                pts_us,
                damage_full,
                damage: damage.to_vec(),
            });
        }
        ffi::av_packet_unref(packet);
    }
    Ok(out)
}

/// Encode-then-decode helpers that check the stream colour description end to
/// end (bitstream tags *and* the actual RGB→YUV matrix).
#[cfg(test)]
pub(crate) mod color_check {
    use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};

    use super::*;
    use crate::HwEncoder;

    /// Solid red, XRGB8888 (little-endian B, G, R, X).
    pub(crate) const RED_XRGB: [u8; 4] = [0, 0, 255, 255];
    /// Y of sRGB red under BT.601 limited range (BT.709 would give 63,
    /// BT.601 full range 76).
    pub(crate) const RED_Y_BT601_LIMITED: std::ops::RangeInclusive<u8> = 79..=83;

    pub(crate) struct DecodedColor {
        pub primaries: ffi::AVColorPrimaries,
        pub transfer: ffi::AVColorTransferCharacteristic,
        pub matrix: ffi::AVColorSpace,
        pub range: ffi::AVColorRange,
        /// Luma sampled at the frame centre.
        pub centre_y: u8,
    }

    impl DecodedColor {
        pub(crate) fn assert_stream_tags(&self) {
            assert_eq!(self.primaries, STREAM_PRIMARIES);
            assert_eq!(self.transfer, STREAM_TRANSFER);
            assert_eq!(self.matrix, STREAM_MATRIX);
            assert_eq!(self.range, STREAM_RANGE);
            assert!(
                RED_Y_BT601_LIMITED.contains(&self.centre_y),
                "red Y = {}, expected ≈81 (BT.601 limited)",
                self.centre_y
            );
        }
    }

    /// BT.601 limited YCbCr of sRGB red (what the compositor shader writes).
    pub(crate) const RED_YCBCR: [u8; 3] = [81, 90, 240];

    /// Where a test frame lives.
    #[derive(Clone, Copy)]
    pub(crate) enum TestBuffer<'a> {
        /// Anonymous memfd (CPU paths; runs in CI).
        Memfd,
        /// LINEAR GBM buffer object on this render node (real dmabuf).
        Gbm(&'a str),
    }

    /// A filled test frame: the fd plus its plane layout.
    pub(crate) struct TestFrame {
        // Keeps a GBM buffer object alive alongside its dmabuf.
        _bo: Option<Box<dyn std::any::Any>>,
        pub fd: OwnedFd,
        pub fourcc: u32,
        pub offsets: [u32; 2],
        pub strides: [u32; 2],
        pub planes: usize,
    }

    fn memfd(len: usize) -> OwnedFd {
        // SAFETY: plain syscall; the fd is owned below.
        let raw = unsafe { libc::memfd_create(c"metis-color-check".as_ptr(), 0) };
        assert!(raw >= 0, "memfd_create failed");
        // SAFETY: fresh fd from memfd_create.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        // SAFETY: valid fd.
        assert_eq!(
            unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) },
            0
        );
        fd
    }

    /// Write `fill(row, buf_row)` into every row of a mappable fd.
    fn fill_rows(fd: &OwnedFd, pitch: usize, rows: usize, fill: impl Fn(usize, &mut [u8])) {
        let len = pitch * rows;
        // SAFETY: mapping a buffer of at least `len` bytes read-write.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        assert_ne!(ptr, libc::MAP_FAILED, "mmap test buffer");
        // SAFETY: exclusive mapping of `len` bytes.
        let bytes = unsafe { std::slice::from_raw_parts_mut(ptr as *mut u8, len) };
        for (row, chunk) in bytes.chunks_mut(pitch).enumerate() {
            fill(row, chunk);
        }
        // SAFETY: our mapping.
        unsafe { libc::munmap(ptr, len) };
    }

    /// Solid red as XRGB8888 in a memfd.
    pub(crate) fn red_xrgb(width: u32, height: u32) -> TestFrame {
        let pitch = width as usize * 4;
        let fd = memfd(pitch * height as usize);
        fill_rows(&fd, pitch, height as usize, |_, row| {
            for px in row.chunks_mut(4) {
                px.copy_from_slice(&RED_XRGB);
            }
        });
        TestFrame {
            _bo: None,
            fd,
            fourcc: 0x3432_5258,
            offsets: [0, 0],
            strides: [pitch as u32, 0],
            planes: 1,
        }
    }

    /// Solid red as NV12 in the compositor's export layout.
    pub(crate) fn red_nv12(width: u32, height: u32, buffer: TestBuffer<'_>) -> TestFrame {
        let layout = Nv12ExportLayout::new(width, height);
        let (bo, fd, pitch): (Option<Box<dyn std::any::Any>>, OwnedFd, u32) = match buffer {
            TestBuffer::Memfd => {
                let pitch = layout.buffer_width.div_ceil(64) * 64;
                let fd = memfd(pitch as usize * layout.buffer_height as usize);
                (None, fd, pitch)
            }
            TestBuffer::Gbm(node) => {
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(node)
                    .expect("open render node");
                let dev = gbm::Device::new(file).expect("gbm device");
                let bo = dev
                    .create_buffer_object::<()>(
                        layout.buffer_width,
                        layout.buffer_height,
                        gbm::Format::R8,
                        gbm::BufferObjectFlags::LINEAR | gbm::BufferObjectFlags::RENDERING,
                    )
                    .or_else(|_| {
                        dev.create_buffer_object::<()>(
                            layout.buffer_width,
                            layout.buffer_height,
                            gbm::Format::R8,
                            gbm::BufferObjectFlags::LINEAR,
                        )
                    })
                    .expect("gbm R8 LINEAR buffer");
                let fd = bo.fd().expect("bo dmabuf fd");
                let pitch = bo.stride();
                (Some(Box::new((bo, dev))), fd, pitch)
            }
        };
        let [y, cb, cr] = RED_YCBCR;
        let uv_row = layout.uv_row() as usize;
        fill_rows(
            &fd,
            pitch as usize,
            layout.buffer_height as usize,
            |row, buf| {
                if row < uv_row {
                    buf.fill(y);
                } else {
                    for pair in buf.chunks_mut(2) {
                        pair[0] = cb;
                        if let Some(v) = pair.get_mut(1) {
                            *v = cr;
                        }
                    }
                }
            },
        );
        TestFrame {
            _bo: bo,
            fd,
            fourcc: DRM_FORMAT_NV12,
            offsets: [0, layout.uv_offset(pitch) as u32],
            strides: [pitch, pitch],
            planes: 2,
        }
    }

    /// Submit `frame` as one keyframe through `enc` and decode the result.
    pub(crate) fn encode_frame(
        enc: &mut dyn HwEncoder,
        width: u32,
        height: u32,
        frame: &TestFrame,
    ) -> DecodedColor {
        let fds = [frame.fd.as_fd(), frame.fd.as_fd()];
        let input = EncodeInput {
            seq: 1,
            width,
            height,
            stride: frame.strides[0],
            fourcc: frame.fourcc,
            modifier: 0,
            fds: &fds[..frame.planes],
            offsets: &frame.offsets[..frame.planes],
            strides: &frame.strides[..frame.planes],
            damage_full: true,
            damage: &[],
        };
        enc.request_keyframe();
        enc.submit(&input).expect("submit");
        let codec = enc.info().codec;
        let mut bitstream = Vec::new();
        let drained = enc.drain().expect("drain");
        let flushed = enc.flush().expect("flush");
        for pkt in drained.into_iter().chain(flushed) {
            bitstream.extend(pkt.data.into_vec().expect("packet bytes"));
        }
        assert!(!bitstream.is_empty(), "encoder produced no packets");
        decode_first(codec, &bitstream, width, height)
    }

    /// Solid-red XRGB keyframe through `enc` (memfd stand-in for a dmabuf).
    pub(crate) fn encode_red(enc: &mut dyn HwEncoder, width: u32, height: u32) -> DecodedColor {
        encode_frame(enc, width, height, &red_xrgb(width, height))
    }

    fn decode_first(codec: RudpCodec, bitstream: &[u8], width: u32, height: u32) -> DecodedColor {
        let id = match codec {
            RudpCodec::H264 => ffi::AVCodecID::AV_CODEC_ID_H264,
            RudpCodec::Hevc => ffi::AVCodecID::AV_CODEC_ID_HEVC,
            RudpCodec::Av1 => ffi::AVCodecID::AV_CODEC_ID_AV1,
        };
        // SAFETY: test-only libav decode of our own bitstream; every object
        // is freed before returning.
        unsafe {
            let dec = ffi::avcodec_find_decoder(id);
            assert!(!dec.is_null(), "no FFmpeg decoder for {codec:?}");
            let mut ctx = ffi::avcodec_alloc_context3(dec);
            assert!(ffi::avcodec_open2(ctx, dec, ptr::null_mut()) >= 0);
            let mut pkt = ffi::av_packet_alloc();
            let mut frame = ffi::av_frame_alloc();
            let len = i32::try_from(bitstream.len()).expect("bitstream size");
            assert_eq!(ffi::av_new_packet(pkt, len), 0);
            ptr::copy_nonoverlapping(bitstream.as_ptr(), (*pkt).data, bitstream.len());
            assert_eq!(ffi::avcodec_send_packet(ctx, pkt), 0);
            assert_eq!(ffi::avcodec_send_packet(ctx, ptr::null()), 0);
            assert_eq!(
                ffi::avcodec_receive_frame(ctx, frame),
                0,
                "no decoded frame"
            );
            let row = (height as usize / 2) * (*frame).linesize[0] as usize;
            let out = DecodedColor {
                primaries: (*frame).color_primaries,
                transfer: (*frame).color_trc,
                matrix: (*frame).colorspace,
                range: (*frame).color_range,
                centre_y: *(*frame).data[0].add(row + width as usize / 2),
            };
            ffi::av_frame_free(&mut frame);
            ffi::av_packet_free(&mut pkt);
            ffi::avcodec_free_context(&mut ctx);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_linear_is_mmap_safe() {
        assert!(modifier_is_linear(0));
        assert!(!modifier_is_linear(u64::MAX >> 8));
    }

    #[test]
    fn xrgb_maps_to_bgr0() {
        assert_eq!(fourcc_to_sw_pixel(0x3432_5258), Some(Pixel::BGRZ));
        assert_eq!(fourcc_to_sw_pixel(0), None);
    }
}
