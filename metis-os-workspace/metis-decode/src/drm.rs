//! DRM PRIME export of decoded VAAPI surfaces (zero-copy present).
//!
//! `av_hwframe_map(.., AV_PIX_FMT_DRM_PRIME)` yields an `AVDRMFrameDescriptor`.
//! VAAPI usually exports NV12 as two separate layers (`R8` luma + `GR88`
//! chroma); some drivers export one composed `NV12` layer. Both become one
//! two-plane `NV12` (or `P010` for 10-bit) picture for the presenter.

use std::os::fd::RawFd;

use ffmpeg_next::ffi;

use crate::types::{ColorInfo, DecodeError, DecodeResult, DmabufPlane};

const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

pub const DRM_FORMAT_NV12: u32 = fourcc(b'N', b'V', b'1', b'2');
pub const DRM_FORMAT_P010: u32 = fourcc(b'P', b'0', b'1', b'0');
const DRM_FORMAT_R8: u32 = fourcc(b'R', b'8', b' ', b' ');
const DRM_FORMAT_GR88: u32 = fourcc(b'G', b'R', b'8', b'8');
const DRM_FORMAT_R16: u32 = fourcc(b'R', b'1', b'6', b' ');
const DRM_FORMAT_GR1616: u32 = fourcc(b'G', b'R', b'3', b'2');

/// Max objects / layers / planes in an `AVDRMFrameDescriptor`.
const MAX_DRM: usize = 4;

/// Owns a mapped `DRM_PRIME` `AVFrame` (and through it the VAAPI surface and
/// the exported fds). Freed on drop.
pub(crate) struct FrameHold(*mut ffi::AVFrame);

// SAFETY: the frame is only freed (refcount drop), never accessed, after
// construction; libav refcounting is thread-safe.
unsafe impl Send for FrameHold {}

impl FrameHold {
    /// # Safety
    /// `frame` is null or a valid `AVFrame` this hold now exclusively owns.
    pub(crate) unsafe fn new(frame: *mut ffi::AVFrame) -> Self {
        Self(frame)
    }
}

