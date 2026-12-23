use std::collections::HashSet;
use std::time::{Duration, Instant};

use metis_protocol::PixelRect;
use smithay::utils::{Logical, Point};

use crate::state::MetisState;

/// Pixel slack when comparing a window rect to [`MetisState::desktop_bounds`].
/// A capture overlay must span the whole desktop (including the edge-bar strip).
/// Top bars reserve space so ordinary windows sit below that strip; bottom /
/// left / right bars overlay, so a large floating app can span the output too.
const DESKTOP_SPAN_MARGIN: i32 = 12;

/// How long after a portal screenshot request we keep elevating the app's picker.
const PORTAL_ELEVATE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Default)]
pub(crate) struct CaptureOverlaySession {
    /// Windows elevated above ordinary clients for the duration of capture.
    pub windows: HashSet<u32>,
    /// App ids signalled by the xdg-desktop-portal before capture UI spawns.
    pub portal_app_ids: HashSet<String>,
    /// Drop [`portal_app_ids`] if no picker registered by this instant.
    pub portal_elevate_until: Option<Instant>,
    /// Window ids that already existed when the portal request started — never
    /// force-resize these to full desktop (Flameshot config/tray windows).
    pub portal_elevate_baseline: HashSet<u32>,
}

impl CaptureOverlaySession {
    /// True while a capture picker window is registered — blocks focus stacking
    /// beneath it and routes pointer hits to the overlay.
    pub fn active(&self) -> bool {
        !self.windows.is_empty()
    }

    pub fn portal_elevate_active(&self) -> bool {
        !self.portal_app_ids.is_empty()
    }
}

fn norm_app_id(app_id: &str) -> String {
    app_id.trim().to_ascii_lowercase()
}

/// Screenshot / region-select tools that spawn a full-screen picker after the portal
/// returns a framebuffer capture.
fn is_known_capture_tool_app(app_id: &str) -> bool {
    let id = norm_app_id(app_id);
    id.contains("flameshot")
        || id.contains("spectacle")
        || id.contains("org.kde.spectacle")
        || id.contains("gnome-screenshot")
        || id.contains("org.gnome.Snapshot")
}

impl MetisState {
    pub(crate) fn capture_overlay_active(&self) -> bool {
        self.capture_overlay.active()
    }

    pub(crate) fn begin_capture_overlay_portal(&mut self, app_id: Option<String>) {
        self.capture_overlay.portal_elevate_baseline = self.windows.ids().into_iter().collect();
        if let Some(id) = app_id {
            self.capture_overlay.portal_app_ids.insert(norm_app_id(&id));
        }
        self.capture_overlay.portal_elevate_until = Some(Instant::now() + PORTAL_ELEVATE_TIMEOUT);
        self.register_portal_capture_windows();
        self.schedule_redraw();
    }

    pub(crate) fn end_capture_overlay_portal(&mut self, app_id: Option<String>) {
        if let Some(id) = app_id {
            self.capture_overlay
                .portal_app_ids
                .remove(&norm_app_id(&id));
        } else {
            self.capture_overlay.portal_app_ids.clear();
        }
        if self.capture_overlay.portal_app_ids.is_empty() {
            self.capture_overlay.portal_elevate_until = None;
            self.capture_overlay.portal_elevate_baseline.clear();
        }
    }

    /// Expire stale portal-elevate sessions (picker never mapped / capture failed).
    pub(crate) fn tick_portal_elevate(&mut self) {
        let Some(until) = self.capture_overlay.portal_elevate_until else {
            return;
        };
        if Instant::now() < until {
            return;
        }
        if self.capture_overlay.portal_app_ids.is_empty() {
            self.capture_overlay.portal_elevate_until = None;
            return;
        }
        tracing::debug!("portal capture elevate session expired");
        self.capture_overlay.portal_app_ids.clear();
        self.capture_overlay.portal_elevate_until = None;
        self.capture_overlay.portal_elevate_baseline.clear();
    }

    fn clear_portal_elevate_for_app(&mut self, app_id: &str) {
        self.capture_overlay
            .portal_app_ids
            .remove(&norm_app_id(app_id));
        if self.capture_overlay.portal_app_ids.is_empty() {
            self.capture_overlay.portal_elevate_until = None;
            self.capture_overlay.portal_elevate_baseline.clear();
        }
    }

