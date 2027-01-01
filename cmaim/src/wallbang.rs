//! Wallbang measurement + target visibility policy.
//!
//! The open question is empirical: when cmaim fires at an enemy that is behind
//! geometry (occluded) does the game's server apply damage to that enemy?
//! Combat Master has no penetration/pierce system in its metadata, and damage
//! is server-authoritative (Photon Bolt `TakeDamageEntityEvent`), so the only
//! way to know is to shoot and watch the target's health.
//!
//! `ShotProbe` is the measurement harness: it tracks the target the aimbot is
//! firing at, remembers its health when the burst started, and records the
//! health when the burst ends together with the target's visibility class
//! (in sight vs occluded, from the CHAMS visibility state). A visible target is
//! the positive control: its health must drop for the measurement to mean
//! anything.
//!
//! Everything here is pure so the logic is unit testable without memory reads,
//! X11 or a running game.

/// Visibility of a target as reported by CHAMS (`vis` lines).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// At least one body part is in line of sight from the local camera.
    Visible,
    /// Every body part is behind geometry.
    Occluded,
    /// CHAMS did not publish a state for this player (unknown / no data).
    Unknown,
}

impl Visibility {
    pub fn from_flag(flag: Option<bool>) -> Self {
        match flag {
            Some(true) => Visibility::Visible,
            Some(false) => Visibility::Occluded,
            None => Visibility::Unknown,
        }
    }

    pub fn as_flag(self) -> Option<bool> {
        match self {
            Visibility::Visible => Some(true),
            Visibility::Occluded => Some(false),
            Visibility::Unknown => None,
        }
    }
}

/// Which targets the aimbot is allowed to engage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetPolicy {
    /// Engage enemies regardless of line of sight: the pre-measurement
    /// behaviour, and the setting the wallbang experiment ran under. Now an
    /// explicit opt-in (`allow-occluded`), because shots at an occluded enemy
    /// were measured to deal no damage.
    AllowOccluded,
    /// Default: only engage enemies CHAMS reports as in sight. Occluded
    /// targets are skipped; `Unknown` (CHAMS has no data for this player) is
    /// still engaged, so a missing visibility signal degrades to the old
    /// behaviour instead of disabling the aimbot.
    VisibleOnly,
}

impl TargetPolicy {
    /// Parse `/tmp/cmaim_target_visibility`: `any` / `allow-occluded` / `all`
    /// vs `visible` / `visible-only` / `los`. Unknown text falls back to the
    /// supplied default so a typo can never silently change behaviour.
    pub fn parse(text: Option<&str>, default: TargetPolicy) -> Self {
        let Some(text) = text else { return default };
        match text.trim().to_ascii_lowercase().as_str() {
            "any" | "all" | "allow-occluded" | "allow_occluded" | "wallbang" => {
                TargetPolicy::AllowOccluded
            }
            "visible" | "visible-only" | "visible_only" | "los" => TargetPolicy::VisibleOnly,
            _ => default,
        }
    }

    /// Whether a target with this visibility may be engaged.
    ///
    /// `VisibleOnly` is the measured default: an occluded target is skipped
    /// because firing through geometry was measured to deal no damage. An
    /// `Unknown` target is still allowed — no visibility data means the
    /// signal is missing (e.g. CHAMS not injected), not that the enemy is
    /// behind a wall.
    pub fn allows(self, vis: Visibility) -> bool {
        match self {
            TargetPolicy::AllowOccluded => true,
            TargetPolicy::VisibleOnly => vis != Visibility::Occluded,
        }
    }
}

/// One health observation of the target the aimbot is firing at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShotSample {
    /// PlayerRoot address (stable target identity).
    pub root: u64,
    /// Target `_lastKnowHealth`.
    pub hp: i32,
    /// Visibility class of the target this frame.
    pub vis: Visibility,
}

/// A completed firing window at one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeRecord {
    pub root: u64,
    pub vis: Visibility,
    /// Health when the burst started.
    pub hp_before: i32,
    /// Lowest health seen during the burst.
    pub hp_min: i32,
    /// Health at the last frame of the burst.
    pub hp_last: i32,
    /// Frames the aimbot was firing at this target.
    pub frames: u32,
    /// Wall time the firing window spanned.
    pub ms: u64,
    /// True when the target's visibility class changed during the window
    /// (e.g. it stepped out from behind cover mid-burst). Such a record cannot
    /// be attributed to one visibility class.
    pub vis_flipped: bool,
}

