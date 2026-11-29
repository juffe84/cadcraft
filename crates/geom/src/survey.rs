//! Baseline, orthogonal (rectangular), and polar (radial) surveying calculations.
//!
//! Coordinates follow the surveying convention where `x` is Northing (+N), `y` is Easting (+E),
//! and `z` is elevation. Azimuths are measured clockwise from North (`+x`), in `[0, 360)` degrees
//! or `[0, 400)` gons. Use [`SurveyPoint::from_world`] and [`SurveyPoint::to_world`] to convert
//! between CADCraft world coordinates (`x = East, y = North, z = Elevation`) and surveying
//! coordinates.

use crate::{EPS, TAU, Vec3, norm_angle};

/// A 3D point in surveying coordinates (`x = North`, `y = East`, `z = Elevation`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurveyPoint {
    /// Northing (Pohjoinen).
    pub x: f64,
    /// Easting (Itä).
    pub y: f64,
    /// Elevation (Korkeus).
    pub z: f64,
}

impl SurveyPoint {
    /// Create a surveying point from `(x = North, y = East, z = Elevation)`.
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    /// Convert from CADCraft world coordinates (`x = East, y = North, z = Elevation`).
    pub const fn from_world(p: Vec3) -> Self {
        Self { x: p.y, y: p.x, z: p.z }
    }

    /// Convert to CADCraft world coordinates (`x = East, y = North, z = Elevation`).
    pub const fn to_world(self) -> Vec3 {
        Vec3::new(self.y, self.x, self.z)
    }
}

/// A reference line defined by two surveying points `p1` (start) and `p2` (end).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Baseline {
    pub p1: SurveyPoint,
    pub p2: SurveyPoint,
}

/// Editable / lockable calculation parameter in baseline and polar surveying.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurveyParam {
    /// Longitudinal station distance along `P1 -> P2`.
    A,
    /// Perpendicular offset from `P1 -> P2` (`-` left, `+` right).
    B,
    /// Horizontal distance from `P1`.
    Dist2d,
    /// 3D slope distance from `P1`.
    Dist3d,
    /// Azimuth from `P1` in degrees (`[0, 360)` clockwise from North).
    AzimuthDeg,
    /// Azimuth from `P1` in gons (`[0, 400)` clockwise from North).
    AzimuthGon,
    /// Signed angle relative to `P1 -> P2` in degrees (`(-180, 180]`, `+` right).
    RelAngleDeg,
    /// Grade from `P1` in percent (`dz / dist_2d * 100`).
    SlopePct,
    /// Elevation difference `P.z - P1.z`.
    DzP1,
    /// Elevation difference from the 3D baseline `P1 -> P2` at station `A`.
    DzLine,
}

/// Complete orthogonal and polar calculation result for a point relative to a [`Baseline`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurveyResult {
    pub point: SurveyPoint,
    /// Longitudinal distance along `P1 -> P2` from `P1`.
    pub a: f64,
    /// Perpendicular offset from `P1 -> P2` (`-` left, `+` right).
    pub b: f64,
    /// Elevation difference `P.z - P1.z`.
    pub dz_p1: f64,
    /// Elevation difference relative to the interpolated 3D baseline at station `A`.
    pub dz_line: f64,
    /// Horizontal distance from `P1` to `P`.
    pub dist_2d: f64,
    /// 3D slope distance from `P1` to `P`.
    pub dist_3d: f64,
    /// Azimuth from `P1` to `P` in degrees (`[0, 360)` clockwise from North).
    pub azimuth_deg: f64,
    /// Azimuth from `P1` to `P` in gons (`[0, 400)` clockwise from North).
    pub azimuth_gon: f64,
    /// Signed angle relative to `P1 -> P2` in degrees (`(-180, 180]`, `+` right).
    pub rel_angle_deg: f64,
    /// Slope from `P1` to `P` in percent.
    pub slope_pct: f64,
    /// `true` when `a` lies outside `[-a_tolerance, baseline_length + a_tolerance]`.
    pub a_overrun: bool,
    /// Distance outside `[0, baseline_length]` (`0.0` when inside the segment).
    pub a_overrun_amount: f64,
}

impl Baseline {
    /// Create a new baseline from `p1` and `p2`.
    pub const fn new(p1: SurveyPoint, p2: SurveyPoint) -> Self {
        Self { p1, p2 }
    }

    /// Create a baseline from CADCraft world coordinates.
    pub const fn from_world(p1: Vec3, p2: Vec3) -> Self {
        Self {
            p1: SurveyPoint::from_world(p1),
            p2: SurveyPoint::from_world(p2),
        }
    }

    /// Horizontal length of `P1 -> P2`.
    pub fn length_2d(&self) -> f64 {
        (self.p2.x - self.p1.x).hypot(self.p2.y - self.p1.y)
    }

