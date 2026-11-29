//! Baseline & polar coordinate calculation panel (`Tools > Inquiry > Baseline Calculation`).

use serde_json::{Value, json};

use crate::{CadApp, i18n::t, theme::Tokens};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickTarget {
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
            p1: ["0".into(), "0".into(), "0".into()],
            p2: ["10".into(), "0".into(), "0".into()],
            target: ["0".into(), "0".into(), "0".into()],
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
    recalc_from_xyz(app, &mut state);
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
        state.picking = None;
        let lp = app.session.last_point;
        let pt = app
            .run("id", json!({ "at": [lp.x, lp.y] }))
            .ok()
            .and_then(|v| Some([v["x"].as_f64()?, v["y"].as_f64()?, v["z"].as_f64()?]))
            .unwrap_or([lp.x, lp.y, 0.0]);
        let formatted = [fmt4(pt[0]), fmt4(pt[1]), fmt4(pt[2])];
        match pick_target {
            PickTarget::P1 => state.p1 = formatted,
            PickTarget::P2 => state.p2 = formatted,
            PickTarget::Target => state.target = formatted,
        }
        recalc_from_xyz(app, &mut state);
    }

    let mut close = false;
    let mut pick_req: Option<PickTarget> = None;
    let mut calc_xyz = false;
    let mut calc_ab_dz = false;
    let mut calc_polar = false;
    let mut save_point = false;

    let id = egui::Id::unique("cc_survey_calc");
    egui::Window::new(t("Baseline Calculation")).id(id).resizable(false).open(open).show(ctx, |ui| {
        ui.heading(t("Reference Baseline (P1 -> P2)"));
        pick_req = point_row(ui, "P1", &mut state.p1, PickTarget::P1, state.picking).or(pick_req);
        pick_req = point_row(ui, "P2", &mut state.p2, PickTarget::P2, state.picking).or(pick_req);

        if let (Some(len), Some(ang), Some(slope)) = (state.baseline_len, state.baseline_ang, state.baseline_slope) {
            ui.label(format!("{} {len:.4}   {} {ang:.4}°   {} {slope:.2}%", t("Length:"), t("Angle:"), t("Slope:")));
        }

        ui.separator();
        ui.heading(t("Target / Calculated Point"));
        pick_req = point_row(ui, "Point", &mut state.target, PickTarget::Target, state.picking).or(pick_req);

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

            if (a_edit.lost_focus() || b_edit.lost_focus() || dz_edit.lost_focus())
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
            {
                calc_ab_dz = true;
            }
            if tol_edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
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

            if (d2_edit.lost_focus() || ang_edit.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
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
            let b_xyz = ui.button(t("From X,Y,Z"));
            crate::control::record_widget(ui, &b_xyz, "From X,Y,Z", "button", None);
            if b_xyz.clicked() {
                calc_xyz = true;
            }

            let b_rect = ui.button(t("From A, B, dZ"));
            crate::control::record_widget(ui, &b_rect, "From A, B, dZ", "button", None);
            if b_rect.clicked() {
                calc_ab_dz = true;
            }

            let b_polar = ui.button(t("From Angle, Dist"));
            crate::control::record_widget(ui, &b_polar, "From Angle, Dist", "button", None);
            if b_polar.clicked() {
                calc_polar = true;
            }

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
        state.status = Some(t("Pick a point on the canvas...").to_string());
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

fn point_row(
    ui: &mut egui::Ui,
    label: &str,
    coords: &mut [String; 3],
    target: PickTarget,
    picking: Option<PickTarget>,
) -> Option<PickTarget> {
    let mut pick = None;
    ui.horizontal(|ui| {
        ui.label(format!("{}:", t(label)));
        ui.label("X");
        ui.add(egui::TextEdit::singleline(&mut coords[0]).desired_width(72.0));
        ui.label("Y");
        ui.add(egui::TextEdit::singleline(&mut coords[1]).desired_width(72.0));
        ui.label("Z");
        ui.add(egui::TextEdit::singleline(&mut coords[2]).desired_width(64.0));
        let btn_label = if picking == Some(target) { t("Picking...") } else { t("Pick") };
        let btn = ui.button(btn_label);
        crate::control::record_widget(ui, &btn, &format!("Pick {label}"), "button", None);
        if btn.clicked() {
            pick = Some(target);
        }
    });
    pick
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

fn apply_reply(state: &mut State, reply: &Value, update_target_xyz: bool) {
    if update_target_xyz
        && let Some(arr) = reply["world"].as_array()
        && arr.len() == 3
        && let (Some(x), Some(y), Some(z)) = (arr[0].as_f64(), arr[1].as_f64(), arr[2].as_f64())
    {
        state.target = [fmt4(x), fmt4(y), fmt4(z)];
    }
    if let Some(v) = reply["a"].as_f64() {
        state.a = fmt4(v);
    }
    if let Some(v) = reply["b"].as_f64() {
        state.b = fmt4(v);
    }
    if let Some(v) = reply["dzP1"].as_f64() {
        state.dz_p1 = fmt4(v);
    }
    if let Some(v) = reply["dzLine"].as_f64() {
        state.dz_line = fmt4(v);
    }
    if let Some(v) = reply["dist2d"].as_f64() {
        state.dist_2d = fmt4(v);
    }
    if let Some(v) = reply["dist3d"].as_f64() {
        state.dist_3d = fmt4(v);
    }
    if let Some(v) = reply["azimuthDeg"].as_f64() {
        state.angle_deg = fmt4(v);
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
    match app.run("survey.calc", json!({ "p1": p1, "p2": p2, "at": at, "aTolerance": tol })) {
        Ok(reply) => apply_reply(state, &reply, false),
        Err(err) => state.error = Some(err),
    }
}

fn recalc_from_ab_dz(app: &mut CadApp, state: &mut State) {
    let Ok(p1) = parse3(&state.p1) else {
        state.error = Some(t("Invalid P1 coordinates").to_string());
        return;
    };
    let Ok(p2) = parse3(&state.p2) else {
        state.error = Some(t("Invalid P2 coordinates").to_string());
        return;
    };
    let Ok(a) = parse1(&state.a) else {
        state.error = Some(t("Invalid A value").to_string());
        return;
    };
    let Ok(b) = parse1(&state.b) else {
        state.error = Some(t("Invalid B value").to_string());
        return;
    };
    let Ok(dz) = parse1(&state.dz_p1) else {
        state.error = Some(t("Invalid dZ value").to_string());
        return;
    };
    let z = if state.lock_z { parse3(&state.target).map(|t| t[2]).unwrap_or(p1[2] + dz) } else { p1[2] + dz };
    let tol = parse1(&state.a_tolerance).unwrap_or(0.0);
    let mut params = json!({ "p1": p1, "p2": p2, "a": a, "b": b, "z": z, "aTolerance": tol });
    if let Some(lock_name) = state.locked.api_name()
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
        Ok(reply) => {
            apply_reply(state, &reply, true);
            state.status = Some(t("Calculated point from A, B, dZ.").to_string());
        }
        Err(err) => state.error = Some(err),
    }
}

fn recalc_from_polar(app: &mut CadApp, state: &mut State) {
    let Ok(p1) = parse3(&state.p1) else {
        state.error = Some(t("Invalid P1 coordinates").to_string());
        return;
    };
    let Ok(p2) = parse3(&state.p2) else {
        state.error = Some(t("Invalid P2 coordinates").to_string());
        return;
    };
    let Ok(dist) = parse1(&state.dist_2d) else {
        state.error = Some(t("Invalid Dist 2D value").to_string());
        return;
    };
    let Ok(ang) = parse1(&state.angle_deg) else {
        state.error = Some(t("Invalid Angle value").to_string());
        return;
    };
    let z = parse3(&state.target).map(|t| t[2]).unwrap_or(p1[2]);
    let tol = parse1(&state.a_tolerance).unwrap_or(0.0);
    match app.run("survey.calc", json!({ "p1": p1, "p2": p2, "azimuth": ang, "distance": dist, "z": z, "aTolerance": tol })) {
        Ok(reply) => {
            apply_reply(state, &reply, true);
            state.status = Some(t("Calculated point from Angle and Distance.").to_string());
        }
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
            apply_reply(state, &reply, false);
            state.status = Some(t("Saved point to drawing.").to_string());
        }
        Err(err) => state.error = Some(err),
    }
}
