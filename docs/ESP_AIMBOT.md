# ESP overlay + aimbot (`overlay/`, `cmaim/`)

Opt-in external additions to the read-only `cmread` toolkit. Both are separate
Rust crates:

```
overlay/src/lib.rs        pure-Rust X11/XShape click-through overlay window (FFI, no crates)
overlay/src/projection.rs world→screen pinhole projection from CameraController Euler angles
cmaim/src/main.rs         ESP loop + target selection + aimbot loop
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

## Control files (opt-in, created at runtime)

| path | meaning |
|---|---|
| `/tmp/cmaim_enabled` | overlay process active (exists = on) |
| `/tmp/cmaim_aim` | aimbot active (exists = on) |
| `/tmp/cmaim_fov` | target FOV cone in degrees (default `25`) |
| `/tmp/cmaim_smooth` | aim smooth factor `0..1` (default `0.25`) |
| `/tmp/cmaim_sens` | mouse counts per degree (default `4.0`) |
| `/tmp/cmaim_ads_min` | minimum local ADS percent to engage aimbot (default `0.1`) |

The overlay draws for every alive non-local player inside the camera frustum:
enemy box (red), health bar (green, width scaled by `_lastKnowHealth`), head
marker (yellow) and a tracer line from screen centre. Local player and dead
players (`_lastKnowHealth <= 0`) are skipped.

The aimbot only engages while aiming down sights: it reads the local player's
`CameraController._adsPercent` (`CameraController+0x130`, 0 hip-fire .. 1 fully
ADS) and requires it to be at least `/tmp/cmaim_ads_min`. When engaged it picks
the alive enemy **closest to the crosshair** (smallest angle from the camera
forward vector within `fov`) and moves the mouse toward the head point
(`PlayerRoot position + 1.45 m`) using `XTestFakeRelativeMotionEvent`, scaled by
`smooth` and `sens`.

## Projection assumptions

- Camera position: `CameraController._targetPos` (`+0x1F0`, Vector3).
- View angles: `CameraController._previousWorldRotation` (`+0x114`, Euler
  degrees, x = pitch, y = yaw; positive pitch is down).
- Vertical FOV: `CameraController._lastCameraFov` (`+0x248`, default 60).
- Screen size: fixed `1600x900` (matches the test display `:0`).
- Player positions: `PlayerRoot._lastMyPositionSpectatorHeard` (`+0x110`),
  root is near feet; head target is `+1.45 m`.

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
