use super::{Pile, Vec2, Vec3, detect, detect_colored};

fn surface(pile: Pile, from: f64, to: f64, cap: bool) -> Vec<Vec3> {
    let [x, y, z] = pile.frame().unwrap();
    let mut pts = Vec::new();
    let half = pile.width * 0.5;
    for i in 0..53 {
        let at = from + (to - from) * f64::from(i) / 52.0;
        for j in -8..=8 {
            let across = half * f64::from(j) / 8.0;
            let ripple = 0.002 * f64::from(i * 19 + j * 7).sin();
            // Only the two sides facing the scanner are sampled.
            pts.push(pile.bottom + z * at + x * (half + ripple) + y * across);
            pts.push(pile.bottom + z * at + x * across + y * (-half + ripple));
        }
    }
    if cap {
        for i in -8..=8 {
            for j in -8..=8 {
                pts.push(pile.top + x * (half * f64::from(i) / 8.0) + y * (half * f64::from(j) / 8.0));
            }
        }
    }
    pts
}

#[test]
fn resolves_leaning_piles_with_missing_faces_and_ground_clutter() {
    let a = Pile { bottom: Vec3::new(500_000.0, 7_000_000.0, 20.0), top: Vec3::new(500_000.58, 6_999_999.8, 21.8), yaw: 0.38, width: 0.35 };
    let delta = Vec3::new(0.9, 0.65, 0.0);
    let b = Pile { bottom: a.bottom + delta, top: a.bottom + delta + Vec3::new(-0.2, 0.13, 1.53), yaw: 0.86, width: a.width };
    let al = (a.top - a.bottom).len();
    let bl = (b.top - b.bottom).len();
    let ground = (-22..=36)
        .flat_map(|x| (-24..=31).map(move |y| a.bottom + Vec3::new(f64::from(x) * 0.047, f64::from(y) * 0.044, 0.002 * f64::from(x * 13 + y).cos())));
    let found = detect(surface(a, 0.66, al, true).into_iter().chain(surface(b, 0.04, bl, false)).chain(ground), a.width).unwrap();
    assert_eq!(found.len(), 2, "{found:?}");
    let expected = [a, b];
    for (got, wanted) in found.iter().zip(expected) {
        assert!((got.pile.top - wanted.top).len() < 0.05, "{got:?}");
        assert!((got.pile.bottom - wanted.bottom).len() < 0.12, "{got:?}");
        assert!((got.pile.yaw - wanted.yaw).sin().abs() < 0.10, "{got:?}");
        assert!(got.rms < 0.02, "{got:?}");
        assert_eq!(got.faces, 2, "{got:?}");
    }
    assert!(found[0].estimated_bottom);
    let lines = found[0].pile.lines().unwrap();
    for i in 0..4 {
        let edge = lines[(i + 1) % 4].0 - lines[i].0;
        assert!((edge.len() - a.width).abs() < 1e-8);
        assert!(edge.dot(lines[4].1 - lines[4].0).abs() < 1e-8);
    }
}

#[test]
fn a_planar_wall_without_a_square_cap_does_not_define_a_pile() {
    let points = (0..120).flat_map(|x| (0..50).map(move |z| Vec3::new(f64::from(x) / 35.0, 3.0, f64::from(z) / 25.0)));
    assert!(detect(points, 0.35).unwrap().is_empty());
}

#[test]
fn color_reduces_the_influence_of_a_contrasting_return_near_the_side() {
    let pile = Pile { bottom: Vec3::ZERO, top: Vec3::new(0.06, 0.02, 2.0), yaw: 0.0, width: 0.35 };
    let length = (pile.top - pile.bottom).len();
    let clean = surface(pile, 0.08, length, true);
    let displaced = surface(pile, 0.08, length - 0.20, false);
    let shift = Vec3::new(0.038, -0.024, 0.0);
    let mixed = clean.into_iter().map(|p| (p, [124, 129, 133])).chain(displaced.into_iter().map(|p| (p + shift, [45, 154, 38]))).collect::<Vec<_>>();
    let geometry = detect(mixed.iter().map(|&(p, _)| p), pile.width).unwrap();
    let no_returns = detect_colored(mixed.iter().map(|&(p, _)| (p, [0; 3])), pile.width).unwrap();
    let colored = detect_colored(mixed, pile.width).unwrap();
    assert_eq!(geometry, no_returns);
    assert_eq!(colored.len(), 1, "{colored:?}");
    assert_eq!(geometry.len(), 1, "{geometry:?}");
    let center_offset = |p: Pile| {
        let expected = pile.bottom + (pile.top - pile.bottom) * ((p.bottom.z - pile.bottom.z) / (pile.top.z - pile.bottom.z));
        (p.bottom.xy() - expected.xy()).len()
    };
    assert!(center_offset(colored[0].pile) < center_offset(geometry[0].pile), "{colored:?} vs {geometry:?}");
    assert!(colored[0].color_support.is_some_and(|s| s > 0.0 && s < 1.0));
}

