//! Conform adjoining road surfaces to shared height seams in selected plan regions.
use std::collections::{HashMap, HashSet};

use rstar::{
    RTree,
    primitives::{GeomWithData, Line},
};

use super::{
    Triangle,
    edit::{signed_area2, validate_outline},
    envelope::Surface,
    grid::triangulate_surface_paths,
};
use crate::{Bounds2, Vec2, Vec3, point_in_polygon};

mod gap;
mod transition;
use gap::Gap;

type Edge = [Vec2; 2];
type Key = [u64; 2];
type EdgeTree = RTree<GeomWithData<Line<[f64; 2]>, usize>>;
const STEP: f64 = 1e-6;

pub struct JunctionPair<'a> {
    pub main: &'a [Triangle],
    pub branch: &'a [Triangle],
    /// Minimum separation from the preceding (upper) pair inside the junction.
    pub minimum_thickness: f64,
}

pub struct JunctionLayer {
    pub triangles: Vec<Triangle>,
    pub preview: Vec<Triangle>,
    pub gap_triangles: Vec<Triangle>,
    pub seams: Vec<[Vec3; 2]>,
    pub maximum_change: f64,
    pub maximum_grade: f64,
    pub minimum_thickness: Option<f64>,
    pub conflicts: Vec<Vec3>,
}

pub struct JunctionResult {
    pub layers: Vec<JunctionLayer>,
    pub used_raw_top: bool,
}

#[derive(Debug)]
pub enum JunctionFitError {
    Geometry(&'static str),
    Boundaries(Box<JunctionBoundaryIssue>),
}

#[derive(Debug)]
pub struct JunctionBoundaryIssue {
    pub layer: usize,
    pub empty_regions: Vec<usize>,
    pub empty_outlines: Vec<Vec<Vec3>>,
    pub inside_seams: Vec<[Vec3; 2]>,
    pub outside_seams: Vec<[Vec3; 2]>,
}

impl From<&'static str> for JunctionFitError {
    fn from(message: &'static str) -> Self {
        Self::Geometry(message)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    None,
    Main,
    Branch,
}

struct Region {
    outline: Vec<Vec2>,
    bounds: Bounds2,
    border: EdgeTree,
}

impl Region {
    fn new(outline: &[Vec2], origin: Vec2) -> Result<Self, &'static str> {
        let outline: Vec<_> = outline.iter().map(|&p| p - origin).collect();
        validate_outline(&outline)?;
        let bounds = Bounds2::from_points(outline.iter().copied());
        let border = edge_tree(outline.iter().copied().zip(outline.iter().copied().cycle().skip(1)).map(|(a, b)| [a, b]));
        Ok(Self { outline, bounds, border })
    }

    fn contains(&self, point: Vec2) -> bool {
        self.bounds.contains(point) && point_in_polygon(&self.outline, point)
    }
}

#[derive(Clone, Copy)]
struct Seam {
    edge: Edge,
    heights: [f64; 2],
    corrections: [f64; 2],
}

impl Seam {
    fn world_line(self, origin: Vec2) -> [Vec3; 2] {
        [0, 1].map(|i| (self.edge[i] + origin).to3(self.heights[i]))
    }
}

fn key(p: Vec2) -> Key {
    [p.x, p.y].map(|v| if v == 0.0 { 0 } else { v.to_bits() })
}

fn edges([a, b, c]: [Vec2; 3]) -> [Edge; 3] {
    [[a, b], [b, c], [c, a]]
}

fn edge_key(edge: Edge) -> [Key; 2] {
    let mut ids = edge.map(key);
    ids.sort_unstable();
    ids
}

fn edge_tree(edges: impl Iterator<Item = Edge>) -> EdgeTree {
    RTree::bulk_load(edges.enumerate().map(|(i, edge)| GeomWithData::new(Line::new([edge[0].x, edge[0].y], [edge[1].x, edge[1].y]), i)).collect())
}

