//! Per-window PNG thumbnails for Task View (compositor-rendered, not screen crops).
//!
//! A single output screenshot cannot show buried/maximized clients correctly —
//! every near-fullscreen crop is just whatever is currently on top. Instead we
//! render each window's own surfaces into an offscreen buffer on the GL thread
//! and write `$XDG_RUNTIME_DIR/metis/thumbs/{id}.png`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::AsRenderElements;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind, ExportMem, Offscreen, Texture};
use smithay::utils::{Physical, Point, Rectangle, Scale, Size, Transform};

use crate::render::CLEAR_COLOR;
use crate::state::MetisState;

const MAX_EDGE_PX: i32 = 320;
const MAX_QUEUE: usize = 24;
/// Re-render a window's thumb at most this often. Each capture on a hybrid-GPU
/// box forces the primary renderer and drops the render node's caches, so a
/// hovering shell must not be able to request one per frame.
const MIN_RECAPTURE: Duration = Duration::from_millis(400);

pub fn thumb_dir() -> PathBuf {
    metis_protocol::runtime_dir().join("thumbs")
}

pub fn thumb_path(id: u32) -> PathBuf {
    thumb_dir().join(format!("{id}.png"))
}

impl MetisState {
    pub(crate) fn queue_window_thumb(&mut self, id: u32) {
        if self.windows.get(id).is_none() {
            return;
        }
        if self.windows.is_minimized(id) {
            return;
        }
        if self
            .window_thumb_rendered_at
            .get(&id)
            .is_some_and(|at| at.elapsed() < MIN_RECAPTURE)
            && thumb_path(id).is_file()
        {
            return;
        }
        let q = &mut self.pending_window_thumbs;
        if q.iter().any(|&x| x == id) {
            return;
        }
        q.push_back(id);
        while q.len() > MAX_QUEUE {
            q.pop_front();
        }
        self.schedule_redraw();
    }

    pub(crate) fn has_pending_window_thumbs(&self) -> bool {
        !self.pending_window_thumbs.is_empty()
    }

    pub(crate) fn existing_window_thumbs(&self, ids: &[u32]) -> Vec<metis_protocol::WindowThumb> {
        ids.iter()
            .filter_map(|&id| {
                let path = thumb_path(id);
                path.is_file().then(|| metis_protocol::WindowThumb {
                    id,
                    path: path.to_string_lossy().into_owned(),
                })
            })
            .collect()
    }
}

pub(crate) fn process_pending_window_thumbs(state: &mut MetisState, renderer: &mut GlesRenderer) {
    if state.session_is_locked() {
        state.pending_window_thumbs.clear();
        return;
    }
    let ids: Vec<u32> = state.pending_window_thumbs.drain(..).collect();
    if ids.is_empty() {
        return;
    }
    let now = Instant::now();
    let mut encoded: Vec<(PathBuf, image::RgbaImage)> = Vec::with_capacity(ids.len());
    for id in ids {
        match render_window_thumb(state, renderer, id) {
            Ok(img) => {
                state.window_thumb_rendered_at.insert(id, now);
                encoded.push((thumb_path(id), img));
            }
            Err(err) => tracing::debug!(id, %err, "window thumb capture failed"),
        }
    }
    let windows = &state.windows;
    state
        .window_thumb_rendered_at
        .retain(|id, _| windows.get(*id).is_some());
    if encoded.is_empty() {
        return;
    }
    // PNG deflate is the slow half; keep it off the render loop.
    let spawn = std::thread::Builder::new()
        .name("metis-window-thumb".into())
        .spawn(move || write_thumbs(encoded));
    if let Err(err) = spawn {
        tracing::warn!(%err, "window thumb encoder thread failed to start");
    }
}

fn write_thumbs(thumbs: Vec<(PathBuf, image::RgbaImage)>) {
    if let Err(err) = std::fs::create_dir_all(thumb_dir()) {
        tracing::warn!(%err, "window thumb dir");
        return;
    }
    for (path, img) in thumbs {
        if let Err(err) = write_png_atomic(&path, &img) {
            tracing::debug!(?path, %err, "window thumb write failed");
        }
    }
}

