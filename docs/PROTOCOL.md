# Protocol — Combat Master external memory inspection

This protocol describes how to observe Combat Master's live state from outside the
process, using only read access. It is implemented by `cmread` (Rust); the runtime
layout constants it relies on are documented in [`FINDINGS.md`](FINDINGS.md).

Scope and safety: read-only. No writes to target memory, no code injection, no hooks,
no synthetic input. `cmread` opens `/proc/<pid>/mem` with `O_RDONLY` only.

---

## 1. Open a handle to the target process with read access

On Linux the external read handle is `/proc/<pid>/mem` opened read-only.

1. Find the PID:
   - scan `/proc/<pid>/comm` and `/proc/<pid>/exe` for `CombatMaster.x86_64`
     (the game may run under Steam's `pressure-vessel`/`reaper` wrappers, so the
     `comm` is truncated to `CombatMaster.x8` and `exe` points at the game binary), or
   - pass `--pid <pid>`, or
   - the game's `unity.lock` in its install dir holds the current PID while running.
2. Open `open("/proc/<pid>/mem", O_RDONLY)`. On this host
   `kernel.yama.ptrace_scope = 1`, so this requires root (`sudo`). A non-root open
   fails with `EACCES`; `cmread` reports that clearly.

```sh
sudo ./target/release/cmread modules
# source: live pid=30436
```

## 2. Enumerate modules

Read `/proc/<pid>/maps`, group contiguous mappings by backing path, and compute for
each module: `base` = lowest mapped address, `end` = highest end, `size`, and
`executable` / `writable` flags.

```
# cmread modules  (excerpt)
BASE               SIZE       END                PERMS MODULE
0x0000000000200000      16384 0x0000000000204000 ...   .../Combat Master/CombatMaster.x86_64
0x00007f8913600000  210427904 0x00007f891feae000 ...   .../Combat Master/GameAssembly.so
0x00007f89c6a00000   52719616 0x00007f89c9c47000 ...   .../Combat Master/UnityPlayer.so
```

- `CombatMaster.x86_64` is the tiny launcher/executable.
- `UnityPlayer.so` is the Unity engine.
- `GameAssembly.so` contains the compiled IL2CPP game code and runtime.
- Plugin libraries (`libAppUITextMateLib.so`, `libAppUINativePlugin.so`, ...) appear too.

Note that ASLR changes bases every launch: never hardcode them; resolve by module name
per session. `GameAssembly.so` exports only `il2cpp_init*`, profiler hooks and
`__start_il2cpp` / `__stop_il2cpp`; most IL2CPP C API names are resolved by
`UnityPlayer.so` internally.

## 3. Read memory at chosen addresses

All reads go through a mapping-aware layer:

- `read_at(addr, buf)` → `/proc/<pid>/mem` `pread` (safe on unreadable pages: returns an
  error, never crashes).
- typed helpers: `read_u64/u32/u16/i32/f32`, `read_cstr` (clamped to the containing
  mapping; rejects non-printable bytes).
- offline backend `--dir <dumpdir>`: `cmread capture <dir>` writes each writable mapping
  to `<start>.bin` + `index.txt` + `maps.txt` in 4 MB chunks (low RAM, resumable-ish),
  and all other commands accept `--dir` and work on the static dump.

```sh
sudo ./target/release/cmread hexdump 0x7f8992632a90 0x40
sudo ./target/release/cmread object 0x7f88e1dbd7e0
```

Invalid addresses produce an error, e.g.:

```
$ sudo ./target/release/cmread hexdump 0xdeadbeef 16
error: read 0xdeadbeef: Input/output error (os error 5)   # exit status 1
```

## 4. Walk pointers to live game objects

Unity 6000.3 does **not** ship `global-metadata.dat` on disk (the `il2cpp_data/Metadata`
directory is absent), so the runtime metadata is recovered from memory.

### 4.1 Recover the `Il2CppClass` table

Scan every read/write mapping for the `Il2CppClass` self-signature:

```
*(C + 0x78) == C            (klass == self)
*(C + 0x40) == C            (element_class == self)
```

Then validate two C strings: `namespaze` at `C + 0x18`, `name` at `C + 0x58`, and resolve
`image` at `*(C + 0x00) → name`. This yields all runtime classes (`46626` on a live
match capture; `33414` from an offline menu dump) including image names such as
`UnityEngine.CoreModule.dll`, `_CombatMaster.Battle.dll`, `_CombatMaster.Client.dll`.

Caveat: the 6000.3 in-memory layout differs from the public 6000.0 headers; see the
table in FINDINGS.md (`name @0x58`, `parent @0x50`, `fields @0x98`).

### 4.2 Decode fields

`Il2CppClass.fields` (`C + 0x98`) is an array of 0x20-byte `FieldInfo` records:

```
+0x00 i32 offset        (+0x04 u32 token)
+0x08 Il2CppType* type  (attrs = u16 at +0x08, kind = u8 at +0x0a)
+0x10 Il2CppClass* parent
+0x18 const char* name
```

