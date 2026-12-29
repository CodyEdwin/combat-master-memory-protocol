# Protocol — Combat Master external memory inspection

> Work in progress; finalized alongside the live validation results.

## 1. Open a handle (read-only)

`open("/proc/<pid>/mem", O_RDONLY)`; the mapping table is read from
`/proc/<pid>/maps`. On this machine `kernel.yama.ptrace_scope=1`, so a non-parent
reader must be root (`sudo`) — the tool reports the failing syscall clearly.

## 2. Enumerate modules

Parse `/proc/<pid>/maps`, group regions by backing path, and compute each module's
`base` (lowest mapping), `end`, size and executable flag.

Expected modules: main executable `CombatMaster.x86_64`, `UnityPlayer.so`,
`GameAssembly.so` (IL2CPP runtime + compiled game), plus native plugins.

## 3. Read memory

All reads go through `Memory` (`read_at`, `read_u64`, `read_u32`/`i32`/`f32`,
`read_cstr`). Every read is bounds-checked against the mapping table and returns
errors instead of panicking on unmapped pages.

## 4. Walk pointers (IL2CPP classes → live objects)

Unity 6000.3 does not ship `global-metadata.dat` on disk. Recovered `Il2CppClass`
layout (varies from older Unity headers):

```
+0x00 image*          +0x18 namespaze*       +0x20 byval_arg (Il2CppType)
+0x30 this_arg        +0x40 element_class*   +0x48 castClass*
+0x50 parent*         +0x58 name*            +0x78 klass (== self)
+0x80 FieldInfo*      +0x98 MethodInfo**     +0xB8 static_fields*
+0xF8 instance_size   +0x120 counts (u16[8]: methods, props, fields, ...)
```

Class scanning: for every writable mapping, find qwords at `A` where `*(A) == A-0x78`
and `*(A-0x38) == A-0x78` (i.e. `klass == self` and `element_class == self`), then
validate printable namespace/name strings and resolve the image name.

## 5. Interpret structs

FieldInfo/offset derivation, static root pointer chains, and decoded player fields
(position, health, team, view angles) are recorded in `FINDINGS.md` once validated
against a live match.
