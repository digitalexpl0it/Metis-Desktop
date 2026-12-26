//! Metis theme tokens for the greeter (same pattern as the polkit agent).
//!
//! The `greeter` user has no `~/.config/metis`, so the mode comes from
//! `/etc/metis/greeter.json` (`theme`) or the Metis UI default.

use std::cell::Cell;
use std::collections::HashMap;
use std::io::Read;
use std::rc::Rc;
use std::time::Duration;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use gtk::{CssProvider, STYLE_PROVIDER_PRIORITY_APPLICATION};
use metis_config::{ThemeMode, ThemeTokens};
use xcursor::CursorTheme;
use xcursor::parser::{Image, parse_xcursor};

thread_local! {
    /// Cursor role reported by the Okta page while the page cursor is hidden.
    static WEB_POINTER_ROLE: Cell<&'static str> = const { Cell::new("default") };
}

/// Remember the pointer role the sign-in page is hovering (`default`,
/// `pointer`, or `text`). The page cursor itself is hidden so only the
/// 24 px login pointer is drawn.
pub fn set_web_pointer_role(role: &str) {
    let role = match role {
        "pointer" => "pointer",
        "text" => "text",
        _ => "default",
    };
    WEB_POINTER_ROLE.with(|current| current.set(role));
}

fn web_pointer_role() -> &'static str {
    WEB_POINTER_ROLE.with(Cell::get)
}

/// Pointer size on the login screen, in logical pixels.
const LOGIN_CURSOR_SIZE: u32 = 24;
const LOGIN_CURSOR_THEME: &str = "Adwaita";

/// Login-screen pointer. greetd starts with a minimal environment, and cage
/// 0.2.1 ignores `XCURSOR_*`, so pin the GTK cursor before the first widget.
///
/// GTK 4.22 no longer loads XCursor themes on Wayland. It asks the compositor
/// for `wp_cursor_shape_v1`, and cage 0.2.1 does not advertise that protocol.
/// GTK then draws its builtin 32 px pointer and scales it to about 42 px, which
/// looks huge next to the 24 px desktop cursor. [`install_login_cursors`]
/// supplies Adwaita images at [`LOGIN_CURSOR_SIZE`] so the login pointer matches
/// the session.
pub fn pin_login_cursor() {
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    if settings.gtk_cursor_theme_name().as_deref() != Some(LOGIN_CURSOR_THEME) {
        settings.set_gtk_cursor_theme_name(Some(LOGIN_CURSOR_THEME));
    }
    if settings.gtk_cursor_theme_size() != LOGIN_CURSOR_SIZE as i32 {
        settings.set_gtk_cursor_theme_size(LOGIN_CURSOR_SIZE as i32);
    }
}

/// Themed cursors the greeter installs in place of GTK's builtin fallback.
#[derive(Clone)]
struct LoginCursors {
    by_name: Rc<HashMap<String, gdk::Cursor>>,
}

impl LoginCursors {
    fn get(&self, name: &str) -> Option<&gdk::Cursor> {
        self.by_name
            .get(name)
            .or_else(|| self.by_name.get(xcursor_name(name)))
            .or_else(|| self.by_name.get("default"))
    }

    fn matches(&self, current: &gdk::Cursor) -> bool {
        self.by_name
            .values()
            .any(|cursor| same_cursor_image(current, cursor))
    }
}

