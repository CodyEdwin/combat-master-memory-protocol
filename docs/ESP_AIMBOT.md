# ESP overlay + aimbot (`overlay/`, `cmaim/`)

Opt-in external additions to the read-only `cmread` toolkit. Both are separate
Rust crates:

```
overlay/src/lib.rs        pure-Rust X11 ARGB visual + XRender click-through overlay
overlay/src/projection.rs world→screen pinhole projection from CameraController Euler angles
cmaim/src/main.rs         memory readers, ESP loop, selftest, debug logging
cmaim/src/aim.rs          pure aim math: ADS gate, closest-to-crosshair selection, mouse delta
cmaim/src/x11.rs          X11/XTest relative mouse motion
```

Security/scope: reads `/proc/<pid>/mem` read-only (`O_RDONLY`, root needed while
`yama/ptrace_scope=1`). The overlay window uses `override_redirect` and an empty
XShape input region, so clicks and keyboard input pass through to the game.
Nothing is written to game memory and no files are modified other than the
control files below.

## Build and run

```sh
make build          # cmread + chams
make cmaim          # builds overlay + cmaim binaries
sudo ./cmaim/target/release/cmaim --pid "$(tr -d '\0' < "/home/reich/.local/share/Steam/steamapps/common/Combat Master/unity.lock")" --display :0
```

`cmaim` discovers the PID from `/proc` if `--pid` is omitted.

Without opening an overlay, print one live snapshot (camera, players, ADS, projected
screen coordinates) and exit:

```sh
sudo ./cmaim/target/release/cmaim --pid "$PID" --selftest
```

The overlay uses a 32-bit ARGB visual with its own colormap and draws with XRender
alpha compositing (`PictOpSrc` clear to alpha 0; `PictOpOver` for primitives). This
keeps the game fully visible underneath instead of an opaque black window; the
window has an empty XShape input region so it stays click-through.

## Control files (opt-in, created at runtime)

| path | meaning |
|---|---|
| `/tmp/cmaim_enabled` | overlay process active (exists = on) |
| `/tmp/cmaim_aim` | aimbot active (exists = on) |
| `/tmp/cmaim_fov` | target FOV cone in degrees (default `25`) |
| `/tmp/cmaim_smooth` | aim smooth factor `0..1` (default `0.25`) |
| `/tmp/cmaim_sens` | mouse counts per degree (default `5.7`, calibrated on this build) |
| `/tmp/cmaim_ads_min` | minimum local ADS percent to engage aimbot (default `0.1`) |
| `/tmp/cmaim_state_on` | debug only: write live state to `/tmp/cmaim_state.txt` and log every 3 s |

The overlay draws for every alive non-local player inside the camera frustum:
enemy box (red), health bar (green, scaled by `_lastKnowHealth`), head marker
(yellow) and a tracer line from screen centre. Local player and dead players
(`_lastKnowHealth <= 0`) are skipped, and when the local player is dead/respawning
(death camera, whose `CameraController` transform is not the rendered camera) or
the camera position is zero/unspawned, drawing and aimbot are suppressed so no
bogus boxes appear over the death screen. The local player is identified from
`PlayerRoot.MyPlayer` or the `IsOwner` byte at `PlayerRoot+0x108`; it may sit at
`(0,0,0)` while spawning, so it is kept for camera/ADS reads and only excluded
from drawing/targeting. A debug snapshot is logged every 60 frames with camera,
local ADS and per-player angles/projections, and the latest per-frame snapshot is
written to `/tmp/cmaim_state.txt` for validation.

The aimbot only engages while aiming down sights: it reads the local player's
`CameraController._adsPercent` (`CameraController+0x130`, 0 hip-fire .. 1 fully
ADS) and requires it to be at least `/tmp/cmaim_ads_min`. When engaged it picks
the alive enemy **closest to the crosshair** (smallest angle from the camera
forward vector within `fov`) and moves the mouse toward the head point
(`PlayerRoot position`, i.e. eye height) using `XTestFakeRelativeMotionEvent`, scaled by
`smooth` and `sens` (aims directly at the target yaw/pitch error, so it does not depend on FOV/screen resolution).

## Projection assumptions

- Camera position: `CameraController._targetPos` (`+0x1F0`, Vector3). Live
  silhouette alignment against chams models showed `_targetPos.y` sits ~0.93 m
  below the real eye/camera height, so the helper adds `CAMERA_Y_OFFSET = 0.93`
  to `pos.y` (`x`/`z` are used as-is).
- View angles: `CameraController._previousWorldRotation` (`+0x114`, Euler
  degrees, x = pitch, y = yaw; positive pitch is down).