#[test]
fn overlapping_partial_fit_is_a_duplicate_but_an_adjacent_shaft_is_distinct() {
    let a = Pile { bottom: Vec3::ZERO, top: Vec3::new(0.08, 0.0, 3.2), yaw: 0.30, width: 0.35 };
    let short = Pile { bottom: Vec3::new(0.245, 0.0, 0.20), top: Vec3::new(0.30, 0.0, 2.60), ..a };
    assert!(super::same_axis(a, short));
    let shift = Vec3::new(0.16, 0.0, 0.0);
    assert!(!super::same_axis(a, Pile { bottom: short.bottom + shift, top: short.top + shift, ..short }));
}

#[test]
fn inclination_changes_in_the_existing_lean_direction_with_the_base_fixed() {
    let bottom = Vec3::new(12.0, -4.0, 7.0);
    let before = Pile { bottom, top: bottom + Vec3::new(0.4, -0.75, 4.0), yaw: 0.8, width: 0.35 };
    let requested = before.inclination().unwrap() + 0.35;
    let after = before.with_inclination(requested).unwrap();
    let initial_shaft = before.top - bottom;
    let shaft = after.top - bottom;
    assert_eq!(after.bottom, bottom);
    assert!((shaft.len() - initial_shaft.len()).abs() < 1e-10);
    assert!((after.inclination().unwrap() - requested).abs() < 1e-10);
    let direction = initial_shaft.xy().normalized();
    assert!((shaft.xy().normalized() - direction).len() < 1e-10);
    let hinge = direction.perp().to3(0.0);
    assert!((after.frame().unwrap()[0].dot(hinge) - before.frame().unwrap()[0].dot(hinge)).abs() < 1e-10);
}

#[test]
fn local_tilt_preserves_shaft_and_roll_and_moves_toward_the_piles_local_direction() {
    let bottom = Vec3::new(12.0, -4.0, 7.0);
    let pile = Pile { bottom, top: bottom + Vec3::new(0.4, -0.75, 4.0), yaw: 0.8, width: 0.35 };
    let [x, y, axis] = pile.frame().unwrap();
    let direction = (x + y * 2.0).normalized();
    let hinge = axis.cross(direction);
    let angle = 0.27_f64;
    let tilted = pile.tilted_locally(Vec2::new(1.0, 2.0), angle).unwrap();
    let [tilted_x, tilted_y, tilted_axis] = tilted.frame().unwrap();
    assert_eq!(tilted.bottom, bottom);
    assert_eq!(tilted.width, pile.width);
    assert!(((tilted.top - bottom).len() - (pile.top - bottom).len()).abs() < 1e-10);
    assert!((tilted_axis - (axis * angle.cos() + direction * angle.sin())).len() < 1e-10);
    assert!((tilted_x.dot(hinge) - x.dot(hinge)).abs() < 1e-10);
    assert!((tilted_y.dot(hinge) - y.dot(hinge)).abs() < 1e-10);

    let upright = Pile { top: bottom + Vec3::Z, ..pile };
    let tilted = upright.with_inclination(angle).unwrap();
    assert!(((tilted.top - bottom).xy().normalized() - upright.frame().unwrap()[0].xy()).len() < 1e-10);
}

#[test]
fn inclination_about_the_top_moves_the_base_and_keeps_the_same_orientation() {
    let bottom = Vec3::new(12.0, -4.0, 7.0);
    let pile = Pile { bottom, top: bottom + Vec3::new(0.4, -0.75, 4.0), yaw: 0.8, width: 0.35 };
    let angle = pile.inclination().unwrap() + 0.2;
    let base_anchored = pile.with_inclination(angle).unwrap();
    let top_anchored = pile.with_inclination_about(angle, super::TiltPivot::Top).unwrap();

    assert_eq!(top_anchored.top, pile.top);
    assert!((top_anchored.bottom - pile.bottom).len() > 0.0);
    assert!(top_anchored.inclination().unwrap() > pile.inclination().unwrap());
    let shift = top_anchored.top - base_anchored.top;
    for (a, b) in top_anchored.lines().unwrap().into_iter().zip(base_anchored.lines().unwrap()) {
        assert!(((a.0 - b.0) - shift).len() < 1e-10);
        assert!(((a.1 - b.1) - shift).len() < 1e-10);
    }
}

#[test]
fn local_tilt_with_top_fixed_moves_the_base_toward_the_requested_direction() {
    let bottom = Vec3::new(12.0, -4.0, 7.0);
    let pile = Pile { bottom, top: bottom + Vec3::new(0.4, -0.75, 4.0), yaw: 0.8, width: 0.35 };
    let axis_direction = Vec2::new(1.0, 2.0);
    let angle = 0.27_f64;
    let tilted = pile.tilted_locally_about(axis_direction, angle, super::TiltPivot::Top).unwrap();
    let [x, y, axis] = pile.frame().unwrap();
    let [tilted_x, tilted_y, _] = tilted.frame().unwrap();
    let direction = (x + y * 2.0).normalized();
    let hinge = axis.cross(direction);

    assert_eq!(tilted.top, pile.top);
    assert_eq!(tilted.width, pile.width);
    assert!((tilted.bottom - pile.bottom).dot(direction) > 0.0);
    assert!(((tilted.top - tilted.bottom).len() - (pile.top - pile.bottom).len()).abs() < 1e-10);
    assert!((tilted_x.dot(hinge) - x.dot(hinge)).abs() < 1e-10);
    assert!((tilted_y.dot(hinge) - y.dot(hinge)).abs() < 1e-10);
}
