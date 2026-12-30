use cmread::il2cpp::{
    find_classes, read_all_fields, read_class_at, read_fields, scan_classes, FIELDINFO_STRIDE,
};
use cmread::mem::{DumpStore, Memory};
use cmread::procfs::{modules_from_regions, parse_maps_text, MapRegion};

/// Simple single-region in-memory image for tests.
struct TestMem {
    regions: Vec<MapRegion>,
    start: u64,
    data: Vec<u8>,
}

impl TestMem {
    fn new(start: u64, size: usize) -> Self {
        Self {
            regions: vec![MapRegion {
                start,
                end: start + size as u64,
                perms: "rw-p".into(),
                offset: 0,
                path: String::new(),
            }],
            start,
            data: vec![0u8; size],
        }
    }
    fn put(&mut self, addr: u64, bytes: &[u8]) {
        let off = (addr - self.start) as usize;
        self.data[off..off + bytes.len()].copy_from_slice(bytes);
    }
    fn put_u64(&mut self, addr: u64, v: u64) {
        self.put(addr, &v.to_le_bytes());
    }
    fn put_u32(&mut self, addr: u64, v: u32) {
        self.put(addr, &v.to_le_bytes());
    }
    fn put_u16(&mut self, addr: u64, v: u16) {
        self.put(addr, &v.to_le_bytes());
    }
    fn put_cstr(&mut self, addr: u64, s: &str) {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        self.put(addr, &b);
    }
}

impl Memory for TestMem {
    fn regions(&self) -> &[MapRegion] {
        &self.regions
    }
    fn read_at(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        let off = addr
            .checked_sub(self.start)
            .ok_or_else(|| "underflow".to_string())? as usize;
        if off + buf.len() > self.data.len() {
            return Err("out of bounds".into());
        }
        buf.copy_from_slice(&self.data[off..off + buf.len()]);
        Ok(())
    }
}

const BASE: u64 = 0x1000_0000;

/// Build a synthetic UnityEngine.MonoBehaviour-like class named Test.Gadget.
fn build_fixture() -> (TestMem, u64) {
    let mut m = TestMem::new(BASE, 0x20_000);
    // strings
    let s_ns = BASE + 0x100;
    let s_name = BASE + 0x120;
    let s_img = BASE + 0x150;
    let s_inst = BASE + 0x180;
    let s_health = BASE + 0x1a0;
    m.put_cstr(s_ns, "Test");
    m.put_cstr(s_name, "Gadget");
    m.put_cstr(s_img, "Assembly-CSharp.dll");
    m.put_cstr(s_inst, "Instance");
    m.put_cstr(s_health, "health");

    // image struct: qword 0 -> name
    let image = BASE + 0x1000;
    m.put_u64(image, s_img);

    // Il2CppType helpers
    let ty_class_static = BASE + 0x1400;
    m.put_u64(ty_class_static, 0); // data
    m.put_u32(ty_class_static + 8, 0x0012_0011); // type=CLASS, attrs=static|public
    let ty_f32 = BASE + 0x1420;
    m.put_u64(ty_f32, 0);
    m.put_u32(ty_f32 + 8, 0x000c_0001); // type=R4, attrs=public
    let ty_class = BASE + 0x1440;
    m.put_u64(ty_class, 0);
    m.put_u32(ty_class + 8, 0x0012_0001);

    // class at 0x3000
    let cls = BASE + 0x3000;
    m.put_u64(cls, image);
    m.put_u64(cls + 0x10, 0);
    m.put_u64(cls + 0x18, s_ns);
    // byval_arg / this_arg
    m.put_u64(cls + 0x20, ty_class);
    m.put_u32(cls + 0x28, 0x0012_0001);
    m.put_u64(cls + 0x30, ty_class);
    m.put_u32(cls + 0x38, 0x2012_0000);
    m.put_u64(cls + 0x40, cls); // element_class == self
    m.put_u64(cls + 0x48, cls); // castClass
    m.put_u64(cls + 0x50, 0); // parent
    m.put_u64(cls + 0x58, s_name);
    m.put_u64(cls + 0x78, cls); // klass == self
    let fields_ptr = BASE + 0x4000;
    m.put_u64(cls + 0x98, fields_ptr);
    m.put_u64(cls + 0xb8, BASE + 0x6000); // static_fields
    m.put_u32(cls + 0xf8, 0x20); // instance_size
    m.put_u32(cls + 0x118, 0x0010_0001); // flags
    m.put_u32(cls + 0x11c, 0x0200_0001); // token
    m.put_u16(cls + 0x120, 1); // method_count
    m.put_u16(cls + 0x122, 2); // property_count
    m.put_u16(cls + 0x124, 2); // field_count
    m.put_u16(cls + 0x128, 0); // nested
    m.put_u16(cls + 0x12a, 1); // vtable_count

    // FieldInfo array: 2 * 0x20
    let f0 = fields_ptr;
    m.put_u32(f0, 0);
    m.put_u32(f0 + 0x04, 0x0400_0001);
    m.put_u64(f0 + 0x08, ty_class_static);
    m.put_u64(f0 + 0x10, cls);
    m.put_u64(f0 + 0x18, s_inst);
    let f1 = fields_ptr + FIELDINFO_STRIDE;
    m.put_u32(f1, 0x20);
    m.put_u32(f1 + 0x04, 0x0400_0002);
    m.put_u64(f1 + 0x08, ty_f32);
    m.put_u64(f1 + 0x10, cls);
    m.put_u64(f1 + 0x18, s_health);
    // static field value at static_fields + 0
    m.put_u64(BASE + 0x6000, 0xdead_beef);
    (m, cls)
}

