//! Detect and edit pile outlines in an open point cloud.
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{CadApp, control::record_widget, i18n::t};

pub(crate) const COMMAND: &str = "ui.pile.vectorization";
pub(crate) const DIALOG: &str = "pile_vectorization";

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Pile {
    group: String,
    bottom: [f64; 3],
    top: [f64; 3],
    yaw: f64,
    width: f64,
    #[serde(default)]
    support_count: usize,
    #[serde(default)]
    supported_faces: usize,
    #[serde(default)]
    rms: f64,
    #[serde(default)]
    estimated_bottom: bool,
    #[serde(default)]
    handles: Vec<String>,
    #[serde(default)]
    fit_stats_at_initial_pose: bool,
    #[serde(skip)]
    move_by: [f64; 3],
    #[serde(skip)]
    saved_bottom: [f64; 3],
    #[serde(skip)]
    saved_top: [f64; 3],
    #[serde(skip)]
    saved_yaw: f64,
    #[serde(skip)]
    saved_width: f64,
}

pub(crate) struct State {
    piles: Vec<Pile>,
    width: f64,
    width_initialized: bool,
    drawing_unit_code: Option<u32>,
    manual_bottom: [f64; 3],
    manual_top: [f64; 3],
    selected_group: Option<String>,
    message: Option<String>,
    focus: bool,
    document_uid: Option<u64>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            piles: Vec::new(),
            width: 0.35,
            width_initialized: false,
            drawing_unit_code: None,
            manual_bottom: [0.0; 3],
            manual_top: [0.0, 0.0, 1.0],
            selected_group: None,
            message: None,
            focus: false,
            document_uid: None,
        }
    }
}

impl Default for Pile {
    fn default() -> Self {
        Self {
            group: String::new(),
            bottom: [0.0; 3],
            top: [0.0, 0.0, 1.0],
            yaw: 0.0,
            width: 0.35,
            support_count: 0,
            supported_faces: 0,
            rms: 0.0,
            estimated_bottom: false,
            handles: Vec::new(),
            fit_stats_at_initial_pose: false,
            move_by: [0.0; 3],
            saved_bottom: [0.0; 3],
            saved_top: [0.0, 0.0, 1.0],
            saved_yaw: 0.0,
            saved_width: 0.35,
        }
    }
}

pub(crate) fn available(app: &CadApp) -> bool {
    app.session.state().is_ok_and(|state| state.space == cadcraft_doc::Space::Model && state.block_editor().is_none())
}

fn has_cloud(app: &CadApp) -> bool {
    app.session.state().is_ok_and(|state| state.doc.point_cloud.is_some())
}

pub(crate) fn open(app: &mut CadApp) -> Result<Value, String> {
    if !available(app) {
        return Err(t("Open the Model tab to manage concrete piles.").into());
    }
    sync_document(app);
    app.pile_vectorization.focus = true;
    app.pile_vectorization.message = None;
    match app.run("pile.list", json!({})) {
        Ok(value) => refresh(&mut app.pile_vectorization, value),
        Err(error) => app.pile_vectorization.message = Some(error),
    }
    app.ui.dialog = Some(DIALOG.into());
    Ok(Value::Null)
}

pub(crate) fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    if !available(app) {
        *open = false;
        return;
    }
    let focus = std::mem::take(&mut app.pile_vectorization.focus);
    let id = egui::Id::unique(DIALOG);
    let previous_focus = id.with("previous_focus");
    if focus {
        ctx.data_mut(|data| data.insert_temp(previous_focus, ctx.memory(|memory| memory.focused())));
    }
    let response = crate::modal::instant(ctx, id).show(ctx, |ui| {
        ui.set_min_width(510.0);
        ui.heading(t("Pile Vectorization"));
        egui::ScrollArea::vertical().max_height(ctx.content_rect().height() - 90.0).show(ui, |ui| controls(app, ui, focus));
        let close = ui.button(t("Close"));
        record_widget(ui, &close, t("Close"), "button", None);
        if close.clicked() {
            ui.close();
        }
    });
    if response.should_close() {
        let previous = ctx.data_mut(|data| data.remove_temp::<Option<egui::Id>>(previous_focus)).flatten();
        ctx.data_mut(|data| data.insert_temp(id.with("focus_after_close"), previous));
        ctx.request_repaint();
        *open = false;
    }
}

pub(crate) fn restore_focus(ctx: &egui::Context) {
    let id = egui::Id::unique(DIALOG);
    let key = id.with("focus_after_close");
    let Some(target) = ctx.data(|data| data.get_temp::<Option<egui::Id>>(key)).flatten() else { return };
    match ctx.memory(|memory| memory.top_modal_layer()) {
        None => {
            ctx.data_mut(|data| data.remove_temp::<Option<egui::Id>>(key));
            ctx.memory_mut(|memory| memory.request_focus(target));
        }
        Some(layer) if layer == egui::Modal::default_area(id).layer() => ctx.request_repaint(),
        _ => {}
    }
}

