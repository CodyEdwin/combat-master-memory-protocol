//! World-to-screen projection using the local player's camera orientation.
//!
//! Combat Master uses Unity Euler angles: `CameraController._previousWorldRotation`
//! is a Vector3 { x = pitch degrees, y = yaw degrees, z = roll }. For a standard
//! Unity FPS camera, positive pitch looks down. Projection is done with a
//! pinhole model: horizontal FOV is derived from the vertical FOV (`_lastCameraFov`,
//! default 60) and the screen aspect ratio.

#[derive(Debug, Clone, Copy)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
    pub fn minus(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
    pub fn dot(self, o: Vec3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Camera {
    pub pos: Vec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub fov_deg: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenPoint {
    pub x: f32,
    pub y: f32,
    pub depth: f32,
}

impl Camera {
    /// Camera basis vectors (right, up, forward) in world space.
    pub fn basis(&self) -> (Vec3, Vec3, Vec3) {
        let yaw = self.yaw_deg.to_radians();
        let pitch = self.pitch_deg.to_radians();
        // Unity: +Z forward, +X right, +Y up. Positive pitch rotates view down.
        let cy = yaw.cos();
        let sy = yaw.sin();
        let cp = pitch.cos();
        let sp = pitch.sin();
        let forward = Vec3::new(sy * cp, -sp, cy * cp);
        let right = Vec3::new(cy, 0.0, -sy);
        let up = Vec3::new(sy * sp, cp, cy * sp);
        (right, up, forward)
    }

    /// Project a world point to screen pixels. Returns None if behind the camera.
    pub fn project(&self, world: Vec3) -> Option<ScreenPoint> {
        let (right, up, forward) = self.basis();
        let rel = world.minus(self.pos);
        let z = rel.dot(forward);
        if z <= 0.05 {
            return None;
        }
        let x = rel.dot(right);
        let y = rel.dot(up);
        let fov_v = self.fov_deg.clamp(20.0, 150.0).to_radians();
        let f = 1.0 / (fov_v * 0.5).tan();
        let nx = (x / z) * f;
        let ny = (y / z) * f;
        let aspect = self.width / self.height.max(1.0);
        let px = (nx / aspect + 1.0) * 0.5 * self.width;
        // Native screen y grows downward; world up is +.
        let py = (1.0 - (ny + 1.0) * 0.5) * self.height;
        Some(ScreenPoint {
            x: px,
            y: py,
            depth: z,
        })
    }

    /// Angle (degrees) between the camera forward vector and a world point.
    pub fn angle_deg(&self, world: Vec3) -> f32 {
        let (_, _, forward) = self.basis();
        let dir = world.minus(self.pos);
        let len = dir.length();
        if len < 1e-4 {
            return 0.0;
        }
        let cos = (dir.dot(forward) / len).clamp(-1.0, 1.0);
        cos.acos().to_degrees()
    }
}

/// Height offset from `PlayerRoot` position to the aim point. Live evidence:
/// `_lastMyPositionSpectatorHeard` is reported at eye/head height (~1.54 m above
/// the floor), not at the feet, so the aim point is the root position itself.
pub const AIM_HEIGHT: f32 = 0.0;
/// Player eye height above the feet (root y = floor y + EYE_HEIGHT).
pub const EYE_HEIGHT: f32 = 1.54;
/// Extra height above the eye to cover the top of the head for ESP boxes.
pub const HEAD_TOP: f32 = 0.02;
/// `CameraController._targetPos.y` sits below the real eye/camera height;
/// live silhouette alignment against chams models measured ~0.93 m higher.
pub const CAMERA_Y_OFFSET: f32 = 0.93;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaw_zero_looks_down_positive_z() {
        let cam = Camera {
            pos: Vec3::new(0.0, 0.0, 0.0),
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            fov_deg: 90.0,
            width: 1600.0,
            height: 900.0,
        };
        let (_, _, f) = cam.basis();
        assert!((f.x).abs() < 1e-5 && (f.y).abs() < 1e-5 && (f.z - 1.0).abs() < 1e-5);
        let p = cam.project(Vec3::new(0.0, 0.0, 10.0)).unwrap();
        assert!((p.x - 800.0).abs() < 1.0);
        assert!((p.y - 450.0).abs() < 1.0);
    }

    #[test]
    fn yaw_90_looks_down_positive_x() {
        let cam = Camera {
            pos: Vec3::new(0.0, 0.0, 0.0),
            yaw_deg: 90.0,
            pitch_deg: 0.0,
            fov_deg: 90.0,
            width: 1600.0,
            height: 900.0,
        };
        let (_, _, f) = cam.basis();
        assert!((f.x - 1.0).abs() < 1e-4);
        assert!(cam.project(Vec3::new(10.0, 0.0, 0.0)).is_some());
        assert!(cam.project(Vec3::new(0.0, 0.0, 10.0)).is_none());
    }

    #[test]
    fn positive_pitch_looks_down() {
        let cam = Camera {
            pos: Vec3::new(0.0, 0.0, 0.0),
            yaw_deg: 0.0,
            pitch_deg: 30.0,
            fov_deg: 90.0,
            width: 1600.0,
            height: 900.0,
        };
        let (_, _, f) = cam.basis();
        assert!(f.y < 0.0);
        // A point 30 degrees below the horizon projects to the center.
        let target = Vec3::new(0.0, -10.0 * (30f32.to_radians()).tan(), 10.0);
        let p = cam.project(target).unwrap();
        assert!((p.x - 800.0).abs() < 1.0);
        assert!((p.y - 450.0).abs() < 1.0);
    }

    #[test]
    fn angle_matches_direction() {
        let cam = Camera {
            pos: Vec3::new(0.0, 0.0, 0.0),
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            fov_deg: 60.0,
            width: 1600.0,
            height: 900.0,
        };
        assert!((cam.angle_deg(Vec3::new(0.0, 0.0, 10.0))).abs() < 1e-3);
        assert!((cam.angle_deg(Vec3::new(10.0, 0.0, 0.0)) - 90.0).abs() < 1e-3);
    }
}