#[test]
fn parses_maps_with_spaces_in_path() {
    let text = "\
55d0c0000000-55d0c0001000 r--p 00000000 08:03 4991331 /home/user/Combat Master/CombatMaster.x86_64\n\
55d0c0001000-55d0c0002000 r-xp 00001000 08:03 4991331 /home/user/Combat Master/CombatMaster.x86_64\n\
7f0000000000-7f0000001000 rw-p 00000000 00:00 0 [heap]\n";
    let regions = parse_maps_text(text);
    assert_eq!(regions.len(), 3);
    assert_eq!(
        regions[0].path,
        "/home/user/Combat Master/CombatMaster.x86_64"
    );
    assert!(regions[0].readable() && !regions[0].writable());
    assert!(regions[1].executable());
    assert_eq!(regions[2].path, "[heap]");
    let mods = modules_from_regions(&regions);
    assert_eq!(mods.len(), 1);
    assert_eq!(mods[0].name, "CombatMaster.x86_64");
    assert_eq!(mods[0].base, 0x55d0c0000000);
    assert_eq!(mods[0].size, 0x2000);
    assert!(mods[0].executable);
}

#[test]
fn reads_cstr_and_values() {
    let (m, _) = build_fixture();
    assert_eq!(m.read_cstr(BASE + 0x120, 64).unwrap(), "Gadget");
    assert_eq!(
        m.read_cstr(BASE + 0x150, 64).unwrap(),
        "Assembly-CSharp.dll"
    );
    assert!(m.read_cstr(BASE + 0x120, 3).is_err()); // unterminated within limit
    assert!(m.read_cstr(0, 8).is_err());
    assert!(m.read_cstr(BASE + 0x30_0000, 8).is_err()); // unmapped
    assert_eq!(m.read_u64(BASE + 0x6000).unwrap(), 0xdead_beef);
    assert!(m.read_u32(BASE + 0x1f_fffe).is_err()); // crosses end of image
}

#[test]
fn decodes_class_fields_and_scans() {
    let (m, cls) = build_fixture();
    let ci = read_class_at(&m, cls).unwrap();
    assert_eq!(ci.full_name(), "Test.Gadget");
    assert_eq!(ci.image, "Assembly-CSharp.dll");
    assert_eq!(ci.field_count, 2);
    assert_eq!(ci.method_count, 1);
    assert_eq!(ci.fields, BASE + 0x4000);
    assert_eq!(ci.instance_size, 0x20);

    let fields = read_fields(&m, &ci).unwrap();
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0].name, "Instance");
    assert!(fields[0].is_static());
    assert_eq!(fields[0].offset, 0);
    assert_eq!(fields[0].type_kind_name(), "class");
    assert_eq!(fields[1].name, "health");
    assert!(!fields[1].is_static());
    assert_eq!(fields[1].offset, 0x20);
    assert_eq!(fields[1].type_kind_name(), "f32");

    let classes = scan_classes(&m);
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].addr, cls);
    let found = find_classes(&classes, "gadget");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].full_name(), "Test.Gadget");
    assert!(find_classes(&classes, "Nope").is_empty());
}

