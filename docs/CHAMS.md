# CHAMS module (`chams/`)

`chams` is an optional, in-process companion to the read-only `cmread` toolkit. It
colours non-local player models **part by part**:

- **green** (`#00FF00`) for a body/weapon part that is in line of sight from the
  local camera;
- **red** (`#FF1414`) for a part that is behind geometry, drawn **through walls**
  (`ZTest Always`, overlay render queue).

Visibility is evaluated per Renderer (mesh part), not per pixel: a part whose centre
or bounds edge is unobstructed counts as in view, while parts fully behind cover are
red. The local player's own model is never coloured.

The helper is a Rust `cdylib` (`chams/target/release/libcmchams.so`). It does nothing
until explicitly loaded into the running Combat Master process; it is not an
`LD_PRELOAD` entry in any launcher script and it never touches files on disk other
than its own log (`/tmp/cmchams.log`, override with `CMCHAMS_LOG`).

The target build is Combat Master on Unity `6000.3.29f1` (IL2CPP metadata v39,
Linux x86_64). Offsets and table slots below are **build-specific**.

## Module layout

```
chams/src/lib.rs        .init_array bootstrap: waits for IL2CPP, validates table, resolves state
chams/src/api.rs        IL2CPP API pointer-table access, RVA checks, class/method helpers
chams/src/materials.rs  Hidden/Internal-Colored material factory (red + green, ZTest, renderQueue, GC roots)
chams/src/chams.rs      player discovery, renderer→player mapping, per-part visibility, application
chams/src/cheats.rs     live toggle control files (/tmp/cmaim_canted_ads, /tmp/cmaim_chams_wireframe)
chams/src/hook.rs       main-thread trampoline on a per-frame Update MethodInfo
chams/src/log.rs        minimal append-only file logger
```

`cargo test` covers the pure parts: API table verification, slot coverage, managed
string decoding, actor-layer filtering, health/dead classification, bounds sample
points, visibility debounce, visibility→material choice, mesh colour parsing, the
wireframe topology constant + triangle→line index expansion, and the BoltHitbox
template vertical spans (head `0.63..2.13`, body `0.0..1.38` above the root).

## How it works

### 1. Bootstrap and API validation

An `.init_array` constructor starts a worker while Unity is still initialising. The
worker finds `UnityPlayer.so` and `GameAssembly.so` in `/proc/self/maps`, waits for
`UnityPlayer+0x286a890` (the IL2CPP API pointer table in BSS) to receive
`il2cpp_init`, then checks every table slot this module uses against the expected
GameAssembly wrapper RVA. Nothing is called unless all checks match.

The table slot order is **not** the order in `il2cpp-api-functions.h`; it was
recovered from the binding function at `UnityPlayer+0x16638d0` (which fills the table
with `dlsym("il2cpp_init")`, `dlsym("il2cpp_init_utf16")`, then fixed offsets from
the second pointer) and from disassembling each wrapper target.

| slot | IL2CPP function | GameAssembly RVA | notes |
|---:|---|---|---|
| 0 | `il2cpp_init` | `0x35defd0` | filled via `dlsym` |
| 1 | `il2cpp_init_utf16` | `0x35df000` | filled via `dlsym` |
| 36 | `il2cpp_class_from_name` | `0x35df290` | per-image class hash table |
| 45 | `il2cpp_class_get_field_from_name` | `0x35df310` | checked, not called |
| 47 | `il2cpp_class_get_method_from_name` | `0x35df330` | exact name + arity only |
| 48 | `il2cpp_class_get_name` | `0x35df340` | checked, not called |
| 51 | `il2cpp_class_get_parent` | `0x35df360` | checked, not called |
| 63 | `il2cpp_class_get_type` | `0x35df430` | `&klass->byval_arg` (`lea rax,[rdi+0x20]`) |
| 75 | `il2cpp_domain_get` | `0x35df770` | |
| 77 | `il2cpp_domain_get_assemblies` | `0x35df790` | returned 160 images live |
| 120 | `il2cpp_gchandle_new` | `0x35dfc70` | strong GC roots for materials, `Renderer[]`, originals, `Type` |
| 123 | `il2cpp_gchandle_free` | `0x35dfd40` | releases temporary roots |
| 158 | `il2cpp_object_new` | `0x35dfff0` | allocates the Material wrapper |
| 168 | `il2cpp_runtime_invoke` | `0x35e00b0` | `(method, obj, params, exc)` |
| 176 | `il2cpp_string_new` | `0x35e0120` | managed strings / property names |
| 183 | `il2cpp_thread_attach` | `0x35e0190` | attaches the bootstrap thread |
| 195 | `il2cpp_type_get_object` | `0x35e0270` | System.Type for Renderer |

