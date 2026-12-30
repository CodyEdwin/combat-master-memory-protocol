//! IL2CPP C API access for Combat Master (Unity 6000.3.29f1, Linux x64).
//!
//! UnityPlayer binds the IL2CPP API into a function-pointer table in its BSS
//! (`UnityPlayer+0x286a890`). The table slot order is build-specific, so every
//! slot used here is checked against its GameAssembly wrapper RVA before any
//! call is made. See docs/CHAMS.md for how the slot map was recovered.

use std::ffi::{c_char, c_int, c_void, CStr, CString};

// GameAssembly wrapper RVAs for the build these offsets were recovered from.
const GA_INIT_RVA: usize = 0x35defd0;
const GA_INIT_UTF16_RVA: usize = 0x35df000;
const GA_CLASS_FROM_NAME_RVA: usize = 0x35df290;
const GA_CLASS_GET_FIELD_FROM_NAME_RVA: usize = 0x35df310;
const GA_CLASS_GET_METHOD_FROM_NAME_RVA: usize = 0x35df330;
const GA_CLASS_GET_NAME_RVA: usize = 0x35df340;
const GA_CLASS_GET_PARENT_RVA: usize = 0x35df360;
const GA_CLASS_GET_TYPE_RVA: usize = 0x35df430;
const GA_GCHANDLE_NEW_RVA: usize = 0x35dfc70;
const GA_GCHANDLE_FREE_RVA: usize = 0x35dfd40;
const GA_DOMAIN_GET_RVA: usize = 0x35df770;
const GA_DOMAIN_GET_ASSEMBLIES_RVA: usize = 0x35df790;
const GA_OBJECT_NEW_RVA: usize = 0x35dfff0;
const GA_RUNTIME_INVOKE_RVA: usize = 0x35e00b0;
const GA_STRING_NEW_RVA: usize = 0x35e0120;
const GA_THREAD_ATTACH_RVA: usize = 0x35e0190;
const GA_TYPE_GET_OBJECT_RVA: usize = 0x35e0270;

/// UnityPlayer.so BSS offset of the IL2CPP API function pointer table.
pub const UP_API_TABLE_OFF: usize = 0x286a890;

// Table slots (recovered from UnityPlayer's binding function at +0x16638d0).
const IDX_INIT: usize = 0;
const IDX_CLASS_FROM_NAME: usize = 36;
const IDX_CLASS_GET_FIELD_FROM_NAME: usize = 45;
const IDX_CLASS_GET_METHOD_FROM_NAME: usize = 47;
const IDX_CLASS_GET_NAME: usize = 48;
const IDX_CLASS_GET_PARENT: usize = 51;
const IDX_CLASS_GET_TYPE: usize = 63;
const IDX_DOMAIN_GET: usize = 75;
const IDX_DOMAIN_GET_ASSEMBLIES: usize = 77;
const IDX_GCHANDLE_NEW: usize = 120;
const IDX_GCHANDLE_FREE: usize = 123;
const IDX_OBJECT_NEW: usize = 158;
const IDX_RUNTIME_INVOKE: usize = 168;
const IDX_STRING_NEW: usize = 176;
const IDX_THREAD_ATTACH: usize = 183;
const IDX_TYPE_GET_OBJECT: usize = 195;

/// Checked (table slot, expected GameAssembly RVA) pairs.
pub const API_CHECKS: &[(usize, usize)] = &[
    (IDX_INIT, GA_INIT_RVA),
    (1, GA_INIT_UTF16_RVA),
    (IDX_CLASS_FROM_NAME, GA_CLASS_FROM_NAME_RVA),
    (
        IDX_CLASS_GET_FIELD_FROM_NAME,
        GA_CLASS_GET_FIELD_FROM_NAME_RVA,
    ),
    (
        IDX_CLASS_GET_METHOD_FROM_NAME,
        GA_CLASS_GET_METHOD_FROM_NAME_RVA,
    ),
    (IDX_CLASS_GET_NAME, GA_CLASS_GET_NAME_RVA),
    (IDX_CLASS_GET_PARENT, GA_CLASS_GET_PARENT_RVA),
    (IDX_CLASS_GET_TYPE, GA_CLASS_GET_TYPE_RVA),
    (IDX_DOMAIN_GET, GA_DOMAIN_GET_RVA),
    (IDX_DOMAIN_GET_ASSEMBLIES, GA_DOMAIN_GET_ASSEMBLIES_RVA),
    (IDX_GCHANDLE_NEW, GA_GCHANDLE_NEW_RVA),
    (IDX_GCHANDLE_FREE, GA_GCHANDLE_FREE_RVA),
    (IDX_OBJECT_NEW, GA_OBJECT_NEW_RVA),
    (IDX_RUNTIME_INVOKE, GA_RUNTIME_INVOKE_RVA),
    (IDX_STRING_NEW, GA_STRING_NEW_RVA),
    (IDX_THREAD_ATTACH, GA_THREAD_ATTACH_RVA),
    (IDX_TYPE_GET_OBJECT, GA_TYPE_GET_OBJECT_RVA),
];

