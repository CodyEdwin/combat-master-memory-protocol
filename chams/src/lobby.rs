//! Host-lobby rule set (custom host-only lobby, CoD "XP lobby" style).
//!
//! The host's match configuration is `CombatMaster.Battle.ProtocolTokens.
//! GameModeSystemCreationData` (see docs/FINDINGS.md and
//! research/live_creationdata.txt). This module is the *pure* half of the
//! applier: it parses the host's rules from a control file, clamps them, and
//! turns them into a list of byte writes against the live object. The live
//! half (reading the object, writing the bytes) lives in `chams.rs` so this
//! logic can be unit tested without IL2CPP or a running game.
//!
//! ## Bots stay in the match
//!
//! A host-only lobby must still be a *playable* bot match: bots keep their
//! normal AI and keep shooting and killing the host. So:
//! - `bots_enabled` defaults to **on** (`DisableBot = false`), and only an
//!   explicit `bots=off` in the control file disables them.
//! - `max_players` never clamps below [`MIN_MAX_PLAYERS`]: the host needs at
//!   least one bot slot, so "host-only" is never implemented by squeezing the
//!   player cap down to 1.
//! - `MatchInfo.AiBrainType` and `PlayerAI` are never touched here; nothing in
//!   this module can make bots passive.
//!
//! `MatchDuration` is a 4-byte value type in the live object (observed value
//! `1` in a live lobby), not a second count, so it is carried as the raw enum
//! index and clamped.

/// Opt-in control file: the host-lobby rules are only applied while this
/// file exists, mirroring the other `/tmp/cmaim_*` opt-in control files.
pub const CONTROL_PATH: &str = "/tmp/cmaim_host_lobby";

// Offsets into `GameModeSystemCreationData` (live, build-specific —
// Unity 6000.3.29f1; verified against research/live_creationdata.txt).
pub const OFF_MAX_PLAYERS: usize = 0x24;
pub const OFF_MATCH_DURATION: usize = 0x28;
pub const OFF_DISABLE_BOT: usize = 0x2c;
pub const OFF_DISABLE_PLAYER_MARKER: usize = 0x2d;
pub const OFF_DISABLE_ZIP_LINES: usize = 0x2e;
pub const OFF_ENABLE_PARAMOTORS: usize = 0x2f;
pub const OFF_BOTS_DIFFICULTY: usize = 0x38;
pub const OFF_SCORE_MULTIPLIER: usize = 0x3c;
pub const OFF_IS_FREE_RUN_MODE: usize = 0x40;
pub const OFF_FORCED_PRIMARY_WEAPON: usize = 0x44;
pub const OFF_FORCED_SECONDARY_WEAPON: usize = 0x48;
pub const OFF_FORCED_LETHAL_WEAPON: usize = 0x4c;

/// Number of bytes that must be readable from the creation-data object for a
/// snapshot to be well formed (last field is 4 bytes at 0x4c).
pub const SNAPSHOT_LEN: usize = 0x50;

/// Host + at least one bot slot. A host-only lobby must never be built by
/// clamping the player cap to 1 and locking the bots out of their own match.
pub const MIN_MAX_PLAYERS: u8 = 2;
/// Upper clamp for the byte `MaxPlayers` field.
pub const MAX_MAX_PLAYERS: u8 = 16;
/// `BotsDifficulty` is a byte; live lobbies read `2`. The game's own difficulty
/// selector offers 1..=5, so the host rule accepts the full range.
pub const MIN_BOTS_DIFFICULTY: u8 = 1;
pub const MAX_BOTS_DIFFICULTY: u8 = 5;
/// `MatchDuration` is a 4-byte enum index (live value `1`).
pub const MAX_MATCH_DURATION: i32 = 7;
/// Score multiplier bounds. Live default is `1.0`.
pub const MIN_SCORE_MULTIPLIER: f32 = 0.1;
pub const MAX_SCORE_MULTIPLIER: f32 = 100.0;
/// Forced-weapon ids: `-1` means "not forced" (live default).
pub const MAX_FORCED_WEAPON: i32 = 1_000_000;