/// Load Adwaita cursors at the login size and keep replacing GTK named cursors.
///
/// GTK assigns a named cursor after the pointer event finishes, and on cage
/// that named cursor becomes the oversized builtin texture. The login tree is
/// small, so a short timer puts the 24 px images back even when the frame
/// clock is idle.
pub fn install_login_cursors(window: &gtk::Window) {
    let Some(cursors) = load_login_cursors() else {
        tracing::warn!("login cursor theme unavailable; leaving the GTK fallback pointer");
        return;
    };
    let pointer = Rc::new(Cell::new(None::<(f64, f64)>));
    apply_login_cursors(window, &cursors, pointer.get());
    let pending = Rc::new(Cell::new(false));
    let motion = gtk::EventControllerMotion::new();
    motion.set_propagation_phase(gtk::PropagationPhase::Capture);
    let schedule = {
        let window = window.clone();
        let cursors = cursors.clone();
        let pending = pending.clone();
        let pointer = pointer.clone();
        move || {
            apply_login_cursors(&window, &cursors, pointer.get());
            if pending.replace(true) {
                return;
            }
            let window = window.clone();
            let cursors = cursors.clone();
            let pending = pending.clone();
            let pointer = pointer.clone();
            glib::idle_add_local_once(move || {
                pending.set(false);
                apply_login_cursors(&window, &cursors, pointer.get());
            });
        }
    };
    motion.connect_enter({
        let schedule = schedule.clone();
        let pointer = pointer.clone();
        move |_, x, y| {
            pointer.set(Some((x, y)));
            schedule();
        }
    });
    motion.connect_motion({
        let schedule = schedule.clone();
        let pointer = pointer.clone();
        move |_, x, y| {
            pointer.set(Some((x, y)));
            schedule();
        }
    });
    window.add_controller(motion);
    let cursors_for_map = cursors.clone();
    let window_for_map = window.clone();
    let pointer_for_map = pointer.clone();
    window.connect_map(move |_| {
        apply_login_cursors(&window_for_map, &cursors_for_map, pointer_for_map.get());
    });
    let window_for_timer = window.clone();
    glib::timeout_add_local(Duration::from_millis(16), move || {
        apply_login_cursors(&window_for_timer, &cursors, pointer.get());
        glib::ControlFlow::Continue
    });
}

fn load_login_cursors() -> Option<LoginCursors> {
    let theme = CursorTheme::load(LOGIN_CURSOR_THEME);
    let mut by_name = HashMap::new();
    for name in [
        "default",
        "left_ptr",
        "text",
        "xterm",
        "pointer",
        "hand",
        "hand2",
        "progress",
        "wait",
        "crosshair",
        "not-allowed",
        "grab",
        "grabbing",
    ] {
        if let Some(cursor) = cursor_from_theme(&theme, name) {
            by_name.insert(name.to_string(), cursor);
        }
    }
    if !by_name.contains_key("default") && !by_name.contains_key("left_ptr") {
        return None;
    }
    if !by_name.contains_key("default")
        && let Some(cursor) = by_name.get("left_ptr").cloned()
    {
        by_name.insert("default".into(), cursor);
    }
    Some(LoginCursors {
        by_name: Rc::new(by_name),
    })
}

fn cursor_from_theme(theme: &CursorTheme, name: &str) -> Option<gdk::Cursor> {
    let images = load_named(theme, name)?;
    let image = nearest_image(&images, LOGIN_CURSOR_SIZE)?;
    let width = i32::try_from(image.width).ok()?;
    let height = i32::try_from(image.height).ok()?;
    if width <= 0 || height <= 0 {
        return None;
    }
    let stride = usize::try_from(width).ok()?.checked_mul(4)?;
    let expected = stride.checked_mul(usize::try_from(height).ok()?)?;
    if image.pixels_rgba.len() < expected {
        return None;
    }
    // XCursor stores premultiplied ARGB32. On little-endian that is B, G, R, A,
    // which matches Gdk's B8G8R8A8_PREMULTIPLIED layout. The crate field name
    // `pixels_rgba` is the raw file bytes, not channel order.
    let bytes = glib::Bytes::from(&image.pixels_rgba[..expected]);
    let texture = gdk::MemoryTexture::new(
        width,
        height,
        gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &bytes,
        stride,
    );
    let hotspot_x = i32::try_from(image.xhot).unwrap_or(0).clamp(0, width - 1);
    let hotspot_y = i32::try_from(image.yhot).unwrap_or(0).clamp(0, height - 1);
    // Texture-only: a cursor that also carries a name makes GTK 4.22 ignore the
    // image and ask the compositor for cursor-shape, which cage does not provide.
    Some(gdk::Cursor::from_texture(
        &texture, hotspot_x, hotspot_y, None,
    ))
}

fn load_named(theme: &CursorTheme, name: &str) -> Option<Vec<Image>> {
    let path = theme.load_icon(name)?;
    let mut data = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .read_to_end(&mut data)
        .ok()?;
    let images = parse_xcursor(&data)?;
    if images.is_empty() {
        None
    } else {
        Some(images)
    }
}