    /// 3D length of `P1 -> P2`.
    pub fn length_3d(&self) -> f64 {
        let dx = self.p2.x - self.p1.x;
        let dy = self.p2.y - self.p1.y;
        let dz = self.p2.z - self.p1.z;
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    /// Azimuth of `P1 -> P2` in radians `[0, 2π)` clockwise from North (`+x`).
    /// Returns `None` if `P1` and `P2` coincide in plan.
    pub fn azimuth_rad(&self) -> Option<f64> {
        let dx = self.p2.x - self.p1.x;
        let dy = self.p2.y - self.p1.y;
        if dx.hypot(dy) <= EPS {
            return None;
        }
        Some(norm_angle(dy.atan2(dx)))
    }

    /// Azimuth of `P1 -> P2` in degrees `[0, 360)`.
    pub fn azimuth_deg(&self) -> Option<f64> {
        self.azimuth_rad().map(f64::to_degrees)
    }

    /// Azimuth of `P1 -> P2` in gons `[0, 400)`.
    pub fn azimuth_gon(&self) -> Option<f64> {
        self.azimuth_deg().map(|d| d * 400.0 / 360.0)
    }

    /// Baseline grade in percent (`(p2.z - p1.z) / length_2d * 100`).
    pub fn slope_pct(&self) -> Option<f64> {
        let len = self.length_2d();
        if len <= EPS {
            return None;
        }
        Some((self.p2.z - self.p1.z) / len * 100.0)
    }

    /// Point on the 3D baseline at longitudinal distance `a` from `P1`.
    pub fn point_at_station(&self, a: f64) -> Option<SurveyPoint> {
        let len = self.length_2d();
        if len <= EPS {
            return None;
        }
        let t = a / len;
        Some(SurveyPoint::new(
            self.p1.x + (self.p2.x - self.p1.x) * t,
            self.p1.y + (self.p2.y - self.p1.y) * t,
            self.p1.z + (self.p2.z - self.p1.z) * t,
        ))
    }

    /// Compute orthogonal (`A`, `B`, `dZ`) and polar (`D2D`, `D3D`, `Az`, `slope`) parameters
    /// for `point`. Returns `None` if `P1` and `P2` coincide in plan.
    pub fn measure(&self, point: SurveyPoint, a_tolerance: f64) -> Option<SurveyResult> {
        let az = self.azimuth_rad()?;
        let len = self.length_2d();
        let (sin_az, cos_az) = az.sin_cos();

        let dx = point.x - self.p1.x;
        let dy = point.y - self.p1.y;

        let a = dx * cos_az + dy * sin_az;
        let b = -dx * sin_az + dy * cos_az;

        let dz_p1 = point.z - self.p1.z;
        let z_line = self.p1.z + (self.p2.z - self.p1.z) * (a / len);
        let dz_line = point.z - z_line;

        let dist_2d = dx.hypot(dy);
        let dist_3d = (dx * dx + dy * dy + dz_p1 * dz_p1).sqrt();

        let (azimuth_deg, rel_angle_deg) = if dist_2d <= EPS {
            (az.to_degrees(), 0.0)
        } else {
            let pt_az = norm_angle(dy.atan2(dx));
            let rel = signed_angle_rad(pt_az - az).to_degrees();
            (pt_az.to_degrees(), rel)
        };
        let azimuth_gon = azimuth_deg * 400.0 / 360.0;
        let slope_pct = if dist_2d > EPS { dz_p1 / dist_2d * 100.0 } else { 0.0 };

        let tol = a_tolerance.max(0.0);
        let a_overrun = a < -tol || a > len + tol;
        let a_overrun_amount = if a < 0.0 {
            -a
        } else if a > len {
            a - len
        } else {
            0.0
        };

        Some(SurveyResult {
            point,
            a,
            b,
            dz_p1,
            dz_line,
            dist_2d,
            dist_3d,
            azimuth_deg,
            azimuth_gon,
            rel_angle_deg,
            slope_pct,
            a_overrun,
            a_overrun_amount,
        })
    }

    /// Compute a surveying point from orthogonal `(a, b, z)`.
    pub fn from_rect(&self, a: f64, b: f64, z: f64) -> Option<SurveyPoint> {
        let az = self.azimuth_rad()?;
        let (sin_az, cos_az) = az.sin_cos();
        Some(SurveyPoint::new(
            self.p1.x + a * cos_az - b * sin_az,
            self.p1.y + a * sin_az + b * cos_az,
            z,
        ))
    }

    /// Compute a surveying point from polar `(azimuth_deg, dist_2d, z)` relative to `P1`.
    pub fn from_polar_deg(&self, azimuth_deg: f64, dist_2d: f64, z: f64) -> SurveyPoint {
        let (sin_az, cos_az) = azimuth_deg.to_radians().sin_cos();
        SurveyPoint::new(
            self.p1.x + dist_2d * cos_az,
            self.p1.y + dist_2d * sin_az,
            z,
        )
    }

    /// Compute a surveying point by editing one parameter on `current`, optionally keeping `Z`
    /// locked (`lock_z`) and/or keeping one other parameter locked (`locked`).
    pub fn apply_edit(
        &self,
        current: SurveyPoint,
        edit: (SurveyParam, f64),
        lock_z: Option<f64>,
        locked: Option<SurveyParam>,
        a_tolerance: f64,
    ) -> Result<SurveyResult, &'static str> {
        let prev = self.measure(current, a_tolerance).ok_or("Baseline points P1 and P2 coincide in plan")?;
        let base_az = self.azimuth_deg().ok_or("Baseline points P1 and P2 coincide in plan")?;

        let (param, value) = edit;
        if !value.is_finite() {
            return Err("Edited parameter value must be finite");
        }

        let mut next = match param {
            SurveyParam::A => self.from_rect(value, prev.b, current.z).ok_or("Invalid baseline")?,
            SurveyParam::B => self.from_rect(prev.a, value, current.z).ok_or("Invalid baseline")?,
            SurveyParam::Dist2d => {
                if value < 0.0 {
                    return Err("Horizontal distance cannot be negative");
                }
                self.from_polar_deg(prev.azimuth_deg, value, current.z)
            }
            SurveyParam::Dist3d => {
                if value < 0.0 {
                    return Err("3D distance cannot be negative");
                }
                let dz = current.z - self.p1.z;
                if value < dz.abs() {
                    return Err("3D distance cannot be smaller than |dZ|");
                }
                let d2d = (value * value - dz * dz).sqrt();
                self.from_polar_deg(prev.azimuth_deg, d2d, current.z)
            }
            SurveyParam::AzimuthDeg => self.from_polar_deg(value, prev.dist_2d, current.z),
            SurveyParam::AzimuthGon => self.from_polar_deg(value * 360.0 / 400.0, prev.dist_2d, current.z),
            SurveyParam::RelAngleDeg => self.from_polar_deg(base_az + value, prev.dist_2d, current.z),
            SurveyParam::SlopePct => {
                let z = self.p1.z + prev.dist_2d * value / 100.0;
                SurveyPoint::new(current.x, current.y, z)
            }
            SurveyParam::DzP1 => SurveyPoint::new(current.x, current.y, self.p1.z + value),
            SurveyParam::DzLine => {
                let line_pt = self.point_at_station(prev.a).ok_or("Invalid baseline")?;
                SurveyPoint::new(current.x, current.y, line_pt.z + value)
            }
        };

        if let Some(z_val) = lock_z {
            next.z = z_val;
        }

        if let Some(lock_param) = locked
            && lock_param != param
        {
            let mid = self.measure(next, a_tolerance).ok_or("Invalid baseline")?;
            next = apply_locked_param(self, base_az, prev, mid, lock_param)?;
            if let Some(z_val) = lock_z {
                next.z = z_val;
            }
        }

        self.measure(next, a_tolerance).ok_or("Invalid baseline")
    }
}

