//! VAAPI zero-copy input (Phase 24 E / J4).
//!
//! - [`VaapiNv12Import`]: the compositor's NV12 export is imported as a VA
//!   surface (`av_hwframe_map` from a `DRM_PRIME` frame) and encoded directly.
//!   No video processor needed, so it works on drivers without VPP.
//! - [`VaapiVppUpload`]: XRGB exports go `DRM_PRIME` → `hwmap` (on the
//!   encoder's VAAPI device) → `scale_vaapi` RGB→NV12, for GPUs that have a
//!   video processor.
//!
//! Both hand the encoder surfaces on the encoder's own VADisplay; the encoder
//! reads the surface id from the frame, so no copy into its pool is needed.

use std::ffi::{CStr, CString};
use std::ptr;

use ffmpeg_next::ffi;
use ffmpeg_next::format::Pixel;

use crate::convert::{Nv12ExportLayout, VAAPI_VPP_COLOR_ARGS, check, pixel_as_i32};
use crate::types::{EncodeError, EncodeInput, EncodeResult};
use crate::zerocopy_drm::DrmImport;

fn set_frame_props(frame: *mut ffi::AVFrame, pts: i64, keyframe: bool) {
    // SAFETY: caller passes a valid frame.
    unsafe {
        (*frame).pts = pts;
        (*frame).pict_type = if keyframe {
            ffi::AVPictureType::AV_PICTURE_TYPE_I
        } else {
            ffi::AVPictureType::AV_PICTURE_TYPE_NONE
        };
    }
}

/// NV12 dmabuf → VA surface (no copy, no VPP).
pub(crate) struct VaapiNv12Import {
    drm: DrmImport,
    layout: Nv12ExportLayout,
    /// VAAPI frames context derived from the DRM one (surfaces are imports).
    va_frames: *mut ffi::AVBufferRef,
}

// Safety: owned refs, used by one encoder thread at a time.
unsafe impl Send for VaapiNv12Import {}

impl VaapiNv12Import {
    /// # Safety
    /// `va_device` must be a live VAAPI device ref.
    pub(crate) unsafe fn open(
        va_device: *mut ffi::AVBufferRef,
        render_node: &CStr,
        width: u32,
        height: u32,
    ) -> EncodeResult<Self> {
        let layout = Nv12ExportLayout::new(width, height);
        let drm = DrmImport::open_padded(
            render_node,
            (width, height),
            (layout.surface_width, layout.surface_height),
            Pixel::NV12,
        )?;
        let mut va_frames = ptr::null_mut();
        // SAFETY: live device + DRM frames context.
        let err = unsafe {
            ffi::av_hwframe_ctx_create_derived(
                &mut va_frames,
                ffi::AVPixelFormat::AV_PIX_FMT_VAAPI,
                va_device,
                drm.frames(),
                0,
            )
        };
        if err < 0 {
            return Err(EncodeError::Unavailable(format!(
                "derive VAAPI frames from DRM_PRIME failed ({err})"
            )));
        }
        tracing::info!(
            width,
            height,
            "metis-encode: VAAPI NV12 dmabuf import ready"
        );
        Ok(Self {
            drm,
            layout,
            va_frames,
        })
    }

    /// Import `input` into `hw_out` as a VA surface.
    ///
    /// # Safety
    /// `hw_out` is a valid, exclusively owned frame.
    pub(crate) unsafe fn import(
        &mut self,
        input: &EncodeInput<'_>,
        hw_out: *mut ffi::AVFrame,
        pts: i64,
        keyframe: bool,
    ) -> EncodeResult<()> {
        self.check_padding(input)?;
        let drm_frame = self.drm.wrap(input)?;
        // SAFETY: `hw_out` is ours; the mapping keeps `drm_frame`'s buffer
        // (and its dup'd fd) alive until the encoder releases the surface.
        unsafe {
            ffi::av_frame_unref(hw_out);
            (*hw_out).format = pixel_as_i32(Pixel::VAAPI);
            (*hw_out).hw_frames_ctx = ffi::av_buffer_ref(self.va_frames);
            if (*hw_out).hw_frames_ctx.is_null() {
                return Err(EncodeError::Ffmpeg(
                    "av_buffer_ref(va frames) failed".into(),
                ));
            }
            let err = ffi::av_hwframe_map(hw_out, drm_frame.0, ffi::AV_HWFRAME_MAP_READ as i32);
            if err < 0 {
                ffi::av_frame_unref(hw_out);
                return Err(EncodeError::Unavailable(format!(
                    "map NV12 dmabuf to VA surface failed ({err})"
                )));
            }
            // The surface is padded; the encoder codes the visible size.
            (*hw_out).width = input.width as i32;
            (*hw_out).height = input.height as i32;
        }
        set_frame_props(hw_out, pts, keyframe);
        Ok(())
    }
}

