//! IL2CPP runtime metadata recovery for Unity 6000.3 (metadata v39).
//!
//! The shipped runtime does not leave a `global-metadata.dat` on disk, but the
//! in-memory `Il2CppClass` layout can be recovered from the process itself.
//! Layout offsets below were verified against the live runtime (see docs/FINDINGS.md).

use crate::mem::Memory;

pub const OFF_IMAGE: u64 = 0x00;
pub const OFF_NAMESPAZE: u64 = 0x18;
pub const OFF_BYVAL_ARG: u64 = 0x20;
pub const OFF_ELEMENT_CLASS: u64 = 0x40;
pub const OFF_CAST_CLASS: u64 = 0x48;
pub const OFF_PARENT: u64 = 0x50;
pub const OFF_NAME: u64 = 0x58;
pub const OFF_TYPE_HANDLE: u64 = 0x68;
pub const OFF_KLASS: u64 = 0x78;
/// In Unity 6000.3 the FieldInfo array pointer is at +0x98 (not +0x80 as in 6000.0).
pub const OFF_FIELDS: u64 = 0x98;
pub const OFF_METHODS: u64 = 0xa8;
pub const OFF_NESTED_TYPES: u64 = 0xa0;
pub const OFF_INTERFACES: u64 = 0xa8;
pub const OFF_STATIC_FIELDS: u64 = 0xb8;
pub const OFF_RGCTX_DATA: u64 = 0xc0;
pub const OFF_TYPE_HIERARCHY: u64 = 0xc8;
pub const OFF_UNITY_USER_DATA: u64 = 0xd0;
pub const OFF_INSTANCE_SIZE: u64 = 0xf8;
pub const OFF_ACTUAL_SIZE: u64 = 0x100;
pub const OFF_NATIVE_SIZE: u64 = 0x108;
pub const OFF_STATIC_FIELDS_SIZE: u64 = 0x10c;
pub const OFF_FLAGS: u64 = 0x118;
pub const OFF_TOKEN: u64 = 0x11c;
pub const OFF_METHOD_COUNT: u64 = 0x120;
pub const OFF_PROPERTY_COUNT: u64 = 0x122;
pub const OFF_FIELD_COUNT: u64 = 0x124;
pub const OFF_EVENT_COUNT: u64 = 0x126;
pub const OFF_NESTED_TYPE_COUNT: u64 = 0x128;
pub const OFF_VTABLE_COUNT: u64 = 0x12a;

#[derive(Debug, Clone)]
pub struct ClassInfo {
    pub addr: u64,
    pub namespace: String,
    pub name: String,
    pub image: String,
    pub parent: u64,
    pub fields: u64,
    pub field_count: u16,
    pub method_count: u16,
    pub property_count: u16,
    pub static_fields: u64,
    pub instance_size: u32,
    pub flags: u32,
    pub token: u32,
}

impl ClassInfo {
    pub fn full_name(&self) -> String {
        if self.namespace.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.namespace, self.name)
        }
    }
}

/// Printability/identifier check for recovered class and namespace names.
pub fn valid_ident(s: &str) -> bool {
    if s.is_empty() || s.len() > 160 {
        return false;
    }
    let bytes = s.as_bytes();
    let first = bytes[0];
    if !(first.is_ascii_alphabetic() || first == b'_' || first == b'<') {
        return false;
    }
    s.bytes().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, b'_' | b'<' | b'>' | b'`' | b',' | b'.' | b'$')
    })
}

/// Resolve `*(class + OFF_IMAGE) -> name`.
pub fn image_name(mem: &dyn Memory, class_addr: u64) -> Result<String, String> {
    let image = mem.read_u64(class_addr + OFF_IMAGE)?;
    if image == 0 {
        return Err("null image".into());
    }
    let name_ptr = mem.read_u64(image)?;
    mem.read_cstr(name_ptr, 128)
}

