//! Transfer a plan line onto the planes of a triangulated terrain.
use std::collections::BTreeSet;

use super::{Triangle, envelope::Surface, plane, signed_area2};
use crate::{Vec2, Vec3};

const TOLERANCE: f64 = 0.00002;

pub struct SurfaceDrape {
    surface: Surface,
    origin: Vec2,
}

impl SurfaceDrape {
    pub fn new(triangles: &[Triangle]) -> Option<Self> {
        let origin = triangles.first()?[0].xy();
        Some(Self { surface: Surface::new(triangles, origin), origin })
    }

    /// Split the line at triangle crossings and return separate covered runs.
    pub fn path(&self, path: &[Vec3], limit: usize) -> Result<Vec<Vec<Vec3>>, &'static str> {
        let mut runs: Vec<Vec<Vec3>> = Vec::new();
        let mut count = 0_usize;
        let mut candidates = 0_usize;
        for pair in path.windows(2) {
            let [a, b] = [pair[0], pair[1]].map(|point| point.xy() - self.origin);
            if a == b {
                continue;
            }
            let mut events = Vec::new();
            for i in self.surface.along(a, b, TOLERANCE) {
                candidates += 1;
                if candidates > 2_000_000 {
                    return Err("The guide lines intersect too many terrain triangles.");
                }
                let face = self.surface.triangles[i];
                if let Some([start, end]) = interval(a, b, face, 0.0) {
                    events.extend([(start, (false, i), true), (end, (false, i), false)]);
                }
                // A source string on a TIN edge may sit just outside the
                // snapped edge. Use this envelope only when exact coverage
                // is absent and avoid extrapolating from very thin slivers.
                let [p, q, r] = face.map(Vec3::xy);
                if signed_area2(face).abs() / (p.dist(q).max(q.dist(r)).max(r.dist(p))) > TOLERANCE * 4.0
                    && let Some([start, end]) = interval(a, b, face, TOLERANCE)
                {
                    events.extend([(start, (true, i), true), (end, (true, i), false)]);
                }
            }
            events.sort_unstable_by(|(a, i, _), (b, j, _)| a.total_cmp(b).then(i.cmp(j)));
            let mut active = BTreeSet::new();
            let mut previous = 0.0;
            for (next, index, enters) in events {
                if next > previous
                    && let Some(&(_, i)) = active.first()
                {
                    let [from, to] = [previous, next].map(|t| {
                        let xy = a.lerp(b, t);
                        (xy + self.origin).to3(plane(self.surface.triangles[i], xy))
                    });
                    if (to.xy() - from.xy()).len() > 1e-9 {
                        if let Some(run) = runs.last_mut().filter(|run| {
                            run.last().is_some_and(|&p| p.xy().dist(from.xy()) <= TOLERANCE * 2.0 && (p.z - from.z).abs() <= TOLERANCE * 10.0)
                        }) {
                            append(run, to);
                        } else {
                            runs.push(vec![from, to]);
                            count += 1;
                        }
                        count += 1;
                        if count > limit {
                            return Err("The fitted guide lines exceed the vertex limit.");
                        }
                    }
                }
                if enters {
                    active.insert(index);
                } else {
                    active.remove(&index);
                }
                previous = next;
            }
        }
        Ok(runs)
    }
}

fn append(run: &mut Vec<Vec3>, end: Vec3) {
    if let [.., a, b] = run.as_mut_slice() {
        let u = *b - *a;
        let v = end - *b;
        if u.dot(v) > 0.0 && u.cross(v).len() <= 1e-7 * (u.len() + v.len()) {
            *b = end;
            return;
        }
    }
    run.push(end);
}

fn interval(a: Vec2, b: Vec2, face: Triangle, margin: f64) -> Option<[f64; 2]> {
    let [p, q, r] = face.map(Vec3::xy);
    let sign = signed_area2(face).signum();
    if sign == 0.0 {
        return None;
    }
    let (mut start, mut end): (f64, f64) = (0.0, 1.0);
    for (p, q) in [(p, q), (q, r), (r, p)] {
        let delta = q - p;
        let distance = |xy| sign * delta.cross(xy - p) / delta.len() + margin;
        let (da, db) = (distance(a), distance(b));
        if da < 0.0 && db < 0.0 {
            return None;
        } else if da < 0.0 {
            start = start.max(da / (da - db));
        } else if db < 0.0 {
            end = end.min(da / (da - db));
        }
    }
    (start < end).then_some([start, end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guides_follow_edge_planes_and_stop_across_a_real_opening() {
        let triangles = [
            [Vec3::new(0.0, 0.0, 10.0), Vec3::new(1.0, 0.0, 10.0), Vec3::new(0.0, 1.0, 10.0)],
            [Vec3::new(1.0, 0.0, 10.0), Vec3::new(2.0, 0.0, 11.0), Vec3::new(1.0, 1.0, 10.0)],
            [Vec3::new(3.0, 0.0, 12.0), Vec3::new(4.0, 0.0, 12.0), Vec3::new(3.0, 1.0, 12.0)],
        ];
        let drape = SurfaceDrape::new(&triangles).unwrap();
        let path = [Vec3::new(-1.0, -1e-6, 0.0), Vec3::new(5.0, -1e-6, 0.0)];
        let guides = drape.path(&path, 100).unwrap();
        assert_eq!(guides.len(), 2);
        assert!(guides[0].iter().any(|p| (p.x - 1.0).abs() < 1e-4 && (p.z - 10.0).abs() < 1e-4));
        assert!(guides[0].last().unwrap().x < 2.01);
        assert!(guides[1][0].x > 2.99);
    }
}
