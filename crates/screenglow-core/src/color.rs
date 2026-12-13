//! RGB channel arithmetic shared by projection, composition and device encoding.
//!
//! Colors mix in channel-value RGB (0–255) without gamma linearization, exactly as the
//! reference does. HSV conversion reproduces Python's `colorsys` module.

use crate::numeric::{py_mod, trunc_i64};

/// Floating RGB channels in the 0–255 range.
pub type Rgb = [f64; 3];

/// Quantized RGB channels published to a device.
pub type Rgb8 = [u8; 3];

/// The black color.
pub const BLACK: Rgb = [0.0; 3];

/// Linear interpolation `a + (b - a) * t` per channel.
pub fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Multiplies every channel by `factor`.
pub fn scale(color: Rgb, factor: f64) -> Rgb {
    [color[0] * factor, color[1] * factor, color[2] * factor]
}

/// Converts a byte color into floating channels.
pub fn from_rgb8(color: Rgb8) -> Rgb {
    [f64::from(color[0]), f64::from(color[1]), f64::from(color[2])]
}

/// Parses a six-digit RGB hex string with an optional leading `#`.
///
/// Returns `None` for anything that is not exactly three hexadecimal bytes.
pub fn parse_hex(value: &str) -> Option<Rgb8> {
    let digits = value.strip_prefix('#').unwrap_or(value);
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let bytes = digits.as_bytes();
    let channel = |range: std::ops::Range<usize>| {
        let pair = std::str::from_utf8(bytes.get(range)?).ok()?;
        u8::from_str_radix(pair, 16).ok()
    };
    Some([channel(0..2)?, channel(2..4)?, channel(4..6)?])
}

/// Formats a byte color as an uppercase `#RRGGBB` string.
pub fn format_hex(color: Rgb8) -> String {
    format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])
}

/// Hue, saturation and value as produced by `colorsys.rgb_to_hsv`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hsv {
    /// Hue in [0, 1).
    pub hue: f64,
    /// Saturation in [0, 1].
    pub saturation: f64,
    /// Value in the same unit as the input channels.
    pub value: f64,
}

/// Port of `colorsys.rgb_to_hsv`.
pub fn rgb_to_hsv(r: f64, g: f64, b: f64) -> Hsv {
    let maxc = r.max(g).max(b);
    let minc = r.min(g).min(b);
    let rangec = maxc - minc;
    if minc == maxc {
        return Hsv {
            hue: 0.0,
            saturation: 0.0,
            value: maxc,
        };
    }
    let saturation = rangec / maxc;
    let rc = (maxc - r) / rangec;
    let gc = (maxc - g) / rangec;
    let bc = (maxc - b) / rangec;
    let hue = if r == maxc {
        bc - gc
    } else if g == maxc {
        2.0 + rc - bc
    } else {
        4.0 + gc - rc
    };
    Hsv {
        hue: py_mod(hue / 6.0, 1.0),
        saturation,
        value: maxc,
    }
}

/// Port of `colorsys.hsv_to_rgb`.
#[expect(clippy::many_single_char_names, reason = "mirrors the colorsys formula")]
pub fn hsv_to_rgb(h: f64, s: f64, v: f64) -> Rgb {
    if s == 0.0 {
        return [v, v, v];
    }
    let sector = trunc_i64(h * 6.0);
    let f = h * 6.0 - sector as f64;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match sector.rem_euclid(6) {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// Applies saturation and brightness in HSV space, as the reference `adjust()` does.
///
/// Saturation is capped at 1 and the value (0–255 scale) at 255.
pub fn adjust(color: Rgb, saturation: f64, brightness: f64, gain: f64) -> Rgb {
    let hsv = rgb_to_hsv(color[0], color[1], color[2]);
    hsv_to_rgb(
        hsv.hue,
        (hsv.saturation * saturation).min(1.0),
        (hsv.value * brightness * gain).min(255.0),
    )
}

/// Resamples an ordered sequence of triples to `count` entries by linear interpolation.
///
/// Matches the reference `resample_picture`: equal lengths are returned unchanged, and
/// position `i` reads `i * (len - 1) / (count - 1)`. A count of one keeps the first entry,
/// which is how every caller of the reference guards the division.
pub fn resample(colors: &[Rgb], count: usize) -> Vec<Rgb> {
    if colors.len() == count || colors.is_empty() {
        return colors.to_vec();
    }
    if count == 1 {
        return colors[..1].to_vec();
    }
    let last = colors.len() - 1;
    (0..count)
        .map(|index| {
            let position = (index * last) as f64 / (count - 1) as f64;
            let lower = crate::numeric::index_from_f64(position).min(last);
            mix(
                colors[lower],
                colors[(lower + 1).min(last)],
                position - lower as f64,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        assert_eq!(parse_hex("#FF8040"), Some([255, 128, 64]));
        assert_eq!(parse_hex("40e0d0"), Some([64, 224, 208]));
        assert_eq!(parse_hex("#FFF"), None);
        assert_eq!(parse_hex("#GG0000"), None);
        assert_eq!(parse_hex("#+F+F+F"), None, "signs are not hex digits");
        assert_eq!(format_hex([1, 2, 255]), "#0102FF");
    }

    #[test]
    fn hsv_matches_colorsys_examples() {
        let hsv = rgb_to_hsv(255.0, 0.0, 0.0);
        assert_eq!((hsv.hue, hsv.saturation, hsv.value), (0.0, 1.0, 255.0));
        let hsv = rgb_to_hsv(0.0, 0.0, 1.0);
        assert!((hsv.hue - 2.0 / 3.0).abs() < 1e-15);
        assert_eq!(hsv_to_rgb(0.0, 0.0, 0.5), [0.5, 0.5, 0.5]);
        assert_eq!(hsv_to_rgb(2.0 / 3.0, 1.0, 1.0), [0.0, 0.0, 1.0]);
    }

    #[test]
    fn resample_interpolates_between_ends() {
        let colors = [[0.0, 0.0, 0.0], [90.0, 0.0, 0.0]];
        let resampled = resample(&colors, 4);
        assert_eq!(resampled.len(), 4);
        assert_eq!(resampled[0], [0.0, 0.0, 0.0]);
        assert!((resampled[1][0] - 30.0).abs() < 1e-12);
        assert_eq!(resampled[3], [90.0, 0.0, 0.0]);
        assert_eq!(resample(&colors, 1), vec![[0.0, 0.0, 0.0]]);
    }
}