impl VaapiNv12Import {
    /// The VA surface covers the padded size, so the buffer must too.
    fn check_padding(&self, input: &EncodeInput<'_>) -> EncodeResult<()> {
        let pitch = u64::from(input.strides.first().copied().unwrap_or(input.stride));
        let uv_offset = u64::from(input.offsets.get(1).copied().unwrap_or(0));
        let need = self.layout.required_len(pitch, uv_offset);
        let have = input
            .fds
            .first()
            .and_then(|fd| crate::convert::dmabuf_size(*fd))
            .map_or(u64::MAX, |n| n as u64);
        if pitch < u64::from(self.layout.surface_width)
            || uv_offset < pitch * u64::from(self.layout.surface_height)
            || need > have
        {
            return Err(EncodeError::InvalidInput(format!(
                "NV12 buffer is not in the padded export layout ({}x{} surface, pitch {pitch}, \
                 CbCr at {uv_offset}, {have} bytes)",
                self.layout.surface_width, self.layout.surface_height
            )));
        }
        Ok(())
    }
}

impl Drop for VaapiNv12Import {
    fn drop(&mut self) {
        // SAFETY: our own ref (or null); `drm` drops after it.
        unsafe { ffi::av_buffer_unref(&mut self.va_frames) };
    }
}

/// XRGB dmabuf → `hwmap` → `scale_vaapi` NV12 (needs a VAAPI video processor).
pub(crate) struct VaapiVppUpload {
    drm: DrmImport,
    graph: *mut ffi::AVFilterGraph,
    src: *mut ffi::AVFilterContext,
    sink: *mut ffi::AVFilterContext,
}

// Safety: owned graph, used by one encoder thread at a time.
unsafe impl Send for VaapiVppUpload {}

struct GraphGuard(*mut ffi::AVFilterGraph);

impl Drop for GraphGuard {
    fn drop(&mut self) {
        // SAFETY: our own graph (or null).
        unsafe { ffi::avfilter_graph_free(&mut self.0) };
    }
}

impl VaapiVppUpload {
    /// # Safety
    /// `va_device` must be a live VAAPI device ref.
    pub(crate) unsafe fn open(
        va_device: *mut ffi::AVBufferRef,
        render_node: &CStr,
        width: u32,
        height: u32,
        sw_format: Pixel,
    ) -> EncodeResult<Self> {
        let drm = DrmImport::open(render_node, width, height, sw_format)?;
        let unavailable = |what: &str| EncodeError::Unavailable(format!("VAAPI VPP: {what}"));
        // SAFETY: filter graph construction; the guard frees it on error.
        unsafe {
            let graph = GraphGuard(ffi::avfilter_graph_alloc());
            if graph.0.is_null() {
                return Err(EncodeError::Ffmpeg("avfilter_graph_alloc failed".into()));
            }
            let get = |name: &CStr| ffi::avfilter_get_by_name(name.as_ptr());
            let (buffersrc, hwmap, scale, buffersink) = (
                get(c"buffer"),
                get(c"hwmap"),
                get(c"scale_vaapi"),
                get(c"buffersink"),
            );
            if buffersrc.is_null() || hwmap.is_null() || scale.is_null() || buffersink.is_null() {
                return Err(unavailable(
                    "filters buffer/hwmap/scale_vaapi/buffersink missing",
                ));
            }
            let src_args = CString::new(format!(
                "video_size={width}x{height}:pix_fmt={}:time_base=1/60:pixel_aspect=1/1",
                pixel_as_i32(Pixel::DRM_PRIME)
            ))
            .map_err(|e| EncodeError::InvalidInput(e.to_string()))?;
            let scale_args = CString::new(format!(
                "w={width}:h={height}:format=nv12:{VAAPI_VPP_COLOR_ARGS}"
            ))
            .map_err(|e| EncodeError::InvalidInput(e.to_string()))?;

            let mut map = ptr::null_mut();
            let mut vpp = ptr::null_mut();
            let mut sink = ptr::null_mut();
            let create = |out: &mut *mut ffi::AVFilterContext,
                          f: *const ffi::AVFilter,
                          name: &CStr,
                          args: *const libc::c_char| {
                ffi::avfilter_graph_create_filter(
                    out,
                    f,
                    name.as_ptr(),
                    args,
                    ptr::null_mut(),
                    graph.0,
                ) >= 0
            };
            // A hardware-format buffer source needs its frames context before
            // init, so allocate → set parameters → init.
            let src = ffi::avfilter_graph_alloc_filter(graph.0, buffersrc, c"in".as_ptr());
            if src.is_null() {
                return Err(unavailable("allocate buffer source"));
            }
            let par = ffi::av_buffersrc_parameters_alloc();
            if par.is_null() {
                return Err(EncodeError::Ffmpeg(
                    "av_buffersrc_parameters_alloc failed".into(),
                ));
            }
            (*par).format = pixel_as_i32(Pixel::DRM_PRIME);
            (*par).width = width as i32;
            (*par).height = height as i32;
            (*par).time_base = ffi::AVRational { num: 1, den: 60 };
            (*par).hw_frames_ctx = ffi::av_buffer_ref(drm.frames());
            let par_err = ffi::av_buffersrc_parameters_set(src, par);
            ffi::av_buffer_unref(&mut (*par).hw_frames_ctx);
            ffi::av_free(par as *mut _);
            if par_err < 0 {
                return Err(unavailable(&format!("buffersrc parameters ({par_err})")));
            }
            if ffi::avfilter_init_str(src, src_args.as_ptr()) < 0 {
                return Err(unavailable("init buffer source"));
            }
            if !create(&mut map, hwmap, c"hwmap", c"mode=read".as_ptr()) {
                return Err(unavailable("create hwmap"));
            }
            // hwmap derives VAAPI frames from the DRM ones on this device —
            // the encoder's own VADisplay.
            (*map).hw_device_ctx = ffi::av_buffer_ref(va_device);
            if !create(&mut vpp, scale, c"vpp", scale_args.as_ptr()) {
                return Err(unavailable("create scale_vaapi"));
            }
            if !create(&mut sink, buffersink, c"out", ptr::null()) {
                return Err(unavailable("create buffersink"));
            }
            if ffi::avfilter_link(src, 0, map, 0) < 0
                || ffi::avfilter_link(map, 0, vpp, 0) < 0
                || ffi::avfilter_link(vpp, 0, sink, 0) < 0
            {
                return Err(unavailable("avfilter_link"));
            }
            let err = ffi::avfilter_graph_config(graph.0, ptr::null_mut());
            if err < 0 {
                return Err(unavailable(&format!(
                    "graph config failed ({err}) — driver has no video processor?"
                )));
            }
            tracing::info!(
                width,
                height,
                "metis-encode: VAAPI zero-copy upload ready (DRM_PRIME + scale_vaapi)"
            );
            let graph_ptr = graph.0;
            std::mem::forget(graph);
            Ok(Self {
                drm,
                graph: graph_ptr,
                src,
                sink,
            })
        }
    }

