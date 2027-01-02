//! Minimal X11/XTest helper for relative mouse motion (aimbot turning).
//! Uses Xlib + XTest through direct FFI so no external crates are required.

#![allow(
    non_camel_case_types,
    non_upper_case_globals,
    clippy::missing_safety_doc
)]

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CString};

type Display = c_void;

#[link(name = "X11")]
extern "C" {
    fn XOpenDisplay(name: *const c_char) -> *mut Display;
    fn XCloseDisplay(dpy: *mut Display) -> c_int;
    fn XDefaultRootWindow(dpy: *mut Display) -> c_ulong;
    fn XQueryPointer(
        dpy: *mut Display,
        w: c_ulong,
        root_return: *mut c_ulong,
        child_return: *mut c_ulong,
        root_x_return: *mut c_int,
        root_y_return: *mut c_int,
        win_x_return: *mut c_int,
        win_y_return: *mut c_int,
        mask_return: *mut c_uint,
    ) -> c_int;
    fn XFlush(dpy: *mut Display) -> c_int;
    fn XQueryKeymap(dpy: *mut Display, keys_return: *mut c_char) -> c_int;
    fn XKeysymToKeycode(dpy: *mut Display, keysym: c_ulong) -> c_uint;
}

#[link(name = "Xtst")]
extern "C" {
    fn XTestFakeRelativeMotionEvent(
        dpy: *mut Display,
        dx: c_int,
        dy: c_int,
        delay: c_ulong,
    ) -> c_int;
    fn XTestFakeButtonEvent(
        dpy: *mut Display,
        button: c_uint,
        is_press: c_int,
        delay: c_ulong,
    ) -> c_int;
    fn XTestFakeKeyEvent(
        dpy: *mut Display,
        keycode: c_uint,
        is_press: c_int,
        delay: c_ulong,
    ) -> c_int;
    fn XTestFakeMotionEvent(
        dpy: *mut Display,
        screen: c_int,
        x: c_int,
        y: c_int,
        delay: c_ulong,
    ) -> c_int;
}

/// Mouse buttons from one `XQueryPointer` round-trip.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct MouseButtons {
    pub left: bool,
    pub right: bool,
}

/// Everything the hot loop needs from the X server, from one combined poll.
#[derive(Clone, Copy, Default)]
pub struct Poll {
    pub left: Option<bool>,
    pub right: Option<bool>,
    pub keys: MenuKeys,
}

/// Polled keyboard menu state (edge detection is done by the menu input tracker).
#[derive(Clone, Copy, Default)]
pub struct MenuKeys {
    pub toggle: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub select: bool,
    pub back: bool,
}

const XK_F8: c_ulong = 0xFFC5;
const XK_INSERT: c_ulong = 0xFF63;
const XK_UP: c_ulong = 0xFF52;
const XK_DOWN: c_ulong = 0xFF54;
const XK_LEFT: c_ulong = 0xFF51;
const XK_RIGHT: c_ulong = 0xFF53;
const XK_RETURN: c_ulong = 0xFF0D;
const XK_SPACE: c_ulong = 0x0020;
const XK_BACKSPACE: c_ulong = 0xFF08;
const XK_ESCAPE: c_ulong = 0xFF1B;

/// X11 Button1Mask (left mouse button).
const BUTTON1_MASK: c_uint = 1 << 8;
/// X11 Button3Mask (right mouse button).
const BUTTON3_MASK: c_uint = 1 << 10;

pub struct XInput {
    display: *mut Display,
    /// Keycodes resolved once at open. `XKeysymToKeycode` is a synchronous X
    /// server round-trip and the hot loop called it ~10 times per frame for
    /// the menu key checks; the mapping is fixed for the life of the display
    /// connection, so it is looked up a single time instead.
    keycodes: MenuKeycodes,
}

