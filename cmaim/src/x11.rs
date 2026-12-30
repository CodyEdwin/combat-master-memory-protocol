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
}

/// X11 Button3Mask (right mouse button).
const BUTTON3_MASK: c_uint = 1 << 10;
/// X11 button number for the right mouse button.
const RIGHT_BUTTON: c_uint = 3;

pub struct XInput {
    display: *mut Display,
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
        Ok(Self { display: dpy })
    }

    pub unsafe fn relative_motion(&mut self, dx: i32, dy: i32) {
        if self.display.is_null() {
            return;
        }
        XTestFakeRelativeMotionEvent(self.display, dx as c_int, dy as c_int, 0);
        XFlush(self.display);
    }

    /// Query the X server's current pointer button mask. Returns None if the
    /// display/pointer query failed.
    pub unsafe fn right_button_down(&mut self) -> Option<bool> {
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
            Some((mask & BUTTON3_MASK) != 0)
        }
    }

    /// Synthesize a short right-button press + release. Used to clear an ADS
    /// state the game failed to exit after the physical button was released
    /// (a release-only XTest event is ignored when the server already thinks
    /// the button is up).
    pub unsafe fn tap_right_button(&mut self) {
        if self.display.is_null() {
            return;
        }
        XTestFakeButtonEvent(self.display, RIGHT_BUTTON, 1, 0);
        XTestFakeButtonEvent(self.display, RIGHT_BUTTON, 0, 60);
        XFlush(self.display);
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
