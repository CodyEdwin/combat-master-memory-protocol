//! External ESP overlay using X11 window + XShape (click-through, no input grab)
//! with a 32-bit ARGB visual and XRender drawing so the game shows through.
//! Pure Rust FFI; no external crates. This module is fully opt-in.

#![allow(
    non_camel_case_types,
    non_upper_case_globals,
    clippy::missing_safety_doc
)]

pub mod font;
pub mod projection;

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CString};

pub type Display = c_void;
pub type Window = c_ulong;
pub type Drawable = c_ulong;
pub type Visual = c_void;
pub type GC = *mut c_void;
pub type Picture = c_ulong;

#[repr(C)]
pub struct XRectangle {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
}

#[repr(C)]
pub struct XRenderColor {
    pub red: u16,
    pub green: u16,
    pub blue: u16,
    pub alpha: u16,
}

#[repr(C)]
pub struct XVisualInfo {
    pub visual: *mut Visual,
    pub visualid: c_ulong,
    pub screen: c_int,
    pub depth: c_int,
    pub class: c_int,
    pub red_mask: c_ulong,
    pub green_mask: c_ulong,
    pub blue_mask: c_ulong,
    pub colormap_size: c_int,
    pub bits_per_rgb: c_int,
}

type Bool = c_int;
#[allow(non_camel_case_types)]
type c_long = i64;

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

