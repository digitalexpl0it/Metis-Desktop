//! NV12 conversion of the Metis Remote stream export (Phase 24 J4).
//!
//! The export compose still lands in a LINEAR XRGB slot (sparse-damage reuse
//! depends on it). Two GLES passes then read that slot and write BT.601
//! limited-range YUV into one LINEAR `R8` buffer laid out as NV12
//! ([`Nv12ExportLayout`]): luma through an `R8` view at offset 0, interleaved
//! CbCr through a half-size `GR88` view at the CbCr offset. The encoder takes
//! the result without colour conversion — Intel VAAPI imports it as a VA
//! surface, NVENC uploads it once, software encoders only split chroma.
//!
//! Colour maths match `metis_encode::convert` (swscale pinned to
//! `SWS_CS_ITU601`, limited range), so streams look the same whichever side
//! converts. Padding rows / columns repeat the edge pixels (the shader clamps
//! its sample point) — macroblocks past the visible frame stay cheap to code.

use std::cell::RefCell;
use std::os::fd::OwnedFd;

use metis_encode::{DRM_FORMAT_NV12, Nv12ExportLayout};
use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags};
use smithay::backend::allocator::{Allocator, Buffer as AllocBuffer, Fourcc, Modifier};
use smithay::backend::renderer::gles::{
    GlesError, GlesRenderer, GlesTexProgram, Uniform, UniformName, UniformType,
};
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::{
    Bind, Color32F, Frame, ImportDma, Renderer, Texture, TextureFilter,
};
use smithay::utils::{Physical, Rectangle, Size, Transform};

/// Fourcc the encoder sees for an NV12 export.
pub(crate) const NV12_FOURCC: u32 = DRM_FORMAT_NV12;

/// Clear values for the planes (video black) — only visible if a pass draws
/// nothing, e.g. a zero-sized source.
const Y_BLACK: f32 = 16.0 / 255.0;
const C_NEUTRAL: f32 = 128.0 / 255.0;

const SHADER_HEAD: &str = r#"#version 100

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
uniform vec2 clamp_max;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

vec3 sample_rgb() {
    return texture2D(tex, clamp(v_coords, vec2(0.0), clamp_max)).rgb;
}
"#;

/// BT.601 limited: Y = 16 + 219·(0.299 R + 0.587 G + 0.114 B).
const Y_MAIN: &str = r#"
void main() {
    float y = 16.0 + dot(sample_rgb(), vec3(65.481, 128.553, 24.966));
    gl_FragColor = vec4(y / 255.0, 0.0, 0.0, 1.0);
}
"#;

/// BT.601 limited chroma; `GR88` stores R (Cb) in byte 0, G (Cr) in byte 1 —
/// NV12's CbCr order. The 2× minification with linear filtering lands every
/// sample between four source pixels, so each chroma texel is their average.
const UV_MAIN: &str = r#"
void main() {
    vec3 rgb = sample_rgb();
    float cb = 128.0 + dot(rgb, vec3(-37.797, -74.203, 112.0));
    float cr = 128.0 + dot(rgb, vec3(112.0, -93.786, -18.214));
    gl_FragColor = vec4(cb / 255.0, cr / 255.0, 0.0, 1.0);
}
"#;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Nv12Error {
    #[error("NV12 export allocate: {0}")]
    Allocate(String),
    #[error("NV12 export: {0}")]
    Layout(String),
    #[error("NV12 export GL: {0}")]
    Gl(#[from] GlesError),
}

/// Owned plane FDs, offsets and strides of one NV12 export.
pub(crate) type Nv12Planes = (Vec<OwnedFd>, Vec<u32>, Vec<u32>);

/// One pool slot: the whole `R8` buffer plus the two plane views the shaders
/// render into. Clones share the same buffer.
#[derive(Debug, Clone)]
pub(crate) struct Nv12Target {
    full: Dmabuf,
    y: Dmabuf,
    uv: Dmabuf,
    layout: Nv12ExportLayout,
    width: u32,
    height: u32,
    pitch: u32,
    uv_offset: u32,
}

