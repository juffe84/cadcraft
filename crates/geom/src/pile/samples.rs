use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use crate::Vec3;

use super::color::ScanColor;

const VOXEL: f64 = 0.095;
const MAX_INPUT: usize = 3_000_000;
const MAX_VOXELS: usize = 600_000;
const MAX_SEEDS: usize = 512;
const MAX_SEED_POINTS: usize = 16_000;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
struct Cell(i32, i32, i32);

impl Cell {
    fn at(p: Vec3, size: f64) -> Self {
        let key = |n: f64| (n / size).floor() as i32;
        Self(key(p.x), key(p.y), key(p.z))
    }

    fn neighbors(self, radius: i32) -> impl Iterator<Item = Self> {
        (-radius..=radius)
            .flat_map(move |x| (-radius..=radius).flat_map(move |y| (-radius..=radius).map(move |z| Self(self.0 + x, self.1 + y, self.2 + z))))
    }
}

pub(super) struct Cloud {
    pub origin: Vec3,
    samples: Vec<Vec3>,
    colors: Vec<Option<ScanColor>>,
    voxels: HashMap<Cell, usize>,
    columns: HashMap<(i32, i32), Vec<usize>>,
    floors: HashMap<(i32, i32), f64>,
}

pub(super) struct Seed {
    pub hint: Vec3,
    pub points: Vec<Vec3>,
    pub axis: Vec3,
    pub cap: bool,
}

pub(super) struct Ground {
    pub point: Vec3,
    pub normal: Vec3,
}

#[derive(Default)]
struct Voxel {
    position: Vec3,
    count: usize,
    rgb: [u32; 3],
    colored: u32,
}