#[test]
fn rejects_impostor_self_pointer() {
    let mut m = TestMem::new(BASE, 0x4000);
    let cls = BASE + 0x1000;
    // Only klass==self present; element_class and strings are missing.
    m.put_u64(cls + 0x78, cls);
    assert!(read_class_at(&m, cls).is_err());
    assert!(scan_classes(&m).is_empty());
}

#[test]
fn dump_store_reads_indexed_regions() {
    let dir = std::env::temp_dir().join(format!("cmread-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let start = 0x4000_0000u64;
    let payload: Vec<u8> = (0u8..64).collect();
    std::fs::write(dir.join(format!("{start:x}.bin")), &payload).unwrap();
    std::fs::write(
        dir.join("index.txt"),
        format!(
            "{start:x} {:x} {:x} [heap]\n",
            start + payload.len() as u64,
            payload.len()
        ),
    )
    .unwrap();
    let store = DumpStore::open(&dir).unwrap();
    assert_eq!(store.regions().len(), 1);
    assert_eq!(store.read_u64(start + 8).unwrap(), 0x0f0e_0d0c_0b0a_0908);
    assert!(store.read_at(start + 60, &mut [0u8; 8]).is_err()); // crosses region
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reads_inherited_fields_parent_first() {
    let mut m = TestMem::new(BASE, 0x20_000);
    let s_base = BASE + 0x100;
    let s_parent = BASE + 0x120;
    let s_child = BASE + 0x140;
    let s_parent_f = BASE + 0x160;
    let s_child_f = BASE + 0x180;
    m.put_cstr(s_base, "BaseNs");
    m.put_cstr(s_parent, "Parent");
    m.put_cstr(s_child, "Child");
    m.put_cstr(s_parent_f, "a");
    m.put_cstr(s_child_f, "b");
    let image = BASE + 0x1000;
    m.put_u64(image, s_base);
    let ty = BASE + 0x1400;
    m.put_u32(ty + 8, 0x0008_0001); // i32 public
    let parent = BASE + 0x3000;
    let child = BASE + 0x3400;
    for (cls, name, parent_ptr, fields_ptr) in [
        (parent, s_parent, 0u64, BASE + 0x4000u64),
        (child, s_child, parent, BASE + 0x4100u64),
    ] {
        m.put_u64(cls, image);
        m.put_u64(cls + 0x18, s_base);
        m.put_u32(cls + 0x28, 0x0012_0001);
        m.put_u32(cls + 0x38, 0x2012_0000);
        m.put_u64(cls + 0x40, cls);
        m.put_u64(cls + 0x50, parent_ptr);
        m.put_u64(cls + 0x58, name);
        m.put_u64(cls + 0x78, cls);
        m.put_u64(cls + 0x98, fields_ptr);
        m.put_u32(cls + 0xf8, 0x20);
        m.put_u16(cls + 0x124, 1);
    }
    for (fptr, fname, cls) in [
        (BASE + 0x4000, s_parent_f, parent),
        (BASE + 0x4100, s_child_f, child),
    ] {
        m.put_u32(fptr + 0x04, 0x0400_0001);
        m.put_u64(fptr + 0x08, ty);
        m.put_u64(fptr + 0x10, cls);
        m.put_u64(fptr + 0x18, fname);
    }
    let classes = scan_classes(&m);
    assert_eq!(classes.len(), 2);
    let child_info = read_class_at(&m, child).unwrap();
    assert_eq!(child_info.parent, parent);
    let own = read_fields(&m, &child_info).unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].name, "b");
    let all = read_all_fields(&m, &child_info).unwrap();
    let names: Vec<&str> = all.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["a", "b"]);
    assert_eq!(
        read_all_fields(&m, &read_class_at(&m, parent).unwrap())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn identifier_validation() {
    use cmread::il2cpp::valid_ident;
    assert!(valid_ident("MonoBehaviour"));
    assert!(valid_ident("<>c__DisplayClass0_0"));
    assert!(valid_ident("List`1"));
    assert!(!valid_ident(""));
    assert!(!valid_ident("has space at start"));
    assert!(!valid_ident("bad\nname"));
    assert!(!valid_ident(&"a".repeat(200)));
}
