//! Distribute elevation corrections over the joining surface, penalizing steep
//! gradients even on the narrow triangles created by intersecting TIN edges.
use std::collections::{HashMap, HashSet};

use super::{Gap, Key, Plan, Side, Surface, Vec2, key};

struct Element {
    vertices: [Option<usize>; 3],
    gradient: [Vec2; 3],
    area: f64,
}

pub(super) fn smooth(
    plan: &Plan<'_>,
    branch: &Surface,
    sides: &[Side],
    gap: &Gap,
    anchors: &HashMap<Key, f64>,
    heights: &mut [Option<[f64; 3]>],
) -> Result<(), &'static str> {
    let mut fixed: HashSet<_> = anchors.keys().copied().collect();
    for (i, face) in plan.faces.iter().enumerate() {
        if heights[i].is_some() && (sides[i] == Side::Main || plan.locations[i].is_none()) {
            fixed.extend(face.map(key));
        }
    }
    if smooth_pass(plan, branch, sides, gap, &fixed, heights, false)? && plan.raw.is_none() {
        smooth_pass(plan, branch, sides, gap, &fixed, heights, true)?;
    }
    Ok(())
}

fn smooth_pass(
    plan: &Plan<'_>,
    branch: &Surface,
    sides: &[Side],
    gap: &Gap,
    fixed: &HashSet<Key>,
    heights: &mut [Option<[f64; 3]>],
    emphasize_outliers: bool,
) -> Result<bool, &'static str> {
    const CORRECTION_GRADE: f64 = 0.08;
    let mut indices = HashMap::new();
    let mut diagonal = Vec::new();
    let mut screen = Vec::new();
    let mut rhs = Vec::new();
    let mut elements = Vec::new();
    let mut has_outliers = false;
    for (i, &face) in plan.faces.iter().enumerate() {
        let Some(z) = heights[i] else { continue };
        let Some(region) = plan.locations[i] else { continue };
        if sides[i] == Side::Main {
            continue;
        }
        let [a, b, c] = face;
        let area2 = (b - a).cross(c - a);
        if area2 == 0.0 {
            continue;
        }
        let vertices = face.map(|p| {
            let id = key(p);
            (!fixed.contains(&id)).then(|| {
                let next = indices.len();
                *indices.entry(id).or_insert_with(|| {
                    diagonal.push(0.0);
                    screen.push(0.0);
                    rhs.push(0.0);
                    next
                })
            })
        });
        if vertices.iter().all(Option::is_none) {
            continue;
        }
        let area = area2.abs() * 0.5;
        let gradient = [c - b, a - c, b - a].map(|v| Vec2::new(-v.y, v.x) / area2);
        let drift = if gap.filled[i] {
            // A new face has no original slope to preserve. The adjacent
            // surfaces fix its edge heights; penalize steep fill between them.
            gradient[1] * (z[1] - z[0]) + gradient[2] * (z[2] - z[0])
        } else {
            let [a, b, c] = face.map(|p| branch.height(p, plan.tolerance).ok_or("Could not sample the original junction transition."));
            let anchor = z[0] - a?;
            gradient[1] * (z[1] - b? - anchor) + gradient[2] * (z[2] - c? - anchor)
        };
        let drift_grade = drift.len() / CORRECTION_GRADE;
        has_outliers |= drift_grade > 1.0;
        let weight = if emphasize_outliers { drift_grade.powi(2).clamp(1.0, 32.0) } else { 1.0 };
        let stiffness = area * weight;
        // The diagonal term keeps the solution near the original blend
        // where slopes are already smooth, including the raw Top shape.
        let fidelity = area / (3.0 * plan.transition_scale(region).powi(2));
        for (j, index) in vertices.into_iter().enumerate() {
            let Some(index) = index else { continue };
            diagonal[index] += stiffness * gradient[j].len2() + fidelity;
            screen[index] += fidelity;
            rhs[index] -= stiffness * gradient[j].dot(drift);
        }
        elements.push(Element { vertices, gradient, area: stiffness });
    }
    let update = solve(&elements, &diagonal, &screen, rhs);
    for (face, z) in plan.faces.iter().zip(heights) {
        if let Some(z) = z {
            for (value, point) in z.iter_mut().zip(face) {
                if let Some(&i) = indices.get(&key(*point)) {
                    *value += update[i];
                }
            }
        }
    }
    Ok(has_outliers)
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn solve(elements: &[Element], diagonal: &[f64], screen: &[f64], mut residual: Vec<f64>) -> Vec<f64> {
    let mut update = vec![0.0; residual.len()];
    let mut scaled: Vec<_> = residual.iter().zip(diagonal).map(|(r, d)| r / d).collect();
    let mut direction = scaled.clone();
    let mut product = vec![0.0; residual.len()];
    let mut squared = dot(&residual, &scaled);
    let tolerance = (squared * 1e-16).max(1e-16);
    for _ in 0..240 {
        if squared <= tolerance {
            break;
        }
        for ((out, &d), &w) in product.iter_mut().zip(&direction).zip(screen) {
            *out = w * d;
        }
        for element in elements {
            let mut slope = Vec2::ZERO;
            for (vertex, grad) in element.vertices.into_iter().zip(element.gradient) {
                if let Some(i) = vertex {
                    slope += grad * direction[i];
                }
            }
            for (vertex, grad) in element.vertices.into_iter().zip(element.gradient) {
                if let Some(i) = vertex {
                    product[i] += element.area * grad.dot(slope);
                }
            }
        }
        let step = squared / dot(&direction, &product);
        if !step.is_finite() || step <= 0.0 {
            break;
        }
        for i in 0..update.len() {
            update[i] += step * direction[i];
            residual[i] -= step * product[i];
            scaled[i] = residual[i] / diagonal[i];
        }
        let next = dot(&residual, &scaled);
        let beta = next / squared;
        for (value, &z) in direction.iter_mut().zip(&scaled) {
            *value = z + beta * *value;
        }
        squared = next;
    }
    update
}