impl Cloud {
    pub fn new(points: impl IntoIterator<Item = (Vec3, Option<[u8; 3]>)>, width: f64) -> Result<Self, &'static str> {
        let mut origin = None;
        let mut buckets: HashMap<Cell, Voxel> = HashMap::new();
        let mut has_color = false;
        for (i, (p, rgb)) in points.into_iter().enumerate() {
            if i == MAX_INPUT {
                return Err("The point cloud is too large for pile detection. Crop it to the pile area.");
            }
            if !p.is_finite() {
                continue;
            }
            let p = (p - *origin.get_or_insert(p)) * width.recip();
            if !p.is_finite() || p.x.abs().max(p.y.abs()).max(p.z.abs()) > 10_000_000.0 {
                return Err("The point cloud extent is too large for the chosen pile width.");
            }
            let entry = buckets.entry(Cell::at(p, VOXEL)).or_default();
            entry.position = entry.position + p;
            entry.count += 1;
            if let Some(rgb) = rgb.filter(|c| *c != [0; 3]) {
                for (sum, component) in entry.rgb.iter_mut().zip(rgb) {
                    *sum += u32::from(component);
                }
                entry.colored += 1;
                has_color = true;
            }
            if buckets.len() > MAX_VOXELS {
                return Err("The point cloud is too large for pile detection. Crop it to the pile area.");
            }
        }
        let mut keys: Vec<_> = buckets.keys().copied().collect();
        keys.sort_unstable();
        let mut cloud = Self {
            origin: origin.unwrap_or_default(),
            samples: Vec::with_capacity(keys.len()),
            colors: if has_color { Vec::with_capacity(keys.len()) } else { Vec::new() },
            voxels: HashMap::with_capacity(keys.len()),
            columns: HashMap::new(),
            floors: HashMap::new(),
        };
        for key in keys {
            let voxel = &buckets[&key];
            let p = voxel.position * (voxel.count as f64).recip();
            let i = cloud.samples.len();
            cloud.samples.push(p);
            if has_color {
                cloud.colors.push(ScanColor::from_voxel(voxel.rgb, voxel.colored));
            }
            cloud.voxels.insert(key, i);
            cloud.columns.entry(column(p, 1.0)).or_default().push(i);
            cloud.floors.entry(column(p, 2.0)).and_modify(|z| *z = z.min(p.z)).or_insert(p.z);
        }
        Ok(cloud)
    }

    pub fn color_at(&self, point: Vec3) -> Option<ScanColor> {
        if self.colors.is_empty() {
            return None;
        }
        let index = *self.voxels.get(&Cell::at(point, VOXEL))?;
        self.colors[index]
    }

    fn height(&self, p: Vec3) -> f64 {
        let (x, y) = column(p, 2.0);
        // Take the median of neighboring column minima. A deep isolated return
        // then has little influence and a column occupied by a shaft can borrow ground.
        let mut floors = [0.0; 9];
        let mut len = 0;
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(&z) = self.floors.get(&(x + dx, y + dy)) {
                    floors[len] = z;
                    len += 1;
                }
            }
        }
        if len == 0 { 0.0 } else { p.z - super::percentile(&mut floors[..len], 0.5) }
    }

    /// Retrieve the samples near the seed axis, including points beyond both
    /// ends of the seed. XY lookup avoids scanning the whole cloud per shaft.
    pub fn around(&self, origin: Vec3, axis: Vec3, low: f64, high: f64, radius: f64) -> Result<Vec<Vec3>, &'static str> {
        let slope = axis * axis.z.recip();
        let a = origin + slope * (low - origin.z);
        let b = origin + slope * (high - origin.z);
        let (left, bottom) = column(Vec3::new(a.x.min(b.x) - radius, a.y.min(b.y) - radius, 0.0), 1.0);
        let (right, top) = column(Vec3::new(a.x.max(b.x) + radius, a.y.max(b.y) + radius, 0.0), 1.0);
        if i64::from(right - left + 1) * i64::from(top - bottom + 1) > 40_000 {
            return Err("A pile candidate covers too large an area to fit.");
        }
        let mut found = Vec::new();
        for x in left..=right {
            for y in bottom..=top {
                for &i in self.columns.get(&(x, y)).into_iter().flatten() {
                    let p = self.samples[i];
                    if (low..=high).contains(&p.z) && (p.xy() - (origin + slope * (p.z - origin.z)).xy()).len() <= radius {
                        if found.len() == MAX_SEED_POINTS {
                            return Err("A pile candidate has too many nearby samples to fit.");
                        }
                        found.push(p);
                    }
                }
            }
        }
        Ok(found)
    }

    pub fn seeds(&self) -> Result<Vec<Seed>, &'static str> {
        let heights: Vec<_> = self.samples.iter().map(|&p| self.height(p)).collect();
        let normals: Vec<_> = self.samples.iter().zip(&heights).map(|(&p, &h)| if h > 0.48 { self.cap_normal(p) } else { None }).collect();
        let mut cap_seeds =
            self.components(|i| normals[i].is_some(), |a, b| normals[a].zip(normals[b]).is_some_and(|(a, b)| a.dot(b) > 0.96), true)?;
        cap_seeds.sort_by_key(|s| Reverse(s.points.len()));
        let mut shafts = self.components(|i| heights[i] > 0.85, |_, _| true, false)?;
        cap_seeds.extend(shafts.iter().filter_map(short_shaft_cap));
        shafts.sort_by_key(|s| Reverse(s.points.len()));
        cap_seeds.extend(shafts);
        if cap_seeds.len() > MAX_SEEDS {
            return Err("Too many pile candidates. Crop the cloud to the pile area.");
        }
        Ok(cap_seeds)
    }

    pub fn ground_at(&self, bottom: Vec3, axis: Vec3) -> Result<Option<Ground>, &'static str> {
        let level = bottom.z - self.height(bottom);
        if !(-0.75..=24.0).contains(&(bottom.z - level)) {
            return Ok(None);
        }
        let near = self.around(bottom, axis, level - 0.35, level + 0.95, 2.45)?;
        let mut ring: Vec<_> = near
            .into_iter()
            .filter(|&p| {
                let at = bottom + axis * ((p.z - bottom.z) / axis.z);
                (0.95..=2.45).contains(&(p.xy() - at.xy()).len())
            })
            .collect();
        if ring.len() < 42 {
            return Ok(None);
        }
        let mut levels: Vec<_> = ring.iter().map(|p| p.z).collect();
        let surface = super::percentile(&mut levels, 0.4);
        ring.retain(|p| (p.z - surface).abs() <= 0.38);
        let Some((center, normal, error)) = plane(&ring) else { return Ok(None) };
        let distance = (bottom - center).dot(normal) / axis.dot(normal);
        let point = bottom - axis * distance;
        // Confirm that the proposed foot is surrounded by measured terrain.
        // Reject extrapolation from terrain found only on one side of the pile.
        let (low, high) = bounds(&ring, point);
        let covered = [point.x - low.x, high.x - point.x, point.y - low.y, high.y - point.y].iter().all(|d| *d >= 0.65);
        Ok((ring.len() >= 36 && error <= 0.22 && normal.z >= 0.82 && covered && (-0.75..=24.0).contains(&distance))
            .then_some(Ground { point, normal }))
    }

    fn cap_normal(&self, p: Vec3) -> Option<Vec3> {
        let cell = Cell::at(p, VOXEL);
        let nearby: Vec<_> =
            cell.neighbors(2).filter_map(|key| self.voxels.get(&key).map(|&i| self.samples[i])).filter(|&q| (q - p).len() < 0.235).collect();
        if nearby.len() < 7 {
            return None;
        }
        let (_, normal, error) = plane(&nearby)?;
        (normal.z >= 0.76 && error < 0.041).then_some(normal)
    }

    fn components(&self, active: impl Fn(usize) -> bool, joins: impl Fn(usize, usize) -> bool, cap: bool) -> Result<Vec<Seed>, &'static str> {
        let mut visited = HashSet::new();
        let mut candidates = Vec::new();
        for (i, &p) in self.samples.iter().enumerate() {
            if !active(i) || !visited.insert(i) {
                continue;
            }
            let mut queue = vec![i];
            let mut current = 0;
            while let Some(&j) = queue.get(current) {
                let local = Cell::at(self.samples[j], VOXEL);
                for k in local.neighbors(if cap { 1 } else { 2 }).filter_map(|key| self.voxels.get(&key).copied()) {
                    if active(k) && !visited.contains(&k) && joins(j, k) {
                        visited.insert(k);
                        queue.push(k);
                    }
                }
                current += 1;
            }
            if queue.len() > MAX_SEED_POINTS || queue.len() < if cap { 12 } else { 20 } {
                continue;
            }
            let points: Vec<_> = queue.into_iter().map(|i| self.samples[i]).collect();
            let (lo, hi) = bounds(&points, p);
            let span = hi - lo;
            let axis = if cap {
                if span.x.max(span.y) > 1.9 || span.x.min(span.y) < 0.40 {
                    continue;
                }
                let Some((_, axis, error)) = plane(&points) else { continue };
                if axis.z < 0.76 || error > 0.095 {
                    continue;
                }
                axis
            } else {
                if !(0.65..=85.0).contains(&span.z) || span.x.max(span.y) > (0.84 * span.z + 1.6).min(35.0) {
                    continue;
                }
                shaft_direction(&points, lo.z, hi.z)
            };
            candidates.push(Seed { hint: lo + span * 0.5, points, axis, cap });
            if candidates.len() > MAX_SEEDS {
                return Err("Too many pile candidates. Crop the cloud to the pile area.");
            }
        }
        Ok(candidates)
    }
}

