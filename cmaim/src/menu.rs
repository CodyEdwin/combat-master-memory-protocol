//! In-game mod menu model and overlay renderer.
//!
//! Opens with ADS + right-stick click (R3) or the F8 keyboard fallback.
//! Navigation: D-pad/arrows, A/Enter select, B/Esc back, left/right adjust.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use cmoverlay::font::text_width;
use cmoverlay::{Overlay, Surface};

pub const PATH_AIM_PRESET: &str = "/tmp/cmaim_aim_preset";
pub const PATH_FOV: &str = "/tmp/cmaim_fov";
pub const PATH_SMOOTH: &str = "/tmp/cmaim_smooth";
pub const PATH_SENS: &str = "/tmp/cmaim_sens";
pub const PATH_ADS_MIN: &str = "/tmp/cmaim_ads_min";
pub const PATH_SILENT: &str = "/tmp/cmaim_silent";
pub const PATH_CANTED_ADS: &str = "/tmp/cmaim_canted_ads";
pub const PATH_VISIBLE_COLOR: &str = "/tmp/cmchams_visible_color";
pub const PATH_OCCLUDED_COLOR: &str = "/tmp/cmchams_occluded_color";
pub const PATH_AIM_OFF: &str = "/tmp/cmaim_aim_off";
pub const PATH_AIM_DEBUG: &str = "/tmp/cmaim_aim_debug";
pub const PATH_CHAMS_WIREFRAME: &str = "/tmp/cmaim_chams_wireframe";
pub const PATH_XP_MULT_ENABLED: &str = "/tmp/cmaim_xp_mult_enabled";
pub const PATH_XP_MULT: &str = "/tmp/cmaim_xp_mult";
pub const PATH_BOT_DIFFICULTY: &str = "/tmp/cmaim_bot_difficulty";

/// XP (score) multiplier ladder the left/right adjust steps through.
pub const XP_MULT_LADDER: &[f32] = &[1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0];
/// Upper bound written to the game: matches `lobby::MAX_SCORE_MULTIPLIER`.
pub const MAX_XP_MULT: f32 = 100.0;
pub const DEFAULT_XP_MULT: f32 = 10.0;
/// Off by default so a session that never opens the XP page behaves as before.
pub const DEFAULT_XP_MULT_ENABLED: bool = false;
/// Bot difficulty the host rule writes: 1..=5 (the game's own selector range).
pub const MIN_BOT_DIFFICULTY: u8 = 1;
pub const MAX_BOT_DIFFICULTY: u8 = 5;
pub const DEFAULT_BOT_DIFFICULTY: u8 = 2;

pub const DEFAULT_AIM_PRESET: u8 = 2;
pub const AIM_PRESETS: [&str; 5] = ["HEAD", "NECK", "CHEST", "STOMACH", "LEGS"];
pub const AIM_PRESET_KEYS: [&str; 5] = ["head", "neck", "chest", "stomach", "legs"];
pub const DEFAULT_FOV: f32 = 25.0;
pub const DEFAULT_SMOOTH: f32 = 0.25;
pub const DEFAULT_SENS: f32 = 5.7;
pub const DEFAULT_ADS_MIN: f32 = 0.10;
pub const DEFAULT_VISIBLE_COLOR: &str = "#00FF00";
pub const DEFAULT_OCCLUDED_COLOR: &str = "#FF1414";