impl ProbeRecord {
    /// Damage actually applied to the target during the burst. Never negative;
    /// a respawn/heal is not damage.
    pub fn damage(&self) -> i32 {
        (self.hp_before - self.hp_min).max(0)
    }

    /// True when the target's health went *up* during the burst, which means
    /// the target respawned or healed and the delta is not a damage reading.
    pub fn respawned(&self) -> bool {
        self.hp_last > self.hp_before
    }

    /// The record answers the wallbang question when it is a *clean* reading:
    /// the target is classifiable (not Unknown), kept the same visibility class
    /// for the whole window, did not respawn, and the burst lasted long enough
    /// to have fired at least one shot.
    pub fn is_conclusive(&self) -> bool {
        self.vis != Visibility::Unknown
            && !self.vis_flipped
            && !self.respawned()
            && self.frames >= 2
    }

    /// One line for the measurement log.
    pub fn line(&self) -> String {
        format!(
            "probe root=0x{:x} vis={} hp_before={} hp_min={} hp_last={} frames={} ms={} damage={} respawned={} vis_flipped={} conclusive={}",
            self.root,
            match self.vis {
                Visibility::Visible => "visible",
                Visibility::Occluded => "occluded",
                Visibility::Unknown => "unknown",
            },
            self.hp_before,
            self.hp_min,
            self.hp_last,
            self.frames,
            self.ms,
            self.damage(),
            self.respawned(),
            self.vis_flipped,
            self.is_conclusive(),
        )
    }
}

#[derive(Debug, Clone)]
struct Window {
    root: u64,
    vis: Visibility,
    hp_before: i32,
    hp_min: i32,
    hp_last: i32,
    frames: u32,
    start_ms: u64,
    last_ms: u64,
    /// Time of the last shot in the burst; the post-burst tail is measured
    /// from here so flickering trigger hold does not hold the window open.
    last_fire_ms: u64,
    /// True once a later observation disagreed with the class the window
    /// opened with; such a window cannot be attributed to one class.
    vis_flipped: bool,
}

impl Window {
    fn finish(self) -> ProbeRecord {
        ProbeRecord {
            root: self.root,
            vis: self.vis,
            hp_before: self.hp_before,
            hp_min: self.hp_min,
            hp_last: self.hp_last,
            frames: self.frames,
            ms: self.last_ms.saturating_sub(self.start_ms),
            vis_flipped: self.vis_flipped,
        }
    }
}

/// Track firing bursts per target and turn them into health-delta records.
#[derive(Debug, Default)]
pub struct ShotProbe {
    active: Option<Window>,
}

/// How long after the last shot a window keeps watching the target's health.
/// Damage is server authoritative and lag compensated, so the health drop
/// arrives a few frames *after* the burst; closing the window on the first
/// non-firing frame would miss every hit (and every kill).
pub const TAIL_MS: u64 = 800;

/// Background-death control.
///
/// Bots fight each other, and every observed health value is 30 while alive, so
/// one bullet is a kill. An enemy dying during a firing window therefore proves
/// nothing on its own — it could be another bot's kill. This counter measures
/// how often enemies die *without* us shooting them, per enemy-second alive, so
/// the targeted kill rate can be compared against that background.
#[derive(Debug, Default)]
pub struct DeathCounter {
    last_hp: std::collections::HashMap<u64, i32>,
    /// Total deaths of enemies that were not the current probe target.
    background_deaths: u32,
    /// Accumulated milliseconds that tracked enemies were alive.
    alive_ms: u64,
    last_ms: Option<u64>,
}

