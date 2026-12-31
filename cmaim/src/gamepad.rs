//! Minimal Linux evdev query for the Xbox controller left trigger (ADS).
//! Reads the current absolute axis value via EVIOCGABS; no input injection.
//! Handles controller disconnect/reconnect by reopening the by-id node.

use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::PathBuf;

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
    checks: u32,
}

impl Gamepad {
    pub fn open() -> Self {
        let mut g = Self {
            path: None,
            file: None,
            checks: 0,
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

    fn trigger_down_axis(&mut self, axis: u32) -> Option<bool> {
        // Reopen about once a second so a controller disconnect/reconnect
        // (which can recreate the same by-id path) never leaves us on a stale
        // evdev fd.
        self.checks = self.checks.wrapping_add(1);
        if self.checks % 60 == 0 {
            self.reopen();
        }
        for _ in 0..2 {
            if self.file.is_none() {
                self.reopen();
            }
            let file = self.file.as_ref()?;
            let mut info = InputAbsInfo::default();
            let r = unsafe { ioctl(file.as_raw_fd(), eviocgabs(axis), &mut info) };
            if r == 0 {
                return Some(trigger_down(info.value));
            }
            self.file = None;
        }
        None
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
}
