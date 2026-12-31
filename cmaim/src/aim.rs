//! Pure aimbot math: ADS gating, target selection (closest to crosshair),
//! and relative mouse delta scaling. No memory/X11 access here so it is
//! directly unit-testable.

use cmoverlay::projection::{Camera, Vec3};

#[derive(Debug, Clone, Copy)]
pub struct AimCandidate {
    /// Stable player identity (PlayerRoot address) used to keep a target lock.
    pub id: u64,
    pub aim: Vec3,
    pub alive: bool,
    pub is_local: bool,
}

/// Another candidate must be at least this many degrees closer to the
/// crosshair before the aimbot abandons its currently locked target.
pub const SWITCH_MARGIN_DEG: f32 = 4.0;

/// Only engage while aiming down sights.
pub fn should_engage(ads_percent: f32, min_ads: f32) -> bool {
    ads_percent.is_finite() && ads_percent >= min_ads
}

/// Engage only while the ADS trigger/button is held. Normal ADS requires the
/// game's `_adsPercent` to reach `min_ads`; canted ADS (`canted_active`) also
/// engages while the trigger is held even though it does not raise the camera
/// ADS zoom. Releasing the trigger disengages immediately; canted stance alone
/// (trigger up) never engages.
pub fn should_engage_held(
    ads_percent: f32,
    min_ads: f32,
    trigger_held: bool,
    canted_active: bool,
) -> bool {
    trigger_held && (canted_active || should_engage(ads_percent, min_ads))
}

/// Pick the alive non-local candidate within `fov_deg` whose aim point (chest)
/// has the smallest angle to the camera forward vector (closest to crosshair).
pub fn select_target(cam: &Camera, candidates: &[AimCandidate], fov_deg: f32) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, c) in candidates.iter().enumerate() {
        if c.is_local || !c.alive {
            continue;
        }
        let ang = cam.angle_deg(c.aim);
        if ang <= fov_deg && best.map(|(_, b)| ang < b).unwrap_or(true) {
            best = Some((i, ang));
        }
    }
    best.map(|(i, _)| i)
}

/// Pick a target with hysteresis: keep `locked_id` while it is alive and
/// inside the FOV, unless another candidate is closer by at least
/// `switch_margin_deg`. This prevents mid-snap target switching between two
/// nearby enemies.
pub fn select_target_locked(
    cam: &Camera,
    candidates: &[AimCandidate],
    fov_deg: f32,
    locked_id: Option<u64>,
    switch_margin_deg: f32,
) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    let mut locked: Option<usize> = None;
    for (i, c) in candidates.iter().enumerate() {
        if c.is_local || !c.alive {
            continue;
        }
        let ang = cam.angle_deg(c.aim);
        if ang > fov_deg {
            continue;
        }
        if locked_id == Some(c.id) {
            locked = Some(i);
        }
        if best.map(|(_, b)| ang < b).unwrap_or(true) {
            best = Some((i, ang));
        }
    }
    match (locked, best) {
        (Some(li), Some((bi, ba))) => {
            if bi != li {
                let la = cam.angle_deg(candidates[li].aim);
                if ba + switch_margin_deg.max(0.0) < la {
                    Some(bi)
                } else {
                    Some(li)
                }
            } else {
                Some(li)
            }
        }
        (None, b) => b.map(|(i, _)| i),
        (Some(li), None) => Some(li),
    }
}

/// Rank alive non-local candidates inside `fov_deg` by angle to the crosshair
/// (closest first). Used by the in-game aim debug HUD to show current/next target.
pub fn rank_targets(
    cam: &Camera,
    candidates: &[AimCandidate],
    fov_deg: f32,
) -> Vec<(usize, f32)> {
    let mut ranked: Vec<(usize, f32)> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.is_local && c.alive)
        .map(|(i, c)| (i, cam.angle_deg(c.aim)))
        .filter(|(_, ang)| *ang <= fov_deg)
        .collect();
    ranked.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    ranked
}

fn wrap_deg(d: f32) -> f32 {
    let mut x = d % 360.0;
    if x > 180.0 {
        x -= 360.0;
    } else if x < -180.0 {
        x += 360.0;
    }
    x
}

