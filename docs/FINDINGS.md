# Findings — Combat Master (Unity 6000.3.29f1, IL2CPP, Linux x64)

All layouts below were recovered from a live process with `cmread` and were checked
against the runtime by following pointers and comparing field values across states
(menu → match, alive → dead → respawn). Addresses from the dump snapshots are
process-specific; **offsets** are stable for this build.

## Environment

- Unity `6000.3.29f1`, IL2CPP metadata v39.
- `GameAssembly.so` is stripped; dynamic exports are only `il2cpp_init`,
  `il2cpp_init_utf16`, profiler callbacks and `__start_il2cpp` / `__stop_il2cpp`.
- `CombatMaster_Data/il2cpp_data/Metadata/global-metadata.dat` **does not exist on disk**.
  The runtime metadata is still present in process memory.
- Game runs under Steam Linux Runtime (`pressure-vessel`); `/proc/<pid>/maps` shows
  `CombatMaster.x86_64`, `UnityPlayer.so`, `GameAssembly.so` and plugins.
- `kernel.yama.ptrace_scope = 1`, so `/proc/<pid>/mem` must be opened as root.

## Module table (example live run)

```
source: live pid=30436
0x0000000000200000      16384  ... CombatMaster.x86_64
0x00007f8913600000  210427904  ... GameAssembly.so
0x00007f89c6a00000   52719616  ... UnityPlayer.so
modules: 143 shown / 143 total
```

Bases are ASLR-random per launch; the tool computes them from `/proc/<pid>/maps` each run.

## IL2CPP class metadata (in-memory, Unity 6000.3)

There is no metadata file to parse, so `cmread` recovers the runtime `Il2CppClass`
structures directly. **The 6000.3 layout is not identical to the public 6000.0 header**
(notably `name`, `parent`, `fields` moved). Verified offsets (64-bit):

| field | offset | notes |
|---|---:|---|
| `image` (`Il2CppImage*`) | 0x00 | image name C string at `*(image)` e.g. `UnityEngine.CoreModule.dll`, `_CombatMaster.Battle.dll` |
| `namespaze` (`const char*`) | 0x18 | e.g. `"UnityEngine"`, `"CombatMaster.Battle.Gameplay.Player"` |
| `byval_arg` (`Il2CppType`, 16 B) | 0x20 | data u64 @+0x20; attrs:u16/type:u8/... @+0x28; type `0x12`=class, `0x11`=valuetype |
| `this_arg` (`Il2CppType`, 16 B) | 0x30 | byref bit set |
| `element_class` (`Il2CppClass*`) | 0x40 | `== self` for non-enum classes |
| `castClass` (`Il2CppClass*`) | 0x48 | |
| `parent` (`Il2CppClass*`) | 0x50 | verified `MonoBehaviour` → `Behaviour` → `Component` |
| `name` (`const char*`) | 0x58 | e.g. `"MonoBehaviour"`, `"Behaviour"`, `"PlayerRoot"` |
| `typeMetadataHandle` | 0x68 | same pointer as `byval_arg.data` for type definitions |
| `klass` (`Il2CppClass*`) | 0x78 | `== self` |
| `fields` (`FieldInfo*` array) | 0x98 | populated on class init (`0` until then) |
| `static_fields` (`void*` block) | 0xB8 | static field storage block |
| `instance_size` (`u32`) | 0xF8 | e.g. `MonoBehaviour` 0x20, `PlayerRoot` 0x290+ |
| `flags` / `token` (`u32`) | 0x118 / 0x11C | e.g. `0x00100001` / `0x0200018d` |
| counts (`u16[8]`) | 0x120 | method, property, **field** (0x124), event, nested, vtable, interfaces, interfaceOffsets |
| `initialized` bitfield | 0x135 | class-init state |
| `vtable` | 0x138 | `VirtualInvokeData[vtable_count]` |

Class scanning: for every read/write mapping, find aligned qwords at `A` such that
`*(A) == A - 0x78` (`klass == self`) and `*(A - 0x38) == A - 0x78`
(`element_class == self`), then validate the two C strings and resolve `image`.

Observed: `classes scanned: 46626` live; 33,414 in an offline menu-era dump.
`MonoBehaviour` was confirmed at runtime by name/namespace and parent chain.

## FieldInfo layout (stride 0x20)

