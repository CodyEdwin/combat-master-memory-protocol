# CHAMS module (`chams/`)

`chams` is an optional, in-process companion to the read-only `cmread` toolkit. It
colours live player models through walls.

Two modes are available (selected at load time):

- **Classic mode (default):** every non-local player is bright red (`#FF1414`)
  through walls. This is the minimal, most reliable mode.
- **Visibility mode:** enabled by writing `visibility` to `/tmp/cmchams_mode` before
  loading the library. Occluded enemies are red, occluded teammates are blue
  (`#1A80FF`, team modes only), and any player with a body part in line of sight is
  bright green (`#00FF00`).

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
chams/src/materials.rs  Hidden/Internal-Colored material factory (colour, ZTest, renderQueue, GC roots)
chams/src/chams.rs      player discovery, team + line-of-sight classification, renderer application
chams/src/hook.rs       main-thread trampoline on a per-frame Update MethodInfo
chams/src/log.rs        minimal append-only file logger
```

`cargo test` covers the pure parts: API table verification, slot coverage, managed
string decoding, team classification and visibility→material choice.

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
| 120 | `il2cpp_gchandle_new` | `0x35dfc70` | strong roots for materials/Type |
| 158 | `il2cpp_object_new` | `0x35dfff0` | allocates the Material wrapper |
| 168 | `il2cpp_runtime_invoke` | `0x35e00b0` | `(method, obj, params, exc)` |
| 176 | `il2cpp_string_new` | `0x35e0120` | managed strings / property names |
| 183 | `il2cpp_thread_attach` | `0x35e0190` | attaches the bootstrap thread |
| 195 | `il2cpp_type_get_object` | `0x35e0270` | System.Type for Renderer |

Slot numbers differ from the header because GameAssembly lays wrappers out in a
build-specific order (for example `il2cpp_class_from_name` is at slot 36, while slot
34 is a type-hierarchy comparison) and the profiler wrappers are omitted from the
table. Every slot in `API_CHECKS` (including the checked-only ones) is verified
before use.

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
`GameObject`, `Physics` (in `UnityEngine.PhysicsModule.dll`, found by searching all
images), `LayerMask`, plus `_CombatMaster.Client.dll!GameClient` and
`_CombatMaster.Battle.dll!PlayerRoot`.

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

- `_Color` set to the role colour (verified on-device with `Material.GetColor`);
- explicit render state: `_SrcBlend = 1` (One), `_DstBlend = 0` (Zero), `_Cull = 0`
  (Off), `_ZBias = 0`, `_ZTest = 8` (`CompareFunction.Always`), `_ZWrite = 0`, set
  with both `SetInt(string,int)` and `SetFloat(string,float)`;
- `set_renderQueue(4000)` so the material is drawn in the overlay queue **after**
  opaque walls. Without the high queue, depth testing is bypassed but later-drawn
  opaque geometry still overwrites the silhouette.

Both colour and render state are read back from the material at runtime, e.g.:

```
GetColor(_Color)=(1.00,0.08,0.08,1.00)
state: _ZTest=8 _ZWrite=0 _Cull=0 _SrcBlend=1 _DstBlend=0 queue=4000
```

Before assigning the material the helper calls
`Renderer.SetPropertyBlock(null)` for each renderer. Per-renderer
`MaterialPropertyBlock` overrides (used by the game for character effects) can
override `_Color` and other shader properties on the replacement material and were
the cause of models rendering magenta with the game's original colours instead of
the flat CHAMS colour.

Native code holds raw `Il2CppObject*` pointers, which the GC does not scan. The three
materials and the `System.Type` for `Renderer` are rooted with
`il2cpp_gchandle_new(obj, 0)` so they survive match transitions and GC cycles.
Without roots, a later match can dereference freed materials.

### 5. Player → renderers

1. Read `PlayerRoot.static_fields` (`klass+0xB8`) → `AllPlayers` at `+0x18`
   (`List<PlayerRoot>`, `_items` at `+0x10`, `_size` at `+0x18`, array data `+0x20`)
   and `MyPlayer` at `+0x08`.
2. Validate every entry: pointer aligned, `klass == PlayerRoot`, and
   `m_CachedPtr` (`+0x10`) non-null. The list is re-read every tick so destroyed or
   stale objects are never used after a match ends.
3. For each non-local player, call
   `Component.get_gameObject()` then `GameObject.GetComponentsInChildren(typeof(Renderer), true)`
   (single-arg overload as fallback). The returned array gives all Renderer objects
   under that player's GameObject (~100–240 including character/gear renderers).
4. Team: call `PlayerRoot.get_TeamId()` (returns boxed `Int32`). In FFA each player
   gets a different id (or all share one), so all non-local players are enemies; in
   team modes players whose team id equals the local player's are teammates (blue).
5. Apply the chosen material with `Renderer.set_sharedMaterial(Material)`. A
   `HashMap<renderer, material>` avoids re-invoking when nothing changed; the map is
   cleared every ~6 s to recover from game-side material resets.

### 6. Visibility (green in sight / red occluded)

Camera position comes from the local player's `_cameraController` (`PlayerRoot+0x48`)
at `CameraController._targetPos` (`+0x1F0`). Player position is
`PlayerRoot._lastMyPositionSpectatorHeard` (`+0x110`).

Four body sample heights are tested (`+0.2, +0.7, +1.2, +1.7` m) with
`Physics.Linecast(camera, sample, envMask, QueryTriggerInteraction.UseGlobal)`.
If any sample is unobstructed the player is in sight (green); otherwise occluded
(red enemy / blue teammate). Visibility is debounced (two consecutive samples to
flip) to avoid flicker.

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

## Build and test

```sh
make build      # cargo build --release in repo root and chams/
make test       # cargo test in repo root and chams/ (offline tests)
make lint       # cargo clippy --all-targets -- -D warnings in both crates
```

## Usage

Start the game, then load the library into the running process (needs root while
`kernel.yama.ptrace_scope=1`):

```sh
PID=$(tr -d '\0' < "$HOME/.local/share/Steam/steamapps/common/Combat Master/unity.lock")
sudo gdb -p "$PID" -batch \
  -ex 'set pagination off' \
  -ex 'call (void*)dlopen("/home/reich/Projects/cm-research/chams/target/release/libcmchams.so", 2)' \
  -ex detach
