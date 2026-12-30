//! Through-wall material factory.
//!
//! Uses Unity's built-in `Hidden/Internal-Colored` shader (flat colour with
//! `_ZTest`/`_ZWrite` material properties) and puts the material in the overlay
//! render queue so player silhouettes are drawn after opaque walls.
//!
//! All functions here call Unity managed code and must run on the main thread.

use std::ffi::c_void;

use crate::api::{Api, ImageInfo, TYPE_KIND_STRING};
use crate::log::{log_line, log_once};

/// Colour for a part hidden behind geometry (RGBA, bright red).
pub const COLOR_OCCLUDED: [f32; 4] = [1.0, 0.08, 0.08, 1.0];
/// Colour for a part in line of sight (RGBA, green #00FF00).
pub const COLOR_VISIBLE: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
/// Live color override files (hex `#RRGGBB`, `rgb(r,g,b)` or `r,g,b`).
pub const PATH_OCCLUDED_COLOR: &str = "/tmp/cmchams_occluded_color";
pub const PATH_VISIBLE_COLOR: &str = "/tmp/cmchams_visible_color";

/// Parse a user color string into linear-ish RGBA floats in 0..=1.
pub fn parse_color(text: &str) -> Option<[f32; 4]> {
    let t = text.trim();
    let hex = t
        .strip_prefix('#')
        .or_else(|| t.strip_prefix("0x"))
        .or_else(|| t.strip_prefix("0X"));
    if let Some(h) = hex {
        if h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&h[0..2], 16).ok()? as f32 / 255.0;
            let g = u8::from_str_radix(&h[2..4], 16).ok()? as f32 / 255.0;
            let b = u8::from_str_radix(&h[4..6], 16).ok()? as f32 / 255.0;
            return Some([r, g, b, 1.0]);
        }
        return None;
    }
    let inner = t
        .strip_prefix("rgb(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(t);
    let parts: Vec<&str> = inner.split(',').map(|s| s.trim()).collect();
    if parts.len() != 3 {
        return None;
    }
    let mut rgb = [0f32; 3];
    for (i, p) in parts.iter().enumerate() {
        let v = p.parse::<f32>().ok()?;
        if !v.is_finite() || !(0.0..=255.0).contains(&v) {
            return None;
        }
        rgb[i] = v / 255.0;
    }
    Some([rgb[0], rgb[1], rgb[2], 1.0])
}

/// Read a color override file, falling back to `default`.
pub fn read_color_file(path: &str, default: [f32; 4]) -> [f32; 4] {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| parse_color(&s))
        .unwrap_or(default)
}
/// Overlay render queue: drawn after opaque geometry and transparents.
pub const RENDER_QUEUE_OVERLAY: i32 = 4000;
/// `UnityEngine.Rendering.CompareFunction.Always`.
pub const ZTEST_ALWAYS: i32 = 8;

const SHADER_CANDIDATES: &[&str] = &[
    "Hidden/Internal-Colored",
    "Unlit/Color",
    "Sprites/Default",
    "UI/Default",
    "Universal Render Pipeline/Unlit",
    "Universal Render Pipeline/Lit",
];

/// Resolved material/shader classes + managed method pointers.
pub struct MaterialFactory {
    api: Api,
    pub material_cls: *mut c_void,
    pub shader_cls: *mut c_void,
    ctor: *mut c_void,
    set_color: *mut c_void,
    get_color: *mut c_void,
    set_int: *mut c_void,
    set_float: *mut c_void,
    get_int: *mut c_void,
    get_float: *mut c_void,
    set_render_queue: *mut c_void,
    get_render_queue: *mut c_void,
    shader_is_supported: *mut c_void,
    /// Strong GC handles keeping the created materials alive across matches/GC.
    handles: Vec<*mut c_void>,
}