| offset | type | meaning |
|---:|---|---|
| 0x00 | `i32` | field offset (instance offset from object base incl. 0x10 object header; for static fields, byte offset into `static_fields` block) |
| 0x04 | `u32` | metadata token (`0x04xxxxxx` = Field table) |
| 0x08 | `Il2CppType*` | field type; attrs = `*(u32*)(type+8) & 0xffff`, kind = `(*(u32*)(type+8)>>16)&0xff` |
| 0x10 | `Il2CppClass*` | declaring class (matches the owning class) |
| 0x18 | `const char*` | field name |

`FIELD_ATTRIBUTE_STATIC (0x0010)` in the type attrs marks static fields.
Verified on `System.String` (`_stringLength` at 0x10, `_firstChar` at 0x14, `Empty`
static; 7 fields), `CombatMaster.Game` (10 fields), `GameClient` (29 fields),
`PlayerRoot`, `PlayerHealth`, `PlayerMovement`, `CameraController`, `PlayerAI`,
`ActorHealth`, `ActorRoot`, `ActorCharacter`.

## Game object roots and pointer chains

### Static roots

| root | where | notes |
|---|---|---|
| `PlayerRoot.MyPlayer` | `PlayerRoot.static_fields + 0x08` | local `PlayerRoot*` (changes when the player object respawns/recreates) |
| `PlayerRoot.AllPlayers` | `PlayerRoot.static_fields + 0x18` | `List<PlayerRoot>` of active players |
| `BaseGameModeSystem.Ref` | `BaseGameModeSystem.static_fields + 0x00` | live game-mode system; its class name gives the mode (`DMGameModeSystem`, `KCGameModeSystem`, `TDMGameModeSystem`, ...) |
| `CombatMaster.Client.GameClient._ref` | `GameClient.static_fields + 0x00` | live `GameClient` singleton |
| `CombatMaster.Game._ref` | `Game.static_fields + 0x00` | same live object as `GameClient._ref` |

`System.Collections.Generic.List<T>` layout used: `_items` (array) @0x10,
`_size` (i32) @0x18. Array length @0x18, elements start @0x20 (8-byte pointers for ref types).

Matches observed with 10 players (`AllPlayers._size == 10`).

### PlayerRoot instance fields (`CombatMaster.Battle.Gameplay.Player.PlayerRoot`, `_CombatMaster.Battle.dll`)

| offset | field | notes |
|---:|---|---|
| 0x48 | `_cameraController` | local `CameraController*` |
| 0x50 | `_bodyHitbox` | `Photon.Bolt.LagCompensation.BoltHitbox` (bolt.dll); static local-space descriptor, see below |
| 0x58 | `_headHitbox` | `Photon.Bolt.LagCompensation.BoltHitbox` (bolt.dll); static local-space descriptor, see below |
| 0x90 | `_boltHitboxBody` | `Photon.Bolt.LagCompensation.BoltHitboxBody`; `_hitboxes` (`BoltHitbox[]` @0x30) holds the same two objects |
| 0xB0 | `_playerMovement` | `PlayerMovement*` |
| 0xB8 | `_playerHealth` | `PlayerHealth*` |
| 0xC8 | `_playerAI` | `PlayerAI*` |
| 0x108 | `IsOwner` | bool |
| 0x109 | `HasControl` | bool |
| 0x110 | `_lastMyPositionSpectatorHeard` | `Vector3` world position; updated for all players (0 until spawned/known) |
| 0x132 | `<IsRealPlayer>k__BackingField` | bool (local/human true, bots false in observations) |
| 0x150 | `_cachedPlayerData` | `Photon.Bolt.NetPlayerData*` state handle (used for team lookup) |
| 0x158 | `_cachedNetworkId` | `NetworkId` { u32 Connection @0, u32 Entity @4 } |

## Decoded structs (observed live)

### Position

`PlayerRoot + 0x110` (`_lastMyPositionSpectatorHeard`) is a `Vector3` (3×f32, x/y/z).
It updates as the player moves. Local player samples in one match:

```
(29.127, -2.292, -21.309) → (35.097, -5.916, -46.070)
→ (16.530, -0.255, 20.243) → (-13.342, -5.399, -54.055)
```

while local `Velocity` was non-zero (`(0.044, 0.000, -0.112)` etc.).

