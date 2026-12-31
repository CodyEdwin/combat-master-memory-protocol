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

pid="$(find_game_pid)"
if [[ -n "$pid" ]]; then
  if grep -q "libcmchams" "/proc/$pid/maps" 2>/dev/null; then
    echo "Combat Master (PID $pid) is already running with CHAMS loaded."
    echo "    log: $CHAMS_LOG"
    start_cmaim "$pid"
    exit 0
  fi
  echo "==> Combat Master already running (PID $pid); injecting CHAMS"
  : > "$CHAMS_LOG" 2>/dev/null || true
  inject_chams "$pid"
  start_cmaim "$pid"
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
sleep 2
inject_chams "$pid"
start_cmaim "$pid"
