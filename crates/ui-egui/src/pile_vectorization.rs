//! Detect and edit pile outlines in an open point cloud.
use cadcraft_doc::Handle;
use cadcraft_geom::{
    Vec2, Vec3,
    pile::{Pile as PilePose, TiltPivot},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{CadApp, control::record_widget, i18n::t};

pub(crate) const COMMAND: &str = "ui.pile.vectorization";
pub(crate) const EDIT_COMMAND: &str = "ui.pile.edit";
const WINDOW_ID: &str = "pile_vectorization";

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Pile {
    group: String,
    bottom: [f64; 3],
    top: [f64; 3],
    yaw: f64,
    width: f64,
    #[serde(default)]
    color_support: Option<f64>,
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
    use_color: bool,
    drawing_unit_code: Option<u32>,
    manual_bottom: [f64; 3],
    manual_top: [f64; 3],
    selected_group: Option<String>,
    message: Option<String>,
    visible: bool,
    focus: bool,
    document_uid: Option<u64>,
    document_revision: Option<u64>,
    canvas_selection: Vec<Handle>,
    adjustments: Adjustments,
    top_pick: Option<TopPick>,
}

struct Adjustments {
    move_step: f64,
    angle_step: f64,
    move_whole: bool,
    tilt_pivot: TiltPivot,
}

struct TopPick {
    pile: Pile,
    members: Vec<Handle>,
    move_whole: bool,
    document: u64,
    revision: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            piles: Vec::new(),
            width: 0.35,
            width_initialized: false,
            use_color: true,
            drawing_unit_code: None,
            manual_bottom: [0.0; 3],
            manual_top: [0.0, 0.0, 1.0],
            selected_group: None,
            message: None,
            visible: false,
            focus: false,
            document_uid: None,
            document_revision: None,
            canvas_selection: Vec::new(),
            adjustments: Adjustments { move_step: 0.01, angle_step: 1.0, move_whole: false, tilt_pivot: TiltPivot::Base },
            top_pick: None,
        }
    }
}

impl Pile {
    fn pose(&self) -> PilePose {
        PilePose {
            bottom: Vec3::new(self.bottom[0], self.bottom[1], self.bottom[2]),
            top: Vec3::new(self.top[0], self.top[1], self.top[2]),
            yaw: self.yaw.to_radians(),
            width: self.width,
        }
    }

