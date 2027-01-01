# ESP overlay + aimbot (`overlay/`, `cmaim/`, `chams/`)

Opt-in external additions to the read-only `cmread` toolkit. Separate Rust crates:

```
chams/src/chams.rs        in-process helper: CHAMS colouring + live camera/player state publisher
chams/src/hook.rs         Update trampoline + inline GetRandomSpreadDirection silent-aim hook
overlay/src/lib.rs        pure-Rust X11 ARGB visual + XRender click-through overlay
overlay/src/projection.rs world→screen pinhole projection
overlay/src/font.rs       5x7 bitmap font for cached in-game menu text
cmaim/src/main.rs         memory readers, ESP loop, selftest, state file consumers
cmaim/src/menu.rs         in-game mod menu model + cached XRender panel renderer
cmaim/src/gamepad.rs      Xbox evdev triggers/buttons/hat reader (menu + ADS/fire)
cmaim/src/aim.rs          pure aim math: ADS gate, closest-to-crosshair selection, mouse delta
cmaim/src/radar.rs        pure 2D radar math: camera-relative rotation, range clamp, rim projection
cmaim/src/x11.rs          X11/XTest relative mouse motion + keyboard menu polling
cmaim/src/bin/cmaim-settings.rs  GTK4 settings + launcher GUI, TUI and CLI
```

Security/scope: `cmaim` reads `/proc/<pid>/mem` read-only (`O_RDONLY`, root needed while
`yama/ptrace_scope=1`). The overlay window uses `override_redirect` and an empty
XShape input region, so clicks and keyboard input pass through to the game.
`chams` can apply opt-in live toggles from the control files below (currently
the canted-ADS input-handler swap); `cmaim` itself only reads memory. Runtime
state is exchanged through the control files below.

## Build and run

```sh
make build          # cmread + chams + overlay + cmaim
bash ~/cm.sh        # launches Combat Master, injects chams, starts cmaim (ESP + ADS aimbot enabled)
```

`~/cm.sh` also works while the game is already running: it detects the PID,
injects chams if needed, restarts `cmaim` with `/tmp/cmaim_enabled` and removes
`/tmp/cmaim_aim_off`. `cmaim` discovers the PID from `/proc` if `--pid` is omitted.
The chams helper must be loaded into the game for accurate camera/player positions
(see below); `~/cm.sh` handles the launch + injection + helper startup.

Without opening an overlay, print one live snapshot (camera, players, ADS, projected
screen coordinates) and exit:

```sh
sudo ./cmaim/target/release/cmaim --pid "$PID" --selftest
```

The overlay uses a 32-bit ARGB visual with its own colormap and draws with XRender
alpha compositing (`PictOpSrc` clear to alpha 0; `PictOpOver` for primitives). This
keeps the game fully visible underneath instead of an opaque black window; the
window has an empty XShape input region so it stays click-through.

## Settings GUI + launcher

`cmaim-settings` is a native GTK4 Rust program (`cmaim-settings` / desktop icon
**Combat Master Aimbot**):

- **Launch / Restart Game + Inject** runs `~/cm.sh` in a terminal (starts the
  game if needed, injects chams, starts cmaim with ESP + aimbot).
- **Aimbot**: **AIM AREA** preset cycle (`head`, `neck`, `chest`, `stomach`,
  `legs`, stored in `/tmp/cmaim_aim_preset`, default `chest`), target FOV,
  smoothing, sensitivity, ADS threshold, a **Silent aim** checkbox (default ON),
  and an **ADS mode** checkbox:
  `Canted ADS (gun sideways)` checked vs `Regular ADS` unchecked.
- **CHAMS Colors**: color pickers for in-sight (visible, default `#00FF00`) and
  behind-walls (occluded, default `#FF1414`) colors, applied live.
- Changes write the `/tmp` control files below immediately; no restart needed.

## In-game mod menu

`cmaim` draws a BLACK OPS-style in-game menu directly on the transparent
overlay (no external window, no game input grab):

- **Open/close:** while aiming down sights (left trigger / `IsWantAdsInput` /
  `IsWantCantedAdsInput` / ADS percent), press **R3** (right-stick click, the
  weapon-bash button). Keyboard fallback: **F8** / **Insert** toggles it anytime.
  It can also be closed with **B** / **Esc** from the main page.
