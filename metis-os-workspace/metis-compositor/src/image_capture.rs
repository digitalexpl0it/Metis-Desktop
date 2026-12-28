//! ext-image-copy-capture / ext-image-capture-source support for portal clients.
//!
//! Capture frames are queued from the Wayland protocol handler and fulfilled on
//! the next GL render pass when a [`GlesRenderer`] is available.
//!
//! On the DRM backend, sessions advertise dmabuf constraints so ScreenCast
//! clients can attach GBM buffers and avoid a GLES `copy_framebuffer` readback.
//! Nested winit keeps SHM-only constraints.

use std::collections::HashMap;
use std::time::Instant;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer as AllocBuffer, Fourcc, Modifier};
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::AsRenderElements;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind, BufferType, ExportMem, Offscreen, Texture, buffer_type};
use smithay::output::{Output, WeakOutput};
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm};
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle;
use smithay::wayland::image_capture_source::{
    ImageCaptureSource, ImageCaptureSourceHandler, ImageCaptureSourceState,
    OutputCaptureSourceHandler, OutputCaptureSourceState, ToplevelCaptureSourceHandler,
    ToplevelCaptureSourceState,
};
use smithay::wayland::image_copy_capture::{
    BufferConstraints, CaptureFailureReason, DmabufConstraints, Frame, ImageCopyCaptureHandler,
    ImageCopyCaptureState, Session, SessionRef,
};
use smithay::wayland::shm::{BufferAccessError, with_buffer_contents, with_buffer_contents_mut};

use crate::render::CLEAR_COLOR;
use crate::state::MetisState;

/// What one capture frame shows.
#[derive(Debug, Clone)]
pub(crate) enum CaptureTarget {
    Output(Output),
    /// A single window from [`crate::windows::WindowRegistry`].
    Window(u32),
}

/// Stored on a toplevel capture source.
struct ToplevelSource {
    id: u32,
    handle: ForeignToplevelHandle,
}

/// Largest edge of a window capture buffer.
const MAX_WINDOW_CAPTURE_EDGE: i32 = 8192;

/// A capture frame waiting for the compositor renderer.
pub(crate) struct PendingCapture {
    pub target: CaptureTarget,
    pub draw_cursor: bool,
    pub frame: Frame,
}

pub struct ImageCaptureRuntime {
    pub image_capture_source: ImageCaptureSourceState,
    pub output_capture_source: OutputCaptureSourceState,
    pub toplevel_capture_source: ToplevelCaptureSourceState,
    pub image_copy_capture: ImageCopyCaptureState,
    /// Owned sessions — dropping a [`Session`] stops capture for the client.
    active_sessions: Vec<Session>,
    pub(crate) pending: Vec<PendingCapture>,
}

impl ImageCaptureRuntime {
    pub fn new(display: &smithay::reexports::wayland_server::DisplayHandle) -> Self {
        Self {
            image_capture_source: ImageCaptureSourceState::new(),
            output_capture_source: OutputCaptureSourceState::new::<MetisState>(display),
            toplevel_capture_source: {
                let dh = display.clone();
                ToplevelCaptureSourceState::new_with_filter::<MetisState, _>(
                    display,
                    move |client| {
                        client
                            .get_credentials(&dh)
                            // SAFETY: geteuid has no preconditions.
                            .is_ok_and(|creds| creds.uid == unsafe { libc::geteuid() })
                    },
                )
            },
            image_copy_capture: ImageCopyCaptureState::new::<MetisState>(display),
            active_sessions: Vec::new(),
            pending: Vec::new(),
        }
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// True while a portal ScreenCast / image-copy-capture client holds a session
    /// (e.g. gnome-remote-desktop). Night light is suppressed on every render
    /// target during screencast so the local desktop matches the remote stream.
    pub fn screencast_active(&self) -> bool {
        !self.active_sessions.is_empty()
    }

    pub(crate) fn take_pending(&mut self) -> Vec<PendingCapture> {
        std::mem::take(&mut self.pending)
    }

    /// Stop every capture of window `id`. Returns true when the last
    /// screencast session ended.
    pub fn stop_window(&mut self, id: u32) -> bool {
        let was_active = self.screencast_active();
        self.active_sessions
            .retain(|session| window_id_for_source(&session.source()) != Some(id));
        was_active && !self.screencast_active()
    }

    pub fn cleanup(&mut self) {
        self.image_copy_capture.cleanup();
    }
}

impl ImageCaptureSourceHandler for MetisState {
    fn source_destroyed(&mut self, _source: ImageCaptureSource) {}
}

impl OutputCaptureSourceHandler for MetisState {
    fn output_capture_source_state(&mut self) -> &mut OutputCaptureSourceState {
        &mut self.image_capture.output_capture_source
    }

