//! Baseline & polar surveying coordinate calculation (`SURVEY.CALC` / `REFCALC`).

use cadcraft_doc::{EntityKind, Point};
use cadcraft_geom::Vec3;
use cadcraft_geom::survey::{Baseline, SurveyParam, SurveyPoint, SurveyResult};
use serde_json::{Value, json};

use crate::{Accept, Input, Interactive, Prompt, Result, Session, Step};

use super::{bad, bool_or, fmt_a, fmt_d, point3_req, z_at};

pub(super) const PARAMS: &str = "{p1, p2, at? | a & b & z? | azimuth & distance & z?, aTolerance?, edit?: {param, value, lockZ?, lock?}, savePoint?: bool} -> {world, survey, baseline, a, b, dzP1, dzLine, dist2d, dist3d, azimuthDeg, azimuthGon, relAngleDeg, slopePct, aOverrun, aOverrunAmount, message}";

pub(super) fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let p1 = point3_req(s, "survey.calc", p, "p1")?;
    let p2 = point3_req(s, "survey.calc", p, "p2")?;
    let baseline = Baseline::from_world(p1, p2);
    let base_len = baseline.length_2d();
    let Some(base_az_deg) = baseline.azimuth_deg() else {
        return Err(bad("survey.calc", "baseline points p1 and p2 must not coincide in plan"));
    };
    let base_az_gon = baseline.azimuth_gon().unwrap_or(0.0);
    let base_slope = baseline.slope_pct().unwrap_or(0.0);
    let a_tol = p.get("aTolerance").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(0.0);

    let target = resolve_target(s, p, &baseline)?;
    let res = if let Some(edit_obj) = p.get("edit") {
        let param_str = edit_obj
            .get("param")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("survey.calc", "edit.param is required"))?;
        let param = parse_param(param_str).ok_or_else(|| bad("survey.calc", "unknown edit.param"))?;
        let value = edit_obj
            .get("value")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .ok_or_else(|| bad("survey.calc", "edit.value must be a finite number"))?;
        let lock_z = edit_obj.get("lockZ").and_then(Value::as_f64).filter(|v| v.is_finite());
        let lock = edit_obj
            .get("lock")
            .and_then(Value::as_str)
            .map(|name| parse_param(name).ok_or_else(|| bad("survey.calc", "unknown edit.lock parameter")))
            .transpose()?;
        baseline
            .apply_edit(target, (param, value), lock_z, lock, a_tol)
            .map_err(|msg| bad("survey.calc", msg))?
    } else {
        baseline
            .measure(target, a_tol)
            .ok_or_else(|| bad("survey.calc", "baseline points p1 and p2 must not coincide in plan"))?
    };

    let world = res.point.to_world();
    s.last_point = world.xy();

    let saved_handle = if bool_or(p, "savePoint", false) {
        let space = s.space();
        let common = cadcraft_doc::Common::default();
        let h = s.doc_mut()?.add(&space, common, EntityKind::Point(Point { p: world, angle: 0.0 }))?;
        Some(h.0)
    } else {
        None
    };

    let message = format_result(s, &res);
    let mut out = json!({
        "world": [world.x, world.y, world.z],
        "survey": { "x": res.point.x, "y": res.point.y, "z": res.point.z },
        "baseline": {
            "length2d": base_len,
            "length3d": baseline.length_3d(),
            "azimuthDeg": base_az_deg,
            "azimuthGon": base_az_gon,
            "slopePct": base_slope,
        },
        "a": res.a,
        "b": res.b,
        "dzP1": res.dz_p1,
        "dzLine": res.dz_line,
        "dist2d": res.dist_2d,
        "dist3d": res.dist_3d,
        "azimuthDeg": res.azimuth_deg,
        "azimuthGon": res.azimuth_gon,
        "relAngleDeg": res.rel_angle_deg,
        "slopePct": res.slope_pct,
        "aOverrun": res.a_overrun,
        "aOverrunAmount": res.a_overrun_amount,
        "message": message,
    });
    if let Some(h) = saved_handle
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("savedHandle".into(), json!(h));
    }
    Ok(out)
}

