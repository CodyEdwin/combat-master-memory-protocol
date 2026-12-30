//! External ESP overlay using X11 window + XShape (click-through, no input grab).
//! Pure Rust FFI; no external crates. This module is fully opt-in.

#![allow(
    non_camel_case_types,
    non_upper_case_globals,
    clippy::missing_safety_doc
)]

pub mod projection;

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CString};

pub type Display = c_void;
pub type Window = c_ulong;
pub type Drawable = c_ulong;
pub type Visual = c_void;
pub type GC = *mut c_void;
#[repr(C)]
pub struct XRectangle {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
}
type Bool = c_int;

#[repr(C)]
pub struct XSetWindowAttributes {
    pub background_pixmap: c_ulong,
    pub background_pixel: c_ulong,
    pub border_pixmap: c_ulong,
    pub border_pixel: c_ulong,
    pub bit_gravity: c_int,
    pub win_gravity: c_int,
    pub backing_store: c_int,
    pub backing_planes: c_ulong,
    pub backing_pixel: c_ulong,
    pub save_under: Bool,
    pub event_mask: c_long,
    pub do_not_propagate_mask: c_long,
    pub override_redirect: Bool,
    pub colormap: c_ulong,
    pub cursor: c_ulong,
}
#[allow(non_camel_case_types)]
pub type c_long = i64;

#[link(name = "X11")]
extern "C" {
    pub fn XOpenDisplay(name: *const c_char) -> *mut Display;
    pub fn XCloseDisplay(dpy: *mut Display) -> c_int;
    pub fn XDefaultScreen(dpy: *mut Display) -> c_int;
    pub fn XRootWindow(dpy: *mut Display, screen: c_int) -> Window;
    pub fn XDisplayWidth(dpy: *mut Display, screen: c_int) -> c_int;
    pub fn XDisplayHeight(dpy: *mut Display, screen: c_int) -> c_int;
    pub fn XCreateWindow(
        dpy: *mut Display,
        parent: Window,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
        border_width: c_uint,
        depth: c_int,
        class: c_uint,
        visual: *mut Visual,
        valuemask: c_ulong,
        attributes: *mut XSetWindowAttributes,
    ) -> Window;
    pub fn XMapRaised(dpy: *mut Display, w: Window) -> c_int;
    pub fn XUnmapWindow(dpy: *mut Display, w: Window) -> c_int;
    pub fn XDestroyWindow(dpy: *mut Display, w: Window) -> c_int;
    pub fn XClearWindow(dpy: *mut Display, w: Window) -> c_int;
    pub fn XFlush(dpy: *mut Display) -> c_int;
    pub fn XSync(dpy: *mut Display, discard: Bool) -> c_int;
    pub fn XCreateGC(
        dpy: *mut Display,
        drawable: Drawable,
        mask: c_ulong,
        values: *mut c_void,
    ) -> GC;
    pub fn XFreeGC(dpy: *mut Display, gc: GC) -> c_int;
    pub fn XSetForeground(dpy: *mut Display, gc: GC, color: c_ulong) -> c_int;
    pub fn XFillRectangle(
        dpy: *mut Display,
        drawable: Drawable,
        gc: GC,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
    ) -> c_int;
    pub fn XDrawLine(
        dpy: *mut Display,
        drawable: Drawable,
        gc: GC,
        x1: c_int,
        y1: c_int,
        x2: c_int,
        y2: c_int,
    ) -> c_int;
    pub fn XDrawRectangle(
        dpy: *mut Display,
        drawable: Drawable,
        gc: GC,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
    ) -> c_int;
    pub fn XDefaultVisual(dpy: *mut Display, screen: c_int) -> *mut Visual;
    pub fn XDefaultDepth(dpy: *mut Display, screen: c_int) -> c_int;
}

#[link(name = "Xext")]
extern "C" {
    pub fn XShapeCombineRectangles(
        dpy: *mut Display,
        w: Window,
        kind: c_int,
        x_off: c_int,
        y_off: c_int,
        rects: *mut XRectangle,
        n_rects: c_int,
        op: c_int,
        ordering: c_int,
    );
}

const CWBackPixel: c_ulong = 1 << 1;
const CWBorderPixel: c_ulong = 1 << 3;
const CWOverrideRedirect: c_ulong = 1 << 9;
const ShapeInput: c_int = 2;
const ShapeSet: c_int = 0;

pub struct Overlay {
    pub display: *mut Display,
    pub window: Window,
    pub gc: GC,
    pub width: i32,
    pub height: i32,
    pub screen: i32,
    pub root: Window,
    // Color lookup results
    pub palette: Vec<u32>,
}

