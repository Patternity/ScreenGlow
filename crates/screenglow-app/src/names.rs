//! Friendly names for displays and devices; system identifiers stay in the configuration.

use screenglow_core::engine::backend::Output;
use screenglow_core::model::{DeviceId, Light, Screen, Transport};
use screenglow_devices::DeviceCandidate;

/// Longest label drawn on the room plan before it is shortened with an ellipsis.
pub(crate) const PLAN_LABEL_CHARS: usize = 22;

/// Whether `text` looks like a system identifier rather than a name a person would choose.
///
/// Windows monitor interface paths (`\\?\DISPLAY#…#{…}`), GDI device names (`\\.\DISPLAY1`)
/// and long hex or GUID strings are identifiers.
pub(crate) fn looks_like_system_id(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.contains('\\')
        || trimmed.contains('#')
        || trimmed.contains('{')
        || trimmed.chars().count() > 40
        || (trimmed.len() >= 16 && trimmed.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The friendly title of an output: its monitor label when readable, else `Display N`.
pub(crate) fn output_title(output: &Output, index: usize) -> String {
    let label = output.label();
    // A Windows label is "<monitor> (<device>)"; keep the monitor part.
    let label = label.split(" (").next().unwrap_or(label).trim();
    if label.is_empty() || looks_like_system_id(label) || label == "Generic PnP Monitor" {
        format!("Display {}", index + 1)
    } else {
        label.to_owned()
    }
}

/// Resolution and refresh text of an output, such as `2560×1440 · 144 Hz`.
pub(crate) fn output_details(output: &Output) -> String {
    let hz = output.hz.split('.').next().unwrap_or(&output.hz);
    if hz.is_empty() || hz == "0" {
        format!("{}×{}", output.width, output.height)
    } else {
        format!("{}×{} · {hz} Hz", output.width, output.height)
    }
}

/// The friendly title of a placed display: the user's name, the monitor name, or `Display N`.
pub(crate) fn display_title(screen: &Screen, screens: &[Screen], outputs: &[Output]) -> String {
    if !screen.name.trim().is_empty() {
        return screen.name.trim().to_owned();
    }
    if let Some((index, output)) = outputs
        .iter()
        .enumerate()
        .find(|(_, output)| Some(output.name.as_str()) == screen.physical_output())
    {
        return output_title(output, index);
    }
    let index = screens
        .iter()
        .position(|candidate| candidate.key() == screen.key())
        .unwrap_or(0);
    if looks_like_system_id(screen.key()) || screen.output.is_empty() {
        format!("Display {}", index + 1)
    } else {
        screen.key().to_owned()
    }
}

/// The friendly title of an output name, whether or not it is placed in the room.
pub(crate) fn output_name_title(name: &str, screens: &[Screen], outputs: &[Output]) -> String {
    if let Some(screen) = screens.iter().find(|screen| screen.key() == name) {
        return display_title(screen, screens, outputs);
    }
    outputs
        .iter()
        .enumerate()
        .find(|(_, output)| output.name == name)
        .map_or_else(
            || {
                if name.is_empty() {
                    "No display".to_owned()
                } else if looks_like_system_id(name) {
                    "Display".to_owned()
                } else {
                    name.to_owned()
                }
            },
            |(index, output)| output_title(output, index),
        )
}

/// A short kind label of a light for lists and tooltips.
pub(crate) fn light_kind(light: &Light) -> &'static str {
    match &light.device {
        None => "Virtual source",
        Some(device) => match device.transport {
            _ if device.is_imported() => "Imported light",
            Transport::Simulated => "Emulated light",
            Transport::Ble => "Bluetooth light",
            Transport::Other(_) => "Physical light",
        },
    }
}

/// A discovered device for the list of nearby lights. Lights that several drivers claim also
/// name the driver, so the user chooses between them.
pub(crate) fn candidate_label(
    found: &DeviceCandidate,
    all: &[DeviceCandidate],
    same_hardware: impl Fn(&DeviceId, &DeviceId) -> bool,
) -> String {
    let points = found.points.map(|points| format!("{points} points"));
    let signal = found.signal.map(|signal| format!("{signal} dBm"));
    let claimed_twice = all.iter().any(|other| {
        other.device.driver != found.device.driver && same_hardware(&other.device, &found.device)
    });
    let driver = claimed_twice.then(|| found.device.driver.to_string());
    [Some(shorten(&found.name, 24)), points, signal, driver]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// A hardware point count, which is unknown until the device reports it.
pub(crate) fn point_count(points: Option<u16>) -> String {
    points.map_or_else(|| "unknown".to_owned(), |points| points.to_string())
}

/// The light's name, or its kind when the name is blank.
pub(crate) fn light_title(light: &Light) -> String {
    let name = light.name.trim();
    if name.is_empty() {
        light_kind(light).to_owned()
    } else {
        name.to_owned()
    }
}

/// Shortens `text` to at most `max` characters, ending with an ellipsis when cut.
pub(crate) fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(max.saturating_sub(1)).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_show_what_is_known_and_name_the_driver_only_when_ambiguous() {
        use screenglow_core::model::DriverId;
        let same = |a: &DeviceId, b: &DeviceId| a.value == b.value;
        let candidate = |driver: &str, address: &str, points, signal| DeviceCandidate {
            device: DeviceId::for_driver(DriverId::new(driver), Transport::Ble, address),
            name: "Desk lamp".into(),
            points,
            signal,
        };
        let first = candidate("surplife", "a", Some(18), Some(-60));
        assert_eq!(
            candidate_label(&first, std::slice::from_ref(&first), same),
            "Desk lamp · 18 points · -60 dBm"
        );
        let second = candidate("other", "a", None, None);
        let all = [first, second];
        assert_eq!(
            candidate_label(&all[0], &all, same),
            "Desk lamp · 18 points · -60 dBm · surplife"
        );
        assert_eq!(candidate_label(&all[1], &all, same), "Desk lamp · other");
    }

    fn output(name: &str, label: Option<&str>) -> Output {
        Output {
            name: name.into(),
            label: label.map(Into::into),
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            mode: "2560x1440".into(),
            hz: "143.97".into(),
        }
    }

    #[test]
    fn windows_identifiers_become_friendly_titles() {
        let id = r"\\?\DISPLAY#GSM5BBF#5&2c0d8f3a&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let outputs = vec![
            output(id, Some(r"Generic PnP Monitor (\\.\DISPLAY1)")),
            output("DP-2", Some("LG ULTRAGEAR (\\.\\DISPLAY2)")),
        ];
        assert!(looks_like_system_id(id));
        assert_eq!(output_title(&outputs[0], 0), "Display 1");
        assert_eq!(output_title(&outputs[1], 1), "LG ULTRAGEAR");
        assert_eq!(output_details(&outputs[0]), "2560×1440 · 143 Hz");
        let mut screen = Screen::new(id, 1.0, 1.0, 1.4);
        let screens = vec![screen.clone()];
        assert_eq!(display_title(&screen, &screens, &[]), "Display 1");
        screen.name = "Монитор слева 🎮".into();
        assert_eq!(display_title(&screen, &screens, &outputs), "Монитор слева 🎮");
        assert_eq!(output_name_title("DP-9", &screens, &outputs), "DP-9");
    }

    #[test]
    fn shortening_respects_characters_not_bytes() {
        assert_eq!(shorten("Светильник у окна", 8), "Светиль…");
        assert_eq!(shorten("abc", 8), "abc");
    }
}