fn apply_locked_param(
    baseline: &Baseline,
    base_az: f64,
    prev: SurveyResult,
    mid: SurveyResult,
    lock_param: SurveyParam,
) -> Result<SurveyPoint, &'static str> {
    match lock_param {
        SurveyParam::A => {
            let rel_rad = mid.rel_angle_deg.to_radians();
            let cos_r = rel_rad.cos();
            if cos_r.abs() > EPS && (mid.b - prev.b).abs() > EPS {
                let b = prev.a * rel_rad.tan();
                baseline.from_rect(prev.a, b, mid.point.z).ok_or("Invalid baseline")
            } else {
                baseline.from_rect(prev.a, mid.b, mid.point.z).ok_or("Invalid baseline")
            }
        }
        SurveyParam::B => {
            let rel_rad = mid.rel_angle_deg.to_radians();
            let sin_r = rel_rad.sin();
            if sin_r.abs() > EPS && (mid.a - prev.a).abs() > EPS {
                let a = prev.b / rel_rad.tan();
                baseline.from_rect(a, prev.b, mid.point.z).ok_or("Invalid baseline")
            } else {
                baseline.from_rect(mid.a, prev.b, mid.point.z).ok_or("Invalid baseline")
            }
        }
        SurveyParam::Dist2d => Ok(baseline.from_polar_deg(mid.azimuth_deg, prev.dist_2d, mid.point.z)),
        SurveyParam::Dist3d => {
            let dz = mid.point.z - baseline.p1.z;
            if prev.dist_3d < dz.abs() {
                return Err("Locked 3D distance is smaller than new |dZ|");
            }
            let d2d = (prev.dist_3d * prev.dist_3d - dz * dz).sqrt();
            Ok(baseline.from_polar_deg(mid.azimuth_deg, d2d, mid.point.z))
        }
        SurveyParam::AzimuthDeg => Ok(baseline.from_polar_deg(prev.azimuth_deg, mid.dist_2d, mid.point.z)),
        SurveyParam::AzimuthGon => Ok(baseline.from_polar_deg(prev.azimuth_gon * 360.0 / 400.0, mid.dist_2d, mid.point.z)),
        SurveyParam::RelAngleDeg => Ok(baseline.from_polar_deg(base_az + prev.rel_angle_deg, mid.dist_2d, mid.point.z)),
        SurveyParam::SlopePct => {
            let z = baseline.p1.z + mid.dist_2d * prev.slope_pct / 100.0;
            Ok(SurveyPoint::new(mid.point.x, mid.point.y, z))
        }
        SurveyParam::DzP1 => Ok(SurveyPoint::new(mid.point.x, mid.point.y, baseline.p1.z + prev.dz_p1)),
        SurveyParam::DzLine => {
            let line_pt = baseline.point_at_station(mid.a).ok_or("Invalid baseline")?;
            Ok(SurveyPoint::new(mid.point.x, mid.point.y, line_pt.z + prev.dz_line))
        }
    }
}