fn nearest_image(images: &[Image], size: u32) -> Option<&Image> {
    images
        .iter()
        .min_by_key(|img| (size as i32 - img.size as i32).abs())
}

fn xcursor_name(css_name: &str) -> &str {
    match css_name {
        "default" => "left_ptr",
        "text" => "xterm",
        "pointer" => "hand2",
        "hand" => "hand2",
        other => other,
    }
}

fn apply_login_cursors(window: &gtk::Window, cursors: &LoginCursors, pointer: Option<(f64, f64)>) {
    apply_widget_cursors(window.upcast_ref(), cursors);
    // DropDown opens a popover on its own surface. That surface does not
    // inherit the login window cursor, so GTK paints the oversized fallback
    // until the menu closes.
    let window_widget = window.upcast_ref::<gtk::Widget>();
    for toplevel in gtk::Window::list_toplevels() {
        if toplevel != *window_widget {
            apply_widget_cursors(&toplevel, cursors);
        }
    }
    let Some((x, y)) = pointer else {
        return;
    };
    let Some(picked) = window.pick(x, y, gtk::PickFlags::DEFAULT) else {
        return;
    };
    // The Okta page hides its own cursor. Keep the 24 px login pointer on
    // whatever WebKit picked, using the hover role the page reported.
    if in_web_view(&picked) {
        pin_login_cursor_on(&picked, cursors, web_pointer_role());
        return;
    }
    let name = pointer_cursor_name(&picked);
    if let Some(replacement) = cursors.get(name)
        && picked
            .cursor()
            .as_ref()
            .is_none_or(|current| !same_cursor_image(current, replacement))
    {
        picked.set_cursor(Some(replacement));
    }
}

fn pin_login_cursor_on(widget: &gtk::Widget, cursors: &LoginCursors, name: &str) {
    if let Some(replacement) = cursors.get(name)
        && widget
            .cursor()
            .as_ref()
            .is_none_or(|current| !same_cursor_image(current, replacement))
    {
        widget.set_cursor(Some(replacement));
    }
}

fn apply_widget_cursors(widget: &gtk::Widget, cursors: &LoginCursors) {
    if in_web_view(widget) {
        // WebKit asks for a blank cursor after the page stylesheet hides it,
        // and GTK's builtin fallback is the larger faint copy. Put the 24 px
        // image back on the view and on any child that set its own cursor.
        pin_login_cursor_on(widget, cursors, web_pointer_role());
        let mut child = widget.first_child();
        while let Some(node) = child {
            apply_widget_cursors(&node, cursors);
            child = node.next_sibling();
        }
        return;
    }
    if let Some(current) = widget.cursor() {
        if !cursors.matches(&current) {
            let key = current
                .name()
                .map(|name| name.to_string())
                .unwrap_or_else(|| text_cursor_role(widget).to_string());
            let replacement = cursors.get(&key).or_else(|| cursors.get("default"));
            if let Some(replacement) = replacement {
                widget.set_cursor(Some(replacement));
            }
        }
    } else if (widget.css_name() == "window" || widget.is::<gtk::Popover>())
        && let Some(replacement) = cursors.get("default")
    {
        widget.set_cursor(Some(replacement));
    } else if text_cursor_role(widget) == "text"
        && let Some(replacement) = cursors.get("text")
    {
        widget.set_cursor(Some(replacement));
    }
    let mut child = widget.first_child();
    while let Some(node) = child {
        apply_widget_cursors(&node, cursors);
        child = node.next_sibling();
    }
}

fn in_web_view(widget: &gtk::Widget) -> bool {
    let mut current = Some(widget.clone());
    while let Some(node) = current {
        if node.type_().name().contains("WebView") {
            return true;
        }
        current = node.parent();
    }
    false
}

fn pointer_cursor_name(widget: &gtk::Widget) -> &'static str {
    let mut current = Some(widget.clone());
    while let Some(node) = current {
        match node.css_name().as_str() {
            "button" => return "default",
            "text" | "entry" | "passwordentry" => return "text",
            "window" | "popover" => return "default",
            _ => {}
        }
        current = node.parent();
    }
    "default"
}

fn text_cursor_role(widget: &gtk::Widget) -> &'static str {
    text_cursor_role_name(widget.css_name().as_str())
}

