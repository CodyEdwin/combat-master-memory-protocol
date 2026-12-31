//! Live cheat toggles read from /tmp control files (written by cmaim-settings).

use std::fs;

pub const PATH_CANTED_ADS: &str = "/tmp/cmaim_canted_ads";
pub const PATH_CHAMS_WIREFRAME: &str = "/tmp/cmaim_chams_wireframe";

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
}

impl Toggles {
    pub fn load() -> Self {
        Self {
            canted_ads: read_toggle(PATH_CANTED_ADS),
            chams_wireframe: read_toggle(PATH_CHAMS_WIREFRAME),
        }
    }
}