/// Normalize an angle difference to `(-π, π]`.
fn signed_angle_rad(a: f64) -> f64 {
    let mut r = norm_angle(a);
    if r > std::f64::consts::PI {
        r -= TAU;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn forward_and_inverse_orthogonal_east_baseline() {
        // Baseline from (N=100, E=200, Z=10) heading due East (Az = 90 deg) for 50 m.
        let base = Baseline::new(SurveyPoint::new(100.0, 200.0, 10.0), SurveyPoint::new(100.0, 250.0, 12.0));
        assert!(approx(base.length_2d(), 50.0));
        assert!(base.azimuth_deg().is_some_and(|az| approx(az, 90.0)));
        assert!(base.azimuth_gon().is_some_and(|az| approx(az, 100.0)));

        // Point 20 m along the line and 5 m to the right (South: N = 95, E = 220, Z = 11.5).
        let pt = SurveyPoint::new(95.0, 220.0, 11.5);
        let res = base.measure(pt, 0.0);
        assert!(res.is_some());
        if let Some(r) = res {
            assert!(approx(r.a, 20.0));
            assert!(approx(r.b, 5.0));
            assert!(approx(r.dz_p1, 1.5));
            // At A=20/50 = 0.4, baseline Z = 10 + 0.4*2 = 10.8 -> dz_line = 0.7
            assert!(approx(r.dz_line, 0.7));
            assert!(!r.a_overrun);

            // Round-trip back from (A, B, Z)
            let rt = base.from_rect(r.a, r.b, r.point.z);
            assert!(rt.is_some_and(|p| approx(p.x, pt.x) && approx(p.y, pt.y) && approx(p.z, pt.z)));
        }
    }

    #[test]
    fn a_overrun_detects_outside_segment() {
        let base = Baseline::new(SurveyPoint::new(0.0, 0.0, 0.0), SurveyPoint::new(10.0, 0.0, 0.0));
        let past_end = SurveyPoint::new(12.5, 0.0, 0.0);
        let within_tol = base.measure(past_end, 3.0);
        let over_tol = base.measure(past_end, 2.0);
        assert!(within_tol.is_some_and(|r| !r.a_overrun && approx(r.a_overrun_amount, 2.5)));
        assert!(over_tol.is_some_and(|r| r.a_overrun && approx(r.a_overrun_amount, 2.5)));
    }

    #[test]
    fn apply_edit_with_locked_z_and_locked_param() {
        let base = Baseline::new(SurveyPoint::new(0.0, 0.0, 10.0), SurveyPoint::new(100.0, 0.0, 10.0));
        let start = SurveyPoint::new(20.0, 10.0, 15.0);

        // Edit B to 20.0 while Z is locked to 15.0 and Dist2d is locked
        let prev_d2d = 20.0_f64.hypot(10.0);
        let res = base.apply_edit(start, (SurveyParam::B, 20.0), Some(15.0), Some(SurveyParam::Dist2d), 0.0);
        assert!(res.is_ok());
        if let Ok(r) = res {
            assert!(approx(r.point.z, 15.0));
            assert!(approx(r.dist_2d, prev_d2d));
        }
    }

    #[test]
    fn world_coordinate_round_trip() {
        let w = Vec3::new(500.0, 6800.0, 42.5); // East=500, North=6800
        let sp = SurveyPoint::from_world(w);
        assert!(approx(sp.x, 6800.0));
        assert!(approx(sp.y, 500.0));
        assert!(approx(sp.z, 42.5));
        assert_eq!(sp.to_world(), w);
    }
}
