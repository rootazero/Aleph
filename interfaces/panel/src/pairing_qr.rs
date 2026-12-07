use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use qrcode::types::Color;
use qrcode::{EcLevel, QrCode};

const QUIET_ZONE: usize = 4;

pub(super) fn data_url(url: &str) -> Option<String> {
    if url.is_empty() {
        return None;
    }
    let qr = QrCode::with_error_correction_level(url.as_bytes(), EcLevel::M).ok()?;
    let width = qr.width();
    let side = width + 2 * QUIET_ZONE;
    let mut pixels = vec![255; side * side];
    for y in 0..width {
        for x in 0..width {
            if qr[(x, y)] == Color::Dark {
                pixels[(y + QUIET_ZONE) * side + x + QUIET_ZONE] = 0;
            }
        }
    }

    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, side as u32, side as u32);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&pixels).ok()?;
    writer.finish().ok()?;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_pairing_url_as_png() {
        let url = "https://first.example/v1/panel/?ticket=fixture%2Bcode&source=test";
        let encoded = data_url(url).expect("valid pairing URL");
        let png = STANDARD
            .decode(encoded.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn rejects_empty_or_oversized_input() {
        assert_eq!(data_url(""), None);
        assert_eq!(data_url(&"x".repeat(4000)), None);
    }
}
