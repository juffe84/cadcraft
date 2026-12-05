use super::{Pile, Vec3, detect};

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