- Vertical FOV: `CameraController._lastCameraFov` (`+0x248`, default 60).
- Screen size: fixed `1600x900` (matches the test display `:0`).
- Player positions: `PlayerRoot._lastMyPositionSpectatorHeard` (`+0x110`) is at
  eye/head height (≈1.54 m above the floor), not at the feet. The aim target is
  the root position itself; ESP box top adds `0.02 m` above it and feet are
  `1.54 m` below the root (`EYE_HEIGHT`).

If the game runs at another resolution, edit the `Camera` width/height in
`cmaim/src/main.rs` (`game.camera()`) or query `UnityEngine.Screen.width/height`
via IL2CPP (future work).

## Limitations

- External overlay has no per-pixel occlusion, so boxes/tracers show through
  walls (expected for ESP) and are drawn over the whole screen but only around
  known player positions.
- Aim target uses root+constant height rather than a bone/hitbox component;
  head height offsets may vary by stance.
- No anti-cheat evasion is implemented; offsets and class names are specific
  to this Combat Master Linux build.

## Live validation (PID 48617, Combat Master 6000.3.29f1)

- **Overlay transparency:** the overlay creates a 32-bit ARGB visual (`XGetVisualInfo`
  depth 32) and draws with XRender (`XRenderFillRectangle`), clearing previous-frame
  rectangles to alpha 0 with `PictOpSrc` (full alpha-0 clear once at start). Live
  captures show the game scene through the overlay with ESP rectangles/tracers drawn
  on top (no black screen); the XShape input region is empty so input is click-through.
- **Selftest / camera:** `--selftest` prints live camera and per-player projections,
  e.g. `camera pos=(26.517,1.398,1.975) yaw=14.73 pitch=0.00 fov=60.00` (y includes
  `CAMERA_Y_OFFSET=0.93`) and
  `#1 local=false ... head_angle=10.09 head_screen=Some((932.9,410.1,49.3))`.
  Local player `IsOwner`/`MyPlayer` detection correctly marks the local entry
  (`local=true`) even when its `_lastMyPositionSpectatorHeard` is `(0,0,0)`.
- **ADS gate:** holding right mouse (`xdotool mousedown 3`) changed
  `local_ads=0.000 -> 0.994 -> 1.000` and `fov=60.00 -> 40.56 -> 40.02`;
  releasing reset to hip-fire values. The aimbot only runs when
  `local_ads >= /tmp/cmaim_ads_min`.
- **Closest-to-crosshair aim (final build):** `/tmp/cmaim_fov=60`, smooth `0.3`,
  local ADS held. Pre-aim state `frame=10029`: `yaw=233.87 pitch=0.01
  local_ads=0.000`; alive enemies `#3 ang=34.3 hp=30`, `#5 ang=54.2 hp=3`,
  `#4 ang=63.3 hp=8` (others farther). After RMB down, `frame=10053`:
  `local_ads=1.000 fov=40.45`; after `/tmp/cmaim_aim` for 0.7 s, `frame=10098`:
  `yaw=267.90 pitch=1.89 local_ads=1.000 fov=40.00` and target `#3` moved to
  `ang=0.2 head=(804,453)` — centered on the 800,450 crosshair, while the
  closest-alive candidate was `#3` (34.3° vs 54.2°/63.3°). An earlier independent
  run also moved `#5` from `ang=20.5` to `3.3` with `yaw 69.30 -> 53.22`.
- **Projection/overlay alignment:** captured match frame `verify2.png` (bright
  scene, local alive) with state frame `2958` had an alive enemy target projected at
  `head=(1244,404) feet=(1244,470)`; its green chams silhouette pixels occupied
  `x=1213..1268, y=442..510` (height 68 px, box height 68 px). With the final
  `CAMERA_Y_OFFSET=0.93`, `EYE_HEIGHT=1.54`, `HEAD_TOP=0.02` constants the projected
  box becomes `x≈1244, y≈443..511`, matching the silhouette within ~2 px. Earlier
  bright captures (`esp_aligned.png` / `state_aligned.txt`) also show ESP boxes at
  the projected state coordinates over the live game with no black overlay.
- **Performance:** caching the `PlayerRoot` `ClassInfo` instead of calling
  `find_classes` over ~46k classes twice per frame, and clearing only the previous
  frame’s rectangles instead of a full-screen XRender fill, raised the loop from
  ~10 fps to ~60 fps (state frame counter +60/s live). `make test` (7 cmread + 9 chams +
  4 projection + 5 aim tests), `make lint`, and `make build` all pass.