`offset` for instance fields is the byte offset from the object pointer (object header
is 0x10). For static fields (`attrs & 0x10`), `offset` indexes the class's
`static_fields` block at `C + 0xB8`.

```sh
sudo ./target/release/cmread fields PlayerRoot PlayerHealth PlayerMovement CameraController
```

Class `fields` arrays are only populated after the runtime initializes the class; in the
menu, battle-scene classes have `fields_ptr == 0`. Take a snapshot or read live while a
match is running for gameplay classes.

### 4.3 Static roots → player entities

Verified chains:

```
PlayerRoot.static_fields (class + 0xB8)
  +0x08  MyPlayer    -> PlayerRoot*   (local player; reallocated on respawn)
  +0x18  AllPlayers  -> List<PlayerRoot>
                        +0x10 _items -> array object (len @+0x18, elems @+0x20)
                        +0x18 _size  -> count (10 in a live DM match)

BaseGameModeSystem.static_fields + 0x00 (Ref) -> game-mode system object
  class name gives the mode (DMGameModeSystem / KCGameModeSystem / TDM...)
```

For each `PlayerRoot`:

```
+0x48  CameraController*      (local player only)
+0xB0  PlayerMovement*
+0xB8  PlayerHealth*
+0xC8  PlayerAI*
+0x110 Vector3 _lastMyPositionSpectatorHeard
+0x150 NetPlayerData* _cachedPlayerData
+0x158 NetworkId { u32 Connection; u32 Entity; }
```

`find-objects <Class>` and `object <addr>` let you discover other live objects and
inspect any managed object's class + fields.

Team mapping in team modes uses the scoreboard object (found by scanning for class
`KcScoreboard` / `TdmScoreboard` / ...):

```
KcScoreboard +0x40 _myPlayer (NetPlayerData*)
             +0x48 _bluePlayers -> List<NetPlayerData>
             +0x50 _redPlayers  -> List<NetPlayerData>
```

A player's `_cachedPlayerData` is looked up in the blue/red lists; FFA modes
(`DMGameModeSystem`) are labelled `ffa`.

## 5. Interpret the bytes as structs

```sh
sudo ./target/release/cmread players -v
```

For every entry in `PlayerRoot.AllPlayers` it prints:

| field | source |
|---|---|
| team | blue/red via scoreboard NetPlayerData lists, or `ffa`; `?` if unavailable |
| HP / armor | `PlayerHealth._lastKnowHealth` (+0xD0, i32), `_lastKnowArmor` (+0xCC, i32) |
| position | `PlayerRoot._lastMyPositionSpectatorHeard` (+0x110, 3×f32) |
| view angles | local: `CameraController._previousWorldRotation` (+0x114, Euler degrees x=pitch, y=yaw, z=roll); fallback `PlayerMovement._verticalRotation` |
| extra (verbose) | `Velocity` (+0x8C), `_headRotation` (+0x7C), `CameraController._targetPos` (+0x1F0), `NetworkId`, `IsRealPlayer`, raw `PlayerAI._myTeam` |

Example (live Deathmatch snippet):

```
source: live pid=30436  mode=DMGameModeSystem players=10 my_player=0x7f88e1dbd7e0 teammap blue=0 red=0
#   PlayerRoot     Team  HP  Owner  Position(root)             Yaw/Pitch  NetworkId
0   0x7f88e1dbd7e0 ffa   30  ME     (16.530, -0.255, 20.243)   198.4/4.7  1:2
1   0x7f883c4fd7e0 ffa   30  no     (-21.000, -0.120, 19.010)  0.0/0.0    1:5
```

(Exact numbers change every sample; positions update as players move, view angles only
for the local player in this build, health changes to 0 on death and resets on respawn.)

## Offline workflow (low-RAM friendly)

```sh
# capture while a match is running (chunked 4 MB reads; ~1-2 GB on disk)
sudo ./target/release/cmread capture /path/to/cm-dump

# analyse offline, no game process needed
./target/release/cmread --dir /path/to/cm-dump classes --count
./target/release/cmread --dir /path/to/cm-dump fields CombatMaster.Game
./target/release/cmread --dir /path/to/cm-dump hexdump 0x... 0x80
```

On an 8 GB host, stop the game when doing heavy offline analysis; `cmread` itself keeps
memory use small (streams mappings in 4–8 MB chunks).

## Validation summary

- Offline regression tests: `cargo test` → unit tests for maps parsing, module grouping,
  memory reads, class scanning, FieldInfo decoding, dump store.
- Live checks (see README/FINDINGS for exact outputs): module table, class count,
  field listing, static roots, per-player position/health/team/view angles.
- User in-game confirmation: local player moved/looked around and values changed
  accordingly; team match matched blue/red scoreboard lists; dead/respawn transitions
  reflected in `_lastKnowHealth`.
