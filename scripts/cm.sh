#!/usr/bin/env bash
# cm.sh — launch Combat Master on display :0 with CHAMS + external ESP/aimbot.
#
# CHAMS colours each non-local player's body part green when that part is in
# line of sight and red when it is behind geometry (through walls).
# cmaim draws the transparent ESP overlay and runs the ADS-only aimbot
# (targets chest centre, closest target to the crosshair).
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"
GAME_DIR="$HOME/.local/share/Steam/steamapps/common/Combat Master"
LOCK_FILE="$GAME_DIR/unity.lock"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CHAMS_LIB="$REPO/chams/target/release/libcmchams.so"
CMAIM_BIN="$REPO/cmaim/target/release/cmaim"
START_SCRIPT="$REPO/research/start_game0.sh"
CHAMS_LOG="${CMCHAMS_LOG:-/tmp/cmchams.log}"

# CMAIM_AUTOSTART=0 launches the game + CHAMS only, without the external ESP
# overlay / aimbot.  That split lets a freeze be bisected: a hang with CHAMS
# alone points at the in-process hook, a hang only after cmaim attaches points
# at the external overlay + aimbot loop.
CMAIM_AUTOSTART="${CMAIM_AUTOSTART:-1}"

run_root() {
  if [[ "$(id -u)" -eq 0 ]]; then
    "$@"
  else
    sudo -n "$@"
  fi
}

find_game_pid() {
  local pid="" state=""
  if [[ -r "$LOCK_FILE" ]]; then
    pid="$(tr -d '\0' < "$LOCK_FILE" 2>/dev/null || true)"
  fi
  if [[ -n "$pid" && -d "/proc/$pid" ]]; then
    state="$(awk '{print $3}' "/proc/$pid/stat" 2>/dev/null || true)"
    if [[ "$state" != "Z" ]]; then
      printf '%s\n' "$pid"
      return 0
    fi
  fi
  pgrep -f "^$GAME_DIR/CombatMaster.x86_64" | head -1 || true
}

build_chams() {
  if [[ ! -f "$CHAMS_LIB" ]] || \
     [[ -n "$(find "$REPO/chams/src" "$REPO/chams/Cargo.toml" -newer "$CHAMS_LIB" -print -quit 2>/dev/null)" ]]; then
    echo "==> building CHAMS helper"
    (cd "$REPO/chams" && cargo build --release >/dev/null)
  fi
}

build_cmaim() {
  if [[ ! -x "$CMAIM_BIN" ]] || \
     [[ -n "$(find "$REPO/cmaim/src" "$REPO/overlay/src" \
         "$REPO/cmaim/Cargo.toml" "$REPO/overlay/Cargo.toml" \
         -newer "$CMAIM_BIN" -print -quit 2>/dev/null)" ]]; then
    echo "==> building overlay + cmaim"
    (cd "$REPO/overlay" && cargo build --release >/dev/null)
    (cd "$REPO/cmaim" && cargo build --release >/dev/null)
  fi
}

# Wait until the game has actually loaded (RSS above GAME_READY_RSS kB) before
# injecting: injecting into a half-initialised process (still in IL2CPP init,
# ~50 MB RSS) makes the game crash on startup with an unknown signal.
GAME_READY_RSS="${GAME_READY_RSS:-1200000}"
wait_game_ready() {
  local pid="$1" rss=""
  for i in $(seq 1 180); do
    if [[ ! -d "/proc/$pid" ]]; then
      echo "error: game process $pid exited before it finished loading" >&2
      return 1
    fi
    rss="$(ps -o rss= -p "$pid" 2>/dev/null | tr -d ' ')"
    if [[ -n "$rss" && "$rss" -ge "$GAME_READY_RSS" ]]; then
      echo "==> game loaded (PID $pid, rss=${rss} kB after ${i}s)"
      return 0
    fi
    sleep 1
  done
  echo "warning: game RSS ${rss:-?} kB still under ${GAME_READY_RSS} kB after 180s; injecting anyway" >&2
  return 0
}

