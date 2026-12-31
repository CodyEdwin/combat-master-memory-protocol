//! Combat Master Aimbot settings + launcher.
//!
//! - Default / `--gui`: native GTK4 window for aimbot aim height, aimbot
//!   tuning, CHAMS colors, and launching/restarting the game + injection.
//! - `--tui`: terminal menu (same settings).
//! - `--show`, `--reset`, `--set <key> <value>` / `<key> <value>`: CLI.
//!
//! All settings are written to the live control files cmaim/chams read, so
//! changes apply immediately without restarting.

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CString};
use std::fs;
use std::io::{self, BufRead, Write};
use std::process::Command;

const PATH_AIM_PRESET: &str = "/tmp/cmaim_aim_preset";
const PATH_FOV: &str = "/tmp/cmaim_fov";
const PATH_SMOOTH: &str = "/tmp/cmaim_smooth";
const PATH_SENS: &str = "/tmp/cmaim_sens";
const PATH_ADS_MIN: &str = "/tmp/cmaim_ads_min";
const PATH_SILENT: &str = "/tmp/cmaim_silent";
const PATH_CANTED_ADS: &str = "/tmp/cmaim_canted_ads";
const PATH_VISIBLE_COLOR: &str = "/tmp/cmchams_visible_color";
const PATH_OCCLUDED_COLOR: &str = "/tmp/cmchams_occluded_color";

const AIM_PRESETS: [&str; 5] = ["HEAD", "NECK", "CHEST", "STOMACH", "LEGS"];
const AIM_PRESET_KEYS: [&str; 5] = ["head", "neck", "chest", "stomach", "legs"];
const DEFAULT_AIM_PRESET: u8 = 2;
const DEFAULT_FOV: f32 = 25.0;
const DEFAULT_SMOOTH: f32 = 0.25;
const DEFAULT_SENS: f32 = 5.7;
const DEFAULT_ADS_MIN: f32 = 0.1;
const DEFAULT_VISIBLE_COLOR: &str = "#00FF00";
const DEFAULT_OCCLUDED_COLOR: &str = "#FF1414";

#[derive(Clone, Copy)]
struct Settings {
    aim_preset: u8,
    fov: f32,
    smooth: f32,
    sens: f32,
    ads_min: f32,
    silent: bool,
    canted_ads: bool,
    visible_color: &'static str,
    occluded_color: &'static str,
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
            visible_color: DEFAULT_VISIBLE_COLOR,
            occluded_color: DEFAULT_OCCLUDED_COLOR,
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

fn write_f32(path: &str, value: f32) -> io::Result<()> {
    fs::write(path, format!("{value:.4}\n"))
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

fn write_toggle(path: &str, on: bool) -> io::Result<()> {
    fs::write(path, if on { "1\n" } else { "0\n" })
}

fn normalize_hex(text: &str) -> Option<String> {
    let t = text.trim();
    let h = t.strip_prefix('#').unwrap_or(t);
    if h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(format!("#{}", h.to_ascii_uppercase()))
    } else {
        None
    }
}

fn read_color(path: &str, default: &'static str) -> String {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| normalize_hex(&s))
        .unwrap_or_else(|| default.to_string())
}

fn write_color(path: &str, hex: &str) -> io::Result<()> {
    let Some(hex) = normalize_hex(hex) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid color"));
    };
    fs::write(path, format!("{hex}\n"))
}

fn hex_to_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let h = normalize_hex(hex)?;
    let b = h.as_bytes();
    let r = u8::from_str_radix(std::str::from_utf8(&b[1..3]).ok()?, 16).ok()?;
    let g = u8::from_str_radix(std::str::from_utf8(&b[3..5]).ok()?, 16).ok()?;
    let bl = u8::from_str_radix(std::str::from_utf8(&b[5..7]).ok()?, 16).ok()?;
    Some((r, g, bl))
}

fn rgb_to_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn load_settings() -> Settings {
    let d = Settings::default();
    let vis = read_color(PATH_VISIBLE_COLOR, DEFAULT_VISIBLE_COLOR);
    let occ = read_color(PATH_OCCLUDED_COLOR, DEFAULT_OCCLUDED_COLOR);
    Settings {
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
        silent: read_toggle(PATH_SILENT),
        canted_ads: read_toggle(PATH_CANTED_ADS),
        visible_color: Box::leak(vis.into_boxed_str()),
        occluded_color: Box::leak(occ.into_boxed_str()),
    }
}

fn save_aim_settings(s: &Settings) -> io::Result<()> {
    let idx = (s.aim_preset as usize).min(AIM_PRESETS.len() - 1);
    fs::write(PATH_AIM_PRESET, format!("{}\n", AIM_PRESET_KEYS[idx]))?;
    write_f32(PATH_FOV, s.fov)?;
    write_f32(PATH_SMOOTH, s.smooth)?;
    write_f32(PATH_SENS, s.sens)?;
    write_f32(PATH_ADS_MIN, s.ads_min)?;
    write_toggle(PATH_SILENT, s.silent)?;
    write_toggle(PATH_CANTED_ADS, s.canted_ads)?;
    Ok(())
}

