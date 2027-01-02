//! XP Lobby: unattended private-match farming.
//!
//! A small state machine that drives synthesized input (XTest) so a private
//! custom match with bots can be played without a human: drive the lobby
//! menus into a private custom match and press Start, hold ADS, fire when the
//! crosshair is on a target, and (optionally) re-queue from the after action
//! report when the match ends.
//!
//! All decision logic here is pure so it can be unit tested without X11 or a
//! running game; the driver in `main.rs` only performs the side effects.
//!
//! The opt-in control file `/tmp/cmaim_xp_lobby` doubles as the lobby script:
//! its (optional) content is a whitespace separated list of key steps, each
//! `key[:hold_ms]`. With an empty file the driver taps Space every
//! `requeue_retry_ms`, which is what the pre-script version did.

use std::time::Instant;

/// Key step in a lobby script: one synthesized key, optionally held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyStep {
    /// X keysym (0x0020 = space, 0xff0d = Return, ...).
    pub keysym: u64,
    /// How long to hold the key down before releasing it (ms).
    pub hold_ms: u64,
    /// How long to wait after releasing the key before the next step (ms).
    pub wait_ms: u64,
}

/// Default lobby script: tap Space every 4 s (the pre-script behaviour).
/// `Space` is what the custom-match "Play"/"Start" and the after-action
/// report's "Continue" both accept, so with no script the driver keeps the
/// old periodic-Space requeue.
pub fn default_script() -> Vec<KeyStep> {
    vec![KeyStep {
        keysym: 0x0020,
        hold_ms: 40,
        wait_ms: 4000,
    }]
}

/// Parse a lobby script from the control file's content.
///
/// Grammar: whitespace separated steps, `key[:hold[:wait]]`, where `key` is a
/// keysym name (`space`, `return`, `enter`, `escape`, `tab`, `down`, `up`,
/// `left`, `right`, `pagedown`, `pageup`, `b`, `esc`) or a decimal/hex
/// keysym literal. `hold` and `wait` are milliseconds. An empty/whitespace
/// only script yields [`default_script`]. Unknown tokens are ignored and
/// every value is clamped, so a bad script degrades to a harmless tap.
pub fn parse_script(src: &str) -> Vec<KeyStep> {
    let mut out = Vec::new();
    for tok in src.split_whitespace() {
        if tok.starts_with('#') {
            continue;
        }
        let mut parts = tok.split(':');
        let Some(name) = parts.next() else { continue };
        let Some(keysym) = keysym_by_name(name) else {
            continue;
        };
        let hold_ms = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(40)
            .clamp(0, 2000);
        let wait_ms = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(500)
            .clamp(0, 60_000);
        out.push(KeyStep {
            keysym,
            hold_ms,
            wait_ms,
        });
    }
    if out.is_empty() {
        default_script()
    } else {
        out
    }
}

/// Resolve a keysym name or numeric literal to an X keysym.
pub fn keysym_by_name(name: &str) -> Option<u64> {
    let lower = name.to_ascii_lowercase();
    let known = match lower.as_str() {
        "space" => Some(0x0020),
        "return" | "enter" => Some(0xff0d),
        "escape" | "esc" => Some(0xff1b),
        "tab" => Some(0xff09),
        "backspace" => Some(0xff08),
        "up" => Some(0xff52),
        "down" => Some(0xff54),
        "left" => Some(0xff51),
        "right" => Some(0xff53),
        "pageup" => Some(0xff55),
        "pagedown" => Some(0xff56),
        _ => None,
    };
    if known.is_some() {
        return known;
    }
    // Numeric literal (decimal or 0x hex), e.g. a raw keysym.
    if let Some(hex) = lower.strip_prefix("0x") {
        return u64::from_str_radix(hex, 16).ok().filter(|v| *v > 0);
    }
    lower.parse::<u64>().ok().filter(|v| *v > 0)
}

/// What the driver should do with the lobby script this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScriptActions {
    /// Keysym to press this frame (only on an edge).
    pub press: Option<u64>,
    /// Keysym whose key-up is due this frame.
    pub release: Option<u64>,
}