#[link(name = "X11")]
extern "C" {
    pub fn XOpenDisplay(name: *const c_char) -> *mut Display;
    pub fn XCloseDisplay(dpy: *mut Display) -> c_int;
    pub fn XDefaultScreen(dpy: *mut Display) -> c_int;
    pub fn XRootWindow(dpy: *mut Display, screen: c_int) -> Window;
    pub fn XDisplayWidth(dpy: *mut Display, screen: c_int) -> c_int;
    pub fn XDisplayHeight(dpy: *mut Display, screen: c_int) -> c_int;
    pub fn XDefaultVisual(dpy: *mut Display, screen: c_int) -> *mut Visual;
    pub fn XDefaultDepth(dpy: *mut Display, screen: c_int) -> c_int;
    pub fn XCreateColormap(
        dpy: *mut Display,
        w: Window,
        visual: *mut Visual,
        alloc: c_int,
    ) -> c_ulong;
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
    pub fn XDestroyWindow(dpy: *mut Display, w: Window) -> c_int;
    pub fn XFlush(dpy: *mut Display) -> c_int;
    pub fn XSync(dpy: *mut Display, discard: Bool) -> c_int;
    pub fn XDefineCursor(dpy: *mut Display, w: Window, cursor: c_ulong) -> c_int;
    pub fn XGetVisualInfo(
        dpy: *mut Display,
        vinfo_mask: c_long,
        vinfo_template: *mut XVisualInfo,
        nitems_return: *mut c_int,
    ) -> *mut XVisualInfo;
    pub fn XFree(data: *mut c_void) -> c_int;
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

#[link(name = "Xrender")]
extern "C" {
    pub fn XRenderFindVisualFormat(dpy: *mut Display, visual: *mut Visual) -> *mut c_void;
    pub fn XRenderCreatePicture(
        dpy: *mut Display,
        drawable: Drawable,
        format: *mut c_void,
        valuemask: c_ulong,
        attributes: *mut c_void,
    ) -> Picture;
    pub fn XRenderFreePicture(dpy: *mut Display, picture: Picture);
    pub fn XRenderFillRectangle(
        dpy: *mut Display,
        op: c_int,
        dst: Picture,
        color: *mut XRenderColor,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
    );
    pub fn XRenderComposite(
        dpy: *mut Display,
        op: c_int,
        src: Picture,
        mask: Picture,
        dst: Picture,
        src_x: c_int,
        src_y: c_int,
        mask_x: c_int,
        mask_y: c_int,
        dst_x: c_int,
        dst_y: c_int,
        width: c_uint,
        height: c_uint,
    );
}

const CWBackPixel: c_ulong = 1 << 1;
const CWBorderPixel: c_ulong = 1 << 3;
const CWOverrideRedirect: c_ulong = 1 << 9;
const CWColormap: c_ulong = 1 << 13;
const CWEventMask: c_ulong = 1 << 11;
const InputOutput: c_uint = 1;
const ShapeInput: c_int = 2;
const ShapeSet: c_int = 0;
const PictOpSrc: c_int = 1;
const PictOpOver: c_int = 3;
const VisualDepthMask: c_long = 1 << 2; // VisualDepthMask
const PictStandardARGB32: c_int = 0;
const ZPixmap: c_int = 2;
const PropModeReplace: c_int = 0;
const XA_CARDINAL: c_ulong = 6;

#[link(name = "X11")]
extern "C" {
    fn XChangeProperty(
        dpy: *mut Display,
        w: Window,
        property: c_ulong,
        type_: c_ulong,
        format: c_int,
        mode: c_int,
        data: *const u8,
        nelements: c_int,
    ) -> c_int;
    fn XInternAtom(dpy: *mut Display, atom_name: *const c_char, only_if_exists: Bool) -> c_ulong;
    fn XGetWindowAttributes(dpy: *mut Display, w: Window, attrs: *mut XWindowAttributes) -> c_int;
    fn XCreatePixmap(
        dpy: *mut Display,
        d: Drawable,
        width: c_uint,
        height: c_uint,
        depth: c_uint,
    ) -> c_ulong;
    fn XFreePixmap(dpy: *mut Display, pixmap: c_ulong) -> c_int;
}

#[repr(C)]
struct XWindowAttributes {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    border_width: c_int,
    depth: c_int,
    visual: *mut Visual,
    root: Window,
    class: c_int,
    bit_gravity: c_int,
    win_gravity: c_int,
    backing_store: c_int,
    backing_planes: c_ulong,
    backing_pixel: c_ulong,
    save_under: Bool,
    colormap: c_ulong,
    map_installed: Bool,
    map_state: c_int,
    all_event_masks: c_long,
    your_event_mask: c_long,
    do_not_propagate_mask: c_long,
    override_redirect: Bool,
    screen: *mut c_void,
}

#[repr(C)]
pub struct Overlay {
    pub display: *mut Display,
    pub window: Window,
    pub picture: Picture,
    pub width: i32,
    pub height: i32,
    pub screen: i32,
    pub root: Window,
    // True when using a 32-bit ARGB visual with XRender alpha compositing.
    pub argb: bool,
    // XRender format of the ARGB visual (used for offscreen menu surfaces).
    format: *mut c_void,
    // Fallback: when argb is false, use a shaped bounding region or fixed viewport.
    pub clear_black: bool,
    // Rectangles drawn in the previous frame; cleared selectively next frame
    // (full-screen XRender fills are very slow on software Xorg).
    last_rects: Vec<(i32, i32, i32, i32)>,
    full_clear_pending: bool,
}

// Raw X pointers; Overlay is only used from its owning thread.
unsafe impl Send for Overlay {}


/// Cached offscreen ARGB surface (e.g. the in-game menu panel).
pub struct Surface {
    pub pixmap: c_ulong,
    pub picture: Picture,
    pub width: i32,
    pub height: i32,
}

impl Surface {
    /// Clear the whole surface to transparent.
    pub unsafe fn clear(&self, dpy: *mut Display) {
        if self.picture == 0 {
            return;
        }
        let mut transparent = XRenderColor {
            red: 0,
            green: 0,
            blue: 0,
            alpha: 0,
        };
        XRenderFillRectangle(
            dpy,
            PictOpSrc,
            self.picture,
            &mut transparent,
            0,
            0,
            self.width as c_uint,
            self.height as c_uint,
        );
    }

    /// Fill a rectangle on the surface with RGB + alpha (0..=1).
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn fill_alpha(
        &self,
        dpy: *mut Display,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        rgb: u32,
        alpha: f32,
    ) {
        if self.picture == 0 || w <= 0 || h <= 0 {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let r = ((rgb >> 16) & 0xFF) as f32 / 255.0;
        let g = ((rgb >> 8) & 0xFF) as f32 / 255.0;
        let b = (rgb & 0xFF) as f32 / 255.0;
        let mut color = XRenderColor {
            red: (r * a * 65535.0).round() as u16,
            green: (g * a * 65535.0).round() as u16,
            blue: (b * a * 65535.0).round() as u16,
            alpha: (a * 65535.0).round() as u16,
        };
        XRenderFillRectangle(
            dpy,
            PictOpOver,
            self.picture,
            &mut color,
            x,
            y,
            w as c_uint,
            h as c_uint,
        );
    }

    /// Draw scaled bitmap text on the surface using the built-in 5x7 font.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn text(
        &self,
        dpy: *mut Display,
        x: i32,
        y: i32,
        scale: i32,
        text: &str,
        rgb: u32,
        alpha: f32,
    ) {
        let s = scale.max(1);
        let mut cx = x;
        for ch in text.chars() {
            let rows = font::glyph(ch);
            for (row, bits) in rows.iter().enumerate() {
                // Merge horizontal runs per row into one XRender request.
                let mut col = 0i32;
                while col < 5 {
                    if bits & (1 << (4 - col)) == 0 {
                        col += 1;
                        continue;
                    }
                    let start = col;
                    while col < 5 && (bits & (1 << (4 - col))) != 0 {
                        col += 1;
                    }
                    let run = col - start;
                    self.fill_alpha(
                        dpy,
                        cx + start * s,
                        y + row as i32 * s,
                        run * s,
                        s,
                        rgb,
                        alpha,
                    );
                }
            }
            cx += 6 * s;
        }
    }
}

impl Overlay {
    /// Open the given X display (e.g. `:0`) and create a full-screen transparent
    /// overlay window that ignores input (empty XShape input region).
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

        // Find a 32-bit depth visual on this screen.
        let mut template = XVisualInfo {
            visual: std::ptr::null_mut(),
            visualid: 0,
            screen,
            depth: 32,
            class: 0,
            red_mask: 0,
            green_mask: 0,
            blue_mask: 0,
            colormap_size: 0,
            bits_per_rgb: 0,
        };
        let mut count = 0;
        let info = XGetVisualInfo(dpy, VisualDepthMask, &mut template, &mut count);
        let mut visual: *mut Visual = std::ptr::null_mut();
        if !info.is_null() && count > 0 {
            // Pick the first 32-bit TrueColor/DirectColor visual.
            for i in 0..count as usize {
                let v = &*info.add(i);
                if v.depth == 32 {
                    visual = v.visual;
                    break;
                }
            }
            XFree(info as *mut c_void);
        }

        let colormap;
        if visual.is_null() {
            // Fallback to default visual (opaque). Prefer not to use.
            let def_vis = XDefaultVisual(dpy, screen);
            let depth = XDefaultDepth(dpy, screen);
            colormap = 0;
            Self::create_opaque_fallback(dpy, root, screen, width, height, def_vis, depth, colormap)
        } else {
            colormap = XCreateColormap(dpy, root, visual, 0);
            let mut attrs = XSetWindowAttributes {
                background_pixmap: 0, // None => no background fill, transparent ARGB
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
                colormap,
                cursor: 0,
            };
            let mask = CWBorderPixel | CWOverrideRedirect | CWColormap;
            let win = XCreateWindow(
                dpy,
                root,
                0,
                0,
                width as c_uint,
                height as c_uint,
                0,
                32,
                InputOutput,
                visual,
                mask,
                &mut attrs,
            );
            if win == 0 {
                XCloseDisplay(dpy);
                return Err("XCreateWindow(ARGB) failed".into());
            }
            // Click-through input shape.
            let mut empty = XRectangle {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            };
            XShapeCombineRectangles(dpy, win, ShapeInput, 0, 0, &mut empty, 0, ShapeSet, 0);
            // Try to hint compositor that this window is ARGB.
            if let Ok(name) = CString::new("_NET_WM_WINDOW_OPACITY") {
                let atom = XInternAtom(dpy, name.as_ptr(), 0);
                if atom != 0 {
                    let opacity: u32 = 0xFFFF_FFFF;
                    XChangeProperty(
                        dpy,
                        win,
                        atom,
                        XA_CARDINAL,
                        32,
                        PropModeReplace,
                        &opacity as *const u32 as *const u8,
                        1,
                    );
                }
            }
            let fmt = XRenderFindVisualFormat(dpy, visual);
            if fmt.is_null() {
                XDestroyWindow(dpy, win);
                XCloseDisplay(dpy);
                return Err("XRenderFindVisualFormat(ARGB visual) failed".into());
            }
            let picture = XRenderCreatePicture(dpy, win as Drawable, fmt, 0, std::ptr::null_mut());
            if picture == 0 {
                XDestroyWindow(dpy, win);
                XCloseDisplay(dpy);
                return Err("XRenderCreatePicture failed".into());
            }
            XMapRaised(dpy, win);
            XFlush(dpy);
            Ok(Overlay {
                display: dpy,
                window: win,
                picture,
                width,
                height,
                screen,
                root,
                argb: true,
                format: fmt,
                clear_black: false,
                last_rects: Vec::new(),
                full_clear_pending: true,
            })
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn create_opaque_fallback(
        dpy: *mut Display,
        root: Window,
        screen: i32,
        width: i32,
        height: i32,
        def_vis: *mut Visual,
        depth: c_int,
        colormap: c_ulong,
    ) -> Result<Self, String> {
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
            colormap,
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
            InputOutput,
            def_vis,
            mask,
            &mut attrs,
        );
        if win == 0 {
            XCloseDisplay(dpy);
            return Err("XCreateWindow failed (no ARGB visual)".into());
        }
        let mut empty = XRectangle {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        XShapeCombineRectangles(dpy, win, ShapeInput, 0, 0, &mut empty, 0, ShapeSet, 0);
        XMapRaised(dpy, win);
        XFlush(dpy);
        Ok(Overlay {
            display: dpy,
            window: win,
            picture: 0,
            width,
            height,
            screen,
            root,
            argb: false,
            format: std::ptr::null_mut(),
            clear_black: true,
            last_rects: Vec::new(),
            full_clear_pending: false,
        })
    }

    /// Clear the overlay to fully transparent.
    pub unsafe fn clear(&mut self) {
        if self.argb {
            let mut transparent = XRenderColor {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 0,
            };
            if self.full_clear_pending {
                self.full_clear_pending = false;
                XRenderFillRectangle(
                    self.display,
                    PictOpSrc,
                    self.picture,
                    &mut transparent,
                    0,
                    0,
                    self.width as c_uint,
                    self.height as c_uint,
                );
            } else {
                for (x, y, w, h) in self.last_rects.drain(..) {
                    if w <= 0 || h <= 0 {
                        continue;
                    }
                    XRenderFillRectangle(
                        self.display,
                        PictOpSrc,
                        self.picture,
                        &mut transparent,
                        x,
                        y,
                        w as c_uint,
                        h as c_uint,
                    );
                }
            }
        } else {
            let mut black = XRenderColor {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 0xFFFF,
            };
            // In fallback we have no Picture: just leave; cmaim shouldn't use fallback.
            let _ = &mut black;
        }
    }

    fn argb_color(rgb: u32) -> XRenderColor {
        let r = ((rgb >> 16) & 0xFF) as u16;
        let g = ((rgb >> 8) & 0xFF) as u16;
        let b = (rgb & 0xFF) as u16;
        // XRender expects premultiplied 16-bit channels, alpha = 1.0.
        XRenderColor {
            red: r * 257,
            green: g * 257,
            blue: b * 257,
            alpha: 0xFFFF,
        }
    }

    /// Draw a filled rectangle with RGB color and opacity `alpha` (0..=1).
    pub unsafe fn draw_rect_alpha(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32, alpha: f32) {
        if !self.argb || w <= 0 || h <= 0 {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let r = ((rgb >> 16) & 0xFF) as f32 / 255.0;
        let g = ((rgb >> 8) & 0xFF) as f32 / 255.0;
        let b = (rgb & 0xFF) as f32 / 255.0;
        // Premultiplied 16-bit XRender color.
        let mut color = XRenderColor {
            red: (r * a * 65535.0).round() as u16,
            green: (g * a * 65535.0).round() as u16,
            blue: (b * a * 65535.0).round() as u16,
            alpha: (a * 65535.0).round() as u16,
        };
        XRenderFillRectangle(
            self.display,
            PictOpOver,
            self.picture,
            &mut color,
            x,
            y,
            w as c_uint,
            h as c_uint,
        );
        self.last_rects.push((x, y, w, h));
    }

    /// Draw a filled rectangle with an opaque RGB color.
    pub unsafe fn draw_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32, filled: bool) {
        if !self.argb || w <= 0 || h <= 0 {
            return;
        }
        let mut color = Self::argb_color(rgb);
        if filled {
            XRenderFillRectangle(
                self.display,
                PictOpOver,
                self.picture,
                &mut color,
                x,
                y,
                w as c_uint,
                h as c_uint,
            );
            self.last_rects.push((x, y, w, h));
        } else {
            let t = 1i32;
            for (rx, ry, rw, rh) in [
                (x, y, w, t),
                (x, y + h - t, w, t),
                (x, y, t, h),
                (x + w - t, y, t, h),
            ] {
                XRenderFillRectangle(
                    self.display,
                    PictOpOver,
                    self.picture,
                    &mut color,
                    rx,
                    ry,
                    rw as c_uint,
                    rh as c_uint,
                );
                self.last_rects.push((rx, ry, rw, rh));
            }
        }
    }

    /// Draw a dashed opaque line. Tracers can span the whole screen; one
    /// XRender request per pixel is far too expensive (thousands of requests
    /// per frame, dropping the loop to ~9 fps), so sample at most ~96 points
    /// along the line as 2x2 dots.
    pub unsafe fn draw_line(&mut self, x1: i32, y1: i32, x2: i32, y2: i32, rgb: u32) {
        if !self.argb {
            return;
        }
        let mut color = Self::argb_color(rgb);
        let dx = x2 - x1;
        let dy = y2 - y1;
        let steps = dx.abs().max(dy.abs());
        if steps <= 2 {
            XRenderFillRectangle(
                self.display,
                PictOpOver,
                self.picture,
                &mut color,
                x1,
                y1,
                2,
                2,
            );
            self.last_rects.push((x1, y1, 2, 2));
            return;
        }
        let stride = (steps / 96).max(1);
        let mut i = 0;
        while i <= steps {
            let t = i as f32 / steps as f32;
            let x = x1 + (dx as f32 * t).round() as i32;
            let y = y1 + (dy as f32 * t).round() as i32;
            XRenderFillRectangle(
                self.display,
                PictOpOver,
                self.picture,
                &mut color,
                x,
                y,
                2,
                2,
            );
            self.last_rects.push((x, y, 2, 2));
            i += stride;
        }
    }

    /// Create an offscreen 32-bit ARGB surface for cached menu drawing.
    pub unsafe fn create_surface(&self, width: i32, height: i32) -> Option<Surface> {
        if !self.argb || self.format.is_null() || width <= 0 || height <= 0 {
            return None;
        }
        let pixmap = XCreatePixmap(
            self.display,
            self.window as Drawable,
            width as c_uint,
            height as c_uint,
            32,
        );
        if pixmap == 0 {
            return None;
        }
        let picture = XRenderCreatePicture(
            self.display,
            pixmap as Drawable,
            self.format,
            0,
            std::ptr::null_mut(),
        );
        if picture == 0 {
            XFreePixmap(self.display, pixmap);
            return None;
        }
        Some(Surface {
            pixmap,
            picture,
            width,
            height,
        })
    }

    pub unsafe fn destroy_surface(&self, surface: Surface) {
        if surface.picture != 0 {
            XRenderFreePicture(self.display, surface.picture);
        }
        if surface.pixmap != 0 {
            XFreePixmap(self.display, surface.pixmap);
        }
    }

    /// Composite a cached offscreen surface onto the overlay (one XRender call).
    pub unsafe fn composite_surface(&mut self, surface: &Surface, x: i32, y: i32) {
        if !self.argb || surface.picture == 0 {
            return;
        }
        XRenderComposite(
            self.display,
            PictOpOver,
            surface.picture,
            0,
            self.picture,
            0,
            0,
            0,
            0,
            x,
            y,
            surface.width as c_uint,
            surface.height as c_uint,
        );
        self.last_rects
            .push((x, y, surface.width, surface.height));
    }

    pub unsafe fn flush(&mut self) {
        XFlush(self.display);
    }

    pub unsafe fn close(&mut self) {
        if self.picture != 0 && !self.display.is_null() {
            XRenderFreePicture(self.display, self.picture);
            self.picture = 0;
        }
        if self.window != 0 && !self.display.is_null() {
            XDestroyWindow(self.display, self.window);
            self.window = 0;
        }
        if !self.display.is_null() {
            XCloseDisplay(self.display);
            self.display = std::ptr::null_mut();
        }
    }
}

/// Always true: this crate provides an X11 overlay.
pub fn available() -> bool {
    true
}

// Keep some unused FFI declarations from warning (they are useful for future extensions).
#[allow(dead_code)]
fn _keep_types() {
    let _ = (
        ZPixmap,
        XA_CARDINAL,
        PictStandardARGB32,
        CWEventMask,
        InputOutput,
        PictOpSrc,
    );
    let _ = XGetWindowAttributes;
}