fn save_colors(visible: &str, occluded: &str) -> io::Result<()> {
    write_color(PATH_VISIBLE_COLOR, visible)?;
    write_color(PATH_OCCLUDED_COLOR, occluded)?;
    Ok(())
}

fn reset_all() -> io::Result<()> {
    let d = Settings::default();
    save_aim_settings(&d)?;
    save_colors(d.visible_color, d.occluded_color)?;
    Ok(())
}

fn print_settings() {
    let s = load_settings();
    println!("Current cmaim/chams settings (applied live):");
    println!(
        "  Aim area      : {}   [HEAD / NECK / CHEST / STOMACH / LEGS - tracks live body bounds]",
        AIM_PRESETS[(s.aim_preset as usize).min(AIM_PRESETS.len() - 1)]
    );
    println!("  Target FOV    : {:.1} deg", s.fov);
    println!(
        "  Smoothing     : {:.2}  (0 = instant, 1 = slowest)",
        s.smooth
    );
    println!("  Sensitivity   : {:.2} counts/deg", s.sens);
    println!("  ADS threshold : {:.2}  (0..1)", s.ads_min);
    println!(
        "  Silent aim    : {}",
        if s.silent {
            "ON (bullet redirect, view still)"
        } else {
            "off"
        }
    );
    println!(
        "  ADS mode      : {}",
        if s.canted_ads {
            "Canted ADS (gun sideways)"
        } else {
            "Regular ADS"
        }
    );
    println!("  CHAMS visible : {}", s.visible_color);
    println!("  CHAMS occluded: {}", s.occluded_color);
}

fn parse_key(key: &str) -> Option<&'static str> {
    match key.to_ascii_lowercase().replace('_', "-").as_str() {
        "aim-area" | "aim-preset" | "area" | "aim-height" | "height" | "aim" => Some("aim-area"),
        "fov" => Some("fov"),
        "smooth" | "smoothing" => Some("smooth"),
        "sens" | "sensitivity" => Some("sens"),
        "ads-min" | "ads" | "ads-threshold" => Some("ads-min"),
        "silent" | "silent-aim" => Some("silent"),
        "canted-ads" | "canted" | "ads-mode" | "ads-stance" => Some("canted-ads"),
        "visible-color" | "visible" | "chams-visible" => Some("visible-color"),
        "occluded-color" | "occluded" | "chams-occluded" => Some("occluded-color"),
        _ => None,
    }
}

fn apply_cli_value(settings: &mut Settings, key: &str, raw: &str) -> Result<String, String> {
    if key == "canted-ads" {
        let on = match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "on" | "true" | "yes" | "canted" | "sideways" => true,
            "0" | "off" | "false" | "no" | "regular" | "normal" => false,
            _ => return Err("canted-ads must be canted/regular (or on/off)".into()),
        };
        settings.canted_ads = on;
        write_toggle(PATH_CANTED_ADS, on).map_err(|e| e.to_string())?;
        return Ok(format!(
            "ADS mode: {}",
            if on {
                "Canted ADS (gun sideways)"
            } else {
                "Regular ADS"
            }
        ));
    }
    if key == "silent" {
        let on = match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "on" | "true" | "yes" => true,
            "0" | "off" | "false" | "no" => false,
            _ => return Err("silent must be on/off (or 1/0)".into()),
        };
        settings.silent = on;
        write_toggle(PATH_SILENT, on).map_err(|e| e.to_string())?;
        return Ok(format!(
            "Silent aim {}",
            if on { "enabled" } else { "disabled" }
        ));
    }
    if key == "visible-color" || key == "occluded-color" {
        let Some(hex) = normalize_hex(raw) else {
            return Err(format!("invalid color '{raw}' (expected #RRGGBB)"));
        };
        if key == "visible-color" {
            settings.visible_color = Box::leak(hex.clone().into_boxed_str());
        } else {
            settings.occluded_color = Box::leak(hex.clone().into_boxed_str());
        }
        save_colors(settings.visible_color, settings.occluded_color).map_err(|e| e.to_string())?;
        return Ok(format!("{key} set to {hex}"));
    }
    if key == "aim-area" {
        let low = raw.trim().to_ascii_lowercase();
        let idx = AIM_PRESET_KEYS
            .iter()
            .position(|k| *k == low)
            .ok_or_else(|| "aim-area must be head, neck, chest, stomach or legs".to_string())?;
        settings.aim_preset = idx as u8;
        fs::write(PATH_AIM_PRESET, format!("{}\n", AIM_PRESET_KEYS[idx]))
            .map_err(|e| e.to_string())?;
        return Ok(format!("Aim area set to {}", AIM_PRESETS[idx]));
    }
    let value = raw
        .parse::<f32>()
        .map_err(|_| format!("invalid number '{raw}'"))?;
    if !value.is_finite() {
        return Err("value must be finite".into());
    }
    match key {
        "fov" => {
            if !(1.0..=180.0).contains(&value) {
                return Err("fov must be between 1 and 180 degrees".into());
            }
            settings.fov = value;
            write_f32(PATH_FOV, value).map_err(|e| e.to_string())?;
            Ok(format!("Target FOV set to {:.1} deg", value))
        }
        "smooth" => {
            if !(0.0..=1.0).contains(&value) {
                return Err("smooth must be between 0 and 1".into());
            }
            settings.smooth = value;
            write_f32(PATH_SMOOTH, value).map_err(|e| e.to_string())?;
            Ok(format!("Smoothing set to {:.2}", value))
        }
        "sens" => {
            if !(0.05..=100.0).contains(&value) {
                return Err("sens must be between 0.05 and 100".into());
            }
            settings.sens = value;
            write_f32(PATH_SENS, value).map_err(|e| e.to_string())?;
            Ok(format!("Sensitivity set to {:.2} counts/deg", value))
        }
        "ads-min" => {
            if !(0.0..=1.0).contains(&value) {
                return Err("ADS threshold must be between 0 and 1".into());
            }
            settings.ads_min = value;
            write_f32(PATH_ADS_MIN, value).map_err(|e| e.to_string())?;
            Ok(format!("ADS threshold set to {:.2}", value))
        }
        _ => Err(format!("unknown setting: {key}")),
    }
}