/// Validate and decode one `Il2CppClass` at `addr`.
pub fn read_class_at(mem: &dyn Memory, addr: u64) -> Result<ClassInfo, String> {
    let klass = mem.read_u64(addr + OFF_KLASS)?;
    if klass != addr {
        return Err(format!("klass@0x78 = 0x{klass:x} != self"));
    }
    let element = mem.read_u64(addr + OFF_ELEMENT_CLASS)?;
    if element != addr {
        return Err("element_class != self".into());
    }
    let ns_ptr = mem.read_u64(addr + OFF_NAMESPAZE)?;
    let name_ptr = mem.read_u64(addr + OFF_NAME)?;
    let namespace = mem
        .read_cstr(ns_ptr, 128)
        .map_err(|e| format!("namespace: {e}"))?;
    let name = mem
        .read_cstr(name_ptr, 160)
        .map_err(|e| format!("name: {e}"))?;
    if !valid_ident(&name) {
        return Err(format!("invalid class name {name:?}"));
    }
    if !namespace.is_empty() && !valid_ident(&namespace) {
        return Err(format!("invalid namespace {namespace:?}"));
    }
    Ok(ClassInfo {
        addr,
        namespace,
        name,
        image: image_name(mem, addr).unwrap_or_default(),
        parent: mem.read_u64(addr + OFF_PARENT).unwrap_or(0),
        fields: mem.read_u64(addr + OFF_FIELDS).unwrap_or(0),
        field_count: mem.read_u16(addr + OFF_FIELD_COUNT).unwrap_or(0),
        method_count: mem.read_u16(addr + OFF_METHOD_COUNT).unwrap_or(0),
        property_count: mem.read_u16(addr + OFF_PROPERTY_COUNT).unwrap_or(0),
        static_fields: mem.read_u64(addr + OFF_STATIC_FIELDS).unwrap_or(0),
        instance_size: mem.read_u32(addr + OFF_INSTANCE_SIZE).unwrap_or(0),
        flags: mem.read_u32(addr + OFF_FLAGS).unwrap_or(0),
        token: mem.read_u32(addr + OFF_TOKEN).unwrap_or(0),
    })
}

/// Scan all writable memory mappings for self-referential `Il2CppClass` objects.
///
/// The signature is `*(C + OFF_KLASS) == C && *(C + OFF_ELEMENT_CLASS) == C`, followed by
/// validation of namespace/name strings (and image resolution for the report).
pub fn scan_classes(mem: &dyn Memory) -> Vec<ClassInfo> {
    let mut out: Vec<ClassInfo> = Vec::new();
    for reg in mem.regions() {
        if !reg.readable() || !reg.writable() {
            continue;
        }
        let size = reg.size();
        if !(0x1000..=512 * 1024 * 1024).contains(&size) {
            continue;
        }
        const CHUNK: u64 = 8 * 1024 * 1024;
        let mut off = 0u64;
        while off < size {
            let want = CHUNK.min(size - off) as usize;
            let n8 = want & !7usize;
            if n8 == 0 {
                break;
            }
            let buf = match mem.read_vec(reg.start + off, n8) {
                Ok(b) => b,
                Err(_) => {
                    off += CHUNK;
                    continue;
                }
            };
            for i in (0..n8).step_by(8) {
                let addr = reg.start + off + i as u64;
                let val = u64::from_le_bytes(buf[i..i + 8].try_into().unwrap());
                if val != addr.wrapping_sub(OFF_KLASS) {
                    continue;
                }
                let caddr = addr - OFF_KLASS;
                // Fast in-buffer check of element_class (C + 0x40 == addr - 0x38) when available.
                if i >= 0x38 {
                    let elem = u64::from_le_bytes(buf[i - 0x38..i - 0x30].try_into().unwrap());
                    if elem != caddr {
                        continue;
                    }
                }
                if let Ok(ci) = read_class_at(mem, caddr) {
                    out.push(ci);
                }
            }
            off += CHUNK;
        }
    }
    out.sort_by(|a, b| {
        (a.namespace.as_str(), a.name.as_str(), a.addr).cmp(&(
            b.namespace.as_str(),
            b.name.as_str(),
            b.addr,
        ))
    });
    out.dedup_by_key(|c| c.addr);
    out
}

/// FieldInfo layout recovered from Unity 6000.3 runtime (stride 0x20).
pub const FIELDINFO_STRIDE: u64 = 0x20;
pub const FI_OFFSET: u64 = 0x00;
pub const FI_TOKEN: u64 = 0x04;
pub const FI_TYPE: u64 = 0x08;
pub const FI_PARENT: u64 = 0x10;
pub const FI_NAME: u64 = 0x18;

#[derive(Debug, Clone)]
pub struct FieldInfo {
    pub offset: i32,
    pub token: u32,
    pub type_ptr: u64,
    pub type_attrs: u16,
    pub type_kind: u8,
    pub parent: u64,
    pub name: String,
}