/// Pure state machine that plays a [`KeyStep`] script in a loop while the
/// game is not in a match: press the key, hold it for `hold_ms`, release it,
/// then wait `wait_ms` before the next step (wrapping at the end).
pub struct LobbyScript {
    steps: Vec<KeyStep>,
    idx: usize,
    /// When the current hold started / when the release is due.
    hold_until: Option<Instant>,
    /// Keysym currently held down (needs a release).
    held: Option<u64>,
    /// When the next step may press.
    next_press: Option<Instant>,
}

impl LobbyScript {
    pub fn new(steps: Vec<KeyStep>) -> Self {
        Self {
            steps,
            idx: 0,
            hold_until: None,
            held: None,
            next_press: None,
        }
    }

    pub fn steps(&self) -> &[KeyStep] {
        &self.steps
    }

    /// Replace the script (control-file content changed) and restart it.
    pub fn set_steps(&mut self, steps: Vec<KeyStep>) {
        if self.steps != steps {
            self.steps = steps;
            self.idx = 0;
            self.hold_until = None;
            self.next_press = None;
            // Keep `held` so the caller releases a key that is still down.
        }
    }

    /// Advance one frame while NOT in a match.
    pub fn step(&mut self, now: Instant) -> ScriptActions {
        let mut acts = ScriptActions::default();
        if let Some(k) = self.held {
            let due = self.hold_until.map(|t| now >= t).unwrap_or(true);
            if due {
                acts.release = Some(k);
                self.held = None;
                let wait = self.steps.get(self.idx).map(|s| s.wait_ms).unwrap_or(500);
                // Schedule the next press from when the hold was *due* to end,
                // not from the frame that noticed: the loop runs far faster
                // than hold_ms and frame jitter must not stretch the script.
                let base = self.hold_until.unwrap_or(now);
                self.hold_until = None;
                self.next_press = Some(base + std::time::Duration::from_millis(wait));
                self.idx = (self.idx + 1) % self.steps.len().max(1);
            }
            return acts;
        }
        let due = self.next_press.map(|t| now >= t).unwrap_or(true);
        if due {
            if let Some(step) = self.steps.get(self.idx).copied() {
                acts.press = Some(step.keysym);
                self.held = Some(step.keysym);
                self.hold_until = Some(now + std::time::Duration::from_millis(step.hold_ms));
            }
        }
        acts
    }

    /// Release any key still held (leaving a match / disabling the lobby).
    pub fn release(&mut self) -> Option<u64> {
        let k = self.held.take();
        self.hold_until = None;
        self.next_press = None;
        self.idx = 0;
        k
    }
}

/// How the player is doing right now (read from memory / state files).
#[derive(Debug, Clone, Copy, Default)]
pub struct WorldView {
    /// A match is in progress (`/tmp/cm_players_state.txt` has players).
    pub in_match: bool,
    /// At least one alive, non-local enemy is known.
    pub enemy_alive: bool,
    /// Crosshair error to the locked target in degrees (x, y).
    pub aim_error_deg: (f32, f32),
    /// Local player is alive (health > 0).
    pub local_alive: bool,
    /// Something is shown that looks like the after action report.
    pub report_open: bool,
}

/// What the driver should do this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Actions {
    /// Hold right mouse (ADS).
    pub hold_ads: bool,
    /// Hold left mouse (fire).
    pub hold_fire: bool,
    /// Tap the requeue/menu button this frame (edge triggered).
    pub tap_requeue: bool,
    /// Press this keysym this frame (edge triggered, from the lobby script).
    pub press: Option<u64>,
    /// Release this keysym this frame (from the lobby script).
    pub release: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Waiting for a match to start (lobby).
    Idle,
    /// In a match, playing.
    Playing,
    /// Match finished; report is up, waiting for the requeue delay.
    Report,
}

pub struct Config {
    /// Hold ADS while playing (needed for the ADS-only aimbot gate).
    pub hold_ads: bool,
    /// Fire automatically when the crosshair is within this many degrees.
    pub fire_tolerance_deg: f32,
    /// Minimum time to hold fire once a burst starts (ms).
    pub burst_ms: u64,
    /// Pause between bursts (ms).
    pub burst_gap_ms: u64,
    /// Wait this long after the report appears before requeueing (ms).
    pub report_wait_ms: u64,
    /// Max time to wait in Idle between requeue attempts (ms).
    pub requeue_retry_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hold_ads: true,
            fire_tolerance_deg: 2.0,
            burst_ms: 120,
            burst_gap_ms: 60,
            report_wait_ms: 1500,
            requeue_retry_ms: 4000,
        }
    }
}