    fn update_pose(&mut self, pose: PilePose) {
        self.bottom = [pose.bottom.x, pose.bottom.y, pose.bottom.z];
        self.top = [pose.top.x, pose.top.y, pose.top.z];
        self.yaw = pose.yaw.to_degrees();
        self.width = pose.width;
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
            color_support: None,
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
    app.pile_vectorization.visible = true;
    app.pile_vectorization.focus = true;
    app.pile_vectorization.message = None;
    reload_piles(app);
    Ok(Value::Null)
}

pub(crate) fn show(app: &mut CadApp, ctx: &egui::Context) {
    if !app.pile_vectorization.visible || !available(app) {
        cancel_top_pick(app);
        return;
    }
    if app.pile_vectorization.top_pick.is_some() && !top_pick_pending(app) {
        cancel_top_pick(app);
    }
    let revision = app.session.state().ok().map(|state| state.revision);
    if sync_document(app) || app.pile_vectorization.document_revision != revision {
        reload_piles(app);
    }
    let focus = app.pile_vectorization.focus;
    follow_selection(app, focus);
    let bounds = ctx.content_rect();
    let width = 370.0_f32.min((bounds.width() - 24.0).max(0.0));
    let mut visible = true;
    egui::Window::new(t("Pile Vectorization"))
        .id(egui::Id::unique(WINDOW_ID))
        .open(&mut visible)
        .default_pos(bounds.right_top() + egui::vec2(-width - 16.0, 64.0))
        .default_width(width)
        .default_height((bounds.height() - 112.0).clamp(280.0, 615.0))
        .constrain_to(bounds)
        .resizable(true)
        .vscroll(true)
        .show(ctx, |ui| {
            // A new egui window may first run a hidden sizing pass. Request
            // focus once its controls can actually take keyboard input.
            let focus_now = focus && !ui.is_sizing_pass() && ui.is_visible();
            controls(app, ui, focus_now);
            if focus_now {
                app.pile_vectorization.focus = false;
            }
        });
    app.pile_vectorization.visible = visible;
    if !visible {
        cancel_top_pick(app);
    }
}

#[derive(Default)]
struct Actions {
    select: Option<usize>,
    center_view: bool,
    detect: bool,
    refresh: bool,
    place: bool,
    edit: Option<Pile>,
    movement: Option<(Pile, [f64; 3])>,
    pick_top: Option<Pile>,
    cancel_top: bool,
}

fn controls(app: &mut CadApp, ui: &mut egui::Ui, focus: bool) {
    let cloud_open = has_cloud(app);
    let state = &mut app.pile_vectorization;
    let mut actions = Actions::default();
    if state.piles.is_empty() {
        ui.label(t("Detect or add a pile to start editing."));
    } else {
        navigation(ui, state, focus, &mut actions);
        if let Some(pile) = state.piles.iter_mut().find(|p| Some(p.group.as_str()) == state.selected_group.as_deref()) {
            pile_controls(ui, pile, &mut state.adjustments, state.top_pick.is_some(), &mut actions);
        } else {
            ui.label(t("Select a pile in the drawing or choose one from the list."));
        }
    }
    detection_controls(ui, state, cloud_open, focus, &mut actions);
    egui::CollapsingHeader::new(t("Add pile manually")).show(ui, |ui| {
        vector_editor(ui, "Bottom", &mut state.manual_bottom);
        vector_editor(ui, "Top", &mut state.manual_top);
        let can_place = valid_pose(state.manual_bottom, state.manual_top, 0.0, state.width);
        actions.place = button(ui, "Add pile", can_place).clicked();
        if !can_place {
            ui.label(t("A pile needs finite coordinates, distinct endpoints, and a positive width."));
        }
    });
    if let Some(message) = &state.message {
        ui.label(message);
    }
    run_actions(app, actions);
}

fn navigation(ui: &mut egui::Ui, state: &mut State, focus: bool, actions: &mut Actions) {
    let active = state.piles.iter().position(|p| Some(p.group.as_str()) == state.selected_group.as_deref());
    let previous = active.map_or(Some(state.piles.len() - 1), |i| i.checked_sub(1));
    let next = Some(active.map_or(0, |i| i + 1)).filter(|&i| i < state.piles.len());
    let mut preferred_focus = None;
    ui.horizontal_wrapped(|ui| {
        let prev = button(ui, "Previous pile", previous.is_some());
        let next_button = button(ui, "Next pile", next.is_some());
        if prev.clicked() {
            actions.select = previous;
        } else if next_button.clicked() {
            actions.select = next;
        }
        if next_button.enabled() {
            preferred_focus = Some(next_button);
        } else if prev.enabled() {
            preferred_focus = Some(prev);
        }
        actions.center_view = button(ui, "Center view on pile", active.is_some()).clicked();
    });
    let active_label = state.selected_group.as_deref().unwrap_or(t("Choose a pile"));
    let choice = egui::ComboBox::from_id_salt("pile-selection").selected_text(active_label).show_ui(ui, |ui| {
        for (i, pile) in state.piles.iter().enumerate() {
            let selected = active == Some(i);
            let label = format!("{} · {}", t("Pile"), pile.group);
            let choice = ui.selectable_label(selected, &label);
            record_widget(ui, &choice, &label, "list item", Some(selected));
            if choice.clicked() {
                actions.select = Some(i);
                ui.close();
            }
        }
    });
    record_widget(ui, &choice.response, active_label, "combo box", None);
    if focus {
        preferred_focus.unwrap_or(choice.response).request_focus();
    }
}

fn pile_controls(ui: &mut egui::Ui, pile: &mut Pile, settings: &mut Adjustments, picking: bool, actions: &mut Actions) {
    ui.heading(format!("{} · {}", t("Selected pile"), pile.group));
    if picking {
        ui.label(t("Click a point on the cloud or drawing in the 3D view."));
        actions.cancel_top = button(ui, "Cancel top pick", true).clicked();
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if button(ui, "Pick top in 3D", valid_pose(pile.bottom, pile.top, pile.yaw, pile.width)).clicked() {
            actions.pick_top = Some(pile.clone());
        }
        let label = t("Move whole pile");
        let choice = ui.checkbox(&mut settings.move_whole, label).on_hover_text(t("Translate the entire pile to the picked top point."));
        record_widget(ui, &choice, label, "checkbox", Some(settings.move_whole));
    });
    vector_editor(ui, "Top", &mut pile.top);
    orientation_controls(ui, pile, settings, actions);
    movement_controls(ui, pile, &mut settings.move_step, actions);
    length_editor(ui, pile);
    egui::CollapsingHeader::new(t("Base coordinates and width")).show(ui, |ui| {
        vector_editor(ui, "Bottom", &mut pile.bottom);
        number(ui, "Width", &mut pile.width, 0.01);
    });
    let dirty = pose_changed(pile);
    let can_apply = dirty && valid_pose(pile.bottom, pile.top, pile.yaw, pile.width);
    if dirty && !can_apply {
        ui.label(t("Pile edits need finite coordinates, distinct endpoints, and a positive width."));
    }
    if button(ui, "Apply edits", can_apply).clicked() {
        actions.edit = Some(pile.clone());
    }
    if pile.fit_stats_at_initial_pose || pile.estimated_bottom || pile.color_support.is_some() {
        egui::CollapsingHeader::new(t("Fit details")).show(ui, |ui| fit_details(ui, pile));
    }
}

