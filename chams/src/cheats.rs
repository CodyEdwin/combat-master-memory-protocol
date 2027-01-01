//! Live cheat toggles read from /tmp control files (written by cmaim-settings).

use std::fs;

pub const PATH_CANTED_ADS: &str = "/tmp/cmaim_canted_ads";
pub const PATH_CHAMS_WIREFRAME: &str = "/tmp/cmaim_chams_wireframe";
pub const PATH_XP_MULT_ENABLED: &str = "/tmp/cmaim_xp_mult_enabled";
pub const PATH_XP_MULT: &str = "/tmp/cmaim_xp_mult";
pub const PATH_BOT_DIFFICULTY: &str = "/tmp/cmaim_bot_difficulty";

/// Read the bot difficulty the in-game XP page wrote, clamped to `1..=5`.
/// Returns `None` when the file is absent (the lobby control file then wins),
/// so the menu is the only override.
pub fn read_bot_difficulty() -> Option<u8> {
    let d = fs::read_to_string(PATH_BOT_DIFFICULTY)
        .ok()?
        .trim()
        .parse::<u8>()
        .ok()?;
    Some(d.clamp(
        crate::lobby::MIN_BOTS_DIFFICULTY,
        crate::lobby::MAX_BOTS_DIFFICULTY,
    ))
}

/// Reads a float control file, falling back when missing/garbage.
fn read_f32_file(path: &str, default: f32) -> f32 {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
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

#[derive(Clone, Copy, Default)]
pub struct Toggles {
    pub canted_ads: bool,
    pub chams_wireframe: bool,
    /// Host-lobby XP/score multiplier, edited from the in-game XP page.
    pub xp_mult_enabled: bool,
    pub xp_mult: f32,
}

impl Toggles {
    pub fn load() -> Self {
        Self {
            canted_ads: read_toggle(PATH_CANTED_ADS),
            chams_wireframe: read_toggle(PATH_CHAMS_WIREFRAME),
            xp_mult_enabled: read_toggle(PATH_XP_MULT_ENABLED),
            xp_mult: read_f32_file(PATH_XP_MULT, 1.0)
                .clamp(0.1, crate::lobby::MAX_SCORE_MULTIPLIER),
        }
    }
}
