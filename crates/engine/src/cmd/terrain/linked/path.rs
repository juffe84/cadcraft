use cadcraft_doc::{EntityKind, Polyline3d};
use cadcraft_geom::{Vec2, Vec3};
use serde_json::{Value, json};

use super::{MAX_VERTICES, SOURCE_PREFIX, fence, linked_id, model_space};
use crate::cmd::{CommandSpec, bad, helpers::line3, point3_value, str_param};
use crate::{Accept, Input, Interactive, Prompt, Result, Session, Step};

pub(crate) const DRAW_SOURCE: &str = "tin.source.draw";
pub(crate) const REMOVE_CROSSED: &str = "tin.removecrossed";
pub(crate) const RESTORE_CROSSED: &str = "tin.restorecrossed";

#[derive(Clone, Copy)]
enum PathTool {
    Draw,
    Remove,
    Restore,
}

impl PathTool {
    fn id(self) -> &'static str {
        match self {
            Self::Draw => DRAW_SOURCE,
            Self::Remove => REMOVE_CROSSED,
            Self::Restore => RESTORE_CROSSED,
        }
    }

    fn validate_group(self, s: &Session, group: &str) -> Result<()> {
        let doc = s.doc()?;
        let g = doc.groups.iter().find(|g| g.name.eq_ignore_ascii_case(group));
        if g.is_some_and(|g| match self {
            Self::Draw | Self::Restore => g.linked_terrain_id().is_some(),
            Self::Remove => {
                !g.members.is_empty() && g.members.iter().all(|&h| doc.model.get(h).is_some_and(|e| super::super::triangle(&e.kind).is_some()))
            }
        }) {
            Ok(())
        } else {
            Err(bad(self.id(), "Choose a terrain surface for this tool."))
        }
    }

    fn commit(self, s: &mut Session, group: &str, points: Vec<Vec3>) -> Result<Value> {
        if points.len() < 2 || points.len() > MAX_VERTICES || points.iter().any(|p| !valid(*p)) {
            return Err(bad(self.id(), "Specify at least two valid points within the drawing range."));
        }
        match self {
            Self::Draw => draw(s, group, points),
            Self::Remove => fence::remove(s, group, points),
            Self::Restore => fence::restore_crossed(s, group, points),
        }
    }

    fn run(self, s: &mut Session, p: &Value) -> Result<Value> {
        let group = str_param(p, "group").ok_or_else(|| bad(self.id(), "Choose a terrain surface."))?;
        let raw = p
            .get("points")
            .and_then(Value::as_array)
            .filter(|a| a.len() <= MAX_VERTICES)
            .ok_or_else(|| bad(self.id(), "Specify the path points as coordinates."))?;
        let extrapolate = matches!(self, Self::Draw) && p.get("extrapolate").and_then(Value::as_bool).unwrap_or(false);
        let mut points = Vec::with_capacity(raw.len());
        for value in raw {
            let mut point = point3_value(value).ok_or_else(|| bad(self.id(), "Specify the path points as coordinates."))?;
            let explicit_z = value.get(2).or_else(|| value.get("z")).is_some() || value.as_str().is_some_and(|text| text.matches(',').count() == 2);
            if extrapolate && !explicit_z && points.len() >= 2 {
                let grade = grade(&points).ok_or_else(|| bad(self.id(), "Cannot extrapolate a vertical segment. Specify an elevation."))?;
                if let Some(&last) = points.last() {
                    point.z = last.z + grade * last.xy().dist(point.xy());
                }
            }
            points.push(point);
        }
        self.commit(s, group, points)
    }
}

pub(super) fn draw_spec() -> CommandSpec {
    CommandSpec::new(DRAW_SOURCE, "Draw Source Line", |s, p| PathTool::Draw.run(s, p))
        .params("{group: linked terrain name, points: [[x,y,z], ...], extrapolate?: false}. With extrapolate:true, omitted Z values after the first two points continue the previous segment's rise per horizontal distance. Explicit Z values always take precedence.")
        .enabled(model_space)
        .interactive(|_| Ok(Box::new(Draft::new(PathTool::Draw))))
}