fn nearest(tree: &EdgeTree, p: Vec2) -> Option<(usize, f64, f64)> {
    let entry = tree.nearest_neighbor([p.x, p.y])?;
    let line = entry.geom();
    let a = Vec2::new(line.from[0], line.from[1]);
    let b = Vec2::new(line.to[0], line.to[1]);
    let delta = b - a;
    let t = if a == b { 0.0 } else { ((p - a).dot(delta) / delta.len2()).clamp(0.0, 1.0) };
    Some((entry.data, p.dist(a.lerp(b, t)), t))
}

fn smooth(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn centroid(face: [Vec2; 3]) -> Vec2 {
    face[0] + (face[1] - face[0] + face[2] - face[0]) * (1.0 / 3.0)
}

fn valid_surface(triangles: &[Triangle]) -> bool {
    !triangles.is_empty() && triangles.iter().all(|&face| signed_area2(face) != 0.0 && face.iter().all(|p| p.is_finite()))
}

fn border_edges(surface: &Surface) -> impl Iterator<Item = Edge> {
    let mut border = HashMap::new();
    for face in &surface.triangles {
        for edge in edges(face.map(Vec3::xy)) {
            border.entry(edge_key(edge)).and_modify(|value| *value = None).or_insert(Some(edge));
        }
    }
    border.into_values().flatten()
}

fn surface_paths(surface: &Surface, regions: &[Region], maximum_gap: f64) -> Vec<Vec<Vec2>> {
    let border: HashSet<_> = if maximum_gap > 0.0 { border_edges(surface).map(edge_key).collect() } else { HashSet::new() };
    let spacing = (maximum_gap * 0.5).max(0.25);
    surface
        .triangles
        .iter()
        .map(|face| {
            let face = face.map(Vec3::xy);
            let mut path = vec![face[0]];
            for edge @ [a, b] in edges(face) {
                let extent = Bounds2::new(a, b);
                if border.contains(&edge_key(edge)) && regions.iter().any(|region| region.bounds.intersects(&extent)) {
                    let count = (a.dist(b) / spacing).ceil().clamp(1.0, 64.0) as usize;
                    for i in 1..count {
                        path.push(a.lerp(b, i as f64 / count as f64));
                    }
                }
                path.push(b);
            }
            path
        })
        .collect()
}

struct RawTop {
    surface: Surface,
    border: EdgeTree,
}

impl RawTop {
    fn new(surface: Surface) -> Self {
        let border = edge_tree(border_edges(&surface));
        Self { surface, border }
    }

    fn correction(&self, original: &Surface, p: Vec2, fade: f64, boundary_distance: f64) -> Option<f64> {
        let z = self.surface.height(p, 0.0)?;
        let old = original.height(p, 0.0)?;
        let (_, distance, _) = nearest(&self.border, p)?;
        let weight = smooth(distance.min(boundary_distance) / fade);
        (weight > 0.0).then_some((z - old) * weight)
    }
}

struct Plan<'a> {
    origin: Vec2,
    faces: Vec<[Vec2; 3]>,
    locations: Vec<Option<usize>>,
    regions: Vec<Region>,
    raw: Option<RawTop>,
    tolerance: f64,
    maximum_gap: f64,
    base_top: &'a Surface,
}

struct LayerFit {
    surface: JunctionLayer,
    // Local heights on the common arrangement, used for layer thickness checks.
    heights: Vec<Option<[f64; 3]>>,
    used_raw: bool,
}

struct JoinedEdges {
    clusters: Vec<Vec<Seam>>,
    heights: HashMap<Key, f64>,
    gap: Gap,
}

