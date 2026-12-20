//! Shared live thumbnails for Task View (window cards + workspace shelf) and the
//! edge-bar hover peek.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use metis_protocol::{CompositorCommand, CompositorEvent, WindowInfo};

#[derive(Clone)]
pub struct ThumbSet {
    pub textures: HashMap<u32, gdk::Texture>,
}

#[derive(Clone)]
pub struct WorkspaceThumbSet {
    pub textures: HashMap<u32, gdk::Texture>,
}

/// Ask the compositor to refresh window thumbs, wait briefly for PNGs, load them.
///
/// Blocks the calling thread for up to ~0.5 s; the edge-bar peek uses
/// [`refresh_window_thumbs_async`] instead. Previous PNGs are kept, so a slow
/// capture yields the last frame rather than an empty card.
pub fn load_window_thumbs(windows: &[WindowInfo]) -> Option<ThumbSet> {
    let ids: Vec<u32> = windows.iter().map(|w| w.id).collect();
    if ids.is_empty() {
        return None;
    }
    request_window_thumbs_blocking(&ids, Duration::from_millis(450));
    let set = cached_window_thumbs(&ids);
    (!set.textures.is_empty()).then_some(set)
}

/// Thumbs already on disk, without asking the compositor. Cheap enough for the
/// GTK thread (each PNG is at most 320 px on the long edge).
pub fn cached_window_thumbs(ids: &[u32]) -> ThumbSet {
    let textures = ids
        .iter()
        .filter_map(|&id| load_png_texture(&thumb_path(id)).map(|tex| (id, tex)))
        .collect();
    ThumbSet { textures }
}

/// Request fresh thumbs and wait (bounded) until each PNG's mtime advances.
/// Returns the ids whose file was rewritten. Never call on the GTK thread.
pub fn request_window_thumbs_blocking(ids: &[u32], budget: Duration) -> Vec<u32> {
    if ids.is_empty() {
        return Vec::new();
    }
    let before: Vec<(u32, PathBuf, Option<SystemTime>)> = ids
        .iter()
        .map(|&id| {
            let path = thumb_path(id);
            let mtime = file_mtime(&path);
            (id, path, mtime)
        })
        .collect();

    if let Err(err) =
        metis_protocol::send_compositor_command(&CompositorCommand::CaptureWindowThumbs {
            ids: ids.to_vec(),
        })
    {
        tracing::debug!(%err, "window thumb capture request failed");
        return Vec::new();
    }

    let is_fresh = |path: &Path, prev: Option<SystemTime>| match (file_mtime(path), prev) {
        (Some(now), Some(prev)) => now > prev,
        (Some(_), None) => true,
        (None, _) => false,
    };
    let deadline = Instant::now() + budget;
    loop {
        let fresh: Vec<u32> = before
            .iter()
            .filter(|(_, path, prev)| is_fresh(path, *prev))
            .map(|(id, _, _)| *id)
            .collect();
        if fresh.len() == before.len() || Instant::now() >= deadline {
            return fresh;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Refresh thumbs on a worker thread, then hand the rewritten ones to
/// `on_ready` on the GTK main context. The GTK thread never waits on IPC or disk.
pub fn refresh_window_thumbs_async(ids: Vec<u32>, on_ready: impl FnOnce(ThumbSet) + 'static) {
    glib::spawn_future_local(async move {
        let fresh = match gio::spawn_blocking(move || {
            request_window_thumbs_blocking(&ids, Duration::from_millis(600))
        })
        .await
        {
            Ok(fresh) => fresh,
            Err(_) => {
                tracing::warn!("window thumb worker panicked");
                Vec::new()
            }
        };
        on_ready(cached_window_thumbs(&fresh));
    });
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Live mini-desktop PNGs for the Task View shelf.
pub fn load_workspace_thumbs(output: &str, workspaces: &[u32]) -> Option<WorkspaceThumbSet> {
    if output.is_empty() || workspaces.is_empty() {
        return None;
    }

    let paths: Vec<PathBuf> = workspaces
        .iter()
        .map(|ws| workspace_thumb_path(output, *ws))
        .collect();
    // Bust stale cache so we wait for the compositor's fresh GL write instead of
    // returning yesterday's PNGs (which made the shelf need a second Super+Tab).
    for path in &paths {
        let _ = std::fs::remove_file(path);
    }

    let _ = metis_protocol::send_compositor_command(&CompositorCommand::CaptureWorkspaceThumbs {
        output: output.to_string(),
        workspaces: workspaces.to_vec(),
    });

    wait_for_files(&paths, Duration::from_millis(900));

    if paths.iter().any(|p| !p.is_file())
        && let Ok(CompositorEvent::WorkspaceThumbs { .. }) =
            metis_protocol::send_compositor_command(&CompositorCommand::CaptureWorkspaceThumbs {
                output: output.to_string(),
                workspaces: workspaces.to_vec(),
            })
    {
        // Wallpaper may still be decoding — give the requeued capture another beat.
        wait_for_files(&paths, Duration::from_millis(700));
    }

    let mut textures = HashMap::new();
    for &ws in workspaces {
        if let Some(tex) = load_png_texture(&workspace_thumb_path(output, ws)) {
            textures.insert(ws, tex);
        }
    }
    if textures.is_empty() {
        None
    } else {
        Some(WorkspaceThumbSet { textures })
    }
}

pub fn thumb_path(id: u32) -> PathBuf {
    metis_protocol::runtime_dir()
        .join("thumbs")
        .join(format!("{id}.png"))
}

pub fn workspace_thumb_path(output: &str, workspace: u32) -> PathBuf {
    let safe: String = output
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    metis_protocol::runtime_dir()
        .join("thumbs")
        .join(format!("ws-{safe}-{workspace}.png"))
}

fn wait_for_files(paths: &[PathBuf], budget: Duration) {
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        if paths.iter().all(|p| p.is_file()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn load_png_texture(path: &Path) -> Option<gdk::Texture> {
    if !path.is_file() {
        return None;
    }
    let file = gio::File::for_path(path);
    gdk::Texture::from_file(&file).ok()
}

/// Prefer a live thumb Picture; otherwise an app-icon Image.
pub fn thumb_or_icon_widget(
    thumbs: Option<&ThumbSet>,
    w: &WindowInfo,
    icon_px: i32,
) -> gtk::Widget {
    if let Some(tex) = thumbs.and_then(|t| t.textures.get(&w.id)) {
        let pic = gtk::Picture::for_paintable(tex);
        pic.set_content_fit(gtk::ContentFit::Contain);
        pic.set_can_shrink(true);
        pic.add_css_class("metis-window-thumb");
        return pic.upcast();
    }
    let img = gtk::Image::from_gicon(&crate::services::applications::resolve_icon_for_app_id(
        w.app_id.as_deref(),
    ));
    img.set_pixel_size(icon_px);
    img.upcast()
}
