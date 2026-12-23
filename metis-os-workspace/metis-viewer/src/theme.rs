//! Opaque Metis Viewer theme from Appearance tokens.
//!
//! NEVER load `metis_config::build_stylesheet` here. That sheet sets
//! `window { background-color: transparent }` for layer-shell overlays; even with
//! `!important` overrides, GTK can leave the toplevel ARGB and the wallpaper
//! shows through. Settings works around it with a large settings-only CSS file;
//! Viewer is simpler: one opaque stylesheet only.

use std::cell::RefCell;
use std::time::Duration;

use gio::prelude::*;
use gtk::CssProvider;
use gtk::STYLE_PROVIDER_PRIORITY_USER;
use metis_config::ThemeTokens;

thread_local! {
    static PROVIDER: RefCell<Option<CssProvider>> = const { RefCell::new(None) };
    static MONITORS: RefCell<Vec<gio::FileMonitor>> = const { RefCell::new(Vec::new()) };
}

fn prefers_dark() -> bool {
    gtk::Settings::default()
        .map(|s| s.gtk_interface_color_scheme() == gtk::InterfaceColorScheme::Dark)
        .unwrap_or(true)
}

fn resolve_active() -> metis_config::ResolvedUiTheme {
    let mode = metis_config::load_theme_preference_for_ui();
    metis_config::resolve_ui_theme_for_mode(mode, prefers_dark())
}

pub fn active_tokens() -> ThemeTokens {
    resolve_active().tokens
}

pub fn effective_theme_name() -> String {
    resolve_active().name.into()
}

pub fn active_mode_is_dark() -> bool {
    resolve_active().is_dark
}

pub fn sync_gtk_theme_env() {
    let mode = metis_config::load_theme_preference_for_ui();
    // SAFETY: single-threaded before GTK init.
    unsafe {
        match metis_config::appearance_gtk_theme_env(mode) {
            Some(theme) => std::env::set_var("GTK_THEME", theme),
            None => std::env::remove_var("GTK_THEME"),
        }
    }
}

pub fn install() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let provider = CssProvider::new();
    // USER (800) beats APPLICATION and theme engines.
    gtk::style_context_add_provider_for_display(&display, &provider, STYLE_PROVIDER_PRIORITY_USER);
    PROVIDER.with(|p| *p.borrow_mut() = Some(provider));
    reapply();
    watch_appearance();
}

pub fn reapply() {
    let dark = active_mode_is_dark();
    let name = effective_theme_name();
    tracing::info!(theme = %name, "applying Metis Viewer theme");

    if let Some(settings) = gtk::Settings::default() {
        // Only write on change: GTK notifies even for an identical value, and
        // the notify handler below calls back into reapply.
        let scheme = if dark {
            gtk::InterfaceColorScheme::Dark
        } else {
            gtk::InterfaceColorScheme::Light
        };
        if settings.gtk_interface_color_scheme() != scheme {
            settings.set_gtk_interface_color_scheme(scheme);
        }
        settings.set_gtk_theme_name(Some(if dark { "Adwaita-dark" } else { "Adwaita" }));
    }

    let tokens = active_tokens();
    PROVIDER.with(|p| {
        if let Some(provider) = p.borrow().as_ref() {
            provider.load_from_string(&opaque_viewer_css(&tokens));
        }
    });
}

fn watch_appearance() {
    let _ = metis_config::ensure_config_dirs();
    let mut held = Vec::new();

    for path in [
        metis_config::app_config_path(),
        metis_config::config_dir().join("appearance.mode"),
    ] {
        let file = gio::File::for_path(&path);
        if let Ok(mon) = file.monitor_file(gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>) {
            mon.connect_changed(move |_, _, _, _| {
                glib::timeout_add_local_once(Duration::from_millis(120), reapply);
            });
            held.push(mon);
        }
    }

    let themes = gio::File::for_path(metis_config::config_dir().join("themes"));
    if let Ok(mon) =
        themes.monitor_directory(gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>)
    {
        mon.connect_changed(move |_, _, _, _| {
            glib::timeout_add_local_once(Duration::from_millis(120), reapply);
        });
        held.push(mon);
    }

    // System light/dark flips via GTK settings — no disk poll on a timer
    // (that used to hitch the UI while typing in entries).
    if let Some(settings) = gtk::Settings::default() {
        settings.connect_gtk_interface_color_scheme_notify(|_| {
            glib::timeout_add_local_once(Duration::from_millis(120), reapply);
        });
    }

    MONITORS.with(|m| *m.borrow_mut() = held);
}

