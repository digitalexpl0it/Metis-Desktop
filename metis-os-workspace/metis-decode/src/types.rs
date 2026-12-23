//! Public decode types (no FFmpeg in the API surface).

use std::fmt;
use std::os::fd::{BorrowedFd, RawFd};
use std::sync::{Arc, Mutex};

use thiserror::Error;

pub use metis_encode::RudpCodec;

/// Decode backend preference / selected path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DecoderBackend {
    /// Try VAAPI → NVDEC/cuvid → software.
    #[default]
    Auto,
    Vaapi,
    Nvdec,
    Soft,
}

/// One decoded picture: CPU RGBA, or a GPU surface exported as a dmabuf.
#[derive(Debug)]
pub enum DecodedFrame {
    Rgba(RgbaFrame),
    Dmabuf(DmabufFrame),
}

impl DecodedFrame {
    pub fn width(&self) -> u32 {
        match self {
            Self::Rgba(f) => f.width,
            Self::Dmabuf(f) => f.width,
        }
    }

    pub fn height(&self) -> u32 {
        match self {
            Self::Rgba(f) => f.height,
            Self::Dmabuf(f) => f.height,
        }
    }

    pub fn pts_us(&self) -> i64 {
        match self {
            Self::Rgba(f) => f.pts_us,
            Self::Dmabuf(f) => f.pts_us,
        }
    }

    /// True when the picture never left the GPU.
    pub fn is_zero_copy(&self) -> bool {
        matches!(self, Self::Dmabuf(_))
    }
}

/// Packed RGBA8 picture (`width * 4` bytes per row, no padding).
#[derive(Debug)]
pub struct RgbaFrame {
    pub data: RgbaBuffer,
    pub width: u32,
    pub height: u32,
    pub pts_us: i64,
}

/// Recycled RGBA storage: returns to its decoder's pool when dropped, so a
/// frame handed to GTK (`glib::Bytes::from_owned`) costs no extra copy and no
/// per-frame allocation once the pool is warm.
pub struct RgbaBuffer {
    data: Vec<u8>,
    len: usize,
    pool: Option<Arc<BufferPool>>,
}

impl RgbaBuffer {
    /// Unpooled buffer (tests / one-off frames).
    pub fn from_vec(data: Vec<u8>) -> Self {
        let len = data.len();
        Self {
            data,
            len,
            pool: None,
        }
    }

    pub(crate) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.data.as_mut_ptr()
    }
}

impl std::ops::Deref for RgbaBuffer {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

impl AsRef<[u8]> for RgbaBuffer {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl fmt::Debug for RgbaBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RgbaBuffer")
            .field("len", &self.len)
            .finish()
    }
}

impl Drop for RgbaBuffer {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.take() {
            pool.give_back(std::mem::take(&mut self.data));
        }
    }
}

/// Small free list of RGBA buffers shared by one decoder and its frames.
#[derive(Default)]
pub(crate) struct BufferPool {
    free: Mutex<Vec<Vec<u8>>>,
}

/// Frames typically alive at once: decoding, queued, on screen, last screen.
const POOL_MAX: usize = 4;
/// Tail slack so SIMD swscale writers never touch memory past the buffer.
const POOL_SLACK: usize = 64;

impl BufferPool {
    /// A buffer exposing exactly `len` bytes (contents unspecified).
    pub(crate) fn take(self: &Arc<Self>, len: usize) -> RgbaBuffer {
        let cap = len + POOL_SLACK;
        let reused = self.free.lock().ok().and_then(|mut free| {
            // Size changes (new resolution) leave stale buffers behind; drop them.
            free.retain(|v| v.len() == cap);
            free.pop()
        });
        RgbaBuffer {
            data: reused.unwrap_or_else(|| vec![0; cap]),
            len,
            pool: Some(Arc::clone(self)),
        }
    }

    fn give_back(&self, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        if let Ok(mut free) = self.free.lock()
            && free.len() < POOL_MAX
        {
            free.push(data);
        }
    }

