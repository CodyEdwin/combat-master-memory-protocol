//! cmaim — external ESP overlay + aimbot assist for Combat Master.
//!
//! Modular components:
//! - `memory`: /proc/<pid>/mem readers and live PlayerRoot/Camera decoding
//! - `x11`: X11 display + XTest relative mouse input (aimbot)
//! - `projection` (cmoverlay): world to screen projection
//! - `drawing`: box/health/tracer drawing decisions
//!
//! The process is opt-in and reads memory read-only (via root `/proc/<pid>/mem`).
//! Control files (create/remove them while it runs):
//!   /tmp/cmaim_enabled   turn ESP overlay + ADS aimbot on (exists = on)
//!   /tmp/cmaim_aim_off   disable aimbot while keeping ESP (exists = off)
//!   /tmp/cmaim_aim_preset aim area: head|neck|chest|stomach|legs (default chest)
//!   /tmp/cmaim_fov       target FOV degrees (default 25)
//!   /tmp/cmaim_smooth    aim smoothing 0..1 (default 0.25)
//!   /tmp/cmaim_sens      mouse counts per degree (default 5.7)
//!
//! Usage: `sudo cmaim [--pid PID] [--display :0]`

#![allow(dead_code, unused_imports)]

mod aim;
mod gamepad;
mod menu;
mod radar;
mod wallbang;
mod x11;
mod xplobby;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use cmoverlay::projection::{Camera, Vec3, CHEST_HEIGHT, EYE_HEIGHT, HEAD_TOP};
use cmread::mem::{LiveMem, Memory};
use cmread::procfs::discover_pid;

const OFF_PLAYER_CAMERA_CONTROLLER: u64 = 0x48;
const OFF_PLAYER_ARMING: u64 = 0xa8;
const OFF_PLAYER_HEALTH: u64 = 0xb8;
const OFF_PLAYER_AUTOFIRE: u64 = 0xe0;
const OFF_PLAYER_POS: u64 = 0x110;
const OFF_ARMING_WANT_ADS: u64 = 0x580;
const OFF_ARMING_WANT_CANTED_ADS: u64 = 0x581;
const OFF_AUTOFIRE_WANT_FIRE: u64 = 0x64;
const OFF_HEALTH_LAST_KNOWN: u64 = 0xd0;
const OFF_CAMERA_TARGET_ROT: u64 = 0x1fc;
const OFF_CAMERA_FOV: u64 = 0x248;
const OFF_CAMERA_WORLD_ROT: u64 = 0x114;
/// CameraController._adsPercent (0.0 hip fire .. 1.0 fully aimed down sights).
const OFF_CAMERA_ADS_PERCENT: u64 = 0x130;

const COL_ENEMY: u32 = 0xFF4040;
const COL_TEAM: u32 = 0x40A0FF;
const COL_HEALTH: u32 = 0x40FF40;
const COL_HEAD: u32 = 0xFFFF40;
const COL_AIM_DOT: u32 = 0xFFFF40;
const COL_AIM_TARGET: u32 = 0x00FFD0;
const COL_AIM_NEXT: u32 = 0xFF9000;

const SILENT_FLAG_PATH: &str = "/tmp/cmaim_silent";
/// XP Lobby opt-in: when this file exists, cmaim drives a private bot match
/// unattended (synthesizes ADS/fire and taps requeue after the report).
const XP_LOBBY_PATH: &str = "/tmp/cmaim_xp_lobby";
const AIM_PRESET_PATH: &str = "/tmp/cmaim_aim_preset";
const SILENT_TARGET_PATH: &str = "/tmp/cm_silent_target.txt";
const SILENT_TARGET_TMP: &str = "/tmp/cm_silent_target.tmp";
/// Target visibility policy: `visible` (default, in-sight targets only) vs
/// `allow-occluded` (engage occluded targets too).
const TARGET_VISIBILITY_PATH: &str = "/tmp/cmaim_target_visibility";
/// Measurement log written by the wallbang shot probe.
const PROBE_LOG_PATH: &str = "/tmp/cmaim_wallbang.log";

const RADAR_X: i32 = 20;
const RADAR_Y: i32 = 20;
const RADAR_SIZE: i32 = 190;
const RADAR_RADIUS: f32 = 84.0;
const COL_RADAR_BG: u32 = 0x0A0E12;
const COL_RADAR_BORDER: u32 = 0x8A8F98;
const COL_RADAR_LOCAL: u32 = 0x40FF80;
const COL_RADAR_ENEMY: u32 = 0xFF3030;
const COL_RADAR_ENEMY_FAR: u32 = 0x9A3030;

#[derive(Default)]
#[allow(dead_code)]
struct Opts {
    pid: Option<i32>,
    display: String,
    selftest: bool,
}

fn parse_args() -> Opts {
    let mut o = Opts {
        display: ":0".into(),
        ..Default::default()
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pid" => {
                i += 1;
                o.pid = args.get(i).and_then(|s| s.parse().ok());
            }
            "--display" => {
                i += 1;
                if let Some(d) = args.get(i) {
                    o.display = d.clone();
                }
            }
            "--selftest" => o.selftest = true,
            _ => {}
        }
        i += 1;
    }
    o
}

#[derive(Default)]
struct MenuInputState {
    prev_toggle: bool,
    prev_up: bool,
    prev_down: bool,
    prev_left: bool,
    prev_right: bool,
    prev_select: bool,
    prev_back: bool,
}

/// Convert held states into one-shot press edges.
fn edge(now: bool, prev: &mut bool) -> bool {
    let pressed = now && !*prev;
    *prev = now;
    pressed
}

#[derive(Clone)]
struct TargetDebug {
    root: u64,
    aim: Vec3,
    angle: f32,
    dist: f32,
}

#[derive(Clone, Default)]
struct AimDebug {
    silent: bool,
    engaged: bool,
    ads_held: bool,
    trigger_held: bool,
    fire_held: bool,
    locked: Option<u64>,
    target: Option<TargetDebug>,
    next: Option<TargetDebug>,
    shot_dir: Option<Vec3>,
    mouse_delta: (i32, i32),
    fov: f32,
}

/// Coarse per-frame phase profiler.
///
/// Cody reported the aimbot/GUI "can't keep up" — this measures where the
/// per-frame milliseconds actually go instead of guessing, and dumps a
/// rolling p50/p90/max per phase to `/tmp/cmaim_perf.txt` every
/// `PERF_REPORT_FRAMES` frames.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Setup,
    Input,
    Aim,
    Draw,
    Tail,
}

const PHASES: usize = 5;

const PERF_REPORT_FRAMES: u32 = 120;

/// Target period of the hot loop. The old loop slept a fixed 16 ms at the end
/// of every iteration, hard-capping aim corrections at ~54 Hz no matter how
/// fast the work actually was (measured ~2 ms/frame). Pacing to a 4 ms
/// deadline (~250 Hz) lets the aim run as fast as the work allows while still
/// yielding the CPU; a frame that overshoots the deadline simply runs at its
/// natural rate.
const LOOP_PERIOD_MS: u64 = 4;

/// How long an X11 input poll is reused before the server is queried again.
///
/// `XQueryPointer`/`XQueryKeymap` are synchronous round-trips; polling them
/// at the full 220 Hz loop rate cost more than the aim math itself. A human
/// button cannot change meaningfully in 8 ms, so the poll is throttled to
/// that interval while the loop still runs at full speed.
const XPOLL_TTL_MS: u64 = 8;

/// How long the `/tmp` control files are cached before being re-read.
///
/// They change only when the in-game menu writes them or a human edits them,
/// but the hot loop re-read ~10 of them every frame (1-2 syscalls each). At
/// 250 Hz that is thousands of syscalls a second of pure waste, so they are
/// refreshed on this interval instead.
const CONTROL_TTL_MS: u64 = 100;

/// Cached snapshot of the `/tmp/cmaim_*` control files, refreshed on
/// `CONTROL_TTL_MS`. Read inside the hot loop without touching the filesystem.
struct Controls {
    refreshed: Option<Instant>,
    ads_min: f32,
    fov: f32,
    smooth: f32,
    sens: f32,
    silent: bool,
    aim_area: AimArea,
    policy: wallbang::TargetPolicy,
    aim_off: bool,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            refreshed: None,
            ads_min: 0.1,
            fov: 25.0,
            smooth: 0.25,
            sens: 5.7,
            silent: true,
            aim_area: AimArea::Chest,
            policy: wallbang::TargetPolicy::VisibleOnly,
            aim_off: false,
        }
    }
}

impl Controls {
    /// Re-read the control files if the cache is due; otherwise keep the
    /// previous values. Returns true when the snapshot was refreshed.
    fn refresh(&mut self, now: Instant) -> bool {
        let due = match self.refreshed {
            None => true,
            Some(t) => now.duration_since(t).as_millis() as u64 >= CONTROL_TTL_MS,
        };
        if !due {
            return false;
        }
        self.refreshed = Some(now);
        self.ads_min = read_f32("/tmp/cmaim_ads_min", 0.1);
        self.fov = read_f32("/tmp/cmaim_fov", 25.0);
        self.smooth = read_f32("/tmp/cmaim_smooth", 0.25).clamp(0.0, 1.0);
        self.sens = read_f32("/tmp/cmaim_sens", 5.7).max(0.05);
        self.silent = read_silent_flag(SILENT_FLAG_PATH);
        self.aim_area = read_aim_area();
        self.policy = read_target_policy();
        self.aim_off = exists("/tmp/cmaim_aim_off");
        true
    }
}

#[derive(Default)]
struct FrameProf {
    last: Option<Instant>,
    /// Sum and worst sample per phase for the current window (microseconds).
    sum_us: [u64; PHASES],
    max_us: [u64; PHASES],
    /// Measured `thread::sleep` time, kept separate from the work phases.
    sleep_sum_us: u64,
    sleep_max_us: u64,
    /// Wall time from frame start to the frame's last mark.
    wall_sum_us: u64,
    wall_max_us: u64,
    frames: u32,
}

const PHASE_NAMES: [&str; PHASES] = ["setup", "input", "aim", "draw", "tail"];

impl FrameProf {
    /// Start a new frame: the first phase mark measures from here, not from
    /// the previous frame's last mark (which would absorb the sleep).
    fn start_frame(&mut self, t0: Instant) {
        self.last = Some(t0);
    }

    /// Close the phase that started after the previous mark.
    fn mark(&mut self, phase: Phase, t0: Instant) {
        let now = Instant::now();
        let prev = self.last.unwrap_or(t0);
        self.last = Some(now);
        let us = now.duration_since(prev).as_micros() as u64;
        let idx = phase as usize;
        if idx < PHASES {
            self.sum_us[idx] += us;
            self.max_us[idx] = self.max_us[idx].max(us);
        }
    }

    /// Record the measured sleep duration for this frame.
    fn mark_sleep(&mut self, dur: std::time::Duration) {
        let us = dur.as_micros() as u64;
        self.sleep_sum_us += us;
        self.sleep_max_us = self.sleep_max_us.max(us);
    }

    /// Record the total wall time of this frame (from frame start).
    fn mark_wall(&mut self, t0: Instant) {
        let us = t0.elapsed().as_micros() as u64;
        self.wall_sum_us += us;
        self.wall_max_us = self.wall_max_us.max(us);
    }

    /// Flush and reset the window every `PERF_REPORT_FRAMES` frames.
    fn finish_frame(&mut self) {
        self.frames += 1;
        if self.frames < PERF_REPORT_FRAMES {
            return;
        }
        let n = self.frames as f64;
        let mut line = format!("frame prof n={} ms avg/max:", self.frames);
        let mut work = 0.0f64;
        for (i, name) in PHASE_NAMES.iter().enumerate() {
            let avg = self.sum_us[i] as f64 / n / 1000.0;
            work += avg;
            line.push_str(&format!(
                " {name} {avg:.2}/{:.2}",
                self.max_us[i] as f64 / 1000.0
            ));
        }
        let wall = self.wall_sum_us as f64 / n / 1000.0;
        line.push_str(&format!(
            " | work {work:.2} sleep {:.2}/{:.2} wall {wall:.2}/{:.2} fps {:.1}\n",
            self.sleep_sum_us as f64 / n / 1000.0,
            self.sleep_max_us as f64 / 1000.0,
            self.wall_max_us as f64 / 1000.0,
            if wall > 0.0 { 1000.0 / wall } else { 0.0 },
        ));
        let _ = fs::write("/tmp/cmaim_perf.txt", line);
        self.sum_us = [0; PHASES];
        self.max_us = [0; PHASES];
        self.sleep_sum_us = 0;
        self.sleep_max_us = 0;
        self.wall_sum_us = 0;
        self.wall_max_us = 0;
        self.frames = 0;
    }
}

fn target_debug(cam: &Camera, t: &PlayerTarget) -> TargetDebug {
    let rel = t.aim.minus(cam.pos);
    TargetDebug {
        root: t.root,
        aim: t.aim,
        angle: cam.angle_deg(t.aim),
        dist: rel.length(),
    }
}