fn orientation_controls(ui: &mut egui::Ui, pile: &mut Pile, settings: &mut Adjustments, actions: &mut Actions) {
    ui.horizontal(|ui| {
        let label = t("Angle step (degrees)");
        let name = ui.label(label);
        let input = ui.add(egui::DragValue::new(&mut settings.angle_step).speed(0.1).range(0.01..=45.0)).labelled_by(name.id);
        record_widget(ui, &input, label, "number input", None);
    });
    let step = settings.angle_step;
    let valid = valid_pose(pile.bottom, pile.top, pile.yaw, pile.width) && step.is_finite() && step > 0.0;
    ui.horizontal_wrapped(|ui| {
        for (sign, label) in [-1.0, 1.0].into_iter().zip(["Rotate -", "Rotate +"]) {
            if button(ui, label, valid).on_hover_text(t("Rotate around the pile axis.")).clicked() {
                let mut draft = pile.clone();
                draft.yaw += sign * step;
                actions.edit = Some(draft);
            }
        }
    });
    number(ui, "Rotation around pile axis (degrees)", &mut pile.yaw, 0.5);
    tilt_pivot_controls(ui, &mut settings.tilt_pivot);
    let pivot = settings.tilt_pivot;
    let Some(inclination) = pile.pose().inclination() else { return };
    let mut degrees = inclination.to_degrees();
    let label = t("Inclination from vertical (degrees)");
    let response = ui.add(egui::DragValue::new(&mut degrees).speed(0.15).range(0.0..=180.0).prefix(format!("{label} ")));
    record_widget(ui, &response, label, "number input", None);
    if response.changed()
        && let Some(pose) = pile.pose().with_inclination_about(degrees.to_radians(), pivot)
    {
        pile.update_pose(pose);
    }
    ui.horizontal_wrapped(|ui| {
        for (sign, label) in [-1.0, 1.0].into_iter().zip(["Tilt -", "Tilt +"]) {
            let next = (degrees + sign * step).clamp(0.0, 180.0);
            let help = match pivot {
                TiltPivot::Base => t("Tilt in the current lean direction with the base fixed."),
                TiltPivot::Top => t("Tilt in the current lean direction with the top fixed."),
            };
            if button(ui, label, valid && degrees != next).on_hover_text(help).clicked() {
                actions.edit = pose_draft(pile, pile.pose().with_inclination_about(next.to_radians(), pivot));
            }
        }
    });
    egui::CollapsingHeader::new(t("Tilt toward local axes")).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (direction, label) in [
                (Vec2::new(-1.0, 0.0), "Tilt -X"),
                (Vec2::new(1.0, 0.0), "Tilt +X"),
                (Vec2::new(0.0, -1.0), "Tilt -Y"),
                (Vec2::new(0.0, 1.0), "Tilt +Y"),
            ] {
                if button(ui, label, valid).clicked() {
                    actions.edit = pose_draft(pile, pile.pose().tilted_locally_about(direction, step.to_radians(), pivot));
                }
            }
        });
    });
}