    fn output_source_created(&mut self, source: ImageCaptureSource, output: &Output) {
        source.user_data().insert_if_missing(|| output.downgrade());
    }
}

impl ToplevelCaptureSourceHandler for MetisState {
    fn toplevel_capture_source_state(&mut self) -> &mut ToplevelCaptureSourceState {
        &mut self.image_capture.toplevel_capture_source
    }

    fn toplevel_source_created(
        &mut self,
        source: ImageCaptureSource,
        toplevel: ForeignToplevelHandle,
    ) {
        if let Some(id) = parse_toplevel_identifier(&toplevel.identifier()) {
            source.user_data().insert_if_missing(|| ToplevelSource {
                id,
                handle: toplevel,
            });
        }
    }
}

/// Inverse of [`crate::surface_scale::foreign_toplevel_identifier`].
fn parse_toplevel_identifier(identifier: &str) -> Option<u32> {
    identifier.strip_prefix("metis-")?.parse().ok()
}

fn window_id_for_source(source: &ImageCaptureSource) -> Option<u32> {
    source.user_data().get::<ToplevelSource>().map(|t| t.id)
}

fn target_for_source(source: &ImageCaptureSource) -> Option<CaptureTarget> {
    if let Some(toplevel) = source.user_data().get::<ToplevelSource>() {
        return (!toplevel.handle.is_closed()).then_some(CaptureTarget::Window(toplevel.id));
    }
    output_for_source(source).map(CaptureTarget::Output)
}

impl ImageCopyCaptureHandler for MetisState {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.image_capture.image_copy_capture
    }

    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        match target_for_source(source)? {
            CaptureTarget::Output(_) => output_constraints(self, source),
            CaptureTarget::Window(id) => window_constraints(self, id),
        }
    }

    fn new_session(&mut self, session: Session) {
        let source = session.source();
        if let Some(constraints) = self.capture_constraints(&source).filter(|_| source.alive()) {
            session.update_constraints(constraints);
        }
        self.image_capture.active_sessions.push(session);
        self.night_light_commit.increment();
        self.schedule_redraw();
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        self.image_capture
            .active_sessions
            .retain(|active| *active != session);
        if !self.image_capture.screencast_active() {
            self.night_light_commit.increment();
            self.schedule_redraw();
        }
    }

    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        let Some(target) = target_for_source(&session.source()) else {
            frame.fail(CaptureFailureReason::Stopped);
            return;
        };
        if let CaptureTarget::Window(id) = target {
            let Some(next) = window_constraints(self, id) else {
                frame.fail(CaptureFailureReason::Stopped);
                return;
            };
            if session
                .current_constraints()
                .is_none_or(|current| current.size != next.size)
            {
                // The window was resized: announce the new size and let the
                // client come back with a matching buffer.
                session.update_constraints(next);
                frame.fail(CaptureFailureReason::BufferConstraints);
                return;
            }
        }
        self.image_capture.pending.push(PendingCapture {
            target,
            draw_cursor: session.draw_cursor(),
            frame,
        });
        self.damaged = true;
        // DRM is heartbeat/vblank-driven — request_redraw() is a no-op there.
        // schedule_redraw() arms scan-out surfaces immediately so the pending
        // capture is fulfilled on the next render pass without waiting for input.
        self.schedule_redraw();
        self.request_redraw();
    }
}