impl Nv12Target {
    /// Allocate a LINEAR `R8` buffer for a `width × height` output.
    pub(crate) fn allocate<A>(allocator: &mut A, width: u32, height: u32) -> Result<Self, Nv12Error>
    where
        A: Allocator<Buffer = Dmabuf>,
        A::Error: std::fmt::Display,
    {
        if width == 0 || height == 0 {
            return Err(Nv12Error::Layout("zero-sized output".into()));
        }
        let layout = Nv12ExportLayout::new(width, height);
        let full = allocator
            .create_buffer(
                layout.buffer_width,
                layout.buffer_height,
                Fourcc::R8,
                &[Modifier::Linear],
            )
            .map_err(|e| Nv12Error::Allocate(e.to_string()))?;
        let format = AllocBuffer::format(&full);
        if format.modifier != Modifier::Linear || format.code != Fourcc::R8 {
            return Err(Nv12Error::Allocate(format!(
                "expected LINEAR R8, got {:?}/{:?}",
                format.code, format.modifier
            )));
        }
        let pitch = full
            .strides()
            .next()
            .ok_or_else(|| Nv12Error::Layout("R8 buffer has no planes".into()))?;
        let base = full
            .offsets()
            .next()
            .ok_or_else(|| Nv12Error::Layout("R8 buffer has no planes".into()))?;
        if base != 0 || pitch < layout.buffer_width {
            return Err(Nv12Error::Layout(format!(
                "unexpected R8 plane (offset {base}, pitch {pitch})"
            )));
        }
        let uv_offset = u32::try_from(layout.uv_offset(pitch))
            .map_err(|_| Nv12Error::Layout("CbCr offset overflows u32".into()))?;
        let y = plane_view(
            &full,
            (layout.surface_width, layout.surface_height),
            Fourcc::R8,
            0,
            pitch,
        )?;
        let uv = plane_view(
            &full,
            (layout.uv_width, layout.uv_height),
            Fourcc::Gr88,
            uv_offset,
            pitch,
        )?;
        Ok(Self {
            full,
            y,
            uv,
            layout,
            width,
            height,
            pitch,
            uv_offset,
        })
    }

    pub(crate) fn matches(&self, width: u32, height: u32) -> bool {
        self.width == width && self.height == height
    }

    /// The whole buffer (pool bookkeeping).
    pub(crate) fn buffer(&self) -> &Dmabuf {
        &self.full
    }

    pub(crate) fn pitch(&self) -> u32 {
        self.pitch
    }

    /// Owned plane FDs / offsets / strides for the encoder: two planes in
    /// one buffer, as `DRM_FORMAT_NV12`.
    pub(crate) fn export_planes(&self) -> Result<Nv12Planes, Nv12Error> {
        let handle = self
            .full
            .handles()
            .next()
            .ok_or_else(|| Nv12Error::Layout("R8 buffer has no fd".into()))?;
        let dup = || {
            handle
                .try_clone_to_owned()
                .map_err(|e| Nv12Error::Layout(format!("dup NV12 fd: {e}")))
        };
        Ok((
            vec![dup()?, dup()?],
            vec![0, self.uv_offset],
            vec![self.pitch, self.pitch],
        ))
    }
}

fn plane_view(
    full: &Dmabuf,
    size: (u32, u32),
    fourcc: Fourcc,
    offset: u32,
    pitch: u32,
) -> Result<Dmabuf, Nv12Error> {
    let handle = full
        .handles()
        .next()
        .ok_or_else(|| Nv12Error::Layout("R8 buffer has no fd".into()))?;
    let fd = handle
        .try_clone_to_owned()
        .map_err(|e| Nv12Error::Layout(format!("dup NV12 fd: {e}")))?;
    let dims = (
        i32::try_from(size.0).map_err(|_| Nv12Error::Layout("plane too wide".into()))?,
        i32::try_from(size.1).map_err(|_| Nv12Error::Layout("plane too tall".into()))?,
    );
    let mut builder = Dmabuf::builder(dims, fourcc, Modifier::Linear, DmabufFlags::empty());
    if !builder.add_plane(fd, offset, pitch) {
        return Err(Nv12Error::Layout("plane view rejected".into()));
    }
    builder
        .build()
        .ok_or_else(|| Nv12Error::Layout(format!("{fourcc:?} plane view build failed")))
}

/// Compiled shaders of one GL context.
struct Programs {
    context: usize,
    y: GlesTexProgram,
    uv: GlesTexProgram,
}

thread_local! {
    /// Render-thread cache, keyed by EGL context (one per GPU renderer; a
    /// recreated renderer gets a new context and recompiles).
    static PROGRAMS: RefCell<Vec<Programs>> = const { RefCell::new(Vec::new()) };
}

fn context_key(renderer: &GlesRenderer) -> usize {
    renderer.egl_context().get_context_handle() as usize
}