/// Readers poll these files; a rename keeps them from loading a half-written PNG.
fn write_png_atomic(path: &Path, img: &image::RgbaImage) -> Result<(), String> {
    let tmp = path.with_extension("png.tmp");
    img.save_with_format(&tmp, image::ImageFormat::Png)
        .map_err(|err| format!("png encode {tmp:?}: {err}"))?;
    std::fs::rename(&tmp, path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp);
        format!("rename {tmp:?} -> {path:?}: {err}")
    })
}

fn render_window_thumb(
    state: &mut MetisState,
    renderer: &mut GlesRenderer,
    id: u32,
) -> Result<image::RgbaImage, String> {
    if state.windows.is_minimized(id) {
        return Err("minimized".into());
    }
    let record = state
        .windows
        .get(id)
        .cloned()
        .ok_or_else(|| "unknown window".to_string())?;
    let window = record.window;

    let geo = window.geometry();
    let mut width = geo.size.w.max(1);
    let mut height = geo.size.h.max(1);
    if (width < 8 || height < 8)
        && let Some(r) = state.windows.target_rect(id)
    {
        width = r.width.max(1);
        height = r.height.max(1);
    }
    if width < 8 || height < 8 {
        return Err("degenerate geometry".into());
    }

    let scale_down = (MAX_EDGE_PX as f64) / (width.max(height) as f64);
    let scale_factor = if scale_down < 1.0 { scale_down } else { 1.0 };
    let out_w = ((width as f64) * scale_factor).round().max(1.0) as i32;
    let out_h = ((height as f64) * scale_factor).round().max(1.0) as i32;
    let output_scale = Scale::from(scale_factor);
    let size_phys: Size<i32, Physical> = Size::from((out_w, out_h));
    let size_buf: Size<i32, smithay::utils::Buffer> = Size::from((out_w, out_h));

    // Place window geometry origin at (0,0) in the offscreen target.
    let loc = Point::<i32, smithay::utils::Logical>::from((-geo.loc.x, -geo.loc.y))
        .to_physical_precise_round(output_scale);
    let elems = AsRenderElements::<GlesRenderer>::render_elements::<
        smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<GlesRenderer>,
    >(&window, renderer, loc, output_scale, 1.0);

    if elems.is_empty() {
        return Err("no render elements".into());
    }

    let mut offscreen =
        Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, size_buf)
            .map_err(|err| format!("offscreen: {err:?}"))?;
    let mut framebuffer = renderer
        .bind(&mut offscreen)
        .map_err(|err| format!("bind: {err:?}"))?;

    let mut damage_tracker = OutputDamageTracker::new(size_phys, output_scale, Transform::Normal);
    damage_tracker
        .render_output(renderer, &mut framebuffer, 0, &elems, CLEAR_COLOR)
        .map_err(|err| format!("render: {err:?}"))?;

    let region = Rectangle::from_size(size_buf);
    let mapping = renderer
        .copy_framebuffer(&framebuffer, region, Fourcc::Abgr8888)
        .map_err(|err| format!("copy: {err:?}"))?;
    let map_size = mapping.size();
    let pixels = renderer
        .map_texture(&mapping)
        .map_err(|err| format!("map: {err:?}"))?;

    // Smithay GLES Abgr8888 readback is R,G,B,A bytes — same as image::RgbaImage.
    // Mapping width may include stride padding; crop to the requested thumb size.
    let src_w = map_size.w.max(1) as usize;
    let src_h = map_size.h.max(1) as usize;
    let dst_w = out_w as usize;
    let dst_h = out_h as usize;
    let mut rgba = Vec::with_capacity(dst_w * dst_h * 4);
    for y in 0..dst_h.min(src_h) {
        let row = y * src_w * 4;
        let end = row + dst_w.min(src_w) * 4;
        if end > pixels.len() {
            break;
        }
        rgba.extend_from_slice(&pixels[row..end]);
        // Pad short rows (should not happen for tight packs).
        while rgba.len() < (y + 1) * dst_w * 4 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        }
    }
    while rgba.len() < dst_w * dst_h * 4 {
        rgba.push(0);
    }

    image::RgbaImage::from_raw(out_w as u32, out_h as u32, rgba)
        .ok_or_else(|| "rgba buffer size mismatch".to_string())
}
