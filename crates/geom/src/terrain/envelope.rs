//! Lower envelope of two terrain surfaces inside the base surface footprint.
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};

use super::{Triangle, edit::signed_area2, grid::triangulate_surface_paths, plane, triangle_overlap};
use crate::{Vec2, Vec3};

const WELD: f64 = 1e-6;

fn bounds(triangle: Triangle) -> AABB<[f64; 2]> {
    let [a, b, c] = triangle;
    AABB::from_corners([a.x.min(b.x).min(c.x), a.y.min(b.y).min(c.y)], [a.x.max(b.x).max(c.x), a.y.max(b.y).max(c.y)])
}

pub(super) struct Surface {
    pub(super) triangles: Vec<Triangle>,
    index: RTree<GeomWithData<Rectangle<[f64; 2]>, usize>>,
}

impl Surface {
    pub(super) fn new(triangles: &[Triangle], origin: Vec2) -> Self {
        let triangles: Vec<_> = triangles.iter().map(|face| face.map(|p| (p.xy() - origin).to3(p.z))).collect();
        let index = RTree::bulk_load(
            triangles.iter().enumerate().map(|(i, &triangle)| GeomWithData::new(Rectangle::from_aabb(bounds(triangle)), i)).collect(),
        );
        Self { triangles, index }
    }

    pub(super) fn height(&self, p: Vec2, tolerance: f64) -> Option<f64> {
        let area = AABB::from_corners([p.x - tolerance, p.y - tolerance], [p.x + tolerance, p.y + tolerance]);
        self.index
            .locate_in_envelope_intersecting(area)
            .filter_map(|entry| {
                let face = self.triangles[entry.data];
                let sign = signed_area2(face).signum();
                let [a, b, c] = face.map(Vec3::xy);
                [(a, b), (b, c), (c, a)]
                    .into_iter()
                    .all(|(start, end)| {
                        let along = end - start;
                        sign * along.cross(p - start) >= -tolerance * along.len()
                    })
                    .then_some(entry.data)
            })
            .min()
            .map(|i| plane(self.triangles[i], p))
    }

    pub(super) fn along(&self, a: Vec2, b: Vec2, margin: f64) -> impl Iterator<Item = usize> + '_ {
        let area = AABB::from_corners([a.x.min(b.x) - margin, a.y.min(b.y) - margin], [a.x.max(b.x) + margin, a.y.max(b.y) + margin]);
        self.index.locate_in_envelope_intersecting(area).map(|item| item.data)
    }
}

/// Overlay the triangle edges and equal-height lines before choosing the lower plane.
/// The returned flag reports a height discontinuity along a shared output edge.
pub fn lower_surface(base: &[Triangle], inset: &[Triangle], limit: usize) -> Result<(Vec<Triangle>, bool), &'static str> {
    if base.is_empty()
        || inset.is_empty()
        || base.len().saturating_add(inset.len()) > limit
        || base.iter().chain(inset).any(|&face| signed_area2(face) == 0.0 || face.iter().any(|point| !point.is_finite()))
    {
        return Err("Combining surfaces requires two valid surfaces within the triangle limit.");
    }
    let origin = base[0][0].xy();
    let base = Surface::new(base, origin);
    let inset = Surface::new(inset, origin);
    let mut paths: Vec<_> = base
        .triangles
        .iter()
        .chain(&inset.triangles)
        .map(|face| {
            let [a, b, c] = face.map(Vec3::xy);
            vec![a, b, c, a]
        })
        .collect();
    let mut checks = 0;
    for &face in &base.triangles {
        for entry in inset.index.locate_in_envelope_intersecting(bounds(face)) {
            checks += 1;
            if checks > limit.saturating_mul(32) {
                return Err("The two road surfaces have too many intersecting triangles.");
            }
            let other = inset.triangles[entry.data];
            let polygon = triangle_overlap(face, other);
            if polygon.len() < 3 {
                continue;
            }
            let delta = |p| plane(face, p) - plane(other, p);
            let mut crossings = Vec::new();
            for (&a, &b) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
                let (da, db) = (delta(a), delta(b));
                if da.abs() <= 1e-9 {
                    crossings.push(a);
                } else if da.signum() != db.signum() {
                    crossings.push(a.lerp(b, da / (da - db)));
                }
            }
            // Coincident planes have no separate equality edge.
            if crossings.len() >= 2 && polygon.iter().any(|&point| delta(point).abs() > 1e-9) {
                let a = crossings[0];
                let b = crossings.into_iter().max_by(|b, c| a.dist(*b).total_cmp(&a.dist(*c))).unwrap_or(a);
                if a.dist(b) > WELD {
                    paths.push(vec![a, b]);
                }
            }
            if paths.len() > limit.saturating_mul(3) {
                return Err("The combined road surface has too many intersection edges.");
            }
        }
    }
    let (mesh, step) = match triangulate_surface_paths(&paths, WELD) {
        Ok(mesh) => (mesh, WELD),
        Err(_) => {
            let step = WELD * 10.0;
            (triangulate_surface_paths(&paths, step)?, step)
        }
    };
    let mut output = Vec::new();
    let mut edges = std::collections::HashMap::new();
    let mut discontinuous = false;
    for face in mesh {
        let center = face[0] + (face[1] - face[0] + face[2] - face[0]) * (1.0 / 3.0);
        let Some(base_z) = base.height(center, 0.0) else { continue };
        let use_inset = inset.height(center, 0.0).is_some_and(|z| z < base_z);
        let mut triangle = [Vec3::ZERO; 3];
        for (index, p) in face.into_iter().enumerate() {
            let ground = base.height(p, step * 2.0).ok_or("Could not resolve a vertex on the base road surface.")?;
            let z = if use_inset {
                let inset_z = inset.height(p, step * 2.0).ok_or("Could not resolve a vertex on the inset road surface.")?;
                if (inset_z - ground).abs() <= step { ground } else { inset_z }
            } else {
                ground
            };
            triangle[index] = (p + origin).to3(z);
        }
        for [a, b] in [[triangle[0], triangle[1]], [triangle[1], triangle[2]], [triangle[2], triangle[0]]] {
            let key = [a, b].map(|p| [p.x.to_bits(), p.y.to_bits()]);
            let (key, heights) = if key[0] <= key[1] { (key, [a.z, b.z]) } else { ([key[1], key[0]], [b.z, a.z]) };
            if let Some([az, bz]) = edges.insert(key, heights) {
                discontinuous |= (az - heights[0]).abs().max((bz - heights[1]).abs()) > step;
            }
        }
        if signed_area2(triangle) != 0.0 {
            output.push(triangle);
        }
        if output.len() > limit {
            return Err("The combined road surface exceeds the triangle limit.");
        }
    }
    if output.is_empty() {
        return Err("The combined road surface is empty.");
    }
    Ok((output, discontinuous))
}