/// Build the aim candidates for this frame plus, for each candidate, the
/// index of the `PlayerTarget` it came from.
///
/// The policy filter (visible-only by default) drops occluded targets, so
/// candidate indices are NOT target indices — every caller that needs the
/// underlying target must go through the returned map. Indexing `targets`
/// directly with a candidate index would aim at the wrong player.
fn build_candidates(
    targets: &[PlayerTarget],
    policy: wallbang::TargetPolicy,
) -> (Vec<aim::AimCandidate>, Vec<usize>) {
    // The local player's own team, resolved from the same list: chams publishes
    // one team id per PlayerRoot from the live scoreboard. `0` means unknown /
    // free-for-all, in which case no candidate is filtered out.
    let local_team = local_team_of(targets);
    let mut cands = Vec::new();
    let mut map = Vec::new();
    for (ti, t) in targets.iter().enumerate() {
        // A teammate is never a candidate: not aimed at, not snapped to, not
        // fired at (this is the same gate the ESP draw uses).
        if !is_enemy(local_team, t) {
            continue;
        }
        if !t.is_local && !policy.allows(wallbang::Visibility::from_flag(t.visible)) {
            continue;
        }
        cands.push(aim::AimCandidate {
            id: t.root,
            aim: t.aim,
            alive: t.hp > 0,
            is_local: t.is_local,
        });
        map.push(ti);
    }
    (cands, map)
}

/// Which targets the aimbot may engage (`/tmp/cmaim_target_visibility`).
///
/// Default is [wallbang::TargetPolicy::VisibleOnly]: the live measurement
/// showed shots at an occluded enemy deal no damage, so by default the aimbot
/// only engages targets CHAMS reports as in sight. Set the control file to
/// `allow-occluded` to restore the old engage-anything behaviour.
fn read_target_policy() -> wallbang::TargetPolicy {
    let text = fs::read_to_string(TARGET_VISIBILITY_PATH).ok();
    wallbang::TargetPolicy::parse(text.as_deref(), wallbang::TargetPolicy::VisibleOnly)
}

/// Fill preview info (best/next candidate) when the aimbot is not running.
fn fill_aim_preview(cam: &Camera, targets: &[PlayerTarget], debug: &mut AimDebug, ctl: &Controls) {
    let fov = ctl.fov;
    let (candidates, map) = build_candidates(targets, ctl.policy);
    let ranked = aim::rank_targets(cam, &candidates, fov);
    debug.fov = fov;
    debug.engaged = false;
    debug.target = None;
    debug.locked = None;
    debug.shot_dir = None;
    debug.mouse_delta = (0, 0);
    debug.next = ranked
        .first()
        .map(|&(i, _)| target_debug(cam, &targets[map[i]]));
}

type PlayerPositions = std::collections::HashMap<u64, Vec3>;

/// Parse the chams `/tmp/cm_players_state.txt`: one line per player
/// `player <hex root> <x> <y> <z> <local> <alive>` with actual Transform positions.
fn parse_players_state(text: &str) -> PlayerPositions {
    let mut out = PlayerPositions::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 5 || parts[0] != "player" {
            continue;
        }
        let Ok(root) = u64::from_str_radix(parts[1], 16) else {
            continue;
        };
        let (Ok(x), Ok(y), Ok(z)) = (
            parts[2].parse::<f32>(),
            parts[3].parse::<f32>(),
            parts[4].parse::<f32>(),
        ) else {
            continue;
        };
        if x.is_finite() && y.is_finite() && z.is_finite() {
            out.insert(root, Vec3::new(x, y, z));
        }
    }
    out
}

fn read_players_state_file() -> Option<PlayerPositions> {
    let path = "/tmp/cm_players_state.txt";
    let meta = fs::metadata(path).ok()?;
    if meta.modified().ok()?.elapsed().ok()?.as_secs_f32() > 1.0 {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    Some(parse_players_state(&text))
}

fn apply_actual_positions(players: &mut [PlayerTarget]) {
    let Some(map) = read_players_state_file() else {
        return;
    };
    for p in players.iter_mut() {
        if let Some(&pos) = map.get(&p.root) {
            p.pos = pos;
            p.feet = pos;
            p.head = Vec3::new(pos.x, pos.y + EYE_HEIGHT, pos.z);
            p.aim = Vec3::new(pos.x, pos.y + CHEST_HEIGHT, pos.z);
        }
    }
}

/// Parse chams `/tmp/cm_player_bounds.txt`: `bounds <hex root> <ymin> <ymax>`.
fn parse_player_bounds(text: &str) -> PlayerPositionsBounds {
    let mut out = PlayerPositionsBounds::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 || parts[0] != "bounds" {
            continue;
        }
        let Ok(root) = u64::from_str_radix(parts[1], 16) else {
            continue;
        };
        let (Ok(ymin), Ok(ymax)) = (parts[2].parse::<f32>(), parts[3].parse::<f32>()) else {
            continue;
        };
        if ymin.is_finite() && ymax.is_finite() && ymax > ymin {
            out.insert(root, (ymin, ymax));
        }
    }
    out
}

type PlayerPositionsBounds = std::collections::HashMap<u64, (f32, f32)>;

/// A player's live skeleton points in world space, from chams `bone` lines.
#[derive(Clone, Copy, Default)]
struct BoneSet {
    head: Option<Vec3>,
    neck: Option<Vec3>,
    chest: Option<Vec3>,
    hips: Option<Vec3>,
    /// Lowest bone in the skeleton (foot/toe); anchors the ESP box bottom on
    /// the real model instead of a guessed offset below the hips.
    lowest: Option<Vec3>,
}

impl BoneSet {
    fn any(&self) -> bool {
        self.head.is_some()
            || self.neck.is_some()
            || self.chest.is_some()
            || self.hips.is_some()
            || self.lowest.is_some()
    }
}

type PlayerBones = std::collections::HashMap<u64, BoneSet>;
type PlayerVisibility = std::collections::HashMap<u64, bool>;

/// Team id a player belongs to, as published by chams from the live scoreboard
/// (`team <hex root> <id>`). `0` = unknown / free-for-all (no team list).
pub type PlayerTeams = std::collections::HashMap<u64, u8>;

/// Parse chams `team <hex root> <id>` lines.
fn parse_player_teams(text: &str) -> PlayerTeams {
    let mut out: PlayerTeams = std::collections::HashMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 || parts[0] != "team" {
            continue;
        }
        let Ok(root) = u64::from_str_radix(parts[1], 16) else {
            continue;
        };
        let Ok(team) = parts[2].parse::<u8>() else {
            continue;
        };
        out.insert(root, team);
    }
    out
}

/// True when a candidate on `candidate_team` must be skipped by the aimbot
/// because it is on the local player's own team.
///
/// Free-for-all matches have no teams (`0`), and an unknown local team
/// (`None` or `0`) must not suppress every target, so filtering only happens
/// when BOTH sides carry a real team id.
pub fn is_teammate(local_team: Option<u8>, candidate_team: Option<u8>) -> bool {
    match (local_team, candidate_team) {
        (Some(l), Some(c)) => l != 0 && c != 0 && l == c,
        _ => false,
    }
}

/// The local player's own team id from the target list (`None` when no local
/// player is known). `0` means unknown / free-for-all.
fn local_team_of(targets: &[PlayerTarget]) -> Option<u8> {
    targets.iter().find(|t| t.is_local).map(|t| t.team)
}

/// True when this target is a real enemy: another player that is NOT on the
/// local player's team.
///
/// This is the single gate for everything the cheat surface does with a
/// player — ESP box, health bar, aim-point marker, radar dot, aimbot
/// candidates, fire/trigger — so a teammate is never drawn and never engaged.
/// Free-for-all and unknown team ids (`0`) still count as enemies, so a
/// missing team map can never blank the ESP or disable the aimbot.
fn is_enemy(local_team: Option<u8>, t: &PlayerTarget) -> bool {
    !t.is_local && !is_teammate(local_team, Some(t.team))
}

/// Parse chams `vis <hex root> <0|1>` lines: 1 when any body renderer is in
/// line of sight from the local camera, 0 when the body is fully occluded.
fn parse_player_visibility(text: &str) -> PlayerVisibility {
    let mut out: PlayerVisibility = std::collections::HashMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 || parts[0] != "vis" {
            continue;
        }
        let Ok(root) = u64::from_str_radix(parts[1], 16) else {
            continue;
        };
        out.insert(root, parts[2] == "1");
    }
    out
}

/// Parse chams `bone <hex root> <role> <x> <y> <z>` lines published alongside
/// the bounds file. Unknown roles and non-finite points are dropped.
fn parse_player_bones(text: &str) -> PlayerBones {
    let mut out: PlayerBones = std::collections::HashMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 6 || parts[0] != "bone" {
            continue;
        }
        let Ok(root) = u64::from_str_radix(parts[1], 16) else {
            continue;
        };
        let (Ok(x), Ok(y), Ok(z)) = (
            parts[3].parse::<f32>(),
            parts[4].parse::<f32>(),
            parts[5].parse::<f32>(),
        ) else {
            continue;
        };
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            continue;
        }
        let p = Vec3::new(x, y, z);
        let entry = out.entry(root).or_default();
        match parts[2] {
            "head" => entry.head = Some(p),
            "neck" => entry.neck = Some(p),
            "chest" => entry.chest = Some(p),
            "hips" => entry.hips = Some(p),
            "lowest" => entry.lowest = Some(p),
            _ => {}
        }
    }
    out
}

/// Everything chams publishes into `/tmp/cm_player_bounds.txt`, parsed from a
/// single read of the file.
///
/// The three sections (`bounds`, `bone`, `vis`) all live in that one file, and
/// chams rewrites it atomically several times a second. Reading it once per
/// frame instead of three times (one stat + full parse each) removes two
/// redundant stat/read/parse cycles from the hot loop.
#[derive(Default)]
struct PlayerEnvelope {
    bounds: Option<PlayerPositionsBounds>,
    bones: Option<PlayerBones>,
    vis: Option<PlayerVisibility>,
    teams: Option<PlayerTeams>,
}

/// Read and parse `/tmp/cm_player_bounds.txt` once, returning every section.
/// Returns an empty envelope when the file is missing or stale.
fn read_player_envelope() -> PlayerEnvelope {
    let path = "/tmp/cm_player_bounds.txt";
    let Ok(meta) = fs::metadata(path) else {
        return PlayerEnvelope::default();
    };
    let fresh = meta
        .modified()
        .ok()
        .and_then(|m| m.elapsed().ok())
        .map(|d| d.as_secs_f32() <= 1.0)
        .unwrap_or(false);
    if !fresh {
        return PlayerEnvelope::default();
    }
    let Ok(text) = fs::read_to_string(path) else {
        return PlayerEnvelope::default();
    };
    PlayerEnvelope {
        bounds: Some(parse_player_bounds(&text)),
        bones: Some(parse_player_bones(&text)),
        vis: Some(parse_player_visibility(&text)),
        teams: Some(parse_player_teams(&text)),
    }
}

fn apply_player_bones(players: &mut [PlayerTarget], bones: Option<&PlayerBones>) {
    let Some(map) = bones else {
        return;
    };
    for p in players.iter_mut() {
        if let Some(&set) = map.get(&p.root) {
            if set.any() {
                p.bones = set;
                // ESP box from the same skeleton: bottom at the hips bone,
                // top at the head bone, so the rectangle tracks the visible
                // model instead of a fixed standing height.
                if let (Some(head), Some(hips)) = (set.head, set.hips) {
                    p.head = head;
                    p.feet = Vec3::new(hips.x, hips.y, hips.z);
                }
            }
        }
    }
}

fn apply_player_visibility(players: &mut [PlayerTarget], vis: Option<&PlayerVisibility>) {
    let Some(map) = vis else {
        for p in players.iter_mut() {
            p.visible = None;
        }
        return;
    };
    for p in players.iter_mut() {
        p.visible = map.get(&p.root).copied();
    }
}

fn apply_player_bounds(players: &mut [PlayerTarget], bounds: Option<&PlayerPositionsBounds>) {
    let Some(map) = bounds else {
        return;
    };
    for p in players.iter_mut() {
        p.bounds = map.get(&p.root).copied();
    }
}

/// Copy the per-player team ids published by chams onto the targets. Players
/// missing from the map keep the "unknown" team `0`; when no map was published
/// every player is reset to `0`, so a stale team can never suppress a target.
fn apply_player_teams(players: &mut [PlayerTarget], teams: Option<&PlayerTeams>) {
    let Some(map) = teams else {
        for p in players.iter_mut() {
            p.team = 0;
        }
        return;
    };
    for p in players.iter_mut() {
        p.team = map.get(&p.root).copied().unwrap_or(0);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AimArea {
    Head,
    Neck,
    Chest,
    Stomach,
    Legs,
}

impl AimArea {
    fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "head" => Self::Head,
            "neck" => Self::Neck,
            "stomach" | "mid" | "waist" | "lower_torso" | "lower-torso" => Self::Stomach,
            "legs" | "leg" | "lower" | "lower-body" => Self::Legs,
            _ => Self::Chest,
        }
    }

    /// Anatomical height above the player's actual PlayerRoot feet position.
    fn height_above_feet(self) -> f32 {
        match self {
            Self::Head => 1.50,
            Self::Neck => 1.32,
            Self::Chest => 1.00,
            Self::Stomach => 0.75,
            Self::Legs => 0.40,
        }
    }
}

fn read_aim_area() -> AimArea {
    fs::read_to_string(AIM_PRESET_PATH)
        .map(|s| AimArea::parse(&s))
        .unwrap_or(AimArea::Chest)
}