fn output_for_source(source: &ImageCaptureSource) -> Option<Output> {
    source
        .user_data()
        .get::<WeakOutput>()
        .and_then(|weak| weak.upgrade())
}

fn output_constraints(
    state: &MetisState,
    source: &ImageCaptureSource,
) -> Option<BufferConstraints> {
    let output = output_for_source(source)?;
    let mode = output.current_mode()?;
    let dma = state.udev.as_ref().and_then(|udev| {
        udev.capture_dmabuf_formats.iter().next()?;
        let mut by_fourcc: HashMap<Fourcc, Vec<Modifier>> = HashMap::new();
        for fmt in udev.capture_dmabuf_formats.iter() {
            by_fourcc.entry(fmt.code).or_default().push(fmt.modifier);
        }
        // Prefer common ScreenCast-friendly formats first.
        let preferred = [
            Fourcc::Xrgb8888,
            Fourcc::Argb8888,
            Fourcc::Xbgr8888,
            Fourcc::Abgr8888,
        ];
        let mut formats = Vec::new();
        for code in preferred {
            if let Some(mods) = by_fourcc.remove(&code) {
                formats.push((code, mods));
            }
        }
        for (code, mods) in by_fourcc {
            formats.push((code, mods));
        }
        if formats.is_empty() {
            return None;
        }
        Some(DmabufConstraints {
            node: udev.render_node,
            formats,
        })
    });
    Some(BufferConstraints {
        size: mode.size.to_logical(1).to_buffer(1, Transform::Normal),
        shm: vec![
            wl_shm::Format::Argb8888,
            wl_shm::Format::Xrgb8888,
            wl_shm::Format::Abgr8888,
            wl_shm::Format::Xbgr8888,
        ],
        dma,
    })
}

fn window_output(state: &MetisState, name: &str) -> Option<Output> {
    state
        .space
        .outputs()
        .find(|o| o.name() == name)
        .or_else(|| state.space.outputs().next())
        .cloned()
}

fn window_capture_scale(state: &MetisState, id: u32) -> f64 {
    state
        .windows
        .get(id)
        .and_then(|r| window_output(state, &r.output))
        .map(|o| o.current_scale().fractional_scale())
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(1.0)
}

/// Physical buffer size for a window of `logical` size at `scale`.
fn window_buffer_size(logical: Size<i32, Logical>, scale: f64) -> Option<Size<i32, Buffer>> {
    if logical.w <= 0 || logical.h <= 0 {
        return None;
    }
    let edge = |v: i32| ((f64::from(v) * scale).round() as i32).clamp(1, MAX_WINDOW_CAPTURE_EDGE);
    Some(Size::from((edge(logical.w), edge(logical.h))))
}

/// Window capture is SHM-only: windows resize often, and every ScreenCast
/// consumer accepts shared-memory frames.
fn window_constraints(state: &MetisState, id: u32) -> Option<BufferConstraints> {
    let record = state.windows.get(id)?;
    let size = window_buffer_size(
        record.window.geometry().size,
        window_capture_scale(state, id),
    )?;
    Some(BufferConstraints {
        size,
        shm: vec![
            wl_shm::Format::Argb8888,
            wl_shm::Format::Xrgb8888,
            wl_shm::Format::Abgr8888,
            wl_shm::Format::Xbgr8888,
        ],
        dma: None,
    })
}

fn shm_to_fourcc(format: wl_shm::Format) -> Option<Fourcc> {
    match format {
        wl_shm::Format::Argb8888 => Some(Fourcc::Abgr8888),
        wl_shm::Format::Xrgb8888 => Some(Fourcc::Xbgr8888),
        wl_shm::Format::Abgr8888 => Some(Fourcc::Argb8888),
        wl_shm::Format::Xbgr8888 => Some(Fourcc::Xbgr8888),
        _ => None,
    }
}