fn prompt_value(stdin: &mut impl BufRead, label: &str, current: f32) -> Option<f32> {
    loop {
        print!("{label} [current {current:.2}, empty = cancel]: ");
        let _ = io::stdout().flush();
        let mut line = String::new();
        if stdin.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let text = line.trim();
        if text.is_empty() {
            return None;
        }
        match text.parse::<f32>() {
            Ok(v) if v.is_finite() => return Some(v),
            _ => println!("Invalid number, try again."),
        }
    }
}

fn interactive_tui() -> io::Result<()> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    loop {
        println!("\n=== Combat Master Aimbot Settings ===");
        print_settings();
        println!("  1) Aim area (head/neck/chest/stomach/legs)");
        println!("  2) Target FOV");
        println!("  3) Smoothing");
        println!("  4) Sensitivity");
        println!("  5) ADS threshold");
        println!("  6) CHAMS visible color");
        println!("  7) CHAMS occluded color");
        println!("  8) Reset defaults");
        println!(
            "  9) Toggle Silent aim (currently {})",
            if load_settings().silent { "ON" } else { "off" }
        );
        println!(
            " 10) Toggle ADS mode (currently {})",
            if load_settings().canted_ads {
                "CANTED"
            } else {
                "REGULAR"
            }
        );
        println!("  0) Exit");
        print!("Choose: ");
        io::stdout().flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let choice = line.trim();
        if choice == "0" || choice.eq_ignore_ascii_case("q") {
            break;
        }
        let mut settings = load_settings();
        let result: Result<Option<String>, String> = match choice {
            "1" => {
                println!("Aim presets: HEAD (H), NECK (N), CHEST (C), STOMACH (S), LEGS (L)");
                print!("Preset [empty = cancel]: ");
                io::stdout().flush()?;
                let mut p = String::new();
                if input.read_line(&mut p)? == 0 {
                    break;
                }
                let p = p.trim().to_ascii_lowercase();
                let preset = match p.as_str() {
                    "" => None,
                    "h" | "head" => Some("head"),
                    "n" | "neck" => Some("neck"),
                    "c" | "chest" => Some("chest"),
                    "s" | "stomach" | "mid" | "waist" => Some("stomach"),
                    "l" | "legs" | "leg" | "lower" => Some("legs"),
                    _ => {
                        println!("Invalid input.");
                        continue;
                    }
                };
                match preset {
                    Some(v) => apply_cli_value(&mut settings, "aim-area", v).map(Some),
                    None => Ok(None),
                }
            }
            "2" => match prompt_value(&mut input, "Target FOV degrees", settings.fov) {
                Some(v) => apply_cli_value(&mut settings, "fov", &v.to_string()).map(Some),
                None => Ok(None),
            },
            "3" => match prompt_value(&mut input, "Smoothing 0..1", settings.smooth) {
                Some(v) => apply_cli_value(&mut settings, "smooth", &v.to_string()).map(Some),
                None => Ok(None),
            },
            "4" => match prompt_value(&mut input, "Sensitivity counts/deg", settings.sens) {
                Some(v) => apply_cli_value(&mut settings, "sens", &v.to_string()).map(Some),
                None => Ok(None),
            },
            "5" => match prompt_value(&mut input, "ADS threshold 0..1", settings.ads_min) {
                Some(v) => apply_cli_value(&mut settings, "ads-min", &v.to_string()).map(Some),
                None => Ok(None),
            },
            "6" | "7" => {
                let (label, key, current) = if choice == "6" {
                    (
                        "Visible color hex (#RRGGBB)",
                        "visible-color",
                        settings.visible_color,
                    )
                } else {
                    (
                        "Occluded color hex (#RRGGBB)",
                        "occluded-color",
                        settings.occluded_color,
                    )
                };
                print!("{label} [current {current}, empty = cancel]: ");
                io::stdout().flush()?;
                let mut p = String::new();
                if input.read_line(&mut p)? == 0 {
                    break;
                }
                let p = p.trim();
                if p.is_empty() {
                    Ok(None)
                } else {
                    apply_cli_value(&mut settings, key, p).map(Some)
                }
            }
            "8" => match reset_all() {
                Ok(()) => Ok(Some("Reset all settings to defaults".into())),
                Err(e) => Err(e.to_string()),
            },
            "9" => {
                let next = !settings.silent;
                apply_cli_value(&mut settings, "silent", if next { "on" } else { "off" }).map(Some)
            }
            "10" => {
                let next = !settings.canted_ads;
                apply_cli_value(
                    &mut settings,
                    "canted-ads",
                    if next { "canted" } else { "regular" },
                )
                .map(Some)
            }
            _ => {
                println!("Unknown option.");
                continue;
            }
        };
        match result {
            Ok(Some(msg)) => println!("{msg} (saved live)"),
            Ok(None) => {}
            Err(e) => println!("Error: {e}"),
        }
    }
    Ok(())
}