tail -f /tmp/cmchams.log
```

The log reports bootstrap results (`api table signature validated`, `resolved`,
`hook installed`, `materials ready`), the mode, and `apply pass` summaries. In
classic mode `R` = red through-wall, `L` = local player (skipped); in visibility
mode `E` = occluded enemy (red), `T` = occluded teammate (blue), `V` = in sight
(green), `L` = local.

Restart the game to remove the helper; no game files are modified.

### Manual verification from the log

```
[cmchams] api table signature validated
[cmchams] resolved: PlayerRoot=... Renderer=... Physics=... GameClient=...
[cmchams] material ... GetColor(_Color)=(1.00,0.08,0.08,1.00)
[cmchams] materials ready: enemy(red)=... team(blue)=... visible(green)=...
[cmchams] hook installed on Update MethodInfo=...
[cmchams] tick: players=0 mode=classic-red
[cmchams] apply pass (new=917): 0:L | 1:R n=169 | 2:R n=214 | ...
```

## Live validation (2026-12-29)

Observed on the running game (Steam Linux Runtime, display `:0`, Vulkan):

| check | observed |
|---|---|
| API table | 16 RVA checks passed (`api table signature validated`); `images=160` |
| class lookup | UnityEngine `Shader`, `Material`, `Renderer`, `GameObject`, `Physics`, `LayerMask`, plus `GameClient` and `PlayerRoot` resolved |
| shader | `Shader.Find("Hidden/Internal-Colored") -> supported=true` |
| material colours | `GetColor("_Color")` read back red `(1.00,0.08,0.08,1.00)`, blue `(0.10,0.50,1.00,1.00)`, green `(0.00,1.00,0.00,1.00)` |
| material state | `state: _ZTest=8 _ZWrite=0 _Cull=0 _SrcBlend=1 _DstBlend=0 queue=4000` read back on all three materials |
| renderer discovery | 5–9 players × 95–283 renderers each via `GameObject.GetComponentsInChildren(Renderer, true)`; `get_sharedMaterial` read back the assigned material pointer |
| team ids | `PlayerRoot.get_TeamId()` → boxed `Int32` (e.g. `1`); FFA gives each player a distinct id, team modes share ids |
| layer probe | `LayerMask.LayerToName(0..31)` returned 27 named layers; occluder mask built as `0x81810001` |
| visibility | `Physics.Linecast` logged `blocked=[true,...]` for occluded players and `raw=true` for players in sight; summaries switched between `E` (red) and `V` (green) |
| stability | survived multiple live matches and match end/start transitions; no crash with GC-rooted materials and validated player pointers |
| classic mode | live session (PID 59418, BR match): `mode=classic-red`, `apply pass` listed 29 non-local players × 113–280 renderers, and a frame grab shows a solid `#FF1414` player silhouette behind cover with no magenta fallback |

Early failures found and fixed during validation:

- calling `Shader.Find` from a worker thread aborted the game (`Graphics device is null`) — moved all Unity calls to a `GameClient.Update` main-thread trampoline;
- wrong table slots (`il2cpp_domain_get` etc.) crashed the process — replaced guesses with the verified slot→RVA checks above;
- `SetColor` resolving the `int nameID` overload left `_Color` white (magenta vertex-colour patches) — select the `string` overload by parameter type kind;
- per-renderer `MaterialPropertyBlock` overrides kept the magenta/original look and blocked the flat colour after swapping materials — call `Renderer.SetPropertyBlock(null)` before assigning the CHAMS material;
- default shader state was not enough for reliable through-wall rendering — set blend/cull/ZWrite/ZTest/queue explicitly and verify the values with `Material.Get*` read-backs;
- stale player pointers / unrooted materials crashed across match transitions — fresh validated list reads + `gchandle_new` roots;
- default raycast mask hit the target's own colliders — whitelist world layers from `LayerToName`.

## Limitations

- All offsets, RVAs, table slots and layer names are for the current Combat Master
  Linux build (`6000.3.29f1`). A game update requires re-verifying the table map.
- `PlayerRoot.Update`/`GameClient.Update` hooking relies on IL2CPP calling through
  `MethodInfo` pointers; if a future build caches vtable entries elsewhere the hook
  must be reworked (e.g. inline patch of the native method).
- Renderer discovery colours every Renderer under a player's GameObject, including
  weapon/gear parts; this is intentional for full silhouettes.
- The occlusion whitelist is name-based (`Default`, `ClimbingColl`, `Platforms`,
  `PlatformsActor`, `TriggerHittableSurface`). New maps or layers may need updates.
- For private study / documentation of a game you own; not for competitive online
  use where prohibited by the game's rules.