    #[cfg(test)]
    pub(crate) fn free_len(&self) -> usize {
        self.free.lock().map(|f| f.len()).unwrap_or(0)
    }
}

/// CICP (ITU-T H.273) colour description of a YUV picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorInfo {
    pub primaries: u32,
    pub transfer: u32,
    pub matrix: u32,
    pub full_range: bool,
}

impl ColorInfo {
    /// What Metis Remote hosts send: sRGB desktop pixels (BT.709 primaries,
    /// sRGB transfer) converted to YUV with the BT.601 matrix, narrow range.
    /// Current hosts tag their bitstreams with exactly this; older hosts sent
    /// it untagged, so it is also the fallback for unspecified fields.
    pub const METIS_REMOTE: Self = Self {
        primaries: 1,
        transfer: 13,
        matrix: 6,
        full_range: false,
    };
}

impl Default for ColorInfo {
    fn default() -> Self {
        Self::METIS_REMOTE
    }
}

/// One plane of a [`DmabufFrame`].
#[derive(Debug, Clone, Copy)]
pub struct DmabufPlane {
    pub(crate) fd: RawFd,
    pub offset: u32,
    pub stride: u32,
}

/// Decoded GPU surface exported as a dmabuf (VAAPI). The fds and the surface
/// stay valid for as long as this value lives — hand it to the presenter's
/// release callback rather than dropping it early.
pub struct DmabufFrame {
    /// DRM fourcc of the combined picture (`NV12` / `P010`).
    pub fourcc: u32,
    pub modifier: u64,
    pub width: u32,
    pub height: u32,
    pub pts_us: i64,
    pub color: ColorInfo,
    pub(crate) planes: Vec<DmabufPlane>,
    pub(crate) _hold: crate::drm::FrameHold,
}

impl DmabufFrame {
    pub fn planes(&self) -> &[DmabufPlane] {
        &self.planes
    }

    /// The fd of `plane`, valid while `self` lives.
    pub fn plane_fd(&self, plane: &DmabufPlane) -> BorrowedFd<'_> {
        // SAFETY: plane fds belong to the mapped frame kept alive by `_hold`
        // for `self`'s lifetime.
        unsafe { BorrowedFd::borrow_raw(plane.fd) }
    }
}

impl fmt::Debug for DmabufFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DmabufFrame")
            .field("fourcc", &format_args!("0x{:08x}", self.fourcc))
            .field("modifier", &format_args!("0x{:016x}", self.modifier))
            .field("width", &self.width)
            .field("height", &self.height)
            .field("planes", &self.planes)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct DecoderInfo {
    pub backend: DecoderBackend,
    pub codec: RudpCodec,
    /// Decoder label: FFmpeg name plus hwaccel (`h264_vaapi`, `hevc_nvdec`,
    /// `h264_cuvid`, software `h264`, …).
    pub decoder_name: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("decoder unavailable: {0}")]
    Unavailable(String),
    #[error("invalid decode input: {0}")]
    InvalidInput(String),
    #[error("ffmpeg: {0}")]
    Ffmpeg(String),
}

pub type DecodeResult<T> = Result<T, DecodeError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_recycles_matching_buffers_and_caps_size() {
        let pool = Arc::new(BufferPool::default());
        let a = pool.take(64);
        assert_eq!(a.len(), 64);
        let ptr = a.as_ptr();
        drop(a);
        assert_eq!(pool.free_len(), 1);
        let b = pool.take(64);
        assert_eq!(b.as_ptr(), ptr, "warm pool reuses the buffer");
        // A new size discards stale buffers instead of reusing them.
        drop(b);
        let c = pool.take(128);
        assert_eq!(c.len(), 128);
        assert_eq!(pool.free_len(), 0);
        let many: Vec<_> = (0..POOL_MAX + 2).map(|_| pool.take(128)).collect();
        drop(c);
        drop(many);
        assert_eq!(pool.free_len(), POOL_MAX);
    }
}