fn usage() {
    eprintln!(
        "cmaim-settings — Combat Master aimbot/CHAMS settings + launcher\n\
         Usage:\n\
         \tcmaim-settings                      GTK4 settings + launcher GUI\n\
         \tcmaim-settings --gui                same\n\
         \tcmaim-settings --tui                terminal menu\n\
         \tcmaim-settings --show               show current settings\n\
         \tcmaim-settings --reset              restore defaults\n\
         \tcmaim-settings --set <key> <value>  set one value\n\
         \tcmaim-settings <key> <value>        same as --set\n\
         Keys: aim-area (head/neck/chest/stomach/legs), fov (1-180), smooth (0-1), sens, ads-min (0-1),\n\
         \tsilent (on/off), canted-ads (canted/regular), visible-color (#RRGGBB),
         \toccluded-color (#RRGGBB)"
    );
}

// ---------------------------------------------------------------------------
// GTK4 GUI (direct FFI, no external crates)
// ---------------------------------------------------------------------------

type GtkWidget = c_void;
type GtkWindow = c_void;
type GtkBox = c_void;
type GtkLabel = c_void;
type GtkButton = c_void;
type GtkSpinButton = c_void;
type GtkColorDialog = c_void;
type GtkColorDialogButton = c_void;
type GMainLoop = c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GdkRGBA {
    red: f32,
    green: f32,
    blue: f32,
    alpha: f32,
}

#[link(name = "gtk-4")]
extern "C" {
    fn gtk_init_check() -> c_int;
    fn gtk_window_new() -> *mut GtkWidget;
    fn gtk_window_set_title(window: *mut GtkWindow, title: *const c_char);
    fn gtk_window_set_default_size(window: *mut GtkWindow, width: c_int, height: c_int);
    fn gtk_window_set_child(window: *mut GtkWindow, child: *mut GtkWidget);
    fn gtk_window_present(window: *mut GtkWindow);
    fn gtk_box_new(orientation: c_int, spacing: c_int) -> *mut GtkWidget;
    fn gtk_box_append(bx: *mut GtkBox, child: *mut GtkWidget);
    fn gtk_label_new(text: *const c_char) -> *mut GtkWidget;
    fn gtk_label_set_text(label: *mut GtkLabel, text: *const c_char);
    fn gtk_label_set_markup(label: *mut GtkLabel, text: *const c_char);
    fn gtk_label_set_xalign(label: *mut GtkLabel, xalign: f32);
    fn gtk_label_set_wrap(label: *mut GtkLabel, wrap: c_int);
    fn gtk_button_new_with_label(label: *const c_char) -> *mut GtkWidget;
    fn gtk_check_button_new_with_label(label: *const c_char) -> *mut GtkWidget;
    fn gtk_check_button_get_active(btn: *mut GtkWidget) -> c_int;
    fn gtk_check_button_set_active(btn: *mut GtkWidget, active: c_int);
    fn gtk_spin_button_new_with_range(min: f64, max: f64, step: f64) -> *mut GtkWidget;
    fn gtk_spin_button_get_value(spin: *mut GtkSpinButton) -> f64;
    fn gtk_spin_button_set_value(spin: *mut GtkSpinButton, value: f64);
    fn gtk_spin_button_set_digits(spin: *mut GtkSpinButton, digits: c_uint);
    fn gtk_color_dialog_new() -> *mut GtkColorDialog;
    fn gtk_color_dialog_button_new(dialog: *mut GtkColorDialog) -> *mut GtkWidget;
    fn gtk_color_dialog_button_get_rgba(btn: *mut GtkColorDialogButton) -> *const GdkRGBA;
    fn gtk_color_dialog_button_set_rgba(btn: *mut GtkColorDialogButton, color: *const GdkRGBA);
    fn gtk_separator_new(orientation: c_int) -> *mut GtkWidget;
    fn gtk_widget_set_hexpand(widget: *mut GtkWidget, expand: c_int);
    fn gtk_widget_set_margin_start(widget: *mut GtkWidget, margin: c_int);
    fn gtk_widget_set_margin_end(widget: *mut GtkWidget, margin: c_int);
    fn gtk_widget_set_margin_top(widget: *mut GtkWidget, margin: c_int);
    fn gtk_widget_set_margin_bottom(widget: *mut GtkWidget, margin: c_int);
    fn gtk_widget_set_visible(widget: *mut GtkWidget, visible: c_int);
}

#[link(name = "gobject-2.0")]
extern "C" {
    fn g_signal_connect_data(
        instance: *mut c_void,
        signal: *const c_char,
        handler: *const c_void,
        data: *mut c_void,
        destroy_data: *const c_void,
        flags: c_int,
    ) -> c_ulong;
}

#[link(name = "glib-2.0")]
extern "C" {
    fn g_main_loop_new(context: *mut c_void, is_running: c_int) -> *mut GMainLoop;
    fn g_main_loop_run(loop_: *mut GMainLoop);
    fn g_main_loop_quit(loop_: *mut GMainLoop);
    fn g_main_loop_unref(loop_: *mut GMainLoop);
}

const GTK_ORIENTATION_HORIZONTAL: c_int = 0;
const GTK_ORIENTATION_VERTICAL: c_int = 1;

struct Ui {
    main_loop: *mut GMainLoop,
    status: *mut GtkLabel,
    aim_height: *mut GtkSpinButton,
    fov: *mut GtkSpinButton,
    smooth: *mut GtkSpinButton,
    sens: *mut GtkSpinButton,
    ads_min: *mut GtkSpinButton,
    silent: *mut GtkWidget,
    canted_ads: *mut GtkWidget,
    visible_color: *mut GtkColorDialogButton,
    occluded_color: *mut GtkColorDialogButton,
}

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap_or_else(|_| CString::new("").unwrap())
}