/// Required (yaw, pitch) change in degrees to aim at `target` from `cam`.
/// Uses the same convention as `Camera::basis`: positive yaw turns right
/// (+X from +Z), positive pitch looks down.
pub fn angle_error(cam: &Camera, target: Vec3) -> (f32, f32) {
    let rel = target.minus(cam.pos);
    let yaw_target = rel.x.atan2(rel.z).to_degrees();
    let flat = (rel.x * rel.x + rel.z * rel.z).sqrt();
    let pitch_target = (-rel.y).atan2(flat).to_degrees();
    let dyaw = wrap_deg(yaw_target - cam.yaw_deg);
    let dpitch = wrap_deg(pitch_target - cam.pitch_deg);
    (dyaw, dpitch)
}

/// Mouse motion for one aim step. `counts_per_deg` is the number of mouse
/// counts that turn the camera by one degree (measured live ~5.7 for this
/// build); `smooth` 0..=1 scales the step.
pub fn mouse_delta(cam: &Camera, target: Vec3, smooth: f32, counts_per_deg: f32) -> (i32, i32) {
    let (dyaw, dpitch) = angle_error(cam, target);
    let s = smooth.clamp(0.0, 1.0);
    let cpd = counts_per_deg.max(0.05);
    let dx = dyaw * cpd * s;
    let dy = dpitch * cpd * s;
    (dx.round() as i32, dy.round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(yaw: f32) -> Camera {
        Camera {
            pos: Vec3::new(0.0, 0.0, 0.0),
            yaw_deg: yaw,
            pitch_deg: 0.0,
            fov_deg: 60.0,
            width: 1600.0,
            height: 900.0,
        }
    }

    #[test]
    fn ads_gate_requires_threshold() {
        assert!(!should_engage(0.0, 0.1));
        assert!(!should_engage(0.09, 0.1));
        assert!(should_engage(0.1, 0.1));
        assert!(should_engage(1.0, 0.1));
        assert!(!should_engage(f32::NAN, 0.1));
    }

    #[test]
    fn ads_gate_requires_ads_trigger_held() {
        // Normal ADS held and zoomed.
        assert!(should_engage_held(1.0, 0.1, true, false));
        // Normal ADS trigger held but not zoomed yet.
        assert!(!should_engage_held(0.05, 0.1, true, false));
        // Canted ADS held (no camera zoom).
        assert!(should_engage_held(0.0, 0.1, true, true));
        // Canted stance idle / trigger released.
        assert!(!should_engage_held(0.0, 0.1, false, true));
        // Released while ADS percent still decaying.
        assert!(!should_engage_held(0.5, 0.1, false, false));
        assert!(!should_engage_held(0.5, 0.1, false, true));
    }

    #[test]
    fn selects_candidate_closest_to_crosshair_within_fov() {
        let c = cam(0.0); // looking +Z
        let cands = [
            AimCandidate {
                id: 1,
                aim: Vec3::new(10.0, 0.0, 10.0),
                alive: true,
                is_local: false,
            }, // 45deg
            AimCandidate {
                id: 2,
                aim: Vec3::new(1.0, 0.0, 10.0),
                alive: true,
                is_local: false,
            }, // ~5.7deg
            AimCandidate {
                id: 3,
                aim: Vec3::new(-2.0, 0.0, 10.0),
                alive: true,
                is_local: false,
            }, // ~11.3deg
        ];
        assert_eq!(select_target(&c, &cands, 25.0), Some(1));
        assert_eq!(select_target(&c, &cands, 5.0), None);
    }

    #[test]
    fn ignores_dead_local_and_behind() {
        let c = cam(0.0);
        let cands = [
            AimCandidate {
                id: 4,
                aim: Vec3::new(0.0, 0.0, 10.0),
                alive: true,
                is_local: true,
            },
            AimCandidate {
                id: 5,
                aim: Vec3::new(0.0, 0.0, 9.0),
                alive: false,
                is_local: false,
            },
            AimCandidate {
                id: 6,
                aim: Vec3::new(0.0, 0.0, -10.0),
                alive: true,
                is_local: false,
            },
            AimCandidate {
                id: 7,
                aim: Vec3::new(1.0, 0.0, 10.0),
                alive: true,
                is_local: false,
            },
        ];
        assert_eq!(select_target(&c, &cands, 45.0), Some(3));
    }

    #[test]
    fn keeps_locked_target_until_margin_or_death() {
        let c = cam(0.0);
        let cands = [
            AimCandidate {
                id: 10,
                aim: Vec3::new(1.7, 0.0, 10.0), // ~9.6 deg
                alive: true,
                is_local: false,
            },
            AimCandidate {
                id: 20,
                aim: Vec3::new(0.5, 0.0, 10.0), // ~2.9 deg, closer to crosshair
                alive: true,
                is_local: false,
            },
        ];
        // Without lock, picks the closer candidate (id 20).
        assert_eq!(select_target(&c, &cands, 25.0), Some(1));
        // With lock on id 10, stays on it if the alternative is only slightly closer.
        let cands_close = [
            AimCandidate {
                id: 10,
                aim: Vec3::new(1.0, 0.0, 10.0), // ~5.7 deg
                alive: true,
                is_local: false,
            },
            AimCandidate {
                id: 20,
                aim: Vec3::new(0.7, 0.0, 10.0), // ~4 deg, only ~1.7 deg closer
                alive: true,
                is_local: false,
            },
        ];
        assert_eq!(
            select_target_locked(&c, &cands_close, 25.0, Some(10), SWITCH_MARGIN_DEG),
            Some(0)
        );
        // Switches when the other candidate is > margin closer.
        let cands_far = [
            AimCandidate {
                id: 10,
                aim: Vec3::new(4.0, 0.0, 10.0), // ~21.8 deg
                alive: true,
                is_local: false,
            },
            AimCandidate {
                id: 20,
                aim: Vec3::new(0.5, 0.0, 10.0), // ~2.9 deg
                alive: true,
                is_local: false,
            },
        ];
        assert_eq!(
            select_target_locked(&c, &cands_far, 25.0, Some(10), SWITCH_MARGIN_DEG),
            Some(1)
        );
        // Dead locked target is dropped.
        let mut dead = cands_far;
        dead[0].alive = false;
        assert_eq!(
            select_target_locked(&c, &dead, 25.0, Some(10), SWITCH_MARGIN_DEG),
            Some(1)
        );
    }

    #[test]
    fn angle_error_matches_camera_convention() {
        let c = cam(0.0);
        let (dy, dp) = angle_error(&c, Vec3::new(0.0, 0.0, 10.0));
        assert!(dy.abs() < 1e-3 && dp.abs() < 1e-3);
        // Target to the right (+X): yaw must increase.
        let (dy, _) = angle_error(&c, Vec3::new(10.0, 0.0, 10.0));
        assert!((dy - 45.0).abs() < 1e-2);
        // Target below (-Y): pitch must increase (look down).
        let (_, dp) = angle_error(&c, Vec3::new(0.0, -10.0, 10.0));
        assert!((dp - 45.0).abs() < 1e-2);
        // Wrap-around: target at yaw -10 when camera yaw 350 => +20.
        let c2 = cam(350.0);
        let (dy, _) = angle_error(&c2, Vec3::new(-1.0, 0.0, 10.0));
        assert!(dy > 0.0 && dy < 180.0);
    }

    #[test]
    fn mouse_delta_scales_angle_error_and_smoothing() {
        let c = cam(0.0);
        let target = Vec3::new(10.0, 5.0, 10.0); // yaw +45, pitch +? (target above => negative pitch)
        let (dyaw, dpitch) = angle_error(&c, target);
        let (dx, dy) = mouse_delta(&c, target, 1.0, 5.7);
        assert_eq!(dx, (dyaw * 5.7).round() as i32);
        assert_eq!(dy, (dpitch * 5.7).round() as i32);
        assert!(dx > 0 && dy < 0);
        let (dx0, dy0) = mouse_delta(&c, target, 0.0, 5.7);
        assert_eq!((dx0, dy0), (0, 0));
    }

    #[test]
    fn rank_targets_sorts_and_filters() {
        let c = cam(0.0);
        let cands = [
            AimCandidate {
                id: 1,
                aim: Vec3::new(4.0, 0.0, 10.0),
                alive: true,
                is_local: false,
            },
            AimCandidate {
                id: 2,
                aim: Vec3::new(0.5, 0.0, 10.0),
                alive: true,
                is_local: false,
            },
            AimCandidate {
                id: 3,
                aim: Vec3::new(0.0, 0.0, 10.0),
                alive: false,
                is_local: false,
            },
            AimCandidate {
                id: 4,
                aim: Vec3::new(0.0, 0.0, 10.0),
                alive: true,
                is_local: true,
            },
        ];
        let ranked = rank_targets(&c, &cands, 25.0);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].0, 1);
        assert_eq!(ranked[1].0, 0);
        assert!(ranked[0].1 < ranked[1].1);
        assert!(rank_targets(&c, &cands, 2.0).is_empty());
    }
}
