//! Wrap compositor LINEAR dmabufs as FFmpeg `AV_PIX_FMT_DRM_PRIME` frames.
//!
//! FFmpeg only allows a `DRM_PRIME` frames context on a **DRM** device, so
//! [`DrmImport`] opens one on the encoder's render node and owns the frames
//! context that VAAPI surfaces are derived / mapped from. Each wrapped frame
//! owns `dup`s of the plane fds (closed when FFmpeg frees the descriptor), so
//! the encoder may hold the imported surface as long as it likes.

use std::ffi::CStr;
use std::os::fd::BorrowedFd;
use std::ptr;

use ffmpeg_next::ffi;
use ffmpeg_next::format::Pixel;

use crate::convert::{dmabuf_size, pixel_as_i32, validate_input};
use crate::types::{EncodeError, EncodeInput, EncodeResult};

/// Owned `AVFrame` (freed on drop).
pub(crate) struct AvFrame(pub(crate) *mut ffi::AVFrame);

impl AvFrame {
    pub(crate) fn alloc() -> EncodeResult<Self> {
        // SAFETY: plain allocation; null checked.
        let f = unsafe { ffi::av_frame_alloc() };
        if f.is_null() {
            return Err(EncodeError::Ffmpeg("av_frame_alloc failed".into()));
        }
        Ok(Self(f))
    }
}

impl Drop for AvFrame {
    fn drop(&mut self) {
        // SAFETY: our own frame (or null).
        unsafe { ffi::av_frame_free(&mut self.0) };
    }
}

/// DRM device + `DRM_PRIME` frames context for importing one frame format.
pub(crate) struct DrmImport {
    device: *mut ffi::AVBufferRef,
    frames: *mut ffi::AVBufferRef,
    /// Visible frame size (input validation).
    width: u32,
    height: u32,
    /// Imported surface size (≥ frame size; padded for NV12 exports).
    surface_width: u32,
    surface_height: u32,
}

// Safety: owned refs, used by one encoder thread at a time.
unsafe impl Send for DrmImport {}

impl DrmImport {
    /// Open a DRM device on `render_node` and a `DRM_PRIME` frames context
    /// whose software format is `sw_format` (XRGB family or NV12).
    pub(crate) fn open(
        render_node: &CStr,
        width: u32,
        height: u32,
        sw_format: Pixel,
    ) -> EncodeResult<Self> {
        Self::open_padded(render_node, (width, height), (width, height), sw_format)
    }

    /// Like [`Self::open`], but surfaces are `surface` sized (the buffer
    /// holds padding past the visible `frame`).
    pub(crate) fn open_padded(
        render_node: &CStr,
        frame: (u32, u32),
        surface: (u32, u32),
        sw_format: Pixel,
    ) -> EncodeResult<Self> {
        let (width, height) = frame;
        let (surface_width, surface_height) = surface;
        let w = i32::try_from(surface_width)
            .map_err(|_| EncodeError::InvalidInput("width out of range".into()))?;
        let h = i32::try_from(surface_height)
            .map_err(|_| EncodeError::InvalidInput("height out of range".into()))?;
        // SAFETY: FFmpeg allocation/initialisation; every failure path frees
        // what was created.
        unsafe {
            let mut device = ptr::null_mut();
            let err = ffi::av_hwdevice_ctx_create(
                &mut device,
                ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_DRM,
                render_node.as_ptr(),
                ptr::null_mut(),
                0,
            );
            if err < 0 {
                return Err(EncodeError::Unavailable(format!(
                    "DRM device on {} failed ({err})",
                    render_node.to_string_lossy()
                )));
            }
            let mut frames = ffi::av_hwframe_ctx_alloc(device);
            if frames.is_null() {
                ffi::av_buffer_unref(&mut device);
                return Err(EncodeError::Ffmpeg(
                    "av_hwframe_ctx_alloc(DRM_PRIME) failed".into(),
                ));
            }
            let fc = (*frames).data as *mut ffi::AVHWFramesContext;
            (*fc).format = Pixel::DRM_PRIME.into();
            (*fc).sw_format = sw_format.into();
            (*fc).width = w;
            (*fc).height = h;
            // User-supplied frames only; no pool.
            (*fc).initial_pool_size = 0;
            let err = ffi::av_hwframe_ctx_init(frames);
            if err < 0 {
                ffi::av_buffer_unref(&mut frames);
                ffi::av_buffer_unref(&mut device);
                return Err(EncodeError::Unavailable(format!(
                    "av_hwframe_ctx_init(DRM_PRIME) failed ({err})"
                )));
            }
            Ok(Self {
                device,
                frames,
                width,
                height,
                surface_width,
                surface_height,
            })
        }
    }

    /// The `DRM_PRIME` frames context (borrowed).
    pub(crate) fn frames(&self) -> *mut ffi::AVBufferRef {
        self.frames
    }

