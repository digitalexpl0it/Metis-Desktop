//! Terminal QR codes for the device-flow URL (console and SSH fallback).

use qrcode::QrCode;
use qrcode::render::unicode::Dense1x2;

/// Render `url` as half-block Unicode, inverted so it scans on dark
/// terminals. `Err` carries a short reason (e.g. the URL is too long).
pub fn render(url: &str) -> Result<String, String> {
    let code = QrCode::new(url.as_bytes()).map_err(|e| e.to_string())?;
    Ok(code
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .quiet_zone(true)
        .build())
}

/// QR modules for graphical renderers: `(width, dark)` with `dark` row-major,
/// `width * width` long, no quiet zone (callers add four modules).
pub fn modules(url: &str) -> Result<(usize, Vec<bool>), String> {
    let code = QrCode::new(url.as_bytes()).map_err(|e| e.to_string())?;
    let dark = code
        .to_colors()
        .into_iter()
        .map(|c| c == qrcode::Color::Dark)
        .collect();
    Ok((code.width(), dark))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modules_are_square() {
        let (width, dark) = modules("https://example.okta.com/activate").unwrap();
        assert_eq!(dark.len(), width * width);
        assert!(dark.iter().any(|d| *d) && dark.iter().any(|d| !*d));
    }

    #[test]
    fn renders_multi_line_block_art() {
        let art = render("https://example.okta.com/activate?user_code=ABCDEFGH").unwrap();
        assert!(art.lines().count() > 10);
        assert!(
            art.chars()
                .any(|c| c == '\u{2580}' || c == '\u{2584}' || c == '\u{2588}')
        );
    }

    #[test]
    fn oversized_input_is_an_error() {
        assert!(render(&"x".repeat(10_000)).is_err());
    }
}