fn tilt_pivot_controls(ui: &mut egui::Ui, pivot: &mut TiltPivot) {
    ui.horizontal_wrapped(|ui| {
        ui.label(t("Tilt pivot"));
        for (value, label) in [(TiltPivot::Base, "Base fixed"), (TiltPivot::Top, "Top fixed")] {
            let label = t(label);
            let response = ui.radio_value(pivot, value, label);
            record_widget(ui, &response, label, "radio button", Some(*pivot == value));
        }
    });
}

fn pose_draft(pile: &Pile, updated: Option<PilePose>) -> Option<Pile> {
    let mut draft = pile.clone();
    draft.update_pose(updated?);
    Some(draft)
}

fn movement_controls(ui: &mut egui::Ui, pile: &mut Pile, step: &mut f64, actions: &mut Actions) {
    ui.horizontal(|ui| {
        let label = t("Local move step (drawing units)");
        let name = ui.label(label);
        let step = ui.add(egui::DragValue::new(step).speed(0.002).range(1e-8..=1e9)).labelled_by(name.id);
        record_widget(ui, &step, label, "number input", None);
    });
    let pose_valid = valid_pose(pile.bottom, pile.top, pile.yaw, pile.width);
    let can_nudge = pose_valid && step.is_finite() && *step > 0.0;
    ui.horizontal_wrapped(|ui| {
        for (axis, labels) in [["Move -X", "Move +X"], ["Move -Y", "Move +Y"], ["Move -Z", "Move +Z"]].into_iter().enumerate() {
            for (sign, label) in [-1.0, 1.0].into_iter().zip(labels) {
                if button(ui, label, can_nudge).clicked() {
                    let mut delta = [0.0; 3];
                    delta[axis] = sign * *step;
                    actions.movement = Some((pile.clone(), delta));
                }
            }
        }
    });
    egui::CollapsingHeader::new(t("Move by a local offset")).show(ui, |ui| {
        local_move_editor(ui, &mut pile.move_by);
        let can_move = pose_valid && pile.move_by != [0.0; 3] && pile.move_by.into_iter().all(f64::is_finite);
        if button(ui, "Move pile", can_move).clicked() {
            actions.movement = Some((pile.clone(), pile.move_by));
        }
    });
}

fn fit_details(ui: &mut egui::Ui, pile: &Pile) {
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
    if let Some(support) = pile.color_support.filter(|support| support.is_finite()) {
        ui.label(t("Color agreement: {value}").replace("{value}", &format!("{:.0}%", support.clamp(0.0, 1.0) * 100.0)));
    }
}

