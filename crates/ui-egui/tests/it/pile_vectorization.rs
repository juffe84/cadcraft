//! The floating pile editor supports orbit, picking, and spatial pile adjustments.

use cadcraft_engine::Session;
use cadcraft_engine::doc::point_cloud::{CloudPoint, PointCloud};
use cadcraft_engine::doc::{EntityKind, Handle};
use cadcraft_engine::geom::Vec3;
use cadcraft_ui_egui::{CadApp, Services, menus};
use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use std::sync::Arc;

fn pointer(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }
}

fn members(session: &Session, group: &str) -> Vec<Handle> {
    session.doc().unwrap().groups.iter().find(|candidate| candidate.name == group).unwrap().members.clone()
}

fn lines(session: &Session, handles: &[Handle]) -> Vec<[Vec3; 2]> {
    let drawing = session.doc().unwrap();
    handles
        .iter()
        .map(|&handle| {
            let EntityKind::Line(line) = &drawing.entity(handle).unwrap().kind else { panic!("expected a pile member line") };
            [line.a, line.b]
        })
        .collect()
}

fn editor(mut session: Session, selection: &[Handle]) -> Harness<'static, CadApp> {
    session.set_selection(selection.to_vec());
    let mut app = CadApp::new(session, Services::default());
    app.ui.start_tab = false;
    let mut harness =
        Harness::builder().with_context_setup(cadcraft_ui_egui::framework::install_headless).with_size(vec2(1280.0, 800.0)).build_ui_state(
            |ui, app: &mut CadApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    menus::activate(harness.state_mut(), "ui.pile.edit");
    harness.run_steps(3);
    harness
}

fn click_canvas(harness: &mut Harness<'_, CadApp>, at: Pos2) {
    for event in [Event::PointerMoved(at), pointer(at, PointerButton::Primary, true), pointer(at, PointerButton::Primary, false)] {
        harness.event(event);
        harness.step();
    }
}

#[test]
fn floating_pile_editor_allows_orbit_picking_and_nudges_the_active_pile() {
    let mut session = Session::default();
    session.execute("pile.place", &json!({"bottom":[4,4,0],"top":[4,4,2],"width":0.35})).unwrap();
    session.execute("pile.place", &json!({"bottom":[0,0,0],"top":[0,0,2],"width":0.35})).unwrap();
    let first = members(&session, "PILE-0001");
    let second = members(&session, "PILE-0002");
    // The second centerline passes through the pivot, which the camera projects to the center.
    session.execute("3dorbit", &json!({"view":"front","fit":true,"pivot":[0,0,1]})).unwrap();
    let mut harness = editor(session, &first);

    let window = harness.get_by_role_and_label(Role::Window, "Pile Vectorization").rect();
    assert!(harness.state().ui.dialog.is_none());
    assert!(harness.ctx.memory(|memory| memory.top_modal_layer()).is_none());
    harness.get_by_label("Selected pile · PILE-0001");
    assert!(harness.get_by_role_and_label(Role::Button, "Next pile").is_focused());
    harness.get_by_role_and_label(Role::Button, "Apply edits");

    let canvas = harness.get_by_label("Model 3D view").rect();
    let at = canvas.center();
    assert!(!window.contains(at), "the pile under the pointer is outside the editor");
    click_canvas(&mut harness, at);
    assert_eq!(harness.state().session.selection(), second);
    harness.get_by_label("Selected pile · PILE-0002");

    let old_yaw = harness.state().session.state().unwrap().orbit.unwrap().yaw;
    let from = Pos2::new(canvas.left() + canvas.width() * 0.25, at.y);
    let to = from + vec2(45.0, -25.0);
    assert!(!window.contains(from) && !window.contains(to));
    for event in
        [Event::PointerMoved(from), pointer(from, PointerButton::Middle, true), Event::PointerMoved(to), pointer(to, PointerButton::Middle, false)]
    {
        harness.event(event);
        harness.step();
    }
    assert_ne!(harness.state().session.state().unwrap().orbit.unwrap().yaw, old_yaw);
    harness.get_by_label("Selected pile · PILE-0002");

    let before_first = lines(&harness.state().session, &first);
    let before_second = lines(&harness.state().session, &second);
    harness.get_by_role_and_label(Role::Button, "Move +X").click();
    harness.run_steps(3);
    let session = &harness.state().session;
    assert_eq!(lines(session, &first), before_first);
    let after_second = lines(session, &second);
    let shift = after_second[0][0] - before_second[0][0];
    assert!(shift.x > 0.0);
    assert!(shift.y.abs() < 1e-10 && shift.z.abs() < 1e-10);
    assert!(
        after_second
            .into_iter()
            .zip(before_second)
            .all(|(after, before)| { after.into_iter().zip(before).all(|(after, before)| ((after - before) - shift).len() < 1e-10) })
    );
    harness.get_by_role_and_label(Role::Window, "Pile Vectorization");
}