#[cfg(test)]
mod tests {
    use super::{lower_surface, signed_area2};
    use crate::Vec3;

    #[test]
    fn combines_surfaces_with_nearly_coincident_edges_and_a_tapering_inset() {
        let point = |x, y, z| Vec3::new(25_000_000.0 + x, 6_700_000.0 + y, z);
        let base = [
            [point(0.0, 0.0, 10.0), point(2.0, 0.0, 10.0), point(2.0, 2.0, 10.0)],
            [point(0.0, 0.0, 10.0), point(2.0, 2.0, 10.0), point(0.0, 2.0, 10.0)],
        ];
        let inset = [
            [point(0.0, 0.0, 10.0), point(2.0, 1.999_999_8, 10.0), point(0.0, 2.0, 9.0)],
            [point(2.0, 1.999_999_8, 10.0), point(2.0, 2.0, 10.0), point(0.0, 2.0, 9.0)],
        ];
        let (combined, discontinuous) = lower_surface(&base, &inset, 100).unwrap();
        assert!(!discontinuous);
        assert!((combined.iter().map(|&face| signed_area2(face)).sum::<f64>() / 2.0 - 4.0).abs() < 1e-5);
        assert!(combined.iter().flatten().any(|point| point.z < 9.5));
    }

    #[test]
    fn splits_crossing_planes_at_the_shared_height() {
        let points = [[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]];
        let flat = points.map(|[x, y]| Vec3::new(x + 25_000_000.0, y, 10.0));
        let slope = points.map(|[x, y]| Vec3::new(x + 25_000_000.0, y, 9.0 + x));
        let base = [[flat[0], flat[1], flat[2]], [flat[0], flat[2], flat[3]]];
        let inset = [[slope[0], slope[1], slope[3]], [slope[1], slope[2], slope[3]]];
        let (combined, discontinuous) = lower_surface(&base, &inset, 100).unwrap();
        assert!(!discontinuous);
        let seam = 25_000_001.0;
        assert!(combined.iter().any(|face| face.iter().any(|point| point.x == seam && point.z == 10.0)));
        for face in &combined {
            assert!(face.iter().all(|p| p.x <= seam + 1e-8) || face.iter().all(|p| p.x >= seam - 1e-8));
            assert!(face.iter().all(|p| (p.z - (9.0 + p.x - 25_000_000.0).min(10.0)).abs() < 1e-8));
        }
        assert!((combined.into_iter().map(signed_area2).sum::<f64>() / 2.0 - 12.0).abs() < 1e-8);
    }
}