fn detection_controls(ui: &mut egui::Ui, state: &mut State, cloud_open: bool, focus: bool, actions: &mut Actions) {
    let empty = state.piles.is_empty();
    egui::CollapsingHeader::new(t("Detection")).default_open(empty).show(ui, |ui| {
        let width_label = ui.label(t("Pile width (drawing units)"));
        let width = ui.add(egui::DragValue::new(&mut state.width).speed(0.01).range(0.01..=1000.0)).labelled_by(width_label.id);
        record_widget(ui, &width, t("Pile width (drawing units)"), "number input", None);
        let label = t("Use point colors");
        let use_color = ui.checkbox(&mut state.use_color, label);
        record_widget(ui, &use_color, label, "checkbox", Some(state.use_color));
        ui.horizontal(|ui| {
            let detect = button(ui, "Detect piles", cloud_open);
            let reload = button(ui, "Refresh list", true);
            actions.detect = detect.clicked();
            actions.refresh = reload.clicked();
            if focus && empty {
                if cloud_open { detect } else { reload }.request_focus();
            }
        });
    });
}

fn button(ui: &mut egui::Ui, label: &'static str, enabled: bool) -> egui::Response {
    let label = t(label);
    let response = ui.add_enabled(enabled, egui::Button::new(label).min_size(egui::vec2(0.0, 24.0)));
    record_widget(ui, &response, label, "button", None);
    response
}

fn run_actions(app: &mut CadApp, actions: Actions) {
    if actions.cancel_top || actions.select.is_some() || actions.detect || actions.place {
        cancel_top_pick(app);
    }
    if let Some(index) = actions.select {
        select_pile(app, index);
    }
    if actions.center_view {
        center_view(app);
    }
    if actions.detect {
        let state = &app.pile_vectorization;
        let mut params = json!({"width":state.width,"useColor":state.use_color});
        if let Some(code) = state.drawing_unit_code {
            params["unitCode"] = json!(code);
        }
        if run_action(app, "pile.detect", params, t("Pile detection completed.")) {
            reload_piles(app);
        }
    } else if actions.refresh {
        reload_piles(app);
    }
    let saved = if let Some(pile) = actions.edit {
        apply_edit(app, pile)
    } else if let Some((pile, delta)) = actions.movement {
        apply_move(app, pile, delta)
    } else {
        false
    };
    if saved && reload_piles(app) {
        app.set_status(t("Pile edits applied."));
        app.pile_vectorization.message = None;
    }
    if actions.place {
        let state = &app.pile_vectorization;
        let params = json!({"bottom":state.manual_bottom,"top":state.manual_top,"yaw":0.0,"width":state.width.max(0.01)});
        if run_action(app, "pile.place", params, t("Pile added.")) {
            reload_piles(app);
        }
    }
    if let Some(pile) = actions.pick_top {
        start_top_pick(app, pile);
    }
}

fn start_top_pick(app: &mut CadApp, pile: Pile) {
    if app.session.prompting() || app.ui.dialog.is_some() {
        app.set_status(t("Finish the current command or dialog before picking a pile top."));
        return;
    }
    if app.session.state().is_ok_and(|state| state.orbit.is_none())
        && let Err(error) = app.run("3dorbit", json!({"enabled":true}))
    {
        app.set_status(error.clone());
        app.pile_vectorization.message = Some(error);
        return;
    }
    let Ok(drawing) = app.session.state() else { return };
    let members = pile.handles.iter().filter_map(|handle| Handle::parse_hex(handle)).collect();
    app.pile_vectorization.top_pick =
        Some(TopPick { pile, members, move_whole: app.pile_vectorization.adjustments.move_whole, document: drawing.uid, revision: drawing.revision });
    app.pile_vectorization.message = None;
    app.set_status(t("Click a point on the cloud or drawing in the 3D view."));
}

pub(crate) fn top_pick_pending(app: &CadApp) -> bool {
    app.pile_vectorization.visible
        && app.ui.dialog.is_none()
        && !app.session.prompting()
        && available(app)
        && app.pile_vectorization.top_pick.as_ref().is_some_and(|pick| {
            app.session.state().is_ok_and(|drawing| drawing.uid == pick.document && drawing.revision == pick.revision && drawing.orbit.is_some())
        })
}

