//! XP Lobby: unattended private-match farming.
//!
//! A small state machine that drives synthesized input (XTest) so a private
//! custom match with bots can be played without a human: hold ADS, fire when
//! the crosshair is on a target, and (optionally) re-queue from the after
//! action report when the match ends.
//!
//! All decision logic here is pure so it can be unit tested without X11 or a
//! running game; the driver in `main.rs` only performs the side effects.

use std::time::Instant;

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
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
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

        // Not in a match and no report: lobby. Retry a requeue tap periodically.
        self.phase = Phase::Idle;
        self.burst_until = None;
        self.next_shot = None;
        self.report_since = None;
        let due = self
            .last_requeue
            .map(|t| {
                now.saturating_duration_since(t).as_millis() as u64 >= self.cfg.requeue_retry_ms
            })
            .unwrap_or(true);
        if due {
            acts.tap_requeue = true;
            self.last_requeue = Some(now);
        }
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
        let a = ap.step(&lobby, base);
        assert!(a.tap_requeue);
        let a = ap.step(&lobby, steady(base, 1000));
        assert!(!a.tap_requeue);
        let a = ap.step(&lobby, steady(base, 4100));
        assert!(a.tap_requeue);
    }
}
