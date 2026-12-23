//! Metis theme tokens for the greeter (same pattern as the polkit agent).
//!
//! The `greeter` user has no `~/.config/metis`, so the mode comes from
//! `/etc/metis/greeter.json` (`theme`) or the Metis UI default.

use gtk::{CssProvider, STYLE_PROVIDER_PRIORITY_APPLICATION};
use metis_config::{ThemeMode, ThemeTokens};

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

fn prefers_dark() -> bool {
    gtk::Settings::default()
        .map(|s| s.gtk_interface_color_scheme() != gtk::InterfaceColorScheme::Light)
        .unwrap_or(true)
}

fn stylesheet(tokens: &ThemeTokens) -> String {
    let surface = &tokens.surface;
    let text = &tokens.text;
    let muted = &tokens.text_muted;
    let accent = tokens.accent_primary();
    let danger = &tokens.semantic.error;
    format!(
        r#"
        window.metis-greeter {{
            background-color: #101418;
            color: {text};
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
            color: {accent};
        }}
        .metis-greeter-card entry,
        .metis-greeter-card passwordentry,
        .metis-greeter-card dropdown button {{
            border-radius: 10px;
            min-height: 38px;
        }}
        .metis-greeter-card entry text,
        .metis-greeter-card passwordentry text,
        .metis-greeter-card dropdown button label {{
            color: {text};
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
            color: #ffffff;
            font-weight: 600;
        }}
        window.metis-greeter button.suggested-action:disabled {{
            opacity: 0.6;
        }}
        button.metis-greeter-power {{
            background-color: color-mix(in srgb, {surface} 70%, transparent);
            border-radius: 999px;
            min-width: 44px;
            min-height: 44px;
            border: 1px solid color-mix(in srgb, {text} 12%, transparent);
        }}
        button.metis-greeter-power image {{
            color: {text};
        }}
        button.metis-greeter-power:hover {{
            background-color: color-mix(in srgb, {accent} 35%, {surface});
        }}
        "#
    )
}