    fn portal_wants_app(&self, app_id: Option<&str>) -> bool {
        let Some(app_id) = app_id else {
            return false;
        };
        self.capture_overlay
            .portal_app_ids
            .contains(&norm_app_id(app_id))
    }

    fn register_portal_capture_windows(&mut self) {
        let ids: Vec<u32> = self.windows.ids();
        for id in ids {
            if !self.portal_wants_app(self.windows.get(id).and_then(|r| r.app_id.as_deref())) {
                continue;
            }
            // Only pre-elevate a picker that already spans the desktop (retry path).
            // Do not resize Flameshot's small tray/config window on portal begin.
            if self.window_spans_desktop(id) {
                let _ = self.maybe_register_capture_overlay(id);
            }
        }
    }

    pub(crate) fn unregister_capture_overlay(&mut self, id: u32) {
        self.capture_overlay.windows.remove(&id);
        if self.capture_overlay.windows.is_empty() {
            self.capture_overlay.portal_app_ids.clear();
            self.capture_overlay.portal_elevate_until = None;
            self.capture_overlay.portal_elevate_baseline.clear();
        }
    }

    /// Region-select UI is near full-screen; ignore small config/tray windows.
    fn is_likely_capture_picker(&self, id: u32) -> bool {
        let bounds = self.desktop_bounds();
        let Some(rect) = self
            .windows
            .target_rect(id)
            .or_else(|| self.window_body_rect(id))
        else {
            return false;
        };
        rect.width >= bounds.size.w.saturating_sub(64)
            && rect.height >= bounds.size.h.saturating_sub(64)
    }

    fn desktop_bounds_rect(&self) -> PixelRect {
        let bounds = self.desktop_bounds();
        PixelRect {
            x: bounds.loc.x,
            y: bounds.loc.y,
            width: bounds.size.w,
            height: bounds.size.h,
        }
    }

    fn window_spans_desktop(&self, id: u32) -> bool {
        let Some(rect) = self
            .windows
            .target_rect(id)
            .or_else(|| self.window_body_rect(id))
        else {
            return false;
        };
        rect_spans_desktop(rect, self.desktop_bounds_rect())
    }

    /// Client-committed geometry, used by the picker heuristic so a tool that
    /// sized itself to the desktop still matches after Metis assigned a smaller
    /// provisional `target_rect`.
    fn window_body_spans_desktop(&self, id: u32) -> bool {
        self.window_body_rect(id)
            .is_some_and(|rect| rect_spans_desktop(rect, self.desktop_bounds_rect()))
    }

    fn is_capture_overlay_candidate(&self, id: u32) -> bool {
        let Some(record) = self.windows.get(id) else {
            return false;
        };
        if record.fullscreen || record.maximized || self.windows.is_minimized(id) {
            return false;
        }
        if self.tile_id_for_window(id).is_some() && !self.floating.contains(&id) {
            return false;
        }
        // Never treat ordinary browsers as capture overlays — they often span the
        // monitor while maximized before our state catches up.
        if record
            .app_id
            .as_deref()
            .is_some_and(crate::decoration_policy::id_looks_chromium_family)
        {
            return false;
        }

        if self.portal_wants_app(record.app_id.as_deref()) {
            if self.capture_overlay.portal_elevate_baseline.contains(&id) {
                return self.is_likely_capture_picker(id) || self.window_spans_desktop(id);
            }
            return true;
        }

        if record
            .app_id
            .as_deref()
            .is_some_and(is_known_capture_tool_app)
        {
            return self.capture_overlay.portal_elevate_active()
                && (self.is_likely_capture_picker(id) || self.window_spans_desktop(id));
        }

        // Geometry fallback for capture tools that do NOT go through the portal
        // (e.g. Flameshot): a floating window that sized ITSELF to the entire
        // desktop. Once Metis has placed a window, overlay bars (bottom / left /
        // right or auto-hide) plus `window_gap_px` 0..=10 let an ordinary
        // floating app span the output — treating that as a picker steals every
        // click from the bar.
        geometry_fallback_qualifies(
            self.floating.contains(&id),
            self.windows.placement_chosen(id),
            self.window_spans_desktop(id),
            self.window_body_spans_desktop(id),
        )
    }

