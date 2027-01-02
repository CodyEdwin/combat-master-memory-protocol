# Host-only custom lobby (CoD-style "XP lobby")

What the game exposes for a host-created custom match in Combat Master, and the
opt-in path that applies host-chosen match rules to the live lobby.

Everything below is taken from live runs (`cmread` against the running game) and
from `research/` dumps; anything not yet seen live is marked **NOT LIVE-VERIFIED**.

## Where the host's match rules live

`CombatMaster.Battle.ProtocolTokens.GameModeSystemCreationData` — the object the
client sends when the host starts a custom game.

Pointer chain, anchored on a static so no arena scan is involved:

```
BaseGameModeSystem.*class* → static_fields (0xb8)
  → static `Ref` +0x00        (the live mode system, e.g. KCGameModeSystem)
  → `_creationData` +0x50     (GameModeSystemCreationData*)
```

| offset | field | notes |
|---:|---|---|
| 0x24 | `MaxPlayers` | u8 |
| 0x28 | `MatchDuration` | i32, a raw enum index (not a count) |
| 0x2c | `DisableBot` | bool |
| 0x2d | `DisablePlayerMarker` | bool |
| 0x2e | `DisableZipLines` | bool |
| 0x2f | `EnableParamotors` | bool |
| 0x38 | `BotsDifficulty` | u8 |
| 0x3c | `ScoreMultiplier` | f32 |
| 0x40 | `IsFreeRunMode` | bool |
| 0x44 | `ForcedPrimaryWeapon` | i32 (`-1` = not forced) |
| 0x48 | `ForcedSecondaryWeapon` | i32 |
| 0x4c | `ForcedLethalWeapon` | i32 |

`GameModeSystemCreationData` is allocated **fresh per match**: after a match ends
and a new one starts, the live object is at a new address and the old instances
stay in the heap with their last-written values. The applier therefore re-walks
the static chain on every apply and klass-checks the candidate against the
resolved `GameModeSystemCreationData` class before writing any byte.

The end-of-match award multiplier the XP page edits is a different field:
`DistributePlayerScoreSystem._scoreMultiplier` (+0x18).

## The host-only flag

The private-room mechanism was confirmed live in a real private lobby
(`Play → private lobby → "waiting for player" → Start`, players=10):

- `CombatMaster.Client.Integrations.GameRoomData` `@+0x24` `_isPublicGame` is the
  live host-only flag. A private host lobby reads `_isPublicGame=false`;
  `_disableBots=false` (bots stay), `_extendedMaxPlayers`, `_disablePlayerMarker`,
  `_isFreeRunMode` etc. are the same rules the creation data carries.
- The private "waiting for player" screen creates **nothing**: probing there
  returned the same all-zero results as the main menu. The room/session only
  exists once the host presses START.
- Supporting keys: `CombatMaster.RoomPropertyConstants` statics are the PlayFab
  room-property *keys* `Version`, `AccessType`, `MatchId`, `Platform`,
  `MatchLeague`, `CreatedAt`; `PlayFabManager` has the static key
  `DisablePublicRoomKey`.

Two dead ends — do **not** chase them:

- `CombatMaster.Battle.ServerConfigInfo` (`SessionAccessType` @0x38,
  `IsCustomGame` @0x44) is **all-zero even inside a match**; it is not the live
  access path.
- `SessionAccessType` does not exist as a scannable class (0 matches in the live
  class scan and in `research/classes_full.txt`).

Bots keep their normal AI: nothing in this path touches `PlayerAI` or
`MatchInfo.AiBrainType`, and `MaxPlayers` is never squeezed to 1 to fake
"host-only" — that would drop the bots.

## Control file and applier (opt-in)

`chams/src/lobby.rs` is the pure half (parse → clamp → byte writes); the live
half is `Chams::apply_host_lobby()` in `chams/src/chams.rs`, which runs from
`on_frame()` after `apply_cheats()`, throttled to `LOBBY_APPLY_INTERVAL` ticks,
and only while the control file exists:

```
/tmp/cmaim_host_lobby
```

Rules are `key=value`, `#` comments. Unknown keys and unparsable values fall back
to the default (a normal private bot match), and the parsed rules are always
clamped:

| key (aliases) | default | notes |
|---|---|---|
| `max_players` (`players`) | 10 | clamped to 2..16; never below 2 so a bot slot exists |
| `match_duration` (`duration`) | 1 | clamped to 0..7 |
| `bots` (`bots_enabled`, `enable_bots`) | on | only an explicit `off` writes `DisableBot=true` |
| `bots_difficulty` (`bot_difficulty`, `difficulty`) | 2 | clamped 1..5; the in-game XP page value wins when present |
| `score_multiplier` (`xp_multiplier`, `multiplier`) | 1.0 | clamped 0.1..100 |
| `free_run` (`is_free_run_mode`) | false | |
| `disable_player_marker` (`player_marker`) | true | |
| `disable_zip_lines` (`zip_lines`) | false | |
| `enable_paramotors` (`paramotors`) | false | |
| `forced_primary_weapon` (`primary_weapon`) | -1 | negative = not forced |
| `forced_secondary_weapon` (`secondary_weapon`) | -1 | |
| `forced_lethal_weapon` (`lethal_weapon`) | -1 | |