pub(super) fn column(p: Vec3, size: f64) -> (i32, i32) {
    let Cell(x, y, _) = Cell::at(p, size);
    (x, y)
}

pub(super) fn bounds(points: &[Vec3], origin: Vec3) -> (Vec3, Vec3) {
    points.iter().fold((origin, origin), |(a, b), &p| {
        (Vec3::new(a.x.min(p.x), a.y.min(p.y), a.z.min(p.z)), Vec3::new(b.x.max(p.x), b.y.max(p.y), b.z.max(p.z)))
    })
}

pub(super) fn centroid(points: &[Vec3]) -> Vec3 {
    points.iter().copied().fold(Vec3::ZERO, |a, p| a + p) * (points.len() as f64).recip()
}

fn plane(points: &[Vec3]) -> Option<(Vec3, Vec3, f64)> {
    if points.len() < 3 {
        return None;
    }
    let center = centroid(points);
    let [xx, yy, xy, xz, yz, zz] = points.iter().map(|&p| p - center).fold([0.0; 6], |[xx, yy, xy, xz, yz, zz], p| {
        [xx + p.x * p.x, yy + p.y * p.y, xy + p.x * p.y, xz + p.x * p.z, yz + p.y * p.z, zz + p.z * p.z]
    });
    let det = xx * yy - xy * xy;
    if det < (points.len() as f64).powi(2) * 1e-6 {
        return None;
    }
    let a = (yy * xz - xy * yz) / det;
    let b = (xx * yz - xy * xz) / det;
    let error = ((zz - a * xz - b * yz).max(0.0) / points.len() as f64).sqrt();
    Some((center, Vec3::new(-a, -b, 1.0).normalized(), error))
}