impl Drop for FrameHold {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: exclusive owner per `new`.
            unsafe { ffi::av_frame_free(&mut self.0) };
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DrmObject {
    pub fd: RawFd,
    pub modifier: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DrmPlane {
    pub object: usize,
    pub offset: i64,
    pub pitch: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DrmLayer {
    pub format: u32,
    pub planes: Vec<DrmPlane>,
}

/// Rust-side copy of an `AVDRMFrameDescriptor` (bounds already checked).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DrmLayout {
    pub objects: Vec<DrmObject>,
    pub layers: Vec<DrmLayer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedDmabuf {
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: Vec<(RawFd, u32, u32)>,
}

fn bad(msg: impl Into<String>) -> DecodeError {
    DecodeError::Unavailable(format!("dmabuf export: {}", msg.into()))
}

fn count(n: i32, what: &str) -> DecodeResult<usize> {
    usize::try_from(n)
        .ok()
        .filter(|n| (1..=MAX_DRM).contains(n))
        .ok_or_else(|| bad(format!("{what} count {n}")))
}

/// Copy `desc` into a [`DrmLayout`], rejecting out-of-range counts.
pub(crate) fn layout_from_descriptor(desc: &ffi::AVDRMFrameDescriptor) -> DecodeResult<DrmLayout> {
    let objects = desc.objects[..count(desc.nb_objects, "object")?]
        .iter()
        .map(|o| DrmObject {
            fd: o.fd,
            modifier: o.format_modifier,
        })
        .collect();
    let mut layers = Vec::new();
    for layer in &desc.layers[..count(desc.nb_layers, "layer")?] {
        let planes = layer.planes[..count(layer.nb_planes, "plane")?]
            .iter()
            .map(|p| DrmPlane {
                object: usize::try_from(p.object_index).unwrap_or(usize::MAX),
                offset: p.offset as i64,
                pitch: p.pitch as i64,
            })
            .collect();
        layers.push(DrmLayer {
            format: layer.format,
            planes,
        });
    }
    Ok(DrmLayout { objects, layers })
}

/// Combine the exported layers into one presentable picture.
pub(crate) fn parse_layout(layout: &DrmLayout) -> DecodeResult<ParsedDmabuf> {
    let Some(first) = layout.objects.first() else {
        return Err(bad("no objects"));
    };
    if layout
        .objects
        .iter()
        .any(|o| o.modifier != first.modifier || o.fd < 0)
    {
        return Err(bad("mixed modifiers or invalid fd"));
    }
    let formats: Vec<(u32, usize)> = layout
        .layers
        .iter()
        .map(|l| (l.format, l.planes.len()))
        .collect();
    let fourcc = match formats.as_slice() {
        [(DRM_FORMAT_NV12, 2)] => DRM_FORMAT_NV12,
        [(DRM_FORMAT_P010, 2)] => DRM_FORMAT_P010,
        [(DRM_FORMAT_R8, 1), (DRM_FORMAT_GR88, 1)] => DRM_FORMAT_NV12,
        [(DRM_FORMAT_R16, 1), (DRM_FORMAT_GR1616, 1)] => DRM_FORMAT_P010,
        other => return Err(bad(format!("unsupported layer layout {other:08x?}"))),
    };
    let mut planes = Vec::with_capacity(2);
    for plane in layout.layers.iter().flat_map(|l| &l.planes) {
        let object = layout
            .objects
            .get(plane.object)
            .ok_or_else(|| bad("plane object index out of range"))?;
        let offset = u32::try_from(plane.offset).map_err(|_| bad("plane offset"))?;
        let stride = u32::try_from(plane.pitch)
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| bad("plane pitch"))?;
        planes.push((object.fd, offset, stride));
    }
    Ok(ParsedDmabuf {
        fourcc,
        modifier: first.modifier,
        planes,
    })
}

impl ParsedDmabuf {
    pub(crate) fn planes(&self) -> Vec<DmabufPlane> {
        self.planes
            .iter()
            .map(|&(fd, offset, stride)| DmabufPlane { fd, offset, stride })
            .collect()
    }
}

/// CICP colour description of a decoded frame; unspecified fields fall back
/// to [`ColorInfo::METIS_REMOTE`] (older Metis hosts did not tag streams).
///
/// # Safety
/// `frame` must point at a valid `AVFrame`.
pub(crate) unsafe fn color_info(frame: *const ffi::AVFrame) -> ColorInfo {
    const UNSPECIFIED: u32 = 2;
    let pick = |v: u32, default: u32| match v {
        0 | UNSPECIFIED => default,
        v => v,
    };
    let d = ColorInfo::METIS_REMOTE;
    // SAFETY: caller guarantees a valid frame.
    unsafe {
        ColorInfo {
            primaries: pick((*frame).color_primaries as u32, d.primaries),
            transfer: pick((*frame).color_trc as u32, d.transfer),
            // Matrix 0 means identity (RGB); never right for a YUV surface.
            matrix: pick((*frame).colorspace as u32, d.matrix),
            full_range: (*frame).color_range == ffi::AVColorRange::AVCOL_RANGE_JPEG,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(fd: RawFd) -> DrmObject {
        DrmObject {
            fd,
            modifier: 0x0100_0000_0000_0004,
        }
    }

    fn plane(object: usize, offset: i64, pitch: i64) -> DrmPlane {
        DrmPlane {
            object,
            offset,
            pitch,
        }
    }

    #[test]
    fn fourcc_constants_match_drm_fourcc_h() {
        assert_eq!(DRM_FORMAT_NV12, 0x3231_564e);
        assert_eq!(DRM_FORMAT_P010, 0x3031_3050);
        assert_eq!(DRM_FORMAT_R8, 0x2020_3852);
        assert_eq!(DRM_FORMAT_GR88, 0x3838_5247);
    }

    #[test]
    fn single_nv12_layer() {
        let layout = DrmLayout {
            objects: vec![obj(7)],
            layers: vec![DrmLayer {
                format: DRM_FORMAT_NV12,
                planes: vec![plane(0, 0, 2048), plane(0, 2048 * 1088, 2048)],
            }],
        };
        let p = parse_layout(&layout).expect("nv12");
        assert_eq!(p.fourcc, DRM_FORMAT_NV12);
        assert_eq!(p.modifier, 0x0100_0000_0000_0004);
        assert_eq!(p.planes, vec![(7, 0, 2048), (7, 2048 * 1088, 2048)]);
    }

    #[test]
    fn separate_layers_combine_into_nv12_and_p010() {
        let nv12 = DrmLayout {
            objects: vec![obj(3), obj(4)],
            layers: vec![
                DrmLayer {
                    format: DRM_FORMAT_R8,
                    planes: vec![plane(0, 0, 1920)],
                },
                DrmLayer {
                    format: DRM_FORMAT_GR88,
                    planes: vec![plane(1, 64, 1920)],
                },
            ],
        };
        let p = parse_layout(&nv12).expect("two-layer nv12");
        assert_eq!(p.fourcc, DRM_FORMAT_NV12);
        assert_eq!(p.planes, vec![(3, 0, 1920), (4, 64, 1920)]);

        let mut p010 = nv12.clone();
        p010.layers[0].format = DRM_FORMAT_R16;
        p010.layers[1].format = DRM_FORMAT_GR1616;
        assert_eq!(parse_layout(&p010).expect("p010").fourcc, DRM_FORMAT_P010);
    }

    #[test]
    fn rejects_bad_layouts() {
        let good = DrmLayout {
            objects: vec![obj(3)],
            layers: vec![DrmLayer {
                format: DRM_FORMAT_NV12,
                planes: vec![plane(0, 0, 1920), plane(0, 100, 1920)],
            }],
        };
        let mut cases = Vec::new();
        let mut c = good.clone();
        c.objects.clear();
        cases.push(("no objects", c));
        let mut c = good.clone();
        c.layers[0].planes[1].object = 1;
        cases.push(("object index", c));
        let mut c = good.clone();
        c.layers[0].planes[0].offset = -1;
        cases.push(("negative offset", c));
        let mut c = good.clone();
        c.layers[0].planes[0].offset = i64::from(u32::MAX) + 1;
        cases.push(("huge offset", c));
        let mut c = good.clone();
        c.layers[0].planes[1].pitch = 0;
        cases.push(("zero pitch", c));
        let mut c = good.clone();
        c.layers[0].format = DRM_FORMAT_R8;
        cases.push(("unsupported format", c));
        let mut c = good.clone();
        c.layers[0].planes.pop();
        cases.push(("missing chroma plane", c));
        let mut c = good.clone();
        c.objects.push(DrmObject { fd: 9, modifier: 0 });
        cases.push(("mixed modifiers", c));
        let mut c = good;
        c.objects[0].fd = -1;
        cases.push(("invalid fd", c));
        for (name, layout) in cases {
            assert!(parse_layout(&layout).is_err(), "{name} must be rejected");
        }
    }

    #[test]
    fn descriptor_counts_are_bounded() {
        // SAFETY: plain-old-data FFI struct; all-zero is a valid value.
        let mut desc: ffi::AVDRMFrameDescriptor = unsafe { std::mem::zeroed() };
        assert!(layout_from_descriptor(&desc).is_err(), "zero objects");
        desc.nb_objects = 5;
        desc.nb_layers = 1;
        desc.layers[0].nb_planes = 1;
        assert!(layout_from_descriptor(&desc).is_err(), "too many objects");
        desc.nb_objects = 1;
        desc.layers[0].nb_planes = 5;
        assert!(layout_from_descriptor(&desc).is_err(), "too many planes");
        desc.layers[0].nb_planes = 2;
        desc.layers[0].format = DRM_FORMAT_NV12;
        desc.objects[0].fd = 5;
        desc.layers[0].planes[0].pitch = 1920;
        desc.layers[0].planes[1].offset = 1920 * 1080;
        desc.layers[0].planes[1].pitch = 1920;
        let layout = layout_from_descriptor(&desc).expect("valid");
        let parsed = parse_layout(&layout).expect("parse");
        assert_eq!(parsed.planes, vec![(5, 0, 1920), (5, 1920 * 1080, 1920)]);
    }
}