/// Parse-safe opaque CSS only (no `color-mix` — older GTK CSS parsers reject the
/// whole sheet on unknown functions, which left the window transparent).
fn opaque_viewer_css(t: &ThemeTokens) -> String {
    let bg = &t.bg;
    let surface = &t.surface;
    let raised = &t.surface_raised;
    let border = &t.border;
    let text = &t.text;
    let muted = &t.text_muted;
    let accent = t.accent_primary();
    let on_accent = &t.text_on_accent;
    let warning = &t.semantic.warning;
    let error = &t.semantic.error;
    let success = &t.semantic.success;
    let rl = t.radius_lg;
    let rs = t.radius_sm;
    // Soft card wash: surface → slightly raised (no purple / glow).
    let card_grad_a = surface;
    let card_grad_b = raised;
    format!(
        r#"
        window,
        window.background,
        window.csd,
        window.solid-csd,
        window.metis-viewer-window,
        .metis-viewer-window {{
            background-color: {bg};
            background-image: none;
            color: {text};
        }}

        window.metis-viewer-window > box,
        .metis-viewer-root,
        .metis-viewer-page,
        window.metis-viewer-window scrolledwindow,
        window.metis-viewer-window scrolledwindow > viewport,
        window.metis-viewer-window scrolledwindow > viewport > overshoot,
        window.metis-viewer-window scrolledwindow > viewport > undershoot {{
            background-color: {bg};
            background-image: none;
            color: {text};
        }}

        windowhandle, headerbar, .titlebar {{
            background-color: {surface};
            background-image: none;
            color: {text};
            border-bottom: 1px solid {border};
            box-shadow: none;
        }}

        /* Hide GTK CSD when Metis draws SSD — keep opaque bg, do not use opacity:0
           on containers (that punches a hole through the window). */
        window.metis-viewer-window.metis-viewer-ssd headerbar,
        window.metis-viewer-window.metis-viewer-ssd .titlebar,
        window.metis-viewer-window.metis-viewer-ssd windowhandle {{
            min-height: 0px;
            padding: 0;
            margin: 0;
            border: none;
            box-shadow: none;
            background-color: {bg};
        }}

        .metis-viewer-rail {{
            min-width: 56px;
            padding: 14px 10px;
            background-color: {surface};
            border: none;
        }}
        .metis-viewer-rail-sep {{
            background-color: {border};
            min-width: 1px;
        }}
        .metis-viewer-rail-btn {{
            min-width: 40px;
            min-height: 40px;
            padding: 0;
            border-radius: {rs}px;
            border: none;
            background-color: transparent;
            color: {muted};
            -gtk-icon-size: 20px;
        }}
        .metis-viewer-rail-btn:hover {{
            background-color: {raised};
            color: {text};
        }}
        .metis-viewer-rail-btn:checked {{
            background-color: {raised};
            color: {accent};
            box-shadow: inset 0 0 0 1px {border};
        }}

        .metis-viewer-toolbar {{
            padding: 16px 20px 8px;
        }}
        .metis-viewer-page-title {{
            font-size: 22px;
            font-weight: 650;
            color: {text};
        }}
        .metis-viewer-hosts-search {{
            min-width: 160px;
        }}
        .metis-viewer-view-toggle {{
            border-radius: {rs}px;
            border: 1px solid {border};
            background-color: {raised};
        }}
        .metis-viewer-view-btn {{
            min-width: 36px;
            min-height: 34px;
            padding: 0;
            border-radius: 0;
            border: none;
            background-color: transparent;
            color: {muted};
            -gtk-icon-size: 16px;
        }}
        .metis-viewer-view-btn:first-child {{
            border-top-left-radius: {rs}px;
            border-bottom-left-radius: {rs}px;
        }}
        .metis-viewer-view-btn:last-child {{
            border-top-right-radius: {rs}px;
            border-bottom-right-radius: {rs}px;
        }}
        .metis-viewer-view-btn:hover {{
            color: {text};
            background-color: {surface};
        }}
        .metis-viewer-view-btn:checked {{
            color: {accent};
            background-color: {surface};
            box-shadow: inset 0 0 0 1px {border};
        }}
        .metis-viewer-title {{
            font-size: 20px;
            font-weight: 650;
            color: {text};
        }}
        .metis-viewer-subtitle {{
            font-size: 13px;
            color: {muted};
        }}
        .metis-viewer-header-icon {{
            color: {accent};
            -gtk-icon-style: symbolic;
        }}

        .metis-viewer-card {{
            background-color: {surface};
            border: 1px solid {border};
            border-radius: {rl}px;
            margin: 0 20px 12px;
        }}
        .metis-viewer-add-panel {{
            margin-top: 4px;
        }}
        .metis-viewer-add-panel-header {{
            padding: 12px 16px 4px;
        }}
        .metis-viewer-about-card {{
            padding: 20px 18px;
        }}
        .metis-viewer-card-title {{
            font-size: 11px;
            font-weight: 650;
            letter-spacing: 0.04em;
            text-transform: uppercase;
            color: {muted};
            padding: 12px 16px 4px;
        }}
        .metis-viewer-field {{
            padding: 6px 16px;
        }}
        .metis-viewer-field-row {{
            padding: 6px 16px;
        }}
        .metis-viewer-field-col {{
            min-width: 0;
        }}
        .metis-viewer-field-label-row {{
            margin-bottom: 4px;
        }}
        .metis-viewer-field-label {{
            font-size: 12px;
            font-weight: 600;
            color: {muted};
        }}
        .metis-viewer-field-icon {{
            color: {muted};
            opacity: 0.9;
        }}
        .metis-viewer-actions {{
            padding: 4px 16px 14px;
        }}
        .metis-viewer-settings-value {{
            font-size: 13px;
            color: {text};
            padding: 4px 16px 8px;
        }}

        entry, passwordentry {{
            min-height: 34px;
            border-radius: {rs}px;
            border: 1px solid {border};
            background-color: {raised};
            color: {text};
            caret-color: {text};
        }}
        entry > text, passwordentry > text {{
            background-color: {raised};
            color: {text};
        }}

        .metis-viewer-hint {{
            font-size: 12px;
            color: {muted};
            padding: 0 16px 10px;
        }}
        .metis-viewer-banner {{
            background-color: {surface};
            border: 1px solid {warning};
            border-radius: {rl}px;
            padding: 12px 14px;
            margin: 8px 16px;
        }}
        .metis-viewer-banner-title {{
            font-size: 13px;
            font-weight: 650;
            color: {text};
        }}
        .metis-viewer-banner-body {{
            font-size: 12px;
            font-family: monospace;
            color: {muted};
            background-color: {raised};
            padding: 6px 8px;
            border-radius: {rs}px;
            margin-top: 4px;
        }}

        .metis-viewer-status-row {{
            margin: 4px 20px 8px;
        }}
        .metis-viewer-status-banner {{
            min-width: 0;
        }}
        .metis-viewer-status-banner.error {{
            background-color: {surface};
            border: 1px solid {error};
            border-radius: {rs}px;
            padding: 8px 10px 8px 14px;
        }}
        .metis-viewer-status-banner.ok {{
            padding: 4px 0;
        }}
        .metis-viewer-status, .metis-viewer-ready, .metis-viewer-empty {{
            font-size: 12px;
            color: {muted};
            padding: 0 20px 8px;
        }}
        .metis-viewer-status-row .metis-viewer-status {{
            padding: 0;
            margin: 0;
        }}
        .metis-viewer-status.error {{
            color: {error};
            font-weight: 500;
        }}
        .metis-viewer-status.ok {{
            color: {success};
        }}
        .metis-viewer-status-dismiss {{
            min-width: 28px;
            min-height: 28px;
            padding: 0;
            color: {error};
        }}
        .metis-viewer-status-banner.ok .metis-viewer-status-dismiss {{
            color: {muted};
        }}
        .metis-viewer-status-dismiss:hover {{
            color: {text};
        }}

        button.suggested-action {{
            min-height: 36px;
            padding: 0 22px;
            border-radius: {rs}px;
            background-color: {accent};
            color: {on_accent};
            font-weight: 600;
            border: none;
        }}
        button.suggested-action:disabled {{
            opacity: 0.45;
        }}
        button.metis-viewer-secondary {{
            min-height: 36px;
            padding: 0 18px;
            border-radius: {rs}px;
            background-color: {raised};
            color: {text};
            border: 1px solid {border};
        }}

        .metis-viewer-hosts-scroll {{
            background-color: {bg};
        }}
        .metis-viewer-hosts-body {{
            padding: 8px 20px 24px;
        }}
        .metis-viewer-hosts-sections {{
            min-height: 0;
        }}
        .metis-viewer-hosts-section-title {{
            font-size: 11px;
            font-weight: 650;
            letter-spacing: 0.04em;
            text-transform: uppercase;
            color: {muted};
            padding: 0 2px;
        }}
        .metis-viewer-hosts-grid {{
            min-height: 80px;
        }}
        .metis-viewer-hosts-list {{
            min-height: 0;
        }}
        .metis-viewer-empty-state {{
            padding: 48px 24px;
        }}
        .metis-viewer-empty-icon {{
            color: {muted};
            opacity: 0.7;
        }}
        .metis-viewer-empty-title {{
            font-size: 16px;
            font-weight: 650;
            color: {text};
        }}

        .metis-viewer-host-card {{
            background-image: linear-gradient(160deg, {card_grad_a} 0%, {card_grad_b} 100%);
            background-color: {surface};
            border: 1px solid {border};
            border-radius: {rl}px;
            padding: 12px 12px 12px 14px;
            min-width: 200px;
            min-height: 84px;
        }}
        .metis-viewer-host-card:hover {{
            border-color: {accent};
            background-image: linear-gradient(160deg, {card_grad_b} 0%, {surface} 100%);
        }}
        .metis-viewer-host-card.connecting,
        .metis-viewer-host-row.connecting {{
            opacity: 0.45;
        }}
        .metis-viewer-host-card.connecting:hover {{
            border-color: {border};
            background-image: linear-gradient(160deg, {card_grad_a} 0%, {card_grad_b} 100%);
        }}
        .metis-viewer-host-card-body {{
            margin: 0;
            padding: 0;
            background: transparent;
            border: none;
            box-shadow: none;
        }}
        .metis-viewer-host-card-body:hover {{
            background: transparent;
        }}
        .metis-viewer-host-card-icon-wrap {{
            min-width: 40px;
            min-height: 40px;
            border-radius: {rs}px;
            background-image: linear-gradient(145deg, {raised} 0%, {surface} 100%);
            border: 1px solid {border};
        }}
        .metis-viewer-host-card-icon-wrap image,
        .metis-viewer-host-card-icon {{
            color: {accent};
            margin: 9px;
            -gtk-icon-style: symbolic;
        }}
        .metis-viewer-host-card-title {{
            font-weight: 650;
            font-size: 14px;
            color: {text};
        }}
        .metis-viewer-host-card-meta {{
            color: {muted};
            font-size: 12px;
        }}
        .metis-viewer-host-card-remove {{
            min-width: 28px;
            min-height: 28px;
            padding: 0;
            color: {muted};
        }}
        .metis-viewer-host-card-remove:hover {{
            color: {text};
        }}
        .metis-viewer-host-row {{
            background-color: {surface};
            border: 1px solid {border};
            border-radius: {rs}px;
            padding: 8px 10px 8px 12px;
            min-height: 56px;
        }}
        .metis-viewer-host-row:hover {{
            border-color: {accent};
            background-color: {raised};
        }}
        .metis-viewer-host-row .metis-viewer-host-card-icon-wrap {{
            min-width: 34px;
            min-height: 34px;
        }}
        .metis-viewer-host-row .metis-viewer-host-card-icon-wrap image,
        .metis-viewer-host-row .metis-viewer-host-card-icon {{
            margin: 8px;
        }}

        .metis-viewer-options {{
            margin: 4px 16px 12px;
            border: 1px solid {border};
            border-radius: {rs}px;
            background-color: {raised};
        }}
        .metis-viewer-options > header {{
            background-color: {surface};
            border-bottom: 1px solid {border};
        }}
        .metis-viewer-options tab {{
            background-color: transparent;
            color: {muted};
            border: none;
            padding: 8px 12px;
        }}
        .metis-viewer-options tab:checked,
        .metis-viewer-options tab:hover {{
            color: {text};
            background-color: {raised};
        }}
        .metis-viewer-options-tab {{
            font-size: 12px;
            font-weight: 600;
        }}
        .metis-viewer-options-page {{
            background-color: {raised};
        }}
        .metis-viewer-options .metis-viewer-field {{
            padding: 6px 12px;
        }}
        .metis-viewer-options .metis-viewer-hint {{
            padding: 0 12px 8px;
        }}
        dropdown {{
            min-height: 34px;
            border-radius: {rs}px;
            border: 1px solid {border};
            background-color: {surface};
            color: {text};
        }}
        checkbutton {{
            color: {text};
        }}
        checkbutton label {{
            color: {text};
        }}

        /* Metis Remote peek connection bar (RUDP session overlay). */
        .metis-viewer-conn-bar {{
            background-color: {raised};
            border-bottom: 1px solid {border};
            color: {text};
            padding: 6px 12px;
            min-height: 44px;
            margin-top: -56px;
            transition: margin-top 200ms ease;
        }}
        .metis-viewer-conn-bar.revealed {{
            margin-top: 0px;
        }}
        .metis-viewer-conn-bar-title {{
            font-size: 13px;
            font-weight: 650;
            color: {text};
        }}
        .metis-viewer-conn-bar-host {{
            font-size: 12px;
            color: {muted};
        }}
        .metis-viewer-conn-bar-status {{
            font-size: 12px;
            color: {muted};
            margin-left: 12px;
        }}
        .metis-viewer-conn-bar checkbutton label {{
            color: {text};
            font-size: 12px;
        }}
        .metis-viewer-conn-bar button.destructive-action {{
            min-height: 30px;
            padding: 0 14px;
            border-radius: {rs}px;
            font-weight: 600;
        }}
        .metis-viewer-waiting {{
            font-size: 12px;
            color: {muted};
            background-color: {surface};
            border: 1px solid {border};
            border-radius: {rs}px;
            padding: 4px 8px;
        }}
        /* Dedicated-desktop first-run tip. */
        .metis-viewer-tips-scrim {{
            background-color: rgba(0, 0, 0, 0.55);
        }}
        .metis-viewer-tips-card {{
            background-color: {surface};
            border: 1px solid {border};
            border-radius: {rl}px;
            padding: 20px 22px;
            min-width: 360px;
            max-width: 440px;
        }}
        .metis-viewer-tips-title {{
            font-size: 18px;
            font-weight: 650;
            color: {text};
        }}
        .metis-viewer-tips-body {{
            font-size: 13px;
            color: {muted};
            margin-top: 6px;
        }}
        .metis-viewer-tips-list {{
            font-size: 13px;
            color: {text};
            margin-top: 12px;
        }}
        .metis-viewer-tips-list label {{
            color: {text};
        }}
        .metis-viewer-tips-card checkbutton label {{
            color: {text};
            font-size: 12px;
        }}
        "#
    )
}