fn programs(renderer: &mut GlesRenderer) -> Result<(GlesTexProgram, GlesTexProgram), Nv12Error> {
    let key = context_key(renderer);
    if let Some(found) = PROGRAMS.with_borrow(|cache| {
        cache
            .iter()
            .find(|p| p.context == key)
            .map(|p| (p.y.clone(), p.uv.clone()))
    }) {
        return Ok(found);
    }
    let uniforms = [UniformName::new("clamp_max", UniformType::_2f)];
    let y = renderer.compile_custom_texture_shader(format!("{SHADER_HEAD}{Y_MAIN}"), &uniforms)?;
    let uv =
        renderer.compile_custom_texture_shader(format!("{SHADER_HEAD}{UV_MAIN}"), &uniforms)?;
    PROGRAMS.with_borrow_mut(|cache| {
        cache.push(Programs {
            context: key,
            y: y.clone(),
            uv: uv.clone(),
        })
    });
    Ok((y, uv))
}

/// Convert the composed XRGB `source` into `target`. Returns the sync point
/// of the last pass (covers both — one context, in-order).
pub(crate) fn convert(
    renderer: &mut GlesRenderer,
    source: &Dmabuf,
    target: &mut Nv12Target,
) -> Result<SyncPoint, Nv12Error> {
    let (y_prog, uv_prog) = programs(renderer)?;
    let texture = renderer.import_dmabuf(source, None)?;
    let tex_size = texture.size();
    if tex_size.w <= 0 || tex_size.h <= 0 {
        return Err(Nv12Error::Layout("empty export source".into()));
    }
    let (tw, th) = (f64::from(tex_size.w), f64::from(tex_size.h));
    // Sample no further than the centre of the last row / column.
    let clamp_max = Uniform::new(
        "clamp_max",
        (((tw - 0.5) / tw) as f32, ((th - 0.5) / th) as f32),
    );
    let layout = target.layout;
    let surface = size_i32(layout.surface_width, layout.surface_height)?;
    let chroma = size_i32(layout.uv_width, layout.uv_height)?;
    // Source rect = padded surface in source pixels; texels past the edge
    // clamp to it.
    let src = Rectangle::<f64, _>::from_size(
        (
            f64::from(layout.surface_width),
            f64::from(layout.surface_height),
        )
            .into(),
    );
    renderer.downscale_filter(TextureFilter::Linear)?;

    let passes = [
        (&mut target.y, surface, &y_prog, [Y_BLACK, 0.0, 0.0, 1.0]),
        (
            &mut target.uv,
            chroma,
            &uv_prog,
            [C_NEUTRAL, C_NEUTRAL, 0.0, 1.0],
        ),
    ];
    let mut sync = SyncPoint::signaled();
    for (view, size, program, clear) in passes {
        let dst = Rectangle::<i32, Physical>::from_size(size);
        let mut framebuffer = renderer.bind(view)?;
        let mut frame = renderer.render(&mut framebuffer, size, Transform::Normal)?;
        frame.clear(
            Color32F::new(clear[0], clear[1], clear[2], clear[3]),
            &[dst],
        )?;
        frame.render_texture_from_to(
            &texture,
            src,
            dst,
            &[dst],
            &[dst],
            Transform::Normal,
            1.0,
            Some(program),
            std::slice::from_ref(&clamp_max),
        )?;
        sync = frame.finish()?;
    }
    Ok(sync)
}

fn size_i32(w: u32, h: u32) -> Result<Size<i32, Physical>, Nv12Error> {
    let w = i32::try_from(w).map_err(|_| Nv12Error::Layout("surface too wide".into()))?;
    let h = i32::try_from(h).map_err(|_| Nv12Error::Layout("surface too tall".into()))?;
    Ok((w, h).into())
}

#[cfg(test)]
mod tests {
    use std::os::fd::{AsFd, AsRawFd, OwnedFd};

    use smithay::backend::allocator::dmabuf::DmabufAllocator;
    use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
    use smithay::backend::drm::DrmDeviceFd;
    use smithay::backend::egl::{EGLContext, EGLDisplay};
    use smithay::utils::DeviceFd;

    use super::*;

    /// BT.601 limited reference, as swscale computes it with `SWS_CS_ITU601`.
    fn reference(rgb: [f64; 3]) -> [f64; 3] {
        let [r, g, b] = rgb;
        [
            16.0 + 65.481 * r + 128.553 * g + 24.966 * b,
            128.0 - 37.797 * r - 74.203 * g + 112.0 * b,
            128.0 + 112.0 * r - 93.786 * g - 18.214 * b,
        ]
    }