/// Host-chosen match rules.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LobbyRules {
    pub max_players: u8,
    /// Raw `MatchDuration` enum index (not a count).
    pub match_duration: i32,
    /// `true` keeps bots in the match (`DisableBot = false`).
    pub bots_enabled: bool,
    pub bots_difficulty: u8,
    pub score_multiplier: f32,
    pub free_run: bool,
    pub disable_player_marker: bool,
    pub disable_zip_lines: bool,
    pub enable_paramotors: bool,
    pub forced_primary_weapon: i32,
    pub forced_secondary_weapon: i32,
    pub forced_lethal_weapon: i32,
}

impl Default for LobbyRules {
    /// The live observed lobby (a normal private bot match): 10 players, bots
    /// on at difficulty 2, no score multiplier, no forced weapons.
    fn default() -> Self {
        Self {
            max_players: 10,
            match_duration: 1,
            bots_enabled: true,
            bots_difficulty: 2,
            score_multiplier: 1.0,
            free_run: false,
            disable_player_marker: true,
            disable_zip_lines: false,
            enable_paramotors: false,
            forced_primary_weapon: -1,
            forced_secondary_weapon: -1,
            forced_lethal_weapon: -1,
        }
    }
}

/// One value written into the live creation-data object.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WriteValue {
    Bool(bool),
    U8(u8),
    I32(i32),
    F32(f32),
}

impl WriteValue {
    /// Little-endian bytes as they appear in memory.
    pub fn to_bytes(self) -> Vec<u8> {
        match self {
            WriteValue::Bool(b) => vec![u8::from(b)],
            WriteValue::U8(v) => vec![v],
            WriteValue::I32(v) => v.to_le_bytes().to_vec(),
            WriteValue::F32(v) => v.to_le_bytes().to_vec(),
        }
    }
}

/// A single field change: where to write, what to write, and what it is
/// called (for the log line the applier emits).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldWrite {
    pub field: &'static str,
    pub offset: usize,
    pub value: WriteValue,
}

impl FieldWrite {
    /// Human-readable one-liner for the helper log.
    pub fn describe(&self) -> String {
        let hex = self
            .value
            .to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ");
        format!("{}@{:#04x} <- [{}]", self.field, self.offset, hex)
    }
}

/// Raw field values read from the live `GameModeSystemCreationData` instance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LobbySnapshot {
    pub max_players: u8,
    pub match_duration: i32,
    pub disable_bot: bool,
    pub disable_player_marker: bool,
    pub disable_zip_lines: bool,
    pub enable_paramotors: bool,
    pub bots_difficulty: u8,
    pub score_multiplier: f32,
    pub free_run: bool,
    pub forced_primary_weapon: i32,
    pub forced_secondary_weapon: i32,
    pub forced_lethal_weapon: i32,
}