/// Join each branch to the corresponding main surface. The first pair is the
/// finished surface; additional pairs are ordered from top to bottom.
pub fn fit_junction(
    pairs: &[JunctionPair<'_>],
    outlines: &[Vec<Vec2>],
    raw_top: Option<&[Triangle]>,
    maximum_gap: f64,
    limit: usize,
) -> Result<JunctionResult, JunctionFitError> {
    if pairs.is_empty() || pairs.len() > 12 || outlines.is_empty() || outlines.len() > 8 {
        return Err("Choose one to twelve surface pairs and one to eight junction boundaries.".into());
    }
    if !maximum_gap.is_finite() || maximum_gap < 0.0 {
        return Err("Maximum gap must be a finite nonnegative distance.".into());
    }
    let count = pairs.iter().map(|pair| pair.main.len().saturating_add(pair.branch.len())).fold(0_usize, usize::saturating_add);
    if count.saturating_add(raw_top.map_or(0, <[Triangle]>::len)) > limit
        || pairs.iter().any(|pair| {
            !valid_surface(pair.main) || !valid_surface(pair.branch) || !pair.minimum_thickness.is_finite() || pair.minimum_thickness < 0.0
        })
        || raw_top.is_some_and(|raw| !valid_surface(raw))
    {
        return Err("Choose valid junction surfaces and nonnegative thicknesses within the triangle limit.".into());
    }

    let origin = pairs[0].main[0][0].xy();
    let surfaces: Vec<_> = pairs.iter().map(|pair| (Surface::new(pair.main, origin), Surface::new(pair.branch, origin))).collect();
    let raw = raw_top.map(|raw| RawTop::new(Surface::new(raw, origin)));
    let regions = outlines.iter().map(|outline| Region::new(outline, origin)).collect::<Result<Vec<_>, _>>()?;
    let mut paths: Vec<_> = surfaces
        .iter()
        .flat_map(|(main, branch)| [main, branch])
        .flat_map(|surface| surface_paths(surface, &regions, maximum_gap))
        .chain(raw.iter().map(|raw| &raw.surface).flat_map(|surface| surface_paths(surface, &regions, 0.0)))
        .collect();
    for region in &regions {
        let mut outline = region.outline.clone();
        outline.push(outline[0]);
        paths.push(outline);
    }
    let (faces, step) = match triangulate_surface_paths(&paths, STEP) {
        Ok(faces) => (faces, STEP),
        Err(_) => (triangulate_surface_paths(&paths, STEP * 10.0)?, STEP * 10.0),
    };
    if faces.len() > limit.saturating_mul(2) {
        return Err("The junction creates too many triangle intersections.".into());
    }
    let mut locations = Vec::with_capacity(faces.len());
    for face in &faces {
        let point = centroid(*face);
        let mut matches = regions.iter().enumerate().filter(|(_, zone)| zone.contains(point));
        let region = matches.next().map(|(i, _)| i);
        if matches.next().is_some() {
            return Err("Junction boundaries must not overlap.".into());
        }
        locations.push(region);
    }
    let plan = Plan { origin, faces, locations, regions, raw, tolerance: step * 2.0, maximum_gap, base_top: &surfaces[0].1 };
    let mut layers: Vec<JunctionLayer> = Vec::with_capacity(pairs.len());
    let mut above: Option<Vec<Option<[f64; 3]>>> = None;
    let mut used_raw_top = false;
    let mut total: usize = 0;
    for (index, ((main, branch), pair)) in surfaces.iter().zip(pairs).enumerate() {
        let mut fit = plan.fit(main, branch, index)?;
        total = total.saturating_add(fit.surface.triangles.len());
        if total > limit {
            return Err("The fitted junction exceeds the triangle limit.".into());
        }
        if index == 0 {
            used_raw_top = fit.used_raw;
        }
        if let Some(above) = above.as_ref() {
            plan.thickness(above, &mut fit, pair.minimum_thickness);
            if fit.surface.minimum_thickness.is_none() {
                return Err("Adjacent fitted layers do not overlap inside the selected junctions.".into());
            }
        }
        above = Some(fit.heights);
        layers.push(fit.surface);
    }
    if plan.raw.is_some() && !used_raw_top {
        return Err("The raw top surface does not influence the fitted branch inside the selected boundaries.".into());
    }
    Ok(JunctionResult { layers, used_raw_top })
}

impl Plan<'_> {
    fn fit(&self, main: &Surface, branch: &Surface, layer: usize) -> Result<LayerFit, JunctionFitError> {
        let sides: Vec<_> = self
            .faces
            .iter()
            .map(|face| {
                let p = centroid(*face);
                if main.height(p, 0.0).is_some() {
                    Side::Main
                } else if branch.height(p, 0.0).is_some() {
                    Side::Branch
                } else {
                    Side::None
                }
            })
            .collect();
        let JoinedEdges { clusters: mut seams, heights: seam_heights, gap } = self.find_seams(main, branch, &sides, layer)?;
        let direct_lines = seams.iter().flatten().map(|seam| seam.world_line(self.origin)).collect();
        self.blend_gap_edges(main, branch, &gap, &mut seams)?;
        let trees: Vec<_> = seams.iter().map(|seams| edge_tree(seams.iter().map(|seam| seam.edge))).collect();
        let mut output = JunctionLayer {
            triangles: Vec::new(),
            preview: Vec::new(),
            gap_triangles: Vec::new(),
            seams: direct_lines,
            maximum_change: 0.0,
            maximum_grade: 0.0,
            minimum_thickness: None,
            conflicts: Vec::new(),
        };
        let mut heights = Vec::with_capacity(self.faces.len());
        let mut cache = HashMap::<Key, f64>::new();
        let mut gap_heights = HashMap::<Key, f64>::new();
        let gap_vertices = gap.surface_vertices(self, &sides);
        let mut used_raw = false;
        for (index, (face, &side)) in self.faces.iter().zip(&sides).enumerate() {
            let bridge = gap.filled[index];
            if side == Side::None && !bridge {
                heights.push(None);
                continue;
            }
            let mut z = [0.0; 3];
            for (i, &p) in face.iter().enumerate() {
                let ids = key(p);
                z[i] = if let Some(&z) = seam_heights.get(&ids) {
                    z
                } else if side == Side::Main {
                    main.height(p, self.tolerance).ok_or("Could not sample a main-road junction vertex.")?
                } else if bridge {
                    if let Some(&z) = gap_heights.get(&ids) {
                        z
                    } else if gap_vertices.get(&ids) == Some(&Side::Main) {
                        main.height(p, self.tolerance).ok_or("Could not sample a main-road gap vertex.")?
                    } else if gap_vertices.get(&ids) == Some(&Side::Branch) {
                        let z = branch.height(p, self.tolerance).ok_or("Could not sample a joining-road gap vertex.")?;
                        self.adjust(p, z, &seams, &trees, &mut used_raw)
                    } else {
                        let [(a, da), (b, db)] = gap.feet(p).ok_or("Could not locate the road edges across the junction gap.")?;
                        let za = main.height(a, self.tolerance).ok_or("Could not sample the main road at the junction gap.")?;
                        let zb = branch.height(b, self.tolerance).ok_or("Could not sample the joining road at the junction gap.")?;
                        let zb = seam_heights.get(&key(b)).copied().unwrap_or_else(|| self.adjust(b, zb, &seams, &trees, &mut used_raw));
                        za + (zb - za) * (da / (da + db).max(self.tolerance))
                    }
                } else if let Some(&z) = cache.get(&ids) {
                    z
                } else {
                    let old = branch.height(p, self.tolerance).ok_or("Could not sample a branch junction vertex.")?;
                    let adjusted = self.adjust(p, old, &seams, &trees, &mut used_raw);
                    cache.insert(ids, adjusted);
                    adjusted
                };
                if !z[i].is_finite() {
                    return Err("The junction calculation produced an invalid elevation.".into());
                }
                if bridge {
                    gap_heights.insert(ids, z[i]);
                }
            }
            heights.push(Some(z));
        }
        transition::smooth(self, branch, &sides, &gap, &seam_heights, &mut heights)?;
        gap_heights.clear();
        for (index, (face, &side)) in self.faces.iter().zip(&sides).enumerate() {
            let Some(z) = heights[index] else { continue };
            let bridge = gap.filled[index];
            let triangle = [0, 1, 2].map(|i| (face[i] + self.origin).to3(z[i]));
            if signed_area2(triangle) != 0.0 {
                output.triangles.push(triangle);
                if bridge || side == Side::Branch && self.locations[index].is_some() {
                    output.maximum_grade = output.maximum_grade.max(grade(triangle));
                    if bridge {
                        output.gap_triangles.push(triangle);
                        for (&point, z) in face.iter().zip(z) {
                            gap_heights.insert(key(point), z);
                        }
                    } else {
                        for (&point, z) in face.iter().zip(z) {
                            if let Some(old) = branch.height(point, self.tolerance) {
                                output.maximum_change = output.maximum_change.max((z - old).abs());
                            }
                        }
                        output.preview.push(triangle);
                    }
                }
            }
        }
        for contact in gap.contacts {
            if let [Some(a), Some(b)] = contact.edge.map(|p| gap_heights.get(&key(p)).map(|&z| (p + self.origin).to3(z))) {
                output.seams.push([a, b]);
            }
        }
        for seams in &seams {
            for seam in seams {
                for delta in seam.corrections {
                    output.maximum_change = output.maximum_change.max(delta.abs());
                }
            }
        }
        Ok(LayerFit { surface: output, heights, used_raw })
    }

    fn find_seams(&self, main: &Surface, branch: &Surface, sides: &[Side], layer: usize) -> Result<JoinedEdges, JunctionFitError> {
        let mut clusters: Vec<Vec<Seam>> = vec![Vec::new(); self.regions.len()];
        let mut heights = HashMap::new();
        let mut pending = HashMap::new();
        let mut outside_seams = Vec::new();
        let mut main_vertices = HashSet::new();
        for (&face, &side) in self.faces.iter().zip(sides) {
            if side == Side::Main {
                main_vertices.extend(face.map(key));
            }
        }
        for (&face, &side) in self.faces.iter().zip(sides) {
            if side == Side::None {
                continue;
            }
            for edge in edges(face) {
                let ids = edge_key(edge);
                let Some(previous) = pending.remove(&ids) else {
                    pending.insert(ids, side);
                    continue;
                };
                if previous == side {
                    continue;
                }
                let [a, b] = edge.map(|p| main.height(p, self.tolerance).ok_or("Could not sample the main road at the junction seam."));
                let elevations = [a?, b?];
                let [a, b] = edge.map(|p| branch.height(p, self.tolerance).ok_or("The road surfaces do not meet along the junction seam."));
                let [za, zb] = [a?, b?];
                let corrections = [elevations[0] - za, elevations[1] - zb];
                let seam = Seam { edge, heights: elevations, corrections };
                if let Some(region) = self.regions.iter().position(|region| region.contains(edge[0].lerp(edge[1], 0.5))) {
                    clusters[region].push(seam);
                } else if corrections.iter().any(|delta| delta.abs() > self.tolerance) {
                    outside_seams.push(seam.world_line(self.origin));
                }
                for (p, z) in edge.into_iter().zip(elevations) {
                    heights.insert(key(p), z);
                }
            }
        }
        let gap = Gap::find(self, sides);
        let empty_regions: Vec<_> =
            clusters.iter().enumerate().filter_map(|(i, cluster)| (cluster.is_empty() && !gap.regions[i]).then_some(i)).collect();
        if !empty_regions.is_empty() || !outside_seams.is_empty() {
            let mut inside_seams: Vec<_> = clusters.iter().flatten().map(|seam| seam.world_line(self.origin)).collect();
            for contact in &gap.contacts {
                let surface = if contact.side == Side::Main { main } else { branch };
                if let [Some(a), Some(b)] = contact.edge.map(|p| surface.height(p, self.tolerance).map(|z| (p + self.origin).to3(z))) {
                    inside_seams.push([a, b]);
                }
            }
            let empty_outlines = empty_regions
                .iter()
                .map(|&i| {
                    let outline = &self.regions[i].outline;
                    let elevation = outline
                        .iter()
                        .find_map(|&p| main.height(p, self.tolerance).or_else(|| branch.height(p, self.tolerance)))
                        .or_else(|| main.height(self.regions[i].bounds.center(), self.tolerance))
                        .unwrap_or(main.triangles[0][0].z);
                    outline.iter().map(|&p| (p + self.origin).to3(elevation)).collect()
                })
                .collect();
            return Err(JunctionFitError::Boundaries(Box::new(JunctionBoundaryIssue {
                layer,
                empty_regions,
                empty_outlines,
                inside_seams,
                outside_seams,
            })));
        }
        // A touching corner can belong to both meshes without any shared
        // edge. Weld it to the same elevation as the main-road triangles.
        for ((&face, &side), region) in self.faces.iter().zip(sides).zip(&self.locations) {
            if side == Side::Branch && region.is_some() {
                for point in face {
                    let id = key(point);
                    if main_vertices.contains(&id)
                        && let std::collections::hash_map::Entry::Vacant(entry) = heights.entry(id)
                    {
                        let z = main.height(point, self.tolerance).ok_or("Could not sample a shared road vertex.")?;
                        entry.insert(z);
                    }
                }
            }
        }
        Ok(JoinedEdges { clusters, heights, gap })
    }

    fn transition_scale(&self, region: usize) -> f64 {
        let bounds = &self.regions[region].bounds;
        let fraction = if self.raw.is_some() { 0.05 } else { 0.35 };
        (bounds.width().min(bounds.height()) * fraction).max(self.tolerance)
    }

    // Use the same transition as a shared seam, fading to the original
    // joining-road elevations where the strip meets the selected boundary.
    fn blend_gap_edges(&self, main: &Surface, branch: &Surface, gap: &Gap, seams: &mut [Vec<Seam>]) -> Result<(), &'static str> {
        for contact in &gap.contacts {
            if contact.side != Side::Branch {
                continue;
            }
            let outline = &self.regions[contact.region].border;
            let [a, b] = contact.edge.map(|p| {
                let [(near_main, gap_width), _] = gap.feet(p).ok_or("Could not locate the main road at the junction gap.")?;
                let target = main.height(near_main, self.tolerance).ok_or("Could not sample the main road at the junction gap.")?;
                let current = branch.height(p, self.tolerance).ok_or("Could not sample the joining road at the junction gap.")?;
                let (_, to_outline, _) = nearest(outline, p).ok_or("Could not locate the junction boundary.")?;
                let weight = smooth((to_outline - self.tolerance).max(0.0) / gap_width.max(self.tolerance));
                let correction = (target - current) * weight;
                Ok((current + correction, correction))
            });
            let [(za, da), (zb, db)] = [a?, b?];
            // The gap edge is an initial target for the joining road. Its
            // vertices remain free to settle together with the filled strip.
            seams[contact.region].push(Seam { edge: contact.edge, heights: [za, zb], corrections: [da, db] });
        }
        Ok(())
    }

    fn adjust(&self, p: Vec2, old: f64, seams: &[Vec<Seam>], trees: &[EdgeTree], used_raw: &mut bool) -> f64 {
        let Some((index, region)) = self.regions.iter().enumerate().find(|(_, zone)| zone.contains(p)) else { return old };
        let Some((id, seam_distance, factor)) = nearest(&trees[index], p) else { return old };
        let Some((_, border_distance, _)) = nearest(&region.border, p) else { return old };
        let seam = seams[index][id];
        let fraction = smooth(border_distance / (border_distance + seam_distance).max(self.tolerance));
        let correction = seam.corrections[0] + (seam.corrections[1] - seam.corrections[0]) * factor;
        let raw = self.raw.as_ref().and_then(|raw| {
            let fade = (region.bounds.width().min(region.bounds.height()) * 0.1).max(self.tolerance);
            raw.correction(self.base_top, p, fade, border_distance).map(|change| change * (1.0 - fraction))
        });
        *used_raw |= raw.is_some();
        old + fraction * correction + raw.unwrap_or_default()
    }

    fn thickness(&self, above: &[Option<[f64; 3]>], below: &mut LayerFit, minimum: f64) {
        let mut seen = HashSet::new();
        for ((face, region), (upper, lower)) in self.faces.iter().zip(&self.locations).zip(above.iter().zip(&below.heights)) {
            let (Some(upper), Some(lower), Some(_)) = (upper, lower, region) else { continue };
            for i in 0..3 {
                let thickness = upper[i] - lower[i];
                let slot = &mut below.surface.minimum_thickness;
                *slot = Some(slot.map_or(thickness, |old| old.min(thickness)));
                if thickness + self.tolerance < minimum && seen.insert(key(face[i])) {
                    below.surface.conflicts.push((face[i] + self.origin).to3(lower[i]));
                }
            }
        }
    }
}

