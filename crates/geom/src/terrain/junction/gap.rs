//! Identify strips of uncovered triangles that touch both road surfaces.
use std::collections::HashMap;

use super::{Edge, EdgeTree, Key, Plan, Side, Vec2, edge_key, edge_tree, edges, key, nearest};

const NO_FACE: usize = usize::MAX;

pub(super) struct Gap {
    pub(super) filled: Vec<bool>,
    pub(super) regions: Vec<bool>,
    pub(super) contacts: Vec<Contact>,
    borders: [Vec<Edge>; 2],
    trees: [EdgeTree; 2],
}

pub(super) struct Contact {
    pub(super) edge: Edge,
    pub(super) side: Side,
    pub(super) region: usize,
}

impl Gap {
    pub(super) fn find(plan: &Plan<'_>, sides: &[Side]) -> Self {
        let mut gap = Self {
            filled: vec![false; plan.faces.len()],
            regions: vec![false; plan.regions.len()],
            contacts: Vec::new(),
            borders: Default::default(),
            trees: Default::default(),
        };
        if plan.maximum_gap == 0.0 {
            return gap;
        }

        let mut pending = HashMap::new();
        let mut neighbors = vec![[NO_FACE; 3]; plan.faces.len()];
        for (i, &face) in plan.faces.iter().enumerate() {
            for (j, edge) in edges(face).into_iter().enumerate() {
                if let Some((other, edge_index)) = pending.remove(&edge_key(edge)) {
                    neighbors[i][j] = other;
                    neighbors[other][edge_index] = i;
                    let border = match (sides[i], sides[other]) {
                        (Side::None, Side::Main) | (Side::Main, Side::None) => 0,
                        (Side::None, Side::Branch) | (Side::Branch, Side::None) => 1,
                        _ => continue,
                    };
                    gap.borders[border].push(edge);
                } else {
                    pending.insert(edge_key(edge), (i, j));
                }
            }
        }
        if gap.borders.iter().any(Vec::is_empty) {
            return gap;
        }
        gap.trees = gap.borders.each_ref().map(|border| edge_tree(border.iter().copied()));

        let mut candidates: Vec<_> = plan
            .faces
            .iter()
            .zip(sides)
            .zip(&plan.locations)
            .map(|((&face, &side), location)| {
                side == Side::None && location.is_some() && gap.within_width(face, plan.maximum_gap + plan.tolerance, 3)
            })
            .collect();
        for start in 0..candidates.len() {
            let Some(region) = plan.locations[start].filter(|_| candidates[start]) else { continue };
            candidates[start] = false;
            let mut component = Vec::new();
            let mut stack = vec![start];
            let mut contacts = Vec::new();
            let mut joins = [false; 2];
            while let Some(i) = stack.pop() {
                component.push(i);
                for (edge, other) in edges(plan.faces[i]).into_iter().zip(neighbors[i]) {
                    if other == NO_FACE {
                        continue;
                    }
                    match sides[other] {
                        Side::Main | Side::Branch => {
                            joins[usize::from(sides[other] == Side::Branch)] = true;
                            contacts.push(Contact { edge, side: sides[other], region });
                        }
                        Side::None if plan.locations[other] == Some(region) && candidates[other] => {
                            candidates[other] = false;
                            stack.push(other);
                        }
                        Side::None => {}
                    }
                }
            }
            if joins == [true, true] {
                gap.regions[region] = true;
                gap.contacts.extend(contacts);
                for i in component {
                    gap.filled[i] = true;
                }
            }
        }
        gap
    }

    fn within_width(&self, face: [Vec2; 3], max: f64, subdivisions: usize) -> bool {
        // A single edge from each road must serve the entire triangle.
        // The sum of distances to those two segments is convex: checking
        // the corners bounds it everywhere inside the triangle.
        let center = super::centroid(face);
        let [Some((main, dm, _)), Some((branch, db, _))] = self.trees.each_ref().map(|tree| nearest(tree, center)) else { return false };
        if dm + db > max {
            return false;
        }
        let [a, b] = [self.borders[0][main], self.borders[1][branch]];
        if face.into_iter().all(|p| foot(a, p).1 + foot(b, p).1 <= max) {
            return true;
        }
        // A long triangle can face several short segments from the other
        // road. Certify smaller pieces without adding vertices to the mesh.
        if subdivisions == 0 || face.into_iter().any(|p| self.feet(p).is_none_or(|[a, b]| a.1 + b.1 > max)) {
            return false;
        }
        let [a, b, c] = face;
        let [ab, bc, ca] = [a.lerp(b, 0.5), b.lerp(c, 0.5), c.lerp(a, 0.5)];
        [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]].into_iter().all(|part| self.within_width(part, max, subdivisions - 1))
    }

    pub(super) fn feet(&self, point: Vec2) -> Option<[(Vec2, f64); 2]> {
        let [a, b] = [0, 1].map(|i| {
            let (id, distance, t) = nearest(&self.trees[i], point)?;
            let [a, b] = self.borders[i][id];
            Some((a.lerp(b, t), distance))
        });
        Some([a?, b?])
    }

    // The overlay topology decides where the strip and its neighboring faces
    // must share an elevation. Sampling nearby triangles can pick the other
    // surface across a very narrow gap.
    pub(super) fn surface_vertices(&self, plan: &Plan<'_>, sides: &[Side]) -> HashMap<Key, Side> {
        let mut vertices: HashMap<_, _> =
            plan.faces.iter().zip(&self.filled).filter(|&(_, &filled)| filled).flat_map(|(&face, _)| face.map(|p| (key(p), Side::None))).collect();
        if !vertices.is_empty() {
            for (&face, &side) in plan.faces.iter().zip(sides) {
                if side == Side::None {
                    continue;
                }
                for id in face.map(key) {
                    if let Some(owner) = vertices.get_mut(&id)
                        && (*owner == Side::None || side == Side::Main)
                    {
                        *owner = side;
                    }
                }
            }
        }
        vertices
    }
}

fn foot([a, b]: Edge, p: Vec2) -> (Vec2, f64) {
    let d = b - a;
    let fraction = ((p - a).dot(d) / d.len2()).clamp(0.0, 1.0);
    let at = a.lerp(b, fraction);
    (at, p.dist(at))
}