pub(super) fn remove_spec() -> CommandSpec {
    CommandSpec::new(REMOVE_CROSSED, "Remove Triangles Along Line", |s, p| PathTool::Remove.run(s, p))
        .params("{group: terrain name, points: [[x,y], ...]}")
        .enabled(model_space)
        .interactive(|_| Ok(Box::new(Draft::new(PathTool::Remove))))
}

pub(super) fn restore_spec() -> CommandSpec {
    CommandSpec::new(RESTORE_CROSSED, "Restore Triangles Along Line", |s, p| PathTool::Restore.run(s, p))
        .params("{group: linked terrain name, points: [[x,y], ...]}")
        .enabled(model_space)
        .interactive(|_| Ok(Box::new(Draft::new(PathTool::Restore))))
}

fn valid(p: Vec3) -> bool {
    p.is_finite() && p.x.abs().max(p.y.abs()).max(p.z.abs()) <= 1e12
}

fn grade(points: &[Vec3]) -> Option<f64> {
    let [.., first, last] = points else { return None };
    let distance = first.xy().dist(last.xy());
    (distance > 1e-9).then(|| (last.z - first.z) / distance).filter(|grade| grade.is_finite())
}

fn draw(s: &mut Session, group: &str, points: Vec<Vec3>) -> Result<Value> {
    let rejected = || bad(DRAW_SOURCE, "Choose a linked terrain source group.");
    if points.windows(2).any(|pts| pts[0] == pts[1]) {
        return Err(bad(DRAW_SOURCE, "Consecutive source points must be distinct."));
    }
    let doc = s.doc()?;
    let id = linked_id(doc, &json!({"group":group}), DRAW_SOURCE)?;
    let i = doc.groups.iter().position(|g| g.description == format!("{SOURCE_PREFIX}{id}")).ok_or_else(rejected)?;
    let handle = s.add_entity(EntityKind::Polyline3d(Polyline3d { points, closed: false }))?;
    s.doc_mut()?.groups[i].members.push(handle);
    Ok(json!({"handle": handle.hex()}))
}

struct Draft {
    tool: PathTool,
    group: Option<String>,
    points: Vec<Vec3>,
    extrapolate: bool,
}

impl Draft {
    fn new(tool: PathTool) -> Self {
        Self { tool, group: None, points: Vec::new(), extrapolate: true }
    }
}