pub(crate) fn render_output_to_buffer(
    state: &mut MetisState,
    renderer: &mut GlesRenderer,
    output: &Output,
    draw_cursor: bool,
    buffer: &WlBuffer,
) -> Result<Vec<Rectangle<i32, Buffer>>, CaptureFailureReason> {
    match buffer_type(buffer) {
        Some(BufferType::Dma) => {
            render_output_to_dmabuf(state, renderer, output, draw_cursor, buffer)
        }
        Some(BufferType::Shm) => render_output_to_shm(state, renderer, output, draw_cursor, buffer),
        _ => Err(CaptureFailureReason::BufferConstraints),
    }
}

fn render_output_to_dmabuf(
    state: &mut MetisState,
    renderer: &mut GlesRenderer,
    output: &Output,
    draw_cursor: bool,
    buffer: &WlBuffer,
) -> Result<Vec<Rectangle<i32, Buffer>>, CaptureFailureReason> {
    let mut dmabuf: Dmabuf = get_dmabuf(buffer)
        .map_err(|_| CaptureFailureReason::BufferConstraints)?
        .clone();
    let size = AllocBuffer::size(&dmabuf);
    if size.w <= 0 || size.h <= 0 {
        return Err(CaptureFailureReason::BufferConstraints);
    }

    let size_phys: Size<i32, Physical> = Size::from((size.w, size.h));
    let size_buf: Size<i32, Buffer> = Size::from((size.w, size.h));
    let output_scale = Scale::from(output.current_scale().fractional_scale());
    render_scene(
        state,
        renderer,
        output,
        draw_cursor,
        size_phys,
        |renderer, elements| {
            let mut framebuffer = renderer.bind(&mut dmabuf).map_err(|err| {
                tracing::warn!(?err, "capture dmabuf bind failed");
                CaptureFailureReason::Unknown
            })?;
            let mut damage_tracker =
                OutputDamageTracker::new(size_phys, output_scale, Transform::Normal);
            let result = damage_tracker
                .render_output(renderer, &mut framebuffer, 0, elements, CLEAR_COLOR)
                .map_err(|err| {
                    tracing::warn!(?err, "capture dmabuf render_output failed");
                    CaptureFailureReason::Unknown
                })?;
            if let Err(err) = result.sync.wait() {
                tracing::debug!(?err, "capture dmabuf sync wait interrupted");
            }
            Ok(())
        },
    )?;
    Ok(vec![Rectangle::from_size(size_buf)])
}

fn render_output_to_shm(
    state: &mut MetisState,
    renderer: &mut GlesRenderer,
    output: &Output,
    draw_cursor: bool,
    buffer: &WlBuffer,
) -> Result<Vec<Rectangle<i32, Buffer>>, CaptureFailureReason> {
    let (width, height) = with_buffer_contents(buffer, |_, _, data| (data.width, data.height))
        .map_err(map_buffer_error)?;

    if width <= 0 || height <= 0 {
        return Err(CaptureFailureReason::BufferConstraints);
    }
    let size_phys: Size<i32, Physical> = Size::from((width, height));
    let size_buf: Size<i32, Buffer> = Size::from((width, height));
    let output_scale = Scale::from(output.current_scale().fractional_scale());

    render_scene(
        state,
        renderer,
        output,
        draw_cursor,
        size_phys,
        |renderer, elements| render_elements_to_shm(renderer, elements, output_scale, buffer),
    )?;

    Ok(vec![Rectangle::from_size(size_buf)])
}

