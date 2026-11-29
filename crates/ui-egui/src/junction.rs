//! Select the inputs and inspect the preview of a layered junction fit.
use cadcraft_geom::{Vec3, terrain::Triangle};
use egui::{Pos2, Stroke};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{CadApp, control::record_widget, i18n::t, theme::Tokens};

pub(crate) const COMMAND: &str = "ui.terrain.junction";
pub(crate) const DIALOG: &str = "junction";

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pair {
    main: String,
    branch: String,
    minimum_thickness: f64,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Design {
    name: String,
    boundaries: Vec<String>,
    raw_top: Option<String>,
    #[serde(default)]
    maximum_gap: f64,
    #[serde(default)]
    guide_lines: Vec<String>,
    show_result: bool,
    pairs: Vec<Pair>,
}

impl Design {
    fn new(name: String) -> Self {
        Self {
            name,
            boundaries: Vec::new(),
            raw_top: None,
            maximum_gap: 1.0,
            show_result: true,
            pairs: vec![Pair::default()],
            guide_lines: Vec::new(),
        }
    }

    fn ready(&self) -> bool {
        !self.name.trim().is_empty() && !self.boundaries.is_empty() && self.pairs.iter().all(|pair| !pair.main.is_empty() && !pair.branch.is_empty())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreviewLayer {
    maximum_change: f64,
    maximum_grade: f64,
    minimum_thickness: Option<f64>,
    conflict_count: usize,
    preview: Vec<Triangle>,
    gap_preview: Vec<Triangle>,
    seams: Vec<[Vec3; 2]>,
    conflicts: Vec<Vec3>,
}

#[derive(Deserialize)]
struct Preview {
    layers: Vec<PreviewLayer>,
    ready: bool,
    #[serde(rename = "boundaryIssue")]
    boundary_issue: Option<BoundaryIssue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoundaryIssue {
    surface: String,
    empty_handles: Vec<String>,
    empty_outlines: Vec<Vec<Vec3>>,
    inside_seams: Vec<[Vec3; 2]>,
    outside_seams: Vec<[Vec3; 2]>,
}

pub(crate) struct State {
    uid: u64,
    revision: u64,
    surfaces: Vec<String>,
    saved: Vec<String>,
    design: Design,
    preview: Option<Preview>,
    preview_layer: usize,
    status: Option<String>,
    focus: bool,
}

pub(crate) fn available(app: &CadApp) -> bool {
    crate::road_design::available(app)
}

fn strings(app: &mut CadApp, command: &str, field: &str) -> Result<Vec<String>, String> {
    let value = app.run(command, json!({}))?;
    serde_json::from_value(value[field].clone()).map_err(|error| error.to_string())
}

fn new_design(app: &CadApp) -> Design {
    let doc = app.session.doc().ok();
    let name = std::iter::once(t("Junction").to_owned())
        .chain((2..).map(|n| crate::tf!("Junction {n}", n = n)))
        .find(|name| doc.is_none_or(|doc| !doc.groups.iter().any(|group| group.name.eq_ignore_ascii_case(name))))
        .unwrap_or_else(|| t("Junction").into());
    Design::new(name)
}

fn load(app: &mut CadApp, name: &str) -> Result<Design, String> {
    let value = app.run("tin.junction.get", json!({"name":name}))?;
    serde_json::from_value(value).map_err(|error| error.to_string())
}

pub(crate) fn open(app: &mut CadApp) -> Result<Value, String> {
    if !available(app) {
        return Err(t("Open the Model tab to fit a junction.").into());
    }
    let state = app.session.state().map_err(|error| error.to_string())?;
    let (uid, revision) = (state.uid, state.revision);
    if app.junction.as_ref().is_none_or(|state| state.uid != uid) {
        let surfaces = strings(app, "tin.surfaces", "surfaces")?;
        let saved = strings(app, "tin.junction.list", "junctions")?;
        let (design, status) = if let Some(name) = saved.first() {
            match load(app, name) {
                Ok(design) => (design, None),
                Err(error) => (new_design(app), Some(error)),
            }
        } else {
            (new_design(app), None)
        };
        app.junction = Some(State { uid, revision, surfaces, saved, design, preview: None, preview_layer: 0, status, focus: true });
    }
    app.ui.dialog = Some(DIALOG.into());
    Ok(Value::Null)
}

fn surface_box(ui: &mut egui::Ui, label: &'static str, choices: &[String], value: &mut String, optional: bool) {
    let caption = ui.label(t(label));
    let button = craft_ui::ComboBox::from_id_salt(label)
        .selected_text(if value.is_empty() { t(if optional { "None" } else { "Choose a surface" }) } else { value.as_str() })
        .width(180.0)
        .show_ui(ui, |ui| {
            if optional && ui.selectable_label(value.is_empty(), t("None")).clicked() {
                value.clear();
            }
            for name in choices {
                ui.selectable_value(value, name.clone(), name);
            }
        })
        .response
        .labelled_by(caption.id);
    record_widget(ui, &button, t(label), "combobox", None);
}

fn fields(ui: &mut egui::Ui, state: &mut State) {
    ui.label(t("Draw a closed polyline around each junction and select the boundaries in the drawing."));
    ui.horizontal_wrapped(|ui| {
        let caption = ui.label(t("Junction Name"));
        let input = ui.text_edit_singleline(&mut state.design.name).labelled_by(caption.id);
        record_widget(ui, &input, t("Junction Name"), "textbox", None);
        if std::mem::take(&mut state.focus) {
            input.request_focus();
        }
    });
    ui.label(crate::tf!("Boundaries selected: {count}", count = state.design.boundaries.len()));
    ui.horizontal_wrapped(|ui| {
        let caption = ui.label(t("Maximum Gap (drawing units)"));
        let input = ui
            .add(egui::DragValue::new(&mut state.design.maximum_gap).range(0.0..=1e12).speed(0.01))
            .labelled_by(caption.id)
            .on_hover_text(t("Fill gaps between the two surfaces inside the selected boundaries. Zero requires a shared seam."));
        record_widget(ui, &input, t("Maximum Gap (drawing units)"), "textbox", None);
    });
    let mut raw = state.design.raw_top.clone().unwrap_or_default();
    ui.horizontal_wrapped(|ui| surface_box(ui, "Raw Top Surface", &state.surfaces, &mut raw, true));
    state.design.raw_top = (!raw.is_empty()).then_some(raw);

    let mut remove = None;
    for (index, pair) in state.design.pairs.iter_mut().enumerate() {
        ui.push_id(("junction-pair", index), |ui| {
            ui.separator();
            if index == 0 {
                ui.strong(t("Top Surface"));
            }
            ui.horizontal_wrapped(|ui| {
                surface_box(ui, "Main Surface", &state.surfaces, &mut pair.main, false);
                surface_box(ui, "Joining Surface", &state.surfaces, &mut pair.branch, false);
            });
            if index > 0 {
                ui.horizontal_wrapped(|ui| {
                    let caption = ui.label(t("Minimum Thickness"));
                    let input = ui.add(egui::DragValue::new(&mut pair.minimum_thickness).range(0.0..=1e12).speed(0.01)).labelled_by(caption.id);
                    record_widget(ui, &input, t("Minimum Thickness"), "textbox", None);
                    if button(ui, "Remove Layer Pair", true) {
                        remove = Some(index);
                    }
                });
            }
        });
    }
    if let Some(index) = remove {
        state.design.pairs.remove(index);
    }
    if button(ui, "Add Layer Below", state.design.pairs.len() < 12) {
        state.design.pairs.push(Pair::default());
    }
    let label = t("Hide Source Surfaces After Build");
    let show = ui.checkbox(&mut state.design.show_result, label);
    record_widget(ui, &show, label, "checkbox", Some(state.design.show_result));
}

fn button(ui: &mut egui::Ui, label: &'static str, enabled: bool) -> bool {
    let response = ui.add_enabled(enabled, egui::Button::new(t(label)));
    record_widget(ui, &response, t(label), "button", None);
    response.clicked()
}

fn preview_report(ui: &mut egui::Ui, state: &mut State) {
    let Some(preview) = &state.preview else { return };
    ui.separator();
    if let Some(issue) = &preview.boundary_issue {
        let mut messages = Vec::new();
        if !issue.empty_handles.is_empty() {
            messages.push(crate::tf!(
                "No shared seam or gap within the allowed width for {surface} inside the marked boundaries ({handles}).",
                surface = issue.surface,
                handles = issue.empty_handles.join(", ")
            ));
        }
        if !issue.outside_seams.is_empty() {
            messages.push(t("The marked seams outside the selected boundaries have different heights. Enclose those seams to fit them.").into());
        }
        let label = ui.label(messages.join("\n"));
        ui.ctx().accesskit_node_builder(label.id, |node| node.set_live(egui::accesskit::Live::Polite));
    }
    for (i, (pair, layer)) in state.design.pairs.iter().zip(&preview.layers).enumerate() {
        let result = ui.selectable_value(&mut state.preview_layer, i, &pair.branch);
        record_widget(ui, &result, &pair.branch, "button", Some(state.preview_layer == i));
        ui.label(crate::tf!(
            "Maximum height change {change} · Steepest transition triangle {grade}%",
            change = format!("{:.3}", layer.maximum_change),
            grade = format!("{:.1}", layer.maximum_grade)
        ));
        if let Some(thickness) = layer.minimum_thickness {
            ui.label(crate::tf!("Minimum fitted thickness {thickness}", thickness = format!("{thickness:.3}")));
        }
        if layer.conflict_count > 0 {
            ui.label(crate::tf!("Thickness conflicts: {count}", count = layer.conflict_count));
        }
        if !layer.gap_preview.is_empty() {
            ui.label(crate::tf!("Gap fill highlighted in the drawing ({count} triangles).", count = layer.gap_preview.len()));
        }
    }
}

pub(crate) fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    let Some(mut state) = app.junction.take() else {
        *open = false;
        return;
    };
    let Ok(doc) = app.session.state() else {
        *open = false;
        return;
    };
    if doc.uid != state.uid || !available(app) {
        *open = false;
        return;
    }
    if doc.revision != state.revision {
        state.revision = doc.revision;
        state.preview = None;
        match (strings(app, "tin.surfaces", "surfaces"), strings(app, "tin.junction.list", "junctions")) {
            (Ok(surfaces), Ok(saved)) => {
                state.surfaces = surfaces;
                state.saved = saved;
            }
            (Err(error), _) | (_, Err(error)) => state.status = Some(error),
        }
    }
    let before = state.design.clone();
    let mut pick = false;
    let mut pick_guides = false;
    let mut preview = false;
    let mut build = false;
    let mut create = false;
    let mut load_name = None;
    egui::Window::new(t("Junction Fit")).id(egui::Id::unique(DIALOG)).open(open).resizable(true).default_width(620.0).vscroll(true).show(ctx, |ui| {
        if !state.saved.is_empty() {
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(t("Saved Junction"));
                let combo = craft_ui::ComboBox::from_id_salt("junction-saved")
                    .selected_text(&state.design.name)
                    .show_ui(ui, |ui| {
                        for name in &state.saved {
                            if ui.selectable_label(name.eq_ignore_ascii_case(&state.design.name), name).clicked() {
                                load_name = Some(name.clone());
                            }
                        }
                    })
                    .response
                    .labelled_by(label.id);
                record_widget(ui, &combo, t("Saved Junction"), "combobox", None);
                create = button(ui, "New Junction", true);
            });
        }
        pick = button(ui, "Use Selected Boundaries", !app.session.selection().is_empty());
        ui.horizontal_wrapped(|ui| {
            pick_guides = button(ui, "Use Selected Guide Lines", !app.session.selection().is_empty());
            if !state.design.guide_lines.is_empty() {
                ui.label(crate::tf!("Additional guides: {count}", count = state.design.guide_lines.len()));
                if button(ui, "Clear Guide Selection", true) {
                    state.design.guide_lines.clear();
                }
            }
        });
        fields(ui, &mut state);
        if before != state.design {
            state.preview = None;
            state.status = None;
        }
        preview_report(ui, &mut state);
        ui.horizontal_wrapped(|ui| {
            preview = button(ui, "Preview Junction", state.design.ready());
            let can_build = state.preview.as_ref().is_none_or(|preview| preview.ready);
            build = button(ui, "Build Junction", state.design.ready() && can_build);
        });
        if let Some(status) = &state.status {
            let label = ui.label(status);
            ui.ctx().accesskit_node_builder(label.id, |node| node.set_live(egui::accesskit::Live::Polite));
        }
    });
    if create {
        state.design = new_design(app);
        state.status = None;
        state.preview = None;
        state.focus = true;
    } else if let Some(name) = load_name {
        match load(app, &name) {
            Ok(design) => {
                state.design = design;
                state.status = None;
                state.preview = None;
            }
            Err(error) => state.status = Some(error),
        }
    } else if pick_guides {
        state.status = app
            .run("tin.junction.selectguides", json!({}))
            .and_then(|value| serde_json::from_value(value["handles"].clone()).map_err(|error| error.to_string()))
            .map(|handles| {
                state.design.guide_lines = handles;
                state.preview = None;
            })
            .err();
    } else if pick {
        state.status = app
            .run("tin.junction.boundaries", json!({}))
            .and_then(|value| serde_json::from_value(value["handles"].clone()).map_err(|error| error.to_string()))
            .map(|handles| {
                state.design.boundaries = handles;
                state.preview = None;
            })
            .err();
    } else if preview {
        state.status = match app
            .run("tin.junction.preview", json!(state.design))
            .and_then(|value| serde_json::from_value::<Preview>(value).map_err(|error| error.to_string()))
        {
            Ok(preview) => {
                let message = if preview.boundary_issue.is_some() {
                    t("Boundary problems are marked in the drawing.")
                } else {
                    t("Junction preview shown in the drawing.")
                };
                state.preview = Some(preview);
                state.preview_layer = 0;
                Some(message.into())
            }
            Err(error) => {
                state.preview = None;
                Some(error)
            }
        };
    } else if build {
        state.status = match app.run("tin.junction.build", json!(state.design)) {
            Ok(value) => {
                state.preview = None;
                let count = value["surfaces"].as_array().map_or(0, Vec::len);
                let guides = value["guides"].as_u64().unwrap_or_default();
                Some(crate::tf!("Built {count} fitted junction surfaces and {guides} guide lines.", count = count, guides = guides))
            }
            Err(error) => {
                if let Ok(preview) = app
                    .run("tin.junction.preview", json!(state.design))
                    .and_then(|value| serde_json::from_value::<Preview>(value).map_err(|error| error.to_string()))
                    && !preview.ready
                {
                    state.preview = Some(preview);
                    state.preview_layer = 0;
                }
                Some(error)
            }
        };
    }
    app.junction = Some(state);
}

pub(crate) fn paint_preview(app: &CadApp, painter: &egui::Painter, project: impl Fn(Vec3) -> Option<Pos2>) {
    if app.ui.dialog.as_deref() != Some(DIALOG) {
        return;
    }
    let Some(state) = &app.junction else { return };
    if app.session.state().ok().is_none_or(|doc| doc.uid != state.uid || doc.revision != state.revision) {
        return;
    }
    let Some(preview) = &state.preview else { return };
    let palette = Tokens::get();
    if let Some(issue) = &preview.boundary_issue {
        for (lines, color) in [(&issue.inside_seams, palette.snap), (&issue.outside_seams, palette.warn)] {
            for line in lines {
                if let [Some(a), Some(b)] = line.map(&project) {
                    painter.line_segment([a, b], Stroke::new(3.0, color));
                }
            }
        }
        for (outline, handle) in issue.empty_outlines.iter().zip(&issue.empty_handles) {
            let screen: Vec<_> = outline.iter().copied().filter_map(&project).collect();
            if screen.len() == outline.len() && !screen.is_empty() {
                let center = egui::Rect::from_points(&screen).center();
                painter.add(egui::Shape::closed_line(screen, Stroke::new(3.0, palette.warn)));
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    crate::tf!("No connection ({handle})", handle = handle),
                    crate::theme::body(),
                    palette.warn,
                );
            }
        }
        return;
    }
    let Some(layer) = preview.layers.get(state.preview_layer) else { return };
    for (triangles, color) in [(&layer.preview, palette.accent.linear_multiply(0.35)), (&layer.gap_preview, palette.snap.linear_multiply(0.55))] {
        let mut mesh = egui::Mesh::default();
        for triangle in triangles {
            let [Some(a), Some(b), Some(c)] = triangle.map(&project) else { continue };
            if !painter.clip_rect().intersects(egui::Rect::from_points(&[a, b, c])) {
                continue;
            }
            let base = mesh.vertices.len() as u32;
            for p in [a, b, c] {
                mesh.colored_vertex(p, color);
            }
            mesh.add_triangle(base, base + 1, base + 2);
        }
        if !mesh.is_empty() {
            painter.add(mesh);
        }
    }
    for line in &layer.seams {
        if let [Some(a), Some(b)] = line.map(&project) {
            painter.line_segment([a, b], Stroke::new(2.5, palette.snap));
        }
    }
    for &point in layer.conflicts.iter().take(2_000) {
        if let Some(p) = project(point) {
            for d in [egui::vec2(4.0, 4.0), egui::vec2(4.0, -4.0)] {
                painter.line_segment([p - d, p + d], Stroke::new(2.5, palette.hover));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn opens_from_the_terrain_command_and_previews_selected_junction_boundaries() {
        let mut session = cadcraft_engine::Session::default();
        for (name, x, z) in [("Main", [-4, 0], 10.0), ("Branch", [1, 6], 10.25)] {
            session
                .execute(
                    "tin",
                    &json!({"name":name, "standalone":true,
                "points":[[x[0],-2,z],[x[1],-2,z],[x[1],2,z],[x[0],2,z]]}),
                )
                .unwrap();
        }
        let ring = session.execute("pline", &json!({"vertices":[[-2,-3],[4,-3],[4,3],[-2,3]],"closed":true})).unwrap();
        let extra = session.execute("pline", &json!({"vertices":[[4.5,-3],[6.5,-3],[6.5,3],[4.5,3]],"closed":true})).unwrap();
        session.execute("select", &json!({"handles":[ring["handle"],extra["handle"]]})).unwrap();
        let mut app = CadApp::new(session, Default::default());
        app.start(COMMAND);
        let mut h =
            Harness::builder().with_size(egui::vec2(1000.0, 720.0)).build_ui_state(|ui, app: &mut CadApp| crate::dialogs::show(app, ui.ctx()), app);
        h.run_steps(4);
        h.get_by_label("Use Selected Boundaries").click_accesskit();
        h.run_steps(4);
        for (label, name) in [("Main Surface", "Main"), ("Joining Surface", "Branch")] {
            h.get_by_role_and_label(egui::Role::ComboBox, label).click();
            h.run_steps(4);
            h.get_by_role_and_label(egui::Role::Button, name).click();
            h.run_steps(4);
        }
        h.get_by_label("Preview Junction").click_accesskit();
        h.run_steps(4);
        let preview = h.state().junction.as_ref().unwrap().preview.as_ref().unwrap();
        assert!(!preview.ready);
        assert_eq!(preview.boundary_issue.as_ref().unwrap().empty_handles, [extra["handle"].as_str().unwrap()]);
        assert!(h.state().session.doc().unwrap().groups.iter().all(|group| group.name != "Junction - Branch"));
        h.state_mut().session.execute("select", &json!({"handles":[ring["handle"]]})).unwrap();
        h.run_steps(4);
        h.get_by_label("Use Selected Boundaries").click_accesskit();
        h.run_steps(4);
        h.get_by_label("Preview Junction").click_accesskit();
        h.run_steps(4);
        assert!(h.state().junction.as_ref().unwrap().preview.as_ref().is_some_and(|p| p.ready && !p.layers[0].gap_preview.is_empty()));
        h.get_by_label("Build Junction").click_accesskit();
        h.run_steps(4);
        assert!(
            h.state().session.doc().unwrap().groups.iter().any(|group| group.name == "Junction - Branch" && group.is_standalone_terrain_surface())
        );
    }
}