Slot numbers differ from the header because GameAssembly lays wrappers out in a
build-specific order (for example `il2cpp_class_from_name` is at slot 36, while slot
34 is a type-hierarchy comparison) and the profiler wrappers are omitted from the
table. Every slot in `API_CHECKS` is verified before use.

Slot 120 (`0x35dfc70`) jumps to `0x35d7df0`, which maps `pinned` to handle type
`2`/`3` and calls the GCHandle table allocator at `0x35d7e00`; `Il2CppGCHandle` is a
pointer-sized tagged handle returned in `RAX`, not a 32-bit index. Slot 123
(`0x35dfd40`) frees such a handle. The helper uses these strong roots for the
per-match Material objects, the `Renderer[]` snapshot, saved original materials, and
the Renderer `System.Type` (see §4/§5).

### 2. Main-thread execution

Unity graphics/native APIs cannot be called from the bootstrap thread (calling
`Shader.Find` off the main thread aborts with `Graphics device is null`). After
resolving metadata, the helper patches the `MethodInfo` of `GameClient.Update`
(falling back to `PlayerRoot.Update`) at `+0x00` (`methodPointer`) and `+0x08`
(`virtualMethodPointer`) to point at a Rust trampoline. The trampoline:

1. calls the saved original `Update` pointer;
2. runs the CHAMS tick (every 4th call).

`GameClient` is a singleton present in the menu and in matches, so the hook is active
before the first match starts. The hook is installed once per loaded library copy.

### 3. Class and method resolution

Using `il2cpp_class_from_name` (image name from `Il2CppImage::name` at image+0, where
assemblies come from `domain_get_assemblies` and `Il2CppAssembly::image` is at
assembly+0), the helper resolves UnityEngine `Material`, `Shader`, `Renderer`,
`GameObject`, `Resources`, `Component`, `Transform`, `Physics` (in
`UnityEngine.PhysicsModule.dll`, found by searching all images), `LayerMask`, plus
`_CombatMaster.Client.dll!GameClient` and `_CombatMaster.Battle.dll!PlayerRoot`.

**Overload trap:** `il2cpp_class_get_method_from_name(klass, "SetColor", 2)` returns
the first overload with that name and arity, which can be
`SetColor(int nameID, Color)` instead of `SetColor(string name, Color)`. Passing a
managed string pointer to the `int` overload silently sets an unknown property ID
and leaves `_Color` white (vertex colours then show as magenta/black). The helper
walks the raw `MethodInfo` table (`klass+0x48`, count `u16` at `+0x120`, stride 8,
name `+0x18`, param count `+0x52`, param type array `+0x30`) and selects overloads
whose first parameter has IL2CPP type kind `0x0e` (string). `Physics.Linecast` is
similarly selected at parameter index 2 kind `0x08` (`int layerMask`) to avoid the
`out RaycastHit` overloads.

### 4. Materials and rendering through walls

Materials are built on the main thread from `Shader.Find("Hidden/Internal-Colored")`
(with `get_isSupported` verified) using `object_new(Material)` + `.ctor(Shader)`:

- red `_Color = (1.00, 0.08, 0.08, 1.00)` for parts behind geometry;
- green `_Color = (0.00, 1.00, 0.00, 1.00)` for parts in line of sight;
- explicit render state: `_SrcBlend = 1` (One), `_DstBlend = 0` (Zero), `_Cull = 0`
  (Off), `_ZBias = 0`, `_ZTest = 8` (`CompareFunction.Always`), `_ZWrite = 0`, set
  with both `SetInt(string,int)` and `SetFloat(string,float)`;
- `set_renderQueue(4000)` so the material is drawn in the overlay queue **after**
  opaque walls. Without the high queue, depth testing is bypassed but later-drawn
  opaque geometry still overwrites the silhouette.

Colour and render state are read back from each material at runtime, e.g.:

```
GetColor(_Color)=(1.00,0.08,0.08,1.00)
state: _ZTest=8 _ZWrite=0 _Cull=0 _SrcBlend=1 _DstBlend=0 queue=4000
```

