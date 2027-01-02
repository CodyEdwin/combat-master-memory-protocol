//! Low-gravity / super-jump host modifiers (CoD "XP lobby" style).
//!
//! Unlike the rest of the host rule set, gravity is **not** a
//! `GameModeSystemCreationData` field: its fields stop at `ForcedLethalWeapon`
//! (+0x4c). The only per-player gravity knob the live game exposes is
//! `PlayerMovement._gravityForce` (f32 @0xc8), reachable from each
//! `PlayerRoot._playerMovement` (+0xb0). See docs/FINDINGS.md.
//!
//! So this module is the *pure* half of a per-player modifier: it parses the
//! modifier from a control file, clamps it, and turns it into the value to
//! write from the game's own current value. The live half (walking
//! `AllPlayers`, reading and writing `_gravityForce`) lives in `chams.rs`.
//!
//! ## Why a factor, not an absolute value
//!
//! The game's default `_gravityForce` was never read live (the process was not
//! running when this was written), so writing an absolute number would be a
//! guess about the engine's units. Instead a **factor** is applied to whatever
//! the game currently has, so `gravity=0.35` means "35% of the game's own
//! gravity" regardless of the units or of a mode-specific default.
//!
//! ## Super jump
//!
//! `PlayerMovement` has **no** jump power/velocity field: jump input is boolean
//! (`_isJumpInput` @0xb0, `_isMoveUpInput` @0xb1). The only jump-power values in
//! memory are `OperatorInfo.JumpPower` (+0x34) and `ActorJumpPad._jumpPower`
//! (+0x38), neither of which is reachable from `PlayerRoot` without a
//! live-verified chain. So the factor here covers gravity only and
//! [`GravityRules::jump_factor`] is carried but reported as unavailable — the
//! applier must not write a jump field it has not located.

/// Opt-in control file: the gravity modifier is applied only while this file
/// exists (mirrors the other `/tmp/cmaim_*` opt-in control files).
pub const CONTROL_PATH: &str = "/tmp/cmaim_gravity";

/// Gravity factor bounds. `1.0` leaves the game's own value untouched; very
/// small values make players float, large ones make them slam down.
pub const MIN_GRAVITY_FACTOR: f32 = 0.05;
pub const MAX_GRAVITY_FACTOR: f32 = 5.0;

/// Super-jump factor bounds (see the module docs: carried, but the applier
/// cannot write it until a jump-power field is reachable from `PlayerRoot`).
pub const MIN_JUMP_FACTOR: f32 = 0.5;
pub const MAX_JUMP_FACTOR: f32 = 5.0;

/// Host-chosen gravity/jump modifiers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GravityRules {
    /// Multiplier applied to the game's own `PlayerMovement._gravityForce`.
    pub gravity_factor: f32,
    /// Multiplier applied to jump power. Parsed and clamped, but see the module
    /// docs: no reachable jump field exists yet, so the applier never writes it.
    pub jump_factor: f32,
}

impl Default for GravityRules {
    /// `1.0` for both: a no-op, so an empty control file cannot change the game.
    fn default() -> Self {
        Self {
            gravity_factor: 1.0,
            jump_factor: 1.0,
        }
    }
}

fn parse_f32(v: &str) -> Option<f32> {
    v.trim().parse::<f32>().ok().filter(|x| x.is_finite())
}