/// Pure state machine for unattended play.
pub struct AutoPlay {
    cfg: Config,
    phase: Phase,
    burst_until: Option<Instant>,
    next_shot: Option<Instant>,
    report_since: Option<Instant>,
    last_requeue: Option<Instant>,
    lobby: LobbyScript,
}

impl AutoPlay {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            phase: Phase::Idle,
            burst_until: None,
            next_shot: None,
            report_since: None,
            last_requeue: None,
            lobby: LobbyScript::new(default_script()),
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Install the lobby script read from the control file. The script is
    /// only played while out of a match; a change restarts it.
    pub fn set_script(&mut self, steps: Vec<KeyStep>) {
        self.lobby.set_steps(steps);
    }

    /// Release a lobby key that is still held (leaving a match or turning the
    /// driver off).
    pub fn release_lobby_key(&mut self) -> Option<u64> {
        self.lobby.release()
    }

    /// Advance one frame. `now` is passed in so tests control time.
    pub fn step(&mut self, view: &WorldView, now: Instant) -> Actions {
        let mut acts = Actions::default();

        if view.report_open {
            if self.phase != Phase::Report {
                self.phase = Phase::Report;
                self.report_since = Some(now);
            }
            // Release inputs while the report is up.
            self.burst_until = None;
            self.next_shot = None;
            // A lobby key must not stay held while the report is up.
            if let Some(k) = self.lobby.release() {
                acts.release = Some(k);
            }
            let waited = self
                .report_since
                .map(|t| now.saturating_duration_since(t).as_millis() as u64)
                .unwrap_or(0);
            if waited >= self.cfg.report_wait_ms
                && self.report_since.is_some()
                && self
                    .last_requeue
                    .map(|t| {
                        now.saturating_duration_since(t).as_millis() as u64
                            >= self.cfg.requeue_retry_ms
                    })
                    .unwrap_or(true)
            {
                acts.tap_requeue = true;
                self.last_requeue = Some(now);
            }
            return acts;
        }

        if view.in_match {
            self.phase = Phase::Playing;
            self.report_since = None;
            // A lobby key must not stay held once the match is running.
            if let Some(k) = self.lobby.release() {
                acts.release = Some(k);
            }
            if self.cfg.hold_ads {
                acts.hold_ads = true;
            }
            if !view.local_alive {
                self.burst_until = None;
                return acts;
            }
            let (ex, ey) = view.aim_error_deg;
            let on_target = ex.is_finite()
                && ey.is_finite()
                && (ex * ex + ey * ey).sqrt() <= self.cfg.fire_tolerance_deg;

            let in_burst = match self.burst_until {
                Some(t) => now < t,
                None => false,
            };
            if in_burst {
                acts.hold_fire = true;
            } else if view.enemy_alive && on_target {
                let can_start = match self.next_shot {
                    Some(t) => now >= t,
                    None => true,
                };
                if can_start {
                    acts.hold_fire = true;
                    self.burst_until =
                        Some(now + std::time::Duration::from_millis(self.cfg.burst_ms));
                }
            }
            if !acts.hold_fire && self.burst_until.is_some() {
                self.burst_until = None;
                self.next_shot =
                    Some(now + std::time::Duration::from_millis(self.cfg.burst_gap_ms));
            }
            return acts;
        }

        // Not in a match and no report: lobby. Play the lobby script (create
        // the private custom lobby, press Start); the default script is the
        // old periodic Space tap.
        self.phase = Phase::Idle;
        self.burst_until = None;
        self.next_shot = None;
        self.report_since = None;
        let sa = self.lobby.step(now);
        acts.press = sa.press;
        acts.release = sa.release;
        acts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn t0() -> Instant {
        Instant::now()
    }

    fn steady(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    fn playing_view() -> WorldView {
        WorldView {
            in_match: true,
            enemy_alive: true,
            aim_error_deg: (0.5, 0.2),
            local_alive: true,
            report_open: false,
        }
    }

    #[test]
    fn holds_ads_and_fires_when_on_target() {
        let base = t0();
        let mut ap = AutoPlay::new(Config::default());
        let a = ap.step(&playing_view(), base);
        assert!(a.hold_ads);
        assert!(a.hold_fire);
        assert_eq!(ap.phase(), Phase::Playing);
    }

    #[test]
    fn does_not_fire_when_off_target() {
        let base = t0();
        let mut ap = AutoPlay::new(Config::default());
        let mut v = playing_view();
        v.aim_error_deg = (10.0, 10.0);
        let a = ap.step(&v, base);
        assert!(a.hold_ads);
        assert!(!a.hold_fire);
    }

    #[test]
    fn burst_is_held_then_gaps() {
        let base = t0();
        let mut ap = AutoPlay::new(Config::default());
        // Start of burst.
        let a = ap.step(&playing_view(), base);
        assert!(a.hold_fire);
        // Mid burst (target still on): still firing.
        let a = ap.step(&playing_view(), steady(base, 50));
        assert!(a.hold_fire);
        // Burst expired and error gone: gap.
        let mut v = playing_view();
        v.aim_error_deg = (20.0, 20.0);
        let a = ap.step(&v, steady(base, 200));
        assert!(!a.hold_fire);
        // During the gap, being back on target must not fire.
        let a = ap.step(&playing_view(), steady(base, 210));
        assert!(!a.hold_fire);
        // After the gap it may fire again.
        let a = ap.step(&playing_view(), steady(base, 300));
        assert!(a.hold_fire);
    }

    #[test]
    fn dead_local_stops_firing() {
        let base = t0();
        let mut ap = AutoPlay::new(Config::default());
        let mut v = playing_view();
        v.local_alive = false;
        let a = ap.step(&v, base);
        assert!(a.hold_ads);
        assert!(!a.hold_fire);
    }

    #[test]
    fn report_waits_then_taps_requeue() {
        let base = t0();
        let mut ap = AutoPlay::new(Config::default());
        let report = WorldView {
            report_open: true,
            ..Default::default()
        };
        let a = ap.step(&report, base);
        assert!(!a.hold_ads && !a.hold_fire && !a.tap_requeue);
        assert_eq!(ap.phase(), Phase::Report);
        // Still inside the wait window.
        let a = ap.step(&report, steady(base, 1000));
        assert!(!a.tap_requeue);
        // After report_wait_ms: taps once.
        let a = ap.step(&report, steady(base, 1600));
        assert!(a.tap_requeue);
        // Then backs off until requeue_retry_ms.
        let a = ap.step(&report, steady(base, 2000));
        assert!(!a.tap_requeue);
        let a = ap.step(&report, steady(base, 6000));
        assert!(a.tap_requeue);
    }

    #[test]
    fn lobby_idle_requeues_periodically() {
        let base = t0();
        let mut ap = AutoPlay::new(Config::default());
        let lobby = WorldView::default();
        // First Idle frame taps space; the release is due after hold_ms.
        let a = ap.step(&lobby, base);
        assert_eq!(a.press, Some(0x0020));
        assert_eq!(a.release, None);
        // The hold (40 ms) has run out: the key goes up.
        let a = ap.step(&lobby, steady(base, 1000));
        assert_eq!(a.release, Some(0x0020));
        assert_eq!(a.press, None);
        // Nothing until wait_ms (4000) after the release moment (1000).
        let a = ap.step(&lobby, steady(base, 2000));
        assert_eq!(a.press, None);
        // Then the next tap.
        let a = ap.step(&lobby, steady(base, 5000));
        assert_eq!(a.press, Some(0x0020));
    }

    #[test]
    fn default_script_taps_space_after_the_hold_then_waits() {
        let base = t0();
        let mut ap = AutoPlay::new(Config::default());
        let lobby = WorldView::default();
        let a = ap.step(&lobby, base);
        assert_eq!(a.press, Some(0x0020));
        assert_eq!(a.release, None);
        // Still holding before hold_ms (40).
        let a = ap.step(&lobby, steady(base, 20));
        assert_eq!(a.release, None);
        // Released once the hold elapsed.
        let a = ap.step(&lobby, steady(base, 40));
        assert_eq!(a.release, Some(0x0020));
        // Nothing until wait_ms (4000) after the release.
        let a = ap.step(&lobby, steady(base, 2000));
        assert_eq!(a.press, None);
        let a = ap.step(&lobby, steady(base, 4040));
        assert_eq!(a.press, Some(0x0020));
    }

    #[test]
    fn script_parse_handles_names_holds_waits_and_junk() {
        let steps =
            parse_script("# comment\nspace:40:4000 down:30:200 return\nbogus 0xff0d:20:100 99:5");
        assert_eq!(steps.len(), 5);
        assert_eq!(steps[0].keysym, 0x0020);
        assert_eq!(steps[0].wait_ms, 4000);
        assert_eq!(steps[1].keysym, 0xff54);
        assert_eq!(steps[1].hold_ms, 30);
        assert_eq!(steps[1].wait_ms, 200);
        // Defaults: hold 40, wait 500.
        assert_eq!(steps[2].keysym, 0xff0d);
        assert_eq!(steps[2].hold_ms, 40);
        assert_eq!(steps[2].wait_ms, 500);
        assert_eq!(steps[3].keysym, 0xff0d);
        assert_eq!(steps[4].keysym, 99);
        // Empty and all-junk scripts fall back to the default tap.
        assert_eq!(parse_script("").len(), 1);
        assert_eq!(parse_script("nope !!!").len(), 1);
    }

    #[test]
    fn script_values_are_clamped() {
        let steps = parse_script("space:999999:999999999");
        assert_eq!(steps[0].hold_ms, 2000);
        assert_eq!(steps[0].wait_ms, 60_000);
    }

    #[test]
    fn lobby_script_steps_and_wraps() {
        let base = t0();
        let mut ls = LobbyScript::new(parse_script("tab:10:100 down:10:100"));
        let a = ls.step(base);
        assert_eq!(a.press, Some(0xff09));
        let a = ls.step(steady(base, 10));
        assert_eq!(a.release, Some(0xff09));
        let a = ls.step(steady(base, 100));
        assert_eq!(a.press, None); // wait starts at release
        let a = ls.step(steady(base, 110));
        assert_eq!(a.press, Some(0xff54));
        let a = ls.step(steady(base, 120));
        assert_eq!(a.release, Some(0xff54));
        // Wraps back to the first step.
        let a = ls.step(steady(base, 220));
        assert_eq!(a.press, Some(0xff09));
    }

    #[test]
    fn changing_the_script_restarts_it_and_release_clears_held_key() {
        let base = t0();
        let mut ls = LobbyScript::new(parse_script("space:100:100 down:10:100"));
        let a = ls.step(base);
        assert_eq!(a.press, Some(0x0020));
        // A changed script resets progress but still reports the held key.
        ls.set_steps(parse_script("return:10:100"));
        assert_eq!(ls.release(), Some(0x0020));
        let a = ls.step(steady(base, 200));
        assert_eq!(a.press, Some(0xff0d));
        // An identical script keeps its progress (no restart): still holding.
        ls.set_steps(parse_script("return:10:100"));
        let a = ls.step(steady(base, 210));
        assert_eq!(a.release, Some(0xff0d));
        // wait_ms (100) after the release at 210: nothing yet at 300.
        let a = ls.step(steady(base, 300));
        assert_eq!(a.press, None);
        let a = ls.step(steady(base, 310));
        assert_eq!(a.press, Some(0xff0d));
    }

    #[test]
    fn a_lobby_key_held_into_a_match_is_released() {
        let base = t0();
        let mut ap = AutoPlay::new(Config::default());
        let lobby = WorldView::default();
        let a = ap.step(&lobby, base);
        assert_eq!(a.press, Some(0x0020));
        // Match starts while the key is still held: it must be released.
        let a = ap.step(&playing_view(), steady(base, 10));
        assert_eq!(a.release, Some(0x0020));
    }

    #[test]
    fn script_only_plays_out_of_a_match() {
        let base = t0();
        let mut ap = AutoPlay::new(Config::default());
        ap.set_script(parse_script("tab:10:100"));
        let a = ap.step(&playing_view(), base);
        assert_eq!(a.press, None);
        assert_eq!(a.release, None);
        // Report phase also plays no lobby key.
        let report = WorldView {
            report_open: true,
            ..Default::default()
        };
        let a = ap.step(&report, steady(base, 10));
        assert_eq!(a.press, None);
    }
}