fn text_cursor_role_name(css_name: &str) -> &'static str {
    match css_name {
        "text" | "entry" | "passwordentry" => "text",
        _ => "default",
    }
}

fn same_cursor_image(current: &gdk::Cursor, replacement: &gdk::Cursor) -> bool {
    match (current.texture(), replacement.texture()) {
        (Some(have), Some(want)) => {
            have.width() == want.width()
                && have.height() == want.height()
                && current.hotspot_x() == replacement.hotspot_x()
                && current.hotspot_y() == replacement.hotspot_y()
        }
        _ => false,
    }
}

pub fn install(mode_override: Option<ThemeMode>) {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let mode = mode_override.unwrap_or_else(metis_config::load_theme_preference_for_ui);
    let resolved = metis_config::resolve_ui_theme_for_mode(mode, prefers_dark());

    if let Some(settings) = gtk::Settings::default() {
        let scheme = if resolved.is_dark {
            gtk::InterfaceColorScheme::Dark
        } else {
            gtk::InterfaceColorScheme::Light
        };
        if settings.gtk_interface_color_scheme() != scheme {
            settings.set_gtk_interface_color_scheme(scheme);
        }
    }

    let provider = CssProvider::new();
    provider.load_from_string(&stylesheet(&resolved.tokens));
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn greeter_on_accent(accent: &str) -> &'static str {
    let hex = accent.trim_start_matches('#');
    let channel = |i: usize| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("0"), 16).unwrap_or(0);
    let (r, g, b) = if hex.len() == 6 {
        (channel(0), channel(2), channel(4))
    } else {
        (0, 0, 0)
    };
    let luminance = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
    if luminance > 100.0 {
        "#0a0e14"
    } else {
        "#ffffff"
    }
}

fn prefers_dark() -> bool {
    gtk::Settings::default()
        .map(|s| s.gtk_interface_color_scheme() != gtk::InterfaceColorScheme::Light)
        .unwrap_or(true)
}