fn controls(app: &mut CadApp, ui: &mut egui::Ui, focus: bool) {
    if sync_document(app) {
        reload_piles(app);
    }
    let cloud_open = has_cloud(app);
    let selected_handles = app.session.selection().into_iter().map(|handle| handle.hex()).collect::<Vec<_>>();
    let mut run_detection = false;
    let mut refresh_list = false;
    let place_pile;
    let mut edit = None;
    let mut movement = None;
    {
        let state = &mut app.pile_vectorization;
        ui.label(t("Find square pile outlines in the current point cloud. Detected piles create four corner lines and a centerline."));
        let width_label = ui.label(t("Pile width (drawing units)"));
        let width = ui.add(egui::DragValue::new(&mut state.width).speed(0.01).range(0.01..=1000.0));
        let width = width.labelled_by(width_label.id);
        record_widget(ui, &width, t("Pile width (drawing units)"), "number input", None);
        let mut detect_response = None;
        ui.horizontal(|ui| {
            let detect = ui.add_enabled(cloud_open, egui::Button::new(t("Detect piles")));
            record_widget(ui, &detect, t("Detect piles"), "button", None);
            run_detection = detect.clicked();
            detect_response = Some(detect);
            let reload = ui.button(t("Refresh list"));
            record_widget(ui, &reload, t("Refresh list"), "button", None);
            refresh_list = reload.clicked();
        });
        if focus && let Some(response) = detect_response {
            response.request_focus();
        }
        if state.piles.is_empty() {
            if cloud_open {
                ui.label(t("No detected piles are listed. Run Detect piles, or add one manually below."));
            } else {
                ui.label(t("No point cloud is open. Existing piles can still be edited or added manually."));
            }
        } else {
            ui.heading(t("Candidates"));
            if focus && let Some(selected) = state.piles.iter().find(|pile| pile.handles.iter().any(|member| selected_handles.contains(member))) {
                state.selected_group = Some(selected.group.clone());
            }
            let mut selected_by_click = None;
            egui::ScrollArea::vertical().max_height(210.0).show(ui, |ui| {
                for pile in &state.piles {
                    ui.horizontal(|ui| {
                        let selected = state.selected_group.as_deref() == Some(pile.group.as_str());
                        let label = format!("{} · {}", t("Pile"), pile.group);
                        let select = ui.selectable_label(selected, &label);
                        record_widget(ui, &select, &label, "list item", Some(selected));
                        if select.clicked() {
                            selected_by_click = Some(pile.group.clone());
                        }
                        if pile.fit_stats_at_initial_pose {
                            ui.label(format!("{} {:.4} · {}/4 {}", t("RMS"), pile.rms, pile.supported_faces, t("faces")));
                            if pile.supported_faces < 2 {
                                ui.colored_label(crate::theme::Tokens::get().warn, t("Low support"));
                            }
                        } else {
                            ui.label(t("Manually added"));
                        }
                        if pile.estimated_bottom {
                            ui.label(t("Base estimated"));
                        }
                    });
                }
            });
            if let Some(group) = selected_by_click {
                state.selected_group = Some(group);
            }
            if let Some(group) = state.selected_group.as_deref()
                && let Some(pile) = state.piles.iter_mut().find(|pile| pile.group == group)
            {
                ui.separator();
                ui.heading(format!("{} · {}", t("Selected pile"), pile.group));
                if pile.fit_stats_at_initial_pose {
                    ui.label(t("Initial fit RMS: {value}").replace("{value}", &format!("{:.4}", pile.rms)));
                    ui.label(
                        t("Initial fit support: {points} points, {faces} faces")
                            .replace("{points}", &pile.support_count.to_string())
                            .replace("{faces}", &pile.supported_faces.to_string()),
                    );
                    if pile.supported_faces < 2 {
                        ui.colored_label(crate::theme::Tokens::get().warn, t("Low face support; check this candidate."));
                    }
                }
                if pile.estimated_bottom {
                    ui.label(t("Base estimated from surrounding ground."));
                }
                vector_editor(ui, "Bottom", &mut pile.bottom);
                vector_editor(ui, "Top", &mut pile.top);
                length_editor(ui, pile);
                inclination_editor(ui, pile);
                ui.horizontal(|ui| {
                    number(ui, "Rotation around pile axis (degrees)", &mut pile.yaw, 0.5);
                    number(ui, "Width", &mut pile.width, 0.01);
                });
                local_move_editor(ui, &mut pile.move_by);
                let move_button = ui.button(t("Move pile"));
                record_widget(ui, &move_button, t("Move pile"), "button", None);
                if move_button.clicked() && pile.move_by != [0.0; 3] {
                    movement = Some((pile.clone(), pile.move_by));
                }
                let dirty = pose_changed(pile);
                let apply = ui.add_enabled(dirty, egui::Button::new(t("Apply edits")));
                record_widget(ui, &apply, t("Apply edits"), "button", Some(dirty));
                if apply.clicked() {
                    edit = Some(pile.clone());
                }
            }
        }
        ui.separator();
        ui.heading(t("Add pile manually"));
        vector_editor(ui, "Bottom", &mut state.manual_bottom);
        vector_editor(ui, "Top", &mut state.manual_top);
        let place = ui.button(t("Add pile"));
        record_widget(ui, &place, t("Add pile"), "button", None);
        place_pile = place.clicked();
        if let Some(message) = &state.message {
            ui.label(message);
        }
    }
    if run_detection {
        let width = app.pile_vectorization.width;
        match app.run("pile.detect", json!({"width":width,"unitCode":app.pile_vectorization.drawing_unit_code})) {
            Ok(_) => {
                app.pile_vectorization.message = Some(t("Pile detection completed. Review the candidates below.").into());
                app.set_status(t("Pile detection completed."));
                reload_piles(app);
            }
            Err(error) => {
                app.set_status(error.clone());
                app.pile_vectorization.message = Some(error);
            }
        }
    }
    if refresh_list {
        reload_piles(app);
    }
    let mut saved = false;
    if let Some(pile) = edit {
        saved = apply_edit(app, pile);
    } else if let Some((pile, delta)) = movement {
        saved = apply_move(app, pile, delta);
    }
    if saved && reload_piles(app) {
        app.set_status(t("Pile edits applied."));
    }
    if place_pile {
        let state = &app.pile_vectorization;
        let params = json!({"bottom":state.manual_bottom,"top":state.manual_top,"yaw":0.0,"width":state.width.max(0.01)});
        match app.run("pile.place", params) {
            Ok(_) => {
                reload_piles(app);
                app.pile_vectorization.message = Some(t("Pile added.").into());
                app.set_status(t("Pile added."));
            }
            Err(error) => {
                app.set_status(error.clone());
                app.pile_vectorization.message = Some(error);
            }
        }
    }
}

