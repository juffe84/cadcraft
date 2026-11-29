//! Baseline & polar coordinate calculation panel (`Tools > Inquiry > Baseline Calculation`).

use cadcraft_geom::Vec3;
use cadcraft_geom::survey::Baseline;
use egui::{Pos2, Stroke};
use serde_json::{Value, json};

use crate::{CadApp, i18n::t, theme::Tokens};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickTarget {
    LineP1,
    LineP2,
    P1,
    P2,
    Target,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LockParam {
    None,
    A,
    B,
    Dist2d,
    AzimuthDeg,
    SlopePct,
    DzP1,
    DzLine,
}

impl LockParam {
    const ALL: [Self; 8] = [
        Self::None,
        Self::A,
        Self::B,
        Self::Dist2d,
        Self::AzimuthDeg,
        Self::SlopePct,
        Self::DzP1,
        Self::DzLine,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::A => "A (Station)",
            Self::B => "B (Offset)",
            Self::Dist2d => "Dist 2D",
            Self::AzimuthDeg => "Angle (deg)",
            Self::SlopePct => "Slope (%)",
            Self::DzP1 => "dZ (P1)",
            Self::DzLine => "dZ (Line)",
        }
    }

    fn api_name(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::A => Some("A"),
            Self::B => Some("B"),
            Self::Dist2d => Some("Dist2d"),
            Self::AzimuthDeg => Some("AzimuthDeg"),
            Self::SlopePct => Some("SlopePct"),
            Self::DzP1 => Some("DzP1"),
            Self::DzLine => Some("DzLine"),
        }
    }
}

pub(crate) struct State {
    uid: u64,
    has_baseline: bool,
    has_target: bool,
    p1: [String; 3],
    p2: [String; 3],
    target: [String; 3],
    a: String,
    b: String,
    dz_p1: String,
    dz_line: String,
    dist_2d: String,
    dist_3d: String,
    angle_deg: String,
    slope_pct: String,
    a_tolerance: String,
    lock_z: bool,
    locked: LockParam,
    a_overrun: bool,
    a_overrun_amount: f64,
    baseline_len: Option<f64>,
    baseline_ang: Option<f64>,
    baseline_slope: Option<f64>,
    picking: Option<PickTarget>,
    error: Option<String>,
    status: Option<String>,
}

impl State {
    fn new(uid: u64) -> Self {
        Self {
            uid,
            has_baseline: false,
            has_target: false,
            p1: [String::new(), String::new(), String::new()],
            p2: [String::new(), String::new(), String::new()],
            target: [String::new(), String::new(), String::new()],
            a: "0.0000".into(),
            b: "0.0000".into(),
            dz_p1: "0.0000".into(),
            dz_line: "0.0000".into(),
            dist_2d: "0.0000".into(),
            dist_3d: "0.0000".into(),
            angle_deg: "0.0000".into(),
            slope_pct: "0.00".into(),
            a_tolerance: "0".into(),
            lock_z: false,
            locked: LockParam::None,
            a_overrun: false,
            a_overrun_amount: 0.0,
            baseline_len: None,
            baseline_ang: None,
            baseline_slope: None,
            picking: None,
            error: None,
            status: None,
        }
    }
}

pub(crate) fn open(app: &mut CadApp) -> Result<Value, String> {
    let s = app.session.state().map_err(|error| error.to_string())?;
    let mut state = app.survey_calc.take().filter(|st| st.uid == s.uid).unwrap_or_else(|| State::new(s.uid));
    if !state.has_baseline {
        state.picking = Some(PickTarget::LineP1);
        state.status = Some(t("Click baseline first point (P1) on the canvas...").to_string());
        app.start("id");
    } else {
        recalc_from_xyz(app, &mut state);
    }
    app.survey_calc = Some(state);
    app.ui.dialog = Some("survey_calc".into());
    Ok(Value::Null)
}

