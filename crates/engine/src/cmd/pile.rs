//! Concrete pile recognition and editable five-line representations.
use cadcraft_doc::{Common, Drawing, EntityKind, Group, Handle, Line, Space};
use cadcraft_geom::{Vec3, pile::Pile};
use serde_json::{Value, json};

use super::{CommandSpec, bad, str_param};
use crate::{Result, Session};

const DETECT: &str = "pile.detect";
const PLACE: &str = "pile.place";
const EDIT: &str = "pile.edit";
const LIST: &str = "pile.list";
const GROUP_PREFIX: &str = "CADCraft concrete pile ";
const XDATA_APP: &str = "CADCRAFT_PILE";
const MAX_PILES: usize = 10_000;

#[derive(Clone, Copy)]
struct Record {
    pile: Pile,
    origin: Option<Pile>,
    support: usize,
    faces: usize,
    rms: f64,
    estimated_bottom: bool,
    color_support: Option<f64>,
}

pub(super) fn specs() -> [CommandSpec; 4] {
    [
        CommandSpec::new(DETECT, "Detect Concrete Piles", detect)
            .params(
                "{width?: raw coordinate units, default physical width 350 mm; useColor?: bool, default true; unitCode?: 0–24, raw coordinate INSUNITS (default: metres for a cloud-only LAS, else current drawing units)} → {piles:[{group,bottom,top,yaw,width,supportCount,supportedFaces,rms,estimatedBottom,colorSupport?,handles,fitStatsAtInitialPose,alreadyPresent}]}",
            )
            .enabled(cloud_space),
        CommandSpec::new(PLACE, "Place Concrete Pile", place)
            .params("{bottom:[x,y,z],top:[x,y,z],yaw?: radians, width?: drawing units, unitCode?: 0–24} → {piles:[{group,bottom,top,yaw,width,handles}]}")
            .enabled(model_space),
        CommandSpec::new(EDIT, "Edit Concrete Pile", edit).params("{group,bottom:[x,y,z],top:[x,y,z],yaw,width} → {pile}").enabled(model_space),
        CommandSpec::new(LIST, "List Concrete Piles", list)
            .params("{} → {piles:[{group,bottom,top,yaw,width,supportCount,supportedFaces,rms,estimatedBottom,handles,fitStatsAtInitialPose}], drawingUnitCode, defaultWidth}")
            .enabled(model_space)
            .noundo(),
    ]
}

fn model_space(s: &Session) -> std::result::Result<(), String> {
    if s.state().is_ok_and(|state| state.space == Space::Model && state.block_editor().is_none()) { Ok(()) } else { Err("use model space".into()) }
}

fn cloud_space(s: &Session) -> std::result::Result<(), String> {
    model_space(s)?;
    if s.doc().is_ok_and(|drawing| drawing.point_cloud.is_some()) { Ok(()) } else { Err("open a point cloud".into()) }
}

fn unit_code(d: &Drawing, params: &Value) -> Result<(i64, bool)> {
    let explicit = params.get("unitCode").is_some();
    let code = if let Some(value) = params.get("unitCode") {
        value.as_i64().filter(|code| (0..=24).contains(code)).ok_or_else(|| bad("pile", "unitCode must be an integer from 0 to 24"))?
    } else if d.point_cloud.is_some() && d.model.is_empty() {
        6
    } else {
        let current = d.header.i64("INSUNITS", 4);
        if (0..=24).contains(&current) { current } else { 4 }
    };
    Ok((code, explicit || (d.point_cloud.is_some() && d.model.is_empty())))
}

fn default_width(code: i64) -> f64 {
    350.0 * super::exchange::units_per_mm_code(code)
}

fn set_unit_code(s: &mut Session, code: i64, commit: bool) -> Result<()> {
    if commit && s.doc()?.header.i64("INSUNITS", 4) != code {
        s.doc_mut()?.header.set_i64("INSUNITS", code);
    }
    Ok(())
}