/// Standing rendered-bounds span measured live (~2.35-2.45 m for this model).
/// We scale the anatomical height above the *actual* PlayerRoot feet position by
/// live_bounds_span / STANDING_SPAN so crouching lowers the aim point while a
/// standing player's head/chest stay at their real body locations.
const STANDING_BOUNDS_SPAN: f32 = 2.40;

fn adaptive_aim_y(feet_y: f32, area: AimArea, bounds: Option<(f32, f32)>) -> f32 {
    let scale = bounds
        .map(|(ymin, ymax)| (ymax - ymin) / STANDING_BOUNDS_SPAN)
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.45, 1.15))
        .unwrap_or(1.0);
    feet_y + area.height_above_feet() * scale
}

/// Apply the selected anatomical aim area (head/neck/chest/stomach/legs) to
/// every target using its live rendered body bounds. This automatically tracks
/// crouching, prone, sliding and jumping enemies instead of using a fixed
/// standing height.
fn apply_aim_height(players: &mut [PlayerTarget], area: AimArea) {
    for p in players.iter_mut() {
        // When live skeleton points are available, derive BOTH the aim point
        // and the ESP box from them, so the box hugs the visible model and the
        // aim point lands on the chosen anatomy. Without bones we fall back to
        // the old renderer-bounds/fixed-height path.
        if p.bones.any() {
            let head_top = p.bones.head.or(p.bones.neck);
            // Box bottom: the real lowest bone (foot/toe) when published, else
            // the measured PlayerRoot feet position.
            let feet_y = p.bones.lowest.map(|b| b.y).unwrap_or(p.feet.y);
            if let Some(h) = head_top {
                p.head = h;
            }
            let base_y = feet_y;
            p.feet = Vec3::new(p.pos.x, base_y, p.pos.z);
        }
        // Prefer the live skeleton when chams published it: bone positions are
        // animation-accurate (they follow crouch/prone/slide/jump), whereas the
        // renderer bounds span is a cached local-space AABB that does not.
        if let Some(pt) = bone_aim_point(&p.bones, area) {
            p.aim = pt;
        } else {
            let y = adaptive_aim_y(p.feet.y, area, p.bounds);
            p.aim = Vec3::new(p.feet.x, y, p.feet.z);
        }
    }
}

/// Pick the aim point from live skeleton bones for the chosen anatomical area.
/// Returns `None` when no usable bone was published so the caller can fall back.
fn bone_aim_point(bones: &BoneSet, area: AimArea) -> Option<Vec3> {
    let pick = match area {
        AimArea::Head => bones.head.or(bones.neck),
        AimArea::Neck => bones.neck.or(bones.head),
        AimArea::Chest => bones.chest.or(bones.neck).or(bones.head),
        AimArea::Stomach => bones.chest.or(bones.neck).or(bones.head),
        AimArea::Legs => bones.hips.or(bones.chest),
    };
    pick.filter(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite())
}

/// Parse the chams `/tmp/cm_camera_state.txt` (`pos/fwd/up/right/fov`) into
/// `(position, yaw, pitch, fov)` using the render camera's forward vector.
fn parse_camera_state(text: &str) -> Option<(Vec3, f32, f32, f32)> {
    let mut pos = None;
    let mut fwd = None;
    let mut fov = None;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        let nums: Vec<f32> = parts[1..]
            .iter()
            .filter_map(|x| x.parse::<f32>().ok())
            .collect();
        match parts[0] {
            "pos" if nums.len() == 3 => pos = Some(Vec3::new(nums[0], nums[1], nums[2])),
            "fwd" if nums.len() == 3 => fwd = Some(Vec3::new(nums[0], nums[1], nums[2])),
            "fov" if !nums.is_empty() => fov = Some(nums[0]),
            _ => {}
        }
    }
    let pos = pos?;
    let fwd = fwd?;
    let fov = fov?;
    if !pos.x.is_finite() || !pos.y.is_finite() || !pos.z.is_finite() {
        return None;
    }
    if !fwd.x.is_finite() || !fwd.y.is_finite() || !fwd.z.is_finite() || fwd.length() < 1e-4 {
        return None;
    }
    if !fov.is_finite() {
        return None;
    }
    let yaw = fwd.x.atan2(fwd.z).to_degrees();
    let pitch = (-fwd.y).asin().to_degrees();
    Some((pos, yaw, pitch, fov.clamp(10.0, 170.0)))
}