/// Pre-resolved keycodes for the menu keys polled every frame.
#[derive(Clone, Copy, Default)]
struct MenuKeycodes {
    f8: c_uint,
    insert: c_uint,
    up: c_uint,
    down: c_uint,
    left: c_uint,
    right: c_uint,
    ret: c_uint,
    space: c_uint,
    escape: c_uint,
    backspace: c_uint,
}

unsafe impl Send for XInput {}

impl XInput {
    pub unsafe fn open(display_name: &str) -> Result<Self, String> {
        let Ok(cname) = CString::new(display_name) else {
            return Err("invalid display name".into());
        };
        let dpy = XOpenDisplay(cname.as_ptr());
        if dpy.is_null() {
            return Err(format!("XOpenDisplay({display_name}) failed"));
        }
        Ok(Self {
            display: dpy,
            keycodes: MenuKeycodes {
                f8: XKeysymToKeycode(dpy, XK_F8),
                insert: XKeysymToKeycode(dpy, XK_INSERT),
                up: XKeysymToKeycode(dpy, XK_UP),
                down: XKeysymToKeycode(dpy, XK_DOWN),
                left: XKeysymToKeycode(dpy, XK_LEFT),
                right: XKeysymToKeycode(dpy, XK_RIGHT),
                ret: XKeysymToKeycode(dpy, XK_RETURN),
                space: XKeysymToKeycode(dpy, XK_SPACE),
                escape: XKeysymToKeycode(dpy, XK_ESCAPE),
                backspace: XKeysymToKeycode(dpy, XK_BACKSPACE),
            },
        })
    }

    pub unsafe fn relative_motion(&mut self, dx: i32, dy: i32) {
        if self.display.is_null() {
            return;
        }
        XTestFakeRelativeMotionEvent(self.display, dx as c_int, dy as c_int, 0);
        XFlush(self.display);
    }

    /// Synthesize a mouse button press (true) or release (false).
    /// button 1 = left, 3 = right.
    pub unsafe fn button_event(&mut self, button: c_uint, press: bool) {
        if self.display.is_null() {
            return;
        }
        XTestFakeButtonEvent(self.display, button, i32::from(press), 0);
        XFlush(self.display);
    }

    /// Synthesize a key press (true) or release (false) for an X keysym.
    pub unsafe fn key_event(&mut self, keysym: c_ulong, press: bool) {
        if self.display.is_null() {
            return;
        }
        let code = XKeysymToKeycode(self.display, keysym);
        if code == 0 {
            return;
        }
        XTestFakeKeyEvent(self.display, code, i32::from(press), 0);
        XFlush(self.display);
    }

    unsafe fn button_down(&mut self, mask_bit: c_uint) -> Option<bool> {
        self.pointer_mask().map(|mask| (mask & mask_bit) != 0)
    }

    /// One XQueryPointer round-trip returning the raw button mask.
    ///
    /// `XQueryPointer` is a synchronous X server round-trip, so calling it
    /// separately for each button made every frame cost two round-trips for
    /// the fire/aim state alone. `poll_pointer` reads the mask once and
    /// derives both buttons from it.
    unsafe fn pointer_mask(&mut self) -> Option<c_uint> {
        if self.display.is_null() {
            return None;
        }
        let root = XDefaultRootWindow(self.display);
        let (mut rr, mut cr, mut rx, mut ry, mut wx, mut wy) = (0, 0, 0, 0, 0, 0);
        let mut mask: c_uint = 0;
        let ok = XQueryPointer(
            self.display,
            root,
            &mut rr,
            &mut cr,
            &mut rx,
            &mut ry,
            &mut wx,
            &mut wy,
            &mut mask,
        );
        if ok == 0 {
            None
        } else {
            Some(mask)
        }
    }

    /// Both mouse buttons from a single `XQueryPointer` round-trip.
    /// `None` when the display is unavailable.
    pub unsafe fn poll_buttons(&mut self) -> Option<MouseButtons> {
        self.pointer_mask().map(|mask| MouseButtons {
            left: (mask & BUTTON1_MASK) != 0,
            right: (mask & BUTTON3_MASK) != 0,
        })
    }