fn point(p: &Value, key: &str) -> Result<Vec3> {
    let values = p.get(key).and_then(Value::as_array).ok_or_else(|| bad("pile", format!("{key} must be [x,y,z]")))?;
    if values.len() != 3 {
        return Err(bad("pile", format!("{key} must be [x,y,z]")));
    }
    let mut xyz = [0.0; 3];
    for (out, value) in xyz.iter_mut().zip(values) {
        *out = value.as_f64().ok_or_else(|| bad("pile", format!("{key} coordinates must be numbers")))?;
    }
    let point = Vec3::new(xyz[0], xyz[1], xyz[2]);
    if !point.is_finite() || xyz.iter().any(|v| v.abs() > 1e12) {
        return Err(bad("pile", format!("{key} is outside the supported coordinate range")));
    }
    Ok(point)
}

fn number(p: &Value, key: &str, default: f64) -> Result<f64> {
    let n = p.get(key).map_or(Some(default), Value::as_f64).ok_or_else(|| bad("pile", format!("{key} must be a number")))?;
    if !n.is_finite() || n.abs() > 1e12 {
        return Err(bad("pile", format!("{key} must be finite and within the supported range")));
    }
    Ok(n)
}

fn record(
    pile: Pile,
    origin: Option<Pile>,
    support: usize,
    faces: usize,
    rms: f64,
    estimated_bottom: bool,
    color_support: Option<f64>,
) -> Result<Record> {
    if !pile.width.is_finite() || pile.width <= 0.0 || pile.width > 1e12 || !pile.yaw.is_finite() || pile.frame().is_none() {
        return Err(bad("pile", "pile pose needs a positive width and distinct finite endpoints"));
    }
    Ok(Record {
        pile,
        origin,
        support,
        faces,
        rms,
        estimated_bottom,
        color_support: color_support.filter(|v| v.is_finite() && (0.0..=1.0).contains(v)),
    })
}

fn payload(r: Record) -> Value {
    let mut value = json!({"bottom":[r.pile.bottom.x,r.pile.bottom.y,r.pile.bottom.z],"top":[r.pile.top.x,r.pile.top.y,r.pile.top.z],"yaw":r.pile.yaw,"width":r.pile.width,"supportCount":r.support,"supportedFaces":r.faces,"rms":r.rms,"estimatedBottom":r.estimated_bottom,
        "origin":r.origin.map(|p|json!({"bottom":[p.bottom.x,p.bottom.y,p.bottom.z],"top":[p.top.x,p.top.y,p.top.z],"yaw":p.yaw,"width":p.width}))});
    if let Some(support) = r.color_support {
        value["colorSupport"] = json!(support);
    }
    value
}

fn parse_group(d: &Drawing, g: &Group) -> Option<Record> {
    if g.description != description() || g.members.len() != 5 {
        return None;
    }
    let e = d.entity(*g.members.first()?)?;
    let v: Value = serde_json::from_str(&cadcraft_doc::road::metadata(&e.common, XDATA_APP)?).ok()?;
    let pile = current_pose(d, g)?;
    let support = v.get("supportCount").and_then(Value::as_u64).unwrap_or(0) as usize;
    let faces = v.get("supportedFaces").and_then(Value::as_u64).unwrap_or(0) as usize;
    let rms = v.get("rms").and_then(Value::as_f64).unwrap_or(0.0);
    let origin = v.get("origin").and_then(parse_pile);
    record(
        pile,
        origin,
        support,
        faces,
        rms,
        v.get("estimatedBottom").and_then(Value::as_bool).unwrap_or(false),
        v.get("colorSupport").and_then(Value::as_f64),
    )
    .ok()
}

