use std::collections::BTreeMap;

use super::color::ColorModel;
use super::samples::{Cloud, Seed, bounds, centroid};
use super::{Detection, Pile, frame, percentile};
use crate::{PI, Vec3};

const HALF: f64 = 0.5;
const SIDE_TOLERANCE: f64 = 0.115;
const BIN_SIZE: f64 = 0.22;

#[derive(Clone, Copy)]
struct Pose {
    center: Vec3,
    sx: f64,
    sy: f64,
    yaw: f64,
}

impl Pose {
    fn new(center: Vec3, axis: Vec3, yaw: f64) -> Self {
        Self { center, sx: axis.x / axis.z, sy: axis.y / axis.z, yaw }
    }

    fn axes(self) -> [Vec3; 3] {
        frame(Vec3::new(self.sx, self.sy, 1.0).normalized(), self.yaw)
    }

    fn adjust(self, parameter: usize, delta: f64) -> Self {
        let mut pose = self;
        match parameter {
            0 => pose.center.x += delta,
            1 => pose.center.y += delta,
            2 => pose.sx += delta,
            3 => pose.sy += delta,
            _ => pose.yaw += delta,
        }
        pose
    }
}

pub(super) fn candidate(cloud: &Cloud, seed: &Seed) -> Result<Option<Detection>, &'static str> {
    let color = ColorFit { cloud, model: ColorModel::learn(seed.points.iter().filter_map(|&p| cloud.color_at(p))) };
    let pose = initial(seed);
    let mut best = fit_axis(&color, seed, pose)?;
    if seed.cap && seed.axis.z < 0.999 {
        // A broken cap may lean differently from the shaft. Check a vertical
        // starting axis independently and let the measured sides choose.
        let level = Pose::new(pose.center, Vec3::Z, pose.yaw);
        if let Some(other) = fit_axis(&color, seed, level)?
            && best.is_none_or(|old| score(other) > score(old))
        {
            best = Some(other);
        }
    }
    let Some(mut found) = best else { return Ok(None) };
    if seed.cap {
        let axis = (found.pile.top - found.pile.bottom).normalized();
        if let Some(ground) = cloud.ground_at(found.pile.bottom, axis)?
            && (found.pile.bottom - ground.point).dot(axis) >= 0.24
        {
            found.pile.bottom = ground.point;
            found.estimated_bottom = true;
        }
    }
    Ok(Some(found))
}

fn score(d: Detection) -> f64 {
    let axis = (d.pile.top - d.pile.bottom).normalized();
    let color = d.color_support.map_or(1.0, |fraction| 0.8 + 0.2 * fraction);
    d.support as f64 * (1.0 - 4.0 * d.rms).max(0.1) * axis.z.powi(3) * color
}

struct ColorFit<'a> {
    cloud: &'a Cloud,
    model: Option<ColorModel>,
}

impl ColorFit<'_> {
    fn weight(&self, point: Vec3) -> f64 {
        self.model.as_ref().and_then(|model| self.cloud.color_at(point).map(|sample| model.weight(sample))).unwrap_or(1.0)
    }

    fn agreement(&self, point: Vec3) -> Option<f64> {
        Some(self.model.as_ref()?.agreement(self.cloud.color_at(point)?))
    }
}