fn grade([a, b, c]: Triangle) -> f64 {
    let u = b - a;
    let v = c - a;
    let normal = u.cross(v);
    if normal.z.abs() > 0.0 { normal.xy().len() / normal.z.abs() * 100.0 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_a_gap_next_to_a_shared_seam_with_one_height_per_vertex() {
        let face = |xy: [[f64; 2]; 3], z| xy.map(|[x, y]| Vec3::new(x, y, z));
        let main = [face([[-3.0, 0.0], [0.0, 0.0], [0.0, 4.0]], 10.0), face([[-3.0, 0.0], [0.0, 4.0], [-3.0, 4.0]], 10.0)];
        let branch = [
            face([[-0.2, 0.0], [4.0, 0.0], [-0.2, 1.0]], 10.1),
            face([[4.0, 0.0], [4.0, 1.0], [-0.2, 1.0]], 10.1),
            face([[-0.2, 1.0], [4.0, 1.0], [0.6, 2.0]], 10.1),
            face([[4.0, 1.0], [4.0, 2.0], [0.6, 2.0]], 10.1),
            face([[0.6, 2.0], [4.0, 2.0], [0.6, 4.0]], 10.1),
            face([[4.0, 2.0], [4.0, 4.0], [0.6, 4.0]], 10.1),
        ];
        let outline = [vec![Vec2::new(-1.0, -1.0), Vec2::new(3.0, -1.0), Vec2::new(3.0, 5.0), Vec2::new(-1.0, 5.0)]];
        let pair = JunctionPair { main: &main, branch: &branch, minimum_thickness: 0.0 };
        let joined = fit_junction(std::slice::from_ref(&pair), &outline, None, 0.0, 1_000).unwrap();
        let filled = fit_junction(&[pair], &outline, None, 1.0, 1_000).unwrap();
        assert!(joined.layers[0].gap_triangles.is_empty());
        assert!(filled.layers[0].triangles.len() > joined.layers[0].triangles.len());
        let layer = &filled.layers[0];
        let fill_area = layer.gap_triangles.iter().map(|&face| signed_area2(face).abs() * 0.5).sum::<f64>();
        assert!((fill_area - 1.425).abs() < 1e-5, "filled area was {fill_area}");
        let mut elevations = HashMap::new();
        for p in layer.triangles.iter().flatten() {
            if let Some(z) = elevations.insert(key(p.xy()), p.z) {
                assert!((z - p.z).abs() < 1e-8);
            }
        }
        for p in layer.seams.iter().flatten() {
            assert!((elevations[&key(p.xy())] - p.z).abs() < 1e-8);
        }
    }

    #[test]
    fn a_point_contact_and_thin_faces_share_a_smooth_transition() {
        let face = |xy: [[f64; 2]; 3], z| xy.map(|[x, y]| Vec3::new(x, y, z));
        let main = [face([[-3.0, 0.0], [0.0, 0.0], [0.0, 5.0]], 10.0), face([[-3.0, 0.0], [0.0, 5.0], [-3.0, 5.0]], 10.0)];
        let branch = [
            face([[-0.2, 2.0], [8.0, 2.0], [8.0, 2.01]], 10.3),
            face([[-0.2, 2.0], [8.0, 2.01], [-0.2, 5.0]], 10.3),
            face([[-0.2, 5.0], [8.0, 2.01], [8.0, 5.0]], 10.3),
            face([[0.0, 0.0], [3.0, -1.0], [5.0, -1.0]], 10.3),
        ];
        let outline = [[-1.0, -2.0], [6.0, -2.0], [6.0, 7.0], [-1.0, 7.0]].map(|[x, y]| Vec2::new(x, y)).to_vec();
        let pair = JunctionPair { main: &main, branch: &branch, minimum_thickness: 0.0 };
        let fit = fit_junction(&[pair], &[outline], None, 0.0, 1_000).unwrap();
        let layer = &fit.layers[0];
        let mut elevations = HashMap::new();
        for &p in layer.triangles.iter().flatten() {
            if let Some(old) = elevations.insert(key(p.xy()), p.z) {
                assert!((p.z - old).abs() < 1e-8, "shared vertex at {} {}", p.x, p.y);
            }
        }
        assert_eq!(elevations[&key(Vec2::ZERO)], 10.0);
        assert_eq!(elevations[&key(Vec2::new(8.0, 2.0))], 10.3);
        assert!(layer.maximum_grade < 0.3 / 0.01 * 100.0 * 0.1);
    }
}