pub const VISIBLE_PALETTE: &[&str] = &[
    "#00FF00", "#00FFFF", "#FF00FF", "#FFFF00", "#FF8000", "#8040FF", "#FFFFFF", "#FF1414",
];
pub const OCCLUDED_PALETTE: &[&str] = &[
    "#FF1414", "#FF00FF", "#FF8000", "#FFFF00", "#00FFFF", "#00FF00", "#8040FF", "#FFFFFF",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Main,
    Aimbot,
    Chams,
    Xp,
    System,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Up,
    Down,
    Left,
    Right,
    Select,
    Back,
    Toggle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub aim_preset: u8,
    pub fov: f32,
    pub smooth: f32,
    pub sens: f32,
    pub ads_min: f32,
    pub silent: bool,
    pub canted_ads: bool,
    pub visible_color: String,
    pub occluded_color: String,
    pub chams_wireframe: bool,
    /// Host-lobby XP (score) multiplier: whether it is applied at all.
    pub xp_mult_enabled: bool,
    /// The multiplier value written to the award system, in `XP_MULT_LADDER`.
    pub xp_mult: f32,
    /// Host-lobby bot difficulty, 1..=5.
    pub bot_difficulty: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            aim_preset: DEFAULT_AIM_PRESET,
            fov: DEFAULT_FOV,
            smooth: DEFAULT_SMOOTH,
            sens: DEFAULT_SENS,
            ads_min: DEFAULT_ADS_MIN,
            silent: true,
            canted_ads: false,
            visible_color: DEFAULT_VISIBLE_COLOR.into(),
            occluded_color: DEFAULT_OCCLUDED_COLOR.into(),
            chams_wireframe: false,
            xp_mult_enabled: DEFAULT_XP_MULT_ENABLED,
            xp_mult: DEFAULT_XP_MULT,
            bot_difficulty: DEFAULT_BOT_DIFFICULTY,
        }
    }
}

fn read_f32(path: &str, default: f32) -> f32 {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn read_toggle(path: &str, default: bool) -> bool {
    match fs::read_to_string(path) {
        Ok(s) => {
            let t = s.trim().to_ascii_lowercase();
            !(t == "0" || t == "false" || t == "off" || t == "no")
        }
        Err(_) => default,
    }
}

/// Write a /tmp control file atomically via temp+rename and make it mode 0666.
/// cmaim runs as root while the GUI runs as the desktop user; `fs::write` on an
/// existing /tmp file owned by the other user fails with EACCES under
/// fs.protected_regular=1, whereas rename + 0666 works for both sides.
fn write_control(path: &str, data: &str) {
    let tmp = format!("{path}.tmp.{}", std::process::id());
    if fs::write(&tmp, data).is_ok() {
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o666));
        let _ = fs::rename(&tmp, path);
    }
}

fn write_toggle(path: &str, on: bool) {
    write_control(path, if on { "1\n" } else { "0\n" });
}

fn write_f32(path: &str, v: f32) {
    write_control(path, &format!("{v:.4}\n"));
}

fn read_hex(path: &str, default: &str) -> String {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| {
            s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
        })
        .unwrap_or_else(|| default.to_string())
}

impl Settings {
    pub fn load() -> Self {
        let d = Self::default();
        Self {
            aim_preset: fs::read_to_string(PATH_AIM_PRESET)
                .ok()
                .and_then(|t| {
                    AIM_PRESET_KEYS
                        .iter()
                        .position(|k| t.trim().eq_ignore_ascii_case(k))
                })
                .map(|i| i as u8)
                .unwrap_or(d.aim_preset),
            fov: read_f32(PATH_FOV, d.fov).clamp(1.0, 180.0),
            smooth: read_f32(PATH_SMOOTH, d.smooth).clamp(0.0, 1.0),
            sens: read_f32(PATH_SENS, d.sens).clamp(0.05, 100.0),
            ads_min: read_f32(PATH_ADS_MIN, d.ads_min).clamp(0.0, 1.0),
            silent: read_toggle(PATH_SILENT, true),
            canted_ads: read_toggle(PATH_CANTED_ADS, false),
            visible_color: read_hex(PATH_VISIBLE_COLOR, DEFAULT_VISIBLE_COLOR),
            occluded_color: read_hex(PATH_OCCLUDED_COLOR, DEFAULT_OCCLUDED_COLOR),
            chams_wireframe: read_toggle(PATH_CHAMS_WIREFRAME, false),
            xp_mult_enabled: read_toggle(PATH_XP_MULT_ENABLED, DEFAULT_XP_MULT_ENABLED),
            xp_mult: read_f32(PATH_XP_MULT, DEFAULT_XP_MULT).clamp(0.0, MAX_XP_MULT),
            bot_difficulty: fs::read_to_string(PATH_BOT_DIFFICULTY)
                .ok()
                .and_then(|s| s.trim().parse::<u8>().ok())
                .unwrap_or(DEFAULT_BOT_DIFFICULTY)
                .clamp(MIN_BOT_DIFFICULTY, MAX_BOT_DIFFICULTY),
        }
    }