- **Controls:** Xbox D-pad or arrow keys move, **A** / **Enter** selects
  (enters a category or toggles), **B** / **Esc** goes back, left/right
  adjusts numbers or cycles colors. On this Xbox controller the D-pad is
  reported as `ABS_HAT0X`/`ABS_HAT0Y` evdev axes; buttons are read with
  `EVIOCGKEY` and axes with `EVIOCGABS` (same reconnect-safe fd handling as
  the trigger reader).
- **Pages:** `MAIN MENU` → `AIMBOT` (aim area, FOV, smoothing, sensitivity,
  ADS threshold, silent aim, ADS mode Regular/Canted), `CHAMS COLORS` (in-sight
  and occluded color palette cycles, wireframe mode), `SYSTEM` (aimbot enabled,
  aim debug visuals, reset defaults, close menu). Every change is written live to the same `/tmp` control files
  used by the GUI/CLI, so both menus stay in sync on next reload.
- **SYSTEM** also has an **AIM DEBUG VISUALS** toggle (`/tmp/cmaim_aim_debug`,
  default ON; menu or `echo 0 >/tmp/cmaim_aim_debug` to hide).
- **Rendering:** the panel is drawn into a cached offscreen 32-bit ARGB
  XRender pixmap/surface (custom 5x7 bitmap font) and composited onto the
  overlay with one `XRenderComposite` call per frame; the aimbot/silent target
  is paused while the menu is open.
- Live validation (PID 25366): F8 opened the panel over the live match showing
  `MAIN MENU` with `AIMBOT / CHAMS COLORS / SYSTEM`; screenshot verified text,
  highlight, border and translucent panel; closing returned to gameplay with
  ESP/radar intact. Unit tests cover navigation/enter/back, value clamping and
  color cycling.

## Aim / silent-aim debug visuals

Debug info is drawn **in front of the player on the targets** (no corner text
panel). Toggle in menu **SYSTEM → AIM DEBUG VISUALS** (`/tmp/cmaim_aim_debug`,
default ON).

- Every alive enemy red box has a small yellow crosshair at its exact aim point
  (the selected aim-area preset, `chest` by default).
- The active aimbot target has a cyan ring + large crosshair at its aim point,
  cyan corner brackets around its box, and a cyan dashed redirect line from the
  physical crosshair (screen center, marked with a small cyan ring) to the
  aim point — showing exactly where the bullet is redirected while the view
  stays still. A floating label next to the target shows
  `TARGET  ANG 6.0  DIST 29.1M` plus `SILENT SHOT DIR +0.986 -0.128 +0.107`
  (or `MOUSE AIM DX/DY` when silent aim is off).
- The next-closest candidate in FOV has an orange ring/crosshair and a floating
  label `NEXT  ANG 20.7  DIST 35.1M`, so you can see what it will go for next
  even while idle.

Labels are cached small offscreen ARGB surfaces positioned beside the projected
aim point (flipping/clamping at screen edges) and composited per frame; no
bottom-left HUD box. Live-validated on PID 66425: idle match screenshot showed
orange `NEXT ANG 2.2 DIST 13.4M` reticle/label on the nearest enemy and yellow
aim-point crosshairs on the rest.

### Crouch-aware anatomical aim areas

`chams` publishes each player's real rendered body vertical bounds to
`/tmp/cm_player_bounds.txt` (`bounds <hex root> <ymin> <ymax>`) every ~10
Update ticks, aggregated from mapped body renderers on Player/PlayerRagdoll
layers (14/15), world-space `Renderer.bounds`, stray/far bounds filtered out.
The numeric aim-height control was replaced by anatomical presets stored in
`/tmp/cmaim_aim_preset`. Aim points are anchored to the **actual PlayerRoot
transform position** (the player's live feet location from
`/tmp/cm_players_state.txt`), with anatomical heights above feet:

| preset | standing height above feet |
|---|---|
| `head` | 1.50 m |
| `neck` | 1.32 m |
| `chest` | 1.00 m |
| `stomach` | 0.75 m |
| `legs` | 0.40 m |