fn resolve_target(s: &Session, p: &Value, baseline: &Baseline) -> Result<SurveyPoint> {
    if p.get("at").is_some() {
        let w = point3_req(s, "survey.calc", p, "at")?;
        return Ok(SurveyPoint::from_world(w));
    }
    let default_z = p
        .get("z")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .or_else(|| p.get("dz").and_then(Value::as_f64).filter(|v| v.is_finite()).map(|dz| baseline.p1.z + dz))
        .unwrap_or(baseline.p1.z);
    if let (Some(a), Some(b)) = (
        p.get("a").and_then(Value::as_f64).filter(|v| v.is_finite()),
        p.get("b").and_then(Value::as_f64).filter(|v| v.is_finite()),
    ) {
        return baseline
            .from_rect(a, b, default_z)
            .ok_or_else(|| bad("survey.calc", "baseline points p1 and p2 must not coincide in plan"));
    }
    if let (Some(az), Some(dist)) = (
        p.get("azimuth").and_then(Value::as_f64).filter(|v| v.is_finite()),
        p.get("distance").and_then(Value::as_f64).filter(|v| v.is_finite() && *v >= 0.0),
    ) {
        return Ok(baseline.from_polar_deg(az, dist, default_z));
    }
    Err(bad("survey.calc", "provide `at`, (`a` and `b`), or (`azimuth` and `distance`)"))
}

fn parse_param(name: &str) -> Option<SurveyParam> {
    match name {
        "A" | "a" => Some(SurveyParam::A),
        "B" | "b" => Some(SurveyParam::B),
        "Dist2d" | "dist2d" => Some(SurveyParam::Dist2d),
        "Dist3d" | "dist3d" => Some(SurveyParam::Dist3d),
        "AzimuthDeg" | "azimuthDeg" => Some(SurveyParam::AzimuthDeg),
        "AzimuthGon" | "azimuthGon" => Some(SurveyParam::AzimuthGon),
        "RelAngleDeg" | "relAngleDeg" => Some(SurveyParam::RelAngleDeg),
        "SlopePct" | "slopePct" => Some(SurveyParam::SlopePct),
        "DzP1" | "dzP1" => Some(SurveyParam::DzP1),
        "DzLine" | "dzLine" => Some(SurveyParam::DzLine),
        _ => None,
    }
}

fn format_result(s: &Session, res: &SurveyResult) -> String {
    let overrun = if res.a_overrun {
        format!("  [A-overrun: {}]", fmt_d(s, res.a_overrun_amount))
    } else {
        String::new()
    };
    format!(
        "X = {}  Y = {}  Z = {}\nA = {}  B = {}  dZ(P1) = {}  dZ(Line) = {}\nDist2D = {}  Dist3D = {}  Angle = {}  Slope = {:.2}%{}",
        fmt_d(s, res.point.x),
        fmt_d(s, res.point.y),
        fmt_d(s, res.point.z),
        fmt_d(s, res.a),
        fmt_d(s, res.b),
        fmt_d(s, res.dz_p1),
        fmt_d(s, res.dz_line),
        fmt_d(s, res.dist_2d),
        fmt_d(s, res.dist_3d),
        fmt_a(s, res.azimuth_deg.to_radians()),
        res.slope_pct,
        overrun
    )
}

#[derive(Default)]
pub(super) struct SurveyCalcM {
    p1: Option<Vec3>,
    p2: Option<Vec3>,
}

impl Interactive for SurveyCalcM {
    fn name(&self) -> &'static str {
        "SURVEY.CALC"
    }

    fn prompt(&self, _s: &Session) -> Prompt {
        if self.p1.is_none() {
            Prompt::new("Specify baseline first point (P1)", Accept::POINT)
        } else if let (Some(p1), None) = (self.p1, self.p2) {
            Prompt::new("Specify baseline second point (P2)", Accept::POINT).base(p1.xy())
        } else if let Some(p1) = self.p1 {
            Prompt::new("Specify target point", Accept::POINT).base(p1.xy())
        } else {
            Prompt::new("Specify target point", Accept::POINT)
        }
    }

    fn input(&mut self, s: &mut Session, i: Input) -> Result<Step> {
        match i {
            Input::Point(p) => {
                let z = z_at(s, p);
                let pt = Vec3::new(p.x, p.y, z);
                if self.p1.is_none() {
                    self.p1 = Some(pt);
                    s.last_point = p;
                } else if self.p2.is_none() {
                    if let Some(p1) = self.p1
                        && p1.xy().dist(pt.xy()) <= cadcraft_geom::EPS
                    {
                        return Err(bad("survey.calc", "P2 must differ from P1 in plan"));
                    }
                    self.p2 = Some(pt);
                } else if let (Some(p1), Some(p2)) = (self.p1, self.p2) {
                    let base = Baseline::from_world(p1, p2);
                    if let Some(res) = base.measure(SurveyPoint::from_world(pt), 0.0) {
                        for line in format_result(s, &res).lines() {
                            s.echo(line.to_string());
                        }
                    }
                    s.last_point = p;
                }
                Ok(Step::Continue)
            }
            Input::Enter => Ok(Step::Done),
            Input::Cancel => Ok(Step::Cancel),
            _ => Ok(Step::Continue),
        }
    }
}