impl FieldInfo {
    /// FIELD_ATTRIBUTE_STATIC == 0x0010, stored in Il2CppType.attrs.
    pub fn is_static(&self) -> bool {
        self.type_attrs & 0x0010 != 0
    }
    pub fn type_kind_name(&self) -> &'static str {
        type_kind_name(self.type_kind)
    }
}

pub fn type_kind_name(kind: u8) -> &'static str {
    match kind {
        0x01 => "void",
        0x02 => "bool",
        0x03 => "char",
        0x04 => "sbyte",
        0x05 => "byte",
        0x06 => "i16",
        0x07 => "u16",
        0x08 => "i32",
        0x09 => "u32",
        0x0a => "i64",
        0x0b => "u64",
        0x0c => "f32",
        0x0d => "f64",
        0x0e => "string",
        0x0f => "ptr",
        0x10 => "byref",
        0x11 => "valuetype",
        0x12 => "class",
        0x13 => "var",
        0x14 => "array",
        0x15 => "genericinst",
        0x16 => "typedbyref",
        0x18 => "intptr",
        0x19 => "uintptr",
        0x1c => "object",
        0x1d => "szarray",
        0x1e => "mvar",
        _ => "?",
    }
}

/// Decode the fields of a class (FieldInfo array at `class.fields`).
pub fn read_fields(mem: &dyn Memory, class: &ClassInfo) -> Result<Vec<FieldInfo>, String> {
    if class.fields == 0 || class.field_count == 0 {
        return Ok(Vec::new());
    }
    let count = class.field_count as usize;
    if count > 8192 {
        return Err(format!("implausible field_count {count}"));
    }
    let raw = mem.read_vec(class.fields, count * FIELDINFO_STRIDE as usize)?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let rec = &raw[i * FIELDINFO_STRIDE as usize..(i + 1) * FIELDINFO_STRIDE as usize];
        let offset = i32::from_le_bytes(rec[0..4].try_into().unwrap());
        let token = u32::from_le_bytes(rec[4..8].try_into().unwrap());
        let type_ptr = u64::from_le_bytes(rec[8..16].try_into().unwrap());
        let parent = u64::from_le_bytes(rec[16..24].try_into().unwrap());
        let name_ptr = u64::from_le_bytes(rec[24..32].try_into().unwrap());
        let Ok(name) = mem.read_cstr(name_ptr, 200) else {
            continue;
        };
        if !valid_ident(&name) {
            continue;
        }
        let bits = mem.read_u32(type_ptr + 8).unwrap_or(0);
        let type_attrs = (bits & 0xffff) as u16;
        let type_kind = ((bits >> 16) & 0xff) as u8;
        out.push(FieldInfo {
            offset,
            token,
            type_ptr,
            type_attrs,
            type_kind,
            parent,
            name,
        });
    }
    Ok(out)
}

/// Collect fields of a class plus all ancestors (base classes first, then derived).
pub fn read_all_fields(mem: &dyn Memory, class: &ClassInfo) -> Result<Vec<FieldInfo>, String> {
    let mut chain: Vec<ClassInfo> = Vec::new();
    let mut cur = class.clone();
    for _ in 0..32 {
        if cur.addr == 0 || cur.parent == 0 {
            break;
        }
        match read_class_at(mem, cur.parent) {
            Ok(p) => {
                cur = p;
                chain.push(cur.clone());
            }
            Err(_) => break,
        }
    }
    let mut out = Vec::new();
    for c in chain.iter().rev() {
        if let Ok(mut fs) = read_fields(mem, c) {
            out.append(&mut fs);
        }
    }
    if let Ok(mut fs) = read_fields(mem, class) {
        out.append(&mut fs);
    }
    Ok(out)
}

/// Find classes by exact full name, namespace-qualified suffix, or bare name.
pub fn find_classes<'a>(classes: &'a [ClassInfo], query: &str) -> Vec<&'a ClassInfo> {
    let q = query.to_lowercase();
    let mut exact: Vec<&ClassInfo> = classes
        .iter()
        .filter(|c| c.full_name().to_lowercase() == q)
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    exact = classes
        .iter()
        .filter(|c| c.full_name().to_lowercase().ends_with(&format!(".{q}")))
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    classes
        .iter()
        .filter(|c| c.name.to_lowercase().contains(&q))
        .collect()
}