Crouch/prone adaptation multiplies that height by
`clamp(live_bounds_span / 2.40, 0.45, 1.15)` using the rendered body bounds
span only as a posture scale — **not** as the aim origin — so standing chest
lands at PlayerRoot + 1.00 m (≈1.11 m world) and standing head at +1.50 m
(≈1.61 m), while a 1.68 m crouched span scales chest down to ≈0.81 m world.
Menu: **AIMBOT → AIM AREA** cycles the five presets (also GUI preset buttons
and `cmaim-settings --set aim-area chest`). Bounds live-verified on PID 79164
(`bounds ... -0.0650 2.2877`).

### CHAMS wireframe mode

Menu **CHAMS COLORS → WIREFRAME MODE** (`/tmp/cmaim_chams_wireframe`, default
OFF) converts mapped player `SkinnedMeshRenderer.sharedMesh` / `MeshFilter.sharedMesh`
submeshes to `MeshTopology.Lines` (Unity enum value `3`) — each triangle
`(a, b, c)` becomes the three line indices `(a, b, b, c, c, a)` — and restores the
original triangle index arrays when toggled off. The green/red CHAMS material
then draws the triangle edges instead of a solid fill.

**Live limitation (verified 2026-12-31, PID 449741):** Unity only allows
`Mesh.GetTriangles` / `Mesh.SetIndices` when the mesh has *Read/Write enabled*
(`Mesh.isReadable` / internal `canAccess`). The Combat Master player body meshes
report `isReadable=0`, so `GetTriangles` returns an empty `Int32[]` and
`SetIndices` silently no-ops. The helper now gates on `isReadable` up front and
logs `chams wireframe: no convertible mesh (renderers=…, unreadable=…)`; only
readable meshes (if any) are converted. Wireframe mode therefore does not render
the non-readable player body in this build. The topology fix (`MESH_TOPOLOGY_LINES
= 3`, unit-tested triangle→line expansion) is still correct for readable meshes.

### In-menu setting writes

The in-game menu runs inside the root-launched `cmaim` process while the GUI
runs as the desktop user. Under `fs.protected_regular=1`, direct `fs::write`
on an existing `/tmp` file owned by the other user fails with `EACCES`, which
previously made menu changes (e.g. aim height) update only in memory and snap
back on close. `cmaim/src/menu.rs` now writes every control file atomically via
a temp file + `chmod 0666` + rename, so both menu (root) and GUI (user) writes
persist; in-menu changes also apply immediately to the marker/aim point.

## Silent aim

With `/tmp/cmaim_silent` enabled (GUI checkbox or `cmaim-settings silent on`),
the aimbot does **not** move the mouse/camera. Instead, while ADS is held **or
fire is held (including hip-fire)**, cmaim selects/locks the chest target and
atomically writes the normalized camera→target direction to
`/tmp/cm_silent_target.txt`. `chams` inline-hooks the epilogue of
`PlayerArming.GetRandomSpreadDirection` and replaces every returned
`List<Vector3>` shot direction with that vector, so the shot/bullet is sent in
the target direction while the view stays where the player is looking. When
fire/ADS is released the target file is removed and the hook leaves shot
directions untouched. Disable silent aim to restore view-moving aimbot behavior.

## ADS stance toggle (regular vs canted)

`PlayerArming.OnAdsInput(bool)` normally writes `IsWantAdsInput` at `+0x580`
and clears `IsWantCantedAdsInput` at `+0x581`; `OnCantedAdsInput(bool)` does the
reverse. When the GUI **Canted ADS** checkbox is checked (`/tmp/cmaim_canted_ads`
= `1`), `chams` swaps the two displacement bytes in those two stores inside
`OnAdsInput`, so holding the normal ADS trigger/button drives the canted-ADS
input flag (gun sideways) with press/release semantics intact. Unchecking it
restores the original handler. The aimbot ADS gate already accepts canted ADS
(trigger held + `IsWantCantedAdsInput`).

CLI examples:

```sh
cmaim-settings --show
cmaim-settings --set aim-area chest
cmaim-settings --set visible-color "#00FFFF"
cmaim-settings --set occluded-color "#FF00FF"
cmaim-settings canted-ads canted   # gun sideways; use "regular" to switch back
cmaim-settings --tui      # terminal menu
cmaim-settings --reset
```

Desktop icons created in `~/Desktop`: **Combat Master Aimbot** (opens the GUI)
and **Combat Master (Chams + Aimbot)** (runs `~/cm.sh` directly in a terminal).

## Control files (opt-in, created at runtime)