    pub fn save_aim(&self) {
        let idx = (self.aim_preset as usize).min(AIM_PRESETS.len() - 1);
        write_control(PATH_AIM_PRESET, &format!("{}\n", AIM_PRESET_KEYS[idx]));
        write_f32(PATH_FOV, self.fov);
        write_f32(PATH_SMOOTH, self.smooth);
        write_f32(PATH_SENS, self.sens);
        write_f32(PATH_ADS_MIN, self.ads_min);
        write_toggle(PATH_SILENT, self.silent);
        write_toggle(PATH_CANTED_ADS, self.canted_ads);
    }

    pub fn save_colors(&self) {
        write_control(PATH_VISIBLE_COLOR, &format!("{}\n", self.visible_color));
        write_control(PATH_OCCLUDED_COLOR, &format!("{}\n", self.occluded_color));
        write_toggle(PATH_CHAMS_WIREFRAME, self.chams_wireframe);
    }

    /// Persist the XP multiplier toggle and value for the applier.
    pub fn save_xp(&self) {
        write_toggle(PATH_XP_MULT_ENABLED, self.xp_mult_enabled);
        write_f32(PATH_XP_MULT, self.xp_mult);
        write_control(PATH_BOT_DIFFICULTY, &format!("{}\n", self.bot_difficulty));
    }

    pub fn reset_to_defaults(&mut self) {
        *self = Self::default();
        self.save_aim();
        self.save_colors();
        self.save_xp();
    }
}

/// Step through `XP_MULT_LADDER`, wrapping at both ends.
pub fn step_xp_mult(current: f32, dir: i32) -> f32 {
    let n = XP_MULT_LADDER.len() as i32;
    let idx = XP_MULT_LADDER
        .iter()
        .position(|v| (v - current).abs() < 0.001)
        .unwrap_or(0) as i32;
    XP_MULT_LADDER[((idx + dir).rem_euclid(n)) as usize]
}

/// Step the bot difficulty 1..=5, wrapping at both ends.
pub fn step_bot_difficulty(current: u8, dir: i32) -> u8 {
    let lo = MIN_BOT_DIFFICULTY as i32;
    let hi = MAX_BOT_DIFFICULTY as i32;
    let span = hi - lo + 1;
    let cur = (current as i32).clamp(lo, hi);
    (lo + (cur - lo + dir).rem_euclid(span)) as u8
}

pub fn adjust_f32(value: f32, delta: f32, min: f32, max: f32) -> f32 {
    ((value + delta).clamp(min, max) * 100.0).round() / 100.0
}

pub fn cycle_color(current: &str, palette: &[&str], delta: i32) -> String {
    let idx = palette
        .iter()
        .position(|c| c.eq_ignore_ascii_case(current))
        .unwrap_or(0) as i32;
    let n = palette.len() as i32;
    let next = ((idx + delta) % n + n) % n;
    palette[next as usize].to_string()
}

#[derive(Clone, Debug)]
pub struct Row {
    pub label: &'static str,
    pub value: String,
}

pub struct Menu {
    pub open: bool,
    pub page: Page,
    pub selected_main: usize,
    pub selected_sub: usize,
    pub settings: Settings,
    pub aim_on: bool,
    pub aim_debug_on: bool,
}

impl Default for Menu {
    fn default() -> Self {
        Self {
            open: false,
            page: Page::Main,
            selected_main: 0,
            selected_sub: 0,
            settings: Settings::default(),
            aim_on: true,
            aim_debug_on: true,
        }
    }
}

impl Menu {
    pub fn new() -> Self {
        let mut m = Self::default();
        m.reload();
        m
    }

    pub fn reload(&mut self) {
        self.settings = Settings::load();
        self.aim_on = fs::metadata(PATH_AIM_OFF).is_err();
        self.aim_debug_on = read_toggle(PATH_AIM_DEBUG, true);
    }

    fn row_count(&self) -> usize {
        match self.page {
            Page::Main => 4,
            Page::Aimbot => 7,
            Page::Chams => 3,
            Page::Xp => 3,
            Page::System => 4,
        }
    }

