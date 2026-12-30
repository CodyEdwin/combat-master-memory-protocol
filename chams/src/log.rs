//! Minimal file logger (one line per event, flushed per write).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Mutex;

static LOG_LOCK: Mutex<()> = Mutex::new(());

pub fn log_path() -> String {
    std::env::var("CMCHAMS_LOG").unwrap_or_else(|_| "/tmp/cmchams.log".into())
}

/// Truncate the log file (called once when the helper starts).
pub fn reset_log() {
    let _g = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = fs::write(log_path(), b"");
}

/// Append one line to the helper log. Never panics.
pub fn log_line(msg: &str) {
    let _g = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        let _ = writeln!(f, "[cmchams] {msg}");
    }
}

/// Log a line only once per unique message (for noisy frame callbacks).
pub fn log_once(key: &str, msg: &str) {
    use std::collections::HashSet;
    use std::sync::OnceLock;
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let set = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    let first = {
        let mut g = set.lock().unwrap_or_else(|e| e.into_inner());
        g.insert(key.to_string())
    };
    if first {
        log_line(msg);
    }
}