| path | meaning |
|---|---|
| `/tmp/cmaim_enabled` | overlay + ADS aimbot active (exists = on) |
| `/tmp/cmaim_aim_off` | optional: disable aimbot while keeping ESP (exists = off) |
| `/tmp/cmaim_aim_preset` | anatomical aim-area preset: `head`, `neck`, `chest`, `stomach`, `legs` (default `chest`) |
| `/tmp/cmaim_chams_wireframe` | `1`/on = draw readable player meshes as a line wireframe, `0`/off = solid fill (default OFF when absent) |
| `/tmp/cmchams_visible_color` | CHAMS in-sight color, `#RRGGBB` (default `#00FF00`) |
| `/tmp/cmchams_occluded_color` | CHAMS behind-wall color, `#RRGGBB` (default `#FF1414`) |
| `/tmp/cmaim_fov` | target FOV cone in degrees (default `25`) |
| `/tmp/cmaim_smooth` | aim smooth factor `0..1` (default `0.25`) |
| `/tmp/cmaim_sens` | mouse counts per degree (default `5.7`, calibrated on this build) |
| `/tmp/cmaim_ads_min` | minimum local ADS percent to engage aimbot (default `0.1`) |
| `/tmp/cmaim_target_visibility` | target visibility policy: `visible` / `visible-only` / `los` (default) vs `allow-occluded` / `any` / `wallbang` (engage occluded targets too) |
| `/tmp/cmaim_wallbang.log` | written by cmaim: one `probe ...` line per firing burst (target HP before/after + visibility class) plus a periodic `background ...` control line |
| `/tmp/cmaim_silent` | `1`/`on` = silent aim (bullet redirect, view still), `0`/off = normal view aimbot (default ON when file absent) |
| `/tmp/cmaim_canted_ads` | `1`/on = Canted ADS (gun sideways) via `OnAdsInput` swap, `0`/off = regular ADS |
| `/tmp/cmaim_aim_debug` | `1`/on = aim/silent-aim debug dots + HUD (default ON when absent), `0`/off = hide |
| `/tmp/cm_silent_target.txt` | written by cmaim: normalized shot direction for the chams silent-aim hook |
| `/tmp/cmaim_state_on` | debug only: write live state to `/tmp/cmaim_state.txt` and log every 3 s |
| `/tmp/cm_camera_state.txt` | written by `chams`: real render Camera pose (`pos/fwd/up/right/fov`) |
| `/tmp/cm_players_state.txt` | written by `chams`: `player <root> <x> <y> <z> <local> <alive>` actual Transform positions |
| `/tmp/cm_player_bounds.txt` | written by `chams`: `bounds <hex root> <ymin> <ymax>` rendered body vertical bounds, `bone <hex root> <role> <x> <y> <z>` live skeleton points, and `vis <hex root> 0|1` per-player line of sight per player |

The overlay draws for every alive non-local player inside the camera frustum:
enemy box (red), health bar (green, scaled by `_lastKnowHealth`) and head marker
(yellow). It also draws a **top-left radar**
(`190x190` semi-transparent ARGB panel at `20,20`) rotated with camera yaw so
"up" is where the player is looking: green dot is the local player at the centre,
red squares are alive enemies around them up to `60 m` away (far enemies are
clamped to the rim and drawn dimmer). Local player and dead players
(`_lastKnowHealth <= 0`) are skipped, and when the local player is dead/respawning
or the camera position is zero/unspawned, drawing and aimbot are suppressed so no
bogus boxes appear over the death screen. The local player is identified solely
from the `PlayerRoot.MyPlayer` static (`PlayerRoot+0x8`); the `IsOwner` byte at
`PlayerRoot+0x108` is not reliable because it is also set for client-owned bots in
some match modes (at one point every player was marked local, disabling ESP/aim).
A debug snapshot is logged every 3 s and the latest per-frame snapshot is written
to `/tmp/cmaim_state.txt` for validation.