pub(crate) fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    let Some(mut state) = app.survey_calc.take() else {
        *open = false;
        return;
    };
    let Ok(drawing) = app.session.state() else {
        *open = false;
        return;
    };
    if drawing.uid != state.uid {
        *open = false;
        return;
    }

    if let Some(pick_target) = state.picking
        && app.session.current_prompt().is_none()
    {
        let cancelled = app.cmd.history.last().is_some_and(|l| l.contains("Cancel"));
        if cancelled {
            state.picking = None;
            state.status = Some(t("Point selection cancelled.").to_string());
        } else {
            let lp = app.session.last_point;
            let pt = app
                .run("id", json!({ "at": [lp.x, lp.y] }))
                .ok()
                .and_then(|v| Some([v["x"].as_f64()?, v["y"].as_f64()?, v["z"].as_f64()?]))
                .unwrap_or([lp.x, lp.y, 0.0]);
            let formatted = [fmt4(pt[0]), fmt4(pt[1]), fmt4(pt[2])];
            match pick_target {
                PickTarget::LineP1 => {
                    state.p1 = formatted;
                    state.picking = Some(PickTarget::LineP2);
                    state.status = Some(t("Click baseline second point (P2) on the canvas...").to_string());
                    app.start("id");
                }
                PickTarget::LineP2 => {
                    state.p2 = formatted;
                    state.has_baseline = true;
                    state.picking = Some(PickTarget::Target);
                    state.status = Some(t("Click target point on the canvas (or Esc to enter A, B, dZ)...").to_string());
                    if let (Ok(p1), Ok(p2)) = (parse3(&state.p1), parse3(&state.p2)) {
                        let base = Baseline::from_world(Vec3::new(p1[0], p1[1], p1[2]), Vec3::new(p2[0], p2[1], p2[2]));
                        state.baseline_len = Some(base.length_2d());
                        state.baseline_ang = base.azimuth_deg();
                        state.baseline_slope = base.slope_pct();
                    }
                    if state.has_target {
                        recalc_from_xyz(app, &mut state);
                    }
                    app.start("id");
                }
                PickTarget::P1 => {
                    state.p1 = formatted;
                    state.has_baseline = parse3(&state.p2).is_ok();
                    state.picking = None;
                    if state.has_baseline && state.has_target {
                        recalc_from_xyz(app, &mut state);
                    }
                }
                PickTarget::P2 => {
                    state.p2 = formatted;
                    state.has_baseline = parse3(&state.p1).is_ok();
                    state.picking = None;
                    if state.has_baseline && state.has_target {
                        recalc_from_xyz(app, &mut state);
                    }
                }
                PickTarget::Target => {
                    state.target = formatted;
                    state.has_target = true;
                    state.picking = None;
                    state.status = None;
                    recalc_from_xyz(app, &mut state);
                }
            }
        }
    }

    let mut close = false;
    let mut pick_req: Option<PickTarget> = None;
    let mut calc_xyz = false;
    let mut calc_ab_dz = false;
    let mut calc_polar = false;
    let mut save_point = false;

    let id = egui::Id::unique("cc_survey_calc");
    egui::Window::new(t("Baseline Calculation")).id(id).resizable(false).open(open).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.heading(t("Reference Baseline (P1 -> P2)"));
            let b_line = ui.button(t("Pick P1 -> P2"));
            crate::control::record_widget(ui, &b_line, "Pick P1 -> P2", "button", None);
            if b_line.clicked() {
                pick_req = Some(PickTarget::LineP1);
            }
        });

        let (p1_req, p1_changed) = point_row(ui, "P1", &mut state.p1, PickTarget::P1, state.picking);
        let (p2_req, p2_changed) = point_row(ui, "P2", &mut state.p2, PickTarget::P2, state.picking);
        pick_req = pick_req.or(p1_req).or(p2_req);
        if p1_changed || p2_changed {
            state.has_baseline = true;
            calc_xyz = true;
        }

        if let (Some(len), Some(ang), Some(slope)) = (state.baseline_len, state.baseline_ang, state.baseline_slope) {
            ui.label(format!("{} {len:.4}   {} {ang:.4}°   {} {slope:.2}%", t("Length:"), t("Angle:"), t("Slope:")));
        }

        ui.separator();
        ui.heading(t("Target / Calculated Point"));
        let (t_req, t_changed) = point_row(ui, "Point", &mut state.target, PickTarget::Target, state.picking);
        pick_req = pick_req.or(t_req);
        if t_changed {
            state.has_target = parse3(&state.target).is_ok();
            calc_xyz = true;
        }

        ui.horizontal(|ui| {
            ui.checkbox(&mut state.lock_z, t("Lock Z"));
            ui.label(t("Lock parameter:"));
            egui::ComboBox::from_id_salt("survey_calc_lock")
                .selected_text(t(state.locked.label()))
                .show_ui(ui, |ui| {
                    for p in LockParam::ALL {
                        ui.selectable_value(&mut state.locked, p, t(p.label()));
                    }
                });
        });

        ui.separator();
        ui.heading(t("Orthogonal (Rectangular)"));
        egui::Grid::new("survey_calc_rect_grid").num_columns(4).spacing([6.0, 4.0]).show(ui, |ui| {
            ui.label(t("A (Station)"));
            let a_edit = ui.add(egui::TextEdit::singleline(&mut state.a).desired_width(90.0));
            ui.label(t("B (− Left, + Right)"));
            let b_edit = ui.add(egui::TextEdit::singleline(&mut state.b).desired_width(90.0));
            ui.end_row();

            ui.label(t("dZ (from P1)"));
            let dz_edit = ui.add(egui::TextEdit::singleline(&mut state.dz_p1).desired_width(90.0));
            ui.label(t("dZ (from Line)"));
            ui.add_enabled(false, egui::TextEdit::singleline(&mut state.dz_line).desired_width(90.0));
            ui.end_row();

            ui.label(t("A Tolerance"));
            let tol_edit = ui.add(egui::TextEdit::singleline(&mut state.a_tolerance).desired_width(90.0));
            if state.a_overrun {
                let tks = Tokens::get();
                ui.colored_label(tks.warn, format!("{} ({:.4})", t("A-overrun!"), state.a_overrun_amount));
            } else {
                ui.label(t("Within baseline"));
            }
            ui.end_row();

            if a_edit.changed() || b_edit.changed() || dz_edit.changed() {
                calc_ab_dz = true;
            }
            if tol_edit.changed() {
                calc_xyz = true;
            }
        });

        ui.separator();
        ui.heading(t("Polar (Radial from P1)"));
        egui::Grid::new("survey_calc_polar_grid").num_columns(4).spacing([6.0, 4.0]).show(ui, |ui| {
            ui.label(t("Dist 2D"));
            let d2_edit = ui.add(egui::TextEdit::singleline(&mut state.dist_2d).desired_width(90.0));
            ui.label(t("Angle (deg)"));
            let ang_edit = ui.add(egui::TextEdit::singleline(&mut state.angle_deg).desired_width(90.0));
            ui.end_row();

            ui.label(t("Dist 3D"));
            ui.add_enabled(false, egui::TextEdit::singleline(&mut state.dist_3d).desired_width(90.0));
            ui.label(t("Slope (%)"));
            ui.add_enabled(false, egui::TextEdit::singleline(&mut state.slope_pct).desired_width(90.0));
            ui.end_row();

            if d2_edit.changed() || ang_edit.changed() {
                calc_polar = true;
            }
        });

        if let Some(err) = &state.error {
            ui.colored_label(Tokens::get().warn, err);
        } else if let Some(msg) = &state.status {
            ui.label(msg);
        }

        ui.separator();
        ui.horizontal_wrapped(|ui| {
            let b_save = ui.button(t("Save Point"));
            crate::control::record_widget(ui, &b_save, "Save Point", "button", None);
            if b_save.clicked() {
                save_point = true;
            }

            if ui.button(t("Close")).clicked() {
                close = true;
            }
        });
    });

    if let Some(target) = pick_req {
        state.picking = Some(target);
        state.error = None;
        state.status = Some(match target {
            PickTarget::LineP1 | PickTarget::P1 => t("Click P1 on the canvas...").to_string(),
            PickTarget::LineP2 | PickTarget::P2 => t("Click P2 on the canvas...").to_string(),
            PickTarget::Target => t("Click target point on the canvas...").to_string(),
        });
        app.start("id");
    } else if calc_xyz {
        recalc_from_xyz(app, &mut state);
    } else if calc_ab_dz {
        recalc_from_ab_dz(app, &mut state);
    } else if calc_polar {
        recalc_from_polar(app, &mut state);
    } else if save_point {
        save_calculated_point(app, &mut state);
    }

    if close {
        *open = false;
    } else {
        app.survey_calc = Some(state);
    }
}