`PlayerMovement` also contains `_lastExecuteResultWorldPosition` @0x1F0 (Vector3) which was
zero in our runs (engine kinematic character controller field not used for network players),
and `CameraController._targetPos` @0x1F0 (camera target, not player position).

### Health / armor

`PlayerHealth` (via `PlayerRoot._playerHealth`):

| offset | field | type |
|---:|---|---|
| 0xCC | `_lastKnowArmor` | i32 |
| 0xD0 | `_lastKnowHealth` | i32 |
| 0xDC | `_resurrectTime` | f32 |
| 0xE0 | `_accumulativeHealth` | f32 |
| 0x110 | `<LastKillerPosition>k__BackingField` | Vector3 |

`ActorHealth` (actors): `_lastKnowHealth` @0x40.

Observed in KC match: `_lastKnowHealth` values `100, 100, 0, 37, 100, 100` across 6 players;
local player returned to `0` while dead/respawning and `100` after respawn. In a later
Deathmatch match alive players read `30` and dead players `0` (mode-dependent max HP).

### Team

- FFA modes (`DMGameModeSystem`, BR/TUT/Workout): reported as `ffa` by `cmread`.
- Team modes: the active scoreboard object holds `List<NetPlayerData>` per team:
  - `KcScoreboard` / `TdmScoreboard` / `SNDScoreBoard` / `CTFScoreBoard`:
    `_myPlayer` @0x40, `_bluePlayers` @0x48, `_redPlayers` @0x50.
  - `DOScoreBoard` / `DSScoreBoard`: `_playerTeamPlayers` @0x48,
    `_enemyTeamPlayers` @0x50.
  - Lists contain `Photon.Bolt.NetPlayerData*`; a player's
    `PlayerRoot._cachedPlayerData` compared against these lists gives `blue` / `red`.
- Verified in a live Kill Confirmed match: `KcScoreboard._myPlayer` == local
  `PlayerRoot._cachedPlayerData`, and that pointer was the first element of
  `_bluePlayers` (blue team), while other player data pointers appeared in the red list.
- `PlayerAI._myTeam` @0x190 (typeof valuetype) read as zero in observations and is **not**
  used as the team source.

#### Teammate filter (chams -> cmaim)

The aimbot never aims at a teammate. Team ids are resolved in-process by chams from
the live scoreboard and published as `team <hex root> <1|2>` lines INSIDE the existing
`/tmp/cm_player_bounds.txt` publish (not a file of their own: cmaim reads that file once
per frame and a second per-frame read was one of the measured lag causes):

- chams resolves the six scoreboard classes at startup (`CombatMaster.View.UI` in
  `_CombatMaster.View.dll`: `KcScoreboard`, `TdmScoreboard`, `SNDScoreBoard`,
  `CTFScoreBoard`, `DOScoreBoard`, `DSScoreBoard`), then finds the live board with
  `Resources.FindObjectsOfTypeAll(type)` — the same call already used to discover the
  character renderers. The board object is cached and only re-scanned every
  `TEAM_SCAN_INTERVAL` (300 ticks), because the scan walks every loaded object.
- A board is accepted only when **both** of its team lists are non-empty and the object's
  klass matches the scoreboard class, so a disabled/empty board can never publish a bogus
  team. Every team board puts the two lists at the same offsets, so one pair of reads
  (`+0x48`, `+0x50`) covers all six.
- The two lists are relabelled per publish so `1` is always the local player's own team
  and `2` is the other team, whichever list the game put us in. Players not on either
  list, or a match with no team board (FFA, menu), publish nothing.
- `cmaim` parses the `team <hex root> <1|2>` lines out of the existing single
  `/tmp/cm_player_bounds.txt`-style publish path, and `build_candidates` drops a
  candidate when `is_teammate(local_team, candidate_team)` — which is true only when
  **both** sides carry a real team id, so an unknown local team never suppresses every
  target.
- `NetPlayerData` also has a **static string** `TeamId` @0x0..0x40 in `bolt.user.dll`
  (the Bolt property key, not a readable int), so the scoreboard lists remain the only
  usable team source.

### View angles / view

`CameraController` (via `PlayerRoot._cameraController`), valid for the local player:

| offset | field | notes |
|---:|---|---|
| 0x4C | `_targetPosition` | Vector3 |
| 0x58 | `_targetRotation` | |
| 0x114 | `_previousWorldRotation` | Vector3 Euler **degrees**: x = pitch, y = yaw, z = roll |
| 0x120 | `_accumulativeWorldRotation` | Vector3 (zero in runs) |
| 0x1F0 | `_targetPos` | Vector3 camera/target world pos |
| 0x1FC | `_targetRot` | quaternion (x, y, z, w) |
| 0x248 | `_lastCameraFov` | f32 |

`PlayerMovement` `_verticalRotation` @0x60 matches `_previousWorldRotation.x` (pitch).
Observed local pitch/yaw changing across samples: `(252.3°, 5.5°) → (53.6°, -8.6°) →
(198.4°, 4.7°) → (284.0°, 8.2°)` as the player looked around during the match.

Remote players: `_cameraController` is local-only (zeros for others) and
`_tickLookYaw`/`_tickLookPitch`/`_headRotation` read zero for observed bots, so per-player
view angles are only reliable for the local player in this build.

### Other useful `PlayerMovement` fields

| offset | field | notes |
|---:|---|---|
| 0x50 | `_moveDirection` | Vector3 |
| 0x60 | `_verticalRotation` | f32 pitch degrees |
| 0x74 / 0x78 | `_tickLookYaw` / `_tickLookPitch` | f32 (zero in observations) |
| 0x7C | `_headRotation` | Vector3 |
| 0x8C | `<Velocity>k__BackingField` | Vector3 |
| 0x98 | `<DistanceToGround>k__BackingField` | f32 |
| 0x9C–0xA3 | `_isCrouch`, `_isClimbing`, `_isZipLineMoving`, `_isSliding`, `_isInAir`, `_isParachute`, `_isFalling`, `_isOnTrain` | bool |
| 0x278 | `<IsInitialized>k__BackingField` | bool |

### Lag-compensation hitboxes (`_bodyHitbox` / `_headHitbox`)

`PlayerRoot + 0x50` (`_bodyHitbox`) and `+ 0x58` (`_headHitbox`) point to
`Photon.Bolt.LagCompensation.BoltHitbox` objects (`bolt.dll`), also reachable
through `_boltHitboxBody._hitboxes` (`BoltHitbox[]`). Their fields are the
local-space collision templates Bolt uses for lag-compensated hit detection:

| offset | field | kind | observed value |
|---:|---|---|---|
| 0x20 | `_shape` | enum | `1` (head), `0` (body) |
| 0x24 | `_type` | enum | `3` (head), `2` (body) |
| 0x28 | `_center` | `Vector3` | head `(0, 1.38, 0)`, body `(0, 0.69, 0)` |
| 0x34 | `_boxSize` | `Vector3` | head `(0.5, 1.5, 0.5)`, body `(0.5, 1.38, 0.5)` |
| 0x40 | `_sphereRadius` | f32 | `0.25` (head), `2.5` (body) |

The values are **identical across players** and were byte-identical between two
probes a couple of minutes apart (while the match was live): they are static
local-space descriptors relative to the `PlayerRoot` origin, not world
positions. For a world-space
point the offsets are added to the player's `PlayerRoot` Transform position.
The head box spans y `0.63..2.13` and the body box `0.0..1.38` above the root;
the ESP/aim constants (`EYE_HEIGHT` 1.54, chest 1.00) fall inside those boxes,
though they are not derived from them (head box centre is 1.38, 0.16 m below
`EYE_HEIGHT`).

Because the descriptors are static, they do not add stance or bone information
to the external aim code; the rendered-bounds posture scaling from `chams`
remains the only live signal. `chams` reads the templates once per run
(`probe_hitbox_geometry`) and logs `hitbox templates: body center_y=... |
head center_y=...` with the vertical spans above, so the numbers can be
re-checked against any game build; the log is informational only.

## Validation log (live, 2026-12-29)

All commands below were run against the running game (`PID 30436`) unless noted.