#[test]
fn pile_editor_places_top_in_3d_and_adjusts_orientation_about_the_base() {
    let mut session = Session::default();
    session.execute("pile.place", &json!({"bottom":[0,-1,0.5],"top":[0.25,-0.75,2.5],"width":0.35})).unwrap();
    let handles = members(&session, "PILE-0001");
    let original = lines(&session, &handles);
    let [base, original_top] = original[4];
    let target = [1.0, 2.0, 3.75];
    session.execute("point", &json!({"at":target})).unwrap();
    // A front view projects depth away. Recovering the nonzero y coordinate
    // requires picking the actual spatial point rather than a drawing plane.
    session.execute("3dorbit", &json!({"view":"front","fit":true,"pivot":target})).unwrap();
    let mut harness = editor(session, &handles);

    harness.get_by_role_and_label(Role::Button, "Pick top in 3D").click();
    harness.run_steps(2);
    let point = harness.get_by_label("Model 3D view").rect().center();
    click_canvas(&mut harness, point);
    let placed = lines(&harness.state().session, &handles);
    let top = Vec3::new(target[0], target[1], target[2]);
    assert_eq!(placed[4], [base, top]);
    assert_ne!(top, original_top);
    assert_eq!(members(&harness.state().session, "PILE-0001"), handles);

    harness.get_by_role_and_label(Role::Button, "Rotate +").click();
    harness.run_steps(2);
    let rotated = lines(&harness.state().session, &handles);
    assert_eq!(rotated[4], placed[4]);
    assert!((rotated[0][0] - placed[0][0]).len() > 1e-8);
    assert!(((rotated[0][0] - base).len() - (placed[0][0] - base).len()).abs() < 1e-8);

    harness.get_by_role_and_label(Role::Button, "Tilt +").click();
    harness.run_steps(2);
    let tilted = lines(&harness.state().session, &handles);
    let original_axis = top - base;
    let tilted_axis = tilted[4][1] - base;
    assert_eq!(tilted[4][0], base);
    assert!(tilted_axis.xy().len() > original_axis.xy().len());
    assert!((tilted_axis.xy().normalized() - original_axis.xy().normalized()).len() < 1e-8);
    assert!((tilted_axis.len() - original_axis.len()).abs() < 1e-8);
    for line in &tilted[..4] {
        assert!(((line[1] - line[0]) - tilted_axis).len() < 1e-8);
    }

    for expected in [&rotated, &placed, &original] {
        harness.state_mut().session.execute("u", &json!({})).unwrap();
        harness.run_steps(2);
        assert_eq!(members(&harness.state().session, "PILE-0001"), handles);
        assert_eq!(&lines(&harness.state().session, &handles), expected);
    }

    // The scan return projects onto the pile's old top in the front view.
    // The tool must use the return's depth and ignore the pile's own lines.
    let cloud_top = original_top + Vec3::new(0.0, 0.6, 0.0);
    {
        let session = &mut harness.state_mut().session;
        let sample = CloudPoint { position: cloud_top, rgb: [156, 155, 154], intensity: 0, classification: 0 };
        session.doc_mut().unwrap().point_cloud = Some(Arc::new(PointCloud::new(vec![sample], 1, true, true)));
        session.execute("3dorbit", &json!({"view":"front","fit":true,"pivot":[cloud_top.x,cloud_top.y,cloud_top.z]})).unwrap();
    }
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::CheckBox, "Move whole pile").click();
    harness.run_steps(2);
    harness.get_by_role_and_label(Role::Button, "Pick top in 3D").click();
    harness.run_steps(2);
    let point = harness.get_by_label("Model 3D view").rect().center();
    click_canvas(&mut harness, point);
    let translated = lines(&harness.state().session, &handles);
    let expected_shift = cloud_top - original_top;
    assert_eq!(members(&harness.state().session, "PILE-0001"), handles);
    assert!(
        translated
            .into_iter()
            .zip(original)
            .all(|(after, before)| after.into_iter().zip(before).all(|(after, before)| ((after - before) - expected_shift).len() < 1e-8))
    );
}

#[test]
fn pile_editor_tilts_the_base_while_the_top_stays_fixed() {
    let mut session = Session::default();
    session.execute("pile.place", &json!({"bottom":[0,-1,0.5],"top":[0.25,-0.75,2.5],"width":0.35,"yaw":0.4})).unwrap();
    let handles = members(&session, "PILE-0001");
    let original = lines(&session, &handles);
    let [base, top] = original[4];
    let mut harness = editor(session, &handles);

    harness.get_by_label("Top fixed").click();
    harness.run_steps(2);
    harness.get_by_role_and_label(Role::Button, "Tilt +").click();
    harness.run_steps(2);

    let session = &harness.state().session;
    let tilted = lines(session, &handles);
    let [new_base, new_top] = tilted[4];
    let shaft = new_top - new_base;
    assert_eq!(new_top, top);
    assert!((new_base - base).len() > 1e-8);
    assert!(shaft.xy().len() > (top - base).xy().len());
    assert!((shaft.len() - (top - base).len()).abs() < 1e-8);
    assert_eq!(members(session, "PILE-0001"), handles);
    for (before, after) in original[..4].iter().zip(&tilted[..4]) {
        assert!(((after[1] - after[0]) - shaft).len() < 1e-8);
        assert!(((after[1] - new_top).len() - (before[1] - top).len()).abs() < 1e-8);
    }

    harness.state_mut().session.execute("u", &json!({})).unwrap();
    harness.run_steps(2);
    let session = &harness.state().session;
    assert_eq!(members(session, "PILE-0001"), handles);
    assert_eq!(lines(session, &handles), original);
}