fn read_camera_state_file() -> Option<(Vec3, f32, f32, f32)> {
    let path = "/tmp/cm_camera_state.txt";
    let meta = fs::metadata(path).ok()?;
    if meta.modified().ok()?.elapsed().ok()?.as_secs_f32() > 1.0 {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    parse_camera_state(&text)
}

/// Token identifying one published camera observation: the mtime of
/// `/tmp/cm_camera_state.txt`, or `None` when that file is missing or stale
/// (>1 s), in which case `camera()` fell back to live memory and the pose is
/// fresh on every frame.
fn camera_state_token() -> Option<std::time::SystemTime> {
    let meta = fs::metadata("/tmp/cm_camera_state.txt").ok()?;
    let m = meta.modified().ok()?;
    if m.elapsed().ok()?.as_secs_f32() > 1.0 {
        return None;
    }
    Some(m)
}

/// True when the aim loop should apply a correction this frame.
///
/// The hot loop runs ~220 Hz but the camera pose it aims against is published
/// by the in-game helper at the game's own frame rate (~46 Hz). Applying the
/// per-call `smooth` fraction on every loop iteration meant ~4.7 compounding
/// corrections per observation, computed from the SAME stale yaw — the aim
/// overshot the head and had to come back, which read as "by the time it aims
/// at the player they have moved". Corrections are now gated on a new
/// observation, restoring one correction per camera frame while the loop
/// keeps its full rate for ESP/overlay.
fn camera_sample_is_fresh(
    prev: Option<std::time::SystemTime>,
    now: Option<std::time::SystemTime>,
) -> bool {
    match now {
        // Memory fallback (no file / file stale): the pose is re-read from
        // live game memory every frame, so it is always fresh.
        None => true,
        Some(t) => prev != Some(t),
    }
}

fn read_toggle(path: &str) -> bool {
    match fs::read_to_string(path) {
        Ok(s) => {
            let t = s.trim().to_ascii_lowercase();
            !(t == "0" || t == "false" || t == "off" || t == "no")
        }
        Err(_) => false,
    }
}

/// Silent aim defaults to ON when the control file has not been created yet
/// (e.g. after a reboot wipes /tmp); an explicit "0" still turns it off.
fn read_silent_flag(path: &str) -> bool {
    match fs::read_to_string(path) {
        Ok(s) => {
            let t = s.trim().to_ascii_lowercase();
            !(t == "0" || t == "false" || t == "off" || t == "no")
        }
        Err(_) => true,
    }
}

fn write_silent_target(cam: &Camera, target: Vec3) -> Option<Vec3> {
    let rel = target.minus(cam.pos);
    let len = rel.length();
    if !len.is_finite() || len < 1e-4 {
        return None;
    }
    let dir = Vec3::new(rel.x / len, rel.y / len, rel.z / len);
    let body = format!("{:.6} {:.6} {:.6}\n", dir.x, dir.y, dir.z);
    if fs::write(SILENT_TARGET_TMP, body).is_ok() {
        let _ = fs::rename(SILENT_TARGET_TMP, SILENT_TARGET_PATH);
    }
    Some(dir)
}

fn clear_silent_target() {
    let _ = fs::remove_file(SILENT_TARGET_PATH);
}

/// Append a finished shot-probe record to the wallbang measurement log.
fn log_probe_record(rec: &wallbang::ProbeRecord) {
    log_probe_line(&rec.line());
}

/// Append one raw line to the wallbang measurement log.
fn log_probe_line(line: &str) {
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(PROBE_LOG_PATH)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn read_f32(path: &str, default: f32) -> f32 {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .unwrap_or(default)
}

fn exists(path: &str) -> bool {
    Path::new(path).exists()
}

fn read_vec3(mem: &dyn Memory, addr: u64) -> Option<[f32; 3]> {
    let b = mem.read_vec(addr, 12).ok()?;
    let v = [
        f32::from_le_bytes(b[0..4].try_into().ok()?),
        f32::from_le_bytes(b[4..8].try_into().ok()?),
        f32::from_le_bytes(b[8..12].try_into().ok()?),
    ];
    if v.iter().all(|x| x.is_finite()) {
        Some(v)
    } else {
        None
    }
}

fn list_elements(mem: &dyn Memory, list: u64) -> Vec<u64> {
    if list == 0 {
        return Vec::new();
    }
    let items = mem.read_u64(list + 0x10).unwrap_or(0);
    let size = mem.read_u32(list + 0x18).unwrap_or(0) as usize;
    if items == 0 || size == 0 || size > 256 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(size);
    for i in 0..size {
        if let Ok(v) = mem.read_u64(items + 0x20 + (i as u64) * 8) {
            if v != 0 {
                out.push(v);
            }
        }
    }
    out
}

fn find_player_root(classes: &[cmread::il2cpp::ClassInfo]) -> Option<cmread::il2cpp::ClassInfo> {
    cmread::il2cpp::find_classes(classes, "CombatMaster.Battle.Gameplay.Player.PlayerRoot")
        .into_iter()
        .next()
        .or_else(|| {
            cmread::il2cpp::find_classes(classes, "PlayerRoot")
                .into_iter()
                .next()
        })
        .cloned()
}

fn read_players(mem: &dyn Memory, pr: Option<&cmread::il2cpp::ClassInfo>) -> Vec<PlayerTarget> {
    let Some(pr) = pr else {
        return Vec::new();
    };
    if pr.static_fields == 0 {
        return Vec::new();
    }
    let my_player = mem.read_u64(pr.static_fields + 0x8).unwrap_or(0);
    let all = mem.read_u64(pr.static_fields + 0x18).unwrap_or(0);
    let roots = list_elements(mem, all);
    let mut out = Vec::new();
    for root in roots {
        let pos_opt = read_vec3(mem, root + OFF_PLAYER_POS);
        // Only PlayerRoot.MyPlayer is the local player. The IsOwner byte is also
        // set for bots owned by this client in some matches (all players became
        // local=true, which disabled ESP/aim for everyone).
        let is_local = root == my_player;
        // Local player can be at (0,0,0) before spawn while its CameraController
        // is already valid; keep it so ADS gating and camera work. Other players
        // at origin are unspawned placeholders and are skipped.
        let Some(pos) = pos_opt else {
            continue;
        };
        if !is_local && pos.iter().all(|v| *v == 0.0) {
            continue;
        }
        let hp_ptr = mem.read_u64(root + OFF_PLAYER_HEALTH).unwrap_or(0);
        let hp = if hp_ptr != 0 {
            mem.read_i32(hp_ptr + OFF_HEALTH_LAST_KNOWN).unwrap_or(0)
        } else {
            0
        };
        let (ads, want_ads, want_canted_ads, want_fire) = if is_local {
            let cam_ptr = mem
                .read_u64(root + OFF_PLAYER_CAMERA_CONTROLLER)
                .unwrap_or(0);
            let ads = if cam_ptr != 0 {
                mem.read_f32(cam_ptr + OFF_CAMERA_ADS_PERCENT)
                    .unwrap_or(0.0)
            } else {
                0.0
            };
            let arming = mem.read_u64(root + OFF_PLAYER_ARMING).unwrap_or(0);
            let read_bool = |offset: u64| -> bool {
                arming != 0
                    && mem
                        .read_vec(arming + offset, 1)
                        .map(|b| b.first().copied().unwrap_or(0) != 0)
                        .unwrap_or(false)
            };
            let autofire = mem.read_u64(root + OFF_PLAYER_AUTOFIRE).unwrap_or(0);
            let want_fire = autofire != 0
                && mem
                    .read_f32(autofire + OFF_AUTOFIRE_WANT_FIRE)
                    .map(|v| v > 0.1)
                    .unwrap_or(false);
            (
                ads,
                read_bool(OFF_ARMING_WANT_ADS),
                read_bool(OFF_ARMING_WANT_CANTED_ADS),
                want_fire,
            )
        } else {
            (0.0, false, false, false)
        };
        let feet_y = pos[1] - EYE_HEIGHT;
        out.push(PlayerTarget {
            root,
            is_local,
            pos: Vec3::new(pos[0], pos[1], pos[2]),
            hp,
            team: 0,
            head: Vec3::new(pos[0], pos[1], pos[2]),
            feet: Vec3::new(pos[0], feet_y, pos[2]),
            aim: Vec3::new(pos[0], feet_y + CHEST_HEIGHT, pos[2]),
            bounds: None,
            bones: BoneSet::default(),
            visible: None,
            ads,
            want_ads,
            want_canted_ads,
            want_fire,
        });
    }
    out
}

#[derive(Clone)]
#[allow(dead_code)]
struct PlayerTarget {
    root: u64,
    is_local: bool,
    pos: Vec3,
    hp: i32,
    /// Team id from the scoreboard map published by chams (`0` = unknown/FFA).
    team: u8,
    /// Head point: ESP box top / head marker (feet + EYE_HEIGHT).
    head: Vec3,
    feet: Vec3,
    /// Aim point: centre of the chest (feet + CHEST_HEIGHT).
    aim: Vec3,
    /// Actual rendered body vertical bounds (world Y min/max) from chams.
    bounds: Option<(f32, f32)>,
    /// All live skeleton points (head/neck/chest/hips) in world space, read
    /// from the chams `SkinnedMeshRenderer` bone array. These follow the
    /// current animation frame (crouch/prone/slide/jump), unlike `bounds` which
    /// is a cached local-space AABB that does not.
    bones: BoneSet,
    /// Local camera ADS 0..1 (only meaningful on the local player).
    ads: f32,
    /// PlayerArming.IsWantAdsInput: normal ADS trigger/key held.
    want_ads: bool,
    /// True when ANY body renderer of this player is currently in line of
    /// sight from the local camera (chams `vis` line). `None` means unknown
    /// (chams did not publish a vis line for this player this tick).
    visible: Option<bool>,
    /// PlayerArming.IsWantCantedAdsInput: canted ADS input held.
    want_canted_ads: bool,
    /// PlayerAutoFire._isWantFire: trigger/fire currently held.
    want_fire: bool,
}

struct LiveGame {
    pid: i32,
    mem: LiveMem,
    classes: Vec<cmread::il2cpp::ClassInfo>,
    player_root: Option<cmread::il2cpp::ClassInfo>,
    class_scan_frame: u64,
    full_scan_frame: u64,
}

/// What the class-rescan policy wants to do this frame.
///
/// Kept as a pure function so the "never re-scan the whole arena in the lobby"
/// rule is unit-testable without a live process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rescan {
    /// Nothing to do: the statics block is already known.
    Idle,
    /// Re-read the cached class address only (cheap; no arena scan).
    ReReadClass,
    /// The cached address is gone; a full arena scan is warranted.
    FullScan,
}

/// Minimum frames between cheap re-reads of the cached `PlayerRoot` class.
const REREAD_INTERVAL: u64 = 30;
/// Minimum frames between full arena scans. `scan_classes` walks every writable
/// region on an 8-byte stride and is seconds of work (measured 9.2 s page-cached
/// / 27.6 s cold on a 428 MiB arena), so it must never be a per-frame cost.
const FULL_SCAN_INTERVAL: u64 = 300;

/// Should this frame attempt the cheap re-read of the cached class?
///
/// The re-read is how a lobby (`static_fields == 0`) notices that a match has
/// started, so it must run regularly — but it is just a handful of reads at an
/// address we already know, so it is cheap enough to poll.
fn want_reread(needs_refresh: bool, since_reread: u64) -> bool {
    needs_refresh && since_reread >= REREAD_INTERVAL
}

/// Should this frame escalate to a full `scan_classes` pass?
///
/// Only when the cheap path has already failed (the cached class address is
/// gone, e.g. module unloaded after a process restart) and the throttle has
/// elapsed. A healthy re-read never escalates: re-scanning an arena we can
/// already address is what stalled the draw loop in the lobby.
fn want_full_scan(reread_failed: bool, since_full_scan: u64) -> bool {
    reread_failed && since_full_scan >= FULL_SCAN_INTERVAL
}

impl LiveGame {
    fn open(pid: i32) -> Result<Self, String> {
        let mem = LiveMem::open(pid)?;
        let classes = cmread::il2cpp::scan_classes(&mem);
        let player_root = find_player_root(&classes);
        Ok(Self {
            pid,
            mem,
            classes,
            player_root,
            class_scan_frame: 0,
            full_scan_frame: 0,
        })
    }

    /// Refresh `PlayerRoot.static_fields` once a match starts.
    ///
    /// An il2cpp `Il2CppClass` lives at a FIXED address for the lifetime of the
    /// process, so re-discovering it with a full `scan_classes` pass is pure
    /// waste: that scan walks every writable region in 8 MiB chunks on an
    /// 8-byte stride and was measured at 9.2 s page-cached / 27.6 s cold on a
    /// 428 MiB arena dump. Running it inside the draw loop while sitting in the
    /// lobby (where `static_fields` is legitimately null, so `needs` is always
    /// true) is what made the aimbot's visual debug freeze for seconds at a
    /// time. Re-read the cached class instead: a handful of reads, no scan.
    fn maybe_rescan(&mut self, frame: u64) {
        let needs = self
            .player_root
            .as_ref()
            .map(|pr| pr.static_fields == 0)
            .unwrap_or(true);
        if !want_reread(needs, frame.saturating_sub(self.class_scan_frame)) {
            return;
        }
        self.class_scan_frame = frame;
        // Cheap path: re-read the class at its cached address to pick up the
        // newly initialized static_fields block.
        let reread_failed = match self.player_root.as_ref() {
            Some(pr) => match cmread::il2cpp::read_class_at(&self.mem, pr.addr) {
                Ok(fresh) => {
                    self.player_root = Some(fresh);
                    false
                }
                Err(_) => true,
            },
            None => true,
        };
        // Only when the cached address itself is unusable is a full arena scan
        // the right tool. A successful re-read never escalates, and the scan is
        // throttled separately because it is seconds of work.
        if want_full_scan(reread_failed, frame.saturating_sub(self.full_scan_frame)) {
            self.full_scan_frame = frame;
            self.classes = cmread::il2cpp::scan_classes(&self.mem);
            self.player_root = find_player_root(&self.classes);
        }
    }

    fn camera(&self) -> Option<Camera> {
        // Ground truth camera pose is the real render Camera transform published
        // by chams to /tmp/cm_camera_state.txt. CameraController._targetPos is
        // stale/not the rendered camera, and the local PlayerRoot network
        // position can lag the camera.
        let pr = self.player_root.as_ref()?;
        let players = read_players(&self.mem, Some(pr));
        let local = players.iter().find(|p| p.is_local)?;
        let cam_ptr = self
            .mem
            .read_u64(local.root + OFF_PLAYER_CAMERA_CONTROLLER)
            .ok()?;
        if cam_ptr == 0 {
            return None;
        }
        // Prefer the real render Camera pose published by chams on the main
        // thread (/tmp/cm_camera_state.txt); fall back to local PlayerRoot pos
        // and CameraController rotation if the helper is not loaded.
        if let Some((pos, yaw, pitch, fov)) = read_camera_state_file() {
            return Some(Camera {
                pos,
                yaw_deg: yaw,
                pitch_deg: pitch,
                fov_deg: fov,
                width: 1600.0,
                height: 900.0,
            });
        }
        let rot = read_vec3(&self.mem, cam_ptr + OFF_CAMERA_WORLD_ROT)?;
        let fov = self.mem.read_f32(cam_ptr + OFF_CAMERA_FOV).unwrap_or(60.0);
        Some(Camera {
            pos: local.pos,
            yaw_deg: rot[1],
            pitch_deg: rot[0],
            fov_deg: if (20.0..=150.0).contains(&fov) {
                fov
            } else {
                60.0
            },
            width: 1600.0,
            height: 900.0,
        })
    }
}

fn draw_esp(
    overlay: &mut cmoverlay::Overlay,
    cam: &Camera,
    targets: &[PlayerTarget],
    debug: &AimDebug,
) {
    let target_root = debug.target.as_ref().map(|d| d.root);
    let next_root = debug.next.as_ref().map(|d| d.root);
    let local_team = local_team_of(targets);
    for t in targets {
        // No box, no health bar, no markers for our own team: a teammate is
        // not an enemy, so the ESP does not draw them at all.
        if !is_enemy(local_team, t) || t.hp <= 0 {
            continue;
        }
        let en = t.feet;
        let head = Vec3::new(t.head.x, t.head.y + HEAD_TOP, t.head.z);
        let (Some(feet_p), Some(head_p)) = (cam.project(en), cam.project(head)) else {
            continue;
        };
        let h = (feet_p.y - head_p.y).abs().max(8.0);
        let w = (h * 0.45).max(4.0);
        let x = head_p.x - w * 0.5;
        let y = head_p.y.min(feet_p.y);
        let aim_p = cam.project(t.aim);
        unsafe {
            overlay.draw_rect(
                x as i32,
                y as i32,
                w as i32,
                h as i32,
                if t.hp > 0 { COL_ENEMY } else { COL_TEAM },
                false,
            );
            let hf = t.hp.clamp(0, 100) as f32 / 100.0;
            overlay.draw_rect(
                (x - 4.0) as i32,
                y as i32,
                if hf > 0.05 { 2 } else { 1 },
                (h * hf) as i32,
                COL_HEALTH,
                true,
            );
            overlay.draw_rect(
                (head_p.x - 2.0) as i32,
                (head_p.y - 2.0) as i32,
                4,
                4,
                COL_HEAD,
                true,
            );
            // Exact aim point marker (chest / configured aim height).
            if let Some(ap) = aim_p {
                let px = ap.x.round() as i32;
                let py = ap.y.round() as i32;
                if Some(t.root) == target_root {
                    draw_corner_brackets(
                        overlay,
                        x as i32 - 3,
                        y as i32 - 3,
                        w as i32 + 6,
                        h as i32 + 6,
                        COL_AIM_TARGET,
                    );
                    draw_ring(overlay, px, py, 14, COL_AIM_TARGET);
                    overlay.draw_rect(px - 2, py - 2, 5, 5, COL_AIM_TARGET, true);
                    overlay.draw_rect(px - 18, py, 11, 1, COL_AIM_TARGET, true);
                    overlay.draw_rect(px + 8, py, 11, 1, COL_AIM_TARGET, true);
                    overlay.draw_rect(px, py - 18, 1, 11, COL_AIM_TARGET, true);
                    overlay.draw_rect(px, py + 8, 1, 11, COL_AIM_TARGET, true);
                } else if Some(t.root) == next_root {
                    draw_ring(overlay, px, py, 9, COL_AIM_NEXT);
                    overlay.draw_rect(px - 2, py - 2, 4, 4, COL_AIM_NEXT, true);
                    overlay.draw_rect(px - 12, py, 7, 1, COL_AIM_NEXT, true);
                    overlay.draw_rect(px + 6, py, 7, 1, COL_AIM_NEXT, true);
                    overlay.draw_rect(px, py - 12, 1, 7, COL_AIM_NEXT, true);
                    overlay.draw_rect(px, py + 6, 1, 7, COL_AIM_NEXT, true);
                } else {
                    // Small yellow aim-point crosshair for everyone else.
                    overlay.draw_rect(px - 1, py - 1, 3, 3, COL_AIM_DOT, true);
                    overlay.draw_rect(px - 5, py, 4, 1, COL_AIM_DOT, true);
                    overlay.draw_rect(px + 2, py, 4, 1, COL_AIM_DOT, true);
                    overlay.draw_rect(px, py - 5, 1, 4, COL_AIM_DOT, true);
                    overlay.draw_rect(px, py + 2, 1, 4, COL_AIM_DOT, true);
                }
            }
        }
    }
}

fn draw_radar(overlay: &mut cmoverlay::Overlay, cam: &Camera, targets: &[PlayerTarget]) {
    let Some(local) = targets.iter().find(|t| t.is_local) else {
        return;
    };
    let cx = (RADAR_X + RADAR_SIZE / 2) as f32;
    let cy = (RADAR_Y + RADAR_SIZE / 2) as f32;
    unsafe {
        overlay.draw_rect_alpha(RADAR_X, RADAR_Y, RADAR_SIZE, RADAR_SIZE, COL_RADAR_BG, 0.58);
        overlay.draw_rect(
            RADAR_X,
            RADAR_Y,
            RADAR_SIZE,
            RADAR_SIZE,
            COL_RADAR_BORDER,
            false,
        );
        // Local player at the centre.
        overlay.draw_rect(cx as i32 - 2, cy as i32 - 2, 5, 5, COL_RADAR_LOCAL, true);
    }
    let local_team = local_team_of(targets);
    for t in targets {
        // A teammate is not an enemy: no radar dot either.
        if !is_enemy(local_team, t) || t.hp <= 0 {
            continue;
        }
        let Some(p) = radar::project(
            local.pos,
            t.pos,
            cam.yaw_deg,
            cx,
            cy,
            RADAR_RADIUS,
            radar::RADAR_RANGE_M,
        ) else {
            continue;
        };
        let color = if p.clamped {
            COL_RADAR_ENEMY_FAR
        } else {
            COL_RADAR_ENEMY
        };
        unsafe {
            overlay.draw_rect(
                p.x.round() as i32 - 3,
                p.y.round() as i32 - 3,
                6,
                6,
                color,
                true,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn aim_step(
    cam: &Camera,
    targets: &[PlayerTarget],
    input: &mut Option<x11::XInput>,
    locked: &mut Option<u64>,
    trigger_held: bool,
    fire_held: bool,
    silent: bool,
    apply_motion: bool,
    ctl: &Controls,
    debug: &mut AimDebug,
) -> Option<(u64, i32, i32)> {
    let local = targets.iter().find(|t| t.is_local);
    let local_ads = local.map(|t| t.ads).unwrap_or(0.0);
    let want_ads = local.map(|t| t.want_ads).unwrap_or(false);
    let canted = local.map(|t| t.want_canted_ads).unwrap_or(false);
    let ads_min = ctl.ads_min;
    let ads_engaged = aim::should_engage_held(local_ads, ads_min, want_ads || trigger_held, canted);
    let fov = ctl.fov;
    let (candidates, cmap) = build_candidates(targets, ctl.policy);
    let ranked = aim::rank_targets(cam, &candidates, fov);
    debug.silent = silent;
    debug.trigger_held = trigger_held;
    debug.fire_held = fire_held;
    debug.ads_held = ads_engaged;
    debug.fov = fov;
    debug.engaged = false;
    debug.locked = None;
    debug.target = None;
    debug.shot_dir = None;
    debug.mouse_delta = (0, 0);
    debug.next = ranked
        .first()
        .map(|&(i, _)| target_debug(cam, &targets[cmap[i]]));
    if !(ads_engaged || (silent && fire_held)) {
        *locked = None;
        clear_silent_target();
        return None;
    }
    let smooth = ctl.smooth;
    let sens = ctl.sens;
    let Some(idx) =
        aim::select_target_locked(cam, &candidates, fov, *locked, aim::SWITCH_MARGIN_DEG)
    else {
        *locked = None;
        clear_silent_target();
        return None;
    };
    // Candidate index -> PlayerTarget index: the policy filter may have
    // dropped occluded targets, so these indices are not interchangeable.
    let ti = cmap[idx];
    *locked = Some(candidates[idx].id);
    debug.engaged = true;
    debug.locked = *locked;
    debug.target = Some(target_debug(cam, &targets[ti]));
    debug.next = ranked
        .iter()
        .find(|(i, _)| *i != idx)
        .map(|&(i, _)| target_debug(cam, &targets[cmap[i]]));
    if silent {
        debug.shot_dir = write_silent_target(cam, targets[ti].aim);
        return Some((targets[ti].root, 0, 0));
    }
    clear_silent_target();
    // The camera pose is only as fresh as the game's frame, so a relative
    // mouse correction may only be sent once per observation. Repeating it
    // against the same stale yaw compounds `smooth` into an overshoot.
    if !apply_motion {
        return Some((targets[ti].root, 0, 0));
    }
    let (dx, dy) = aim::mouse_delta(cam, targets[ti].aim, smooth, sens);
    debug.mouse_delta = (dx, dy);
    if dx != 0 || dy != 0 {
        if let Some(inp) = input.as_mut() {
            unsafe {
                inp.relative_motion(dx, dy);
            }
        }
    }
    Some((targets[ti].root, dx, dy))
}

const TARGET_LABEL_W: i32 = 500;
const TARGET_LABEL_H: i32 = 48;
const NEXT_LABEL_W: i32 = 350;
const NEXT_LABEL_H: i32 = 28;

unsafe fn draw_ring(overlay: &mut cmoverlay::Overlay, cx: i32, cy: i32, r: i32, rgb: u32) {
    let segs = 20;
    let mut prev: Option<(i32, i32)> = None;
    for i in 0..=segs {
        let a = i as f32 / segs as f32 * std::f32::consts::TAU;
        let x = cx + (r as f32 * a.cos()).round() as i32;
        let y = cy + (r as f32 * a.sin()).round() as i32;
        if let Some((px, py)) = prev {
            overlay.draw_line(px, py, x, y, rgb);
        }
        prev = Some((x, y));
    }
}

unsafe fn draw_corner_brackets(
    overlay: &mut cmoverlay::Overlay,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    rgb: u32,
) {
    let len = (w.min(h) / 4).clamp(7, 16);
    let t = 2;
    // top-left
    overlay.draw_rect(x, y, len, t, rgb, true);
    overlay.draw_rect(x, y, t, len, rgb, true);
    // top-right
    overlay.draw_rect(x + w - len, y, len, t, rgb, true);
    overlay.draw_rect(x + w - t, y, t, len, rgb, true);
    // bottom-left
    overlay.draw_rect(x, y + h - t, len, t, rgb, true);
    overlay.draw_rect(x, y + h - len, t, len, rgb, true);
    // bottom-right
    overlay.draw_rect(x + w - len, y + h - t, len, t, rgb, true);
    overlay.draw_rect(x + w - t, y + h - len, t, len, rgb, true);
}

unsafe fn render_label_surface(
    overlay: &cmoverlay::Overlay,
    surface: &cmoverlay::Surface,
    lines: &[(String, u32)],
    border: u32,
) {
    let dpy = overlay.display;
    let w = surface.width;
    let h = surface.height;
    surface.clear(dpy);
    surface.fill_alpha(dpy, 0, 0, w, h, 0x050A08, 0.84);
    surface.fill_alpha(dpy, 0, 0, w, 1, border, 1.0);
    surface.fill_alpha(dpy, 0, h - 1, w, 1, border, 1.0);
    surface.fill_alpha(dpy, 0, 0, 1, h, border, 1.0);
    surface.fill_alpha(dpy, w - 1, 0, 1, h, border, 1.0);
    let two = lines.len() > 1;
    for (i, (text, color)) in lines.iter().enumerate() {
        let y = if two { 6 + i as i32 * 19 } else { 7 };
        surface.text(dpy, 10, y, 2, text, *color, 1.0);
    }
}

fn target_label(dbg: &AimDebug) -> (Vec<(String, u32)>, String) {
    let Some(t) = &dbg.target else {
        return (Vec::new(), String::new());
    };
    let line1 = format!("TARGET  ANG {:>4.1}  DIST {:>4.1}M", t.angle, t.dist);
    let line2 = if let Some(dir) = dbg.shot_dir {
        format!("SILENT SHOT DIR  {:+.3} {:+.3} {:+.3}", dir.x, dir.y, dir.z)
    } else if dbg.mouse_delta != (0, 0) {
        format!(
            "MOUSE AIM  DX {}  DY {}",
            dbg.mouse_delta.0, dbg.mouse_delta.1
        )
    } else {
        "AIMBOT TARGET LOCKED".to_string()
    };
    let key = format!("{line1}|{line2}");
    (vec![(line1, COL_AIM_TARGET), (line2, 0xFFD54F)], key)
}

fn next_label(dbg: &AimDebug) -> (String, String) {
    let Some(t) = &dbg.next else {
        return (String::new(), String::new());
    };
    let line = format!("NEXT  ANG {:>4.1}  DIST {:>4.1}M", t.angle, t.dist);
    (line.clone(), line)
}

fn main() {
    let opts = parse_args();
    let pid = match opts.pid.or_else(|| discover_pid().ok()) {
        Some(p) => p,
        None => {
            eprintln!("cmaim: Combat Master not running (pass --pid)");
            std::process::exit(1);
        }
    };
    let mut game = match LiveGame::open(pid) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("cmaim: PID {pid}: {e}");
            std::process::exit(1);
        }
    };
    if opts.selftest {
        let mut players = read_players(&game.mem, game.player_root.as_ref());
        apply_actual_positions(&mut players);
        apply_aim_height(&mut players, read_aim_area());
        let cam = game.camera();
        println!("selftest pid={} players={}", game.pid, players.len());
        if let Some(c) = cam {
            println!(
                "camera pos=({:.3},{:.3},{:.3}) yaw={:.2} pitch={:.2} fov={:.2}",
                c.pos.x, c.pos.y, c.pos.z, c.yaw_deg, c.pitch_deg, c.fov_deg
            );
            for (i, p) in players.iter().enumerate() {
                let hp = c.project(p.head);
                let fp = c.project(p.feet);
                println!(
                    "  #{i} local={} root=0x{:x} pos=({:.3},{:.3},{:.3}) hp={} ads={:.3} head_angle={:.2} head_screen={:?} feet_screen={:?}",
                    p.is_local,
                    p.root,
                    p.pos.x,
                    p.pos.y,
                    p.pos.z,
                    p.hp,
                    p.ads,
                    c.angle_deg(p.head),
                    hp.map(|s| (s.x, s.y, s.depth)),
                    fp.map(|s| (s.x, s.y, s.depth)),
                );
            }
        } else {
            println!("camera: none");
        }
        return;
    }
    let mut overlay = match unsafe { cmoverlay::Overlay::open(&opts.display) } {
        Ok(o) => o,
        Err(e) => {
            eprintln!("cmaim: {e}");
            std::process::exit(1);
        }
    };
    let mut input = unsafe { x11::XInput::open(&opts.display) }.ok();
    if input.is_none() {
        eprintln!("cmaim: XTest input unavailable; aimbot disabled");
    }
    let mut gamepad = gamepad::Gamepad::open();
    let mut menu = menu::Menu::new();
    let menu_surface = unsafe { overlay.create_surface(menu::MENU_W, menu::MENU_H) };
    if menu_surface.is_none() {
        eprintln!("cmaim: menu surface unavailable (fallback visual)");
    }
    let mut menu_cache_key = String::new();
    let mut menu_input = MenuInputState::default();
    let target_label_surface = unsafe { overlay.create_surface(TARGET_LABEL_W, TARGET_LABEL_H) };
    let next_label_surface = unsafe { overlay.create_surface(NEXT_LABEL_W, NEXT_LABEL_H) };
    let mut target_label_key = String::new();
    let mut next_label_key = String::new();
    let mut frame: u64 = 0;
    // Per-phase frame profiling (written to /tmp/cmaim_perf.txt every 120
    // frames). This is how the aim/overlay cost is measured, not guessed.
    let mut prof = FrameProf::default();
    // Cached `/tmp/cmaim_*` control values, refreshed on CONTROL_TTL_MS
    // instead of being re-read from the filesystem every frame.
    let mut controls = Controls::default();
    // Throttled combined X11 input poll (see XPOLL_TTL_MS).
    let mut xpoll = x11::Poll::default();
    let mut xpoll_at: Option<Instant> = None;
    let mut aim_lock: Option<u64> = None;
    // Mtime of the last camera observation the aim was applied to (see
    // camera_sample_is_fresh); gates corrections to one per camera frame.
    let mut cam_token: Option<std::time::SystemTime> = None;
    // XP Lobby unattended play (opt-in via /tmp/cmaim_xp_lobby).
    let mut xp_autoplay = xplobby::AutoPlay::new(xplobby::Config::default());
    let mut xp_prev_actions = xplobby::Actions::default();
    let mut xp_prev_in_match = false;
    let mut xp_report_frames: u32 = 0;
    let mut xp_requeue_release = false;
    // Lobby script read from the control file (refreshed on SCRIPT_TTL_MS).
    let mut xp_script_src = String::new();
    let mut xp_script_at: Option<Instant> = None;
    // Wallbang measurement: one probe window per firing burst, plus a
    // monotonic clock for burst durations.
    let mut shot_probe = wallbang::ShotProbe::new();
    let mut death_counter = wallbang::DeathCounter::new();
    let wallbang_ms = Instant::now();
    let mut wallbang_last_summary_ms: u64 = 0;
    loop {
        let frame_t0 = Instant::now();
        prof.start_frame(frame_t0);
        controls.refresh(frame_t0);
        if !exists("/tmp/cmaim_enabled") {
            aim_lock = None;
            unsafe {
                overlay.clear();
                overlay.flush();
            }
            thread::sleep(Duration::from_millis(200));
            continue;
        }
        let mut players = read_players(&game.mem, game.player_root.as_ref());
        apply_actual_positions(&mut players);
        let envelope = read_player_envelope();
        prof.mark(Phase::Setup, frame_t0);
        apply_player_bounds(&mut players, envelope.bounds.as_ref());
        apply_player_bones(&mut players, envelope.bones.as_ref());
        apply_player_visibility(&mut players, envelope.vis.as_ref());
        apply_player_teams(&mut players, envelope.teams.as_ref());
        if players.is_empty() {
            // While idle (menu/results) PlayerRoot.static_fields is legitimately
            // null, so only re-read the cached class here. A full class scan is
            // seconds of work and is reserved for the cached-address-is-gone case.
            game.maybe_rescan(frame);
        }
        if xp_requeue_release {
            if let Some(inp) = input.as_mut() {
                unsafe { inp.key_event(0x0020, false) };
            }
            xp_requeue_release = false;
        }
        let cam = match game.camera() {
            Some(c) => c,
            None => {
                aim_lock = None;
                unsafe {
                    overlay.clear();
                    overlay.flush();
                }
                frame += 1;
                thread::sleep(Duration::from_millis(16));
                continue;
            }
        };
        let local_alive = players
            .iter()
            .find(|p| p.is_local)
            .map(|p| p.hp > 0)
            .unwrap_or(false);
        let cam_valid = cam.pos.x.abs() > 0.05 || cam.pos.z.abs() > 0.05;
        let pad_buttons = gamepad.menu_buttons();
        let pad_trigger = gamepad.left_trigger_down().unwrap_or(false);
        let pad_fire = gamepad.right_trigger_down().unwrap_or(false);
        // One combined X11 poll (a single XQueryPointer + XQueryKeymap)
        // instead of three separate synchronous round-trips per frame, and
        // only on a short TTL: a human button cannot change meaningfully in
        // 8 ms, so at 220 fps this saved ~110 round-trips/second.
        let xpoll_due = xpoll_at
            .map(|t| t.elapsed().as_millis() as u64 >= XPOLL_TTL_MS)
            .unwrap_or(true);
        if xpoll_due {
            if let Some(i) = input.as_mut() {
                xpoll = unsafe { i.poll() };
            }
            xpoll_at = Some(Instant::now());
        }
        let mouse_trigger = xpoll.right.unwrap_or(false);
        let mouse_fire = xpoll.left.unwrap_or(false);
        let keys = xpoll.keys;
        let local = players.iter().find(|p| p.is_local);
        let ads_held = pad_trigger
            || mouse_trigger
            || pad_buttons.ads_trigger
            || local
                .map(|p| p.want_ads || p.want_canted_ads || p.ads > 0.05)
                .unwrap_or(false);
        let toggle_signal = (ads_held && pad_buttons.right_stick_click) || keys.toggle;
        if edge(toggle_signal, &mut menu_input.prev_toggle) {
            menu.handle(menu::Action::Toggle);
        }
        if menu.open {
            let up = pad_buttons.up || keys.up;
            let down = pad_buttons.down || keys.down;
            let left = pad_buttons.left || keys.left;
            let right = pad_buttons.right || keys.right;
            let select = pad_buttons.select || keys.select;
            let back = pad_buttons.back || keys.back;
            if edge(up, &mut menu_input.prev_up) {
                menu.handle(menu::Action::Up);
            }
            if edge(down, &mut menu_input.prev_down) {
                menu.handle(menu::Action::Down);
            }
            if edge(left, &mut menu_input.prev_left) {
                menu.handle(menu::Action::Left);
            }
            if edge(right, &mut menu_input.prev_right) {
                menu.handle(menu::Action::Right);
            }
            if edge(select, &mut menu_input.prev_select) {
                menu.handle(menu::Action::Select);
            }
            if edge(back, &mut menu_input.prev_back) {
                menu.handle(menu::Action::Back);
            }
        }
        let want_fire = local.map(|p| p.want_fire).unwrap_or(false);
        // Apply aim area after menu input so an in-menu preset change moves
        // the marker/aim point on the same frame.
        let aim_area = if menu.open {
            AimArea::parse(menu.preset_key())
        } else {
            controls.aim_area
        };
        apply_aim_height(&mut players, aim_area);

        // XP Lobby unattended play: when /tmp/cmaim_xp_lobby exists, drive the
        // aimbot by synthesizing real ADS/fire button presses (the same input
        // the human would give) and tap the requeue key when the report is up.
        let xp_enabled = exists(XP_LOBBY_PATH);
        if xp_enabled {
            // The control file doubles as the lobby script: its content is a
            // whitespace separated list of `key[:hold[:wait]]` steps. Re-read on
            // a TTL (not per frame) and reinstall only when it changed.
            let due = xp_script_at
                .map(|t| t.elapsed().as_millis() as u64 >= CONTROL_TTL_MS)
                .unwrap_or(true);
            if due {
                xp_script_at = Some(Instant::now());
                let src = fs::read_to_string(XP_LOBBY_PATH).unwrap_or_default();
                if src != xp_script_src {
                    xp_script_src = src;
                    xp_autoplay.set_script(xplobby::parse_script(&xp_script_src));
                }
            }
            // The after-action report follows the match: players were present
            // on an earlier frame and are gone now.
            let report_open = if players.is_empty() && xp_prev_in_match {
                xp_report_frames += 1;
                xp_report_frames <= 600
            } else {
                xp_report_frames = 0;
                false
            };
            xp_prev_in_match = !players.is_empty();
            // The unattended driver fires when the crosshair is on an ENEMY:
            // its aim error and `enemy_alive` must ignore teammates exactly
            // like the ESP and the aimbot, or it would burst-fire at a teammate
            // and never start a burst at an enemy standing behind one.
            let local_team = local_team_of(&players);
            let (ex, ey) = players
                .iter()
                .filter(|p| is_enemy(local_team, p) && p.hp > 0)
                .map(|p| aim::angle_error(&cam, p.aim))
                .min_by(|a, b| {
                    (a.0 * a.0 + a.1 * a.1)
                        .partial_cmp(&(b.0 * b.0 + b.1 * b.1))
                        .unwrap()
                })
                .unwrap_or((f32::NAN, f32::NAN));
            let view = xplobby::WorldView {
                in_match: !players.is_empty(),
                enemy_alive: players.iter().any(|p| is_enemy(local_team, p) && p.hp > 0),
                aim_error_deg: (ex, ey),
                local_alive,
                report_open,
            };
            let acts = xp_autoplay.step(&view, Instant::now());
            if acts.hold_ads {
                if !xp_prev_actions.hold_ads {
                    if let Some(inp) = input.as_mut() {
                        unsafe { inp.button_event(3, true) };
                    }
                }
            } else if xp_prev_actions.hold_ads {
                if let Some(inp) = input.as_mut() {
                    unsafe { inp.button_event(3, false) };
                }
            }
            if acts.hold_fire {
                if !xp_prev_actions.hold_fire {
                    if let Some(inp) = input.as_mut() {
                        unsafe { inp.button_event(1, true) };
                    }
                }
            } else if xp_prev_actions.hold_fire {
                if let Some(inp) = input.as_mut() {
                    unsafe { inp.button_event(1, false) };
                }
            }
            xp_prev_actions = acts;
            // Lobby script keys: press/release edges from the script state
            // machine (create the private custom lobby, press Start). These
            // carry their own timing (hold_ms / wait_ms), so no extra release
            // scheduling is needed here.
            if let Some(k) = acts.release {
                if let Some(inp) = input.as_mut() {
                    unsafe { inp.key_event(k, false) };
                }
            }
            if let Some(k) = acts.press {
                if let Some(inp) = input.as_mut() {
                    unsafe { inp.key_event(k, true) };
                }
            }
            if acts.tap_requeue {
                // Tap Space then schedule its release on the next frame: the
                // custom-match "Play" / report "Continue" buttons both accept
                // keyboard submit and this avoids a zero-length press.
                if let Some(inp) = input.as_mut() {
                    unsafe { inp.key_event(0x0020, true) };
                }
                xp_requeue_release = true;
            }
        } else {
            if xp_prev_actions.hold_ads || xp_prev_actions.hold_fire {
                if let Some(inp) = input.as_mut() {
                    unsafe {
                        if xp_prev_actions.hold_ads {
                            inp.button_event(3, false);
                        }
                        inp.button_event(1, false);
                    }
                }
            }
            // Turning the driver off must not leave a lobby key held down.
            if let Some(k) = xp_autoplay.release_lobby_key() {
                if let Some(inp) = input.as_mut() {
                    unsafe { inp.key_event(k, false) };
                }
            }
            xp_prev_actions = xplobby::Actions::default();
        }
        let trigger_held = pad_trigger || mouse_trigger;
        let fire_held = pad_fire || mouse_fire || want_fire;
        let silent = controls.silent;
        prof.mark(Phase::Input, frame_t0);
        let aim_enabled = local_alive && cam_valid && !menu.open && !controls.aim_off;
        let mut aim_debug = AimDebug {
            silent,
            trigger_held,
            fire_held,
            ..Default::default()
        };
        let mut aim_dbg: Option<(u64, i32, i32)> = None;
        // The camera pose refreshes at the game's own rate (~46 Hz) while this
        // loop runs at ~220 Hz. Applying `smooth` per loop iteration meant
        // several compounding corrections per camera observation, all computed
        // from the same stale yaw — the aim overshot the head and had to come
        // back. Gate mouse corrections on a genuinely new observation; the
        // overlay still runs at the full loop rate.
        let cam_token_now = camera_state_token();
        let cam_fresh = camera_sample_is_fresh(cam_token, cam_token_now);
        if aim_enabled && (input.is_some() || silent) {
            if cam_fresh {
                cam_token = cam_token_now;
            }
            aim_dbg = aim_step(
                &cam,
                &players,
                &mut input,
                &mut aim_lock,
                trigger_held,
                fire_held,
                silent,
                cam_fresh,
                &controls,
                &mut aim_debug,
            );
        } else {
            aim_lock = None;
            clear_silent_target();
            fill_aim_preview(&cam, &players, &mut aim_debug, &controls);
        }
        // Wallbang measurement: a burst at a target feeds that target's health
        // and CHAMS visibility to the shot probe. When firing stops the window
        // stays open for `wallbang::TAIL_MS` watching the same target's health,
        // because server-authoritative damage lands a few frames late; the
        // completed window is appended to /tmp/cmaim_wallbang.log.
        {
            let now_ms = wallbang_ms.elapsed().as_millis() as u64;
            let sample_of = |p: &PlayerTarget| wallbang::ShotSample {
                root: p.root,
                hp: p.hp,
                vis: wallbang::Visibility::from_flag(p.visible),
            };
            let firing = aim_dbg.is_some() && fire_held && aim_debug.engaged;
            let firing_sample = if firing {
                aim_debug
                    .target
                    .as_ref()
                    .and_then(|t| players.iter().find(|p| p.root == t.root))
                    .map(sample_of)
            } else {
                None
            };
            // Post-burst tail: keep watching whoever the open window belongs to.
            let tail_sample = firing_sample
                .as_ref()
                .map(|s| s.root)
                .or_else(|| shot_probe.pending_root());
            let tracked = tail_sample
                .and_then(|root| players.iter().find(|p| p.root == root))
                .map(sample_of);
            for rec in shot_probe.step(now_ms, firing_sample, tracked) {
                log_probe_record(&rec);
            }
            // Background control: how often do enemies die while we are NOT
            // shooting them? Bots kill each other, and one bullet is a kill, so
            // a lone occluded "kill" only means something next to this rate.
            let hp: Vec<(u64, i32)> = players
                .iter()
                .filter(|p| !p.is_local)
                .map(|p| (p.root, p.hp))
                .collect();
            let fired_at = if firing {
                aim_debug.target.as_ref().map(|t| t.root)
            } else {
                None
            };
            death_counter.step(now_ms, &hp, fired_at);
            if now_ms.saturating_sub(wallbang_last_summary_ms) >= 30_000 {
                wallbang_last_summary_ms = now_ms;
                log_probe_line(&death_counter.summary_line());
            }
        }
        let show_debug = menu::aim_debug_enabled();
        prof.mark(Phase::Aim, frame_t0);
        let (tgt_lines, tgt_key) = target_label(&aim_debug);
        let (next_line, next_key) = next_label(&aim_debug);
        unsafe {
            overlay.clear();
            if local_alive && cam_valid {
                draw_esp(&mut overlay, &cam, &players, &aim_debug);
                draw_radar(&mut overlay, &cam, &players);
            }
            if show_debug && local_alive && cam_valid {
                let center_x = overlay.width / 2;
                let center_y = overlay.height / 2;
                // Redirect line from the physical crosshair to the silent-aim
                // target point (shows exactly what the bullet is being sent to).
                if let Some(t) = &aim_debug.target {
                    if let Some(ap) = cam.project(t.aim) {
                        let px = ap.x.round() as i32;
                        let py = ap.y.round() as i32;
                        if aim_debug.engaged {
                            overlay.draw_line(center_x, center_y, px, py, COL_AIM_TARGET);
                            draw_ring(&mut overlay, center_x, center_y, 8, COL_AIM_TARGET);
                        }
                        if let Some(surf) = target_label_surface.as_ref() {
                            if !tgt_lines.is_empty()
                                && tgt_key != target_label_key
                                && frame % 4 == 0
                            {
                                render_label_surface(&overlay, surf, &tgt_lines, COL_AIM_TARGET);
                                target_label_key = tgt_key.clone();
                            }
                            let lx = if px + 18 + TARGET_LABEL_W > overlay.width - 8 {
                                px - TARGET_LABEL_W - 18
                            } else {
                                px + 18
                            }
                            .clamp(8, (overlay.width - TARGET_LABEL_W - 8).max(8));
                            let ly =
                                (py - 62).clamp(8, (overlay.height - TARGET_LABEL_H - 8).max(8));
                            overlay.composite_surface(surf, lx, ly);
                        }
                    }
                }
                if let Some(t) = &aim_debug.next {
                    if let Some(np) = cam.project(t.aim) {
                        let nx = np.x.round() as i32;
                        let ny = np.y.round() as i32;
                        if let Some(surf) = next_label_surface.as_ref() {
                            if !next_line.is_empty() && next_key != next_label_key {
                                render_label_surface(
                                    &overlay,
                                    surf,
                                    &[(next_line.clone(), COL_AIM_NEXT)],
                                    COL_AIM_NEXT,
                                );
                                next_label_key = next_key.clone();
                            }
                            let lx = if nx + 16 + NEXT_LABEL_W > overlay.width - 8 {
                                nx - NEXT_LABEL_W - 16
                            } else {
                                nx + 16
                            }
                            .clamp(8, (overlay.width - NEXT_LABEL_W - 8).max(8));
                            let ly = (ny + 14).clamp(8, (overlay.height - NEXT_LABEL_H - 8).max(8));
                            overlay.composite_surface(surf, lx, ly);
                        }
                    }
                }
            }
            if menu.open {
                if let Some(surf) = menu_surface.as_ref() {
                    let key = menu.cache_key();
                    if key != menu_cache_key {
                        menu::render_surface(&overlay, surf, &menu);
                        menu_cache_key = key;
                    }
                    let mx = ((overlay.width - menu::MENU_W) / 2).max(0);
                    let my = ((overlay.height - menu::MENU_H) / 2).max(0);
                    overlay.composite_surface(surf, mx, my);
                }
            }
            overlay.flush();
        }
        prof.mark(Phase::Draw, frame_t0);
        let debug_state = exists("/tmp/cmaim_state_on");
        if debug_state && frame % 3 == 0 {
            let local = players.iter().find(|p| p.is_local);
            let mut state = format!(
                "frame={} cam=({:.3},{:.3},{:.3}) yaw={:.2} pitch={:.2} fov={:.2} local_ads={:.3} want_ads={} canted={} pad={} mouse={} fire={} players={} aim={:?} lock={:?}\n",
                frame,
                cam.pos.x,
                cam.pos.y,
                cam.pos.z,
                cam.yaw_deg,
                cam.pitch_deg,
                cam.fov_deg,
                local.map(|p| p.ads).unwrap_or(0.0),
                local.map(|p| p.want_ads).unwrap_or(false),
                local.map(|p| p.want_canted_ads).unwrap_or(false),
                pad_trigger,
                mouse_trigger,
                fire_held,
                players.len(),
                aim_dbg,
                aim_lock
            );
            for (i, p) in players.iter().enumerate() {
                let sp = cam.project(p.head);
                let fp = cam.project(p.feet);
                let ap = cam.project(p.aim);
                state.push_str(&format!(
                    "#{i} local={} hp={} pos=({:.2},{:.2},{:.2}) ang={:.1} aim_ang={:.1} head={:?} feet={:?} aim={:?}\n",
                    p.is_local,
                    p.hp,
                    p.pos.x,
                    p.pos.y,
                    p.pos.z,
                    cam.angle_deg(p.head),
                    cam.angle_deg(p.aim),
                    sp.map(|s| (s.x.round() as i32, s.y.round() as i32)),
                    fp.map(|s| (s.x.round() as i32, s.y.round() as i32)),
                    ap.map(|s| (s.x.round() as i32, s.y.round() as i32)),
                ));
            }
            let _ = fs::write("/tmp/cmaim_state.txt", state);
        }
        if debug_state && frame % 180 == 0 {
            let local = players
                .iter()
                .find(|p| p.is_local)
                .map(|p| format!("root=0x{:x} ads={:.3}", p.root, p.ads))
                .unwrap_or_else(|| "none".into());
            eprintln!(
                "cmaim: pid={} frame={} players={} local={} cam=({:.2},{:.2},{:.2}) yaw={:.2} pitch={:.2} fov={:.1}",
                game.pid,
                frame,
                players.len(),
                local,
                cam.pos.x,
                cam.pos.y,
                cam.pos.z,
                cam.yaw_deg,
                cam.pitch_deg,
                cam.fov_deg
            );
            for (i, p) in players.iter().enumerate() {
                let head = cam.project(p.head);
                eprintln!(
                    "  #{i} local={} hp={} pos=({:.2},{:.2},{:.2}) ang={:.1} screen=({},{})",
                    p.is_local,
                    p.hp,
                    p.pos.x,
                    p.pos.y,
                    p.pos.z,
                    cam.angle_deg(p.head),
                    head.map(|s| s.x.round() as i32).unwrap_or(-9999),
                    head.map(|s| s.y.round() as i32).unwrap_or(-9999),
                );
            }
        }
        frame += 1;
        prof.mark(Phase::Tail, frame_t0);
        let sleep_start = Instant::now();
        if let Some(rem) = pace_delay(frame_t0.elapsed(), Duration::from_millis(LOOP_PERIOD_MS)) {
            thread::sleep(rem);
        }
        prof.mark_sleep(sleep_start.elapsed());
        prof.mark_wall(frame_t0);
        prof.finish_frame();
    }
}

/// How long to sleep at the end of a frame that has already used `elapsed`
/// of its `period` budget. Returns `None` when the frame overran the period
/// (yield nothing and start the next frame immediately).
///
/// Replaces the old unconditional `sleep(16ms)`, which capped the whole loop
/// at ~54 Hz regardless of how fast the work was.
fn pace_delay(elapsed: Duration, period: Duration) -> Option<Duration> {
    period.checked_sub(elapsed).filter(|d| !d.is_zero())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_yields_only_the_remaining_budget() {
        let period = Duration::from_millis(4);
        // Work that finished in 1 ms yields the remaining 3 ms.
        assert_eq!(
            pace_delay(Duration::from_millis(1), period),
            Some(period - Duration::from_millis(1))
        );
        // A frame that already spent its budget yields nothing (never negative).
        assert_eq!(pace_delay(Duration::from_millis(4), period), None);
        assert_eq!(pace_delay(Duration::from_millis(25), period), None);
        // A fast loop must never be capped at the old 54 Hz sleep(16).
        assert!(pace_delay(Duration::from_micros(200), period).unwrap() < Duration::from_millis(4));
    }

    #[test]
    fn controls_cache_holds_values_between_refreshes() {
        let mut c = Controls::default();
        // First refresh always reads.
        assert!(c.refresh(Instant::now()));
        // An immediate second refresh is a no-op (cache still fresh).
        assert!(!c.refresh(Instant::now()));
        // Past the TTL it refreshes again.
        let later = Instant::now() + Duration::from_millis(CONTROL_TTL_MS + 1);
        assert!(c.refresh(later));
        // Sanity: the cached fov/sens fall back to the documented defaults
        // when the control files are missing, and stay finite either way.
        assert!(c.fov.is_finite() && c.sens >= 0.05);
    }

    #[test]
    fn parses_camera_state_pose() {
        let text = "pos 10.5 -2.25 30.0\nfwd 0.0 -0.5 0.8660254\nup 0.0 0.8660254 0.5\nright 1.0 0.0 0.0\nfov 40.0\n";
        let (pos, yaw, pitch, fov) = parse_camera_state(text).expect("camera state");
        assert!((pos.x - 10.5).abs() < 1e-3 && (pos.y + 2.25).abs() < 1e-3);
        assert!(yaw.abs() < 1e-2);
        assert!((pitch - 30.0).abs() < 1e-2);
        assert!((fov - 40.0).abs() < 1e-3);
    }

    #[test]
    fn rejects_incomplete_or_nonfinite_camera_state() {
        assert!(parse_camera_state("pos 1 2 3\nfov 60\n").is_none());
        assert!(parse_camera_state("pos NaN 2 3\nfwd 0 0 1\nfov 60\n").is_none());
        assert!(parse_camera_state("pos 1 2 3\nfwd 0 0 0\nfov 60\n").is_none());
        assert!(parse_camera_state("pos 1 2 3\nfwd 0 0 1\nfov NaN\n").is_none());
    }

    #[test]
    fn parses_players_state_and_ignores_bad_lines() {
        let text = "player 7f8da57312a0 1.5 -2.0 3.25 1 1\nplayer zz 1 2 3 0 0\nplayer 7f8d8f002d20 NaN 2 3 0 0\nplayer 7f8d8f002d20 4.0 5.0 -6.0 0 1\n";
        let map = parse_players_state(text);
        assert_eq!(map.len(), 2);
        let local = map.get(&0x7f8da57312a0).expect("local line");
        assert!((local.x - 1.5).abs() < 1e-3 && (local.z - 3.25).abs() < 1e-3);
        let enemy = map.get(&0x7f8d8f002d20).expect("enemy line");
        assert!((enemy.y - 5.0).abs() < 1e-3);
    }

    #[test]
    fn aim_area_presets_use_player_root_with_crouch_scaling() {
        // Standing bounds span 2.40 => scale 1.0; heights are above PlayerRoot.
        let feet = 0.11;
        assert!((adaptive_aim_y(feet, AimArea::Head, Some((0.0, 2.4))) - 1.61).abs() < 1e-3);
        assert!((adaptive_aim_y(feet, AimArea::Neck, Some((0.0, 2.4))) - 1.43).abs() < 1e-3);
        assert!((adaptive_aim_y(feet, AimArea::Chest, Some((0.0, 2.4))) - 1.11).abs() < 1e-3);
        assert!((adaptive_aim_y(feet, AimArea::Stomach, Some((0.0, 2.4))) - 0.86).abs() < 1e-3);
        assert!((adaptive_aim_y(feet, AimArea::Legs, Some((0.0, 2.4))) - 0.51).abs() < 1e-3);
        // Crouched bounds span 1.68 => scale 0.7; chest drops to 0.81 m world.
        let crouch = adaptive_aim_y(feet, AimArea::Chest, Some((0.0, 1.68)));
        assert!((crouch - 0.81).abs() < 1e-3);
        // Missing bounds uses scale 1.0 (standing height above PlayerRoot).
        assert!((adaptive_aim_y(feet, AimArea::Head, None) - 1.61).abs() < 1e-4);
        assert_eq!(AimArea::parse("neck"), AimArea::Neck);
        assert_eq!(AimArea::parse("stomach"), AimArea::Stomach);
        assert_eq!(AimArea::parse("legs"), AimArea::Legs);
        assert_eq!(AimArea::parse("unknown"), AimArea::Chest);
    }

    #[test]
    fn parses_player_bounds_and_skips_bad_lines() {
        let text = "bounds 7f8da57312a0 0.1000 1.8500\nbounds zz 0 1\nbounds 7f8d8f002d20 1.0 0.5\nbounds 7f8d8f002d30 0.2 1.4\n";
        let map = parse_player_bounds(text);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(&0x7f8da57312a0), Some(&(0.1, 1.85)));
        assert_eq!(map.get(&0x7f8d8f002d30), Some(&(0.2, 1.4)));
    }

    #[test]
    fn parses_team_lines_and_filters_teammates_only() {
        let text = concat!(
            "team 7f8da57312a0 1\n",
            "team 7f8d8f002d20 2\n",
            "team 7f8d8f002d30 0\n",
            "team zz 1\n",
            "team 7f8d8f002d40 x\n",
            "player 7f8da57312a0 0 0 0 1 1\n"
        );
        let map = parse_player_teams(text);
        assert_eq!(map.len(), 3);
        assert_eq!(map.get(&0x7f8da57312a0), Some(&1));
        assert_eq!(map.get(&0x7f8d8f002d20), Some(&2));
        assert_eq!(map.get(&0x7f8d8f002d30), Some(&0));
        // Only a real team match suppresses a target: FFA (`0`) and unknown
        // (`None`) must never hide everybody.
        assert!(is_teammate(Some(1), Some(1)));
        assert!(!is_teammate(Some(1), Some(2)));
        assert!(!is_teammate(Some(1), Some(0)));
        assert!(!is_teammate(Some(0), Some(0)));
        assert!(!is_teammate(None, Some(1)));
        assert!(!is_teammate(Some(1), None));
        assert!(!is_teammate(None, None));
    }

    #[test]
    fn build_candidates_skips_same_team_players() {
        let mk = |root: u64, local: bool, team: u8| PlayerTarget {
            root,
            is_local: local,
            pos: Vec3::new(0.0, 0.0, 0.0),
            hp: 100,
            team,
            head: Vec3::new(0.0, 1.54, 0.0),
            feet: Vec3::new(0.0, 0.0, 0.0),
            aim: Vec3::new(0.0, 1.0, 0.0),
            bounds: None,
            bones: BoneSet::default(),
            visible: Some(true),
            ads: 0.0,
            want_ads: false,
            want_canted_ads: false,
            want_fire: false,
        };
        // Local player on team 1: the team-1 mate is dropped, team 2 and the
        // unknown-team player are both still aimable.
        let targets = [
            mk(1, true, 1),
            mk(2, false, 1),
            mk(3, false, 2),
            mk(4, false, 0),
        ];
        let (c, map) = build_candidates(&targets, wallbang::TargetPolicy::VisibleOnly);
        let ids: Vec<u64> = c.iter().map(|x| x.id).collect();
        assert!(ids.contains(&3), "enemy must stay aimable: {ids:?}");
        assert!(ids.contains(&4), "unknown team must stay aimable: {ids:?}");
        assert!(!ids.contains(&2), "teammate must be filtered out: {ids:?}");
        assert!(map
            .iter()
            .all(|&i| targets[i].team != 1 || targets[i].is_local));
        // Free-for-all (everyone team 0) filters nobody: every other player
        // stays aimable, and the local player is never a candidate.
        let ffa = [mk(1, true, 0), mk(2, false, 0), mk(3, false, 0)];
        let (fc, _) = build_candidates(&ffa, wallbang::TargetPolicy::VisibleOnly);
        let fids: Vec<u64> = fc.iter().map(|x| x.id).collect();
        assert_eq!(fids, vec![2, 3]);
    }

    /// The ESP draw and the aim/trigger gate must use the same team rule as
    /// the aimbot candidate list: a teammate gets no box and no engagement,
    /// while free-for-all / unknown teams keep every other player visible and
    /// aimable (Cody: "dont draw the red esp box or even let the aimbot engage
    /// unless the player is not on your team").
    #[test]
    fn teammates_are_never_drawn_or_engaged() {
        let mk = |root: u64, local: bool, team: u8| PlayerTarget {
            root,
            is_local: local,
            pos: Vec3::new(0.0, 0.0, 0.0),
            hp: 100,
            team,
            head: Vec3::new(0.0, 1.54, 0.0),
            feet: Vec3::new(0.0, 0.0, 0.0),
            aim: Vec3::new(0.0, 1.0, 0.0),
            bounds: None,
            bones: BoneSet::default(),
            visible: Some(true),
            ads: 0.0,
            want_ads: false,
            want_canted_ads: false,
            want_fire: false,
        };
        // Team match: local on team 1, mate on team 1, enemy on team 2.
        let team_match = [mk(1, true, 1), mk(2, false, 1), mk(3, false, 2)];
        let lt = local_team_of(&team_match);
        assert_eq!(lt, Some(1));
        // ESP/radar gate: teammate skipped, enemy drawn, local never drawn.
        assert!(
            !is_enemy(lt, &team_match[0]),
            "local player is not an enemy"
        );
        assert!(!is_enemy(lt, &team_match[1]), "teammate must not be drawn");
        assert!(is_enemy(lt, &team_match[2]), "enemy must still be drawn");
        // Aim/trigger gate: exactly the same answer, so a teammate can never
        // become a target or receive a synthesized shot.
        let (c, map) = build_candidates(&team_match, wallbang::TargetPolicy::VisibleOnly);
        let aimable: Vec<u64> = c.iter().map(|x| x.id).collect();
        assert_eq!(aimable, vec![3], "only the enemy may be engaged");
        assert!(map.iter().all(|&i| is_enemy(lt, &team_match[i])));
        // No local player known: team gate falls back to "everyone else".
        assert!(is_enemy(None, &team_match[1]));
        // Free-for-all (all team 0): every other player is drawn and aimable.
        let ffa = [mk(1, true, 0), mk(2, false, 0), mk(3, false, 0)];
        let flt = local_team_of(&ffa);
        assert_eq!(flt, Some(0));
        assert!(is_enemy(flt, &ffa[1]) && is_enemy(flt, &ffa[2]));
        assert!(!is_enemy(flt, &ffa[0]));
    }

    #[test]
    fn parses_visibility_lines_and_skips_bad_ones() {
        let text = concat!(
            "vis 7f8da57312a0 1\n",
            "vis 7f8d8f002d20 0\n",
            "vis zz 1\n",
            "vis 7f8d8f002d30\n",
            "bounds 7f8da57312a0 0.1 1.85\n"
        );
        let map = parse_player_visibility(text);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(&0x7f8da57312a0), Some(&true));
        assert_eq!(map.get(&0x7f8d8f002d20), Some(&false));
    }

    #[test]
    fn target_policy_filters_occluded_candidates_only_when_configured() {
        let mk = |root: u64, hp: i32, visible: Option<bool>| PlayerTarget {
            root,
            is_local: false,
            pos: Vec3::new(0.0, 0.0, 0.0),
            hp,
            team: 0,
            head: Vec3::new(0.0, 1.54, 0.0),
            feet: Vec3::new(0.0, 0.0, 0.0),
            aim: Vec3::new(0.0, 1.0, 0.0),
            bounds: None,
            bones: BoneSet::default(),
            visible,
            ads: 0.0,
            want_ads: false,
            want_canted_ads: false,
            want_fire: false,
        };
        let targets = [
            mk(1, 100, Some(true)),
            mk(2, 100, Some(false)),
            mk(3, 100, None),
        ];
        // Opt-in policy: nothing is filtered out (the wallbang measurement
        // setting, kept as an explicit choice).
        let (any, any_map) = build_candidates(&targets, wallbang::TargetPolicy::AllowOccluded);
        assert_eq!(any.len(), 3);
        assert!(any.iter().any(|c| c.id == 2));
        // No filtering => candidate index == target index.
        assert_eq!(any_map, vec![0, 1, 2]);
        // Default policy: the occluded target (id 2) is skipped, but the one
        // with no visibility data (id 3, Unknown) is kept so a missing CHAMS
        // signal cannot disable the aimbot.
        let (vis, vis_map) = build_candidates(&targets, wallbang::TargetPolicy::VisibleOnly);
        assert_eq!(vis.len(), 2);
        assert_eq!(vis[0].id, 1);
        assert_eq!(vis[1].id, 3);
        // The map is what keeps aim pointed at the right player after
        // filtering: candidate 1 is target 2 (id 3), NOT target 1 (id 2, which
        // is the occluded one that was filtered out).
        assert_eq!(vis_map, vec![0, 2]);
        assert_eq!(targets[vis_map[1]].root, 3);
        assert_eq!(targets[vis_map[1]].root, vis[1].id);
    }

    #[test]
    fn visibility_map_is_applied_per_player_root() {
        let mut vis = PlayerVisibility::new();
        vis.insert(0x10, true);
        vis.insert(0x20, false);
        let mut targets = [
            PlayerTarget {
                root: 0x10,
                is_local: false,
                pos: Vec3::new(0.0, 0.0, 0.0),
                hp: 100,
                team: 0,
                head: Vec3::new(0.0, 1.54, 0.0),
                feet: Vec3::new(0.0, 0.0, 0.0),
                aim: Vec3::new(0.0, 1.0, 0.0),
                bounds: None,
                bones: BoneSet::default(),
                visible: None,
                ads: 0.0,
                want_ads: false,
                want_canted_ads: false,
                want_fire: false,
            },
            PlayerTarget {
                root: 0x20,
                is_local: false,
                pos: Vec3::new(0.0, 0.0, 0.0),
                hp: 100,
                team: 0,
                head: Vec3::new(0.0, 1.54, 0.0),
                feet: Vec3::new(0.0, 0.0, 0.0),
                aim: Vec3::new(0.0, 1.0, 0.0),
                bounds: None,
                bones: BoneSet::default(),
                visible: None,
                ads: 0.0,
                want_ads: false,
                want_canted_ads: false,
                want_fire: false,
            },
            PlayerTarget {
                root: 0x30,
                is_local: false,
                pos: Vec3::new(0.0, 0.0, 0.0),
                hp: 100,
                team: 0,
                head: Vec3::new(0.0, 1.54, 0.0),
                feet: Vec3::new(0.0, 0.0, 0.0),
                aim: Vec3::new(0.0, 1.0, 0.0),
                bounds: None,
                bones: BoneSet::default(),
                visible: None,
                ads: 0.0,
                want_ads: false,
                want_canted_ads: false,
                want_fire: false,
            },
        ];
        apply_player_visibility(&mut targets, Some(&vis));
        assert_eq!(targets[0].visible, Some(true));
        assert_eq!(targets[1].visible, Some(false));
        // No chams line for this player this tick => unknown, not occluded.
        assert_eq!(targets[2].visible, None);
        // Stale file: every player resets to unknown so a dead chams cannot
        // leave a stale "visible" flag pinned on.
        apply_player_visibility(&mut targets, None);
        assert!(targets.iter().all(|t| t.visible.is_none()));
    }

    #[test]
    fn parses_bone_points_and_skips_bad_lines() {
        let text = concat!(
            "bone 7f8da57312a0 head -1.5000 1.8500 2.2500\n",
            "bone 7f8da57312a0 chest -1.5000 1.2000 2.2500\n",
            "bone 7f8da57312a0 lowest -1.5000 0.0200 2.2500\n",
            "bounds 7f8da57312a0 0.1 1.85\n",
            "bone zz head 0 1 0\n",
            "bone 7f8da57312a0 head 1 2\n",
            "bone 7f8da57312a0 ear 1 2 3\n",
            "bone 7f8da57312a0 head 1 NaN 3\n"
        );
        let map = parse_player_bones(text);
        let set = map.get(&0x7f8da57312a0).expect("player entry");
        assert_eq!(set.head, Some(Vec3::new(-1.5, 1.85, 2.25)));
        assert_eq!(set.chest, Some(Vec3::new(-1.5, 1.2, 2.25)));
        assert_eq!(set.lowest, Some(Vec3::new(-1.5, 0.02, 2.25)));
        assert_eq!(set.neck, None);
        assert_eq!(set.hips, None);
    }

    #[test]
    fn bone_aim_point_picks_the_requested_anatomy() {
        let bones = BoneSet {
            head: Some(Vec3::new(0.0, 1.85, 0.0)),
            neck: Some(Vec3::new(0.0, 1.60, 0.0)),
            chest: Some(Vec3::new(0.0, 1.20, 0.0)),
            hips: Some(Vec3::new(0.0, 0.98, 0.0)),
            lowest: Some(Vec3::new(0.0, 0.02, 0.0)),
        };
        assert_eq!(bone_aim_point(&bones, AimArea::Head).unwrap().y, 1.85);
        assert_eq!(bone_aim_point(&bones, AimArea::Neck).unwrap().y, 1.60);
        assert_eq!(bone_aim_point(&bones, AimArea::Chest).unwrap().y, 1.20);
        assert_eq!(bone_aim_point(&bones, AimArea::Legs).unwrap().y, 0.98);
    }

    #[test]
    fn bone_aim_point_falls_back_and_rejects_non_finite() {
        // No head published: Head area falls back to the neck.
        let neck_only = BoneSet {
            neck: Some(Vec3::new(1.0, 1.60, 2.0)),
            ..BoneSet::default()
        };
        assert!(neck_only.any());
        assert_eq!(
            bone_aim_point(&neck_only, AimArea::Head),
            Some(Vec3::new(1.0, 1.60, 2.0))
        );
        // Nothing published at all -> None so the caller uses the bounds path.
        assert_eq!(bone_aim_point(&BoneSet::default(), AimArea::Chest), None);
        // A non-finite bone must not be used as an aim point.
        let bad = BoneSet {
            head: Some(Vec3::new(f32::NAN, 1.85, 0.0)),
            ..BoneSet::default()
        };
        assert_eq!(bone_aim_point(&bad, AimArea::Head), None);
    }

    #[test]
    fn rescan_policy_polls_cheaply_but_never_escalates_to_a_scan() {
        // A lobby (static_fields == 0) must poll the cached class regularly so
        // it notices the match starting...
        assert!(want_reread(true, REREAD_INTERVAL));
        // ...but not every frame, and never while there is nothing to refresh.
        assert!(!want_reread(true, REREAD_INTERVAL - 1));
        assert!(!want_reread(false, u64::MAX));
        // Regression: the lobby used to escalate to a full arena scan, which
        // took 9-27 s and stalled the draw loop for seconds. A successful
        // re-read must never trigger it, however long the loop has run.
        assert!(!want_full_scan(false, u64::MAX));
        // Only a genuinely unusable cached address escalates, and only once
        // the (separate, much longer) throttle has elapsed.
        assert!(!want_full_scan(true, FULL_SCAN_INTERVAL - 1));
        assert!(want_full_scan(true, FULL_SCAN_INTERVAL));
        // The scan throttle is far longer than the poll interval, so a burst of
        // failed re-reads cannot turn into a burst of scans.
        assert_eq!(FULL_SCAN_INTERVAL, 300);
        assert_eq!(REREAD_INTERVAL, 30);
    }

    #[test]
    fn enemy_vis_line_parses_and_unknown_stays_none() {
        // `vis` is what gates the aimbot on line of sight; a player with no vis
        // line must read as "unknown" (not "occluded"), otherwise a stale file
        // would silently disable the aimbot for everyone.
        let text = "vis 7fee83fcc540 1\nvis 7fee6d3c4540 0\nbounds 7fee83fcc540 0.10 2.40\n";
        let vis = parse_player_visibility(text);
        assert_eq!(vis.get(&0x7fee83fcc540), Some(&true));
        assert_eq!(vis.get(&0x7fee6d3c4540), Some(&false));
        assert_eq!(vis.get(&0xdeadbeef), None);
        assert_eq!(
            wallbang::Visibility::from_flag(vis.get(&0xdeadbeef).copied()),
            wallbang::Visibility::Unknown
        );
    }

    #[test]
    fn bone_aim_point_never_uses_fabricated_zero_xz() {
        // Regression: an earlier fallback invented x/z = 0 for players whose
        // skeleton names did not match, which aimed at the world origin.
        let bones = BoneSet {
            head: Some(Vec3::new(-12.5, 1.9, 7.25)),
            ..BoneSet::default()
        };
        let p = bone_aim_point(&bones, AimArea::Head).unwrap();
        assert_eq!(p, Vec3::new(-12.5, 1.9, 7.25));
        assert!(p.x != 0.0 && p.z != 0.0);
    }

    #[test]
    fn pace_delay_yields_only_the_unused_part_of_the_period() {
        let period = Duration::from_millis(4);
        // Work finished early: sleep the remainder.
        assert_eq!(
            pace_delay(Duration::from_millis(1), period),
            Some(Duration::from_millis(3))
        );
        // Work used the whole period: no sleep (never a negative delay).
        assert_eq!(pace_delay(Duration::from_millis(4), period), None);
        // Work overran the period: run the next frame immediately.
        assert_eq!(pace_delay(Duration::from_millis(9), period), None);
        // A zero remainder must not become a zero-length sleep.
        assert_eq!(
            pace_delay(Duration::from_millis(3), Duration::from_millis(3)),
            None
        );
    }

    #[test]
    fn camera_sample_freshness_gates_aim_corrections() {
        use std::time::{Duration, SystemTime};
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let t1 = t0 + Duration::from_millis(21);
        // No published pose (stale file or memory fallback): every frame is
        // fresh because the pose is re-read from live memory each time.
        assert!(camera_sample_is_fresh(Some(t0), None));
        assert!(camera_sample_is_fresh(None, None));
        // First observation always counts.
        assert!(camera_sample_is_fresh(None, Some(t0)));
        // A new mtime means a new camera frame: apply one correction.
        assert!(camera_sample_is_fresh(Some(t0), Some(t1)));
        // Same mtime means the pose has NOT changed: the loop may iterate
        // (220 Hz) several times per published camera frame (46 Hz), and
        // repeating a relative correction against the same stale yaw is what
        // made the aim overshoot the head.
        assert!(!camera_sample_is_fresh(Some(t0), Some(t0)));
    }

    #[test]
    fn loop_period_is_faster_than_the_old_fixed_sleep() {
        // Regression: the loop used to sleep a fixed 16 ms, capping aim
        // corrections at ~54 Hz regardless of how cheap the work was.
        const {
            assert!(LOOP_PERIOD_MS <= 4);
            assert!(CONTROL_TTL_MS >= LOOP_PERIOD_MS * 10);
        };
    }
}