A controlled test (camera-parented opaque black cube in front of a target cube with
this material) confirmed the target is drawn over the occluder; `URP/Unlit` does not
honour `_ZTest` and stayed hidden.

`Renderer.SetPropertyBlock` is not present in this build (the method table has no
property-block methods), so it cannot be used. Native code holds raw pointers that
the GC does not scan, and the managed `sharedMaterials` arrays do **not** keep a
runtime-created Material wrapper alive on their own. Runtime-created materials are
therefore rooted with strong `il2cpp_gchandle_new(obj, false)` handles (slot 120),
and the Renderer `System.Type` is rooted once at resolve. The two colour materials
are rebuilt on the first tick of every match (inside the match scene), rooted for
that match, and the previous match's material handles are released with
`il2cpp_gchandle_free` (slot 123). Rebuilding at match start is required: a material
built with `Shader.Find` while sitting in the menu did not survive the menu→match
scene transition — renderers fell back to Unity's magenta error shader even though
the managed material object was still alive and rooted.

Other managed wrappers are rooted too: the `Renderer[]` returned by
`Resources.FindObjectsOfTypeAll` is rooted until the next snapshot, and every saved
original Material wrapper is rooted while its renderer carries a CHAMS material.
Without those roots a GC cycle during a mapping refresh could finalize the cached
wrappers, making the mapping drop to zero and the helper restore/disable all CHAMS.

### 5. Player → renderers

1. Read `PlayerRoot.static_fields` (`klass+0xB8`) → `AllPlayers` at `+0x18`
   (`List<PlayerRoot>`, `_items` at `+0x10`, `_size` at `+0x18`, array data `+0x20`)
   and `MyPlayer` at `+0x08`.
2. Validate every entry: pointer aligned, `klass == PlayerRoot`, and
   `m_CachedPtr` (`+0x10`) non-null. The list is re-read every tick so destroyed or
   stale objects are never used after a match ends.
3. Discover renderers with
   `Resources.FindObjectsOfTypeAll(typeof(Renderer))`, keeping only objects on
   actor layers: `14 Player`, `15 PlayerRagdoll`, `17 PlayerWeapon`,
   `18 PlayerObstacle`, `19 Actor`. The visible third-person character body mesh
   uses `15 PlayerRagdoll` even while its owner is alive (weapons/attachments use
   `17 PlayerWeapon`), so layer 15 must stay in the filter; dead ragdolls are
   filtered by health instead. The visible character/weapon meshes are **not**
   children of `PlayerRoot`'s GameObject, so `GetComponentsInChildren` misses them;
   and keeping only actor layers prevents world geometry near a player from being
   painted (which had filled the screen red).
4. Filter dead players: read `PlayerRoot._playerHealth` at `+0xB8`, then
   `PlayerHealth._lastKnowHealth` at `+0xD0` (i32; `0` while dead/respawning).
   Missing or implausible values are treated as alive so a read failure never hides
   a live player. Dead players are shown as `D` in `apply pass` and are not
   coloured.
5. Map each kept renderer to a player by world position: nearest `PlayerRoot` within
   1.8 m horizontally and 2.8 m vertically (2.8 m / 3.4 m for dead players, so a
   corpse stays attributed to its dead owner). Unspawned players at `(0,0,0)` are
   ignored. The local player is kept in the mapping so its own parts are attributed
   to it and skipped, never to a nearby enemy. Renderers owned by dead players are
   dropped from the mapping. The mapping is rebuilt when the player list changes,
   every 300 ticks, or every 60 ticks while a spawned live player has fewer than 5
   mapped parts (e.g. right after respawning or swapping weapons). A remap preserves
   previously mapped renderers for owners that are still alive if a transient
   position glitch omits them from the new snapshot, so CHAMS does not vanish during
   remaps; renderers of dead/removed owners are restored. The previous `Renderer[]`
   snapshot stays rooted until this restore/merge step finishes. Destroyed objects
   (`m_CachedPtr == 0`) are skipped when snapshotting and when applying materials.
6. Apply the part material by replacing **every** slot of
   `Renderer.sharedMaterials` (falling back to `sharedMaterial`). Character meshes
   are multi-submesh; setting only slot 0 leaves the rest with the original
   materials. Before the first overwrite the helper stores the renderer's original
   material pointers and puts them back when the owner dies, when the renderer
   drops out of the mapping, or when the match ends — so a corpse/ragdoll that
   reuses the body renderers is restored and the death camera stays clean. Restore
   only replaces a slot that still holds one of our two materials and whose saved
   original is still alive, so game-side swaps are never clobbered. A
   `HashMap<renderer, material>` avoids re-invoking when nothing changed; the map
   is cleared every 450 ticks to recover from game-side material resets.

