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
}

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