/// Draw the baseline (`P1 -> P2`) and calculated/target point offset preview on the canvas.
pub(crate) fn paint_preview(app: &CadApp, painter: &egui::Painter, mut to_screen: impl FnMut(Vec3) -> Option<Pos2>) {
    if app.ui.dialog.as_deref() != Some("survey_calc") {
        return;
    }
    let Some(state) = &app.survey_calc else {
        return;
    };
    let Ok(p1_arr) = parse3(&state.p1) else {
        return;
    };
    let Ok(p2_arr) = parse3(&state.p2) else {
        return;
    };
    let p1 = Vec3::new(p1_arr[0], p1_arr[1], p1_arr[2]);
    let p2 = Vec3::new(p2_arr[0], p2_arr[1], p2_arr[2]);
    let tks = Tokens::get();
    let base_color = tks.accent;
    let target_color = tks.warn;

    if let (Some(s1), Some(s2)) = (to_screen(p1), to_screen(p2)) {
        painter.line_segment([s1, s2], Stroke::new(2.2, base_color));
        painter.circle_filled(s1, 4.0, base_color);
        painter.circle_filled(s2, 4.0, base_color);
    }

    if !state.has_target {
        return;
    }
    let Ok(t_arr) = parse3(&state.target) else {
        return;
    };
    let target = Vec3::new(t_arr[0], t_arr[1], t_arr[2]);
    let base = Baseline::from_world(p1, p2);
    let tol = parse1(&state.a_tolerance).unwrap_or(0.0);
    let Some(res) = base.measure(cadcraft_geom::survey::SurveyPoint::from_world(target), tol) else {
        return;
    };
    let Some(proj_sp) = base.point_at_station(res.a) else {
        return;
    };
    let proj = proj_sp.to_world();
    if let (Some(s_proj), Some(s_target)) = (to_screen(proj), to_screen(target)) {
        let len = base.length_2d();
        if res.a < 0.0
            && let Some(s1) = to_screen(p1)
        {
            paint_dashed(painter, s1, s_proj, Stroke::new(1.5, base_color));
        } else if res.a > len
            && let Some(s2) = to_screen(p2)
        {
            paint_dashed(painter, s2, s_proj, Stroke::new(1.5, base_color));
        }
        painter.line_segment([s_proj, s_target], Stroke::new(2.2, target_color));
        painter.circle_stroke(s_target, 6.0, Stroke::new(2.0, target_color));
        painter.circle_filled(s_target, 3.0, target_color);
    }
}

