//! Square pile geometry and point-cloud fitting. The detector works in units of
//! the supplied width so that its fit is independent of drawing units.

mod color;
mod fit;
mod samples;

use crate::{Vec2, Vec3};

/// The endpoint held fixed when tilting a pile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TiltPivot {
    #[default]
    Base,
    Top,
}

/// The visible extent and pose of a square pile. Yaw is in radians about the
/// pile axis, measured from world X transported by the shortest tilt from +Z.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pile {
    pub bottom: Vec3,
    pub top: Vec3,
    pub yaw: f64,
    pub width: f64,
}

impl Pile {
    pub fn frame(&self) -> Option<[Vec3; 3]> {
        let delta = self.top - self.bottom;
        let length = delta.len();
        if !self.bottom.is_finite() || !self.top.is_finite() || !length.is_finite() || length <= crate::EPS || !self.yaw.is_finite() {
            return None;
        }
        Some(frame(delta * length.recip(), self.yaw))
    }

    /// The angle between the pile axis and world up, in radians.
    pub fn inclination(&self) -> Option<f64> {
        let [_, _, axis] = self.frame()?;
        Some(axis.xy().len().atan2(axis.z))
    }

    /// Set the angle to world up about the base. The current horizontal lean
    /// direction is kept, or local X supplies the direction for a vertical axis.
    pub fn with_inclination(&self, inclination: f64) -> Option<Self> {
        self.with_inclination_about(inclination, TiltPivot::Base)
    }

    /// Set the angle to world up while keeping the chosen endpoint fixed.
    /// Both pivots use the same shaft orientation and cross-section rotation.
    pub fn with_inclination_about(&self, inclination: f64, pivot: TiltPivot) -> Option<Self> {
        if !(0.0..=crate::PI).contains(&inclination) {
            return None;
        }
        let [x, _, axis] = self.frame()?;
        let horizontal = axis.xy();
        let span = horizontal.len();
        let direction = if span > 0.0 { horizontal / span } else { x.xy().normalized() };
        let hinge = direction.perp().to3(0.0);
        self.turned_about(x, axis, hinge, inclination - span.atan2(axis.z), pivot)
    }

    /// Tilt the pile about its base toward a direction in its own X/Y plane,
    /// transporting the whole cross section through the rotation. Angle is in radians.
    pub fn tilted_locally(&self, direction: Vec2, angle: f64) -> Option<Self> {
        self.tilted_locally_about(direction, angle, TiltPivot::Base)
    }

    /// A positive angle tilts the free endpoint toward a direction in the
    /// pile's local X/Y plane. The cross section rotates with the shaft.
    pub fn tilted_locally_about(&self, direction: Vec2, angle: f64, pivot: TiltPivot) -> Option<Self> {
        let length = direction.len();
        if !length.is_finite() || length <= crate::EPS || !angle.is_finite() {
            return None;
        }
        let [x, y, axis] = self.frame()?;
        let direction = direction / length;
        let hinge = axis.cross(x * direction.x + y * direction.y).normalized();
        let signed_angle = if pivot == TiltPivot::Top { -angle } else { angle };
        self.turned_about(x, axis, hinge, signed_angle, pivot)
    }

    fn turned_about(&self, x: Vec3, axis: Vec3, hinge: Vec3, angle: f64, pivot: TiltPivot) -> Option<Self> {
        if angle == 0.0 {
            return Some(*self);
        }
        let (sin, cos) = angle.sin_cos();
        let rotate = |v: Vec3| v * cos + hinge.cross(v) * sin + hinge * (hinge.dot(v) * (1.0 - cos));
        let shaft = rotate(axis) * (self.top - self.bottom).len();
        let mut pile = match pivot {
            TiltPivot::Base => Self { top: self.bottom + shaft, ..*self },
            TiltPivot::Top => Self { bottom: self.top - shaft, ..*self },
        };
        let [_, _, rotated_axis] = pile.frame()?;
        let [reference_x, reference_y, _] = frame(rotated_axis, 0.0);
        let rotated_x = rotate(x);
        pile.yaw = rotated_x.dot(reference_y).atan2(rotated_x.dot(reference_x));
        Some(pile)
    }