    /// Query the X server's current pointer button mask; true when the right
    /// mouse button (Button3) is physically held.
    pub unsafe fn right_button_down(&mut self) -> Option<bool> {
        self.button_down(BUTTON3_MASK)
    }

    /// One combined X server round-trip for every per-frame mouse/keyboard
    /// state the loop needs.
    ///
    /// The hot loop used to make three separate synchronous round-trips per
    /// frame (two `XQueryPointer` calls — one per button — plus
    /// `XQueryKeymap`). At 200+ fps those round-trips were the single most
    /// expensive phase of the frame (`input` measured 1.6 ms of a 4.6 ms
    /// frame). One `XQueryPointer` already returns the whole button mask, so
    /// the two button queries collapse into it.
    pub unsafe fn poll(&mut self) -> Poll {
        let mut poll = Poll::default();
        if self.display.is_null() {
            return poll;
        }
        let root = XDefaultRootWindow(self.display);
        let (mut rr, mut cr, mut rx, mut ry, mut wx, mut wy) = (0, 0, 0, 0, 0, 0);
        let mut mask: c_uint = 0;
        let ok = XQueryPointer(
            self.display,
            root,
            &mut rr,
            &mut cr,
            &mut rx,
            &mut ry,
            &mut wx,
            &mut wy,
            &mut mask,
        );
        if ok != 0 {
            poll.right = Some((mask & BUTTON3_MASK) != 0);
            poll.left = Some((mask & BUTTON1_MASK) != 0);
        }
        let mut map = [0 as c_char; 32];
        if XQueryKeymap(self.display, map.as_mut_ptr()) != 0 {
            let keycodes = self.keycodes;
            let down = |kc: c_uint| -> bool {
                let kc = kc as usize;
                if kc == 0 || kc >= 256 {
                    return false;
                }
                (map[kc / 8] as u8 & (1 << (kc % 8))) != 0
            };
            poll.keys = MenuKeys {
                toggle: down(keycodes.f8) || down(keycodes.insert),
                up: down(keycodes.up),
                down: down(keycodes.down),
                left: down(keycodes.left),
                right: down(keycodes.right),
                select: down(keycodes.ret) || down(keycodes.space),
                back: down(keycodes.escape) || down(keycodes.backspace),
            };
        }
        poll
    }

    /// True when the left mouse button (Button1, fire) is physically held.
    pub unsafe fn left_button_down(&mut self) -> Option<bool> {
        self.button_down(BUTTON1_MASK)
    }

    /// Poll the current keyboard state for in-game menu controls.
    pub unsafe fn menu_keys(&mut self) -> MenuKeys {
        if self.display.is_null() {
            return MenuKeys::default();
        }
        let mut map = [0 as c_char; 32];
        if XQueryKeymap(self.display, map.as_mut_ptr()) == 0 {
            return MenuKeys::default();
        }
        let down = |keysym: c_ulong| -> bool {
            let kc = XKeysymToKeycode(self.display, keysym) as usize;
            if kc == 0 || kc >= 256 {
                return false;
            }
            (map[kc / 8] as u8 & (1 << (kc % 8))) != 0
        };
        MenuKeys {
            toggle: down(XK_F8) || down(XK_INSERT),
            up: down(XK_UP),
            down: down(XK_DOWN),
            left: down(XK_LEFT),
            right: down(XK_RIGHT),
            select: down(XK_RETURN) || down(XK_SPACE),
            back: down(XK_ESCAPE) || down(XK_BACKSPACE),
        }
    }
}

impl Drop for XInput {
    fn drop(&mut self) {
        if !self.display.is_null() {
            unsafe {
                XCloseDisplay(self.display);
            }
            self.display = std::ptr::null_mut();
        }
    }
}

// Keep constants referenced to avoid unused warnings in future extensions.
#[allow(dead_code)]
const _UNUSED: (c_uint, c_ulong) = (0, 0);