    pub fn selected(&self) -> usize {
        match self.page {
            Page::Main => self.selected_main,
            _ => self.selected_sub,
        }
    }

    pub fn rows(&self) -> Vec<Row> {
        let s = &self.settings;
        match self.page {
            Page::Main => vec![
                Row {
                    label: "AIMBOT",
                    value: "ENTER >".into(),
                },
                Row {
                    label: "CHAMS COLORS",
                    value: "ENTER >".into(),
                },
                Row {
                    label: "XP MULTIPLIER",
                    value: "ENTER >".into(),
                },
                Row {
                    label: "SYSTEM",
                    value: "ENTER >".into(),
                },
            ],
            Page::Aimbot => vec![
                Row {
                    label: "AIM AREA",
                    value: AIM_PRESETS[(s.aim_preset as usize).min(AIM_PRESETS.len() - 1)].into(),
                },
                Row {
                    label: "TARGET FOV",
                    value: format!("{:.0} DEG", s.fov),
                },
                Row {
                    label: "SMOOTHING",
                    value: format!("{:.2}", s.smooth),
                },
                Row {
                    label: "SENSITIVITY",
                    value: format!("{:.2}", s.sens),
                },
                Row {
                    label: "ADS THRESHOLD",
                    value: format!("{:.2}", s.ads_min),
                },
                Row {
                    label: "SILENT AIM",
                    value: if s.silent { "ON" } else { "OFF" }.into(),
                },
                Row {
                    label: "ADS MODE",
                    value: if s.canted_ads { "CANTED" } else { "REGULAR" }.into(),
                },
            ],
            Page::Chams => vec![
                Row {
                    label: "IN SIGHT COLOR",
                    value: s.visible_color.clone(),
                },
                Row {
                    label: "OCCLUDED COLOR",
                    value: s.occluded_color.clone(),
                },
                Row {
                    label: "WIREFRAME MODE",
                    value: if s.chams_wireframe { "ON" } else { "OFF" }.into(),
                },
            ],
            Page::Xp => vec![
                Row {
                    label: "XP MULTIPLIER",
                    value: if s.xp_mult_enabled { "ON" } else { "OFF" }.into(),
                },
                Row {
                    label: "MULTIPLIER VALUE",
                    value: format!("x{:.0}", s.xp_mult),
                },
                Row {
                    label: "BOT DIFFICULTY",
                    value: format!("{}", s.bot_difficulty),
                },
            ],
            Page::System => vec![
                Row {
                    label: "AIMBOT ENABLED",
                    value: if self.aim_on { "ON" } else { "OFF" }.into(),
                },
                Row {
                    label: "AIM DEBUG VISUALS",
                    value: if self.aim_debug_on { "ON" } else { "OFF" }.into(),
                },
                Row {
                    label: "RESET DEFAULTS",
                    value: "PRESS A".into(),
                },
                Row {
                    label: "CLOSE MENU",
                    value: "PRESS A".into(),
                },
            ],
        }
    }