    /// Four longitudinal corner edges in winding order, followed by the axis.
    pub fn lines(&self) -> Option<[(Vec3, Vec3); 5]> {
        if !self.width.is_finite() || self.width <= 0.0 {
            return None;
        }
        let [x, y, _] = self.frame()?;
        let half = self.width * 0.5;
        let mut lines = [(self.bottom, self.top); 5];
        for (line, (a, b)) in lines.iter_mut().zip([(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]) {
            let offset = x * (a * half) + y * (b * half);
            *line = (self.bottom + offset, self.top + offset);
        }
        lines.iter().all(|(a, b)| a.is_finite() && b.is_finite()).then_some(lines)
    }
}

fn frame(axis: Vec3, yaw: f64) -> [Vec3; 3] {
    // Rotate world X/Y into the transverse plane while preserving roll at zero tilt.
    let x = if axis.z > -1.0 + 1e-10 {
        Vec3::new(1.0 - axis.x * axis.x / (1.0 + axis.z), -axis.x * axis.y / (1.0 + axis.z), -axis.x)
    } else {
        Vec3::new(0.0, 1.0, 0.0).cross(axis).normalized()
    };
    let y = axis.cross(x);
    let (sin, cos) = yaw.sin_cos();
    [x * cos + y * sin, y * cos - x * sin, axis]
}

/// Measurements describe spatially distinct samples near the fitted side faces.
/// A cap can anchor the position even when only one side is visible.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detection {
    pub pile: Pile,
    pub support: usize,
    pub faces: usize,
    pub rms: f64,
    /// Mean color agreement of usable RGB side samples with the local pile color, in [0, 1].
    pub color_support: Option<f64>,
    /// The lower endpoint was extended to measured surrounding ground.
    pub estimated_bottom: bool,
}

/// Search for exposed square shafts, which may lean up to about 40 degrees.
/// Occluded ends are bounded by the available surface measurements.
/// Both input points and candidate fitting have explicit work limits.
pub fn detect(points: impl IntoIterator<Item = Vec3>, width: f64) -> Result<Vec<Detection>, &'static str> {
    detect_samples(points.into_iter().map(|p| (p, None)), width)
}

/// Fit piles with an additional, locally learned RGB cue. Geometry still
/// determines whether the points support a square shaft.
pub fn detect_colored(points: impl IntoIterator<Item = (Vec3, [u8; 3])>, width: f64) -> Result<Vec<Detection>, &'static str> {
    detect_samples(points.into_iter().map(|(p, rgb)| (p, Some(rgb))), width)
}

fn detect_samples(points: impl IntoIterator<Item = (Vec3, Option<[u8; 3]>)>, width: f64) -> Result<Vec<Detection>, &'static str> {
    if !width.is_finite() || width <= crate::EPS {
        return Err("The pile width must be positive and finite.");
    }
    let cloud = samples::Cloud::new(points, width)?;
    let seeds = cloud.seeds()?;
    let mut found = Vec::new();
    for seed in seeds {
        if found.iter().any(|d: &Detection| overlaps_seed(d.pile, seed.hint, seed.cap)) {
            continue;
        }
        if let Some(result) = fit::candidate(&cloud, &seed)?
            && found.iter().all(|d| !same_axis(d.pile, result.pile))
        {
            found.push(result);
        }
    }
    for result in &mut found {
        result.pile.bottom = cloud.origin + result.pile.bottom * width;
        result.pile.top = cloud.origin + result.pile.top * width;
        result.pile.width = width;
        result.rms *= width;
    }
    found.sort_by(|a, b| a.pile.bottom.x.total_cmp(&b.pile.bottom.x).then(a.pile.bottom.y.total_cmp(&b.pile.bottom.y)));
    Ok(found)
}

#[cfg(test)]
mod tests;

fn overlaps_seed(p: Pile, seed: Vec3, cap: bool) -> bool {
    let axis = (p.top - p.bottom).normalized();
    let along = (seed - p.bottom).dot(axis);
    (seed - p.bottom - axis * along).len() < if cap { 0.45 } else { 0.72 } && along > -0.3 && along < (p.top - p.bottom).len() + 0.35
}

fn same_axis(a: Pile, b: Pile) -> bool {
    let [Some(a_frame), Some(b_frame)] = [a.frame(), b.frame()] else { return false };
    let axis = a_frame[2];
    if axis.dot(b_frame[2]) <= 0.94 {
        return false;
    }
    let length = (a.top - a.bottom).len();
    let from = (b.bottom - a.bottom).dot(axis);
    let to = (b.top - a.bottom).dot(axis);
    let lo = from.max(0.0);
    let hi = to.min(length);
    if hi - lo < 0.5 * length.min(to - from) {
        return false;
    }
    let station = lo + (hi - lo) * 0.5;
    let b_at_station = b.bottom + (b.top - b.bottom) * ((station - from) / (to - from));
    // Two accepted fits can follow different visible sides of the same
    // shaft. At this spacing the fixed-width sections would interpenetrate.
    (b_at_station - (a.bottom + axis * station)).len() < a.width.min(b.width) * 0.8
}

fn percentile(values: &mut [f64], fraction: f64) -> f64 {
    let index = ((values.len().saturating_sub(1)) as f64 * fraction).round() as usize;
    values.select_nth_unstable_by(index, f64::total_cmp).1.to_owned()
}