// Il2CppClass layout offsets verified in docs/FINDINGS.md.
pub const OFF_CLASS_METHODS: usize = 0x48;
pub const OFF_CLASS_PARENT: usize = 0x50;
pub const OFF_CLASS_NAME: usize = 0x58;
pub const OFF_CLASS_STATIC_FIELDS: usize = 0xb8;
pub const OFF_CLASS_METHOD_COUNT: usize = 0x120;

// MethodInfo / object layouts.
pub const MI_NAME: usize = 0x18;
pub const MI_METHOD_PTR: usize = 0x00;
pub const MI_VIRTUAL_PTR: usize = 0x08;
pub const MI_PARAMS: usize = 0x30;
pub const MI_PARAM_COUNT: usize = 0x52;
/// IL2CPP_TYPE_STRING in Il2CppType.type (byte at offset 0x0a).
pub const TYPE_KIND_STRING: u8 = 0x0e;
/// IL2CPP_TYPE_I4 (System.Int32) in Il2CppType.type.
pub const TYPE_KIND_I4: u8 = 0x08;
const OFF_STRING_LENGTH: usize = 0x10;
const OFF_STRING_CHARS: usize = 0x14;

type FnNoArg = unsafe extern "C" fn() -> *mut c_void;
type FnDomainGetAssemblies = unsafe extern "C" fn(*mut c_void, *mut usize) -> *const *mut c_void;
type FnOneArg = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FnStringNew = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type FnClassFromName =
    unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> *mut c_void;
type FnClassGetByName = unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> *mut c_void;
/// `Il2CppGCHandle` is a pointer-sized tagged handle (low bit marks weak refs).
/// The `pinned` flag is passed as an integer so the upper register bits are zero.
type FnGcHandleNew = unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void;
type FnGcHandleFree = unsafe extern "C" fn(*mut c_void);
type FnRuntimeInvoke = unsafe extern "C" fn(
    *mut c_void,
    *mut c_void,
    *mut *mut c_void,
    *mut *mut c_void,
) -> *mut c_void;

/// One loaded managed image: `(image, image_name)`.
#[derive(Clone)]
pub struct ImageInfo {
    pub image: *mut c_void,
    pub name: String,
}

#[derive(Clone, Copy)]
pub struct Api {
    pub domain_get: FnNoArg,
    pub domain_get_assemblies: FnDomainGetAssemblies,
    pub class_from_name: FnClassFromName,
    pub class_get_method_from_name: FnClassGetByName,
    pub class_get_type: FnOneArg,
    pub type_get_object: FnOneArg,
    pub gchandle_new: FnGcHandleNew,
    pub gchandle_free: FnGcHandleFree,
    pub object_new: FnOneArg,
    pub string_new: FnStringNew,
    pub runtime_invoke: FnRuntimeInvoke,
    pub thread_attach: FnOneArg,
}

/// Reinterpret a validated table slot as a function pointer of the expected type.
///
/// # Safety
/// `v` must be a valid code address with the ABI of `F`.
unsafe fn slot_fn<F: Copy>(v: usize) -> F {
    std::mem::transmute_copy(&v)
}

/// Verify that a table matches the expected GameAssembly wrapper addresses.
/// `read_slot` returns the pointer stored at a table slot.
pub fn verify_table(ga_base: usize, read_slot: impl Fn(usize) -> usize) -> Result<(), String> {
    for &(idx, rva) in API_CHECKS {
        let got = read_slot(idx);
        let want = ga_base + rva;
        if got != want {
            return Err(format!(
                "api table check failed at slot {idx}: got {got:#x}, expected {want:#x}"
            ));
        }
    }
    Ok(())
}

impl Api {
    /// Build the API table view if (and only if) every checked slot matches this build.
    pub unsafe fn from_table(unity_base: usize, ga_base: usize) -> Result<Api, String> {
        let slot =
            |idx: usize| -> usize { *((unity_base + UP_API_TABLE_OFF + idx * 8) as *const usize) };
        verify_table(ga_base, slot)?;
        Ok(Api {
            domain_get: slot_fn(slot(IDX_DOMAIN_GET)),
            domain_get_assemblies: slot_fn(slot(IDX_DOMAIN_GET_ASSEMBLIES)),
            class_from_name: slot_fn(slot(IDX_CLASS_FROM_NAME)),
            class_get_method_from_name: slot_fn(slot(IDX_CLASS_GET_METHOD_FROM_NAME)),
            class_get_type: slot_fn(slot(IDX_CLASS_GET_TYPE)),
            type_get_object: slot_fn(slot(IDX_TYPE_GET_OBJECT)),
            gchandle_new: slot_fn(slot(IDX_GCHANDLE_NEW)),
            gchandle_free: slot_fn(slot(IDX_GCHANDLE_FREE)),
            object_new: slot_fn(slot(IDX_OBJECT_NEW)),
            string_new: slot_fn(slot(IDX_STRING_NEW)),
            runtime_invoke: slot_fn(slot(IDX_RUNTIME_INVOKE)),
            thread_attach: slot_fn(slot(IDX_THREAD_ATTACH)),
        })
    }