impl GravityRules {
    /// Parse the control file. Every line is `key=value`, `#` starts a comment;
    /// unknown keys and unparsable values are ignored so a typo falls back to
    /// the default no-op instead of changing gravity silently. The result is
    /// always clamped.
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
                "gravity" | "gravity_factor" | "low_gravity" => {
                    if let Some(v) = parse_f32(value) {
                        rules.gravity_factor = v;
                    }
                }
                "jump" | "jump_factor" | "super_jump" => {
                    if let Some(v) = parse_f32(value) {
                        rules.jump_factor = v;
                    }
                }
                _ => {}
            }
        }
        rules.clamped()
    }

    /// Clamp both factors into a range that keeps the game playable.
    pub fn clamped(self) -> Self {
        let clamp = |v: f32, lo: f32, hi: f32, fallback: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                fallback
            }
        };
        Self {
            gravity_factor: clamp(
                self.gravity_factor,
                MIN_GRAVITY_FACTOR,
                MAX_GRAVITY_FACTOR,
                1.0,
            ),
            jump_factor: clamp(self.jump_factor, MIN_JUMP_FACTOR, MAX_JUMP_FACTOR, 1.0),
        }
    }

    /// A blank control file (or one with no gravity key) must leave the game
    /// alone: factor `1.0` is a no-op.
    pub fn is_noop(&self) -> bool {
        let r = self.clamped();
        (r.gravity_factor - 1.0).abs() < 1e-6 && (r.jump_factor - 1.0).abs() < 1e-6
    }

    /// The `_gravityForce` value to write given the game's own current value.
    /// `None` means "leave it alone": factor 1.0, or a current value that is
    /// not a plausible positive f32 (a zero/NaN read must never be written
    /// back, or the player would fall forever or freeze).
    pub fn scaled_gravity(&self, current: f32) -> Option<f32> {
        if !current.is_finite() || current <= 0.0 {
            return None;
        }
        let factor = self.clamped().gravity_factor;
        if (factor - 1.0).abs() < 1e-6 {
            return None;
        }
        Some(current * factor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_a_noop() {
        let r = GravityRules::default();
        assert!(r.is_noop());
        // A factor of 1.0 must not produce a write.
        assert_eq!(r.scaled_gravity(9.81), None);
        // An empty file parses to the same no-op.
        assert!(GravityRules::parse("").is_noop());
    }

    #[test]
    fn parses_the_documented_keys_and_aliases() {
        let r = GravityRules::parse("gravity=0.35\n");
        assert!((r.gravity_factor - 0.35).abs() < 1e-6);
        for key in ["gravity", "gravity_factor", "low_gravity"] {
            let r = GravityRules::parse(&format!("{key}=0.5"));
            assert!((r.gravity_factor - 0.5).abs() < 1e-6, "key {key}");
        }
        for key in ["jump", "jump_factor", "super_jump"] {
            let r = GravityRules::parse(&format!("{key}=2.0"));
            assert!((r.jump_factor - 2.0).abs() < 1e-6, "key {key}");
        }
        // Comments and whitespace are tolerated.
        let r = GravityRules::parse("# low g\ngravity = 0.2 # floaty\n");
        assert!((r.gravity_factor - 0.2).abs() < 1e-6);
    }

    #[test]
    fn unknown_keys_and_bad_values_fall_back_to_the_noop() {
        let r = GravityRules::parse("gravity=abc\nnot_a_key=5\njump=\n");
        assert!(r.is_noop());
        // NaN/inf are rejected by parse_f32, so the default survives.
        for bad in ["nan", "inf", "-inf"] {
            assert!(GravityRules::parse(&format!("gravity={bad}")).is_noop());
        }
    }

    #[test]
    fn clamps_both_factors() {
        let r = GravityRules::parse("gravity=0.0001\njump=999\n").clamped();
        assert!((r.gravity_factor - MIN_GRAVITY_FACTOR).abs() < 1e-6);
        assert!((r.jump_factor - MAX_JUMP_FACTOR).abs() < 1e-6);
        let r = GravityRules::parse("gravity=-3\njump=0.01\n").clamped();
        assert!((r.gravity_factor - MIN_GRAVITY_FACTOR).abs() < 1e-6);
        assert!((r.jump_factor - MIN_JUMP_FACTOR).abs() < 1e-6);
    }

    #[test]
    fn scales_the_games_own_value_and_refuses_implausible_ones() {
        let r = GravityRules::parse("gravity=0.35");
        let scaled = r.scaled_gravity(9.81).expect("a write");
        assert!((scaled - 9.81 * 0.35).abs() < 1e-4);
        // A zero/negative/NaN current value must never be written back.
        assert_eq!(r.scaled_gravity(0.0), None);
        assert_eq!(r.scaled_gravity(-9.81), None);
        assert_eq!(r.scaled_gravity(f32::NAN), None);
        assert_eq!(r.scaled_gravity(f32::INFINITY), None);
        // Scaling is relative, so it works whatever units the game uses.
        assert!((r.scaled_gravity(1.0).unwrap() - 0.35).abs() < 1e-6);
    }
}
