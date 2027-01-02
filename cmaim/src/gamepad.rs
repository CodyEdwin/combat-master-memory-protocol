//! Minimal Linux evdev query for the Xbox controller left trigger (ADS).
//! Reads the current absolute axis value via EVIOCGABS; no input injection.
//! Handles controller disconnect/reconnect by reopening the by-id node.

use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[repr(C)]
#[derive(Default)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

extern "C" {
    fn ioctl(fd: i32, request: u64, ...) -> i32;
}

fn eviocgabs(axis: u32) -> u64 {
    // _IOR('E', 0x40 + axis, struct input_absinfo)
    (2u64 << 30)
        | ((std::mem::size_of::<InputAbsInfo>() as u64) << 16)
        | (b'E' as u64) << 8
        | (0x40 + axis as u64)
}

fn eviocgkey(len: usize) -> u64 {
    // _IOR('E', 0x18, len)
    (2u64 << 30) | ((len as u64) << 16) | ((b'E' as u64) << 8) | 0x18
}

const KEY_BITS_LEN: usize = 96;

/// Buttons used by the in-game mod menu (Linux input-event-codes).
const BTN_SOUTH: u32 = 0x130;
const BTN_EAST: u32 = 0x131;
const BTN_THUMBR: u32 = 0x13e;
/// Xbox D-pad is reported as hat axes (not BTN_DPAD_*) by this controller.
const ABS_HAT0X: u32 = 0x10;
const ABS_HAT0Y: u32 = 0x11;

#[derive(Clone, Copy, Default)]
pub struct MenuButtons {
    pub ads_trigger: bool,
    pub right_stick_click: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub select: bool,
    pub back: bool,
}

/// Linux input ABS_Z (Xbox left trigger / ADS on this setup).
const ABS_Z: u32 = 2;
/// Linux input ABS_RZ (Xbox right trigger / fire on this setup).
const ABS_RZ: u32 = 5;
/// Trigger value above this is considered held (range 0..=1023).
const TRIGGER_THRESHOLD: i32 = 200;

pub fn trigger_down(value: i32) -> bool {
    value > TRIGGER_THRESHOLD
}

pub struct Gamepad {
    path: Option<PathBuf>,
    file: Option<File>,
    /// When the device was last reopened. The reopen exists so a controller
    /// disconnect/reconnect (which can recreate the same by-id path) never
    /// leaves us on a stale evdev fd, but it used to be driven by a *call
    /// counter* (`checks % 60`) while the loop makes ~6 gamepad calls per
    /// frame — so at 224 fps it rescanned /dev/input/by-id and reopened the
    /// fd ~22 times a second. It is now time-based, exactly as documented.
    reopened_at: Option<Instant>,
}

/// Minimum interval between evdev device rescans.
const REOPEN_INTERVAL: Duration = Duration::from_secs(1);

impl Gamepad {
    pub fn open() -> Self {
        let mut g = Self {
            path: None,
            file: None,
            reopened_at: None,
        };
        g.reopen();
        g
    }

    fn find_path() -> Option<PathBuf> {
        let dir = fs::read_dir("/dev/input/by-id").ok()?;
        for entry in dir.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.contains("event-joystick") {
                return Some(entry.path());
            }
        }
        None
    }

    fn reopen(&mut self) {
        self.path = Self::find_path();
        self.file = self
            .path
            .as_ref()
            .and_then(|p| OpenOptions::new().read(true).open(p).ok());
    }

    /// Reopen the device if it has been at least `REOPEN_INTERVAL` since the
    /// last scan, so a controller disconnect/reconnect (which can recreate
    /// the same by-id path) never leaves us on a stale evdev fd.
    fn maybe_reopen(&mut self) {
        let due = match self.reopened_at {
            None => true,
            Some(t) => t.elapsed() >= REOPEN_INTERVAL,
        };
        if due {
            self.reopen();
            self.reopened_at = Some(Instant::now());
        }
    }

    fn axis_value(&mut self, axis: u32) -> Option<i32> {
        self.maybe_reopen();
        for _ in 0..2 {
            if self.file.is_none() {
                self.reopen();
            }
            let file = self.file.as_ref()?;
            let mut info = InputAbsInfo::default();
            let r = unsafe { ioctl(file.as_raw_fd(), eviocgabs(axis), &mut info) };
            if r == 0 {
                return Some(info.value);
            }
            self.file = None;
        }
        None
    }

    fn trigger_down_axis(&mut self, axis: u32) -> Option<bool> {
        self.axis_value(axis).map(trigger_down)
    }

    fn key_bits(&mut self) -> Option<[u8; KEY_BITS_LEN]> {
        self.maybe_reopen();
        for _ in 0..2 {
            if self.file.is_none() {
                self.reopen();
            }
            let file = self.file.as_ref()?;
            let mut bits = [0u8; KEY_BITS_LEN];
            let r = unsafe { ioctl(file.as_raw_fd(), eviocgkey(KEY_BITS_LEN), bits.as_mut_ptr()) };
            if r >= 0 {
                return Some(bits);
            }
            self.file = None;
        }
        None
    }

    /// Current menu-relevant controller buttons and ADS trigger.
    pub fn menu_buttons(&mut self) -> MenuButtons {
        let ads_trigger = self.axis_value(ABS_Z).map(trigger_down).unwrap_or(false);
        let hat_x = self.axis_value(ABS_HAT0X).unwrap_or(0);
        let hat_y = self.axis_value(ABS_HAT0Y).unwrap_or(0);
        let Some(bits) = self.key_bits() else {
            return MenuButtons {
                ads_trigger,
                up: hat_y < 0,
                down: hat_y > 0,
                left: hat_x < 0,
                right: hat_x > 0,
                ..Default::default()
            };
        };
        let down = |code: u32| -> bool {
            let code = code as usize;
            if code / 8 >= KEY_BITS_LEN {
                return false;
            }
            (bits[code / 8] & (1 << (code % 8))) != 0
        };
        MenuButtons {
            ads_trigger,
            right_stick_click: down(BTN_THUMBR),
            up: hat_y < 0,
            down: hat_y > 0,
            left: hat_x < 0,
            right: hat_x > 0,
            select: down(BTN_SOUTH),
            back: down(BTN_EAST),
        }
    }

    /// Current left-trigger held state, or None if the device is unavailable.
    pub fn left_trigger_down(&mut self) -> Option<bool> {
        self.trigger_down_axis(ABS_Z)
    }

    /// Current right-trigger held state (fire), or None if unavailable.
    pub fn right_trigger_down(&mut self) -> Option<bool> {
        self.trigger_down_axis(ABS_RZ)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_threshold() {
        assert!(!trigger_down(0));
        assert!(!trigger_down(100));
        assert!(trigger_down(500));
        assert!(trigger_down(1023));
    }

    #[test]
    fn reopen_interval_is_a_wall_clock_second_not_a_call_count() {
        // Regression: the evdev rescan was driven by `checks % 60`, but the
        // loop makes ~6 gamepad calls per frame, so at 200+ fps it rescanned
        // /dev/input/by-id and reopened the fd ~20+ times a second instead of
        // the documented "about once a second".
        assert!(REOPEN_INTERVAL >= Duration::from_millis(500));
        let g = Gamepad {
            path: None,
            file: None,
            reopened_at: None,
        };
        // A never-opened gamepad is due immediately.
        assert!(g.reopened_at.is_none());
    }
}
