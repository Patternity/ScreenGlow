//! The ScreenGlow application icon, embedded from the supplied artwork in `assets/icons`.
//!
//! Every rendition is compiled into the executable, so the window, tray and launcher icons
//! never depend on files next to the program: an update replaces only the executables and
//! a moved copy keeps its icon. The Windows desktop executable also carries
//! `assets/icons/screenglow.ico` as its icon resource (see `build.rs`), which Explorer, pinned
//! taskbar entries and the notification area use.

use eframe::egui;

/// The desktop file ID, the hicolor icon name and the window class on Linux.
pub(crate) const APP_ID: &str = "screenglow";

/// The icon group resource ID in the Windows desktop executable (written by `build.rs`).
#[cfg(windows)]
pub(crate) const RESOURCE_ID: u16 = 1;

/// One square PNG rendition of the icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Image {
    /// Width and height in pixels.
    pub(crate) size: u32,
    /// The supplied PNG file, unchanged.
    pub(crate) png: &'static [u8],
}

macro_rules! image {
    ($size:literal) => {
        Image {
            size: $size,
            png: include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/icons/screenglow-",
                $size,
                ".png"
            )),
        }
    };
}

/// The window icon: Windows scales it to the title bar and taskbar sizes of the current DPI,
/// X11 publishes it as `_NET_WM_ICON` for desktops that show window icons.
const WINDOW: Image = image!(256);

/// The tray pixmaps offered to the StatusNotifierItem host, which picks the closest size.
#[cfg(target_os = "linux")]
pub(crate) const TRAY: [Image; 6] = [
    image!(16),
    image!(22),
    image!(24),
    image!(32),
    image!(48),
    image!(64),
];

/// The tray icon when the executable has no icon resource (the console executable).
#[cfg(windows)]
pub(crate) const TRAY_FALLBACK: Image = image!(32);

/// The status item in the menu bar, scaled to its height by the system.
#[cfg(target_os = "macos")]
pub(crate) const STATUS_ITEM: Image = image!(64);

/// The renditions installed into the user's hicolor icon theme for the desktop launcher.
#[cfg(target_os = "linux")]
pub(crate) const HICOLOR: [Image; 10] = [
    image!(16),
    image!(22),
    image!(24),
    image!(32),
    image!(48),
    image!(64),
    image!(96),
    image!(128),
    image!(256),
    image!(512),
];

/// Decodes `image` into straight (not premultiplied) RGBA.
pub(crate) fn decode(image: Image) -> Result<egui::IconData, String> {
    let data = eframe::icon_data::from_png_bytes(image.png).map_err(|error| error.to_string())?;
    if data.width != image.size || data.height != image.size {
        return Err(format!(
            "the {size}-pixel icon is {width}×{height}",
            size = image.size,
            width = data.width,
            height = data.height
        ));
    }
    Ok(data)
}

/// The window icon; an empty icon (the platform default) if it cannot be decoded.
pub(crate) fn window_icon() -> egui::IconData {
    decode(WINDOW).unwrap_or_else(|error| {
        tracing::warn!(%error, "the window icon could not be decoded");
        egui::IconData::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(data: &egui::IconData, x: u32, y: u32) -> u8 {
        data.rgba[((y * data.width + x) * 4 + 3) as usize]
    }

    fn check(image: Image) {
        let data = decode(image).expect("decodes");
        assert_eq!(data.rgba.len(), (image.size * image.size * 4) as usize);
        assert_eq!(alpha(&data, 0, 0), 0, "{}: the corner is transparent", image.size);
        // The supplied artwork's tile is 99 % opaque (alpha 253), not fully opaque.
        let center = image.size / 2;
        assert!(
            alpha(&data, center, center) >= 250,
            "{}: the center is opaque",
            image.size
        );
    }

    #[test]
    fn embedded_renditions_are_transparent_squares_of_their_size() {
        check(WINDOW);
        #[cfg(target_os = "linux")]
        TRAY.into_iter().for_each(check);
        #[cfg(windows)]
        check(TRAY_FALLBACK);
        #[cfg(target_os = "macos")]
        check(STATUS_ITEM);
        #[cfg(target_os = "linux")]
        HICOLOR.into_iter().for_each(check);
        assert_eq!(window_icon().width, 256);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn hicolor_sizes_are_distinct_and_ascending() {
        assert!(HICOLOR.windows(2).all(|pair| pair[0].size < pair[1].size));
    }
}