impl MaterialFactory {
    /// Resolve the UnityEngine shader/material classes and methods.
    ///
    /// # Safety
    /// Must be called with an attached IL2CPP domain.
    pub unsafe fn resolve(api: Api, images: &[ImageInfo]) -> Result<MaterialFactory, String> {
        let core = "UnityEngine.CoreModule.dll";
        let material_cls = api.find_class(images, core, "UnityEngine", "Material");
        let shader_cls = api.find_class(images, core, "UnityEngine", "Shader");
        if material_cls.is_null() || shader_cls.is_null() {
            return Err(format!(
                "class lookup failed: Material={material_cls:p} Shader={shader_cls:p}"
            ));
        }
        let ctor = api.method(material_cls, ".ctor", 1);
        // Pick the (string name, ...) overloads, not the (int nameID, ...) ones.
        let set_color =
            api.method_with_first_param_kind(material_cls, "SetColor", 2, TYPE_KIND_STRING);
        let get_color =
            api.method_with_first_param_kind(material_cls, "GetColor", 1, TYPE_KIND_STRING);
        let set_int = api.method_with_first_param_kind(material_cls, "SetInt", 2, TYPE_KIND_STRING);
        let set_float =
            api.method_with_first_param_kind(material_cls, "SetFloat", 2, TYPE_KIND_STRING);
        let get_int = api.method_with_first_param_kind(material_cls, "GetInt", 1, TYPE_KIND_STRING);
        let get_float =
            api.method_with_first_param_kind(material_cls, "GetFloat", 1, TYPE_KIND_STRING);
        let set_render_queue = api.method(material_cls, "set_renderQueue", 1);
        let get_render_queue = api.method(material_cls, "get_renderQueue", 0);
        let shader_is_supported = api.method(shader_cls, "get_isSupported", 0);
        for (label, ptr) in [
            ("Material..ctor", ctor),
            ("Material.SetColor(string,Color)", set_color),
            ("Material.SetInt(string,int)", set_int),
            ("Material.SetFloat(string,float)", set_float),
            ("Material.set_renderQueue", set_render_queue),
        ] {
            if ptr.is_null() {
                return Err(format!("method lookup failed: {label}"));
            }
        }
        Ok(MaterialFactory {
            api,
            material_cls,
            shader_cls,
            ctor,
            set_color,
            get_color,
            set_int,
            set_float,
            get_int,
            get_float,
            set_render_queue,
            get_render_queue,
            shader_is_supported,
            handles: Vec::new(),
        })
    }

    /// Create the occluded (red) and in-sight (green) materials and root them
    /// with strong IL2CPP GC handles so they stay valid across GC cycles and
    /// matches. The helper creates them once and reuses them.
    ///
    /// # Safety
    /// Main thread only.
    pub unsafe fn create_materials(
        &mut self,
        occluded: [f32; 4],
        visible: [f32; 4],
    ) -> Option<[*mut c_void; 2]> {
        // Release roots from previous match's materials before building new ones.
        for h in self.handles.drain(..) {
            if !h.is_null() {
                (self.api.gchandle_free)(h);
            }
        }
        let shader = self.find_supported_shader()?;
        let shader_handle = (self.api.gchandle_new)(shader, 0);
        if shader_handle.is_null() {
            log_line("gchandle_new failed for shader");
            return None;
        }
        self.handles.push(shader_handle);
        let mut mats = [std::ptr::null_mut(); 2];
        for (i, color) in [occluded, visible].into_iter().enumerate() {
            mats[i] = self.build_material(shader, color);
            if mats[i].is_null() {
                return None;
            }
        }
        let mut handles = [std::ptr::null_mut(); 2];
        for i in 0..2 {
            handles[i] = (self.api.gchandle_new)(mats[i], 0);
            if handles[i].is_null() {
                log_line(&format!("gchandle_new failed for material {i}"));
                return None;
            }
            self.handles.push(handles[i]);
        }
        log_line(&format!(
            "materials ready: shader={shader:p} handle={shader_handle:p} occluded(red)={:p} visible(green)={:p} handles=({:p},{:p})",
            mats[0], mats[1], handles[0], handles[1]
        ));
        Some(mats)
    }