inject_chams() {
  local pid="$1"
  local gdb_cmd=(gdb)
  if [[ "$(id -u)" -ne 0 ]]; then
    gdb_cmd=(sudo -n gdb)
  fi
  echo "==> injecting CHAMS into PID $pid"
  "${gdb_cmd[@]}" -p "$pid" -batch \
    -ex "set pagination off" \
    -ex "call (void*)dlopen(\"$CHAMS_LIB\", 2)" \
    -ex "detach" >/dev/null 2>&1 || true
  for _ in $(seq 1 40); do
    if grep -q "hook installed" "$CHAMS_LOG" 2>/dev/null && \
       grep -q "materials ready" "$CHAMS_LOG" 2>/dev/null; then
      echo "==> CHAMS enabled (PID $pid, parts green in sight / red occluded)"
      echo "    log: $CHAMS_LOG"
      return 0
    fi
    sleep 0.5
  done
  echo "warning: injected but did not see 'materials ready' in '$CHAMS_LOG'" >&2
  tail -5 "$CHAMS_LOG" 2>/dev/null || true
  return 0
}

start_cmaim() {
  local pid="$1"
  run_root pkill -9 -x cmaim 2>/dev/null || true
  sleep 0.2
  touch /tmp/cmaim_enabled
  rm -f /tmp/cmaim_aim /tmp/cmaim_aim_off
  nohup env CMCHAMS_LOG="$CHAMS_LOG" bash -c \
    'if [[ "$(id -u)" -eq 0 ]]; then exec "$1" --pid "$2" --display :0; else exec sudo -n "$1" --pid "$2" --display :0; fi' \
    _ "$CMAIM_BIN" "$pid" >/tmp/cmaim.log 2>&1 &
  for _ in $(seq 1 20); do
    if pgrep -x cmaim >/dev/null 2>&1; then
      echo "==> overlay + ADS aimbot enabled (PID $pid, log: /tmp/cmaim.log)"
      return 0
    fi
    sleep 0.25
  done
  echo "warning: cmaim did not start; see /tmp/cmaim.log" >&2
  tail -5 /tmp/cmaim.log 2>/dev/null || true
}

build_chams
build_cmaim

# Bisect switch: CM_NO_CMAIM=1 starts the game + CHAMS but NOT cmaim.  cmaim was
# running for all three total system freezes on 2027-01-01, so a CHAMS-only run
# is the only way to tell whether the aimbot loop is implicated.
START_CMAIM="${CM_NO_CMAIM:-0}"
if [[ "$START_CMAIM" = "1" ]]; then
  START_CMAIM=0
else
  START_CMAIM=1
fi

start_cmaim_maybe() {
  if [[ "$START_CMAIM" = "1" ]]; then
    start_cmaim "$1"
  else
    echo "==> CM_NO_CMAIM set: skipping cmaim (CHAMS only)"
  fi
}

pid="$(find_game_pid)"
if [[ -n "$pid" ]]; then
  if grep -q "libcmchams" "/proc/$pid/maps" 2>/dev/null; then
    echo "Combat Master (PID $pid) is already running with CHAMS loaded."
    echo "    log: $CHAMS_LOG"
    start_cmaim_maybe "$pid"
    exit 0
  fi
  echo "==> Combat Master already running (PID $pid); injecting CHAMS"
  : > "$CHAMS_LOG" 2>/dev/null || true
  inject_chams "$pid"
  start_cmaim_maybe "$pid"
  exit 0
fi

echo "==> starting Combat Master on display :0"
: > "$CHAMS_LOG" 2>/dev/null || true
bash "$START_SCRIPT"

pid=""
for _ in $(seq 1 60); do
  pid="$(find_game_pid)"
  [[ -n "$pid" ]] && break
  sleep 1
done
if [[ -z "$pid" ]]; then
  echo "error: game process not found after launch" >&2
  exit 1
fi

# Wait until the game has finished loading before injecting.  Injecting into a
# game that is still in IL2CPP/asset init (RSS ~48MB) crashes it with
# "Received signal UNKNOWN"; a loaded game sits at ~1.4GB RSS.
wait_game_loaded() {
  local pid="$1" rss=""
  for _ in $(seq 1 180); do
    if [[ ! -d "/proc/$pid" ]]; then
      echo "error: game process $pid exited before it finished loading" >&2
      return 1
    fi
    rss="$(awk '{print $2}' "/proc/$pid/statm" 2>/dev/null || echo 0)"
    rss=$(( rss * 4096 / 1024 ))
    if [[ "$rss" -ge 1200000 ]]; then
      echo "==> game loaded (PID $pid, RSS ${rss}KB)"
      return 0
    fi
    sleep 2
  done
  echo "warning: game did not reach loaded RSS in time (PID $pid, RSS ${rss}KB); injecting anyway" >&2
  return 0
}

wait_game_loaded "$pid" || exit 1
inject_chams "$pid"
start_cmaim_maybe "$pid"