The aimbot only engages while the **ADS trigger/button is actively held**: the
physical ADS input must be held — either `PlayerArming.IsWantAdsInput`
(`PlayerRoot+0xA8` → `+0x580`), the Xbox left trigger read directly from evdev
(`ABS_Z` via `/dev/input/by-id/*event-joystick`), or the X11 right mouse button
mask. For normal ADS, `CameraController._adsPercent` (`CameraController+0x130`,
0 hip-fire .. 1 fully ADS) must also be at least `/tmp/cmaim_ads_min`; for canted
ADS (`PlayerArming.IsWantCantedAdsInput` at `+0x581`) the trigger hold alone
engages because canted ADS does not raise the camera ADS zoom. Canted stance
alone (trigger up) never engages, and releasing the trigger disengages
immediately even if the game's ADS animation is still decaying. `cmaim` never
synthesizes mouse button input. When engaged it picks the alive
enemy **closest to the crosshair** (smallest angle from the camera forward vector
within `fov`) and moves the mouse toward the **centre of the chest**
(`feet + 1.00 m`, `CHEST_HEIGHT`) using `XTestFakeRelativeMotionEvent`, scaled by
`smooth` and `sens` (aims directly at the target yaw/pitch error, so it does not
depend on FOV/screen resolution). Target selection is locked to the current
target (`PlayerRoot` id) while it stays alive inside the FOV; it only switches
to another enemy if that enemy is at least `4°` closer to the crosshair
(`SWITCH_MARGIN_DEG`), preventing mid-snap target flipping. The lock resets when
normal ADS is released, the target dies/leaves the FOV, or aimbot is disabled.
The ESP box top / head marker still use the head point (`feet + 1.54 m`,
`EYE_HEIGHT`), so the crosshair sits on the chest while the head marker is
visibly above it.

## Shooting through walls (measured: not possible)

`chams` already classifies every body renderer as in-sight or occluded (the
green/red CHAMS colours). That per-player verdict is published as a
`vis <hex root> 0|1` line in `/tmp/cm_player_bounds.txt` (`1` = any body part is
in line of sight from the local camera, `0` = fully occluded), and `cmaim`
reads it into `PlayerTarget.visible`.

**Measurement.** `cmaim` logs one `probe` line per firing burst to
`/tmp/cmaim_wallbang.log`: the target's `_lastKnowHealth` when the burst
started, the lowest health seen, and the visibility class from CHAMS. The window
stays open for `wallbang::TAIL_MS` (800 ms) after the last shot, because
server-authoritative lag-compensated damage arrives a few frames late — without
that tail every hit is missed. Live run (Combat Master PID 651042, private match
with bots, silent aim on):

| class | conclusive bursts | bursts that dealt damage | damage per 100 firing frames |
|---|---|---|---|
| visible (positive control) | 840 | 115 (13.7%) | 27.00 |
| occluded | 91 | 2 (2.2%) | 4.72 |

Every alive bot reads `_lastKnowHealth = 30`, so any hit is a one-shot kill and
every damage reading is exactly 30 (never partial). Visible bursts kill far above
the background rate, confirming the instrument works. **Occluded bursts do not:**
the game's own bots kill each other, and a background control (enemies dying with
no shot at them) measured 23 deaths over 198 enemy-seconds = 0.116 deaths per
enemy-second. The occluded windows total 31.3 s, so ~3.6 coincidental kills are
expected; 2 were seen (Poisson `P(X ≥ 2) = 0.88`). The occluded "kills" are
entirely explained by bots fighting each other.

Consistent with the metadata: the game has no penetration/pierce system, and
damage is server-authoritative over Photon Bolt. Shots fired at an enemy behind
geometry deal no damage, so there is **no wallbang capability**.

**Behaviour.** Because wallbang does not work, the aimbot's default target
policy is *visible-only*: occluded enemies are skipped instead of wasting a
burst on them. Control it with `/tmp/cmaim_target_visibility`:

| value | behaviour |
|---|---|
| absent, `visible`, `visible-only`, `los` (default) | engage only targets CHAMS reports in sight |
| `allow-occluded`, `any`, `wallbang` | engage targets regardless of line of sight (the pre-measurement behaviour; no damage lands through geometry) |

An `Unknown` target (CHAMS published no `vis` line for that player, e.g. the
helper is not injected) is still engaged under the default, so a missing
visibility signal degrades to the old behaviour instead of disabling the aimbot.

## Projection assumptions