    /// Attach the calling native thread to the IL2CPP runtime.
    pub unsafe fn attach_thread(&self, domain: *mut c_void) {
        (self.thread_attach)(domain);
    }

    /// Enumerate loaded managed assemblies/images.
    pub unsafe fn images(&self, domain: *mut c_void) -> Vec<ImageInfo> {
        let mut count = 0usize;
        let asms = (self.domain_get_assemblies)(domain, &mut count);
        let mut out = Vec::new();
        if asms.is_null() || count == 0 || count > 100_000 {
            return out;
        }
        for i in 0..count {
            let assembly = *asms.add(i);
            if assembly.is_null() {
                continue;
            }
            // Il2CppAssembly::image is the first field; Il2CppImage::name is the first field.
            let image = *(assembly as *const *mut c_void);
            if image.is_null() {
                continue;
            }
            let name_ptr = *(image as *const *const c_char);
            if name_ptr.is_null() {
                continue;
            }
            let name = CStr::from_ptr(name_ptr).to_string_lossy().to_string();
            out.push(ImageInfo { image, name });
        }
        out
    }

    pub unsafe fn find_class(
        &self,
        images: &[ImageInfo],
        image_name: &str,
        ns: &str,
        name: &str,
    ) -> *mut c_void {
        let Ok(cns) = CString::new(ns) else {
            return std::ptr::null_mut();
        };
        let Ok(cname) = CString::new(name) else {
            return std::ptr::null_mut();
        };
        for img in images.iter().filter(|i| i.name == image_name) {
            let k = (self.class_from_name)(img.image, cns.as_ptr(), cname.as_ptr());
            if !k.is_null() {
                return k;
            }
        }
        std::ptr::null_mut()
    }

    /// Search every loaded image for a class (for types in optional Unity modules).
    pub unsafe fn find_class_any(&self, images: &[ImageInfo], ns: &str, name: &str) -> *mut c_void {
        let Ok(cns) = CString::new(ns) else {
            return std::ptr::null_mut();
        };
        let Ok(cname) = CString::new(name) else {
            return std::ptr::null_mut();
        };
        for img in images {
            let k = (self.class_from_name)(img.image, cns.as_ptr(), cname.as_ptr());
            if !k.is_null() {
                return k;
            }
        }
        std::ptr::null_mut()
    }

    pub unsafe fn method(&self, klass: *mut c_void, name: &str, argc: c_int) -> *mut c_void {
        if klass.is_null() {
            return std::ptr::null_mut();
        }
        match CString::new(name) {
            Ok(cname) => (self.class_get_method_from_name)(klass, cname.as_ptr(), argc),
            Err(_) => std::ptr::null_mut(),
        }
    }

    /// Find an overload by name, parameter count and the IL2CPP type kind of
    /// its first parameter (`TYPE_KIND_STRING` = 0x0e). Walks the parent chain.
    /// Needed because `il2cpp_class_get_method_from_name` returns the first
    /// overload with the right name/arity, which can be the `int nameID`
    /// variant instead of the `string name` variant.
    pub unsafe fn method_with_first_param_kind(
        &self,
        klass: *mut c_void,
        name: &str,
        argc: c_int,
        kind: u8,
    ) -> *mut c_void {
        self.method_with_param_kind(klass, name, argc, 0, kind)
    }