pub(crate) fn is_top_pick_member(app: &CadApp, handle: Handle) -> bool {
    app.pile_vectorization.top_pick.as_ref().is_some_and(|pick| pick.members.contains(&handle))
}

pub(crate) fn cancel_top_pick(app: &mut CadApp) -> bool {
    if app.pile_vectorization.top_pick.take().is_none() {
        return false;
    }
    app.pile_vectorization.message = None;
    app.set_status(t("Pile top pick canceled."));
    true
}

pub(crate) fn finish_top_pick(app: &mut CadApp, position: Vec3) {
    if !top_pick_pending(app) {
        return;
    }
    let Some(pick) = app.pile_vectorization.top_pick.take() else { return };
    let mut draft = pick.pile.clone();
    let mut pose = draft.pose();
    if pick.move_whole {
        pose.bottom = pose.bottom + (position - pose.top);
    }
    pose.top = position;
    if pose.frame().is_none() {
        app.pile_vectorization.top_pick = Some(pick);
        app.set_status(t("Choose a point distinct from the pile base."));
        return;
    }
    draft.update_pose(pose);
    if !apply_edit(app, draft) {
        app.pile_vectorization.top_pick = Some(pick);
    } else if reload_piles(app) {
        app.pile_vectorization.message = None;
        app.set_status(if pick.move_whole { t("Pile moved to the new top point.") } else { t("Pile top placed.") });
    }
}

fn run_action(app: &mut CadApp, command: &str, params: Value, success: &str) -> bool {
    match app.run(command, params) {
        Ok(_) => {
            app.set_status(success);
            app.pile_vectorization.message = None;
            true
        }
        Err(error) => {
            app.set_status(error.clone());
            app.pile_vectorization.message = Some(error);
            false
        }
    }
}

fn select_pile(app: &mut CadApp, index: usize) {
    let Some(pile) = app.pile_vectorization.piles.get(index) else { return };
    let group = pile.group.clone();
    let params = json!({"handles":pile.handles});
    if run_action(app, "select", params, &selected_message(&group)) {
        app.pile_vectorization.canvas_selection = app.session.selection();
        app.pile_vectorization.selected_group = Some(group);
    }
}

fn selected_message(group: &str) -> String {
    t("Selected pile {group}.").replace("{group}", group)
}

fn follow_selection(app: &mut CadApp, force: bool) {
    let selection = app.session.selection();
    let state = &mut app.pile_vectorization;
    if !force && selection == state.canvas_selection {
        return;
    }
    let active = selection.last().map(|handle| handle.hex()).and_then(|hex| state.piles.iter().position(|pile| pile.handles.contains(&hex)));
    if let Some(index) = active {
        let pile = &state.piles[index];
        let needs_group_selection = selection.len() != pile.handles.len() || selection.iter().any(|h| !pile.handles.contains(&h.hex()));
        if needs_group_selection && !app.session.prompting() && !app.session.shift_down {
            // An ordinary pick replaces the previous pile while the editor is
            // open. PICKADD otherwise makes clicking that earlier pile again a no-op.
            state.canvas_selection = selection;
            select_pile(app, index);
            return;
        }
        let group = pile.group.clone();
        state.selected_group = Some(group.clone());
        app.set_status(selected_message(&group));
    } else if !selection.is_empty() {
        state.selected_group = None;
    }
    app.pile_vectorization.canvas_selection = selection;
}