fn paint_dashed(painter: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke) {
    let d = b - a;
    let len = d.length();
    if len <= 1.0 {
        return;
    }
    let dir = d / len;
    let mut t = 0.0;
    while t < len {
        let end = (t + 6.0).min(len);
        painter.line_segment([a + dir * t, a + dir * end], stroke);
        t += 12.0;
    }
}

fn point_row(
    ui: &mut egui::Ui,
    label: &str,
    coords: &mut [String; 3],
    target: PickTarget,
    picking: Option<PickTarget>,
) -> (Option<PickTarget>, bool) {
    let mut pick = None;
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(format!("{}:", t(label)));
        ui.label("X");
        changed |= ui.add(egui::TextEdit::singleline(&mut coords[0]).desired_width(72.0)).changed();
        ui.label("Y");
        changed |= ui.add(egui::TextEdit::singleline(&mut coords[1]).desired_width(72.0)).changed();
        ui.label("Z");
        changed |= ui.add(egui::TextEdit::singleline(&mut coords[2]).desired_width(64.0)).changed();
        let active = picking == Some(target)
            || (target == PickTarget::P1 && picking == Some(PickTarget::LineP1))
            || (target == PickTarget::P2 && picking == Some(PickTarget::LineP2));
        let btn_label = if active { t("Picking...") } else { t("Pick") };
        let btn = ui.button(btn_label);
        crate::control::record_widget(ui, &btn, &format!("Pick {label}"), "button", None);
        if btn.clicked() {
            pick = Some(target);
        }
    });
    (pick, changed)
}