fn stylesheet(tokens: &ThemeTokens) -> String {
    let surface = &tokens.surface;
    let raised = &tokens.surface_raised;
    let border = &tokens.border;
    let text = &tokens.text;
    let muted = &tokens.text_muted;
    let accent = tokens.accent_primary();
    // Shared contrast flips to dark ink only above luminance 150. The login
    // cyan (#0099cc) sits below that and still fails with white labels.
    let on_accent = greeter_on_accent(accent);
    let danger = &tokens.semantic.error;
    format!(
        r#"
        window.metis-greeter {{
            background-color: #000000;
            color: {text};
        }}
        .metis-greeter-veil {{
            background-color: #000000;
        }}
        .metis-greeter-clock label {{
            color: #ffffff;
            text-shadow: 0 2px 12px rgba(0, 0, 0, 0.55);
        }}
        .metis-greeter-time {{
            font-size: 72px;
            font-weight: 300;
        }}
        .metis-greeter-date {{
            font-size: 24px;
            font-weight: 500;
            text-shadow: 0 1px 3px rgba(0, 0, 0, 0.75), 0 2px 14px rgba(0, 0, 0, 0.6);
        }}
        .metis-greeter-card {{
            background-color: color-mix(in srgb, {surface} 88%, transparent);
            border-radius: 18px;
            padding: 28px;
            border: 1px solid color-mix(in srgb, {text} 12%, transparent);
            box-shadow: 0 18px 48px rgba(0, 0, 0, 0.40);
        }}
        .metis-greeter-card label {{
            color: {text};
        }}
        .metis-greeter-card label.metis-greeter-muted {{
            color: color-mix(in srgb, {text} 75%, {muted});
            font-size: 0.95em;
        }}
        .metis-greeter-card label.metis-greeter-prompt {{
            color: {muted};
        }}
        .metis-greeter-card label.metis-greeter-error {{
            color: {danger};
        }}
        .metis-greeter-card label.metis-greeter-info {{
            color: {muted};
        }}
        .metis-greeter-avatar {{
            min-width: 64px;
            min-height: 64px;
            border-radius: 32px;
            border: 1px solid {border};
            background-color: {raised};
            color: {accent};
        }}
        .metis-greeter-avatar picture {{
            border-radius: 32px;
        }}
        .metis-greeter-card entry,
        .metis-greeter-card passwordentry,
        .metis-greeter-card dropdown,
        .metis-greeter-card dropdown > button {{
            background-color: {raised};
            background-image: none;
            color: {text};
            border: 1px solid {border};
            border-radius: 10px;
            min-height: 38px;
            box-shadow: none;
            caret-color: {text};
        }}
        .metis-greeter-card entry text,
        .metis-greeter-card passwordentry text,
        .metis-greeter-card dropdown button label {{
            background-color: transparent;
            color: {text};
        }}
        .metis-greeter-card entry text placeholder,
        .metis-greeter-card passwordentry text placeholder,
        .metis-greeter-card entry > text > placeholder,
        .metis-greeter-card passwordentry > text > placeholder {{
            color: {muted};
            opacity: 1;
        }}
        .metis-greeter-card passwordentry image,
        .metis-greeter-card entry image,
        .metis-greeter-card dropdown arrow,
        .metis-greeter-card dropdown button image {{
            color: {muted};
        }}
        .metis-greeter-card entry:focus-within,
        .metis-greeter-card passwordentry:focus-within,
        .metis-greeter-card dropdown > button:hover,
        .metis-greeter-card dropdown > button:focus-visible {{
            border-color: {accent};
        }}
        .metis-greeter-card dropdown > button:hover {{
            background-color: color-mix(in srgb, {text} 6%, {raised});
        }}
        .metis-greeter-card entry:disabled,
        .metis-greeter-card passwordentry:disabled,
        .metis-greeter-card dropdown:disabled {{
            opacity: 0.6;
        }}
        window.metis-greeter popover > contents,
        window.metis-greeter popover.menu > contents {{
            background-color: {raised};
            color: {text};
            border: 1px solid {border};
            border-radius: 10px;
        }}
        window.metis-greeter popover listview,
        window.metis-greeter popover listview row,
        window.metis-greeter popover row {{
            background-color: transparent;
            color: {text};
        }}
        window.metis-greeter popover listview row label,
        window.metis-greeter popover row label,
        window.metis-greeter popover label {{
            color: {text};
        }}
        window.metis-greeter popover listview row:hover,
        window.metis-greeter popover row:hover {{
            background-color: color-mix(in srgb, {accent} 22%, {raised});
            color: {text};
        }}
        window.metis-greeter popover listview row:selected,
        window.metis-greeter popover listview row:selected:hover,
        window.metis-greeter popover row:selected,
        window.metis-greeter popover row:selected:hover {{
            background-color: {accent};
            color: {on_accent};
        }}
        window.metis-greeter popover listview row:selected label,
        window.metis-greeter popover row:selected label {{
            color: {on_accent};
        }}
        window.metis-greeter button.suggested-action {{
            background: {accent};
            background-color: {accent};
            border: none;
            border-radius: 10px;
            min-height: 40px;
        }}
        window.metis-greeter button.suggested-action:hover {{
            background: color-mix(in srgb, {accent} 82%, white);
            background-color: color-mix(in srgb, {accent} 82%, white);
        }}
        window.metis-greeter button.suggested-action label,
        window.metis-greeter button.suggested-action spinner {{
            color: {on_accent};
            font-weight: 600;
        }}
        window.metis-greeter button.suggested-action:disabled {{
            opacity: 0.6;
        }}
        window.metis-greeter .metis-greeter-methods button.metis-greeter-method {{
            min-width: 92px;
            min-height: 76px;
            padding: 6px 14px;
            border-radius: 14px;
            background: color-mix(in srgb, {text} 6%, transparent);
            border: 1px solid color-mix(in srgb, {text} 14%, transparent);
            box-shadow: none;
        }}
        window.metis-greeter .metis-greeter-methods button.metis-greeter-method image,
        window.metis-greeter .metis-greeter-methods button.metis-greeter-method label {{
            color: {text};
        }}
        window.metis-greeter .metis-greeter-methods button.metis-greeter-method label {{
            font-size: 0.85em;
        }}
        window.metis-greeter .metis-greeter-methods image.metis-greeter-method-logo {{
            background: #ffffff;
            border-radius: 999px;
            padding: 2px;
        }}
        window.metis-greeter .metis-greeter-methods button.metis-greeter-method:hover {{
            background: color-mix(in srgb, {accent} 18%, transparent);
        }}
        window.metis-greeter .metis-greeter-methods button.metis-greeter-method:focus-visible {{
            outline: 2px solid {accent};
            outline-offset: 2px;
        }}
        window.metis-greeter .metis-greeter-methods button.metis-greeter-method:checked {{
            background: {accent};
            border-color: {accent};
        }}
        window.metis-greeter .metis-greeter-methods button.metis-greeter-method:checked image,
        window.metis-greeter .metis-greeter-methods button.metis-greeter-method:checked label {{
            color: {on_accent};
        }}
        .metis-greeter-device label.metis-greeter-device-title {{
            font-size: 1.3em;
            font-weight: 600;
        }}
        .metis-greeter-qr {{
            border-radius: 12px;
            margin: 4px 0;
        }}
        .metis-greeter-device label.metis-greeter-device-url {{
            color: {accent};
        }}
        .metis-greeter-device label.metis-greeter-device-code {{
            font-family: monospace;
            font-size: 1.9em;
            font-weight: 700;
            letter-spacing: 0.12em;
        }}
        .metis-greeter-device button.flat image,
        .metis-greeter-device button.flat label {{
            color: {text};
        }}
        progressbar.metis-greeter-device-progress trough {{
            background-color: color-mix(in srgb, {text} 12%, transparent);
            min-height: 6px;
            border-radius: 3px;
        }}
        progressbar.metis-greeter-device-progress progress {{
            background-color: {accent};
            min-height: 6px;
            border-radius: 3px;
        }}
        .metis-greeter-device spinner {{
            color: {accent};
        }}
        button.metis-greeter-secondary {{
            border-radius: 10px;
            min-height: 36px;
            background-color: color-mix(in srgb, {text} 8%, transparent);
            border: 1px solid color-mix(in srgb, {text} 14%, transparent);
        }}
        button.metis-greeter-secondary label {{
            color: {text};
        }}
        button.metis-greeter-power,
        menubutton.metis-greeter-power,
        menubutton.metis-greeter-power > button,
        button.metis-greeter-power:hover,
        menubutton.metis-greeter-power > button:hover,
        button.metis-greeter-power:active,
        menubutton.metis-greeter-power > button:active,
        button.metis-greeter-power:focus,
        menubutton.metis-greeter-power > button:focus,
        button.metis-greeter-power:focus-visible,
        menubutton.metis-greeter-power > button:focus-visible,
        button.metis-greeter-power:checked,
        menubutton.metis-greeter-power > button:checked {{
            outline: none;
            outline-width: 0;
            outline-offset: 0;
            box-shadow: none;
            border-radius: 999px;
            background-image: none;
        }}
        button.metis-greeter-power,
        menubutton.metis-greeter-power > button {{
            background-color: color-mix(in srgb, {surface} 70%, transparent);
            min-width: 44px;
            min-height: 44px;
            padding: 0;
            border: 1px solid color-mix(in srgb, {text} 12%, transparent);
        }}
        button.metis-greeter-power image,
        menubutton.metis-greeter-power > button image {{
            color: {text};
        }}
        button.metis-greeter-power:hover,
        menubutton.metis-greeter-power > button:hover {{
            background-color: color-mix(in srgb, {accent} 35%, {surface});
            border-color: {accent};
        }}
        button.metis-greeter-power:focus-visible,
        menubutton.metis-greeter-power > button:focus-visible {{
            border-color: {accent};
            border-width: 2px;
        }}
        popover.metis-greeter-status {{
            background-color: {surface};
            color: {text};
            border: 1px solid {border};
            border-radius: 12px;
            padding: 8px;
        }}
        popover.metis-greeter-status label {{
            color: {text};
        }}
        popover.metis-greeter-status label.metis-greeter-muted {{
            color: {muted};
        }}
        popover.metis-greeter-status label.metis-greeter-error {{
            color: {danger};
        }}
        popover.metis-greeter-status button.metis-greeter-secondary {{
            background-color: {raised};
        }}
        popover.metis-greeter-status list.metis-greeter-status-list {{
            background-color: transparent;
        }}
        popover.metis-greeter-status list.metis-greeter-status-list row {{
            background-color: {raised};
            border-radius: 8px;
            padding: 6px 8px;
            margin: 2px 0;
        }}
        popover.metis-greeter-status list.metis-greeter-status-list row:hover {{
            background-color: color-mix(in srgb, {accent} 22%, {raised});
        }}
        popover.metis-greeter-status list.metis-greeter-status-list row.metis-greeter-status-connected {{
            background-color: color-mix(in srgb, {accent} 28%, {raised});
        }}
        "#
    )
}