fn render_window_to_buffer(
    state: &mut MetisState,
    renderer: &mut GlesRenderer,
    id: u32,
    draw_cursor: bool,
    buffer: &WlBuffer,
) -> Result<Vec<Rectangle<i32, Buffer>>, CaptureFailureReason> {
    let record = state.windows.get(id).ok_or(CaptureFailureReason::Stopped)?;
    let window = record.window.clone();
    let output = window_output(state, &record.output);
    let scale = Scale::from(window_capture_scale(state, id));
    let geo = window.geometry();
    let size = window_buffer_size(geo.size, scale.x).ok_or(CaptureFailureReason::Stopped)?;

    let (width, height) = with_buffer_contents(buffer, |_, _, data| (data.width, data.height))
        .map_err(map_buffer_error)?;
    if width != size.w || height != size.h {
        return Err(CaptureFailureReason::BufferConstraints);
    }

    let geo_off = if window.x11_surface().is_some() {
        Point::<i32, Logical>::from((0, 0))
    } else {
        geo.loc
    };
    let loc =
        Point::<i32, Logical>::from((-geo_off.x, -geo_off.y)).to_physical_precise_round(scale);
    let surfaces = AsRenderElements::<GlesRenderer>::render_elements::<
        WaylandSurfaceRenderElement<GlesRenderer>,
    >(&window, renderer, loc, scale, 1.0);
    if surfaces.is_empty() {
        return Err(CaptureFailureReason::Unknown);
    }

    let mut elements = Vec::with_capacity(surfaces.len() + 1);
    if draw_cursor
        && let Some(origin) = state.space.element_location(&window)
        && let Some(pointer) = state.seat.get_pointer()
    {
        let at = pointer.current_location();
        let local = at - origin.to_f64();
        let inside = local.x >= 0.0
            && local.y >= 0.0
            && local.x < f64::from(geo.size.w)
            && local.y < f64::from(geo.size.h);
        if inside && !state.metis_bar_ui_hit(at) && state.window_id_at(at) == Some(id) {
            elements.extend(state.build_cursor_elements_at(renderer, local, scale));
        }
    }
    elements.extend(
        surfaces
            .into_iter()
            .map(crate::render::OutputStack::Surface),
    );

    render_elements_to_shm(renderer, &elements, scale, buffer)?;

    // Windows on a hidden workspace get no frame callbacks from scan-out, so
    // the shared app would freeze without this.
    if let Some(output) = output
        && state.space.element_location(&window).is_none()
    {
        window.send_frame(
            &output,
            state.start_time.elapsed(),
            Some(std::time::Duration::ZERO),
            |_, _| Some(output.clone()),
        );
    }
    Ok(vec![Rectangle::from_size(size)])
}

fn render_elements_to_shm(
    renderer: &mut GlesRenderer,
    elements: &[crate::render::OutputStack],
    output_scale: Scale<f64>,
    buffer: &WlBuffer,
) -> Result<(), CaptureFailureReason> {
    let (width, height, shm_format) =
        with_buffer_contents(buffer, |_, _, data| (data.width, data.height, data.format))
            .map_err(map_buffer_error)?;
    let copy_format = shm_to_fourcc(shm_format).ok_or(CaptureFailureReason::BufferConstraints)?;
    let size_phys: Size<i32, Physical> = Size::from((width, height));
    let size_buf: Size<i32, Buffer> = Size::from((width, height));
    let mut offscreen = Offscreen::<GlesTexture>::create_buffer(renderer, copy_format, size_buf)
        .map_err(|err| {
            tracing::warn!(?err, "capture offscreen buffer creation failed");
            CaptureFailureReason::Unknown
        })?;
    let mut framebuffer = renderer
        .bind(&mut offscreen)
        .map_err(|_| CaptureFailureReason::Unknown)?;

    let mut damage_tracker = OutputDamageTracker::new(size_phys, output_scale, Transform::Normal);
    if let Err(err) =
        damage_tracker.render_output(renderer, &mut framebuffer, 0, elements, CLEAR_COLOR)
    {
        tracing::warn!(?err, "capture render_output failed");
        return Err(CaptureFailureReason::Unknown);
    }

    let region = Rectangle::from_size(size_buf);
    let mapping = renderer
        .copy_framebuffer(&framebuffer, region, copy_format)
        .map_err(|_| CaptureFailureReason::Unknown)?;
    let map_size = mapping.size();
    let pixels = renderer
        .map_texture(&mapping)
        .map_err(|_| CaptureFailureReason::Unknown)?;

    let _ = with_buffer_contents_mut(buffer, |dst, dst_len, data| {
        if data.width != width || data.height != height {
            return Err(CaptureFailureReason::BufferConstraints);
        }
        copy_pixels_to_shm(
            pixels,
            map_size.w as usize,
            map_size.h as usize,
            dst,
            dst_len,
            data.stride as usize,
            data.width as usize,
            data.height as usize,
            data.format,
        )
    })
    .map_err(map_buffer_error)?;
    Ok(())
}