    /// Detect portal or geometry-based capture overlays, elevate them, and span
    /// the desktop when the portal signalled the requesting app.
    pub(crate) fn maybe_register_capture_overlay(&mut self, id: u32) -> bool {
        // Runs on every surface commit; re-raising and re-focusing per frame would
        // pin focus to the overlay.
        if self.window_is_capture_overlay(id) {
            return true;
        }
        if !self.is_capture_overlay_candidate(id) {
            return false;
        }

        let portal_app =
            self.portal_wants_app(self.windows.get(id).and_then(|r| r.app_id.as_deref()));
        let needs_prepare = portal_app || !self.window_spans_desktop(id);
        if needs_prepare {
            self.prepare_capture_overlay_window(id);
        } else {
            self.remove_app_tile_everywhere(id);
            self.floating.insert(id);
            self.windows.set_placement_chosen(id, true);
            self.clear_auto_hide(id);
        }

        self.capture_overlay.windows.insert(id);
        if let Some(app_id) = self.windows.get(id).and_then(|r| r.app_id.clone()) {
            self.clear_portal_elevate_for_app(&app_id);
        }
        self.enforce_capture_overlay_stacking();
        self.focus_window_id(id);
        tracing::info!(id, portal_app, "capture overlay registered");
        true
    }

    /// Span the virtual desktop, raise above clients, and focus for capture.
    fn prepare_capture_overlay_window(&mut self, id: u32) {
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
        use smithay::utils::{Logical, Point, Size};

        self.remove_app_tile_everywhere(id);
        self.floating.insert(id);
        self.windows.set_placement_chosen(id, true);
        self.clear_auto_hide(id);
        self.windows.set_maximized(id, false);
        self.windows.set_fullscreen(id, false);

        let bounds = self.desktop_bounds();
        let rect = PixelRect {
            x: bounds.loc.x,
            y: bounds.loc.y,
            width: bounds.size.w.max(1),
            height: bounds.size.h.max(1),
        };
        self.windows.set_target_rect(id, rect);

        let Some(record) = self.windows.get(id).cloned() else {
            return;
        };

        let loc = Point::<i32, Logical>::from((rect.x, rect.y));
        let size = Size::<i32, Logical>::from((rect.width, rect.height));
        if let Some(toplevel) = record.wl_toplevel() {
            toplevel.with_pending_state(|state| {
                state.states.unset(xdg_toplevel::State::Maximized);
                state.states.unset(xdg_toplevel::State::Fullscreen);
                state.states.unset(xdg_toplevel::State::TiledLeft);
                state.states.unset(xdg_toplevel::State::TiledRight);
                state.states.unset(xdg_toplevel::State::TiledTop);
                state.states.unset(xdg_toplevel::State::TiledBottom);
                state.size = Some(size);
                state.fullscreen_output = None;
            });
        }

        let mapped = self
            .space
            .elements()
            .any(|w| self.windows.id_for_window(w) == Some(id));
        if mapped {
            self.space.relocate_element(&record.window, loc);
        } else {
            self.space.map_element(record.window.clone(), loc, true);
        }
        self.send_window_configure(&record, loc, size);
        self.focus_window_id(id);
        self.schedule_redraw();
    }

    pub(crate) fn enforce_capture_overlay_stacking(&mut self) {
        if self.capture_overlay.windows.is_empty() {
            return;
        }
        for id in self
            .capture_overlay
            .windows
            .iter()
            .copied()
            .collect::<Vec<_>>()
        {
            let Some(record) = self.windows.get(id).cloned() else {
                continue;
            };
            self.space.raise_element(&record.window, false);
        }
        self.schedule_redraw();
    }

    pub(crate) fn window_is_capture_overlay(&self, id: u32) -> bool {
        self.capture_overlay.windows.contains(&id)
    }

    /// Topmost mapped capture-overlay window in the desktop stack.
    pub(crate) fn top_capture_overlay_window(&self) -> Option<smithay::desktop::Window> {
        self.space
            .elements()
            .rev()
            .find(|window| {
                self.windows
                    .id_for_window(window)
                    .is_some_and(|id| self.window_is_capture_overlay(id))
            })
            .cloned()
    }