#[cfg(test)]
mod tests {
    use super::greeter_on_accent;

    #[test]
    fn mid_cyan_uses_dark_ink() {
        assert_eq!(greeter_on_accent("#0099cc"), "#0a0e14");
        assert_eq!(greeter_on_accent("#00F2FE"), "#0a0e14");
    }

    #[test]
    fn dark_accent_keeps_white_ink() {
        assert_eq!(greeter_on_accent("#1a2332"), "#ffffff");
    }

    #[test]
    fn dark_fields_use_theme_surface() {
        let tokens = metis_config::load_theme_tokens("dark");
        let css = super::stylesheet(&tokens);
        assert!(css.contains(&tokens.surface_raised));
        assert!(css.contains(&tokens.border));
        assert!(css.contains("passwordentry"));
        assert!(css.contains("background-image: none"));
        assert!(!css.contains("#2e2e32"));
    }

    #[test]
    fn text_widgets_keep_the_ibeam() {
        assert_eq!(super::text_cursor_role_name("text"), "text");
        assert_eq!(super::text_cursor_role_name("passwordentry"), "text");
        assert_eq!(super::text_cursor_role_name("button"), "default");
    }

    #[test]
    fn cursor_css_names_map_to_xcursor() {
        assert_eq!(super::xcursor_name("default"), "left_ptr");
        assert_eq!(super::xcursor_name("text"), "xterm");
        assert_eq!(super::xcursor_name("pointer"), "hand2");
        assert_eq!(super::xcursor_name("crosshair"), "crosshair");
    }