fn fit_axis(color: &ColorFit<'_>, seed: &Seed, mut pose: Pose) -> Result<Option<Detection>, &'static str> {
    let cloud = color.cloud;
    let (low, high) = bounds(&seed.points, seed.hint);
    let axis = pose.axes()[2];
    let below = if seed.cap { 24.0 } else { 6.0 };
    let cloud_points = cloud.around(pose.center, axis, low.z - below, high.z + if seed.cap { 0.4 } else { 5.0 }, 1.65)?;
    let fit_points = if seed.cap {
        // Fit the near-cap shaft first. Back-projecting a noisy cap normal over
        // the entire shaft before this fit can mistakenly favor a nearby object.
        cloud_points
            .iter()
            .copied()
            .filter(|&p| {
                let local = p - pose.center;
                let z = local.dot(axis);
                (-5.0..-0.18).contains(&z) && (local - axis * z).len() < 0.98
            })
            .collect()
    } else {
        seed.points.clone()
    };
    refine(&mut pose, &fit_points, seed, color, 0.20);
    let axis = pose.axes()[2];
    let cloud_points = cloud.around(pose.center, axis, low.z - below, high.z + if seed.cap { 0.4 } else { 5.0 }, 1.2)?;
    let Some(initial) = measure(pose, &cloud_points, seed, color) else { return Ok(None) };
    let ground = cloud.ground_at(initial.pile.bottom, axis)?;
    let above_ground = |p: &Vec3| ground.as_ref().is_none_or(|ground| (*p - ground.point).dot(ground.normal) > 0.13);
    let frame = pose.axes();
    let end_margin = 0.13;
    let inliers: Vec<_> = cloud_points
        .iter()
        .copied()
        .filter(above_ground)
        .filter(|&p| {
            let p = local(pose.center, frame, p);
            let along = (initial.pile.bottom - pose.center).dot(frame[2])..=(initial.pile.top - pose.center).dot(frame[2]) - end_margin;
            along.contains(&p.z) && side(p).is_some_and(|(_, error)| error < 0.20)
        })
        .collect();
    refine(&mut pose, &inliers, seed, color, 0.135);
    let axis = pose.axes()[2];
    let mut cloud_points = cloud.around(pose.center, axis, low.z - below, high.z + if seed.cap { 0.4 } else { 5.0 }, 1.2)?;
    cloud_points.retain(above_ground);
    let result = measure(pose, &cloud_points, seed, color);
    Ok(result.filter(|r| r.support >= initial.support * 3 / 5).or(Some(initial)))
}

fn initial(seed: &Seed) -> Pose {
    let center = centroid(&seed.points);
    let mut best = Pose::new(center, seed.axis, 0.0);
    let mut loss = f64::INFINITY;
    let mut x = Vec::with_capacity(seed.points.len());
    let mut y = Vec::with_capacity(seed.points.len());
    for i in 0..30 {
        let yaw = f64::from(i) * PI / 60.0;
        let axes = frame(seed.axis, yaw);
        x.clear();
        y.clear();
        for &p in &seed.points {
            let p = local(center, axes, p);
            x.push(p.x);
            y.push(p.y);
        }
        let trim = if seed.cap { 0.015 } else { 0.04 };
        let lo_x = percentile(&mut x, trim);
        let hi_x = percentile(&mut x, 1.0 - trim);
        let lo_y = percentile(&mut y, trim);
        let hi_y = percentile(&mut y, 1.0 - trim);
        let cx = axis_centers(lo_x, hi_x);
        let cy = axis_centers(lo_y, hi_y);
        for &a in &cx[..if seed.cap { 1 } else { 3 }] {
            for &b in &cy[..if seed.cap { 1 } else { 3 }] {
                let p = Pose::new(center + axes[0] * a + axes[1] * b, seed.axis, yaw);
                let cost = if seed.cap {
                    // The tight enclosure of the trimmed cap gives its roll.
                    // An area penalty keeps partial caps from following a diagonal.
                    let (dx, dy) = (hi_x - lo_x, hi_y - lo_y);
                    dx * dy + 3.0 * ((dx - 1.04).max(0.0).powi(2) + (dy - 1.04).max(0.0).powi(2))
                } else {
                    side_cost(p, seed.points.iter().copied().map(|point| (point, 1.0)), 0.23) + 0.002 * (a * a + b * b)
                };
                if cost < loss {
                    loss = cost;
                    best = p;
                }
            }
        }
    }
    best
}

fn axis_centers(low: f64, high: f64) -> [f64; 3] {
    [0.5 * (low + high), low + HALF, high - HALF]
}

fn local(origin: Vec3, [x, y, z]: [Vec3; 3], point: Vec3) -> Vec3 {
    let p = point - origin;
    Vec3::new(p.dot(x), p.dot(y), p.dot(z))
}

fn side(p: Vec3) -> Option<(usize, f64)> {
    let (x, y) = (p.x.abs(), p.y.abs());
    if x.max(y) > HALF + 0.25 {
        return None;
    }
    // Outside corners are measured to the finite face, rather than a plane
    // extending past the cross section, so adjacent ground and clutter count less.
    if x >= y {
        Some((usize::from(p.x >= 0.0), (x - HALF).hypot((y - HALF).max(0.0))))
    } else {
        Some((2 + usize::from(p.y >= 0.0), (y - HALF).hypot((x - HALF).max(0.0))))
    }
}

fn side_cost(pose: Pose, points: impl Iterator<Item = (Vec3, f64)>, cutoff: f64) -> f64 {
    let axes = pose.axes();
    let cutoff_sq = cutoff * cutoff;
    let (error, total) = points.fold((0.0, 0.0), |(error, total), (p, weight)| {
        let local = local(pose.center, axes, p);
        let squared = side(local).map_or(cutoff_sq, |(_, e)| (e * e).min(cutoff_sq));
        (error + squared * weight, total + weight)
    });
    error / total.max(1.0)
}

fn refine(pose: &mut Pose, points: &[Vec3], seed: &Seed, color: &ColorFit<'_>, cutoff: f64) {
    if points.len() < 12 {
        return;
    }
    let [cx, cy, cz] = pose.axes();
    let start = *pose;
    let cap_center = start.center;
    let weighted: Vec<_> = points.iter().map(|&p| (p, color.weight(p))).collect();
    let cost = |p: Pose| {
        let axes = p.axes();
        if axes[2].z < 0.76 {
            return f64::INFINITY;
        }
        let adjust = p.center - cap_center;
        let anchor = if seed.cap {
            // Top face supplies two transverse constraints and a weaker normal
            // constraint. The latter can yield to better measured shaft faces.
            0.12 * (adjust.dot(cx).powi(2) + adjust.dot(cy).powi(2)) + 0.08 * (axes[2] - cz).len().powi(2)
        } else {
            0.0
        };
        side_cost(p, weighted.iter().copied(), cutoff) + anchor
    };
    let mut best = cost(*pose);
    for step in [0.10, 0.05, 0.025, 0.012, 0.006, 0.003, 0.0015] {
        for _ in 0..2 {
            for parameter in 0..5 {
                let scale = if (2..4).contains(&parameter) { 0.37 } else { 1.0 };
                for sign in [-1.0, 1.0] {
                    let next = pose.adjust(parameter, sign * scale * step);
                    let loss = cost(next);
                    if loss < best {
                        *pose = next;
                        best = loss;
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct Bin {
    hits: Vec<Hit>,
    inside: usize,
    outside: usize,
}

struct Hit {
    station: f64,
    face: Option<usize>,
    error: f64,
    color_agreement: Option<f64>,
}

fn measure(pose: Pose, points: &[Vec3], seed: &Seed, color: &ColorFit<'_>) -> Option<Detection> {
    let axes = pose.axes();
    let mut cap_z: Vec<_> = if seed.cap { seed.points.iter().map(|&p| (p - pose.center).dot(axes[2])).collect() } else { Vec::new() };
    let cap = seed.cap.then(|| percentile(&mut cap_z, 0.5));
    let mut bins: BTreeMap<i32, Bin> = BTreeMap::new();
    for &point in points {
        let p = local(pose.center, axes, point);
        if cap.is_some_and(|z| p.z > z + 0.07) {
            continue;
        }
        let bin = bins.entry((p.z / BIN_SIZE).floor() as i32).or_default();
        if p.x.abs().max(p.y.abs()) > HALF + SIDE_TOLERANCE {
            bin.outside += 1;
        } else if let Some((face, error)) = side(p).filter(|(_, err)| *err < SIDE_TOLERANCE) {
            let across = if face < 2 { p.y } else { p.x };
            // Samples at an edge constrain position, but cannot independently
            // establish that both adjacent faces were actually scanned.
            let face = (across.abs() < HALF - SIDE_TOLERANCE).then_some(face);
            bin.hits.push(Hit { station: p.z, face, error, color_agreement: color.agreement(point) });
        } else {
            bin.inside += 1;
        }
    }
    // A ground plane crossing the prism produces returns both inside and far
    // outside the walls. Do not treat its intersection as measured side support.
    let occupied: Vec<_> = bins.iter().filter(|(_, b)| b.hits.len() >= 3 && b.inside <= b.hits.len() * 2 && b.outside <= b.hits.len() * 4).collect();
    let max_gap = if seed.cap { 20 } else { 4 };
    let groups = occupied.chunk_by(|(a, _), (b, _)| **b - **a <= max_gap);
    let group = if let Some(cap) = cap {
        groups.filter(|group| group.last().is_some_and(|(z, _)| cap - **z as f64 * BIN_SIZE < 1.15)).max_by_key(|g| g.len())?
    } else {
        // An unanchored shaft must agree in height with the connected seed.
        let (lo, hi) = bounds(&seed.points, seed.hint);
        let a = ((lo.z - pose.center.z) / BIN_SIZE).floor() as i32;
        let b = ((hi.z - pose.center.z) / BIN_SIZE).ceil() as i32;
        groups.max_by_key(|g| g.iter().filter(|(z, _)| (a..=b).contains(z)).count())?
    };
    let mut face_bins = [0; 4];
    let mut hits = Vec::new();
    let mut squared = 0.0;
    let mut colored = 0;
    let mut color_sum = 0.0;
    for (_, bin) in group {
        let mut faces = [0; 4];
        for hit in &bin.hits {
            hits.push(hit.station);
            if let Some(face) = hit.face {
                faces[face] += 1;
            }
            squared += hit.error * hit.error;
            if let Some(agreement) = hit.color_agreement {
                colored += 1;
                color_sum += agreement;
            }
        }
        for (total, count) in face_bins.iter_mut().zip(faces) {
            *total += usize::from(count >= 2);
        }
    }
    let faces = face_bins.iter().filter(|&&n| n >= 2).count();
    let low = percentile(&mut hits, 0.015);
    let high = cap.unwrap_or_else(|| percentile(&mut hits, 0.985));
    if (high - low) < if seed.cap { 0.49 } else { 1.15 } || faces < if seed.cap { 1 } else { 2 } || hits.len() < 18 {
        return None;
    }
    Some(Detection {
        pile: Pile { bottom: pose.center + axes[2] * low, top: pose.center + axes[2] * high, width: 1.0, yaw: pose.yaw.rem_euclid(PI / 2.0) },
        support: hits.len(),
        faces,
        rms: (squared / hits.len() as f64).sqrt(),
        color_support: (colored >= 12).then(|| color_sum / colored as f64),
        estimated_bottom: false,
    })
}