The applier reads the live object, computes the minimal write list
(`LobbyRules::writes`), writes only changed bytes, logs each
`FieldWrite::describe()`, re-reads and logs the read-back, and logs once if the
read-back is implausible (`LobbySnapshot::is_plausible`). An unchanged lobby
yields an empty write list, so it is a no-op that only logs real changes.

Removing the control file stops the applier and logs that it did.

## Unattended loop: `/tmp/cmaim_xp_lobby`

`cmaim` drives the whole loop itself when `/tmp/cmaim_xp_lobby` exists (opt-in,
removed = the driver stops and releases any held key). The file's **content is a
lobby script**: whitespace-separated key steps `key[:hold_ms[:wait_ms]]`
(`hold_ms` default 40, clamped 0..2000; `wait_ms` default 500, clamped
0..60000). Keys are keysym names (`space`, `return`/`enter`, `escape`/`esc`,
`tab`, `backspace`, `up`, `down`, `left`, `right`, `pageup`, `pagedown`) or a
decimal/hex keysym literal (`0xff0d`). `#` comments are skipped, unknown tokens
are ignored, and an empty file falls back to the default script (tap Space every
4 s — the pre-script behaviour).

```
# /tmp/cmaim_xp_lobby
space:40:1500 down:40:200 down:40:200 return:40:1500
```

How it runs (`cmaim/src/xplobby.rs`, pure, unit-tested):

- `AutoPlay::step` is a three-phase machine: **Idle** (out of a match) plays the
  lobby script, **Playing** holds ADS and fires bursts on target (aimbot
  corrections are silent-aim; the ADS/fire buttons are synthesized as real input
  so the game's own fire path is what scores), **Report** (players were present
  and are gone, ≤ 600 frames) waits `report_wait_ms` then taps Space to requeue,
  backing off `requeue_retry_ms`.
- `LobbyScript` steps the script (press → hold → release → wait → next →
  wrap) and schedules the next press from when the hold was *due* to end, so
  the ~220 Hz loop's frame jitter does not stretch the script. A changed
  control-file content restarts the script; a still-held key is released when a
  match starts, the report opens, or the driver is switched off (never a stuck
  key).
- The script is re-read on `CONTROL_TTL_MS` (100 ms), not per frame, and only
  reinstalled when the text actually changed.
- The pointer chain that applies the host rules (`chams`/`lobby.rs`) is separate
  from this input driver: the driver creates/starts the lobby, the applier writes
  the host rules into the live `GameModeSystemCreationData` as soon as it exists.

## Low gravity (and super jump)

Gravity is **not** a `GameModeSystemCreationData` field — its fields stop at
`ForcedLethalWeapon` (+0x4c) — so this is a per-player modifier, not a lobby rule.

- The only per-player gravity knob is `PlayerMovement._gravityForce` (f32 @0xc8),
  reached through `PlayerRoot._playerMovement` (+0xb0). Every live player's movement
  object is walked from `PlayerRoot.AllPlayers`, so the host and the bots share the
  modifier.
- The applier (`Chams::apply_gravity`) takes a **factor** from the opt-in control file
  `/tmp/cmaim_gravity` (`gravity=0.35` = 35 % of the game's own gravity) and scales the
  game's current value. It never writes an absolute number because the game's default
  `_gravityForce` has not been read live yet, so the units are unknown.
- The game's own value is captured the first time a movement object is seen
  (`gravity_base`) and every later apply scales that captured base, so repeated passes
  can never compound (`0.35` of `0.35` of …). A zero/negative/NaN read is never written
  back. Removing the control file stops the applier and drops the captures.
- **Super jump is not implementable from what is known yet:** `PlayerMovement` has no
  jump power/velocity field (jump input is boolean, `_isJumpInput` @0xb0 /
  `_isMoveUpInput` @0xb1). The only jump-power values in memory are
  `OperatorInfo.JumpPower` (+0x34) and `ActorJumpPad._jumpPower` (+0x38), and neither
  has a live-verified chain from `PlayerRoot`. `GravityRules` parses and clamps
  `jump=` but the applier deliberately writes no jump field.

## Status

| item | state |
|---|---|
| host-rule object and offsets | verified live |
| pointer chain (static-anchored), applier, read-back | implemented, unit-tested |
| host-only flag (`GameRoomData._isPublicGame`) | verified live in a private lobby |
| control-file rules applied during a match | **NOT LIVE-VERIFIED** with the final applier |
| low-gravity applier (`/tmp/cmaim_gravity`, `_gravityForce`) | implemented, unit-tested, **NOT LIVE-VERIFIED** |
| super jump | **blocked**: no reachable jump-power field (see above) |
| XP effect of the multiplier vs a baseline match | **NOT LIVE-VERIFIED** |
| create-lobby → start → play → requeue driven without a human | implemented (lobby script + `AutoPlay` phases), unit-tested, **NOT LIVE-VERIFIED** |
| no human matchmaking joins while bots still spawn | **NOT LIVE-VERIFIED** |

Live verification needs the game running (`bash scripts/cm.sh`), a team or FFA
match, and the `/tmp/cmchams.log` lines `host lobby: creation data at ...`,
`wrote ...` and the read-back.
