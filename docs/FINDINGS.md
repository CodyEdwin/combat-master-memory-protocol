# Findings — Combat Master (Unity 6000.3.29f1, IL2CPP, Linux x64)

This file records the empirically derived layouts, offsets and pointer chains.
Status: Work in progress.

## Environment

- Unity `6000.3.29f1`, IL2CPP metadata v39; `GameAssembly.so` (215 MB, stripped,
  dynamic exports only `il2cpp_init*` / profiler + `__start_il2cpp`/`__stop_il2cpp`).
- `CombatMaster_Data/il2cpp_data/Metadata/global-metadata.dat` is absent on disk.
- Process layout was captured with `cmread capture` into an offline dump directory.

## IL2CPP class metadata

Recovered from live memory:

| field | offset | notes |
|---|---:|---|
| `image` | 0x00 | `Il2CppImage*`, name at `*(image)` e.g. `UnityEngine.CoreModule.dll` |
| `namespaze` | 0x18 | C string pointer |
| `byval_arg` | 0x20 | `Il2CppType` (16 B) |
| `this_arg` | 0x30 | `Il2CppType` (16 B), byref bit set |
| `element_class` | 0x40 | `== self` for non-enum classes |
| `parent` | 0x50 | `Il2CppClass*` (verified MonoBehaviour → Behaviour → Component) |
| `name` | 0x58 | C string pointer |
| `typeMetadataHandle` | 0x68 | |
| `klass` | 0x78 | `== self` |
| `fields` | 0x80 | `FieldInfo*` array (populated once class initialized) |
| `methods` | 0x98 | `MethodInfo**` |
| `static_fields` | 0xB8 | static data block |
| `instance_size` | 0xF8 | |
| `flags` | 0x118 | |
| `token` | 0x11C | |
| counts | 0x120 | u16[8]: method, property, field, event, nested, vtable, interfaces, ifaceOffsets |

Verified examples: `UnityEngine.MonoBehaviour`, `UnityEngine.Behaviour`.

## Open items

- `FieldInfo` layout in this build.
- Game actor class hierarchy and static roots.
- Entity pointer chain and position/health/team/view-angle offsets.