    pub fn title(&self) -> &'static str {
        match self.page {
            Page::Main => "MAIN MENU",
            Page::Aimbot => "AIMBOT",
            Page::Chams => "CHAMS COLORS",
            Page::Xp => "XP MULTIPLIER",
            Page::System => "SYSTEM",
        }
    }

    pub fn handle(&mut self, action: Action) -> bool {
        // Returns true when the menu should close/re-render changed state.
        match action {
            Action::Toggle => {
                self.open = !self.open;
                if self.open {
                    self.reload();
                    self.page = Page::Main;
                }
                true
            }
            Action::Up => {
                if self.page == Page::Main {
                    self.selected_main =
                        (self.selected_main + self.row_count() - 1) % self.row_count();
                } else {
                    self.selected_sub =
                        (self.selected_sub + self.row_count() - 1) % self.row_count();
                }
                true
            }
            Action::Down => {
                if self.page == Page::Main {
                    self.selected_main = (self.selected_main + 1) % self.row_count();
                } else {
                    self.selected_sub = (self.selected_sub + 1) % self.row_count();
                }
                true
            }
            Action::Back => {
                if self.page == Page::Main {
                    self.open = false;
                } else {
                    self.page = Page::Main;
                }
                true
            }
            Action::Left => self.adjust(-1),
            Action::Right => self.adjust(1),
            Action::Select => self.activate(),
        }
    }

    fn adjust(&mut self, dir: i32) -> bool {
        if self.page == Page::Main {
            return false;
        }
        let page = self.page;
        let sel = self.selected();
        let d = dir as f32;
        match page {
            Page::Aimbot => {
                let s = &mut self.settings;
                match sel {
                    0 if dir != 0 => {
                        let n = AIM_PRESETS.len() as i32;
                        let idx = (s.aim_preset as i32 + dir).rem_euclid(n);
                        let _ = d;
                        s.aim_preset = idx as u8;
                    }
                    1 => s.fov = adjust_f32(s.fov, 1.0 * d, 1.0, 180.0),
                    2 => s.smooth = adjust_f32(s.smooth, 0.05 * d, 0.0, 1.0),
                    3 => s.sens = adjust_f32(s.sens, 0.1 * d, 0.05, 100.0),
                    4 => s.ads_min = adjust_f32(s.ads_min, 0.05 * d, 0.0, 1.0),
                    5 if dir != 0 => s.silent = !s.silent,
                    6 if dir != 0 => s.canted_ads = !s.canted_ads,
                    _ => {}
                }
                s.save_aim();
            }
            Page::Chams => {
                let s = &mut self.settings;
                match sel {
                    0 => {
                        s.visible_color = cycle_color(&s.visible_color, VISIBLE_PALETTE, dir);
                    }
                    1 => {
                        s.occluded_color = cycle_color(&s.occluded_color, OCCLUDED_PALETTE, dir);
                    }
                    2 if dir != 0 => s.chams_wireframe = !s.chams_wireframe,
                    _ => {}
                }
                s.save_colors();
            }
            Page::Xp => {
                let s = &mut self.settings;
                match sel {
                    0 if dir != 0 => s.xp_mult_enabled = !s.xp_mult_enabled,
                    1 if dir != 0 => s.xp_mult = step_xp_mult(s.xp_mult, dir),
                    2 if dir != 0 => s.bot_difficulty = step_bot_difficulty(s.bot_difficulty, dir),
                    _ => {}
                }
                s.save_xp();
            }
            Page::System => match sel {
                0 => {
                    self.aim_on = !self.aim_on;
                    if self.aim_on {
                        let _ = fs::remove_file(PATH_AIM_OFF);
                    } else {
                        write_toggle(PATH_AIM_OFF, true);
                    }
                }
                1 => {
                    self.aim_debug_on = !self.aim_debug_on;
                    write_toggle(PATH_AIM_DEBUG, self.aim_debug_on);
                }
                2 => {
                    self.settings.reset_to_defaults();
                }
                3 => {
                    self.open = false;
                }
                _ => {}
            },
            Page::Main => {}
        }
        true
    }

    fn activate(&mut self) -> bool {
        match self.page {
            Page::Main => {
                self.page = match self.selected_main {
                    0 => Page::Aimbot,
                    1 => Page::Chams,
                    2 => Page::Xp,
                    _ => Page::System,
                };
                self.selected_sub = 0;
                true
            }
            Page::Aimbot => {
                match self.selected() {
                    5 => {
                        self.settings.silent = !self.settings.silent;
                        self.settings.save_aim();
                    }
                    6 => {
                        self.settings.canted_ads = !self.settings.canted_ads;
                        self.settings.save_aim();
                    }
                    _ => return self.adjust(1),
                }
                true
            }
            Page::Chams => self.adjust(1),
            Page::Xp => self.adjust(1),
            Page::System => self.adjust(0),
        }
    }

    pub fn preset_key(&self) -> &'static str {
        let idx = (self.settings.aim_preset as usize).min(AIM_PRESETS.len() - 1);
        AIM_PRESET_KEYS[idx]
    }

    pub fn cache_key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.open as u8,
            self.page as u8,
            self.selected(),
            self.settings.aim_preset,
            self.settings.fov,
            self.settings.smooth,
            self.settings.sens,
            self.settings.ads_min,
            self.settings.silent as u8,
            self.settings.canted_ads as u8,
            self.settings.visible_color,
            self.settings.occluded_color,
            self.aim_on as u8,
            self.aim_debug_on as u8,
            self.settings.chams_wireframe as u8,
            self.settings.xp_mult_enabled as u8,
            self.settings.xp_mult,
        )
    }
}