    /// Update a live material's `_Color` property (used when the settings GUI
    /// changes CHAMS colors while the game is running).
    pub unsafe fn set_material_color(&mut self, mat: *mut c_void, color: [f32; 4]) {
        if mat.is_null() {
            return;
        }
        let name = self.api.new_managed_string("_Color");
        let mut col = color;
        let mut params = [name, col.as_mut_ptr() as *mut c_void];
        let (_, exc) = self.api.invoke(self.set_color, mat, &mut params);
        if !exc.is_null() {
            log_once(
                "setcolor-exc-live",
                "live Material.SetColor raised a managed exception",
            );
        }
    }

    unsafe fn find_supported_shader(&self) -> Option<*mut c_void> {
        let find_m = self.api.method(self.shader_cls, "Find", 1);
        if find_m.is_null() {
            log_once("no-shader-find", "Shader.Find method missing");
            return None;
        }
        for cname in SHADER_CANDIDATES {
            let s = self.api.new_managed_string(cname);
            let mut params = [s];
            let (obj, exc) = self.api.invoke(find_m, std::ptr::null_mut(), &mut params);
            if !exc.is_null() || obj.is_null() {
                log_line(&format!("Shader.Find({cname:?}) -> unavailable"));
                continue;
            }
            let mut supported = true;
            if !self.shader_is_supported.is_null() {
                let mut sp: [*mut c_void; 0] = [];
                let (boxed, sexc) = self.api.invoke(self.shader_is_supported, obj, &mut sp);
                if sexc.is_null() && !boxed.is_null() {
                    // Boxed System.Boolean: value byte at +0x10.
                    supported = *((boxed as *const u8).add(0x10)) != 0;
                }
            }
            log_line(&format!(
                "Shader.Find({cname:?}) -> {obj:p} supported={supported}"
            ));
            if supported {
                return Some(obj);
            }
        }
        log_once("no-shader", "no supported shader found");
        None
    }

    unsafe fn build_material(&self, shader: *mut c_void, color: [f32; 4]) -> *mut c_void {
        let mat = (self.api.object_new)(self.material_cls);
        if mat.is_null() {
            return mat;
        }
        let mut cparams = [shader];
        let (_, exc) = self.api.invoke(self.ctor, mat, &mut cparams);
        if !exc.is_null() {
            log_once("ctor-exc", "Material..ctor raised a managed exception");
            return std::ptr::null_mut();
        }
        // _Color
        let name = self.api.new_managed_string("_Color");
        let mut col = color;
        let mut params = [name, col.as_mut_ptr() as *mut c_void];
        let (_, exc) = self.api.invoke(self.set_color, mat, &mut params);
        if !exc.is_null() {
            log_once(
                "setcolor-exc",
                "Material.SetColor raised a managed exception",
            );
        }
        if !self.get_color.is_null() {
            let gname = self.api.new_managed_string("_Color");
            let mut gparams = [gname];
            let (got, gexc) = self.api.invoke(self.get_color, mat, &mut gparams);
            if gexc.is_null() && !got.is_null() {
                let mut rgba = [0f32; 4];
                std::ptr::copy_nonoverlapping(
                    (got as *const u8).add(0x10),
                    rgba.as_mut_ptr() as *mut u8,
                    16,
                );
                log_line(&format!(
                    "material {mat:p} GetColor(_Color)=({:.2},{:.2},{:.2},{:.2})",
                    rgba[0], rgba[1], rgba[2], rgba[3]
                ));
            }
        }
        // Render state for a flat through-wall overlay:
        //   _SrcBlend=One(1), _DstBlend=Zero(0), _Cull=Off(0), _ZBias=0,
        //   _ZTest=Always(8), _ZWrite=0, renderQueue=4000 (overlay).
        // Set both int and float variants for the float shader properties.
        for (prop, value) in [
            ("_SrcBlend", 1i32),
            ("_DstBlend", 0i32),
            ("_Cull", 0i32),
            ("_ZBias", 0i32),
            ("_ZTest", ZTEST_ALWAYS),
            ("_ZWrite", 0i32),
        ] {
            let name = self.api.new_managed_string(prop);
            let mut iv = value;
            let mut iparams = [name, &mut iv as *mut i32 as *mut c_void];
            let (_, iexc) = self.api.invoke(self.set_int, mat, &mut iparams);
            if !iexc.is_null() {
                log_once("setint-exc", "Material.SetInt raised a managed exception");
            }
            let name = self.api.new_managed_string(prop);
            let mut fv = value as f32;
            let mut fparams = [name, &mut fv as *mut f32 as *mut c_void];
            let (_, fexc) = self.api.invoke(self.set_float, mat, &mut fparams);
            if !fexc.is_null() {
                log_once(
                    "setfloat-exc",
                    "Material.SetFloat raised a managed exception",
                );
            }
        }
        // Draw after opaque walls; with ZTest Always the silhouette shows through.
        let mut queue: i32 = RENDER_QUEUE_OVERLAY;
        let mut qparams = [&mut queue as *mut i32 as *mut c_void];
        let (_, qexc) = self.api.invoke(self.set_render_queue, mat, &mut qparams);
        if !qexc.is_null() {
            log_once(
                "setqueue-exc",
                "Material.set_renderQueue raised a managed exception",
            );
        }
        self.log_render_state(mat);
        mat
    }