fn u32_at(raw: &[u8], off: usize) -> Option<u32> {
    let b = raw.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl LobbySnapshot {
    /// Decode a snapshot from the raw object bytes (at least [`SNAPSHOT_LEN`]).
    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        if raw.len() < SNAPSHOT_LEN {
            return None;
        }
        Some(Self {
            max_players: raw[OFF_MAX_PLAYERS],
            match_duration: u32_at(raw, OFF_MATCH_DURATION)? as i32,
            disable_bot: raw[OFF_DISABLE_BOT] != 0,
            disable_player_marker: raw[OFF_DISABLE_PLAYER_MARKER] != 0,
            disable_zip_lines: raw[OFF_DISABLE_ZIP_LINES] != 0,
            enable_paramotors: raw[OFF_ENABLE_PARAMOTORS] != 0,
            bots_difficulty: raw[OFF_BOTS_DIFFICULTY],
            score_multiplier: f32::from_le_bytes(
                raw[OFF_SCORE_MULTIPLIER..OFF_SCORE_MULTIPLIER + 4]
                    .try_into()
                    .ok()?,
            ),
            free_run: raw[OFF_IS_FREE_RUN_MODE] != 0,
            forced_primary_weapon: u32_at(raw, OFF_FORCED_PRIMARY_WEAPON)? as i32,
            forced_secondary_weapon: u32_at(raw, OFF_FORCED_SECONDARY_WEAPON)? as i32,
            forced_lethal_weapon: u32_at(raw, OFF_FORCED_LETHAL_WEAPON)? as i32,
        })
    }

    /// True when these decoded fields look like a real creation-data object
    /// rather than a false-positive match from an arena scan: the byte fields
    /// are in range, the multiplier is finite and non-negative, `MaxPlayers`
    /// could hold a host plus bots, and the forced-weapon ids are the `-1`
    /// "not forced" sentinel or a plausible id. A random 0x50 bytes of heap
    /// fails this.
    pub fn is_plausible(&self) -> bool {
        (MIN_MAX_PLAYERS..=MAX_MAX_PLAYERS).contains(&self.max_players)
            && (MIN_BOTS_DIFFICULTY..=MAX_BOTS_DIFFICULTY).contains(&self.bots_difficulty)
            && (0..=MAX_MATCH_DURATION).contains(&self.match_duration)
            && self.score_multiplier.is_finite()
            && self.score_multiplier >= 0.0
            && self.score_multiplier <= MAX_SCORE_MULTIPLIER
            && (-1..=MAX_FORCED_WEAPON).contains(&self.forced_primary_weapon)
            && (-1..=MAX_FORCED_WEAPON).contains(&self.forced_secondary_weapon)
            && (-1..=MAX_FORCED_WEAPON).contains(&self.forced_lethal_weapon)
    }

    /// Encode a snapshot back into raw object bytes — the inverse of
    /// [`LobbySnapshot::from_bytes`], used by the unit tests.
    #[cfg(test)]
    pub fn to_bytes(self) -> Vec<u8> {
        let mut raw = vec![0u8; SNAPSHOT_LEN];
        raw[OFF_MAX_PLAYERS] = self.max_players;
        raw[OFF_MATCH_DURATION..OFF_MATCH_DURATION + 4]
            .copy_from_slice(&(self.match_duration as u32).to_le_bytes());
        raw[OFF_DISABLE_BOT] = u8::from(self.disable_bot);
        raw[OFF_DISABLE_PLAYER_MARKER] = u8::from(self.disable_player_marker);
        raw[OFF_DISABLE_ZIP_LINES] = u8::from(self.disable_zip_lines);
        raw[OFF_ENABLE_PARAMOTORS] = u8::from(self.enable_paramotors);
        raw[OFF_BOTS_DIFFICULTY] = self.bots_difficulty;
        raw[OFF_SCORE_MULTIPLIER..OFF_SCORE_MULTIPLIER + 4]
            .copy_from_slice(&self.score_multiplier.to_le_bytes());
        raw[OFF_IS_FREE_RUN_MODE] = u8::from(self.free_run);
        raw[OFF_FORCED_PRIMARY_WEAPON..OFF_FORCED_PRIMARY_WEAPON + 4]
            .copy_from_slice(&(self.forced_primary_weapon as u32).to_le_bytes());
        raw[OFF_FORCED_SECONDARY_WEAPON..OFF_FORCED_SECONDARY_WEAPON + 4]
            .copy_from_slice(&(self.forced_secondary_weapon as u32).to_le_bytes());
        raw[OFF_FORCED_LETHAL_WEAPON..OFF_FORCED_LETHAL_WEAPON + 4]
            .copy_from_slice(&(self.forced_lethal_weapon as u32).to_le_bytes());
        raw
    }
}

/// Parse a toggle-ish value (`1`, `on`, `true`, `yes` vs `0`, `off`, ...).
fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" | "y" => Some(true),
        "0" | "off" | "false" | "no" | "n" => Some(false),
        _ => None,
    }
}

fn parse_i32(v: &str) -> Option<i32> {
    v.trim().parse::<i32>().ok()
}

fn parse_f32(v: &str) -> Option<f32> {
    v.trim().parse::<f32>().ok().filter(|x| x.is_finite())
}