/// Whether the aim/silent-aim debug HUD is enabled (default ON when file absent).
pub fn aim_debug_enabled() -> bool {
    read_toggle(PATH_AIM_DEBUG, true)
}

pub const MENU_W: i32 = 680;
pub const MENU_H: i32 = 500;

/// Render the menu into a cached offscreen surface.
pub unsafe fn render_surface(overlay: &Overlay, surface: &Surface, menu: &Menu) {
    let dpy = overlay.display;
    surface.clear(dpy);
    let bg = 0x07100C;
    let border = 0x39FF6A;
    let title_col = 0x9CFF57;
    let text_col = 0xE8F5E9;
    let dim_col = 0x86A88F;
    let value_col = 0xFFD54F;
    let sel_bg = 0x1E5B2A;
    let sel_col = 0xFFFFFF;
    surface.fill_alpha(dpy, 0, 0, MENU_W, MENU_H, bg, 0.88);
    // Border
    let t = 2;
    surface.fill_alpha(dpy, 0, 0, MENU_W, t, border, 1.0);
    surface.fill_alpha(dpy, 0, MENU_H - t, MENU_W, t, border, 1.0);
    surface.fill_alpha(dpy, 0, 0, t, MENU_H, border, 1.0);
    surface.fill_alpha(dpy, MENU_W - t, 0, t, MENU_H, border, 1.0);
    // Header
    surface.text(dpy, 22, 16, 3, "COMBAT MASTER MOD MENU", title_col, 1.0);
    surface.text(
        dpy,
        22,
        48,
        2,
        "ADS + R3  OPEN/CLOSE   |   F8 FALLBACK",
        dim_col,
        0.95,
    );
    surface.fill_alpha(dpy, 18, 76, MENU_W - 36, 2, border, 0.8);
    surface.text(dpy, 22, 90, 2, menu.title(), value_col, 1.0);

    let rows = menu.rows();
    let sel = menu.selected();
    let start_y = 124;
    let row_h = 38;
    for (i, row) in rows.iter().enumerate() {
        let y = start_y + i as i32 * row_h;
        if i == sel {
            surface.fill_alpha(dpy, 18, y - 6, MENU_W - 36, 32, sel_bg, 0.92);
            surface.fill_alpha(dpy, 18, y - 6, 4, 32, title_col, 1.0);
            surface.text(dpy, 32, y, 2, ">", title_col, 1.0);
        }
        let label_x = 56;
        surface.text(
            dpy,
            label_x,
            y,
            2,
            row.label,
            if i == sel { sel_col } else { text_col },
            1.0,
        );
        let val_scale = 2;
        let vw = text_width(&row.value, val_scale);
        let vx = (MENU_W - 28 - vw).max(label_x + text_width(row.label, 2) + 16);
        surface.text(
            dpy,
            vx,
            y,
            val_scale,
            &row.value,
            if i == sel { value_col } else { dim_col },
            1.0,
        );
    }
    surface.fill_alpha(dpy, 18, MENU_H - 48, MENU_W - 36, 1, border, 0.5);
    surface.text(
        dpy,
        22,
        MENU_H - 34,
        2,
        "DPAD/ARROWS NAV   A/ENTER SELECT   B/ESC BACK",
        dim_col,
        0.95,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjust_clamps_and_rounds() {
        assert_eq!(adjust_f32(1.00, 0.05, 0.2, 1.8), 1.05);
        assert_eq!(adjust_f32(1.80, 0.05, 0.2, 1.8), 1.80);
        assert_eq!(adjust_f32(0.20, -0.05, 0.2, 1.8), 0.20);
        assert_eq!(adjust_f32(25.0, 1.0, 1.0, 180.0), 26.0);
    }

    #[test]
    fn color_cycle_wraps_both_directions() {
        assert_eq!(cycle_color("#00FF00", VISIBLE_PALETTE, 1), "#00FFFF");
        assert_eq!(cycle_color("#00FF00", VISIBLE_PALETTE, -1), "#FF1414");
        assert_eq!(cycle_color("#FFFFFF", VISIBLE_PALETTE, 1), "#FF1414");
        assert_eq!(cycle_color("#FF1414", VISIBLE_PALETTE, 1), "#00FF00");
    }

    #[test]
    fn menu_navigation_enter_back() {
        let mut m = Menu {
            open: true,
            settings: Settings::default(),
            ..Default::default()
        };
        assert_eq!(m.page, Page::Main);
        m.handle(Action::Down);
        assert_eq!(m.selected_main, 1);
        m.handle(Action::Up);
        assert_eq!(m.selected_main, 0);
        m.handle(Action::Select);
        assert_eq!(m.page, Page::Aimbot);
        assert_eq!(m.selected(), 0);
        assert_eq!(m.rows().len(), 7);
        m.handle(Action::Down);
        assert_eq!(m.selected(), 1);
        m.handle(Action::Back);
        assert_eq!(m.page, Page::Main);
        m.handle(Action::Back);
        assert!(!m.open);
    }

    #[test]
    fn xp_mult_ladder_steps_and_wraps() {
        assert_eq!(step_xp_mult(1.0, 1), 2.0);
        assert_eq!(step_xp_mult(1.0, -1), 100.0);
        assert_eq!(step_xp_mult(100.0, 1), 1.0);
        assert_eq!(step_xp_mult(10.0, 1), 25.0);
        // An off-ladder value still steps from a sane anchor instead of panicking.
        assert!(XP_MULT_LADDER.contains(&step_xp_mult(33.0, 1)));
    }

    #[test]
    fn xp_page_has_toggle_and_value_rows() {
        let mut m = Menu {
            open: true,
            page: Page::Xp,
            settings: Settings::default(),
            ..Default::default()
        };
        let rows = m.rows();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].label, "XP MULTIPLIER");
        assert_eq!(rows[0].value, "OFF");
        assert_eq!(rows[1].label, "MULTIPLIER VALUE");
        assert_eq!(rows[2].label, "BOT DIFFICULTY");
        // Row 0 toggles on select.
        m.handle(Action::Select);
        assert!(m.settings.xp_mult_enabled);
        assert_eq!(m.rows()[0].value, "ON");
        // Row 1 steps the value with left/right.
        m.handle(Action::Down);
        m.handle(Action::Right);
        assert_eq!(m.settings.xp_mult, 25.0);
        assert_eq!(m.rows()[1].value, "x25");
        // Row 2 steps the bot difficulty 1..=5 with left/right.
        m.handle(Action::Down);
        m.handle(Action::Right);
        assert_eq!(m.settings.bot_difficulty, 3);
        assert_eq!(m.rows()[2].value, "3");
        m.handle(Action::Left);
        m.handle(Action::Left);
        assert_eq!(m.settings.bot_difficulty, 1);
        m.handle(Action::Left);
        assert_eq!(m.settings.bot_difficulty, 5, "the ladder wraps at 5");
    }

    #[test]
    fn xp_page_is_reachable_from_main() {
        let mut m = Menu {
            open: true,
            settings: Settings::default(),
            ..Default::default()
        };
        // Main menu now lists the XP page before SYSTEM.
        assert_eq!(m.row_count(), 4);
        for _ in 0..2 {
            m.handle(Action::Down);
        }
        m.handle(Action::Select);
        assert_eq!(m.page, Page::Xp);
        m.handle(Action::Back);
        assert_eq!(m.page, Page::Main);
    }

    #[test]
    fn cache_key_changes_with_xp_settings() {
        let a = Menu {
            open: false,
            settings: Settings::default(),
            ..Default::default()
        };
        let mut b = Menu {
            open: false,
            settings: Settings::default(),
            ..Default::default()
        };
        b.settings.xp_mult_enabled = true;
        assert_ne!(a.cache_key(), b.cache_key());
        let mut c = Menu {
            open: false,
            settings: Settings::default(),
            ..Default::default()
        };
        c.settings.xp_mult = 50.0;
        assert_ne!(a.cache_key(), c.cache_key());
    }
}