impl Interactive for Draft {
    fn name(&self) -> &'static str {
        match self.tool {
            PathTool::Draw => "TIN.SOURCE.DRAW",
            PathTool::Remove => "TIN.REMOVECROSSED",
            PathTool::Restore => "TIN.RESTORECROSSED",
        }
    }

    fn prompt(&self, _s: &Session) -> Prompt {
        if self.group.is_none() {
            return Prompt::new("Enter terrain surface name", Accept::TEXT);
        }
        let message = match (self.tool, self.points.len()) {
            (PathTool::Draw, 0) => "Specify start point of source line (X,Y,Z)",
            (PathTool::Draw, _) => "Specify next source point (X,Y,Z) or press Enter to finish",
            (PathTool::Remove, 0) => "Specify start point of removal line",
            (PathTool::Remove, _) => "Specify next removal point or press Enter to remove crossed triangles",
            (PathTool::Restore, 0) => "Specify start point of restoration line",
            (PathTool::Restore, _) => "Specify next restoration point or press Enter to restore crossed triangles",
        };
        let mut p = Prompt::new(message, Accept::POINT).base3_opt(self.points.last().copied());
        if !self.points.is_empty() {
            p = p.kw(&["Undo", "Clear"]);
        }
        if matches!(self.tool, PathTool::Draw) {
            p.keywords.push(if self.extrapolate { "Level" } else { "Extrapolate" }.into());
            if self.extrapolate {
                p.elevation_grade = grade(&self.points);
            }
        }
        p
    }

    fn input(&mut self, s: &mut Session, i: Input) -> Result<Step> {
        match i {
            Input::Text(group) if self.group.is_none() => {
                self.tool.validate_group(s, &group)?;
                self.group = Some(group);
            }
            Input::Point(p) if self.group.is_some() => {
                let p = s.point_position(p);
                if !valid(p) || self.points.len() == MAX_VERTICES {
                    return Err(bad(self.tool.id(), "The path point exceeds the drawing limits."));
                }
                if self.points.last() != Some(&p) {
                    self.points.push(p);
                    if matches!(self.tool, PathTool::Draw) && self.extrapolate && self.points.len() >= 2 && grade(&self.points).is_none() {
                        self.extrapolate = false;
                        s.echo("Cannot extrapolate a vertical segment. Keeping the last elevation until Extrapolate is enabled again.");
                    }
                }
            }
            Input::Keyword(k) if matches!(self.tool, PathTool::Draw) && k == "Extrapolate" => {
                if self.points.len() >= 2 && grade(&self.points).is_none() {
                    return Err(bad(DRAW_SOURCE, "Cannot extrapolate a vertical segment. Specify an elevation."));
                }
                self.extrapolate = true;
                s.echo("Source elevations continue the previous segment's grade. Explicit elevations and object snaps take precedence.");
            }
            Input::Keyword(k) if matches!(self.tool, PathTool::Draw) && k == "Level" => {
                self.extrapolate = false;
                s.echo("Source elevations stay at the last point's elevation unless specified or snapped.");
            }
            Input::Keyword(k) if k == "Undo" => {
                self.points.pop();
                if let Some(&p) = self.points.last() {
                    s.note_point3(p);
                }
            }
            Input::Keyword(k) if k == "Clear" => self.points.clear(),
            Input::Enter if let Some(group) = &self.group => {
                let repeated = !matches!(self.tool, PathTool::Draw);
                if repeated && self.points.is_empty() {
                    return Ok(Step::Done);
                }
                let result = self.tool.commit(s, group, self.points.clone())?;
                if let Some(removed) = result["removed"].as_u64() {
                    s.echo(format!("Removed {removed} crossed triangles."));
                }
                if let Some(restored) = result["restored"].as_u64() {
                    s.echo(format!("Restored {restored} crossed triangles."));
                }
                self.points.clear();
                return Ok(if repeated { Step::Checkpoint } else { Step::Done });
            }
            _ => {}
        }
        Ok(Step::Continue)
    }

    fn preview(&self, s: &Session, at: Vec2) -> Vec<EntityKind> {
        let z = self.points.last().map_or(0.0, |p| p.z);
        self.preview_3d(s, self.prompt(s).default_elevation(at.to3(z)))
    }

    fn preview_3d(&self, _s: &Session, p: Vec3) -> Vec<EntityKind> {
        let Some(&last) = self.points.last() else { return Vec::new() };
        let mut preview = vec![line3(last, p)];
        if self.points.len() >= 2 {
            preview.push(EntityKind::Polyline3d(Polyline3d { points: self.points.clone(), closed: false }));
        }
        preview
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cadcraft_doc::Handle;

    fn session() -> Session {
        let mut s = Session::new();
        let boundary = s.execute("3dpoly", &json!({"points":[[-20,-20,100],[40,-20,100],[40,40,100],[-20,40,100]],"closed":true})).unwrap();
        s.execute("tin.link", &json!({"name":"Site","handles":[boundary["handle"]]})).unwrap();
        s.start(DRAW_SOURCE).unwrap();
        s.input(Input::Text("Site".into())).unwrap();
        s
    }

    #[test]
    fn implicit_heights_follow_horizontal_grade_but_explicit_and_snapped_heights_win() {
        let mut s = session();
        s.cmdline("#0,0,100").unwrap();
        s.cmdline("#6,8,101").unwrap();
        let expected = Vec3::new(9.0, 12.0, 101.5);
        assert!((s.spatial_point_at_xy(expected.xy()).unwrap() - expected).len() < 1e-9);
        assert!((s.constrain_orbit_point(expected.xy().to3(0.0), false) - expected).len() < 1e-9);
        s.cmdline("#9,12").unwrap();
        assert!((s.last_point3() - expected).len() < 1e-9);
        s.cmdline("#12,16,0").unwrap();
        assert_eq!(s.last_point3().z, 0.0);
        let snapped = Vec3::new(15.0, 20.0, 55.0);
        s.input_picked_point3(snapped, crate::snap::mode::END).unwrap();
        assert_eq!(s.last_point3(), snapped);
        s.cmdline("@3,4").unwrap();
        let next = s.last_point3();
        assert!(next.z > snapped.z);
        assert!(((next.z - snapped.z) / next.xy().dist(snapped.xy()) - 11.0).abs() < 1e-9);
        s.input(Input::Enter).unwrap();
        let doc = s.doc().unwrap();
        let points = doc
            .model
            .iter()
            .find_map(|e| match &e.kind {
                EntityKind::Polyline3d(poly) if !poly.closed => Some(&poly.points),
                _ => None,
            })
            .unwrap();
        assert_eq!(points[2], expected);
        assert_eq!(points[4], snapped);
    }

    #[test]
    fn undo_clear_level_and_vertical_segments_do_not_leave_a_stale_grade() {
        let mut s = session();
        for point in ["#0,0,100", "#10,0,99", "#15,0,90"] {
            s.cmdline(point).unwrap();
        }
        s.cmdline("Undo").unwrap();
        assert!((s.spatial_point_at_xy(Vec2::new(15.0, 0.0)).unwrap().z - 98.5).abs() < 1e-9);
        s.cmdline("Level").unwrap();
        s.cmdline("#15,0").unwrap();
        assert_eq!(s.last_point3().z, 99.0);
        s.cmdline("Clear").unwrap();
        assert!(s.current_prompt().unwrap().elevation_grade.is_none());
        s.cmdline("Extrapolate").unwrap();
        s.cmdline("#0,0,100").unwrap();
        s.cmdline("#0,0,101").unwrap();
        assert!(s.current_prompt().unwrap().keywords.iter().any(|k| k == "Extrapolate"));
        s.cmdline("Extrapolate").unwrap();
        assert!(s.current_prompt().unwrap().elevation_grade.is_none());
        assert!(s.log.last().unwrap().contains("Cannot extrapolate a vertical segment"));
        s.cmdline("#10,0,102").unwrap();
        s.cmdline("Extrapolate").unwrap();
        s.input(Input::Point(Vec2::new(15.0, 0.0))).unwrap();
        assert!((s.last_point3().z - 102.5).abs() < 1e-9);
    }

    #[test]
    fn automated_extrapolation_and_whole_line_deletion_rebuild_and_undo() {
        let mut s = session();
        s.cancel();
        let result = s.execute(DRAW_SOURCE, &json!({"group":"Site","extrapolate":true,"points":[[0,0,100],[6,8,101],[9,12],[12,16,103]]})).unwrap();
        let handle = Handle::parse_hex(result["handle"].as_str().unwrap()).unwrap();
        let EntityKind::Polyline3d(poly) = &s.doc().unwrap().model.get(handle).unwrap().kind else { panic!("expected source line") };
        assert!((poly.points[2].z - 101.5).abs() < 1e-9);
        assert_eq!(poly.points[3].z, 103.0);
        let before = s.execute("tin.source.points", &json!({"group":"Site"})).unwrap();
        s.execute("tin.source.delete", &json!({"group":"Site","handle":result["handle"]})).unwrap();
        assert!(s.doc().unwrap().model.get(handle).is_none());
        let after = s.execute("tin.source.points", &json!({"group":"Site"})).unwrap();
        assert!(after["points"].as_array().unwrap().len() < before["points"].as_array().unwrap().len());
        s.execute("u", &Value::Null).unwrap();
        assert!(s.doc().unwrap().model.get(handle).is_some());
        assert_eq!(s.execute("tin.source.points", &json!({"group":"Site"})).unwrap(), before);
        assert!(s.execute(DRAW_SOURCE, &json!({"group":"Site","extrapolate":true,"points":[[0,0,100],[0,0,101],[10,0]]})).is_err());
    }
}