// Raw X pointers; Overlay is only used from its owning thread.
unsafe impl Send for Overlay {}

impl Overlay {
    /// Open the given X display (e.g. `:0`), create a full-screen transparent
    /// overlay window that ignores input (empty shape input region).
    pub unsafe fn open(display_name: &str) -> Result<Self, String> {
        let cname = CString::new(display_name).map_err(|_| "invalid display".to_string())?;
        let dpy = XOpenDisplay(cname.as_ptr());
        if dpy.is_null() {
            return Err(format!("XOpenDisplay({display_name}) failed"));
        }
        let screen = XDefaultScreen(dpy);
        let root = XRootWindow(dpy, screen);
        let width = XDisplayWidth(dpy, screen);
        let height = XDisplayHeight(dpy, screen);
        let depth = XDefaultDepth(dpy, screen);
        let visual = XDefaultVisual(dpy, screen);
        let mut attrs = XSetWindowAttributes {
            background_pixmap: 0,
            background_pixel: 0,
            border_pixmap: 0,
            border_pixel: 0,
            bit_gravity: 0,
            win_gravity: 0,
            backing_store: 0,
            backing_planes: 0,
            backing_pixel: 0,
            save_under: 0,
            event_mask: 0,
            do_not_propagate_mask: 0,
            override_redirect: 1,
            colormap: 0,
            cursor: 0,
        };
        let mask = CWBackPixel | CWBorderPixel | CWOverrideRedirect;
        let win = XCreateWindow(
            dpy,
            root,
            0,
            0,
            width as c_uint,
            height as c_uint,
            0,
            depth,
            0, // InputOutput
            visual,
            mask,
            &mut attrs,
        );
        if win == 0 {
            XCloseDisplay(dpy);
            return Err("XCreateWindow failed".into());
        }
        // Make the window click-through: empty input shape.
        let mut empty = XRectangle {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        XShapeCombineRectangles(dpy, win, ShapeInput, 0, 0, &mut empty, 0, ShapeSet, 0);
        let gc = XCreateGC(dpy, win, 0, std::ptr::null_mut());
        XMapRaised(dpy, win);
        XFlush(dpy);
        Ok(Self {
            display: dpy,
            window: win,
            gc,
            width,
            height,
            screen,
            root,
            palette: vec![0; 16],
        })
    }

    /// Allocate a pixel value for an RGB color. Uses TrueColor X11 pixel layout
    /// (default 24-bit visual): pixel = (r<<16)|(g<<8)|b. Default black background
    /// is treated as transparent-ish by drawing zero pixels only when clearing.
    pub unsafe fn set_color(&mut self, rgb: u32) {
        XSetForeground(self.display, self.gc, rgb as c_ulong);
    }

    pub unsafe fn clear(&mut self) {
        // clear to black (no alpha in X11 core drawing)
        XSetForeground(self.display, self.gc, 0);
        // Avoid XClearWindow flicker; fill full screen black only when required.
        // Overlay uses ShapeBounding full-screen; use XClearWindow.
        XClearWindow(self.display, self.window);
    }

    pub unsafe fn draw_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32, filled: bool) {
        self.set_color(rgb);
        if filled {
            XFillRectangle(
                self.display,
                self.window,
                self.gc,
                x,
                y,
                w.max(0) as c_uint,
                h.max(0) as c_uint,
            );
        } else {
            XDrawRectangle(
                self.display,
                self.window,
                self.gc,
                x,
                y,
                w.max(0) as c_uint,
                h.max(0) as c_uint,
            );
        }
    }

    pub unsafe fn draw_line(&mut self, x1: i32, y1: i32, x2: i32, y2: i32, rgb: u32) {
        self.set_color(rgb);
        XDrawLine(self.display, self.window, self.gc, x1, y1, x2, y2);
    }

    pub unsafe fn flush(&mut self) {
        XFlush(self.display);
    }

    pub unsafe fn close(&mut self) {
        if !self.window_none() {
            XDestroyWindow(self.display, self.window);
            self.window = 0;
        }
        if !self.gc.is_null() {
            XFreeGC(self.display, self.gc);
            self.gc = std::ptr::null_mut();
        }
        if !self.display.is_null() {
            XCloseDisplay(self.display);
            self.display = std::ptr::null_mut();
        }
    }

    fn window_none(&self) -> bool {
        self.window == 0
    }
}

/// Open/close no-op helpers for type checks in tests.
pub fn available() -> bool {
    true
}