    #[test]
    fn reference_matches_encoder_red() {
        // metis-encode's colour checks expect red at Y 81, Cb 90, Cr 240.
        let [y, cb, cr] = reference([1.0, 0.0, 0.0]);
        assert_eq!([y.round(), cb.round(), cr.round()], [81.0, 90.0, 240.0]);
        let [y, cb, cr] = reference([1.0, 1.0, 1.0]);
        assert_eq!([y.round(), cb.round(), cr.round()], [235.0, 128.0, 128.0]);
        let [y, ..] = reference([0.0, 0.0, 0.0]);
        assert_eq!(y.round(), 16.0);
    }

    const W: u32 = 250;
    const H: u32 = 200;
    const COLOURS: [[f32; 3]; 4] = [
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [1.0, 1.0, 1.0],
    ];

    struct GpuScene {
        node: String,
        renderer: GlesRenderer,
        allocator: DmabufAllocator<GbmAllocator<DrmDeviceFd>>,
        /// `W × H` LINEAR XRGB with [`COLOURS`] in its quadrants (split at
        /// 124 / 100 so no chroma pair straddles two colours).
        source: Dmabuf,
    }

    /// Headless GLES on `METIS_TEST_RENDER_NODE`; `None` when that GPU cannot
    /// render into LINEAR XRGB (NVIDIA EGL — the XRGB export compose fails
    /// the same way there).
    fn gpu_scene() -> Option<GpuScene> {
        let node = std::env::var("METIS_TEST_RENDER_NODE")
            .unwrap_or_else(|_| "/dev/dri/renderD128".into());
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&node)
            .expect("open render node");
        let gbm = GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file))))
            .expect("gbm device");
        // SAFETY: the GBM device outlives the display and renderer below.
        let display = unsafe { EGLDisplay::new(gbm.clone()) }.expect("egl display");
        let context = EGLContext::new(&display).expect("egl context");
        // SAFETY: fresh context, used only on this thread.
        let mut renderer = unsafe { GlesRenderer::new(context) }.expect("gles renderer");
        let mut allocator =
            DmabufAllocator(GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING));

        let (w, h) = (W, H);
        let (split_x, split_y) = (124i32, 100i32);
        let mut source = allocator
            .create_buffer(w, h, Fourcc::Xrgb8888, &[Modifier::Linear])
            .expect("XRGB source");
        let drawn = {
            let size: Size<i32, Physical> = (w as i32, h as i32).into();
            let quads = [
                Rectangle::new((0, 0).into(), (split_x, split_y).into()),
                Rectangle::new((split_x, 0).into(), (w as i32 - split_x, split_y).into()),
                Rectangle::new((0, split_y).into(), (split_x, h as i32 - split_y).into()),
                Rectangle::new(
                    (split_x, split_y).into(),
                    (w as i32 - split_x, h as i32 - split_y).into(),
                ),
            ];
            let mut fb = match renderer.bind(&mut source) {
                Ok(fb) => fb,
                Err(err) => {
                    eprintln!("skipped: {node} cannot render into LINEAR XRGB ({err:?})");
                    return None;
                }
            };
            let mut frame = renderer
                .render(&mut fb, size, Transform::Normal)
                .expect("render source");
            for (rect, [r, g, b]) in quads.iter().zip(COLOURS) {
                frame
                    .clear(Color32F::new(r, g, b, 1.0), std::slice::from_ref(rect))
                    .expect("clear quadrant");
            }
            frame.finish().expect("finish source")
        };
        renderer.wait(&drawn).expect("source drawn");
        Some(GpuScene {
            node,
            renderer,
            allocator,
            source,
        })
    }

    /// Convert the quadrant scene on a real GPU and read the NV12 bytes back:
    /// every plane value within ±1 of the reference, padding repeating the
    /// edge.
    #[test]
    #[ignore = "needs a GPU render node; METIS_TEST_RENDER_NODE=/dev/dri/renderD12x"]
    fn gpu_conversion_matches_bt601_limited() {
        let Some(mut scene) = gpu_scene() else {
            return;
        };
        let (w, h) = (W, H);
        let mut target = Nv12Target::allocate(&mut scene.allocator, w, h).expect("NV12 target");
        let renderer = &mut scene.renderer;
        let sync = convert(renderer, &scene.source, &mut target).expect("convert");
        sync.wait().expect("conversion fence");
        renderer.wait(&sync).expect("gl wait");

        let (fds, offsets, strides) = target.export_planes().expect("planes");
        assert_eq!(fds.len(), 2);
        let layout = target.layout;
        let pitch = strides[0] as usize;
        let len = pitch * layout.buffer_height as usize;
        // SAFETY: mapping `len` bytes of a buffer at least that large; unmapped below.
        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fds[0].as_raw_fd(),
                0,
            )
        };
        assert_ne!(map, libc::MAP_FAILED, "mmap NV12 export");
        // SAFETY: `map` is a live read-only mapping of `len` bytes.
        let bytes = unsafe { std::slice::from_raw_parts(map.cast::<u8>(), len) };
        let y_at = |x: usize, y: usize| bytes[y * pitch + x];
        let uv_at = |x: usize, y: usize| {
            let i = offsets[1] as usize + y * pitch + x * 2;
            (bytes[i], bytes[i + 1])
        };
        let near = |got: u8, want: f64| (f64::from(got) - want).abs() <= 1.0;

        let probes = [(40usize, 40usize), (200, 40), (40, 150), (200, 150)];
        for ((px, py), rgb) in probes.iter().zip(COLOURS) {
            let want = reference(rgb.map(f64::from));
            let got_y = y_at(*px, *py);
            let (cb, cr) = uv_at(px / 2, py / 2);
            assert!(
                near(got_y, want[0]),
                "Y at ({px},{py}): {got_y} vs {want:?}"
            );
            assert!(near(cb, want[1]), "Cb at ({px},{py}): {cb} vs {want:?}");
            assert!(near(cr, want[2]), "Cr at ({px},{py}): {cr} vs {want:?}");
        }
        // Padding: columns past 249 and rows past 199 repeat the edge.
        let (sw, sh) = (
            layout.surface_width as usize,
            layout.surface_height as usize,
        );
        assert!(sw > w as usize && sh > h as usize);
        assert_eq!(y_at(sw - 1, 40), y_at(w as usize - 1, 40));
        assert_eq!(y_at(40, sh - 1), y_at(40, h as usize - 1));
        assert_eq!(y_at(sw - 1, sh - 1), y_at(w as usize - 1, h as usize - 1));
        assert_eq!(
            uv_at(sw / 2 - 1, sh / 2 - 1),
            uv_at(w as usize / 2 - 1, h as usize / 2 - 1)
        );
        // SAFETY: unmapping the mapping created above.
        unsafe { libc::munmap(map, len) };
    }

    /// The compositor's NV12 export feeds VAAPI H.264 with no copy: the
    /// encoder imports the buffer as a VA surface and emits an IDR.
    #[test]
    #[ignore = "needs a VAAPI render node; METIS_TEST_RENDER_NODE=/dev/dri/renderD12x"]
    fn gpu_nv12_export_encodes_zero_copy_on_vaapi() {
        use metis_encode::{
            EncodeInput, EncoderBackend, EncoderConfig, FfmpegHwEncoder, HwEncoder, RudpCodec,
            UploadPath,
        };
        let Some(mut scene) = gpu_scene() else {
            return;
        };
        let cfg = EncoderConfig {
            backend: EncoderBackend::Vaapi,
            codec: RudpCodec::H264,
            width: W,
            height: H,
            fps_hint: 30,
            bitrate_kbps: 4_000,
            gop_secs: 0,
        };
        let mut enc = match FfmpegHwEncoder::open(&cfg, &scene.node) {
            Ok(enc) => enc,
            Err(err) => {
                eprintln!("skipped: no VAAPI H.264 on {}: {err}", scene.node);
                return;
            }
        };
        let mut target = Nv12Target::allocate(&mut scene.allocator, W, H).expect("NV12 target");
        let mut packets = Vec::new();
        for seq in 0..3u64 {
            let sync = convert(&mut scene.renderer, &scene.source, &mut target).expect("convert");
            scene.renderer.wait(&sync).expect("gl wait");
            let (fds, offsets, strides) = target.export_planes().expect("planes");
            let borrowed: Vec<_> = fds.iter().map(|fd| fd.as_fd()).collect();
            let input = EncodeInput {
                seq,
                width: W,
                height: H,
                stride: strides[0],
                fourcc: NV12_FOURCC,
                modifier: u64::from(Modifier::Linear),
                fds: &borrowed,
                offsets: &offsets,
                strides: &strides,
                damage_full: true,
                damage: &[],
            };
            enc.submit(&input).expect("submit NV12 export");
            packets.extend(enc.drain().expect("drain"));
        }
        packets.extend(enc.flush().expect("flush"));
        assert!(
            packets.first().is_some_and(|p| p.is_keyframe),
            "first packet must be IDR"
        );
        assert_eq!(enc.upload_path(), Some(UploadPath::ZeroCopy));
    }
}