    /// While capture is active, deliver pointer/focus to the overlay regardless of
    /// whether the hit lands on a transparent or unmapped sub-region.
    pub(crate) fn capture_overlay_surface_at(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(
        smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        Point<f64, Logical>,
    )> {
        if !self.desktop_bounds().contains(pos.to_i32_round()) {
            return None;
        }
        let window = self.top_capture_overlay_window()?;
        self.window_surface_for(pos, &window)
    }

    pub(crate) fn sync_toplevel_fullscreen_from_client(&mut self, id: u32) {
        let Some(record) = self.windows.get(id).cloned() else {
            return;
        };
        if !record.fullscreen {
            return;
        }
        // XWayland fullscreen is driven by explicit X11 requests, not inferred
        // from surface commits.
        let Some(toplevel) = record.wl_toplevel() else {
            return;
        };
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;

        // Do not infer exit while a fullscreen configure is still in flight —
        // committed state lags until the client acks our configure.
        let pending_fullscreen = toplevel
            .with_pending_state(|state| state.states.contains(xdg_toplevel::State::Fullscreen));
        if pending_fullscreen {
            return;
        }

        let client_fullscreen = toplevel.with_committed_state(|state| {
            state
                .map(|s| s.states.contains(xdg_toplevel::State::Fullscreen))
                .unwrap_or(false)
        });
        if client_fullscreen {
            return;
        }

        // Only act after the client has acked at least one configure; otherwise
        // `last_acked` is empty on first commits and we would spuriously exit.
        let has_acked = toplevel.with_committed_state(|state| state.is_some());
        if !has_acked {
            return;
        }

        tracing::info!(id, "client dropped fullscreen without unfullscreen_request");
        self.set_fullscreen(id, false, None);
    }
}

/// `rect` covers `bounds` to within [`DESKTOP_SPAN_MARGIN`] on every edge.
fn rect_spans_desktop(rect: PixelRect, bounds: PixelRect) -> bool {
    rect.x <= bounds.x + DESKTOP_SPAN_MARGIN
        && rect.y <= bounds.y + DESKTOP_SPAN_MARGIN
        && rect.x + rect.width >= bounds.x + bounds.width - DESKTOP_SPAN_MARGIN
        && rect.y + rect.height >= bounds.y + bounds.height - DESKTOP_SPAN_MARGIN
}

/// Non-portal capture picker heuristic: floating, spanning the desktop, and not
/// sized by Metis placement (restored geometry, centering, snap, maximize).
///
/// `target_spans` is Metis's assigned rect (or the body if none is assigned).
/// `body_spans` is the client-committed surface, which can cover the desktop
/// even while `target_rect` is still a provisional center.
fn geometry_fallback_qualifies(
    floating: bool,
    placement_chosen: bool,
    target_spans: bool,
    body_spans: bool,
) -> bool {
    floating && !placement_chosen && (target_spans || body_spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: PixelRect = PixelRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };

    #[test]
    fn full_output_picker_spans() {
        assert!(rect_spans_desktop(DESKTOP, DESKTOP));
    }

    #[test]
    fn window_below_top_bar_does_not_span() {
        let rect = PixelRect {
            x: 8,
            y: 45,
            width: 1904,
            height: 1027,
        };
        assert!(!rect_spans_desktop(rect, DESKTOP));
    }

    #[test]
    fn gapped_window_under_overlay_bar_spans_geometrically() {
        let rect = PixelRect {
            x: 8,
            y: 8,
            width: 1904,
            height: 1064,
        };
        assert!(rect_spans_desktop(rect, DESKTOP));
    }

    #[test]
    fn metis_placed_window_is_never_a_picker() {
        assert!(!geometry_fallback_qualifies(true, true, true, true));
        assert!(!geometry_fallback_qualifies(true, true, true, false));
        assert!(!geometry_fallback_qualifies(true, true, false, true));
    }

    #[test]
    fn self_sized_floating_spanning_window_is_a_picker() {
        assert!(geometry_fallback_qualifies(true, false, true, false));
        assert!(geometry_fallback_qualifies(true, false, false, true));
        assert!(!geometry_fallback_qualifies(false, false, true, true));
        assert!(!geometry_fallback_qualifies(true, false, false, false));
    }
}
