//! YUV → packed RGBA8 for the CPU present path, shared by the software and
//! hardware (download) decoders. `sws_scale` writes straight into a pooled
//! buffer: no intermediate frame, no row copy, no per-frame allocation. The
//! YUV matrix and range follow the stream's colour tags (untagged streams from
//! older hosts use the Metis Remote default, BT.601 limited).

use std::ptr;
use std::sync::Arc;

use ffmpeg_next::ffi;
use ffmpeg_next::software::scaling::Flags as SwsFlags;

use crate::types::{BufferPool, DecodeError, DecodeResult, RgbaFrame};

/// What a cached swscale context was built for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct SwsKey {
    width: i32,
    height: i32,
    format: i32,
    /// `SWS_CS_*` matrix for the YUV source.
    matrix: i32,
    full_range: bool,
}

/// `AVColorSpace` → swscale `SWS_CS_*` coefficients. Unspecified / unknown
/// matrices fall back to BT.601, the Metis Remote host default.
fn sws_matrix(space: ffi::AVColorSpace) -> i32 {
    use ffi::AVColorSpace as S;
    match space {
        S::AVCOL_SPC_BT709 => ffi::SWS_CS_ITU709,
        S::AVCOL_SPC_FCC => ffi::SWS_CS_FCC,
        S::AVCOL_SPC_SMPTE240M => ffi::SWS_CS_SMPTE240M,
        S::AVCOL_SPC_BT2020_NCL | S::AVCOL_SPC_BT2020_CL => ffi::SWS_CS_BT2020,
        _ => ffi::SWS_CS_ITU601,
    }
}

pub(crate) struct RgbaConverter {
    sws: *mut ffi::SwsContext,
    key: Option<SwsKey>,
    pool: Arc<BufferPool>,
}

impl RgbaConverter {
    pub(crate) fn new() -> Self {
        Self {
            sws: ptr::null_mut(),
            key: None,
            pool: Arc::new(BufferPool::default()),
        }
    }

    fn ensure(&mut self, key: SwsKey) -> DecodeResult<()> {
        if !self.sws.is_null() && self.key == Some(key) {
            return Ok(());
        }
        // SAFETY: `format` comes from a decoded AVFrame, so it is a valid
        // `AVPixelFormat` discriminant.
        let src_fmt = unsafe { std::mem::transmute::<i32, ffi::AVPixelFormat>(key.format) };
        // SAFETY: frees our own context (or null) and creates a new one.
        unsafe {
            if !self.sws.is_null() {
                ffi::sws_freeContext(self.sws);
            }
            self.key = None;
            self.sws = ffi::sws_getContext(
                key.width,
                key.height,
                src_fmt,
                key.width,
                key.height,
                ffi::AVPixelFormat::AV_PIX_FMT_RGBA,
                SwsFlags::BILINEAR.bits(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
        }
        if self.sws.is_null() {
            return Err(DecodeError::Ffmpeg("sws_getContext failed".into()));
        }
        // SAFETY: valid context; coefficient tables are static in libswscale.
        // Output is full-range RGB; brightness / contrast / saturation neutral.
        let rc = unsafe {
            let coeffs = ffi::sws_getCoefficients(key.matrix);
            ffi::sws_setColorspaceDetails(
                self.sws,
                coeffs,
                i32::from(key.full_range),
                coeffs,
                1,
                0,
                1 << 16,
                1 << 16,
            )
        };
        if rc < 0 {
            // Not fatal: keep the library default (BT.601 limited) rather than
            // dropping video.
            tracing::debug!(
                rc,
                matrix = key.matrix,
                full_range = key.full_range,
                "metis-decode: sws_setColorspaceDetails unsupported for this format"
            );
        }
        self.key = Some(key);
        Ok(())
    }

    /// Convert a decoded software frame.
    ///
    /// # Safety
    /// `src` must point at a valid, populated software `AVFrame`.
    pub(crate) unsafe fn convert(&mut self, src: *const ffi::AVFrame) -> DecodeResult<RgbaFrame> {
        // SAFETY: caller guarantees a valid frame.
        let (w, h, fmt, pts, space, range) = unsafe {
            (
                (*src).width,
                (*src).height,
                (*src).format,
                (*src).pts,
                (*src).colorspace,
                (*src).color_range,
            )
        };
        if w <= 0 || h <= 0 {
            return Err(DecodeError::Ffmpeg("invalid decoded frame size".into()));
        }
        self.ensure(SwsKey {
            width: w,
            height: h,
            format: fmt,
            matrix: sws_matrix(space),
            full_range: range == ffi::AVColorRange::AVCOL_RANGE_JPEG,
        })?;
        let stride = w as usize * 4;
        let mut buf = self.pool.take(stride * h as usize);
        let dst: [*mut u8; 4] = [
            buf.as_mut_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        ];
        let dst_stride: [i32; 4] = [w * 4, 0, 0, 0];
        // SAFETY: `buf` holds `stride * h` bytes (+ slack); `src` is valid.
        let ret = unsafe {
            ffi::sws_scale(
                self.sws,
                (*src).data.as_ptr() as *const *const u8,
                (*src).linesize.as_ptr(),
                0,
                h,
                dst.as_ptr(),
                dst_stride.as_ptr(),
            )
        };
        if ret <= 0 {
            return Err(DecodeError::Ffmpeg(format!("sws_scale failed ({ret})")));
        }
        Ok(RgbaFrame {
            data: buf,
            width: w as u32,
            height: h as u32,
            pts_us: if pts == ffi::AV_NOPTS_VALUE { 0 } else { pts },
        })
    }
}

impl Drop for RgbaConverter {
    fn drop(&mut self) {
        if !self.sws.is_null() {
            // SAFETY: our own context.
            unsafe { ffi::sws_freeContext(self.sws) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_mapping_defaults_to_bt601() {
        use ffi::AVColorSpace as S;
        assert_eq!(sws_matrix(S::AVCOL_SPC_BT709), ffi::SWS_CS_ITU709);
        assert_eq!(sws_matrix(S::AVCOL_SPC_BT2020_NCL), ffi::SWS_CS_BT2020);
        assert_eq!(sws_matrix(S::AVCOL_SPC_SMPTE170M), ffi::SWS_CS_ITU601);
        assert_eq!(sws_matrix(S::AVCOL_SPC_BT470BG), ffi::SWS_CS_ITU601);
        assert_eq!(sws_matrix(S::AVCOL_SPC_UNSPECIFIED), ffi::SWS_CS_ITU601);
    }
}