    #[test]
    fn web_view_keeps_the_page_cursor_role() {
        super::set_web_pointer_role("pointer");
        assert_eq!(super::web_pointer_role(), "pointer");
        super::set_web_pointer_role("text");
        assert_eq!(super::web_pointer_role(), "text");
        super::set_web_pointer_role("grab");
        assert_eq!(super::web_pointer_role(), "default");
        super::set_web_pointer_role("default");
    }

    #[test]
    fn nearest_cursor_image_prefers_login_size() {
        let images = [stub_image(24, 3, 1), stub_image(48, 6, 2)];
        let picked = super::nearest_image(&images, 24).expect("image");
        assert_eq!(picked.size, 24);
        assert_eq!(picked.xhot, 3);
    }

    #[test]
    fn adwaita_default_cursor_has_login_size() {
        let theme = xcursor::CursorTheme::load(super::LOGIN_CURSOR_THEME);
        let images = super::load_named(&theme, "default")
            .or_else(|| super::load_named(&theme, "left_ptr"))
            .expect("Adwaita default cursor");
        let image = super::nearest_image(&images, super::LOGIN_CURSOR_SIZE).expect("24 px frame");
        assert_eq!(image.size, super::LOGIN_CURSOR_SIZE);
        assert_eq!(image.width, super::LOGIN_CURSOR_SIZE);
        assert_eq!(image.height, super::LOGIN_CURSOR_SIZE);
        assert_eq!((image.xhot, image.yhot), (3, 1));
    }

    #[test]
    fn adwaita_text_cursor_has_ibeam_hotspot() {
        let theme = xcursor::CursorTheme::load(super::LOGIN_CURSOR_THEME);
        let images = super::load_named(&theme, "text").expect("Adwaita text cursor");
        let image = super::nearest_image(&images, super::LOGIN_CURSOR_SIZE).expect("24 px frame");
        assert_eq!(image.size, super::LOGIN_CURSOR_SIZE);
        assert_eq!((image.xhot, image.yhot), (11, 12));
    }

    fn stub_image(size: u32, xhot: u32, yhot: u32) -> xcursor::parser::Image {
        xcursor::parser::Image {
            size,
            width: size,
            height: size,
            xhot,
            yhot,
            delay: 0,
            pixels_rgba: vec![0; (size * size * 4) as usize],
            pixels_argb: Vec::new(),
        }
    }
}
