//! Developer tool: plays an external X11 application's side of the clipboard.
//!
//! `clipboard_probe set TEXT SECONDS` owns the CLIPBOARD selection and serves `TEXT` as
//! UTF-8 for `SECONDS`; `clipboard_probe get` prints the current CLIPBOARD text. Used with
//! a private Xvfb display to test copy and paste between ScreenGlow and other programs.

#[cfg(target_os = "linux")]
mod linux {
    use std::time::{Duration, Instant};

    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, SELECTION_NOTIFY_EVENT,
        SelectionNotifyEvent, WindowClass,
    };
    use x11rb::wrapper::ConnectionExt as _;

    type Error = Box<dyn std::error::Error>;

    #[expect(
        clippy::too_many_lines,
        reason = "a developer tool with one linear command handler"
    )]
    pub(super) fn main() -> Result<(), Error> {
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen].root;
        let window = connection.generate_id()?;
        connection.create_window(
            0,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        let atom = |name: &str| -> Result<u32, Error> {
            Ok(connection.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let clipboard = atom("CLIPBOARD")?;
        let utf8 = atom("UTF8_STRING")?;
        let targets = atom("TARGETS")?;
        match arguments.first().map(String::as_str) {
            Some("set") => {
                let text = arguments.get(1).ok_or("missing text")?.clone();
                let seconds: f64 = arguments.get(2).map_or(Ok(10.0), |value| value.parse())?;
                connection.set_selection_owner(window, clipboard, x11rb::CURRENT_TIME)?;
                connection.flush()?;
                let until = Instant::now() + Duration::from_secs_f64(seconds);
                while Instant::now() < until {
                    let Some(event) = connection.poll_for_event()? else {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    };
                    match event {
                        Event::SelectionRequest(request) => {
                            let property = if request.property == 0 {
                                request.target
                            } else {
                                request.property
                            };
                            let served = if request.target == targets {
                                connection.change_property32(
                                    PropMode::REPLACE,
                                    request.requestor,
                                    property,
                                    AtomEnum::ATOM,
                                    &[targets, utf8, u32::from(AtomEnum::STRING)],
                                )?;
                                true
                            } else if request.target == utf8 || request.target == u32::from(AtomEnum::STRING)
                            {
                                connection.change_property8(
                                    PropMode::REPLACE,
                                    request.requestor,
                                    property,
                                    request.target,
                                    text.as_bytes(),
                                )?;
                                true
                            } else {
                                false
                            };
                            let notify = SelectionNotifyEvent {
                                response_type: SELECTION_NOTIFY_EVENT,
                                sequence: 0,
                                time: request.time,
                                requestor: request.requestor,
                                selection: request.selection,
                                target: request.target,
                                property: if served { property } else { x11rb::NONE },
                            };
                            connection.send_event(false, request.requestor, EventMask::NO_EVENT, notify)?;
                            connection.flush()?;
                        }
                        Event::SelectionClear(_) => break,
                        _ => {}
                    }
                }
                Ok(())
            }
            Some("get") => {
                let property = atom("SCREENGLOW_PROBE")?;
                connection.convert_selection(window, clipboard, utf8, property, x11rb::CURRENT_TIME)?;
                connection.flush()?;
                let until = Instant::now() + Duration::from_secs(3);
                while Instant::now() < until {
                    if let Some(Event::SelectionNotify(notify)) = connection.poll_for_event()? {
                        if notify.property == x11rb::NONE {
                            return Err("the clipboard owner refused the request".into());
                        }
                        let reply = connection
                            .get_property(true, window, property, AtomEnum::ANY, 0, u32::MAX / 4)?
                            .reply()?;
                        println!("{}", String::from_utf8_lossy(&reply.value));
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err("no clipboard owner answered".into())
            }
            _ => Err("usage: clipboard_probe set TEXT [SECONDS] | get".into()),
        }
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
