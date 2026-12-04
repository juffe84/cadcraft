//! Elevation labels in the drawing view, independent of terrain editing.
use std::collections::{HashMap, HashSet};

use cadcraft_doc::{Entity, EntityKind, Handle, Viewport};
use cadcraft_geom::{Bounds2, Mat4, Vec2, Vec3};
use egui::{Painter, Pos2, Rect, Sense, Ui};
use serde_json::json;

use super::{CadApp, Xf};
use crate::i18n::t;

const LABEL: &str = "Point Elevations";
const COMMAND: &str = "view.elevations";
const MAX_LABELS: usize = 350;
const MAX_CANDIDATES: usize = 50_000;

fn can_pick_vertex(app: &CadApp) -> bool {
    !app.session.prompting()
        && !crate::surface_editor::point_pick_active(app)
        && !crate::road_design::picking_station(app)
        && !super::cloud_selection::enabled(app)
}

pub(super) fn button_rect(ui: &Ui, beside: Rect) -> Option<Rect> {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let width = ui.painter().layout_no_wrap(t(LABEL).to_owned(), font, ui.visuals().text_color()).size().x + 24.0;
    let rect = Rect::from_min_size(beside.left_top() - egui::vec2(width + 5.0, 0.0), egui::vec2(width, beside.height()));
    ui.available_rect_before_wrap().contains_rect(rect).then_some(rect)
}

pub(super) fn button(app: &mut CadApp, ui: &mut Ui) {
    let Some(rect) = app.canvas.elevations_button else { return };
    let enabled = app.session.show_elevations;
    let response = ui.place(rect, egui::Button::new(t(LABEL)).selected(enabled));
    crate::control::record_widget(ui, &response, LABEL, "button", Some(enabled));
    if response.clicked() {
        let _ = app.run(COMMAND, json!({ "enabled": !enabled }));
    }
}

pub(super) fn plan(
    app: &mut CadApp,
    ui: &Ui,
    painter: &Painter,
    xf: Xf,
    paper: Xf,
    viewport: Option<&Viewport>,
    clip: Option<&cadcraft_render::clip::PolyClip>,
) {
    if let Some(viewport) = viewport {
        let center = viewport.center.xy();
        let half = Vec2::new(viewport.width, viewport.height) * 0.5;
        let sheet = Bounds2::new(center - half, center + half);
        let bounds = Bounds2::from_points(sheet.corners().map(|p| viewport.paper_to_model(p)));
        paint(app, ui, painter, Some(bounds), |point| {
            let at = viewport.model_to_paper(point.xy());
            (sheet.contains(at) && clip.is_none_or(|clip| clip.contains(at))).then(|| paper.to_screen(at))
        });
    } else {
        paint(app, ui, painter, Some(xf.world_bounds()), |point| Some(xf.to_screen(point.xy())));
    }
}