unsafe fn connect(instance: *mut GtkWidget, signal: &str, handler: *const c_void, ui: *mut Ui) {
    let sig = cstr(signal);
    g_signal_connect_data(
        instance,
        sig.as_ptr(),
        handler,
        ui as *mut c_void,
        std::ptr::null(),
        0,
    );
}

fn game_running() -> Option<i32> {
    let lock = "/home/reich/.local/share/Steam/steamapps/common/Combat Master/unity.lock";
    if let Ok(text) = fs::read(lock) {
        let text = String::from_utf8_lossy(&text);
        let clean: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
        if let Ok(pid) = clean.parse::<i32>() {
            if std::path::Path::new(&format!("/proc/{pid}")).exists() {
                return Some(pid);
            }
        }
    }
    let out = Command::new("pgrep")
        .args(["-f", "/Combat Master/CombatMaster.x86_64"])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    s.lines().next()?.trim().parse::<i32>().ok()
}

fn cmaim_running() -> bool {
    Command::new("pgrep")
        .args(["-x", "cmaim"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn status_text() -> String {
    let s = load_settings();
    let game = match game_running() {
        Some(pid) => format!("running (PID {pid})"),
        None => "not running".to_string(),
    };
    let cmaim = if cmaim_running() {
        "running"
    } else {
        "not running"
    };
    format!(
        "Game: {game}   |   cmaim: {cmaim}\nAim area: {}   |   FOV: {:.1}   |   smooth: {:.2}   |   sens: {:.2}   |   ADS: {:.2}\nSilent aim: {}   |   ADS mode: {}   |   CHAMS visible: {}   |   occluded: {}",
        AIM_PRESETS[(s.aim_preset as usize).min(AIM_PRESETS.len() - 1)],
        s.fov,
        s.smooth,
        s.sens,
        s.ads_min,
        if s.silent { "ON" } else { "off" },
        if s.canted_ads { "CANTED" } else { "regular" },
        s.visible_color,
        s.occluded_color
    )
}

unsafe fn set_status(ui: &Ui) {
    let text = cstr(&status_text());
    gtk_label_set_text(ui.status, text.as_ptr());
}

unsafe fn row(bx: *mut GtkBox, label_text: &str, widget: *mut GtkWidget) {
    let row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
    let lbl = gtk_label_new(cstr(label_text).as_ptr());
    gtk_label_set_xalign(lbl, 0.0);
    gtk_widget_set_hexpand(lbl, 1);
    gtk_box_append(row, lbl);
    gtk_box_append(row, widget);
    gtk_box_append(bx, row);
}

unsafe fn heading(bx: *mut GtkBox, text: &str) {
    let lbl = gtk_label_new(std::ptr::null());
    gtk_label_set_markup(lbl, cstr(&format!("<b>{text}</b>")).as_ptr());
    gtk_label_set_xalign(lbl, 0.0);
    gtk_widget_set_margin_top(lbl, 8);
    gtk_box_append(bx, lbl);
}

unsafe fn rgba_from_hex(hex: &str) -> GdkRGBA {
    let (r, g, b) = hex_to_rgb(hex).unwrap_or((0, 255, 0));
    GdkRGBA {
        red: r as f32 / 255.0,
        green: g as f32 / 255.0,
        blue: b as f32 / 255.0,
        alpha: 1.0,
    }
}

unsafe fn hex_from_button(btn: *mut GtkColorDialogButton) -> String {
    let p = gtk_color_dialog_button_get_rgba(btn);
    if p.is_null() {
        return "#000000".into();
    }
    let c = *p;
    rgb_to_hex(
        (c.red.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.green.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.blue.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

unsafe fn spin_new(min: f64, max: f64, step: f64, digits: u32, value: f64) -> *mut GtkSpinButton {
    let sp = gtk_spin_button_new_with_range(min, max, step);
    gtk_spin_button_set_digits(sp, digits);
    gtk_spin_button_set_value(sp, value);
    gtk_widget_set_hexpand(sp, 0);
    sp
}

extern "C" fn on_apply_aim(_btn: *mut GtkButton, data: *mut c_void) {
    unsafe {
        let ui = &*(data as *const Ui);
        let s = Settings {
            aim_preset: gtk_spin_button_get_value(ui.aim_height).round() as u8,
            fov: gtk_spin_button_get_value(ui.fov) as f32,
            smooth: gtk_spin_button_get_value(ui.smooth) as f32,
            sens: gtk_spin_button_get_value(ui.sens) as f32,
            ads_min: gtk_spin_button_get_value(ui.ads_min) as f32,
            silent: gtk_check_button_get_active(ui.silent) != 0,
            canted_ads: gtk_check_button_get_active(ui.canted_ads) != 0,
            ..Settings::default()
        };
        if save_aim_settings(&s).is_ok() {
            set_status(ui);
        }
    }
}

extern "C" fn on_apply_colors(_btn: *mut GtkButton, data: *mut c_void) {
    unsafe {
        let ui = &*(data as *const Ui);
        let vis = hex_from_button(ui.visible_color);
        let occ = hex_from_button(ui.occluded_color);
        if save_colors(&vis, &occ).is_ok() {
            set_status(ui);
        }
    }
}

extern "C" fn on_refresh(_btn: *mut GtkButton, data: *mut c_void) {
    unsafe {
        let ui = &*(data as *const Ui);
        set_status(ui);
    }
}

extern "C" fn on_launch(_btn: *mut GtkButton, data: *mut c_void) {
    unsafe {
        let ui = &*(data as *const Ui);
        let _ = Command::new("xfce4-terminal")
            .args([
                "--title=Combat Master",
                "--hold",
                "-x",
                "bash",
                "-lc",
                "/home/reich/cm.sh",
            ])
            .spawn();
        set_status(ui);
    }
}

extern "C" fn on_quit(_btn: *mut GtkButton, data: *mut c_void) {
    unsafe {
        let ui = &*(data as *const Ui);
        g_main_loop_quit(ui.main_loop);
    }
}

extern "C" fn on_close(_win: *mut GtkWindow, data: *mut c_void) -> c_int {
    unsafe {
        let ui = &*(data as *const Ui);
        g_main_loop_quit(ui.main_loop);
    }
    0
}

extern "C" fn on_preset_head(_btn: *mut GtkButton, data: *mut c_void) {
    unsafe { gtk_spin_button_set_value((*(data as *const Ui)).aim_height, 0.0) }
}
extern "C" fn on_preset_neck(_btn: *mut GtkButton, data: *mut c_void) {
    unsafe { gtk_spin_button_set_value((*(data as *const Ui)).aim_height, 1.0) }
}
extern "C" fn on_preset_chest(_btn: *mut GtkButton, data: *mut c_void) {
    unsafe { gtk_spin_button_set_value((*(data as *const Ui)).aim_height, 2.0) }
}
extern "C" fn on_preset_stomach(_btn: *mut GtkButton, data: *mut c_void) {
    unsafe { gtk_spin_button_set_value((*(data as *const Ui)).aim_height, 3.0) }
}
extern "C" fn on_preset_legs(_btn: *mut GtkButton, data: *mut c_void) {
    unsafe { gtk_spin_button_set_value((*(data as *const Ui)).aim_height, 4.0) }
}

fn run_gui() -> bool {
    unsafe {
        if gtk_init_check() == 0 {
            return false;
        }
        let window = gtk_window_new();
        gtk_window_set_title(window, cstr("Combat Master Aimbot").as_ptr());
        gtk_window_set_default_size(window, 460, 640);
        let main_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8);
        for (f, v) in [
            (
                gtk_widget_set_margin_start as unsafe extern "C" fn(*mut GtkWidget, c_int),
                16,
            ),
            (
                gtk_widget_set_margin_end as unsafe extern "C" fn(*mut GtkWidget, c_int),
                16,
            ),
            (
                gtk_widget_set_margin_top as unsafe extern "C" fn(*mut GtkWidget, c_int),
                14,
            ),
            (
                gtk_widget_set_margin_bottom as unsafe extern "C" fn(*mut GtkWidget, c_int),
                14,
            ),
        ] {
            f(main_box, v);
        }
        gtk_window_set_child(window, main_box);

        let title = gtk_label_new(std::ptr::null());
        gtk_label_set_markup(title, cstr("<b>Combat Master Aimbot</b>").as_ptr());
        gtk_label_set_xalign(title, 0.0);
        gtk_box_append(main_box, title);

        let status = gtk_label_new(cstr("").as_ptr());
        gtk_label_set_xalign(status, 0.0);
        gtk_label_set_wrap(status, 1);
        gtk_box_append(main_box, status);

        let launch = gtk_button_new_with_label(cstr("Launch / Restart Game + Inject").as_ptr());
        gtk_box_append(main_box, launch);

        gtk_box_append(main_box, gtk_separator_new(GTK_ORIENTATION_HORIZONTAL));

        heading(main_box, "Aimbot");
        let s = load_settings();
        let aim_height = spin_new(0.0, 4.0, 1.0, 0, s.aim_preset as f64);
        row(
            main_box,
            "Aim area (0 Head 1 Neck 2 Chest 3 Stomach 4 Legs)",
            aim_height,
        );
        let presets = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 6);
        let preset_label = gtk_label_new(cstr("Presets:").as_ptr());
        gtk_label_set_xalign(preset_label, 0.0);
        gtk_widget_set_hexpand(preset_label, 1);
        gtk_box_append(presets, preset_label);
        let p_head = gtk_button_new_with_label(cstr("Head").as_ptr());
        let p_neck = gtk_button_new_with_label(cstr("Neck").as_ptr());
        let p_chest = gtk_button_new_with_label(cstr("Chest").as_ptr());
        let p_stomach = gtk_button_new_with_label(cstr("Stomach").as_ptr());
        let p_legs = gtk_button_new_with_label(cstr("Legs").as_ptr());
        for b in [p_head, p_neck, p_chest, p_stomach, p_legs] {
            gtk_box_append(presets, b);
        }
        gtk_box_append(main_box, presets);

        let fov = spin_new(1.0, 180.0, 1.0, 0, s.fov as f64);
        row(main_box, "Target FOV (deg)", fov);
        let smooth = spin_new(0.0, 1.0, 0.05, 2, s.smooth as f64);
        row(main_box, "Smoothing (0 instant .. 1 slow)", smooth);
        let sens = spin_new(0.05, 100.0, 0.1, 2, s.sens as f64);
        row(main_box, "Sensitivity (counts/deg)", sens);
        let ads_min = spin_new(0.0, 1.0, 0.05, 2, s.ads_min as f64);
        row(main_box, "ADS threshold (0..1)", ads_min);
        let silent = gtk_check_button_new_with_label(
            cstr("Silent aim (redirect bullets, view stays still)").as_ptr(),
        );
        gtk_check_button_set_active(silent, if s.silent { 1 } else { 0 });
        gtk_box_append(main_box, silent);
        let canted_ads = gtk_check_button_new_with_label(
            cstr("Canted ADS (gun sideways) — unchecked = regular ADS").as_ptr(),
        );
        gtk_check_button_set_active(canted_ads, if s.canted_ads { 1 } else { 0 });
        gtk_box_append(main_box, canted_ads);
        let apply_aim = gtk_button_new_with_label(cstr("Apply Aimbot Settings").as_ptr());
        gtk_box_append(main_box, apply_aim);

        gtk_box_append(main_box, gtk_separator_new(GTK_ORIENTATION_HORIZONTAL));

        heading(main_box, "CHAMS Colors");
        let color_dialog = gtk_color_dialog_new();
        let visible_color = gtk_color_dialog_button_new(color_dialog);
        let vis_rgba = rgba_from_hex(s.visible_color);
        gtk_color_dialog_button_set_rgba(visible_color, &vis_rgba);
        row(main_box, "In sight (visible)", visible_color);
        let occluded_color = gtk_color_dialog_button_new(color_dialog);
        let occ_rgba = rgba_from_hex(s.occluded_color);
        gtk_color_dialog_button_set_rgba(occluded_color, &occ_rgba);
        row(main_box, "Behind walls (occluded)", occluded_color);
        let apply_colors = gtk_button_new_with_label(cstr("Apply CHAMS Colors").as_ptr());
        gtk_box_append(main_box, apply_colors);

        gtk_box_append(main_box, gtk_separator_new(GTK_ORIENTATION_HORIZONTAL));

        let bottom = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
        let refresh = gtk_button_new_with_label(cstr("Refresh Status").as_ptr());
        let quit = gtk_button_new_with_label(cstr("Exit").as_ptr());
        gtk_widget_set_hexpand(refresh, 1);
        gtk_widget_set_hexpand(quit, 1);
        gtk_box_append(bottom, refresh);
        gtk_box_append(bottom, quit);
        gtk_box_append(main_box, bottom);

        let loop_ = g_main_loop_new(std::ptr::null_mut(), 0);
        let ui = Box::into_raw(Box::new(Ui {
            main_loop: loop_,
            status: status as *mut GtkLabel,
            aim_height: aim_height as *mut GtkSpinButton,
            fov: fov as *mut GtkSpinButton,
            smooth: smooth as *mut GtkSpinButton,
            sens: sens as *mut GtkSpinButton,
            ads_min: ads_min as *mut GtkSpinButton,
            silent,
            canted_ads,
            visible_color: visible_color as *mut GtkColorDialogButton,
            occluded_color: occluded_color as *mut GtkColorDialogButton,
        }));
        set_status(&*ui);
        connect(
            launch,
            "clicked",
            on_launch as *const () as *const c_void,
            ui,
        );
        connect(
            apply_aim,
            "clicked",
            on_apply_aim as *const () as *const c_void,
            ui,
        );
        connect(
            apply_colors,
            "clicked",
            on_apply_colors as *const () as *const c_void,
            ui,
        );
        connect(
            refresh,
            "clicked",
            on_refresh as *const () as *const c_void,
            ui,
        );
        connect(quit, "clicked", on_quit as *const () as *const c_void, ui);
        connect(
            p_head,
            "clicked",
            on_preset_head as *const () as *const c_void,
            ui,
        );
        connect(
            p_neck,
            "clicked",
            on_preset_neck as *const () as *const c_void,
            ui,
        );
        connect(
            p_chest,
            "clicked",
            on_preset_chest as *const () as *const c_void,
            ui,
        );
        connect(
            p_stomach,
            "clicked",
            on_preset_stomach as *const () as *const c_void,
            ui,
        );
        connect(
            p_legs,
            "clicked",
            on_preset_legs as *const () as *const c_void,
            ui,
        );
        connect(
            window,
            "close-request",
            on_close as *const () as *const c_void,
            ui,
        );
        gtk_widget_set_visible(window, 1);
        gtk_window_present(window);
        g_main_loop_run(loop_);
        g_main_loop_unref(loop_);
        let _ = Box::from_raw(ui);
        true
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--gui" || args[0] == "gui" {
        if run_gui() {
            return;
        }
        if let Err(e) = interactive_tui() {
            eprintln!("cmaim-settings: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args[0] == "--tui" || args[0] == "tui" {
        if let Err(e) = interactive_tui() {
            eprintln!("cmaim-settings: {e}");
            std::process::exit(1);
        }
        return;
    }
    let mut settings = load_settings();
    match args[0].as_str() {
        "--show" | "show" => print_settings(),
        "--reset" | "reset" => {
            if let Err(e) = reset_all() {
                eprintln!("cmaim-settings: {e}");
                std::process::exit(1);
            }
            println!("Reset to defaults.");
            print_settings();
        }
        "--help" | "-h" | "help" => usage(),
        "--set" | "set" => {
            let Some(key) = args.get(1).and_then(|k| parse_key(k)) else {
                usage();
                std::process::exit(2);
            };
            let Some(value) = args.get(2) else {
                usage();
                std::process::exit(2);
            };
            match apply_cli_value(&mut settings, key, value) {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("cmaim-settings: {e}");
                    std::process::exit(2);
                }
            }
        }
        key => {
            let Some(key) = parse_key(key) else {
                usage();
                std::process::exit(2);
            };
            let Some(value) = args.get(1) else {
                usage();
                std::process::exit(2);
            };
            match apply_cli_value(&mut settings, key, value) {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("cmaim-settings: {e}");
                    std::process::exit(2);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_setting_keys() {
        assert_eq!(parse_key("aim-area"), Some("aim-area"));
        assert_eq!(parse_key("aim_height"), Some("aim-area"));
        assert_eq!(parse_key("FOV"), Some("fov"));
        assert_eq!(parse_key("ads_min"), Some("ads-min"));
        assert_eq!(parse_key("silent"), Some("silent"));
        assert_eq!(parse_key("canted-ads"), Some("canted-ads"));
        assert_eq!(parse_key("ads_mode"), Some("canted-ads"));
        assert_eq!(parse_key("visible_color"), Some("visible-color"));
        assert_eq!(parse_key("occluded-color"), Some("occluded-color"));
        assert_eq!(parse_key("nope"), None);
    }

    #[test]
    fn validates_ranges_and_colors() {
        assert_eq!(normalize_hex("#ff8000"), Some("#FF8000".into()));
        assert_eq!(normalize_hex("nope"), None);
        assert_eq!(hex_to_rgb("#FF8000"), Some((255, 128, 0)));
        assert_eq!(rgb_to_hex(0, 255, 128), "#00FF80");
    }
}
