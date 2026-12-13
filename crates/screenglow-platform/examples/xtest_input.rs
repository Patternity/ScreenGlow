//! Developer tool: drives a (virtual) X display with XTest for UI smoke tests.
//!
//! Usage: `xtest_input ACTION ...` against `$DISPLAY`, where ACTION is one of
//! `click X Y`, `rclick X Y`, `dclick X Y`, `move X Y`, `drag X1 Y1 X2 Y2`,
//! `rdrag X1 Y1 X2 Y2`, `scroll X Y N` (positive N scrolls down), `key COMBO` (for example
//! `ctrl+v`, `ctrl+a`, `Return`, `BackSpace`), `type TEXT` (ASCII), `resize W H` (the
//! largest top-level window), `focus` (gives that window the keyboard focus, as a window
//! manager would) and `sleep MS`.
//! Intended for a private Xvfb display; it moves the pointer of whatever display it targets.

#[cfg(target_os = "linux")]
mod linux {
    use std::time::Duration;

    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConfigureWindowAux, ConnectionExt as _, InputFocus,
        KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
    };
    use x11rb::protocol::xtest::ConnectionExt as _;

    type Error = Box<dyn std::error::Error>;

    /// Keysym of a key name or a single ASCII character.
    fn keysym(name: &str) -> Result<u32, Error> {
        Ok(match name.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => 0xffe3,
            "shift" => 0xffe1,
            "alt" => 0xffe9,
            "return" | "enter" => 0xff0d,
            "tab" => 0xff09,
            "backspace" => 0xff08,
            "delete" => 0xffff,
            "escape" | "esc" => 0xff1b,
            "home" => 0xff50,
            "end" => 0xff57,
            "left" => 0xff51,
            "right" => 0xff53,
            "up" => 0xff52,
            "down" => 0xff54,
            "space" => 0x20,
            _ => {
                let mut characters = name.chars();
                match (characters.next(), characters.next()) {
                    (Some(character), None) if character.is_ascii() => u32::from(character),
                    _ => return Err(format!("unknown key {name}").into()),
                }
            }
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "a developer tool with one linear action interpreter"
    )]
    pub(super) fn main() -> Result<(), Error> {
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen].root;
        let setup = connection.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let mapping = connection
            .get_keyboard_mapping(first, last - first + 1)?
            .reply()?;
        let per = usize::from(mapping.keysyms_per_keycode);
        let keycode = |sym: u32| -> Result<(u8, bool), Error> {
            for (offset, chunk) in mapping.keysyms.chunks(per).enumerate() {
                if let Some(level) = chunk.iter().position(|candidate| *candidate == sym) {
                    let code = first + u8::try_from(offset)?;
                    return Ok((code, level == 1));
                }
            }
            Err(format!("no keycode for keysym {sym:#x}").into())
        };
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        let number = |index: usize| -> Result<i16, Error> {
            Ok(arguments.get(index).ok_or("missing coordinate")?.parse()?)
        };
        let pause = |milliseconds: u64| std::thread::sleep(Duration::from_millis(milliseconds));
        let motion = |x: i16, y: i16| {
            connection
                .xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, root, x, y, 0)
                .map(drop)
        };
        let button = |kind: u8, detail: u8| {
            connection
                .xtest_fake_input(kind, detail, 0, root, 0, 0, 0)
                .map(drop)
        };
        let key = |kind: u8, code: u8| {
            connection
                .xtest_fake_input(kind, code, 0, root, 0, 0, 0)
                .map(drop)
        };
        let press_combo = |combo: &str| -> Result<(), Error> {
            let mut codes = Vec::new();
            for part in combo.split('+') {
                let (code, shifted) = keycode(keysym(part)?)?;
                if shifted {
                    codes.push(keycode(0xffe1)?.0);
                }
                codes.push(code);
            }
            for code in &codes {
                key(KEY_PRESS_EVENT, *code)?;
                connection.flush()?;
                pause(30);
            }
            for code in codes.iter().rev() {
                key(KEY_RELEASE_EVENT, *code)?;
                connection.flush()?;
                pause(30);
            }
            Ok(())
        };
        let click = |x: i16, y: i16, detail: u8| -> Result<(), Error> {
            motion(x, y)?;
            connection.flush()?;
            pause(60);
            button(BUTTON_PRESS_EVENT, detail)?;
            connection.flush()?;
            pause(60);
            button(BUTTON_RELEASE_EVENT, detail)?;
            Ok(())
        };
        let drag = |x1: i16, y1: i16, x2: i16, y2: i16, detail: u8| -> Result<(), Error> {
            motion(x1, y1)?;
            connection.flush()?;
            pause(60);
            button(BUTTON_PRESS_EVENT, detail)?;
            for step in 1..=16_i16 {
                connection.flush()?;
                pause(30);
                motion(x1 + (x2 - x1) * step / 16, y1 + (y2 - y1) * step / 16)?;
            }
            connection.flush()?;
            pause(60);
            button(BUTTON_RELEASE_EVENT, detail)?;
            Ok(())
        };
        let largest_window = || -> Result<u32, Error> {
            let tree = connection.query_tree(root)?.reply()?;
            let mut largest = None;
            for child in tree.children {
                let geometry = connection.get_geometry(child)?.reply()?;
                let area = u32::from(geometry.width) * u32::from(geometry.height);
                if largest.is_none_or(|(_, best)| area > best) {
                    largest = Some((child, area));
                }
            }
            Ok(largest.ok_or("no top-level window")?.0)
        };
        let mut index = 0;
        while index < arguments.len() {
            match arguments[index].as_str() {
                "click" => {
                    click(number(index + 1)?, number(index + 2)?, 1)?;
                    index += 3;
                }
                "rclick" => {
                    click(number(index + 1)?, number(index + 2)?, 3)?;
                    index += 3;
                }
                "dclick" => {
                    click(number(index + 1)?, number(index + 2)?, 1)?;
                    connection.flush()?;
                    pause(80);
                    click(number(index + 1)?, number(index + 2)?, 1)?;
                    index += 3;
                }
                "move" => {
                    motion(number(index + 1)?, number(index + 2)?)?;
                    index += 3;
                }
                "drag" | "rdrag" => {
                    let detail = if arguments[index] == "drag" { 1 } else { 3 };
                    drag(
                        number(index + 1)?,
                        number(index + 2)?,
                        number(index + 3)?,
                        number(index + 4)?,
                        detail,
                    )?;
                    index += 5;
                }
                "scroll" => {
                    motion(number(index + 1)?, number(index + 2)?)?;
                    let steps = number(index + 3)?;
                    let detail = if steps >= 0 { 5 } else { 4 };
                    for _ in 0..steps.unsigned_abs() {
                        connection.flush()?;
                        pause(40);
                        button(BUTTON_PRESS_EVENT, detail)?;
                        button(BUTTON_RELEASE_EVENT, detail)?;
                    }
                    index += 4;
                }
                "key" => {
                    press_combo(arguments.get(index + 1).ok_or("missing key")?)?;
                    index += 2;
                }
                "type" => {
                    for character in arguments.get(index + 1).ok_or("missing text")?.chars() {
                        let name = if character == ' ' {
                            "space".to_owned()
                        } else {
                            character.to_string()
                        };
                        press_combo(&name)?;
                    }
                    index += 2;
                }
                "resize" => {
                    let width = u32::try_from(number(index + 1)?)?;
                    let height = u32::try_from(number(index + 2)?)?;
                    let window = largest_window()?;
                    connection
                        .configure_window(window, &ConfigureWindowAux::new().width(width).height(height))?;
                    index += 3;
                }
                "focus" => {
                    let window = largest_window()?;
                    connection.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)?;
                    index += 1;
                }
                "sleep" => {
                    pause(arguments.get(index + 1).ok_or("missing duration")?.parse()?);
                    index += 2;
                }
                other => return Err(format!("unknown action {other}").into()),
            }
            connection.flush()?;
            pause(120);
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This example requires Linux.");
}