fn vector_editor(ui: &mut egui::Ui, label: &'static str, value: &mut [f64; 3]) {
    ui.horizontal(|ui| {
        ui.label(t(label));
        for (axis, coordinate) in ["X", "Y", "Z"].into_iter().zip(value) {
            let response = ui.add(egui::DragValue::new(coordinate).speed(0.01).range(-1.0e9..=1.0e9).prefix(format!("{axis} ")));
            let name = format!("{} {axis}", t(label));
            record_widget(ui, &response, &name, "number input", None);
        }
    });
}

fn local_move_editor(ui: &mut egui::Ui, value: &mut [f64; 3]) {
    ui.horizontal(|ui| {
        ui.label(t("Move along pile axes"));
        for (axis, coordinate) in ["Local X", "Local Y", "Pile axis"].into_iter().zip(value) {
            let response = ui.add(egui::DragValue::new(coordinate).speed(0.01).range(-1.0e9..=1.0e9).prefix(format!("{} ", t(axis))));
            record_widget(ui, &response, t(axis), "number input", None);
        }
    });
}

fn number(ui: &mut egui::Ui, label: &'static str, value: &mut f64, speed: f64) {
    let response = ui.add(egui::DragValue::new(value).speed(speed).range(-1.0e9..=1.0e9).prefix(format!("{} ", t(label))));
    record_widget(ui, &response, t(label), "number input", None);
}

fn inclination_editor(ui: &mut egui::Ui, pile: &mut Pile) {
    let vertical = pile.top[2] - pile.bottom[2];
    if vertical.abs() < f64::EPSILON {
        return;
    }
    let mut x = ((pile.top[0] - pile.bottom[0]) / vertical).atan().to_degrees();
    let mut y = ((pile.top[1] - pile.bottom[1]) / vertical).atan().to_degrees();
    ui.horizontal(|ui| {
        ui.label(t("Inclination"));
        let x_label = t("Inclination X (degrees)");
        let xr = ui.add(egui::DragValue::new(&mut x).speed(0.25).range(-80.0..=80.0).prefix("X "));
        record_widget(ui, &xr, x_label, "number input", None);
        if xr.changed() {
            pile.top[0] = pile.bottom[0] + vertical * x.to_radians().tan();
        }
        let yr = ui.add(egui::DragValue::new(&mut y).speed(0.25).range(-80.0..=80.0).prefix("Y "));
        record_widget(ui, &yr, t("Inclination Y (degrees)"), "number input", None);
        if yr.changed() {
            pile.top[1] = pile.bottom[1] + vertical * y.to_radians().tan();
        }
    });
}