fn parse3(coords: &[String; 3]) -> Result<[f64; 3], String> {
    let parse = |s: &str| s.trim().replace(',', ".").parse::<f64>().map_err(|e| e.to_string());
    Ok([parse(&coords[0])?, parse(&coords[1])?, parse(&coords[2])?])
}

fn parse1(s: &str) -> Result<f64, String> {
    s.trim().replace(',', ".").parse::<f64>().map_err(|e| e.to_string())
}

fn fmt4(v: f64) -> String {
    format!("{v:.4}")
}

enum ReplyMode {
    Xyz,
    Rect,
    Polar,
}

fn apply_reply(state: &mut State, reply: &Value, mode: ReplyMode) {
    if !matches!(mode, ReplyMode::Xyz)
        && let Some(arr) = reply["world"].as_array()
        && arr.len() == 3
        && let (Some(x), Some(y), Some(z)) = (arr[0].as_f64(), arr[1].as_f64(), arr[2].as_f64())
    {
        state.target = [fmt4(x), fmt4(y), fmt4(z)];
        state.has_target = true;
    }
    if !matches!(mode, ReplyMode::Rect) {
        if let Some(v) = reply["a"].as_f64() {
            state.a = fmt4(v);
        }
        if let Some(v) = reply["b"].as_f64() {
            state.b = fmt4(v);
        }
        if let Some(v) = reply["dzP1"].as_f64() {
            state.dz_p1 = fmt4(v);
        }
    }
    if let Some(v) = reply["dzLine"].as_f64() {
        state.dz_line = fmt4(v);
    }
    if !matches!(mode, ReplyMode::Polar) {
        if let Some(v) = reply["dist2d"].as_f64() {
            state.dist_2d = fmt4(v);
        }
        if let Some(v) = reply["azimuthDeg"].as_f64() {
            state.angle_deg = fmt4(v);
        }
    }
    if let Some(v) = reply["dist3d"].as_f64() {
        state.dist_3d = fmt4(v);
    }
    if let Some(v) = reply["slopePct"].as_f64() {
        state.slope_pct = format!("{v:.2}");
    }
    state.a_overrun = reply["aOverrun"].as_bool().unwrap_or(false);
    state.a_overrun_amount = reply["aOverrunAmount"].as_f64().unwrap_or(0.0);
    state.baseline_len = reply["baseline"]["length2d"].as_f64();
    state.baseline_ang = reply["baseline"]["azimuthDeg"].as_f64();
    state.baseline_slope = reply["baseline"]["slopePct"].as_f64();
    state.error = None;
}