### 6. Per-part visibility (green in sight / red occluded)

Camera position comes from the local player's `_cameraController` (`PlayerRoot+0x48`)
at `CameraController._targetPos` (`+0x1F0`). Player position is
`PlayerRoot._lastMyPositionSpectatorHeard` (`+0x110`).

For each mapped renderer, read `Renderer.get_bounds()` (world centre `+0x10`, extents
`+0x1C`) and test five points: centre, top/bottom (`±0.5 * extent.y`) and
left/right (`±0.6 * extent.x`). Each point is tested with
`Physics.Linecast(camera, sample, envMask, QueryTriggerInteraction.UseGlobal)`; if
any sample is unobstructed the part gets the green material, otherwise the red
through-wall material. If bounds are unusable the helper falls back to a single point
1 m above the renderer transform.

Each renderer is re-evaluated every 10 ticks (spread across ticks so the cost is
amortised). Visibility is debounced per renderer with hysteresis: two consecutive
agreeing samples are needed to flip either way (two clear samples turn it green, two
blocked samples turn it red), which prevents edge/cover flicker.

The raycast mask must exclude player/actor layers or the ray hits the target's own
colliders. `CombatMaster.LayerMasks` fields are compile-time constants (`static_fields`
is null), so the helper queries `UnityEngine.LayerMask.LayerToName(0..31)` once on the
main thread and builds the mask from the world layers:

```
0=Default, 1=TransparentFX, 2=Ignore Raycast, 3=FPSParticles, 4=Water, 5=UI,
6=FPSParachute, 7=FPSWatchface, 8=BulletWhizz, 9=FPSHands, 10=DropWeapon, 11=UI3D,
12=FrontUI, 13=FPSLensHole, 14=Player, 15=PlayerRagdoll, 16=ClimbingColl,
17=PlayerWeapon, 18=PlayerObstacle, 19=Actor, 20–22=*DistanceCulling,
23=Platforms, 24=PlatformsActor, 29=PomImpostorsMixed, 30=PomImpostors,
31=TriggerHittableSurface
```

Occluder whitelist: `Default`, `ClimbingColl`, `Platforms`, `PlatformsActor`,
`TriggerHittableSurface` → mask `0x81810001` (the same value is the fallback if the
probe fails).

### 7. Extra live features driven by control files

`chams/src/cheats.rs` reads two toggle files on the main thread and the tick applies
them through `Cheats` state (no restart needed):

- **Canted ADS** (`/tmp/cmaim_canted_ads`): inline-patches the two displacement bytes
  in `PlayerArming.OnAdsInput` that store into `IsWantAdsInput` (`+0x580`) and
  `IsWantCantedAdsInput` (`+0x581`), so holding normal ADS drives the canted-ADS flag
  (gun sideways). Unset restores the original bytes.
- **Wireframe mode** (`/tmp/cmaim_chams_wireframe`): converts readable mapped
  player `SkinnedMeshRenderer.sharedMesh` / `MeshFilter.sharedMesh` submeshes from
  triangle topology to `MeshTopology.Lines` (Unity enum value `3`; note `2` is
  `Quads`, which silently garbage-ifies the index buffer). Each triangle `(a, b, c)`
  becomes the three line indices `(a, b, b, c, c, a)`; original triangle arrays are
  GC-rooted and restored when the toggle is turned off or the match ends. Non-readable
  meshes are skipped up front (`Mesh.isReadable`), because Unity's `GetTriangles`
  returns an empty array and `SetIndices` is a silent no-op for them — the player body
  meshes in this build are non-readable, so wireframe mode does not render them.

The helper also publishes live state for the external overlay/aimbot (`cmaim`):

- `/tmp/cm_camera_state.txt` — real render Camera pose (`pos/fwd/up/right/fov`)
- `/tmp/cm_players_state.txt` — `player <root> <x> <y> <z> <local> <alive>` actual
  Transform positions
- `/tmp/cm_player_bounds.txt` — `bounds <hex root> <ymin> <ymax>` aggregated rendered
  body vertical bounds (used for crouch-aware aim areas)