fn current_pose(d: &Drawing, g: &Group) -> Option<Pile> {
    let lines: Vec<Line> = g
        .members
        .iter()
        .map(|h| match &d.entity(*h)?.kind {
            EntityKind::Line(line) => Some(line.clone()),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let [l0, l1, l2, l3, center] = lines.as_slice() else { return None };
    let axis = center.b - center.a;
    let width_x = ((l1.a - l0.a).len() + (l2.a - l3.a).len()) * 0.5;
    let width_y = ((l3.a - l0.a).len() + (l2.a - l1.a).len()) * 0.5;
    let width = (width_x + width_y) * 0.5;
    let coord_scale = lines
        .iter()
        .flat_map(|line| [line.a.x.abs(), line.a.y.abs(), line.a.z.abs(), line.b.x.abs(), line.b.y.abs(), line.b.z.abs()])
        .fold(1.0_f64, f64::max);
    let tol = width * 1e-5 + coord_scale * f64::EPSILON * 32.0;
    if !width.is_finite() || width <= 0.0 || (width_x - width_y).abs() > tol || axis.len() <= cadcraft_geom::EPS {
        return None;
    }
    let x = ((l1.a - l0.a) + (l2.a - l3.a)).normalized();
    let [base_x, base_y, _] = (Pile { bottom: center.a, top: center.b, yaw: 0.0, width }).frame()?;
    let yaw = x.dot(base_y).atan2(x.dot(base_x));
    let pile = Pile { bottom: center.a, top: center.b, yaw, width };
    let expected = pile.lines()?;
    lines.iter().zip(expected).all(|(line, (a, b))| (line.a - a).len() <= tol && (line.b - b).len() <= tol).then_some(pile)
}

fn parse_pile(v: &Value) -> Option<Pile> {
    let pile =
        Pile { bottom: read_vec(v.get("bottom")?)?, top: read_vec(v.get("top")?)?, yaw: v.get("yaw")?.as_f64()?, width: v.get("width")?.as_f64()? };
    pile.frame().is_some().then_some(pile)
}

fn read_vec(v: &Value) -> Option<Vec3> {
    let a = v.as_array()?;
    if a.len() != 3 {
        return None;
    }
    Some(Vec3::new(a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?))
}

fn response(name: &str, r: Record, handles: &[cadcraft_doc::Handle]) -> Value {
    let mut v = payload(r);
    v["group"] = json!(name);
    v["handles"] = json!(handles.iter().map(|handle| handle.hex()).collect::<Vec<_>>());
    v["fitStatsAtInitialPose"] = json!(r.origin.is_some());
    v["alreadyPresent"] = json!(false);
    v
}

fn list(s: &mut Session, _: &Value) -> Result<Value> {
    let d = s.doc()?;
    let (code, _) = unit_code(d, &Value::Null)?;
    let piles = d.groups.iter().filter_map(|g| parse_group(d, g).map(|r| response(&g.name, r, &g.members))).collect::<Vec<_>>();
    Ok(json!({"piles":piles,"drawingUnitCode":code,"defaultWidth":default_width(code)}))
}

fn detect(s: &mut Session, p: &Value) -> Result<Value> {
    let (code, commit_units) = unit_code(s.doc()?, p)?;
    let width = number(p, "width", default_width(code))?;
    let use_color = p.get("useColor").map_or(Some(true), Value::as_bool).ok_or_else(|| bad(DETECT, "useColor must be a boolean"))?;
    if width <= 0.0 || width > 1e12 {
        return Err(bad(DETECT, "width must be positive and within the supported range"));
    }
    let cloud = s.doc()?.point_cloud.as_ref().ok_or_else(|| bad(DETECT, "there is no open point cloud"))?;
    if cloud.source_count != cloud.points().len() as u64 {
        return Err(bad(
            DETECT,
            format!("detection requires full-resolution points; this view retains {} of {} source points", cloud.points().len(), cloud.source_count),
        ));
    }
    let found = if use_color && cloud.has_rgb {
        let to_rgb8 = |channel: u16| if cloud.rgb_is_8_bit { channel.min(255) as u8 } else { (channel / 257).min(255) as u8 };
        cadcraft_geom::pile::detect_colored(cloud.points().iter().map(|p| (p.position, p.rgb.map(to_rgb8))), width).map_err(|e| bad(DETECT, e))?
    } else {
        cadcraft_geom::pile::detect(cloud.points().iter().map(|p| p.position), width).map_err(|e| bad(DETECT, e))?
    };
    if found.len() > MAX_PILES {
        return Err(bad(DETECT, format!("detection returned more than {MAX_PILES} piles")));
    }
    if !found.is_empty() {
        set_unit_code(s, code, commit_units)?;
    }
    let mut output = Vec::with_capacity(found.len());
    let mut existing = {
        let d = s.doc()?;
        d.groups.iter().filter_map(|g| parse_group(d, g).map(|r| (g.name.clone(), r, g.members.clone()))).collect::<Vec<_>>()
    };
    for detection in found {
        if let Some(index) = existing.iter().position(|(_, old, _)| duplicate_candidate(*old, detection.pile)) {
            let (name, mut r, handles) = existing[index].clone();
            if r.origin.is_some() && detection.color_support.is_some() && r.color_support != detection.color_support {
                r.color_support = detection.color_support;
                persist_metadata(s.doc_mut()?, &handles, r, DETECT)?;
                existing[index].1 = r;
            }
            let mut item = response(&name, r, &handles);
            item["alreadyPresent"] = json!(true);
            output.push(item);
            continue;
        }
        let r = record(
            detection.pile,
            Some(detection.pile),
            detection.support,
            detection.faces,
            detection.rms,
            detection.estimated_bottom,
            detection.color_support,
        )?;
        let name = create(s, r)?;
        let members = s.doc()?.groups.iter().find(|g| g.name == name).map(|g| g.members.clone()).unwrap_or_default();
        output.push(response(&name, r, &members));
        existing.push((name, r, members));
    }
    Ok(json!({"piles":output}))
}

fn place(s: &mut Session, p: &Value) -> Result<Value> {
    let (code, commit_units) = unit_code(s.doc()?, p)?;
    let r = record(
        Pile { bottom: point(p, "bottom")?, top: point(p, "top")?, yaw: number(p, "yaw", 0.0)?, width: number(p, "width", default_width(code))? },
        None,
        0,
        0,
        0.0,
        false,
        None,
    )?;
    set_unit_code(s, code, commit_units)?;
    let name = create(s, r)?;
    let members = s.doc()?.groups.iter().find(|g| g.name == name).map(|g| g.members.clone()).unwrap_or_default();
    Ok(json!({"piles":[response(&name,r,&members)]}))
}

fn edit(s: &mut Session, p: &Value) -> Result<Value> {
    let name = str_param(p, "group").ok_or_else(|| bad(EDIT, "group is required"))?.to_owned();
    let old = {
        let d = s.doc()?;
        d.groups
            .iter()
            .find(|g| g.name.eq_ignore_ascii_case(&name))
            .and_then(|g| parse_group(d, g))
            .ok_or_else(|| bad(EDIT, "select a concrete pile group"))?
    };
    let r = record(
        Pile { bottom: point(p, "bottom")?, top: point(p, "top")?, yaw: number(p, "yaw", old.pile.yaw)?, width: number(p, "width", old.pile.width)? },
        old.origin,
        old.support,
        old.faces,
        old.rms,
        old.estimated_bottom,
        old.color_support,
    )?;
    let lines = r.pile.lines().ok_or_else(|| bad(EDIT, "pile pose cannot produce linework"))?;
    let (handles, old_lines, metadata) = {
        let d = s.doc()?;
        let g = d.groups.iter().find(|g| g.name.eq_ignore_ascii_case(&name)).ok_or_else(|| bad(EDIT, "pile group disappeared"))?;
        if g.members.len() != 5 {
            return Err(bad(EDIT, "pile geometry has been changed; restore its five member lines before editing"));
        }
        let mut old_lines = Vec::with_capacity(5);
        for handle in &g.members {
            let entity = d.entity(*handle).ok_or_else(|| bad(EDIT, "pile member line is missing"))?;
            let EntityKind::Line(line) = &entity.kind else {
                return Err(bad(EDIT, "pile geometry has been changed; restore its five member lines before editing"));
            };
            old_lines.push(line.clone());
        }
        let metadata = prepare_metadata(d, &g.members, r, EDIT)?;
        (g.members.clone(), old_lines, metadata)
    };
    let d = s.doc_mut()?;
    for (((h, (a, b)), old_line), common) in handles.iter().zip(lines).zip(old_lines).zip(metadata) {
        if old_line.a == a && old_line.b == b && d.entity(*h).is_some_and(|entity| entity.common == common) {
            continue;
        }
        d.modify_entity(*h, |e| {
            e.common = common;
            if let EntityKind::Line(line) = &mut e.kind {
                line.a = a;
                line.b = b;
            }
        })
        .map_err(|e| bad(EDIT, e.to_string()))?;
    }
    Ok(json!({"pile":response(&name,r,&handles)}))
}

fn create(s: &mut Session, r: Record) -> Result<String> {
    let lines = r.pile.lines().ok_or_else(|| bad("pile", "pile pose cannot produce linework"))?;
    let name = {
        let d = s.doc()?;
        (1..=d.groups.len() + 1)
            .map(|i| format!("PILE-{i:04}"))
            .find(|n| !d.groups.iter().any(|g| g.name.eq_ignore_ascii_case(n)))
            .unwrap_or_else(|| "PILE".into())
    };
    let mut handles = Vec::with_capacity(5);
    let mut common = s.current_common();
    cadcraft_doc::road::register(s.doc_mut()?, XDATA_APP);
    if !cadcraft_doc::road::store_metadata(&mut common, XDATA_APP, &payload(r).to_string()) {
        return Err(bad("pile", "pile metadata could not be stored"));
    }
    let d = s.doc_mut()?;
    for (a, b) in lines {
        handles.push(d.add(&Space::Model, common.clone(), EntityKind::Line(Line { a, b }))?);
    }
    d.groups.push(Group { name: name.clone(), description: description(), selectable: true, members: handles });
    Ok(name)
}

fn description() -> String {
    GROUP_PREFIX.trim_end().to_owned()
}

fn prepare_metadata(d: &Drawing, handles: &[Handle], r: Record, command: &str) -> Result<Vec<Common>> {
    let data = payload(r).to_string();
    handles
        .iter()
        .map(|&handle| {
            let entity = d.entity(handle).ok_or_else(|| bad(command, "pile member line is missing"))?;
            let mut common = entity.common.clone();
            if !cadcraft_doc::road::store_metadata(&mut common, XDATA_APP, &data) {
                return Err(bad(command, "pile metadata could not be stored"));
            }
            Ok(common)
        })
        .collect()
}

fn persist_metadata(d: &mut Drawing, handles: &[Handle], r: Record, command: &str) -> Result<()> {
    let metadata = prepare_metadata(d, handles, r, command)?;
    for (&handle, common) in handles.iter().zip(metadata) {
        if d.entity(handle).is_some_and(|entity| entity.common != common) {
            d.modify_entity(handle, |entity| entity.common = common).map_err(|error| bad(command, error.to_string()))?;
        }
    }
    Ok(())
}

fn duplicate_candidate(existing: Record, detected: Pile) -> bool {
    let pose = existing.origin.unwrap_or(existing.pile);
    let tolerance = (pose.width.min(detected.width) * 0.45).max(0.02);
    if (pose.bottom - detected.bottom).len() > tolerance
        || (pose.top - detected.top).len() > tolerance
        || (pose.width - detected.width).abs() > tolerance * 0.5
    {
        return false;
    }
    let (Some(a), Some(b)) = (pose.frame(), detected.frame()) else { return false };
    let angular = 10_f64.to_radians().cos();
    a[2].dot(b[2]) >= angular && a[0].dot(b[0]).abs().max(a[0].dot(b[1]).abs()) >= angular
}