fn recalc_from_xyz(app: &mut CadApp, state: &mut State) {
    let Ok(p1) = parse3(&state.p1) else {
        state.error = None;
        return;
    };
    let Ok(p2) = parse3(&state.p2) else {
        state.error = None;
        return;
    };
    if !state.has_target {
        let base = Baseline::from_world(Vec3::new(p1[0], p1[1], p1[2]), Vec3::new(p2[0], p2[1], p2[2]));
        state.baseline_len = Some(base.length_2d());
        state.baseline_ang = base.azimuth_deg();
        state.baseline_slope = base.slope_pct();
        state.error = None;
        return;
    }
    let Ok(at) = parse3(&state.target) else {
        state.error = Some(t("Invalid point coordinates").to_string());
        return;
    };
    let tol = parse1(&state.a_tolerance).unwrap_or(0.0);
    match app.run("survey.calc", json!({ "p1": p1, "p2": p2, "at": at, "aTolerance": tol })) {
        Ok(reply) => apply_reply(state, &reply, ReplyMode::Xyz),
        Err(err) => state.error = Some(err),
    }
}

fn recalc_from_ab_dz(app: &mut CadApp, state: &mut State) {
    let Ok(p1) = parse3(&state.p1) else {
        return;
    };
    let Ok(p2) = parse3(&state.p2) else {
        return;
    };
    let Ok(a) = parse1(&state.a) else {
        return;
    };
    let Ok(b) = parse1(&state.b) else {
        return;
    };
    let Ok(dz) = parse1(&state.dz_p1) else {
        return;
    };
    let z = if state.lock_z { parse3(&state.target).map(|t| t[2]).unwrap_or(p1[2] + dz) } else { p1[2] + dz };
    let tol = parse1(&state.a_tolerance).unwrap_or(0.0);
    let mut params = json!({ "p1": p1, "p2": p2, "a": a, "b": b, "z": z, "aTolerance": tol });
    if let Some(lock_name) = state.locked.api_name()
        && state.has_target
        && let Ok(at) = parse3(&state.target)
    {
        params = json!({
            "p1": p1,
            "p2": p2,
            "at": at,
            "aTolerance": tol,
            "edit": {
                "param": "A",
                "value": a,
                "lockZ": state.lock_z.then_some(z),
                "lock": lock_name,
            }
        });
    }
    match app.run("survey.calc", params) {
        Ok(reply) => apply_reply(state, &reply, ReplyMode::Rect),
        Err(err) => state.error = Some(err),
    }
}

fn recalc_from_polar(app: &mut CadApp, state: &mut State) {
    let Ok(p1) = parse3(&state.p1) else {
        return;
    };
    let Ok(p2) = parse3(&state.p2) else {
        return;
    };
    let Ok(dist) = parse1(&state.dist_2d) else {
        return;
    };
    let Ok(ang) = parse1(&state.angle_deg) else {
        return;
    };
    if dist < 0.0 {
        return;
    }
    let z = parse3(&state.target).map(|t| t[2]).unwrap_or(p1[2]);
    let tol = parse1(&state.a_tolerance).unwrap_or(0.0);
    match app.run("survey.calc", json!({ "p1": p1, "p2": p2, "azimuth": ang, "distance": dist, "z": z, "aTolerance": tol })) {
        Ok(reply) => apply_reply(state, &reply, ReplyMode::Polar),
        Err(err) => state.error = Some(err),
    }
}

fn save_calculated_point(app: &mut CadApp, state: &mut State) {
    let Ok(p1) = parse3(&state.p1) else {
        state.error = Some(t("Invalid P1 coordinates").to_string());
        return;
    };
    let Ok(p2) = parse3(&state.p2) else {
        state.error = Some(t("Invalid P2 coordinates").to_string());
        return;
    };
    let Ok(at) = parse3(&state.target) else {
        state.error = Some(t("Invalid point coordinates").to_string());
        return;
    };
    let tol = parse1(&state.a_tolerance).unwrap_or(0.0);
    match app.run("survey.calc", json!({ "p1": p1, "p2": p2, "at": at, "aTolerance": tol, "savePoint": true })) {
        Ok(reply) => {
            apply_reply(state, &reply, ReplyMode::Xyz);
            state.status = Some(t("Saved point to drawing.").to_string());
        }
        Err(err) => state.error = Some(err),
    }
}
