//! Keeps Studio's right-drag camera working under XWayland.
//!
//! Studio turns the camera by putting the pointer back after every movement. XWayland only allows
//! that while the cursor is hidden, and Studio leaves it visible, so the camera barely moves and
//! the pointer runs off the window. Hiding the cursor for the length of the drag is enough.

use crate::mcp::STUDIO_WINDOW_CLASS;
use std::sync::Once;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xinput::{ConnectionExt as _, Device, EventMask, XIEventMask};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, KeyButMask, Window};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

const RIGHT_BUTTON: u32 = 3;
/// How often a drag checks that the button is really still held.
const HELD_CHECK: Duration = Duration::from_millis(100);
const DRAG_POLL: Duration = Duration::from_millis(4);

/// Watches the right button until the app exits. Only XWayland needs this.
pub fn keep_turning_in_background() {
    static STARTED: Once = Once::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_none() || std::env::var_os("DISPLAY").is_none() {
        return;
    }
    STARTED.call_once(|| {
        std::thread::spawn(|| {
            // The X server shows the cursor again by itself if this connection ends.
            if let Err(e) = watch() {
                tracing::warn!("Studio's camera may not turn with the right button: {e}");
            }
        });
    });
}

fn watch() -> Result<(), Box<dyn std::error::Error>> {
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    conn.xinput_xi_query_version(2, 2)?.reply()?;
    conn.xfixes_query_version(4, 0)?.reply()?;
    listen(&conn, root, false)?;

    let mut drag = Drag::default();
    let mut checked = Instant::now();
    loop {
        let event = if drag == Drag::Turning {
            conn.poll_for_event()?
        } else {
            Some(conn.wait_for_event()?)
        };
        let input = match event {
            Some(Event::XinputRawButtonPress(e)) if e.detail == RIGHT_BUTTON => {
                checked = Instant::now();
                Input::RightPress {
                    over_studio: pointer_is_over_studio(&conn, root)?,
                }
            }
            Some(Event::XinputRawButtonRelease(e)) if e.detail == RIGHT_BUTTON => {
                Input::RightRelease
            }
            Some(Event::XinputRawMotion(_)) => Input::Motion,
            Some(_) => continue,
            None if checked.elapsed() >= HELD_CHECK => {
                checked = Instant::now();
                if conn
                    .query_pointer(root)?
                    .reply()?
                    .mask
                    .contains(KeyButMask::BUTTON3)
                {
                    continue;
                }
                Input::RightRelease
            }
            None => {
                std::thread::sleep(DRAG_POLL);
                continue;
            }
        };

        let was_pressed = drag == Drag::Pressed;
        match drag.next(input) {
            Some(Cursor::Hide) => conn.xfixes_hide_cursor(root)?.check()?,
            Some(Cursor::Show) => conn.xfixes_show_cursor(root)?.check()?,
            None => {}
        }
        // Movement is only interesting between the press and the first move.
        if was_pressed != (drag == Drag::Pressed) {
            listen(&conn, root, drag == Drag::Pressed)?;
        }
    }
}

fn listen(conn: &RustConnection, root: Window, motion: bool) -> Result<(), ReplyError> {
    let mut mask = XIEventMask::RAW_BUTTON_PRESS | XIEventMask::RAW_BUTTON_RELEASE;
    if motion {
        mask |= XIEventMask::RAW_MOTION;
    }
    let events = EventMask {
        deviceid: Device::ALL_MASTER.into(),
        mask: vec![mask],
    };
    conn.xinput_xi_select_events(root, &[events])?.check()
}

/// Some desktops wrap windows in a frame, so every level under the pointer is looked at.
fn pointer_is_over_studio(conn: &RustConnection, root: Window) -> Result<bool, ReplyError> {
    let mut window = conn.query_pointer(root)?.reply()?.child;
    while window != x11rb::NONE {
        let class =
            conn.get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 64)?;
        // The window can close at any moment.
        let Ok(class) = class.reply() else {
            return Ok(false);
        };
        if String::from_utf8_lossy(&class.value)
            .to_ascii_lowercase()
            .contains(STUDIO_WINDOW_CLASS)
        {
            return Ok(true);
        }
        let Ok(pointer) = conn.query_pointer(window)?.reply() else {
            return Ok(false);
        };
        window = pointer.child;
    }
    Ok(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    RightPress { over_studio: bool },
    Motion,
    RightRelease,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cursor {
    Hide,
    Show,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum Drag {
    #[default]
    None,
    Pressed,
    Turning,
}

impl Drag {
    fn next(&mut self, input: Input) -> Option<Cursor> {
        let was_turning = *self == Drag::Turning;
        *self = match input {
            Input::RightPress { over_studio: true } => Drag::Pressed,
            Input::Motion if *self != Drag::None => Drag::Turning,
            _ => Drag::None,
        };
        match (was_turning, *self == Drag::Turning) {
            (false, true) => Some(Cursor::Hide),
            (true, false) => Some(Cursor::Show),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor_changes(inputs: &[Input]) -> Vec<Cursor> {
        let mut drag = Drag::default();
        inputs
            .iter()
            .filter_map(|input| drag.next(*input))
            .collect()
    }

    const PRESS: Input = Input::RightPress { over_studio: true };

    #[test]
    fn turning_the_camera_hides_the_cursor_until_the_button_is_released() {
        let drag = [PRESS, Input::Motion, Input::Motion, Input::RightRelease];
        assert_eq!(cursor_changes(&drag), [Cursor::Hide, Cursor::Show]);
        assert_eq!(
            cursor_changes(&[drag, drag].concat()).len(),
            4,
            "every drag works the same"
        );
    }

    #[test]
    fn a_plain_right_click_never_hides_the_cursor() {
        assert_eq!(
            cursor_changes(&[PRESS, Input::RightRelease, Input::Motion]),
            []
        );
    }

    #[test]
    fn other_apps_keep_their_cursor() {
        let press = Input::RightPress { over_studio: false };
        assert_eq!(
            cursor_changes(&[press, Input::Motion, Input::RightRelease]),
            []
        );
    }

    #[test]
    fn a_lost_release_never_leaves_the_cursor_hidden() {
        let elsewhere = Input::RightPress { over_studio: false };
        assert_eq!(
            cursor_changes(&[PRESS, Input::Motion, elsewhere]),
            [Cursor::Hide, Cursor::Show]
        );
    }
}