fn render_scene<F>(
    state: &mut MetisState,
    renderer: &mut GlesRenderer,
    output: &Output,
    draw_cursor: bool,
    size_phys: Size<i32, Physical>,
    finish: F,
) -> Result<(), CaptureFailureReason>
where
    F: FnOnce(&mut GlesRenderer, &[crate::render::OutputStack]) -> Result<(), CaptureFailureReason>,
{
    let output_scale = Scale::from(output.current_scale().fractional_scale());
    let render_origin: Point<i32, Physical> = state
        .space
        .output_geometry(output)
        .map(|g| g.loc.to_physical_precise_round(output_scale))
        .unwrap_or_default();

    let mut elements = state.build_render_elements(
        renderer,
        render_origin,
        output_scale,
        crate::night_light::RenderTargetInfo {
            size: size_phys,
            output_name: Some(output.name().as_str()),
            skip_night_light: true,
        },
        // Omit the screenshot picker and the in-session recording stop bar so
        // whole-screen captures / recordings do not bake UI chrome into the file.
        &["metis-screenshot", "metis-screenshot-record"],
        true,
    );
    if draw_cursor {
        let mut cursor = state.build_cursor_elements(renderer, output, output_scale);
        if !cursor.is_empty() {
            cursor.append(&mut elements);
            elements = cursor;
        }
    }

    finish(renderer, &elements)
}

/// Copy a GLES `Abgr8888` readback into a client `wl_shm` buffer.
///
/// Smithay renders capture targets as [`Fourcc::Abgr8888`] (R,G,B,A bytes in
/// memory). Wayland `ARGB8888` SHM expects B,G,R,(A|X) — a raw memcpy swaps red
/// and blue, which shows up as a warm/orange wash in portal screenshots and
/// screencasts.
#[allow(clippy::too_many_arguments)]
fn copy_pixels_to_shm(
    src: &[u8],
    src_stride_px: usize,
    height: usize,
    dst: *mut u8,
    dst_len: usize,
    dst_stride: usize,
    width: usize,
    buf_height: usize,
    shm_format: wl_shm::Format,
) -> Result<(), CaptureFailureReason> {
    let src_stride = src_stride_px * 4;
    if width == 0 || src_stride_px == 0 || dst_stride == 0 {
        return Err(CaptureFailureReason::BufferConstraints);
    }
    let needed = dst_stride.saturating_mul(buf_height);
    if needed > dst_len || src_stride.saturating_mul(height) > src.len() {
        return Err(CaptureFailureReason::BufferConstraints);
    }

    // SAFETY: bounds checked above; capture completes before the client mutates the buffer.
    unsafe {
        let dst_base = dst;
        for row in 0..height.min(buf_height) {
            let src_off = row * src_stride;
            let dst_off = row * dst_stride;
            for x in 0..width {
                let si = src_off + x * 4;
                let di = dst_off + x * 4;
                if si + 3 >= src.len() || di + 3 >= dst_len {
                    return Err(CaptureFailureReason::BufferConstraints);
                }
                let r = *src.get_unchecked(si);
                let g = *src.get_unchecked(si + 1);
                let b = *src.get_unchecked(si + 2);
                let a = *src.get_unchecked(si + 3);
                match shm_format {
                    wl_shm::Format::Argb8888 => {
                        *dst_base.add(di) = b;
                        *dst_base.add(di + 1) = g;
                        *dst_base.add(di + 2) = r;
                        *dst_base.add(di + 3) = a;
                    }
                    wl_shm::Format::Xrgb8888 => {
                        *dst_base.add(di) = b;
                        *dst_base.add(di + 1) = g;
                        *dst_base.add(di + 2) = r;
                        *dst_base.add(di + 3) = 255;
                    }
                    wl_shm::Format::Abgr8888 => {
                        *dst_base.add(di) = r;
                        *dst_base.add(di + 1) = g;
                        *dst_base.add(di + 2) = b;
                        *dst_base.add(di + 3) = a;
                    }
                    wl_shm::Format::Xbgr8888 => {
                        *dst_base.add(di) = r;
                        *dst_base.add(di + 1) = g;
                        *dst_base.add(di + 2) = b;
                        *dst_base.add(di + 3) = 255;
                    }
                    _ => return Err(CaptureFailureReason::BufferConstraints),
                }
            }
        }
    }
    Ok(())
}