fn length_editor(ui: &mut egui::Ui, pile: &mut Pile) {
    let delta = [pile.top[0] - pile.bottom[0], pile.top[1] - pile.bottom[1], pile.top[2] - pile.bottom[2]];
    let length = delta.iter().map(|coordinate| coordinate * coordinate).sum::<f64>().sqrt();
    if length <= f64::EPSILON {
        return;
    }
    let mut edited = length;
    let label = t("Pile length (drawing units)");
    let response = ui.add(egui::DragValue::new(&mut edited).speed(0.01).range(0.01..=1.0e9).prefix(format!("{label} ")));
    record_widget(ui, &response, label, "number input", None);
    if response.changed() {
        for (i, offset) in delta.into_iter().enumerate() {
            pile.top[i] = pile.bottom[i] + offset * edited / length;
        }
    }
}

fn apply_edit(app: &mut CadApp, pile: Pile) -> bool {
    match app.run("pile.edit", json!({"group":pile.group,"bottom":pile.bottom,"top":pile.top,"yaw":pile.yaw.to_radians(),"width":pile.width})) {
        Ok(_) => true,
        Err(error) => {
            app.set_status(error.clone());
            app.pile_vectorization.message = Some(error);
            false
        }
    }
}

fn pose_changed(pile: &Pile) -> bool {
    pile.bottom != pile.saved_bottom || pile.top != pile.saved_top || pile.yaw != pile.saved_yaw || pile.width != pile.saved_width
}

fn sync_document(app: &mut CadApp) -> bool {
    let uid = app.session.state().ok().map(|state| state.uid);
    if app.pile_vectorization.document_uid == uid {
        return false;
    }
    let state = &mut app.pile_vectorization;
    state.document_uid = uid;
    state.piles.clear();
    state.width = 0.35;
    state.width_initialized = false;
    state.drawing_unit_code = None;
    state.manual_bottom = [0.0; 3];
    state.manual_top = [0.0, 0.0, 1.0];
    state.selected_group = None;
    state.message = None;
    true
}

fn apply_move(app: &mut CadApp, mut pile: Pile, delta: [f64; 3]) -> bool {
    let pose = cadcraft_geom::pile::Pile {
        bottom: cadcraft_geom::Vec3::new(pile.bottom[0], pile.bottom[1], pile.bottom[2]),
        top: cadcraft_geom::Vec3::new(pile.top[0], pile.top[1], pile.top[2]),
        yaw: pile.yaw.to_radians(),
        width: pile.width,
    };
    if let Some([x, y, axis]) = pose.frame() {
        let shift = x * delta[0] + y * delta[1] + axis * delta[2];
        for (i, offset) in [shift.x, shift.y, shift.z].into_iter().enumerate() {
            pile.bottom[i] += offset;
            pile.top[i] += offset;
        }
    }
    apply_edit(app, pile)
}

fn reload_piles(app: &mut CadApp) -> bool {
    match app.run("pile.list", json!({})) {
        Ok(value) => {
            refresh(&mut app.pile_vectorization, value);
            true
        }
        Err(error) => {
            app.set_status(error.clone());
            app.pile_vectorization.message = Some(error);
            false
        }
    }
}

fn refresh(state: &mut State, value: Value) {
    state.drawing_unit_code = value.get("drawingUnitCode").and_then(Value::as_u64).and_then(|code| u32::try_from(code).ok());
    if !state.width_initialized
        && let Some(width) = value.get("defaultWidth").and_then(Value::as_f64).filter(|width| width.is_finite() && *width > 0.0)
    {
        state.width = width;
        state.width_initialized = true;
    }
    match serde_json::from_value::<Vec<Pile>>(value.get("piles").cloned().unwrap_or(Value::Null)) {
        Ok(mut piles) => {
            for pile in &mut piles {
                pile.yaw = pile.yaw.to_degrees();
                pile.saved_bottom = pile.bottom;
                pile.saved_top = pile.top;
                pile.saved_yaw = pile.yaw;
                pile.saved_width = pile.width;
            }
            state.selected_group = state
                .selected_group
                .take()
                .filter(|group| piles.iter().any(|pile| &pile.group == group))
                .or_else(|| piles.first().map(|pile| pile.group.clone()));
            if !state.width_initialized
                && let Some(pile) = piles.first()
            {
                state.width = pile.width;
                state.width_initialized = true;
            }
            state.piles = piles;
        }
        Err(error) => state.message = Some(format!("{}: {error}", t("Could not read pile list"))),
    }
}