pub(super) fn paint(app: &mut CadApp, ui: &Ui, painter: &Painter, bounds: Option<Bounds2>, project: impl Fn(Vec3) -> Option<Pos2>) {
    if !app.session.show_elevations {
        return;
    }
    let Ok(state) = app.session.state() else { return };
    let space = state.edit_space();
    let uid = state.uid;
    let active = app.canvas.elevation_vertex.filter(|v| v.uid == uid && app.session.selection() == [v.handle]).and_then(|v| {
        let entity = state.doc.space(&space)?.get(v.handle)?;
        if !state.doc.is_visible(entity) || state.viewport_frozen().iter().any(|layer| layer.eq_ignore_ascii_case(&entity.common.layer)) {
            return None;
        }
        let point = vertex_at(entity, v.index)?;
        Some(Vertex { handle: v.handle, index: v.index, point })
    });
    let can_edit = state.block_editor().is_none() && can_pick_vertex(app);
    let doc = &state.doc;
    let mut seen: HashSet<_> = crate::surface_editor::displayed_source_labels(app).iter().map(|(p, _)| key(*p)).collect();
    let mut remaining = MAX_CANDIDATES;
    let mut labels = Vec::new();
    let mut editable = HashMap::new();
    let mut collect = |entity: &Entity| {
        if remaining == 0 || labels.len() >= MAX_LABELS {
            return false;
        }
        if doc.is_visible(entity) && !state.viewport_frozen().iter().any(|layer| layer.eq_ignore_ascii_case(&entity.common.layer)) {
            let editable_kind = match &entity.kind {
                EntityKind::Line(_) | EntityKind::Polyline3d(_) => true,
                EntityKind::LwPolyline(_) => entity.common.extrusion == Vec3::Z,
                _ => false,
            };
            let editable_entity = can_edit && editable_kind && !doc.layer(&entity.common.layer).is_some_and(|layer| layer.locked);
            visit_points(entity, remaining, |index, p| {
                remaining -= 1;
                if labels.len() < MAX_LABELS && p.is_finite() && project(p).is_some_and(|at| painter.clip_rect().contains(at)) && seen.insert(key(p))
                {
                    labels.push((p, format!("{:.4}", p.z)));
                    if editable_entity {
                        editable.insert(key(p), Vertex { handle: entity.handle, index, point: p });
                    }
                }
            });
        }
        true
    };
    if let Some(bounds) = bounds
        && let Some(index) = cadcraft_engine::spatial::index(doc, &space)
        && let Some(candidates) = index.top_down(&bounds, false, MAX_CANDIDATES)
    {
        for (_, entity, _) in candidates {
            if !collect(entity) {
                break;
            }
        }
    } else if let Some(store) = doc.space(&space) {
        for entity in store.iter().take(MAX_CANDIDATES) {
            if !collect(entity) {
                break;
            }
        }
    }
    let mut picked = None;
    crate::surface_editor::paint_height_labels(&labels, painter, 12.0, &project, |p, rect, text| {
        let id = ui.scope_id().with((COMMAND, key(p)));
        let Some(&vertex) = editable.get(&key(p)) else {
            let response = ui.interact(rect, id, Sense::hover());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
            return;
        };
        let response = ui.interact(rect.expand(2.0), id, Sense::click());
        let title = format!("{text} · {}", t("Select Vertex for Properties"));
        response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, response.enabled(), active == Some(vertex), &title));
        if response.has_focus() {
            painter.rect_stroke(rect.expand(2.0), 2.0, egui::Stroke::new(1.5, crate::theme::Tokens::get().selection), egui::StrokeKind::Outside);
        }
        let marker = project(p).map(|at| ui.interact(Rect::from_center_size(at, egui::vec2(24.0, 24.0)), id.with("point"), Sense::CLICK));
        if response.clicked() {
            picked = Some(vertex);
        } else if let Some(at) = marker.filter(egui::Response::clicked).and_then(|m| m.interact_pointer_pos()) {
            picked = editable
                .values()
                .filter_map(|&candidate| {
                    let distance = project(candidate.point)?.distance_sq(at);
                    (distance <= 12.0 * 12.0).then_some((distance, candidate))
                })
                .min_by(|(da, a), (db, b)| da.total_cmp(db).then(a.handle.0.cmp(&b.handle.0)).then(a.index.cmp(&b.index)))
                .map(|(_, vertex)| vertex);
        }
    });
    let selected = picked.or(active);
    if let Some(at) = selected.and_then(|vertex| project(vertex.point)).filter(|&p| painter.clip_rect().contains(p)) {
        let colors = crate::theme::Tokens::get();
        painter.circle_filled(at, 6.0, colors.canvas);
        painter.circle_stroke(at, 5.0, egui::Stroke::new(1.5, colors.selection));
        painter.circle_filled(at, 2.5, colors.selection);
    }
    if let Some(vertex) = picked
        && app.run("select", json!({ "handle": vertex.handle.hex() })).is_ok()
    {
        app.canvas.set_elevation_vertex(uid, vertex.handle, vertex.index);
        let _ = app.run("ui.panel.properties", json!({}));
        ui.ctx().request_repaint();
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Vertex {
    handle: Handle,
    index: usize,
    point: Vec3,
}

#[derive(Clone, Copy)]
pub(super) struct Selected {
    pub(super) uid: u64,
    pub(super) handle: Handle,
    pub(super) index: usize,
}

fn vertex_at(entity: &Entity, index: usize) -> Option<Vec3> {
    match &entity.kind {
        EntityKind::Line(line) => [line.a, line.b].get(index).copied(),
        EntityKind::Polyline3d(poly) => poly.points.get(index).copied(),
        EntityKind::LwPolyline(poly) if entity.common.extrusion == Vec3::Z => poly.vertices.get(index).map(|p| p.p.to3(poly.elevation)),
        _ => None,
    }
}

fn key(p: Vec3) -> [u64; 3] {
    [p.x, p.y, p.z].map(|v| if v == 0.0 { 0 } else { v.to_bits() })
}

fn visit_points(entity: &Entity, limit: usize, mut add: impl FnMut(usize, Vec3)) {
    let mut index = 0;
    let add = |point| {
        add(index, point);
        index += 1;
    };
    match &entity.kind {
        EntityKind::Point(point) => std::iter::once(point.p).take(limit).for_each(add),
        EntityKind::Line(line) => [line.a, line.b].into_iter().take(limit).for_each(add),
        EntityKind::Polyline3d(poly) => poly.points.iter().copied().take(limit).for_each(add),
        EntityKind::LwPolyline(poly) => {
            let axes = Mat4::ocs(entity.common.extrusion);
            poly.vertices.iter().take(limit).map(|p| axes.apply(p.p.to3(poly.elevation))).for_each(add);
        }
        EntityKind::Arc(arc) => {
            let (curve, axes) = cadcraft_doc::terrain::source_arc(entity, arc);
            [0.0, 1.0].into_iter().take(limit).map(|t| arc.center + axes.apply(curve.at(t).to3(0.0))).for_each(add);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    use super::*;

    #[test]
    fn viewport_button_shows_drawing_elevations_without_a_terrain_surface() {
        let mut app = CadApp::new(cadcraft_engine::Session::default(), Default::default());
        let points = [[-10.0, -4.0, 81.25], [7.0, 6.0, 82.75]];
        app.run("line", json!({ "points": points })).unwrap();
        app.session.zoom_extents().unwrap();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 520.0))
            .build_ui_state(|ui, app: &mut CadApp| super::super::show(app, ui), app);
        h.run_steps(3);

        let role = egui::Role::Button;
        let first = "81.2500 · Select Vertex for Properties";
        let second = "82.7500 · Select Vertex for Properties";
        assert!(h.query_by_role_and_label(role, first).is_none());
        h.get_by_label(LABEL).focus();
        h.run_steps(2);
        assert!(h.get_by_label(LABEL).is_focused());
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(h.state().session.show_elevations);
        assert!(h.query_by_role_and_label(role, first).is_some());
        assert!(h.query_by_role_and_label(role, second).is_some());
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(h.query_by_role_and_label(role, first).is_none());
    }
    #[test]
    fn clicking_a_polyline_vertex_highlights_it_and_edits_only_that_z() {
        let mut app = CadApp::new(cadcraft_engine::Session::default(), Default::default());
        let points = [Vec3::new(-6.0, -4.0, 3.0), Vec3::new(1.0, 2.0, 4.0), Vec3::new(8.0, -2.0, 5.0)];
        let result = app.run("3dpoly", json!({ "points": points })).unwrap();
        let handle = Handle::parse_hex(result["handle"].as_str().unwrap()).unwrap();
        app.run(COMMAND, json!({ "enabled": true })).unwrap();
        app.session.zoom_extents().unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(900.0, 520.0)).build_ui_state(
            |ui, app: &mut CadApp| {
                ui.columns(2, |columns| {
                    super::super::show(app, &mut columns[0]);
                    crate::palettes::properties_section(app, &mut columns[1]);
                });
            },
            app,
        );
        h.run_steps(3);

        let at = h.state().canvas.xf.unwrap().to_screen(points[1].xy());
        let click = at + egui::vec2(4.0, 3.0);
        h.event(egui::Event::PointerMoved(click));
        h.step();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: click, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.step();
        }
        h.run_steps(3);

        assert_eq!(h.state().session.selection(), [handle]);
        assert_eq!(h.state().canvas.elevation_vertex(Some(h.state().session.state().unwrap().uid), handle), Some(1));
        assert!(h.output().shapes.iter().any(|shape| matches!(
            &shape.shape, egui::Shape::Circle(circle) if circle.center.distance(at) < 1.0 && circle.stroke.color == crate::theme::Tokens::get().selection
        )));
        let (role, label) = (egui::Role::TextInput, "Vertex Z");
        let field = h.get_by_role_and_label(role, label);
        assert!(field.value().is_some_and(|value| value.starts_with("4")));
        field.focus();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.run_steps(2);
        h.get_by_role_and_label(role, label).type_text("17");
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);

        let entity = h.state().session.doc().unwrap().entity(handle).unwrap();
        let EntityKind::Polyline3d(poly) = &entity.kind else { panic!("expected 3D polyline") };
        assert_eq!(poly.points, [points[0], points[1].xy().to3(17.0), points[2]]);
    }
}
