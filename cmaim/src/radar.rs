//! Pure 2D radar projection: rotates around the local player with the camera
//! yaw so "up" on the radar is where the player is looking. No X11/overlay
//! dependency here so the math is directly unit-testable.

use cmoverlay::projection::Vec3;

/// Maximum world distance represented by the radar radius (metres).
pub const RADAR_RANGE_M: f32 = 60.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadarPoint {
    pub x: f32,
    pub y: f32,
    pub distance: f32,
    /// True when the enemy is beyond range and clamped to the radar rim.
    pub clamped: bool,
}

/// Project an enemy position onto the radar screen rectangle.
/// `(cx, cy)` is the radar centre, `radius` its circle radius in pixels.
pub fn project(
    local: Vec3,
    enemy: Vec3,
    yaw_deg: f32,
    cx: f32,
    cy: f32,
    radius: f32,
    range_m: f32,
) -> Option<RadarPoint> {
    if !local.x.is_finite()
        || !local.z.is_finite()
        || !enemy.x.is_finite()
        || !enemy.z.is_finite()
        || !yaw_deg.is_finite()
        || !radius.is_finite()
        || radius <= 0.0
    {
        return None;
    }
    let range = range_m.max(0.1);
    let yaw = yaw_deg.to_radians();
    let (sy, cyw) = (yaw.sin(), yaw.cos());
    let dx = enemy.x - local.x;
    let dz = enemy.z - local.z;
    let distance = (dx * dx + dz * dz).sqrt();
    // Camera yaw 0 looks +Z; right = (cos yaw, -sin yaw), forward = (sin yaw, cos yaw).
    let forward = dx * sy + dz * cyw;
    let right = dx * cyw - dz * sy;
    let scale = radius / range;
    let mut px = right * scale;
    let mut py = -forward * scale;
    let r = (px * px + py * py).sqrt();
    let mut clamped = false;
    if r > radius {
        let f = radius / r;
        px *= f;
        py *= f;
        clamped = true;
    }
    Some(RadarPoint {
        x: cx + px,
        y: cy + py,
        distance,
        clamped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: f32, z: f32) -> Vec3 {
        Vec3::new(x, 0.0, z)
    }

    #[test]
    fn yaw_zero_looks_up_positive_z() {
        let p =
            project(v(0.0, 0.0), v(0.0, 10.0), 0.0, 100.0, 100.0, 80.0, 40.0).expect("projected");
        assert!((p.x - 100.0).abs() < 1e-3);
        assert!((p.y - 80.0).abs() < 1e-3); // 10 m at 2 px/m up
        assert!((p.distance - 10.0).abs() < 1e-3);
        assert!(!p.clamped);
    }

    #[test]
    fn positive_x_is_right_when_looking_positive_z() {
        let p =
            project(v(0.0, 0.0), v(10.0, 0.0), 0.0, 100.0, 100.0, 80.0, 40.0).expect("projected");
        assert!((p.x - 120.0).abs() < 1e-3);
        assert!((p.y - 100.0).abs() < 1e-3);
    }

    #[test]
    fn radar_rotates_with_camera_yaw() {
        // Looking +X (yaw 90): +X is up; +Z is to the left (right = -Z).
        let up =
            project(v(0.0, 0.0), v(10.0, 0.0), 90.0, 100.0, 100.0, 80.0, 40.0).expect("projected");
        assert!((up.x - 100.0).abs() < 1e-3 && (up.y - 80.0).abs() < 1e-3);
        let left =
            project(v(0.0, 0.0), v(0.0, 10.0), 90.0, 100.0, 100.0, 80.0, 40.0).expect("projected");
        assert!((left.x - 80.0).abs() < 1e-3 && (left.y - 100.0).abs() < 1e-3);
    }

    #[test]
    fn far_targets_clamp_to_rim_in_correct_direction() {
        let p =
            project(v(0.0, 0.0), v(0.0, 1000.0), 0.0, 100.0, 100.0, 80.0, 40.0).expect("projected");
        assert!(p.clamped);
        assert!((p.x - 100.0).abs() < 1e-3);
        assert!((p.y - 20.0).abs() < 1e-3);
        assert!((p.distance - 1000.0).abs() < 1e-3);
    }

    #[test]
    fn rejects_nonfinite_inputs() {
        assert!(project(
            Vec3::new(f32::NAN, 0.0, 0.0),
            v(0.0, 1.0),
            0.0,
            0.0,
            0.0,
            10.0,
            10.0
        )
        .is_none());
        assert!(project(v(0.0, 0.0), v(0.0, 1.0), 0.0, 0.0, 0.0, 0.0, 10.0).is_none());
    }
}
