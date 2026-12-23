//! Public encode types (no FFmpeg / Smithay in the API surface).

use std::os::fd::BorrowedFd;

use metis_protocol::shm_ring::{RingError, RingRef};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DEFAULT_BITRATE_KBPS: u32 = 25_000;
pub const DEFAULT_FPS_HINT: u32 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EncoderBackend {
    #[default]
    Auto,
    Vaapi,
    Nvenc,
    /// CPU software encode (FFmpeg libsvtav1 / libaom-av1). AV1 only; CPU-heavy.
    Soft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RudpCodec {
    /// Default: widely available on Intel/AMD VAAPI; HEVC encode often missing.
    #[default]
    H264,
    Hevc,
    Av1,
}

impl RudpCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hevc => "hevc",
            Self::H264 => "h264",
            Self::Av1 => "av1",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncoderConfig {
    pub backend: EncoderBackend,
    pub codec: RudpCodec,
    pub width: u32,
    pub height: u32,
    #[serde(default = "default_fps")]
    pub fps_hint: u32,
    #[serde(default = "default_bitrate")]
    pub bitrate_kbps: u32,
    /// Keyframe interval in seconds (`gop_size ≈ fps_hint × gop_secs`).
    /// `0` ⇒ encoder default (2 s).
    #[serde(default)]
    pub gop_secs: u32,
}

fn default_fps() -> u32 {
    DEFAULT_FPS_HINT
}

fn default_bitrate() -> u32 {
    DEFAULT_BITRATE_KBPS
}

impl EncoderConfig {
    pub fn sanitize(mut self) -> Self {
        if self.width == 0 {
            self.width = 1;
        }
        if self.height == 0 {
            self.height = 1;
        }
        if self.fps_hint == 0 {
            self.fps_hint = DEFAULT_FPS_HINT;
        }
        if self.bitrate_kbps < 500 {
            self.bitrate_kbps = DEFAULT_BITRATE_KBPS;
        }
        self
    }
}

/// Physical-pixel dirty rectangle (export / encode metadata; no Smithay types).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DamageRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl DamageRect {
    pub fn area(self) -> u64 {
        (self.w.max(0) as u64).saturating_mul(self.h.max(0) as u64)
    }
}

/// One composited frame ready for hardware encode (dmabuf planes, no mmap).
pub struct EncodeInput<'a> {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub fds: &'a [BorrowedFd<'a>],
    pub offsets: &'a [u32],
    pub strides: &'a [u32],
    /// True when damage covers most of the output (or was forced full).
    pub damage_full: bool,
    /// Sparse dirty rects when `!damage_full`; empty when full-frame.
    pub damage: &'a [DamageRect],
}

/// Encoded bitstream of one packet: owned bytes, or a record in the isolated
/// worker's shared-memory ring (read on demand by whoever sends it).
#[derive(Debug, Clone)]
pub enum PacketData {
    Inline(Vec<u8>),
    Ring(RingRef),
}

impl PacketData {
    pub fn len(&self) -> usize {
        match self {
            Self::Inline(v) => v.len(),
            Self::Ring(r) => r.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Owned bytes (copies out of the ring when needed).
    pub fn into_vec(self) -> Result<Vec<u8>, RingError> {
        match self {
            Self::Inline(v) => Ok(v),
            Self::Ring(r) => {
                let mut out = Vec::new();
                r.read_into(&mut out)?;
                Ok(out)
            }
        }
    }
}

impl From<Vec<u8>> for PacketData {
    fn from(v: Vec<u8>) -> Self {
        Self::Inline(v)
    }
}

#[derive(Debug, Clone)]
pub struct EncodedPacket {
    pub seq: u64,
    pub codec: RudpCodec,
    pub is_keyframe: bool,
    pub data: PacketData,
    pub pts_us: i64,
    pub damage_full: bool,
    pub damage: Vec<DamageRect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderInfo {
    pub backend: EncoderBackend,
    pub codec: RudpCodec,
    pub encoder_name: String,
    pub width: u32,
    pub height: u32,
    /// Render node a hardware encoder opened on (empty for software).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
}

/// How a frame reached the encoder (shown in host logs / status).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadPath {
    /// The GPU encoder read the compositor's buffer directly.
    ZeroCopy,
    /// NV12 export copied once into the encoder (no colour conversion).
    Upload,
    /// RGB→YUV conversion on the CPU (swscale), then encode / upload.
    Cpu,
}

impl UploadPath {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ZeroCopy => "zero-copy",
            Self::Upload => "upload",
            Self::Cpu => "cpu",
        }
    }
}

#[derive(Debug, Error)]
pub enum EncodeError {
    #[error("encoder unavailable: {0}")]
    Unavailable(String),
    #[error("invalid encode input: {0}")]
    InvalidInput(String),
    #[error("ffmpeg: {0}")]
    Ffmpeg(String),
    /// Isolated encode worker died, hung, or broke protocol (encoder must be replaced).
    #[error("encode worker: {0}")]
    Worker(String),
    #[error("cancelled")]
    Cancelled,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub type EncodeResult<T> = Result<T, EncodeError>;