impl DeathCounter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one frame of enemy health readings. `hp` is `(root, health)` for
    /// every non-local enemy, `target` is the player the aimbot is firing at.
    /// Returns true when a *background* enemy (not the fired-at target) died
    /// this frame — on-target deaths belong to the shot probe.
    pub fn step(&mut self, now_ms: u64, hp: &[(u64, i32)], target: Option<u64>) -> bool {
        let dt = self.last_ms.map(|t| now_ms.saturating_sub(t)).unwrap_or(0);
        self.last_ms = Some(now_ms);
        let mut background_died = false;
        for &(root, cur) in hp {
            if cur > 0 {
                // Alive: accumulate alive time, then remember the reading.
                self.alive_ms = self.alive_ms.saturating_add(dt);
            }
            if let Some(&prev) = self.last_hp.get(&root) {
                if prev > 0 && cur <= 0 && target != Some(root) {
                    self.background_deaths += 1;
                    background_died = true;
                }
            }
            self.last_hp.insert(root, cur);
        }
        background_died
    }

    pub fn background_deaths(&self) -> u32 {
        self.background_deaths
    }

    /// Background deaths per enemy-hour alive (0.0 when no time accumulated).
    pub fn background_rate_per_hour(&self) -> f64 {
        if self.alive_ms == 0 {
            return 0.0;
        }
        3_600_000.0 * self.background_deaths as f64 / self.alive_ms as f64
    }

    /// One summary line for the measurement log.
    pub fn summary_line(&self) -> String {
        format!(
            "background deaths={} enemy_alive_ms={} rate_per_enemy_hour={:.2}",
            self.background_deaths,
            self.alive_ms,
            self.background_rate_per_hour()
        )
    }
}

impl ShotProbe {
    pub fn new() -> Self {
        Self::default()
    }

    /// True while a burst window is open.
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Player whose health still needs watching after the burst stopped, if any.
    pub fn pending_root(&self) -> Option<u64> {
        self.active.as_ref().map(|w| w.root)
    }

    /// Advance one frame.
    ///
    /// `firing` is `Some` while the aimbot is actively firing at that target.
    /// `tracked` is the current health reading of [`pending_root`] when no shot
    /// is being taken (used to keep observing after the burst). Returns any
    /// finished records (a burst ending, or several if one ended while another
    /// started on the same frame).
    pub fn step(
        &mut self,
        now_ms: u64,
        firing: Option<ShotSample>,
        tracked: Option<ShotSample>,
    ) -> Vec<ProbeRecord> {
        let mut done = Vec::new();
        if let Some(s) = firing {
            match self.active.as_mut() {
                Some(w) if w.root == s.root => {
                    // Same burst: track the lowest health seen (damage is
                    // cumulative inside a window) and the latest reading.
                    w.hp_min = w.hp_min.min(s.hp);
                    w.hp_last = s.hp;
                    if s.vis != w.vis {
                        w.vis_flipped = true;
                        w.vis = s.vis;
                    }
                    w.frames += 1;
                    w.last_ms = now_ms;
                    w.last_fire_ms = now_ms;
                }
                _ => {
                    // New target (or a burst starting): close the old window.
                    if let Some(old) = self.active.take() {
                        done.push(old.finish());
                    }
                    self.active = Some(Window {
                        root: s.root,
                        vis: s.vis,
                        hp_before: s.hp,
                        hp_min: s.hp,
                        hp_last: s.hp,
                        frames: 1,
                        start_ms: now_ms,
                        last_ms: now_ms,
                        last_fire_ms: now_ms,
                        vis_flipped: false,
                    });
                }
            }
            return done;
        }
        // Not firing: keep the window open for TAIL_MS to catch post-shot damage.
        let Some(w) = self.active.as_mut() else {
            return done;
        };
        if let Some(t) = tracked.filter(|t| t.root == w.root) {
            w.hp_min = w.hp_min.min(t.hp);
            w.hp_last = t.hp;
            w.last_ms = now_ms;
            // Visibility also matters during the tail: a target that walks into
            // the open after the burst stopped must not be scored as an
            // occluded (wallbang) kill — the damage could have been a normal
            // line-of-sight hit.
            if t.vis != w.vis {
                w.vis_flipped = true;
            }
        }
        if now_ms.saturating_sub(w.last_fire_ms) > TAIL_MS {
            if let Some(old) = self.active.take() {
                done.push(old.finish());
            }
        }
        done
    }