- **Camera pose:** the real render `Camera` transform, read on the Unity main
  thread by `chams` from `CameraController._renderCamera` (`+0x210`) via
  `Component.get_transform` → `Transform.get_position/get_forward/get_up/get_right`,
  with vertical FOV from `CameraController._lastCameraFov` (`+0x248`). `chams`
  atomically publishes it to `/tmp/cm_camera_state.txt` every 2nd helper tick
  (~65 Hz live); `cmaim` parses it with a 1 s freshness check and derives
  `yaw = atan2(fwd.x, fwd.z)`, `pitch = asin(-fwd.y)`. `CameraController._targetPos`
  (`+0x1F0`) is **not** the rendered camera (it stays constant/stale while the
  render camera moves), and the local PlayerRoot network position can lag the
  camera. If the file is absent/stale, `cmaim` falls back to local PlayerRoot
  position and `_previousWorldRotation`.
- **Player positions:** the root `_lastMyPositionSpectatorHeard` field
  (`PlayerRoot+0x110`) is a stale network position and does not follow the
  rendered model. `chams` reads each player's actual `PlayerRoot` Transform
  position (`Component.get_transform` → `Transform.get_position`, feet) and
  publishes `/tmp/cm_players_state.txt` (~30 Hz live); `cmaim` matches entries by
  `PlayerRoot` pointer and overrides the network positions. Box top is
  `feet + 1.54 m` (`EYE_HEIGHT`) plus `0.02 m` (`HEAD_TOP`); feet are the
  Transform position. The aim target is `feet + 1.00 m` (`CHEST_HEIGHT`, centre of
  the upper torso); the ESP box top and head marker use `feet + 1.54 m`
  (`EYE_HEIGHT`) plus `HEAD_TOP`. Without the chams file, `cmaim` falls back to
  the root network field.
- **Visibility (`chams` red/green):** linecasts use the real render camera position
  (`render_camera_pose`), not `_targetPos`/the local network position. The same
  per-renderer verdict drives the aimbot's target policy (see *Shooting through
  walls* above).
- **View angles:** `CameraController._previousWorldRotation` (`+0x114`, Euler
  degrees, x = pitch, y = yaw; positive pitch is down) is used only as a fallback.
- **Screen size:** fixed `1600x900` (matches the test display `:0`).

If the game runs at another resolution, edit the `Camera` width/height in
`cmaim/src/main.rs` (`game.camera()`) or query `UnityEngine.Screen.width/height`
via IL2CPP (future work).

## Limitations

- External overlay has no per-pixel occlusion, so boxes show through walls
  (expected for ESP) and are drawn over the whole screen but only around known
  player positions.
- The external overlay depends on the injected `chams` helper to publish fresh
  camera and Transform positions; without it the fallback positions are stale and
  ESP/aim will drift.
- Aim target uses Transform feet + a constant anatomical height per preset
  (`chest` 1.00 m) rather than a bone/hitbox component. The `PlayerRoot`
  `_bodyHitbox` / `_headHitbox` fields were probed and are **static local-space
  `BoltHitbox` templates** (head center y = 1.38, body y = 0.69, identical for
  every player), not live world positions — see `docs/FINDINGS.md`. The preset
  heights fall inside those boxes (chest 1.00 m vs body centre 0.69 m / top
  1.38 m; head 1.50 m vs head space 0.63–2.13 m), and rendered-bounds posture
  scaling is what adapts to crouch/prone.
- Radar is a top-down 2D view (no elevation), so enemies above/below the player
  share the same XZ direction; the range is 60 m and enemies beyond that clamp to
  the rim.
- No anti-cheat evasion is implemented; offsets and class names are specific to
  this Combat Master Linux build.

## Live validation

### Final clean build (PID 263041, Combat Master 6000.3.29f1, Fuji deathmatch)

Fresh launch via `~/cm.sh`, single `libcmchams` injection (`grep -c "hook
installed" /tmp/cmchams.log` = 1), `cmaim` started on the same PID with
`/tmp/cmaim_state_on`; state files updated live (camera ≈65 Hz, players ≈30 Hz).

- **Overlay transparency/click-through:** the overlay creates a 32-bit ARGB visual
  (`XGetVisualInfo` depth 32) and draws with XRender (`XRenderFillRectangle`),
  clearing previous-frame rectangles to alpha 0 with `PictOpSrc` (full alpha-0
  clear once at start). Live captures (`g3.png`) show the game scene through the
  overlay with ESP rectangles on top (no black screen); the XShape input
  region is empty so input is click-through.