`chams/src/hook.rs` additionally installs the inline `GetRandomSpreadDirection`
silent-aim hook (see `docs/ESP_AIMBOT.md`) on first resolve.

## Build and test

```sh
make build      # cargo build --release in repo root, chams/, overlay/ and cmaim/
make test       # cargo test in repo root (7 cmread), chams/ (13 chams), overlay/ (6) and cmaim/ (24)
make lint       # cargo clippy --all-targets -- -D warnings in all four crates
make fmt-check  # cargo fmt --check in all four crates
```

## Usage

`~/cm.sh` builds the helper if stale, launches Combat Master on display `:0` (or
attaches to a running process), and loads the library via `gdb`:

```sh
~/cm.sh
```

Manual equivalent (needs root while `kernel.yama.ptrace_scope=1`):

```sh
PID=$(tr -d '\0' < "$HOME/.local/share/Steam/steamapps/common/Combat Master/unity.lock")
sudo gdb -p "$PID" -batch \
  -ex 'set pagination off' \
  -ex 'call (void*)dlopen("/home/reich/Projects/cm-research/chams/target/release/libcmchams.so", 2)' \
  -ex detach
tail -f /tmp/cmchams.log
```

Note: `dlopen` of the same path in the same process returns the cached library and
does not rerun the constructor; copy the `.so` to a new filename before re-injecting
a rebuilt helper into the same process.

The log reports bootstrap results (`api table signature validated`, `resolved`,
`hook installed`, `materials ready`), layer probe, renderer mapping and `apply pass`
summaries. In `apply pass`, `L` = local player (skipped), `D` = dead player (ragdoll,
skipped), `G<n>/R<n>` = number of that player's parts currently green (in sight) /
red (occluded), `n` = total mapped parts:

```
[cmchams] mapped renderers: scene=... players=[0:73 1:2 ...]
[cmchams] apply pass (new=...): 0:L | 1:G12/R190 n=202 | 2:D ...
```

Restart the game to remove the helper; no game files are modified.

## Live validation

Validated live on `2026-12-29/30` against Combat Master `6000.3.29f1` on display
`:0`:

- **Bootstrap/API:** table signature validated (all 17 checked slots), 160 managed
  images, `Shader.Find("Hidden/Internal-Colored") -> supported=true`; material
  read-backs: red `(1.00,0.08,0.08,1.00)`, green `(0.00,1.00,0.00,1.00)`,
  state `_ZTest=8 _ZWrite=0 _Cull=0 _SrcBlend=1 _DstBlend=0 queue=4000`.
- **Per-match materials:** `match start: rebuilding CHAMS materials` followed by
  `materials ready: ... handles=(0x7f... ,0x7f...)`; fresh materials are created on
  the first match tick and reused until the next match starts.
- **Match capture (PID `11512`, Hangar X-87 Deathmatch):** 30 one-second frame grabs
  over a live 6-player match. Log samples include
  `apply pass (new=134): 0:L | 1:G0/R0 n=0 | 2:G0/R0 n=0 | 3:G48/R86 n=134 | 4:G0/R0 n=0 | 5:G0/R0 n=0`
  and
  `apply pass (new=285): 0:L | 1:G0/R0 n=0 | 2:D | 3:G3/R140 n=143 | 4:G0/R0 n=0 | 5:G58/R84 n=142`.
  Captured frames show solid `#00FF00` in-sight player silhouettes (e.g. enemy in a
  doorway) and `#FF1414` through-wall silhouettes (enemy behind a wall/container),
  with **0 magenta pixels** across all 30 frames; the local player and corpse
  stayed uncoloured.
- **Dead players:** health-0 players show as `D` in `apply pass`; their renderers
  are left/restored to original materials (corpses and death camera stayed clean).
- **Mapping stability (PID `15762`):** with the `Renderer[]`, original-material and
  per-match material GC roots in place (`il2cpp_gchandle_new`/`free`), repeated
  remaps kept stable renderer counts (e.g.
  `mapped renderers: scene=1118 players=[0:0 1:292 2:139 3:0 4:0 5:144]`) instead
  of dropping to zero; visibility transitions are gradual under the two-sample
  hysteresis (e.g. `1:G267/R16` → `1:G151/R141` → `1:G95/R197`).

## Issues found and fixed during development

- calling `Shader.Find` from a worker thread aborted the game (`Graphics device is
  null`) — moved all Unity calls to a `GameClient.Update` main-thread trampoline;
