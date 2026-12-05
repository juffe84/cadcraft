//! Square pile geometry and point-cloud fitting. The detector works in units of
//! the supplied width so that its fit is independent of drawing units.

mod fit;
mod samples;

use crate::Vec3;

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
    /// The lower endpoint was extended to measured surrounding ground.
    pub estimated_bottom: bool,
}

/// Search for exposed square shafts, which may lean up to about 40 degrees.
/// Occluded ends are bounded by the available surface measurements.
/// Both input points and candidate fitting have explicit work limits.
pub fn detect(points: impl IntoIterator<Item = Vec3>, width: f64) -> Result<Vec<Detection>, &'static str> {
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
    let middle = b.bottom + (b.top - b.bottom) * 0.5;
    a_frame[2].dot(b_frame[2]) > 0.94 && overlaps_seed(a, middle, true)
}

fn percentile(values: &mut [f64], fraction: f64) -> f64 {
    let index = ((values.len().saturating_sub(1)) as f64 * fraction).round() as usize;
    values.select_nth_unstable_by(index, f64::total_cmp).1.to_owned()
}