| check | command | observed result |
|---|---|---|
| target + modules | `sudo ./target/release/cmread modules` | `pid=30436`; `CombatMaster.x86_64 @0x200000 size 16384`; `GameAssembly.so @0x7f8913600000 size 210427904`; `UnityPlayer.so @0x7f89c6a00000 size 52719616`; 143 modules |
| class table (live) | `sudo ./target/release/cmread classes --count` | `classes scanned: 46626` |
| class table (offline menu dump) | `./target/release/cmread --dir <offline-dump> classes --count` | `classes scanned: 33414` |
| fields (live match) | `sudo ./target/release/cmread fields PlayerRoot PlayerHealth PlayerMovement CameraController ...` | populated `fields_ptr`; full field tables decoded with offsets/types for PlayerRoot, PlayerHealth, PlayerMovement, CameraController, ActorHealth, ActorRoot, ActorCharacter |
| static roots | `sudo ./target/release/cmread statics --image _CombatMaster.Battle --name PlayerRoot` | `MyPlayer = 0x7f88577102a0`, `AllPlayers = 0x7f885e71e900` (list size 10) |
| game mode | `sudo ./target/release/cmread statics --name Ref` + `object` | `BaseGameModeSystem.Ref` → `KCGameModeSystem` / `DMGameModeSystem` |
| pointer walk + structs | `sudo ./target/release/cmread players -v` | 10 players; local HP 30, position `(16.530, -0.255, 20.243)`, yaw/pitch `198.4/4.7`, velocity/head rotation live; dead players HP 0 |
| safe bad read | `sudo ./target/release/cmread hexdump 0xdeadbeef 16` | `error: read 0xdeadbeef: Input/output error (os error 5)` exit 1, no crash |
| team lists (KC match) | `find-objects KcScoreboard`, `object` | live `KcScoreboard` with `_myPlayer=0x7f883c345820`, `_bluePlayers`/`_redPlayers` sized 5/5; `_myPlayer` is also local `PlayerRoot._cachedPlayerData`, first entry of `_bluePlayers` |
| tests | `cargo test` | 7 passed, 0 failed |

Observed local player position samples during one Deathmatch (each separated by user movement):

```
(29.127, -2.292, -21.309) -> (35.097, -5.916, -46.070)
-> (16.530, -0.255, 20.243) -> (-13.342, -5.399, -54.055)
```

View-angle samples (Euler degrees, pitch/yaw): `5.5/252.3`, `-8.6/53.6`, `4.7/198.4`,
`8.2/284.0`; `PlayerMovement._verticalRotation` matched pitch each time.
Health samples transitioned `0` (killed/respawning, HUD showed respawn timer) → `30`
(in the Deathmatch) / `100` (in the Kill Confirmed match) after respawn.

## Wallbang measurement (2027-01-01, live private match)

No penetration/pierce system exists in the IL2CPP metadata, and damage is
server-authoritative over Photon Bolt, so whether shots through geometry land is
an empirical question. Measured with cmaim's shot probe (Combat Master PID
651042, bots, silent aim, 4.5 min, 931 conclusive burst windows):

- every alive bot reads `_lastKnowHealth = 30`, so any hit is a one-shot kill and
  all 145 damage readings were exactly 30 (never partial)
- visible target (positive control): 115 of 840 bursts killed (13.7%)
- occluded target: 2 of 91 bursts killed (2.2%)
- background control: enemies die with no shot at them at 0.116 deaths per
  enemy-second; the occluded windows total 31.3 s, so ~3.6 coincidental kills are
  expected. The 2 observed are consistent with bots killing each other
  (`P(X >= 2) = 0.88`), while visible kills are far above churn (`P = 5.6e-16`).

**Result: shots fired at an occluded enemy deal no damage — wallbang is not
possible.** cmaim therefore defaults to a visible-only target policy
(`/tmp/cmaim_target_visibility`, default `visible`; `allow-occluded` restores the
old engage-anything behaviour). The probe is `cmaim/src/wallbang.rs`; the log is
`/tmp/cmaim_wallbang.log`, summarized by `scripts/wallbang_report.py`.

## Limitations / notes

- Process addresses change every launch and on player respawn (`MyPlayer`, list items).
  Always re-read static roots; do not cache raw pointers across resets.
- `PlayerRoot._lastMyPositionSpectatorHeard` is zero until the player has spawned and the
  position update arrives.
- Class field arrays (`Il2CppClass.fields`) are zero until the runtime initializes the
  class; menu-only dumps do not have `PlayerRoot`-adjacent battle classes populated.
  Take dumps in a live match for the gameplay classes.
- Team lookup needs the scoreboard UI object to exist in memory (it did in a live team
  match); otherwise team is reported as `?` for team modes.
- Read-only by construction: `/proc/<pid>/mem` is opened `O_RDONLY`; no writes, hooks,
  injection or input synthesis are performed by `cmread`.