    /// Read back the material render state so live logs prove the shader
    /// properties and queue actually took effect.
    unsafe fn log_render_state(&self, mat: *mut c_void) {
        let mut parts = Vec::new();
        if !self.get_float.is_null() {
            for prop in ["_ZTest", "_ZWrite", "_Cull", "_SrcBlend", "_DstBlend"] {
                let name = self.api.new_managed_string(prop);
                let mut p = [name];
                let (ret, exc) = self.api.invoke(self.get_float, mat, &mut p);
                if exc.is_null() && !ret.is_null() {
                    let v = *((ret as *const u8).add(0x10) as *const f32);
                    parts.push(format!("{prop}={v}"));
                }
            }
        }
        if !self.get_int.is_null() && parts.is_empty() {
            for prop in ["_ZTest", "_ZWrite", "_Cull", "_SrcBlend", "_DstBlend"] {
                let name = self.api.new_managed_string(prop);
                let mut p = [name];
                let (ret, exc) = self.api.invoke(self.get_int, mat, &mut p);
                if exc.is_null() && !ret.is_null() {
                    let v = *((ret as *const u8).add(0x10) as *const i32);
                    parts.push(format!("{prop}={v}"));
                }
            }
        }
        if !self.get_render_queue.is_null() {
            let mut p: [*mut c_void; 0] = [];
            let (ret, exc) = self.api.invoke(self.get_render_queue, mat, &mut p);
            if exc.is_null() && !ret.is_null() {
                let q = *((ret as *const u8).add(0x10) as *const i32);
                parts.push(format!("queue={q}"));
            }
        }
        if !parts.is_empty() {
            log_line(&format!("material {mat:p} state: {}", parts.join(" ")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_rgb_and_rgb_function_colors() {
        let c = parse_color("#FF8000").unwrap();
        assert!(
            (c[0] - 1.0).abs() < 1e-3 && (c[1] - 128.0 / 255.0).abs() < 1e-3 && c[2].abs() < 1e-3
        );
        let c = parse_color("rgb(0, 255, 128)").unwrap();
        assert!(
            c[0].abs() < 1e-3 && (c[1] - 1.0).abs() < 1e-3 && (c[2] - 128.0 / 255.0).abs() < 1e-3
        );
        let c = parse_color("255, 0, 0").unwrap();
        assert!((c[0] - 1.0).abs() < 1e-3 && c[1].abs() < 1e-3 && c[2].abs() < 1e-3);
        assert!(parse_color("#12").is_none());
        assert!(parse_color("nope").is_none());
    }
}