    /// Wrap `input` (XRGB family: one plane; NV12: Y + CbCr in one buffer)
    /// as a `DRM_PRIME` frame on this context.
    pub(crate) fn wrap(&self, input: &EncodeInput<'_>) -> EncodeResult<AvFrame> {
        let layout = validate_input(input, self.width, self.height)?;
        let desc = Descriptor::new(input, layout.fd, &layout.planes[..layout.plane_count])?;
        let frame = AvFrame::alloc()?;
        // SAFETY: `desc` ownership moves into the frame's buffer (freed by
        // `free_descriptor`); our own frame otherwise.
        unsafe {
            let raw = desc.into_raw();
            let buf = ffi::av_buffer_create(
                raw as *mut u8,
                std::mem::size_of::<ffi::AVDRMFrameDescriptor>(),
                Some(free_descriptor),
                ptr::null_mut(),
                0,
            );
            if buf.is_null() {
                free_descriptor(ptr::null_mut(), raw as *mut u8);
                return Err(EncodeError::Ffmpeg(
                    "av_buffer_create(DRM_PRIME) failed".into(),
                ));
            }
            (*frame.0).buf[0] = buf;
            (*frame.0).data[0] = raw as *mut u8;
            (*frame.0).format = pixel_as_i32(Pixel::DRM_PRIME);
            (*frame.0).width = self.surface_width as i32;
            (*frame.0).height = self.surface_height as i32;
            (*frame.0).hw_frames_ctx = ffi::av_buffer_ref(self.frames);
            if (*frame.0).hw_frames_ctx.is_null() {
                return Err(EncodeError::Ffmpeg(
                    "av_buffer_ref(drm frames) failed".into(),
                ));
            }
        }
        Ok(frame)
    }
}

impl Drop for DrmImport {
    fn drop(&mut self) {
        // SAFETY: our own refs (or null).
        unsafe {
            ffi::av_buffer_unref(&mut self.frames);
            ffi::av_buffer_unref(&mut self.device);
        }
    }
}

/// `av_malloc`ed `AVDRMFrameDescriptor` owning a `dup` of its object fd.
struct Descriptor(*mut ffi::AVDRMFrameDescriptor);

impl Descriptor {
    fn new(
        input: &EncodeInput<'_>,
        fd: BorrowedFd<'_>,
        planes: &[crate::convert::PlaneLayout],
    ) -> EncodeResult<Self> {
        let owned = fd
            .try_clone_to_owned()
            .map_err(|e| EncodeError::Ffmpeg(format!("dup dmabuf fd: {e}")))?;
        let size = dmabuf_size(fd).unwrap_or_else(|| {
            planes
                .iter()
                .map(|p| p.offset + p.stride * input.height as usize)
                .max()
                .unwrap_or(0)
        });
        // SAFETY: zeroed allocation of the plain C struct; null checked.
        let desc = unsafe { ffi::av_mallocz(std::mem::size_of::<ffi::AVDRMFrameDescriptor>()) }
            as *mut ffi::AVDRMFrameDescriptor;
        if desc.is_null() {
            return Err(EncodeError::Ffmpeg(
                "av_mallocz(AVDRMFrameDescriptor) failed".into(),
            ));
        }
        let to_isize = |v: usize| {
            isize::try_from(v)
                .map_err(|_| EncodeError::InvalidInput("plane layout overflow".into()))
        };
        let fill = || -> EncodeResult<()> {
            // SAFETY: `desc` is a valid zeroed descriptor we own.
            unsafe {
                (*desc).nb_objects = 1;
                (*desc).objects[0].size = size;
                (*desc).objects[0].format_modifier = input.modifier;
                (*desc).nb_layers = 1;
                let layer = &mut (*desc).layers[0];
                // NV12 is one layer with two planes (VAAPI's single-layer form).
                layer.format = input.fourcc;
                layer.nb_planes = planes.len() as i32;
                for (i, p) in planes.iter().enumerate() {
                    layer.planes[i].object_index = 0;
                    layer.planes[i].offset = to_isize(p.offset)?;
                    layer.planes[i].pitch = to_isize(p.stride)?;
                }
            }
            Ok(())
        };
        if let Err(err) = fill() {
            // SAFETY: our allocation; no fd stored yet.
            unsafe { ffi::av_free(desc as *mut _) };
            return Err(err);
        }
        // SAFETY: valid descriptor; fd ownership transfers to it.
        unsafe { (*desc).objects[0].fd = std::os::fd::IntoRawFd::into_raw_fd(owned) };
        Ok(Self(desc))
    }

    fn into_raw(self) -> *mut ffi::AVDRMFrameDescriptor {
        let p = self.0;
        std::mem::forget(self);
        p
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: we still own the descriptor and its fd.
        unsafe { free_descriptor(ptr::null_mut(), self.0 as *mut u8) };
    }
}

/// `AVBuffer` free callback: close the descriptor's object fds, free it.
unsafe extern "C" fn free_descriptor(_opaque: *mut libc::c_void, data: *mut u8) {
    let desc = data as *mut ffi::AVDRMFrameDescriptor;
    if desc.is_null() {
        return;
    }
    // SAFETY: called once per descriptor we allocated; fds are ours.
    unsafe {
        let desc = &*desc;
        let n = (desc.nb_objects.max(0) as usize).min(desc.objects.len());
        for obj in &desc.objects[..n] {
            if obj.fd >= 0 {
                libc::close(obj.fd);
            }
        }
        ffi::av_free(data as *mut _);
    }
}