    /// Force-close the open window (used on shutdown/shape changes).
    pub fn flush(&mut self) -> Option<ProbeRecord> {
        self.active.take().map(Window::finish)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(root: u64, hp: i32, vis: Visibility) -> ShotSample {
        ShotSample { root, hp, vis }
    }

    #[test]
    fn parses_target_policy_with_safe_fallback() {
        assert_eq!(
            TargetPolicy::parse(Some("any"), TargetPolicy::VisibleOnly),
            TargetPolicy::AllowOccluded
        );
        assert_eq!(
            TargetPolicy::parse(Some(" allow-occluded \n"), TargetPolicy::VisibleOnly),
            TargetPolicy::AllowOccluded
        );
        assert_eq!(
            TargetPolicy::parse(Some("visible-only"), TargetPolicy::AllowOccluded),
            TargetPolicy::VisibleOnly
        );
        assert_eq!(
            TargetPolicy::parse(Some("LOS"), TargetPolicy::AllowOccluded),
            TargetPolicy::VisibleOnly
        );
        // Missing file and garbage both keep the caller's default.
        assert_eq!(
            TargetPolicy::parse(None, TargetPolicy::AllowOccluded),
            TargetPolicy::AllowOccluded
        );
        assert_eq!(
            TargetPolicy::parse(Some("nonsense"), TargetPolicy::VisibleOnly),
            TargetPolicy::VisibleOnly
        );
    }

    #[test]
    fn policy_gates_occluded_and_unknown_targets() {
        assert!(TargetPolicy::AllowOccluded.allows(Visibility::Visible));
        assert!(TargetPolicy::AllowOccluded.allows(Visibility::Occluded));
        assert!(TargetPolicy::AllowOccluded.allows(Visibility::Unknown));
        assert!(TargetPolicy::VisibleOnly.allows(Visibility::Visible));
        // Measured: firing at an occluded enemy deals no damage, so the
        // default skips it.
        assert!(!TargetPolicy::VisibleOnly.allows(Visibility::Occluded));
        // Unknown means CHAMS published no visibility for this player (signal
        // missing, e.g. CHAMS not injected) — that must not disable the aimbot.
        assert!(TargetPolicy::VisibleOnly.allows(Visibility::Unknown));
    }

    #[test]
    fn visibility_round_trips_through_the_chams_flag() {
        assert_eq!(Visibility::from_flag(Some(true)), Visibility::Visible);
        assert_eq!(Visibility::from_flag(Some(false)), Visibility::Occluded);
        assert_eq!(Visibility::from_flag(None), Visibility::Unknown);
        for v in [
            Visibility::Visible,
            Visibility::Occluded,
            Visibility::Unknown,
        ] {
            assert_eq!(Visibility::from_flag(v.as_flag()), v);
        }
    }

    #[test]
    fn probe_records_no_damage_for_an_occluded_target() {
        // Wallbang candidate: occluded, hp stays at 100 for the whole burst and
        // the entire post-burst observation tail.
        let mut p = ShotProbe::new();
        let v = Visibility::Occluded;
        assert!(p.step(0, Some(sample(0xa, 100, v)), None).is_empty());
        assert!(p.is_active());
        assert!(p.step(16, Some(sample(0xa, 100, v)), None).is_empty());
        assert!(p.step(32, Some(sample(0xa, 100, v)), None).is_empty());
        // Burst stops (last shot at t=32); the window stays open for the tail,
        // watching health, and only closes TAIL_MS after that last shot.
        assert!(p.step(48, None, Some(sample(0xa, 100, v))).is_empty());
        assert!(p
            .step(32 + TAIL_MS, None, Some(sample(0xa, 100, v)))
            .is_empty());
        let recs = p.step(32 + TAIL_MS + 1, None, Some(sample(0xa, 100, v)));
        assert_eq!(recs.len(), 1);
        let rec = &recs[0];
        assert_eq!(rec.root, 0xa);
        assert_eq!(rec.vis, Visibility::Occluded);
        assert_eq!(rec.hp_before, 100);
        assert_eq!(rec.damage(), 0);
        assert!(rec.is_conclusive());
        assert!(!p.is_active());
        // Nothing else pending after the record.
        assert!(p.flush().is_none());
    }

    #[test]
    fn probe_catches_damage_that_lands_after_the_burst_stops() {
        // Server-authoritative, lag-compensated damage arrives a few frames
        // after the last shot: the tail must catch the 100 -> 0 kill.
        let mut p = ShotProbe::new();
        let v = Visibility::Visible;
        p.step(0, Some(sample(0xc, 100, v)), None);
        p.step(16, Some(sample(0xc, 100, v)), None);
        // Last shot, then the target dies on a later frame.
        p.step(32, None, Some(sample(0xc, 100, v)));
        p.step(64, None, Some(sample(0xc, 0, v)));
        let recs = p.step(64 + TAIL_MS + 1, None, Some(sample(0xc, 0, v)));
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].damage(), 100);
        assert!(recs[0].is_conclusive());
    }

    #[test]
    fn probe_records_damage_for_a_visible_target() {
        // Positive control: visible target, hp drops during the burst.
        let mut p = ShotProbe::new();
        let v = Visibility::Visible;
        p.step(0, Some(sample(0xb, 100, v)), None);
        p.step(16, Some(sample(0xb, 75, v)), None);
        p.step(32, Some(sample(0xb, 40, v)), None);
        let recs = p.step(48 + TAIL_MS + 1, None, Some(sample(0xb, 40, v)));
        let rec = &recs[0];
        assert_eq!(rec.vis, Visibility::Visible);
        assert_eq!(rec.hp_before, 100);
        assert_eq!(rec.hp_min, 40);
        assert_eq!(rec.hp_last, 40);
        assert_eq!(rec.damage(), 60);
        assert!(rec.is_conclusive());
    }

    #[test]
    fn probe_splits_bursts_when_the_target_switches() {
        let mut p = ShotProbe::new();
        p.step(0, Some(sample(1, 100, Visibility::Occluded)), None);
        p.step(16, Some(sample(1, 100, Visibility::Occluded)), None);
        // Switch to a visible target: the first window closes here.
        let first = p.step(32, Some(sample(2, 60, Visibility::Visible)), None);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].root, 1);
        assert_eq!(first[0].vis, Visibility::Occluded);
        assert_eq!(first[0].damage(), 0);
        assert_eq!(first[0].ms, 16);
        assert!(p.is_active());
        let second = p.step(48, Some(sample(2, 60, Visibility::Visible)), None);
        assert!(second.is_empty());
        let closed = p.step(
            48 + TAIL_MS + 1,
            None,
            Some(sample(2, 60, Visibility::Visible)),
        );
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].root, 2);
        assert_eq!(closed[0].frames, 2);
    }

    #[test]
    fn respawn_inside_a_burst_is_not_reported_as_damage() {
        let mut p = ShotProbe::new();
        let v = Visibility::Occluded;
        p.step(0, Some(sample(3, 0, v)), None);
        p.step(16, Some(sample(3, 100, v)), None); // respawned
        let recs = p.step(32 + TAIL_MS + 1, None, Some(sample(3, 100, v)));
        let rec = &recs[0];
        assert_eq!(rec.damage(), 0);
        assert!(rec.respawned());
        assert!(!rec.is_conclusive());
    }

    #[test]
    fn unknown_visibility_and_single_frame_bursts_are_inconclusive() {
        let mut p = ShotProbe::new();
        // No visibility data from chams at all.
        p.step(0, Some(sample(4, 100, Visibility::Unknown)), None);
        p.step(16, Some(sample(4, 100, Visibility::Unknown)), None);
        let recs = p.step(
            32 + TAIL_MS + 1,
            None,
            Some(sample(4, 100, Visibility::Unknown)),
        );
        assert_eq!(recs[0].vis, Visibility::Unknown);
        assert!(!recs[0].is_conclusive());
        // One-frame blip never proves anything.
        let mut q = ShotProbe::new();
        q.step(0, Some(sample(5, 100, Visibility::Visible)), None);
        let one = q.step(
            16 + TAIL_MS + 1,
            None,
            Some(sample(5, 100, Visibility::Visible)),
        );
        assert_eq!(one[0].frames, 1);
        assert!(!one[0].is_conclusive());
    }

    #[test]
    fn record_line_is_parseable_and_self_describing() {
        let rec = ProbeRecord {
            root: 0x7f8d,
            vis: Visibility::Occluded,
            hp_before: 100,
            hp_min: 100,
            hp_last: 100,
            frames: 12,
            ms: 340,
            vis_flipped: false,
        };
        let line = rec.line();
        assert!(line.starts_with("probe root=0x7f8d vis=occluded "));
        assert!(line.contains("hp_before=100"));
        assert!(line.contains("damage=0"));
        assert!(line.contains("vis_flipped=false"));
        assert!(line.contains("conclusive=true"));
    }

    #[test]
    fn death_counter_separates_target_and_background_deaths() {
        let mut dc = DeathCounter::new();
        // Enemies 1 and 2 alive; we fire at 1.
        assert!(!dc.step(0, &[(1, 30), (2, 30)], Some(1)));
        // On-target deaths are the probe's business, not background churn.
        assert!(!dc.step(100, &[(1, 0), (2, 30)], Some(1)));
        assert_eq!(dc.background_deaths(), 0);
        // Enemy 2 dying while we were firing at 1: background churn.
        assert!(dc.step(200, &[(1, 0), (2, 0)], Some(1)));
        assert_eq!(dc.background_deaths(), 1);
        // Respawn (0 -> 30) is not a death; the next drop is.
        assert!(!dc.step(300, &[(1, 0), (2, 30)], Some(1)));
        assert!(dc.step(400, &[(1, 0), (2, 0)], None));
        assert_eq!(dc.background_deaths(), 2);
        // A first sighting (no previous reading) is never counted as a death.
        assert!(!dc.step(500, &[(3, 0)], None));
        assert_eq!(dc.background_deaths(), 2);
    }

    #[test]
    fn death_counter_reports_a_background_rate() {
        let mut dc = DeathCounter::new();
        dc.step(0, &[(1, 30), (2, 30)], None);
        // 3.6 s of one enemy alive per frame sample => rate per enemy-hour.
        for t in 1..=36 {
            dc.step(t * 100, &[(1, 30), (2, 30)], None);
        }
        assert_eq!(dc.background_deaths(), 0);
        assert_eq!(dc.background_rate_per_hour(), 0.0);
        assert!(dc.summary_line().starts_with("background deaths=0"));
    }

    #[test]
    fn a_target_that_flips_visibility_mid_burst_is_not_attributed_to_one_class() {
        // Target is occluded, then steps into sight while still being shot at.
        let mut p = ShotProbe::new();
        p.step(0, Some(sample(7, 100, Visibility::Occluded)), None);
        p.step(16, Some(sample(7, 100, Visibility::Occluded)), None);
        let recs = p.step(32, Some(sample(7, 100, Visibility::Visible)), None);
        assert!(recs.is_empty());
        let recs = p.step(
            32 + TAIL_MS + 1,
            None,
            Some(sample(7, 100, Visibility::Visible)),
        );
        assert_eq!(recs.len(), 1);
        assert!(recs[0].vis_flipped);
        assert!(!recs[0].is_conclusive());
    }

    #[test]
    fn stepping_into_sight_during_the_tail_is_not_an_occluded_kill() {
        // Occluded during the whole burst, then the target walks into the open
        // and dies. The damage cannot be attributed to an occluded shot.
        let mut p = ShotProbe::new();
        let mut t = 0;
        while t <= 32 {
            p.step(t, Some(sample(9, 30, Visibility::Occluded)), None);
            t += 16;
        }
        let recs = p.step(48, None, Some(sample(9, 30, Visibility::Visible)));
        assert!(recs.is_empty());
        let recs = p.step(
            32 + TAIL_MS + 1,
            None,
            Some(sample(9, 0, Visibility::Visible)),
        );
        assert_eq!(recs.len(), 1);
        assert!(recs[0].vis_flipped);
        assert!(!recs[0].is_conclusive());
    }

    #[test]
    fn the_tail_still_closes_when_the_target_disappears() {
        // Target died and its PlayerRoot vanished: no tracked sample, but the
        // window must still end so the record is written.
        let mut p = ShotProbe::new();
        p.step(0, Some(sample(8, 30, Visibility::Occluded)), None);
        let recs = p.step(TAIL_MS + 1, None, None);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].root, 8);
        assert_eq!(recs[0].damage(), 0);
    }
}