fn center_view(app: &mut CadApp) {
    let state = &app.pile_vectorization;
    let Some(pile) = state.piles.iter().find(|pile| Some(pile.group.as_str()) == state.selected_group.as_deref()) else { return };
    let center = std::array::from_fn::<_, 3, _>(|i| pile.saved_bottom[i] + (pile.saved_top[i] - pile.saved_bottom[i]) * 0.5);
    let (command, params) = if app.session.state().is_ok_and(|state| state.orbit.is_some()) {
        ("3dorbit", json!({"pivot":center,"pan":[0.0,0.0]}))
    } else {
        let span = (pile.saved_top[0] - pile.saved_bottom[0]).hypot(pile.saved_top[1] - pile.saved_bottom[1]);
        ("zoom", json!({"mode":"center","center":[center[0],center[1]],"height":(pile.saved_width * 6.0).max(span * 2.0)}))
    };
    run_action(app, command, params, t("View centered on pile."));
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

fn valid_pose(bottom: [f64; 3], top: [f64; 3], yaw: f64, width: f64) -> bool {
    let finite_points = bottom.into_iter().chain(top).all(f64::is_finite);
    let delta = [top[0] - bottom[0], top[1] - bottom[1], top[2] - bottom[2]];
    finite_points && yaw.is_finite() && width.is_finite() && width > 0.0 && delta.into_iter().any(|coordinate| coordinate.abs() > cadcraft_geom::EPS)
}

fn sync_document(app: &mut CadApp) -> bool {
    let uid = app.session.state().ok().map(|state| state.uid);
    if app.pile_vectorization.document_uid == uid {
        return false;
    }
    let state = &mut app.pile_vectorization;
    state.document_uid = uid;
    state.document_revision = None;
    state.canvas_selection.clear();
    state.piles.clear();
    state.width = 0.35;
    state.width_initialized = false;
    state.drawing_unit_code = None;
    state.manual_bottom = [0.0; 3];
    state.manual_top = [0.0, 0.0, 1.0];
    state.adjustments.move_step = 0.01;
    state.selected_group = None;
    state.message = None;
    true
}

fn apply_move(app: &mut CadApp, mut pile: Pile, delta: [f64; 3]) -> bool {
    let mut pose = pile.pose();
    let Some([x, y, axis]) = pose.frame() else { return false };
    let shift = x * delta[0] + y * delta[1] + axis * delta[2];
    pose.bottom = pose.bottom + shift;
    pose.top = pose.top + shift;
    pile.update_pose(pose);
    apply_edit(app, pile)
}

fn reload_piles(app: &mut CadApp) -> bool {
    match app.run("pile.list", json!({})) {
        Ok(value) => {
            refresh(&mut app.pile_vectorization, value);
            app.pile_vectorization.document_revision = app.session.state().ok().map(|state| state.revision);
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
        state.adjustments.move_step = (width / 35.0).clamp(1e-8, 1e9);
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
                if let Some(previous) = state.piles.iter().find(|previous| same_saved_pose(previous, pile)) {
                    pile.bottom = previous.bottom;
                    pile.top = previous.top;
                    pile.yaw = previous.yaw;
                    pile.width = previous.width;
                    pile.move_by = previous.move_by;
                }
            }
            let first_load = state.piles.is_empty();
            state.selected_group = state.selected_group.take().filter(|group| piles.iter().any(|pile| &pile.group == group));
            if first_load && state.selected_group.is_none() {
                state.selected_group = piles.first().map(|pile| pile.group.clone());
            }
            if !state.width_initialized
                && let Some(pile) = piles.first()
            {
                state.width = pile.width;
                state.adjustments.move_step = (pile.width / 35.0).clamp(1e-8, 1e9);
                state.width_initialized = true;
            }
            state.piles = piles;
        }
        Err(error) => state.message = Some(format!("{}: {error}", t("Could not read pile list"))),
    }
}

fn same_saved_pose(a: &Pile, b: &Pile) -> bool {
    a.group == b.group
        && a.handles == b.handles
        && a.saved_bottom == b.saved_bottom
        && a.saved_top == b.saved_top
        && a.saved_yaw == b.saved_yaw
        && a.saved_width == b.saved_width
}