fn map_buffer_error(err: BufferAccessError) -> CaptureFailureReason {
    match err {
        BufferAccessError::NotManaged | BufferAccessError::BadMap => {
            CaptureFailureReason::BufferConstraints
        }
        BufferAccessError::NotReadable | BufferAccessError::NotWritable => {
            CaptureFailureReason::Unknown
        }
    }
}

pub(crate) fn finish_pending_captures(
    state: &mut MetisState,
    renderer: &mut GlesRenderer,
    start_time: Instant,
) {
    let pending = state.image_capture.take_pending();
    for job in pending {
        let buffer = job.frame.buffer();
        let result = match &job.target {
            CaptureTarget::Output(output) => {
                render_output_to_buffer(state, renderer, output, job.draw_cursor, &buffer)
            }
            CaptureTarget::Window(id) => {
                render_window_to_buffer(state, renderer, *id, job.draw_cursor, &buffer)
            }
        };
        match result {
            Ok(damage) => {
                job.frame
                    .success(Transform::Normal, Some(damage), start_time.elapsed());
            }
            Err(reason) => job.frame.fail(reason),
        }
    }
    state.image_capture.cleanup();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toplevel_identifier_round_trips() {
        let ident = crate::surface_scale::foreign_toplevel_identifier(42);
        assert_eq!(parse_toplevel_identifier(&ident), Some(42));
        assert_eq!(parse_toplevel_identifier("other-1"), None);
    }

    #[test]
    fn window_buffer_follows_scale_and_rejects_empty() {
        assert_eq!(
            window_buffer_size(Size::from((800, 600)), 1.5),
            Some(Size::from((1200, 900)))
        );
        assert_eq!(window_buffer_size(Size::from((0, 600)), 1.0), None);
        assert_eq!(
            window_buffer_size(Size::from((20000, 10)), 1.0).map(|s| s.w),
            Some(MAX_WINDOW_CAPTURE_EDGE)
        );
    }

    #[test]
    fn argb8888_shm_swaps_red_and_blue_from_gl_readback() {
        let src = [69_u8, 68, 132, 255];
        let mut dst = [0_u8; 4];
        copy_pixels_to_shm(
            &src,
            1,
            1,
            dst.as_mut_ptr(),
            dst.len(),
            4,
            1,
            1,
            wl_shm::Format::Argb8888,
        )
        .expect("copy");
        assert_eq!(dst, [132, 68, 69, 255]);
    }

    #[test]
    fn abgr8888_shm_keeps_gl_byte_order() {
        let src = [69_u8, 68, 132, 255];
        let mut dst = [0_u8; 4];
        copy_pixels_to_shm(
            &src,
            1,
            1,
            dst.as_mut_ptr(),
            dst.len(),
            4,
            1,
            1,
            wl_shm::Format::Abgr8888,
        )
        .expect("copy");
        assert_eq!(dst, src);
    }
}
