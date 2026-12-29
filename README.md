# Combat Master external memory protocol (`cmread`)

`cmread` is a read-only external memory-inspection tool and protocol write-up for
**Combat Master** (Unity `6000.3.29f1`, IL2CPP metadata v39, Linux x86_64).

It implements the five-step external observer workflow:

1. **Open a handle** to the target process with read access (`/proc/<pid>/mem`, `O_RDONLY`).
2. **Enumerate modules** from `/proc/<pid>/maps` (main executable, `UnityPlayer.so`,
   `GameAssembly.so`, native plugins).
3. **Read memory** at chosen addresses through a validated mapping table.
4. **Walk pointers** from recovered IL2CPP classes / static roots to live game objects.
5. **Interpret structs** (position, health, team, view angles) from the raw bytes.

See [`docs/PROTOCOL.md`](docs/PROTOCOL.md) for the protocol and
[`docs/FINDINGS.md`](docs/FINDINGS.md) for the runtime layout/offset notes.

## Build

Requires a Rust toolchain (`rustc`/`cargo`; this machine has 1.101 in `~/.cargo/bin`).

```sh
make build        # cargo build --release
make test         # cargo test
```

The binary is `target/release/cmread`.

## Quick start

Live reads need `root` when `kernel.yama.ptrace_scope=1`:

```sh
# target discovery, module table
sudo ./target/release/cmread modules

# recover live IL2CPP classes (names, namespaces, image)
sudo ./target/release/cmread classes --count
sudo ./target/release/cmread classes --image CombatMaster --name player --limit 50

# capture writable memory for offline work (low-RAM, chunked)
sudo ./target/release/cmread capture /tmp/cm-dump

# offline usage (no game process needed)
./target/release/cmread --dir /tmp/cm-dump modules
./target/release/cmread --dir /tmp/cm-dump classes --count
```

`--dir DIR` switches every command from live `/proc` reads to an offline dump
created by `cmread capture` (`index.txt`, `maps.txt`, `<start>.bin` files).

## Safety / scope

* Read-only: `/proc/<pid>/mem` is opened `O_RDONLY`; no writes, no injection, no hooks.
* The tool never feeds input to the game and is intended for offline/private study of a
  game you own, plus protocol documentation.
* Stop or avoid running the game/analyses when RAM is tight; `cmread` streams memory in
  4–8 MB chunks and has a small resident set.

## Repository layout

```
src/procfs.rs   /proc maps/module parsing and target discovery
src/mem.rs      Memory trait: LiveMem (/proc/pid/mem) + DumpStore (offline dump)
src/il2cpp.rs   Unity 6000.3 Il2CppClass recovery/scanner
src/game.rs     pointer chains and struct decoding
src/main.rs     cmread CLI
tests/          offline regression tests (synthetic image; no 1 GB dumps in git)
docs/           protocol + findings
```

## License

MIT