fn short_shaft_cap(seed: &Seed) -> Option<Seed> {
    let (lo, hi) = bounds(&seed.points, seed.hint);
    if hi.z - lo.z > 3.4 {
        return None;
    }
    // At low heads, the returns on a beveled or noisy surface may not pass
    // the local-normal filter. Build a second cap seed from the upper envelope.
    let mut peaks: HashMap<_, Vec3> = HashMap::new();
    for &p in &seed.points {
        peaks
            .entry(column(p, VOXEL))
            .and_modify(|q| {
                if p.z > q.z {
                    *q = p;
                }
            })
            .or_insert(p);
    }
    let mut peaks: Vec<_> = peaks.into_iter().collect();
    peaks.sort_by_key(|&(cell, _)| cell);
    let mut elevations: Vec<_> = peaks.iter().map(|(_, p)| p.z).collect();
    let level = super::percentile(&mut elevations, 0.8);
    let points: Vec<_> = peaks.into_iter().map(|(_, p)| p).filter(|p| (p.z - level).abs() < 0.24).collect();
    if points.len() < 26 {
        return None;
    }
    let (hint, axis, error) = plane(&points)?;
    let (lo, hi) = bounds(&points, hint);
    let span = hi - lo;
    (axis.z >= 0.83 && error < 0.11 && span.x.max(span.y) <= 1.65 && span.x.min(span.y) >= 0.55).then_some(Seed { hint, points, axis, cap: true })
}

fn shaft_direction(points: &[Vec3], low: f64, high: f64) -> Vec3 {
    // Regress slice centers, rather than all points, so dense end caps do not
    // dominate the lean estimate. Median trim guards each slice against speckles.
    let bin_size = 0.65;
    let mut bins = vec![Vec::new(); ((high - low) / bin_size) as usize + 1];
    for &p in points {
        bins[((p.z - low) / bin_size) as usize].push(p);
    }
    let centers: Vec<_> = bins
        .iter()
        .filter(|bin| bin.len() >= 5)
        .map(|bin| {
            let center = centroid(bin);
            let center_at = |coord: fn(&Vec3) -> f64| {
                let mut values: Vec<_> = bin.iter().map(coord).collect();
                0.5 * (super::percentile(&mut values, 0.1) + super::percentile(&mut values, 0.9))
            };
            Vec3::new(center_at(|p| p.x), center_at(|p| p.y), center.z)
        })
        .collect();
    if centers.len() < 2 {
        return Vec3::Z;
    }
    let center = centroid(&centers);
    let (cov, variance) = centers.iter().map(|&p| p - center).fold((Vec3::ZERO, 0.0), |(cov, var), p| (cov + p * p.z, var + p.z * p.z));
    if variance <= 0.05 {
        return Vec3::Z;
    }
    let axis = (cov * variance.recip()).normalized();
    if axis.z >= 0.76 { axis } else { Vec3::Z }
}