- wrong table slots (`il2cpp_domain_get` etc.) crashed the process — replaced guesses
  with the verified slot→RVA checks above;
- `SetColor` resolving the `int nameID` overload left `_Color` white (magenta
  vertex-colour patches) — select the `string` overload by parameter type kind;
- default shader state was not enough for reliable through-wall rendering — set
  blend/cull/ZWrite/ZTest/queue explicitly and verify the values with `Material.Get*`
  read-backs;
- `GetComponentsInChildren` under `PlayerRoot` did not find the visible
  character/weapon meshes — switched to `Resources.FindObjectsOfTypeAll(Renderer)`,
  actor-layer filter and position mapping;
- setting only `sharedMaterial` left multi-submesh parts unchanged — replace every
  slot of `sharedMaterials`;
- runtime-created materials rendered magenta in matches when they were created while
  sitting in the menu, even when GC-rooted — the menu-scene material did not survive
  the scene transition; create fresh materials on the first tick of each match and
  root them (and the Renderer `Type`) with `il2cpp_gchandle_new` (slot 120,
  pointer-sized handle returned in `RAX`) so GC cannot finalize them during the
  match;
- colouring all scene renderers near a player painted world geometry (whole screen
  red) — restrict to actor layers and never colour the local player;
- layer 15 (`PlayerRagdoll`) carries the live body mesh too, so excluding it left
  only weapons coloured; keeping it and filtering dead owners by
  `PlayerHealth._lastKnowHealth == 0`, plus restoring original materials on death,
  gives live-body CHAMS without painting corpses;
- cached managed `Renderer`/`Transform` wrapper pointers in Rust state were not
  GC-rooted; a GC during a remap could invalidate them, drop the whole mapping and
  restore/disable all CHAMS — root the `Renderer[]` snapshot and saved original
  Material wrappers, fetch transforms transiently, and keep the previous snapshot
  alive through the remap merge;
- visibility could flicker green/red at cover edges with immediate-red debounce —
  require two consecutive agreeing samples in both directions;
- default raycast mask hit the target's own colliders — whitelist world layers from
  `LayerToName`;
- per-player visibility made the whole model one colour — visibility is now evaluated
  per Renderer bounds so parts in sight are green and occluded parts are red;
- wireframe conversion passed `MeshTopology` value `2` (`Quads`) to `Mesh.SetIndices`,
  so the line index buffer was interpreted as quads and the wireframe did not render —
  corrected to `MESH_TOPOLOGY_LINES = 3` with a unit test asserting the enum values
  and the triangle→line expansion;
- wireframe conversion still could not affect the player body: Unity gates
  `Mesh.GetTriangles` / `Mesh.SetIndices` on `canAccess` (`Mesh.isReadable`), and
  Combat Master player body meshes report `isReadable=0` — `GetTriangles` returns an
  empty `Int32[]` and `SetIndices` silently no-ops, so the earlier "N submeshes
  converted" log overstated success. `wireframe_enable` now checks `isReadable` first,
  counts unreadable meshes separately and logs `chams wireframe: no convertible mesh
  (renderers=…, unreadable=…)` instead of claiming a conversion. Wireframe mode only
  converts readable meshes; the player body requires Read/Write enabled in import
  settings, which this build does not have.

## Limitations

- All offsets, RVAs, table slots and layer names are for the current Combat Master
  Linux build (`6000.3.29f1`). A game update requires re-verifying the table map.
- `PlayerRoot.Update`/`GameClient.Update` hooking relies on IL2CPP calling through
  `MethodInfo` pointers; if a future build caches vtable entries elsewhere the hook
  must be reworked (e.g. inline patch of the native method).
- Renderer→player mapping is positional (1.8 m horizontal / 2.8 m vertical). A
  dropped actor-layer object near a player can be mapped to that player, and a newly
  spawned/replaced part is picked up at the next mapping refresh (≤60 ticks when a
  player has fewer than 5 parts, otherwise ≤300 ticks).
- Visibility is per Renderer mesh part, not per pixel: a part with any unobstructed
  bounds sample is green even if another portion of the same part is behind an edge.
- The occlusion whitelist is name-based (`Default`, `ClimbingColl`, `Platforms`,
  `PlatformsActor`, `TriggerHittableSurface`). New maps or layers may need updates.
- For private study / documentation of a game you own; not for competitive online
  use where prohibited by the game's rules.