- **Projection/overlay alignment:** synchronized capture
  `/tmp/opencode/g3.ppm` + state `frame=2784` (`cam=(33.126,-3.223,-72.118)
  yaw=38.22 pitch=5.17 fov=60.00`, local alive): alive enemy `#5` projected
  `head=(113,421) feet=(114,443)` (box center `(114,432)`, height 22 px) vs its
  chams silhouette component `x=111..123 y=427..448` (center `(117,438)`,
  height 21 px); enemy `#9` projected `head=(822,374) feet=(822,417)` (center
  `(822,396)`, height 43 px) vs silhouette `x=813..836 y=372..417` (center
  `(824,394)`, height 45 px). Screenshot `g3.png` shows the boxes sitting
  directly on the red silhouettes.
- **Death suppression:** on the death screen (respawn timer, local `hp=0`) a
  synchronized capture (`g2.png`, state `frame=1755`) showed **no** ESP boxes
  drawn although the chams helper still coloured an enemy silhouette; the
  overlay clears and resumes only after respawn.
- **ADS gate:** holding right mouse (`xdotool mousedown 3`) changed
  `local_ads=0.000 -> 1.000` and `fov=60.00 -> 40.04`; releasing reset to hip-fire
  values. The aimbot only runs when `local_ads >= /tmp/cmaim_ads_min`.
- **Closest-to-crosshair aim / ADS default-on:** holding right mouse now engages
  automatically while `/tmp/cmaim_enabled` exists (no `/tmp/cmaim_aim` needed).
  With `/tmp/cmaim_aim_off` absent, live state showed the closest target `#8` at
  `ang=2.3° head=(756,428)` moving the camera to `ang=0.4° head=(792,449)` against
  the `(800,450)` crosshair; an earlier clean-build aim capture (`a2.png`) scored
  `CLEAR KILL — ONE SHOT, ONE KILL +125 XP` while targeting the enemy.
- **Chest-centre aim point:** after decoupling the aim point from the ESP head
  point, live ADS state projected the crosshair on the chest point while the
  head marker sat visibly above it. `CHEST_HEIGHT` was lowered from 1.20 m to
  **1.00 m** (mid-torso/chest below the neck/shoulders) so normal kills are
  chest/body shots and aiming slightly up can still produce headshots; ESP box
  top/head marker remain at `feet + 1.54 m + HEAD_TOP`.
- **Radar:** synchronized live capture (`radar2.png`, `frame=10215`,
  `yaw=-57.58`, local alive) shows the top-left radar overlay: green local dot at
  centre, 3 alive enemies as red dots around it, dead players skipped, with the
  game scene visible through the translucent panel.
- **Aim target lock:** unit-tested `select_target_locked`: a locked target is
  kept unless a different enemy is at least `4°` closer to the crosshair, and
  the lock drops when the target dies or leaves the FOV.
- **ADS hold / canted stance gate:** live state in the private match showed
  normal ADS hold (`want_ads=true canted=false`, `local_ads` rising
  `0.275 → 1.000`, target `#8` pulled from `3.9°` to `0.2°`) with
  `aim=Some((target, dx, dy))` and target lock; releasing (`want_ads=false`,
  `local_ads=0.503` still decaying) immediately gave `aim=None`. Canted stance
  alone (`canted=true want_ads=false local_ads=0.000`) gave `aim=None`, while
  holding the ADS trigger in canted stance (`canted=true`, physical `pad=true`,
  `local_ads` rising) engages via the evdev trigger gate.
- **Settings GUI/CLI:** `cmaim-settings` GTK4 window verified live (shows game/cmaim
  status, aim-area preset selector, aimbot tuning, silent-aim checkbox, CHAMS
  color pickers, launch button); CLI color changes were observed live
  in `/tmp/cmchams.log` (`color update: occluded/visible`) and cmaim applies
  `/tmp/cmaim_aim_preset` every frame.
- **Silent aim:** hook installed live (`silent aim hook installed:
  method=... GetRandomSpreadDirection ...`) and verified in-match by the user
  with ADS shots (view stayed still, shots redirected). Hip-fire fire input
  (Xbox right trigger `ABS_RZ` / left mouse / `PlayerAutoFire._isWantFire`) is
  included in the silent-aim gate.
- **Tests:** `make test` passes 7 cmread + 15 chams + 6 overlay + 50 cmaim
  + 2 cmaim-settings tests (80 total); `make lint`, `make fmt-check` and
  `make build` pass on the final workspace.
