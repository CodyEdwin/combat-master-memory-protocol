# Combat Master external memory protocol (`cmread`)

`cmread` is a read-only external memory-inspection tool and protocol for **Combat
Master** (Unity `6000.3.29f1`, IL2CPP metadata v39, Linux x86_64).

It implements the five-step external observer workflow:

1. **Open a handle** to the target process with read access (`/proc/<pid>/mem`, `O_RDONLY`).
2. **Enumerate modules** from `/proc/<pid>/maps` (main executable, `UnityPlayer.so`,
   `GameAssembly.so`, native plugins).
3. **Read memory** at chosen addresses through a validated mapping table.
4. **Walk pointers** from recovered IL2CPP classes / static roots to live game objects
   (players, their components, scoreboards, game-mode systems).
5. **Interpret structs** (position, health, team, view angles) from the raw bytes.

Protocol write-up: [`docs/PROTOCOL.md`](docs/PROTOCOL.md) — recovered runtime layout,
offsets and pointer chains: [`docs/FINDINGS.md`](docs/FINDINGS.md).

An optional companion **CHAMS** helper lives in [`chams/`](chams) and is documented in
[`docs/CHAMS.md`](docs/CHAMS.md): an in-process Rust cdylib that uses the validated
IL2CPP API table to colour non-local player models part by part — green for parts in
line of sight, red through walls for parts behind geometry — running on the Unity main
thread via a `GameClient.Update` trampoline.

## Build

Rust toolchain (1.101 in `~/.cargo/bin` here); zero external crates.

```sh
make build        # cargo build --release in repo root (cmread) and chams/
make test         # cargo test in repo root and chams/ (offline unit tests)
make lint         # cargo clippy --all-targets -- -D warnings in both crates
```

## Commands

GLOBAL flags: `--pid PID` (target process), `--dir DIR` (offline dump instead of live),
`--image S` / `--name S` / `--filter S` (filters), `--count`, `--limit N`, `-v/--verbose`.

| command | purpose |
|---|---|
| `modules` | module table: base, size, end, path (main exe, `UnityPlayer.so`, `GameAssembly.so`, …) |
| `maps` | raw `/proc/<pid>/maps` regions |
| `classes [--image S] [--name S] [--count] [--limit N]` | scan live/dumped memory for `Il2CppClass` objects |
| `show-class <query>` | class metadata + field table |
| `fields <query>...` | field table (`offset token kind attrs name @type_ptr`) for one or more classes |
| `statics [--image S] [--name S]` | initialized static fields and their current values |
| `find-field <substr> [--image S]` | search field names across initialized classes |
| `find-objects <class> [--limit N]` | scan for live objects whose `klass` pointer == class |
| `object <addr>...` | decode a managed object (klass + all instance fields, inherited included) |
| `players [-v]` | walk `PlayerRoot.AllPlayers` → team, health, armor, position, view angles |
| `floats <addr> [count]` | read consecutive f32 values |
| `str <addr>...` | read NUL-terminated printable strings |
| `hexdump <addr> [len]` | raw hex+ASCII dump |
| `capture <outdir>` | dump writable mappings + `index.txt`/`maps.txt` for offline use |

### Live usage

Live reads need root when `kernel.yama.ptrace_scope=1`:

```sh
# 1-2. target + modules
sudo ./target/release/cmread modules

# 3. memory reads / offline dump
sudo ./target/release/cmread hexdump 0x7f8992632a90 0x40
sudo ./target/release/cmread capture /path/to/cm-dump

# 4. IL2CPP metadata + fields
sudo ./target/release/cmread classes --count
sudo ./target/release/cmread fields PlayerRoot PlayerHealth PlayerMovement CameraController
sudo ./target/release/cmread statics --image _CombatMaster.Battle --name MyPlayer

# 5. live player table (health / position / team / view angles)
sudo ./target/release/cmread players -v
```

`unity.lock` in the game directory contains the running PID; `cmread` also discovers the
process automatically from `/proc`.

### Offline usage (low RAM)

`cmread capture` writes each writable mapping under 260 MB to `<outdir>/<start>.bin`
(with `index.txt` and `maps.txt`). All commands accept `--dir`:

```sh
./target/release/cmread --dir /path/to/cm-dump classes --count
./target/release/cmread --dir /path/to/cm-dump fields CombatMaster.Game GameClient
./target/release/cmread --dir /path/to/cm-dump statics --image _CombatMaster.Battle
```

A menu capture yields `33414` classes; a live match scan yields `46626`.
Battle-scene classes (`PlayerRoot`, `PlayerHealth`, ...) only get non-null `fields_ptr`
once the runtime initializes them in a live match.

## Findings at a glance

- `global-metadata.dat` is absent on disk; `Il2CppClass` objects are recovered from
  process memory by the `klass == self && element_class == self` signature.
- Unity 6000.3 layout (differs from 6000.0): `namespaze @0x18`, `parent @0x50`,
  `name @0x58`, `klass @0x78`, `fields @0x98`, `static_fields @0xB8`; counts at 0x120.
- `FieldInfo` stride 0x20: `offset i32 @0, token u32 @4, type* @8, parent* @0x10, name* @0x18`;
  static fields have attribute bit 0x10 in the type attrs and offset into `static_fields`.
- Live chain: `PlayerRoot.static_fields` → `MyPlayer`/`AllPlayers` → per-player
  `PlayerHealth` (HP @0xD0, armor @0xCC), `PlayerMovement` (velocity, flags, pitch @0x60),
  `CameraController` (Euler view angles @0x114), position @ root+0x110, team via
  scoreboard `NetPlayerData` lists.
- Details and observed values: [docs/FINDINGS.md](docs/FINDINGS.md).

## Safety / scope

* Read-only: `/proc/<pid>/mem` is opened `O_RDONLY`; no writes, no injection, no hooks.
* No input synthesis; intended for private study of a game you own and protocol
  documentation.
* `cmread` streams memory in 4–8 MB chunks and has a small resident set.

## Repository layout

```
src/procfs.rs   /proc maps/module parsing and target discovery
src/mem.rs      Memory trait: LiveMem (/proc/pid/mem) + DumpStore (offline dump)
src/il2cpp.rs   Unity 6000.3 Il2CppClass/FieldInfo recovery and scanning
src/game.rs     reserved for game-specific reusable helpers
src/main.rs     cmread CLI
tests/core.rs   offline regression tests (synthetic image; no GB dumps in git)
chams/          in-process CHAMS cdylib (api / materials / chams / hook / log modules)
docs/           protocol, findings and CHAMS write-up
```

## License

MIT