impl LobbyRules {
    /// Parse a control file. Every line is `key=value`; `#` starts a comment.
    /// Unknown keys and unparsable values are ignored so a typo falls back to
    /// the default (bots on, no multiplier) instead of silently changing the
    /// rules. The result is always clamped.
    pub fn parse(text: &str) -> Self {
        let mut rules = Self::default();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("");
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match key.as_str() {
                "max_players" | "players" => {
                    if let Some(v) = parse_i32(value) {
                        rules.max_players = v.clamp(0, u8::MAX as i32) as u8;
                    }
                }
                "match_duration" | "duration" => {
                    if let Some(v) = parse_i32(value) {
                        rules.match_duration = v;
                    }
                }
                "bots" | "bots_enabled" | "enable_bots" => {
                    if let Some(v) = parse_bool(value) {
                        rules.bots_enabled = v;
                    }
                }
                "bots_difficulty" | "bot_difficulty" | "difficulty" => {
                    if let Some(v) = parse_i32(value) {
                        rules.bots_difficulty = v.clamp(0, u8::MAX as i32) as u8;
                    }
                }
                "score_multiplier" | "xp_multiplier" | "multiplier" => {
                    if let Some(v) = parse_f32(value) {
                        rules.score_multiplier = v;
                    }
                }
                "free_run" | "is_free_run_mode" => {
                    if let Some(v) = parse_bool(value) {
                        rules.free_run = v;
                    }
                }
                "disable_player_marker" | "player_marker" => {
                    if let Some(v) = parse_bool(value) {
                        rules.disable_player_marker = v;
                    }
                }
                "disable_zip_lines" | "zip_lines" => {
                    if let Some(v) = parse_bool(value) {
                        rules.disable_zip_lines = v;
                    }
                }
                "enable_paramotors" | "paramotors" => {
                    if let Some(v) = parse_bool(value) {
                        rules.enable_paramotors = v;
                    }
                }
                "forced_primary_weapon" | "primary_weapon" => {
                    if let Some(v) = parse_i32(value) {
                        rules.forced_primary_weapon = v;
                    }
                }
                "forced_secondary_weapon" | "secondary_weapon" => {
                    if let Some(v) = parse_i32(value) {
                        rules.forced_secondary_weapon = v;
                    }
                }
                "forced_lethal_weapon" | "lethal_weapon" => {
                    if let Some(v) = parse_i32(value) {
                        rules.forced_lethal_weapon = v;
                    }
                }
                _ => {}
            }
        }
        rules.clamped()
    }

    /// Clamp every field into the range the live object accepts. Bots stay in
    /// the match: the player cap keeps a slot for them and only an explicit
    /// `bots=off` turns them off.
    pub fn clamped(self) -> Self {
        let weapon = |v: i32| {
            if v < 0 {
                -1
            } else {
                v.min(MAX_FORCED_WEAPON)
            }
        };
        let mult = if self.score_multiplier.is_finite() {
            self.score_multiplier
                .clamp(MIN_SCORE_MULTIPLIER, MAX_SCORE_MULTIPLIER)
        } else {
            1.0
        };
        Self {
            max_players: self.max_players.clamp(MIN_MAX_PLAYERS, MAX_MAX_PLAYERS),
            match_duration: self.match_duration.clamp(0, MAX_MATCH_DURATION),
            bots_enabled: self.bots_enabled,
            bots_difficulty: self
                .bots_difficulty
                .clamp(MIN_BOTS_DIFFICULTY, MAX_BOTS_DIFFICULTY),
            score_multiplier: mult,
            free_run: self.free_run,
            disable_player_marker: self.disable_player_marker,
            disable_zip_lines: self.disable_zip_lines,
            enable_paramotors: self.enable_paramotors,
            forced_primary_weapon: weapon(self.forced_primary_weapon),
            forced_secondary_weapon: weapon(self.forced_secondary_weapon),
            forced_lethal_weapon: weapon(self.forced_lethal_weapon),
        }
    }

    /// Whether these rules would let bots fight: bots present (`DisableBot =
    /// false`) and a room big enough for the host plus at least one bot.
    pub fn bots_can_fight(&self) -> bool {
        self.bots_enabled && self.max_players >= MIN_MAX_PLAYERS
    }

    /// The rules as a field-by-field comparison against the live snapshot:
    /// returns only the fields that actually need writing. An unchanged lobby
    /// yields an empty list (so the applier is a no-op on a lobby that already
    /// matches, and only logs real changes).
    pub fn writes(&self, live: &LobbySnapshot) -> Vec<FieldWrite> {
        let rules = self.clamped();
        let mut out = Vec::new();
        let mut push = |field: &'static str, offset: usize, value: WriteValue| {
            out.push(FieldWrite {
                field,
                offset,
                value,
            });
        };

        if live.max_players != rules.max_players {
            push(
                "MaxPlayers",
                OFF_MAX_PLAYERS,
                WriteValue::U8(rules.max_players),
            );
        }
        if live.match_duration != rules.match_duration {
            push(
                "MatchDuration",
                OFF_MATCH_DURATION,
                WriteValue::I32(rules.match_duration),
            );
        }
        let disable_bot = !rules.bots_enabled;
        if live.disable_bot != disable_bot {
            push("DisableBot", OFF_DISABLE_BOT, WriteValue::Bool(disable_bot));
        }
        if live.disable_player_marker != rules.disable_player_marker {
            push(
                "DisablePlayerMarker",
                OFF_DISABLE_PLAYER_MARKER,
                WriteValue::Bool(rules.disable_player_marker),
            );
        }
        if live.disable_zip_lines != rules.disable_zip_lines {
            push(
                "DisableZipLines",
                OFF_DISABLE_ZIP_LINES,
                WriteValue::Bool(rules.disable_zip_lines),
            );
        }
        if live.enable_paramotors != rules.enable_paramotors {
            push(
                "EnableParamotors",
                OFF_ENABLE_PARAMOTORS,
                WriteValue::Bool(rules.enable_paramotors),
            );
        }
        if live.bots_difficulty != rules.bots_difficulty {
            push(
                "BotsDifficulty",
                OFF_BOTS_DIFFICULTY,
                WriteValue::U8(rules.bots_difficulty),
            );
        }
        if (live.score_multiplier - rules.score_multiplier).abs() > 1e-6 {
            push(
                "ScoreMultiplier",
                OFF_SCORE_MULTIPLIER,
                WriteValue::F32(rules.score_multiplier),
            );
        }
        if live.free_run != rules.free_run {
            push(
                "IsFreeRunMode",
                OFF_IS_FREE_RUN_MODE,
                WriteValue::Bool(rules.free_run),
            );
        }
        if live.forced_primary_weapon != rules.forced_primary_weapon {
            push(
                "ForcedPrimaryWeapon",
                OFF_FORCED_PRIMARY_WEAPON,
                WriteValue::I32(rules.forced_primary_weapon),
            );
        }
        if live.forced_secondary_weapon != rules.forced_secondary_weapon {
            push(
                "ForcedSecondaryWeapon",
                OFF_FORCED_SECONDARY_WEAPON,
                WriteValue::I32(rules.forced_secondary_weapon),
            );
        }
        if live.forced_lethal_weapon != rules.forced_lethal_weapon {
            push(
                "ForcedLethalWeapon",
                OFF_FORCED_LETHAL_WEAPON,
                WriteValue::I32(rules.forced_lethal_weapon),
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exact values read from a live lobby (research/live_creationdata.txt).
    fn live_snapshot() -> LobbySnapshot {
        LobbySnapshot {
            max_players: 10,
            match_duration: 1,
            disable_bot: false,
            disable_player_marker: true,
            disable_zip_lines: false,
            enable_paramotors: false,
            bots_difficulty: 2,
            score_multiplier: 1.0,
            free_run: false,
            forced_primary_weapon: -1,
            forced_secondary_weapon: -1,
            forced_lethal_weapon: -1,
        }
    }

    #[test]
    fn plausibility_gate_rejects_random_heap_bytes() {
        // The live lobby snapshot is plausible.
        assert!(live_snapshot().is_plausible());
        // A random 0x50-byte object in the heap must not pass the gate, or the
        // applier could write match rules into unrelated memory.
        let mut rng = 0x1234_5678u32;
        let mut rejected = 0;
        for _ in 0..64 {
            let mut raw = vec![0u8; SNAPSHOT_LEN];
            for b in raw.iter_mut() {
                rng = rng.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                *b = (rng >> 16) as u8;
            }
            if LobbySnapshot::from_bytes(&raw)
                .map(|s| s.is_plausible())
                .unwrap_or(false)
            {
                rejected += 1;
            }
        }
        assert_eq!(
            rejected, 0,
            "random heap bytes passed the plausibility gate"
        );
    }

    #[test]
    fn plausibility_gate_rejects_out_of_range_fields() {
        let mut live = live_snapshot();
        live.max_players = 1; // below the host+bot floor
        assert!(!live.is_plausible());
        let mut live = live_snapshot();
        live.max_players = 200; // byte wraps past any real lobby
        assert!(!live.is_plausible());
        let mut live = live_snapshot();
        live.bots_difficulty = 250;
        assert!(!live.is_plausible());
        let mut live = live_snapshot();
        live.score_multiplier = f32::NAN;
        assert!(!live.is_plausible());
        let mut live = live_snapshot();
        live.forced_primary_weapon = -9999;
        assert!(!live.is_plausible());
    }

    #[test]
    fn defaults_are_the_live_lobby() {
        let rules = LobbyRules::parse("");
        let live = live_snapshot();
        assert_eq!(rules.max_players, live.max_players);
        assert_eq!(rules.match_duration, live.match_duration);
        assert_eq!(rules.bots_enabled, !live.disable_bot);
        assert_eq!(rules.bots_difficulty, live.bots_difficulty);
        assert_eq!(rules.score_multiplier, live.score_multiplier);
        assert_eq!(rules.forced_primary_weapon, -1);
        // And the default rule set is a no-op against that lobby.
        assert!(rules.writes(&live).is_empty());
    }

    #[test]
    fn snapshot_round_trips_through_raw_bytes() {
        let live = live_snapshot();
        let raw = live.to_bytes();
        assert_eq!(LobbySnapshot::from_bytes(&raw), Some(live));
        // A too-short buffer is rejected rather than read out of bounds.
        assert!(LobbySnapshot::from_bytes(&raw[..SNAPSHOT_LEN - 1]).is_none());
        // Field bytes land exactly on the documented offsets.
        assert_eq!(raw[OFF_MAX_PLAYERS], 10);
        assert_eq!(raw[OFF_BOTS_DIFFICULTY], 2);
        assert_eq!(
            &raw[OFF_SCORE_MULTIPLIER..OFF_SCORE_MULTIPLIER + 4],
            &1.0f32.to_le_bytes()
        );
    }

    #[test]
    fn parses_a_full_control_file() {
        let rules = LobbyRules::parse(
            r#"
            # CoD-style XP lobby
            max_players = 6
            duration = 3
            bots = on
            bots_difficulty = 1
            score_multiplier = 2.5
            free_run = true
            disable_player_marker = no
            disable_zip_lines = yes
            enable_paramotors = true
            forced_primary_weapon = 42
            forced_secondary_weapon = 7
            forced_lethal_weapon = 3
            "#,
        );
        assert_eq!(rules.max_players, 6);
        assert_eq!(rules.match_duration, 3);
        assert!(rules.bots_enabled);
        assert_eq!(rules.bots_difficulty, 1);
        assert_eq!(rules.score_multiplier, 2.5);
        assert!(rules.free_run);
        assert!(!rules.disable_player_marker);
        assert!(rules.disable_zip_lines);
        assert!(rules.enable_paramotors);
        assert_eq!(rules.forced_primary_weapon, 42);
        assert_eq!(rules.forced_secondary_weapon, 7);
        assert_eq!(rules.forced_lethal_weapon, 3);
    }

    #[test]
    fn unknown_keys_and_bad_values_keep_the_default() {
        let rules = LobbyRules::parse(
            "nonsense = 1\nmax_players = abc\nscore_multiplier = fast\nbots = maybe\nduration = 2\n",
        );
        assert_eq!(rules.max_players, LobbyRules::default().max_players);
        assert_eq!(
            rules.score_multiplier,
            LobbyRules::default().score_multiplier
        );
        // Default keeps bots on: a typo must never silently disable them.
        assert!(rules.bots_enabled);
        assert_eq!(rules.match_duration, 2);
    }

    #[test]
    fn clamping_keeps_a_bot_slot_and_bounds_every_field() {
        let rules = LobbyRules::parse(
            "max_players = 1\nduration = 99\nbots_difficulty = 250\nscore_multiplier = -4\n\
             forced_primary_weapon = -9\nforced_secondary_weapon = 9999999\n",
        );
        assert_eq!(
            rules.max_players, MIN_MAX_PLAYERS,
            "host-only must not lock bots out"
        );
        assert_eq!(rules.match_duration, MAX_MATCH_DURATION);
        assert_eq!(rules.bots_difficulty, MAX_BOTS_DIFFICULTY);
        assert_eq!(rules.score_multiplier, MIN_SCORE_MULTIPLIER);
        assert_eq!(rules.forced_primary_weapon, -1);
        assert_eq!(rules.forced_secondary_weapon, MAX_FORCED_WEAPON);
        // Too many players is capped rather than truncated into a byte wrap.
        assert_eq!(
            LobbyRules::parse("max_players = 100000").max_players,
            MAX_MAX_PLAYERS
        );
        assert_eq!(
            LobbyRules::parse("score_multiplier = 1e9").score_multiplier,
            MAX_SCORE_MULTIPLIER
        );
        // A non-finite multiplier falls back to 1.0 instead of poisoning the lobby.
        assert_eq!(
            LobbyRules::parse("score_multiplier = inf").score_multiplier,
            1.0
        );
    }

    #[test]
    fn bots_are_on_by_default_and_lethal() {
        let rules = LobbyRules::parse("");
        assert!(rules.bots_enabled);
        assert!(rules.bots_can_fight());
        // Only an explicit opt-out turns bots off ...
        let off = LobbyRules::parse("bots = off");
        assert!(!off.bots_enabled);
        assert!(!off.bots_can_fight());
        // ... and even then the player cap keeps a slot above the host-only
        // floor, so the "host-only" rule never means "empty room".
        assert!(off.max_players >= MIN_MAX_PLAYERS);
    }

    #[test]
    fn writes_are_minimal_and_target_the_documented_fields() {
        let live = live_snapshot();
        let rules = LobbyRules::parse("score_multiplier = 3\nbots_difficulty = 0\nmax_players = 4");
        let writes = rules.writes(&live);
        assert_eq!(writes.len(), 3);
        assert_eq!(
            writes[0],
            FieldWrite {
                field: "MaxPlayers",
                offset: OFF_MAX_PLAYERS,
                value: WriteValue::U8(4),
            }
        );
        assert_eq!(
            writes[1],
            FieldWrite {
                field: "BotsDifficulty",
                offset: OFF_BOTS_DIFFICULTY,
                value: WriteValue::U8(MIN_BOTS_DIFFICULTY),
            }
        );
        assert_eq!(
            writes[2],
            FieldWrite {
                field: "ScoreMultiplier",
                offset: OFF_SCORE_MULTIPLIER,
                value: WriteValue::F32(3.0),
            }
        );
        assert_eq!(writes[2].value.to_bytes(), 3.0f32.to_le_bytes());
        // Bots were already on in the live lobby, so nothing rewrites DisableBot.
        assert!(!writes.iter().any(|w| w.field == "DisableBot"));
    }

    #[test]
    fn enabling_bots_writes_disable_bot_false() {
        // A live lobby where bots happen to be off: the default rule set turns
        // them back on (host-only restricts humans, not the bot population).
        let mut live = live_snapshot();
        live.disable_bot = true;
        let writes = LobbyRules::default().writes(&live);
        assert_eq!(
            writes,
            vec![FieldWrite {
                field: "DisableBot",
                offset: OFF_DISABLE_BOT,
                value: WriteValue::Bool(false),
            }]
        );
        // And `bots=off` is the only way to write DisableBot = true.
        let off = LobbyRules::parse("bots = off").writes(&live_snapshot());
        assert_eq!(
            off,
            vec![FieldWrite {
                field: "DisableBot",
                offset: OFF_DISABLE_BOT,
                value: WriteValue::Bool(true),
            }]
        );
    }

    #[test]
    fn describe_shows_field_offset_and_bytes() {
        let w = FieldWrite {
            field: "ScoreMultiplier",
            offset: OFF_SCORE_MULTIPLIER,
            value: WriteValue::F32(2.0),
        };
        assert_eq!(w.describe(), "ScoreMultiplier@0x3c <- [00 00 00 40]");
    }
}