    /// Find an overload by name, parameter count and the IL2CPP type kind of
    /// the parameter at `param_index` (0-based).
    pub unsafe fn method_with_param_kind(
        &self,
        klass: *mut c_void,
        name: &str,
        argc: c_int,
        param_index: usize,
        kind: u8,
    ) -> *mut c_void {
        if param_index >= argc.max(0) as usize {
            return std::ptr::null_mut();
        }
        let mut cur = klass;
        let mut depth = 0;
        while !cur.is_null() && depth < 32 {
            let methods = *((cur as *const u8).add(OFF_CLASS_METHODS) as *const *const usize);
            let mcount = *((cur as *const u8).add(OFF_CLASS_METHOD_COUNT) as *const u16);
            if !methods.is_null() {
                for i in 0..mcount as usize {
                    let m = *methods.add(i);
                    if m == 0 {
                        continue;
                    }
                    let name_ptr = *((m + MI_NAME) as *const *const c_char);
                    if name_ptr.is_null() {
                        continue;
                    }
                    if CStr::from_ptr(name_ptr).to_str().ok() != Some(name) {
                        continue;
                    }
                    let pc = *((m + MI_PARAM_COUNT) as *const u8) as i32;
                    if pc != argc {
                        continue;
                    }
                    let params = *((m + MI_PARAMS) as *const *const usize);
                    if params.is_null() {
                        continue;
                    }
                    let ty = *params.add(param_index);
                    if ty == 0 {
                        continue;
                    }
                    let actual = *((ty as *const u8).add(0x0a));
                    if actual == kind {
                        return m as *mut c_void;
                    }
                }
            }
            cur = *((cur as *const u8).add(OFF_CLASS_PARENT) as *const *mut c_void);
            depth += 1;
        }
        std::ptr::null_mut()
    }

    /// Invoke a managed `MethodInfo*` with raw argument slots.
    pub unsafe fn invoke(
        &self,
        method: *mut c_void,
        obj: *mut c_void,
        params: &mut [*mut c_void],
    ) -> (*mut c_void, *mut c_void) {
        let mut exc: *mut c_void = std::ptr::null_mut();
        let ret = (self.runtime_invoke)(method, obj, params.as_mut_ptr(), &mut exc);
        (ret, exc)
    }

    pub unsafe fn new_managed_string(&self, s: &str) -> *mut c_void {
        match CString::new(s) {
            Ok(c) => (self.string_new)(c.as_ptr()),
            Err(_) => std::ptr::null_mut(),
        }
    }
}

/// Decode an `Il2CppString` (length at 0x10, UTF-16 chars at 0x14).
pub fn read_managed_string(obj: *mut c_void) -> Option<String> {
    if obj.is_null() {
        return None;
    }
    unsafe {
        let len = *((obj as *const u8).add(OFF_STRING_LENGTH) as *const i32);
        if !(0..=4096).contains(&len) {
            return None;
        }
        let data = (obj as *const u8).add(OFF_STRING_CHARS) as *const u16;
        let slice = std::slice::from_raw_parts(data, len as usize);
        Some(String::from_utf16_lossy(slice))
    }
}

/// Read the class pointer of a managed object and resolve its name.
pub fn object_class_name(obj: *mut c_void) -> String {
    if obj.is_null() {
        return "<null>".into();
    }
    unsafe {
        let klass = *(obj as *const *mut c_void);
        if klass.is_null() {
            return "<null-klass>".into();
        }
        // name pointer at Il2CppClass+0x58
        let name_ptr = *((klass as *const u8).add(OFF_CLASS_NAME) as *const *const c_char);
        if name_ptr.is_null() {
            "<noname>".into()
        } else {
            CStr::from_ptr(name_ptr).to_string_lossy().to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_table_accepts_matching_slots() {
        let ga_base = 0x1000_0000usize;
        let read = |idx: usize| {
            API_CHECKS
                .iter()
                .find(|(i, _)| *i == idx)
                .map(|(_, rva)| ga_base + rva)
                .unwrap_or(0)
        };
        assert!(verify_table(ga_base, read).is_ok());
    }

    #[test]
    fn verify_table_rejects_wrong_address() {
        let ga_base = 0x1000_0000usize;
        let read = |idx: usize| {
            API_CHECKS
                .iter()
                .find(|(i, _)| *i == idx)
                .map(|(_, rva)| ga_base + rva + 1)
                .unwrap_or(0)
        };
        let err = verify_table(ga_base, read).unwrap_err();
        assert!(err.contains("api table check failed at slot"));
    }

    #[test]
    fn api_checks_cover_key_slots() {
        let has = |slot: usize| API_CHECKS.iter().any(|&(i, _)| i == slot);
        for slot in [0, 36, 63, 75, 77, 120, 123, 158, 168, 176, 183, 195] {
            assert!(has(slot), "missing check for slot {slot}");
        }
    }

    #[test]
    fn managed_string_decodes_utf16() {
        // Fake Il2CppString: 0x10 header bytes, i32 length at 0x10, UTF-16 at 0x14.
        #[repr(C)]
        struct FakeString {
            header: [u8; 0x10],
            len: i32,
            chars: [u16; 5],
        }
        let s = FakeString {
            header: [0; 0x10],
            len: 5,
            chars: [
                b'H' as u16,
                b'e' as u16,
                b'l' as u16,
                b'l' as u16,
                b'o' as u16,
            ],
        };
        let ptr = &s as *const FakeString as *mut c_void;
        assert_eq!(read_managed_string(ptr).as_deref(), Some("Hello"));
        assert!(read_managed_string(std::ptr::null_mut()).is_none());
    }
}