    /// Convert `input` on the GPU into `hw_out` (an NV12 VA surface).
    ///
    /// # Safety
    /// `hw_out` is a valid, exclusively owned frame.
    pub(crate) unsafe fn upload(
        &mut self,
        input: &EncodeInput<'_>,
        hw_out: *mut ffi::AVFrame,
        pts: i64,
        keyframe: bool,
    ) -> EncodeResult<()> {
        let drm_frame = self.drm.wrap(input)?;
        // SAFETY: live graph; frames are ours. buffersrc takes the frame's
        // references (flags 0), leaving an empty frame to free.
        unsafe {
            (*drm_frame.0).pts = pts;
            check(ffi::av_buffersrc_add_frame_flags(self.src, drm_frame.0, 0))?;
            ffi::av_frame_unref(hw_out);
            check(ffi::av_buffersink_get_frame(self.sink, hw_out))?;
        }
        set_frame_props(hw_out, pts, keyframe);
        Ok(())
    }
}

/// Build the XRGB → NV12 video-processor graph on a fresh VAAPI device for
/// `render_node` and tear it down. Run inside `metis-encode-probe vpp` — a
/// libva abort must not reach the caller.
pub fn probe_vaapi_vpp_in_process(render_node: &str) -> EncodeResult<()> {
    let node = CString::new(render_node).map_err(|e| EncodeError::InvalidInput(e.to_string()))?;
    let mut device: *mut ffi::AVBufferRef = ptr::null_mut();
    // SAFETY: plain device creation; `device` is released below.
    let err = unsafe {
        ffi::av_hwdevice_ctx_create(
            &mut device,
            ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            node.as_ptr(),
            ptr::null_mut(),
            0,
        )
    };
    if err < 0 {
        return Err(EncodeError::Unavailable(format!(
            "VAAPI device on {render_node} ({err})"
        )));
    }
    // SAFETY: live device ref; the graph holds its own references.
    let opened = unsafe { VaapiVppUpload::open(device, &node, 256, 144, Pixel::BGRZ) }.map(drop);
    // SAFETY: our reference from av_hwdevice_ctx_create.
    unsafe { ffi::av_buffer_unref(&mut device) };
    opened
}

impl Drop for VaapiVppUpload {
    fn drop(&mut self) {
        // SAFETY: our own graph; `drm` (frames the graph references) drops after.
        unsafe { ffi::avfilter_graph_free(&mut self.graph) };
        self.src = ptr::null_mut();
        self.sink = ptr::null_mut();
    }
}
