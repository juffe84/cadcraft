//! Preview and build a named, layered junction from grouped terrain in model space.
use std::{collections::HashSet, sync::Arc};

use cadcraft_doc::{
    Common, Drawing, EntityKind, Face3d, Group, Handle, Layer, Point, Polyline3d, Space, road,
    terrain::{JUNCTION_LINES_PREFIX, JUNCTION_SURFACE_PREFIX, source_vertices},
};
use cadcraft_geom::{
    Vec2, Vec3,
    terrain::{self, JunctionBoundaryIssue, JunctionFitError, JunctionPair, JunctionResult, Triangle},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{model_space, triangle};
use crate::{
    Result, Session,
    cmd::{CommandSpec, bad},
};

mod guides;

const BUILD: &str = "tin.junction.build";
const PREVIEW: &str = "tin.junction.preview";
const RECIPE: &str = "CADCraft junction design";
const APP: &str = "CADCRAFT_JUNCTION";
const DATA_LAYER: &str = "CADCRAFT-JUNCTION-DATA";
const LIMIT: usize = 80_000;
const SCHEMA: &str = "{name, boundaries:[closed polyline handles], pairs:[{main:surface name, branch:surface name, minimumThickness?:number}], rawTop?:surface name, maximumGap?:distance in drawing units (defaults to 0), showResult?:bool, guideLines?:[additional source line handles]}. Order pairs top to bottom.";

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Design {
    name: String,
    boundaries: Vec<String>,
    pairs: Vec<Pair>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    raw_top: Option<String>,
    #[serde(default)]
    maximum_gap: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    guide_lines: Vec<String>,
    #[serde(default = "yes")]
    show_result: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Pair {
    main: String,
    branch: String,
    #[serde(default)]
    minimum_thickness: f64,
}

fn yes() -> bool {
    true
}

pub(super) fn specs() -> [CommandSpec; 7] {
    [
        CommandSpec::new(PREVIEW, "Preview Junction Fit", preview).enabled(model_space).noundo().params(SCHEMA),
        CommandSpec::new(BUILD, "Build Junction", build).enabled(model_space).params(SCHEMA),
        CommandSpec::new("tin.junction.list", "List Junction Designs", list).enabled(model_space).noundo(),
        CommandSpec::new("tin.junction.get", "Read Junction Design", get).enabled(model_space).noundo().params("{name} → design parameters"),
        CommandSpec::new("tin.junction.boundaries", "Read Junction Boundaries", selected_boundaries)
            .enabled(model_space)
            .noundo()
            .params("{} → {handles: selected closed polyline handles}"),
        CommandSpec::new("tin.junction.guides", "List Fitted Junction Guides", guides::list)
            .enabled(model_space)
            .noundo()
            .params("{group?} → {groups:[{name,guides:[{handle,label}]}]}"),
        CommandSpec::new("tin.junction.selectguides", "Read Selected Junction Guide Sources", guides::selected)
            .enabled(model_space)
            .noundo()
            .params("{} → {handles: selected source line handles}"),
    ]
}

fn reject(command: &str, error: impl Into<String>) -> crate::EngineError {
    bad(command, error)
}

fn list(session: &mut Session, _: &Value) -> Result<Value> {
    Ok(json!({"junctions": session.doc()?.groups.iter().filter(|group| group.description == RECIPE).map(|group| &group.name).collect::<Vec<_>>() }))
}

fn get(session: &mut Session, params: &Value) -> Result<Value> {
    let command = "tin.junction.get";
    let name = params["name"].as_str().ok_or_else(|| reject(command, "Choose a saved junction."))?;
    let doc = session.doc()?;
    let text = doc
        .groups
        .iter()
        .find(|group| group.description == RECIPE && group.name.eq_ignore_ascii_case(name))
        .and_then(|group| group.members.first())
        .and_then(|&handle| doc.model.get(handle))
        .and_then(|marker| road::metadata(&marker.common, APP))
        .ok_or_else(|| reject(command, "The saved junction settings are missing."))?;
    serde_json::from_str(&text).map_err(|error| reject(command, error.to_string()))
}

fn selected_boundaries(session: &mut Session, _: &Value) -> Result<Value> {
    let command = "tin.junction.boundaries";
    let handles: Vec<_> = session.selection().iter().map(|handle| handle.hex()).collect();
    boundaries(session.doc()?, &handles, command)?;
    Ok(json!({"handles":handles}))
}

fn boundaries(doc: &Drawing, handles: &[String], command: &str) -> Result<Vec<Vec<Vec2>>> {
    if !(1..=8).contains(&handles.len()) {
        return Err(reject(command, "Select one to eight closed junction polylines."));
    }
    let mut seen = HashSet::new();
    handles
        .iter()
        .map(|text| {
            let entity = Handle::parse_hex(text)
                .filter(|handle| seen.insert(*handle))
                .and_then(|handle| doc.model.get(handle))
                .ok_or_else(|| reject(command, format!("Missing or duplicate junction boundary {text}.")))?;
            let closed = match &entity.kind {
                EntityKind::LwPolyline(line) => line.closed,
                EntityKind::Polyline3d(line) => line.closed,
                _ => false,
            };
            if !closed {
                return Err(reject(command, "Draw and select closed polylines around the junctions."));
            }
            let mut path: Vec<_> = source_vertices(entity, terrain::MAX_BOUNDARY_POINTS + 1)
                .map_err(|error| reject(command, error))?
                .into_iter()
                .map(Vec3::xy)
                .collect();
            path.dedup();
            if path.first() == path.last() {
                path.pop();
            }
            if path.len() < 3 || path.iter().any(|point| !point.is_finite() || point.x.abs().max(point.y.abs()) > 1e12) {
                return Err(reject(command, "Each junction boundary needs at least three valid plan vertices."));
            }
            Ok(path)
        })
        .collect()
}

fn surface(doc: &Drawing, name: &str, command: &str) -> Result<Vec<Triangle>> {
    let group = doc
        .groups
        .iter()
        .find(|group| group.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| reject(command, format!("Terrain surface {name} is missing.")))?;
    if group.members.is_empty() || group.members.len() > LIMIT {
        return Err(reject(command, format!("Terrain surface {name} is empty or exceeds the triangle limit.")));
    }
    group
        .members
        .iter()
        .map(|&handle| {
            doc.model
                .get(handle)
                .and_then(|entity| triangle(&entity.kind))
                .ok_or_else(|| reject(command, format!("Terrain surface {name} contains an invalid triangle.")))
        })
        .collect()
}

fn read_design(params: &Value, command: &str) -> Result<Design> {
    let mut design: Design = serde_json::from_value(params.clone()).map_err(|error| reject(command, error.to_string()))?;
    design.name = design.name.trim().to_owned();
    if !road::valid_name(&design.name) || !(1..=12).contains(&design.pairs.len()) {
        return Err(reject(command, "Enter a valid junction name and choose one to twelve surface pairs."));
    }
    if design.guide_lines.len() > road::MAX_REFERENCES {
        return Err(reject(command, "Select up to 64 source guide lines or polylines."));
    }
    let mut assigned = HashSet::new();
    for name in design.pairs.iter().flat_map(|pair| [&pair.main, &pair.branch]).chain(design.raw_top.as_ref()) {
        if name.trim().is_empty() || !assigned.insert(name.to_ascii_lowercase()) {
            return Err(reject(command, "Choose a separate terrain surface for every layer and the optional raw top."));
        }
    }
    Ok(design)
}

enum Fit {
    Ready(JunctionResult, Vec2),
    BoundaryIssue(Box<JunctionBoundaryIssue>),
}

fn fit(doc: &Drawing, design: &Design, command: &str) -> Result<Fit> {
    let outlines = boundaries(doc, &design.boundaries, command)?;
    let mut surfaces = Vec::new();
    let mut count = 0;
    for pair in &design.pairs {
        let main = surface(doc, &pair.main, command)?;
        let branch = surface(doc, &pair.branch, command)?;
        count += main.len() + branch.len();
        if count > LIMIT {
            return Err(reject(command, "The junction input exceeds the triangle limit."));
        }
        surfaces.push((main, branch));
    }
    let inputs: Vec<_> = surfaces
        .iter()
        .zip(&design.pairs)
        .map(|((main, branch), pair)| JunctionPair { main, branch, minimum_thickness: pair.minimum_thickness })
        .collect();
    let raw = design.raw_top.as_ref().map(|name| surface(doc, name, command)).transpose()?;
    match terrain::fit_junction(&inputs, &outlines, raw.as_deref(), design.maximum_gap, LIMIT) {
        Ok(result) => Ok(Fit::Ready(result, outlines[0][0])),
        Err(JunctionFitError::Boundaries(issue)) => Ok(Fit::BoundaryIssue(issue)),
        Err(JunctionFitError::Geometry(message)) => Err(reject(command, message)),
    }
}

fn empty_handles<'a>(design: &'a Design, issue: &JunctionBoundaryIssue) -> Vec<&'a str> {
    issue.empty_regions.iter().map(|&i| design.boundaries[i].as_str()).collect()
}

fn report(fit: &JunctionResult, preview: bool) -> Value {
    let layers = fit
        .layers
        .iter()
        .map(|layer| {
            let mut result = json!({
                "maximumChange": layer.maximum_change, "maximumGrade": layer.maximum_grade,
                "minimumThickness": layer.minimum_thickness, "conflictCount": layer.conflicts.len(),
                "triangles":layer.triangles.len(), "seamSegments":layer.seams.len(),
                "gapTriangles":layer.gap_triangles.len(),
            });
            if preview {
                result["preview"] = json!(layer.preview);
                result["gapPreview"] = json!(layer.gap_triangles);
                result["seams"] = json!(layer.seams);
                result["conflicts"] = json!(layer.conflicts);
            }
            result
        })
        .collect::<Vec<_>>();
    json!({"layers":layers, "usedRawTop":fit.used_raw_top,
        "ready":fit.layers.iter().all(|layer| layer.conflicts.is_empty())})
}

fn preview(session: &mut Session, params: &Value) -> Result<Value> {
    let design = read_design(params, PREVIEW)?;
    match fit(session.doc()?, &design, PREVIEW)? {
        Fit::Ready(result, _) => Ok(report(&result, true)),
        Fit::BoundaryIssue(issue) => Ok(json!({
            "ready":false, "layers":[], "boundaryIssue":{
                "surface":design.pairs[issue.layer].branch,
                "emptyHandles":empty_handles(&design, &issue),
                "emptyOutlines":issue.empty_outlines,
                "insideSeams":issue.inside_seams,
                "outsideSeams":issue.outside_seams
            }
        })),
    }
}

fn add_group(doc: &mut Drawing, name: String, description: String, members: Vec<Handle>, selectable: bool) {
    if !members.is_empty() {
        doc.groups.push(Group { name, description, selectable, members });
    }
}

fn build(session: &mut Session, params: &Value) -> Result<Value> {
    let design = read_design(params, BUILD)?;
    let doc = session.doc()?;
    let (fitted, origin) = match fit(doc, &design, BUILD)? {
        Fit::Ready(fitted, origin) => (fitted, origin),
        Fit::BoundaryIssue(issue) => {
            let mut messages = Vec::new();
            if !issue.empty_regions.is_empty() {
                messages
                    .push(format!("No shared seam or gap within the allowed width inside boundaries {}.", empty_handles(&design, &issue).join(", ")));
            }
            if !issue.outside_seams.is_empty() {
                messages.push("An unequal-height seam lies outside the selected boundaries.".into());
            }
            return Err(reject(BUILD, format!("{}: {}", design.pairs[issue.layer].branch, messages.join(" "))));
        }
    };
    if fitted.layers.iter().any(|layer| !layer.conflicts.is_empty()) {
        return Err(reject(BUILD, "The fitted layers cross or are too thin. Review the marked points in the preview before building."));
    }

    let existing = doc.groups.iter().find(|group| group.name.eq_ignore_ascii_case(&design.name));
    let marker = match existing {
        Some(group) if group.description == RECIPE => Some(
            *group
                .members
                .first()
                .filter(|&&handle| doc.model.get(handle).is_some())
                .ok_or_else(|| reject(BUILD, "The saved junction marker is missing."))?,
        ),
        Some(_) => return Err(reject(BUILD, "The junction name is already used by another group.")),
        None => None,
    };
    let text = serde_json::to_string(&design).map_err(|error| reject(BUILD, error.to_string()))?;
    let mut common = Common { layer: DATA_LAYER.into(), ..Default::default() };
    if !road::store_metadata(&mut common, APP, &text) {
        return Err(reject(BUILD, "The junction parameters exceed the drawing metadata limit."));
    }
    let mut next = doc.clone();
    road::register(&mut next, APP);
    if next.layer(DATA_LAYER).is_none() {
        next.layers.push(Layer { on: false, plot: false, ..Layer::new(DATA_LAYER) });
    }
    let marker = match marker {
        Some(handle) => {
            next.model.modify(handle, |entity| entity.common = common);
            handle
        }
        None => next.add(&Space::Model, common, EntityKind::Point(Point { p: origin.to3(0.0), angle: 0.0 }))?,
    };
    let id = marker.hex();
    let owns = |group: &Group| {
        group.description == RECIPE && group.name.eq_ignore_ascii_case(&design.name)
            || [JUNCTION_SURFACE_PREFIX, JUNCTION_LINES_PREFIX]
                .iter()
                .any(|prefix| group.description.strip_prefix(prefix).and_then(|tag| tag.split_once(' ')).is_some_and(|(owner, _)| owner == id))
    };
    let sources: HashSet<_> = design
        .pairs
        .iter()
        .flat_map(|pair| [&pair.main, &pair.branch])
        .chain(design.raw_top.as_ref())
        .map(|name| name.to_ascii_lowercase())
        .collect();
    if next.groups.iter().any(|group| owns(group) && sources.contains(&group.name.to_ascii_lowercase())) {
        return Err(reject(BUILD, "A junction cannot use its own output surface as input."));
    }

    let mut remove = Vec::new();
    next.groups.retain(|group| {
        if owns(group) {
            if group.description != RECIPE {
                remove.extend_from_slice(&group.members);
            }
            false
        } else {
            true
        }
    });
    for handle in remove {
        next.remove_entity(handle);
    }
    add_group(&mut next, design.name.clone(), RECIPE.into(), vec![marker], false);

    let mut names = Vec::new();
    for (i, layer) in fitted.layers.iter().enumerate() {
        let name = format!("{} - {}", design.name, design.pairs[i].branch);
        let seam_name = format!("{name} - Seams");
        for candidate in [&name, &seam_name] {
            if next.groups.iter().any(|group| group.name.eq_ignore_ascii_case(candidate)) {
                return Err(reject(BUILD, format!("A different group already uses the name {candidate}.")));
            }
        }
        let output_layer = format!("JUNCTION - {name}");
        if next.layer(&output_layer).is_none() {
            next.layers.push(Layer::new(&output_layer));
        }
        let common = Common { layer: output_layer, visible: !design.show_result || i == 0, ..Default::default() };
        let faces = layer
            .triangles
            .iter()
            .map(|&[a, b, c]| next.add(&Space::Model, common.clone(), EntityKind::Face3d(Face3d { corners: [a, b, c, c], hidden_edges: 0 })))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let seams = terrain::contour_paths(layer.seams.clone())
            .into_iter()
            .map(|points| {
                let closed = points.first() == points.last();
                let mut points = points;
                if closed {
                    points.pop();
                }
                next.add(&Space::Model, common.clone(), EntityKind::Polyline3d(Polyline3d { points, closed }))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let suffix = format!("{id} {i}");
        add_group(&mut next, name.clone(), format!("{JUNCTION_SURFACE_PREFIX}{suffix}"), faces, true);
        add_group(&mut next, seam_name, format!("{JUNCTION_LINES_PREFIX}{suffix}"), seams, false);
        names.push(name);
    }
    let guide_count = guides::rebuild(&mut next, &design, marker, &fitted.layers[0].triangles)?;
    if design.show_result {
        let original: Vec<_> =
            next.groups.iter().enumerate().filter_map(|(i, g)| sources.contains(&g.name.to_ascii_lowercase()).then_some(i)).collect();
        for index in original {
            super::visibility::set(&mut next, index, false);
        }
    }
    session.state_mut()?.doc = Arc::new(next);
    let mut result = report(&fitted, false);
    result["surfaces"] = json!(names);
    result["guides"] = json!(guide_count);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rectangular_mesh(session: &mut Session, name: &str, [x0, x1]: [f64; 2], [y0, y1]: [f64; 2], z: f64) {
        let mut points = Vec::new();
        for x in [x0, (x0 + x1) / 2.0, x1] {
            for y in [y0, (y0 + y1) / 2.0, y1] {
                points.push([x, y, z]);
            }
        }
        session.execute("tin", &json!({"name": name, "standalone":true, "points": points})).unwrap();
    }

    #[test]
    fn lays_a_guide_on_top_and_keeps_road_layer_references_on_rebuild() {
        let mut session = Session::default();
        rectangular_mesh(&mut session, "Main", [-4.0, 0.0], [-2.0, 2.0], 10.0);
        rectangular_mesh(&mut session, "Branch", [-1.0, 6.0], [-2.0, 2.0], 10.25);
        let ring = session.execute("pline", &json!({"vertices":[[-2,-3],[4,-3],[4,3],[-2,3]],"closed":true})).unwrap();
        let input = session.execute("line", &json!({"points":[[-3,0,0],[5,0,0]]})).unwrap();
        let params = json!({"name":"Tie", "boundaries":[ring["handle"]], "guideLines":[input["handles"][0]],
            "pairs":[{"main":"Main","branch":"Branch"}]});
        assert_eq!(session.execute(BUILD, &params).unwrap()["guides"], 1);
        let list = session.execute("tin.junction.guides", &json!({"group":"Tie - Guides"})).unwrap();
        let guide = &list["groups"][0]["guides"][0]["handle"];
        let axis = session.execute("3dpoly", &json!({"points":[[-3,0,25],[5,0,25]]})).unwrap();
        let road = json!({
            "name":"Follow","axis":axis["handle"],"range":[0,8],"interval":1,"centerlineNumber":1,
            "left":{"width":0},"right":{"width":0},"crossfall":[],
            "top":{"inherit":false,"rules":[{"number":2,"from":1,"offset":-2},{"number":3,"from":1,"offset":2}]},
            "references":[{"number":4,"handle":guide,"mode":"elevation"}],
            "layers":[{"name":"Base","thickness":0,"template":{"inherit":false,"rules":[
                {"number":7,"from":4,"fromReference":"line","height":-0.15},
                {"number":8,"from":7,"offset":1}
            ]}}]
        });
        let elevation = |session: &mut Session, station| {
            let section = session.execute("tin.road.section", &json!({"design":road,"station":station})).unwrap();
            section["layers"][1]["nodes"].as_array().unwrap().iter().find(|node| node["number"] == 7).unwrap()["elevation"].as_f64().unwrap()
        };
        assert!((elevation(&mut session, 1) - 9.85).abs() < 1e-8);
        assert!((elevation(&mut session, 8) - 10.10).abs() < 1e-8);
        session.execute("tin.road.build", &road).unwrap();
        let mut doc = session.doc().unwrap().clone();
        let main = doc.groups.iter().find(|group| group.name == "Main").unwrap().members.clone();
        for handle in main {
            doc.modify_entity(handle, |entity| {
                if let EntityKind::Face3d(face) = &mut entity.kind {
                    for point in &mut face.corners {
                        point.z += 0.05;
                    }
                }
            })
            .unwrap();
        }
        session.state_mut().unwrap().doc = Arc::new(doc);
        session.execute(BUILD, &params).unwrap();
        assert_eq!(session.execute("tin.junction.guides", &json!({"group":"Tie - Guides"})).unwrap(), list);
        assert!((elevation(&mut session, 1) - 9.9).abs() < 1e-8);
        let mut remove = params;
        remove["guideLines"] = json!([]);
        assert!(session.execute(BUILD, &remove).unwrap_err().to_string().contains("would change a road reference"));
        assert!((elevation(&mut session, 1) - 9.9).abs() < 1e-8);
    }

    #[test]
    fn fills_a_narrow_gap_inside_the_boundary_for_each_layer() {
        let mut session = Session::default();
        for (main, branch, z) in [("Main", "Branch", 10.0), ("Main lower", "Branch lower", 9.5)] {
            rectangular_mesh(&mut session, main, [-5.0, 0.0], [-4.0, 4.0], z);
            rectangular_mesh(&mut session, branch, [1.0, 6.0], [-4.0, 4.0], z + 0.2);
        }
        let outline = session.execute("pline", &json!({"vertices":[[-2,-2],[2,-2],[2,2],[-2,2]],"closed":true})).unwrap();
        let mut params = json!({"name":"Junction", "boundaries":[outline["handle"]], "pairs":[
            {"main":"Main","branch":"Branch"},
            {"main":"Main lower","branch":"Branch lower","minimumThickness":0.4}
        ]});
        for limit in [0.0, 0.9] {
            params["maximumGap"] = json!(limit);
            assert_eq!(session.execute(PREVIEW, &params).unwrap()["ready"], false);
            assert!(session.execute(BUILD, &params).is_err());
        }
        params["maximumGap"] = json!(1.0);
        let preview = session.execute(PREVIEW, &params).unwrap();
        assert_eq!(preview["ready"], true);
        assert!(preview["layers"][1]["minimumThickness"].as_f64().unwrap() >= 0.4);
        for layer in preview["layers"].as_array().unwrap() {
            let gap: Vec<Triangle> = serde_json::from_value(layer["gapPreview"].clone()).unwrap();
            let area = gap.iter().map(|&triangle| terrain::signed_area2(triangle).abs() * 0.5).sum::<f64>();
            assert!((area - 4.0).abs() < 1e-8);
            assert!(gap.iter().flatten().all(|p| p.y.abs() <= 2.0));
        }
        let built = session.execute(BUILD, &params).unwrap();
        assert_eq!(built["ready"], true);
        let doc = session.doc().unwrap();
        let top = surface(doc, "Junction - Branch", BUILD).unwrap();
        let mut at_xy = std::collections::HashMap::new();
        for p in top.iter().flatten() {
            if let Some(z) = at_xy.insert([p.x.to_bits(), p.y.to_bits()], p.z) {
                assert!((z - p.z).abs() < 1e-8, "the gap and its edge must have the same height");
            }
        }
        let fitted_edge = top.iter().flatten().find(|p| p.x == 1.0 && p.y == 0.0).unwrap();
        assert!((fitted_edge.z - 10.0).abs() < (10.2 - 10.0));
        assert!(top.iter().flatten().any(|p| p.x == 1.0 && p.y == 4.0 && (p.z - 10.2).abs() < 1e-8));
        assert_eq!(session.execute("tin.junction.get", &json!({"name":"Junction"})).unwrap()["maximumGap"], params["maximumGap"]);
    }

    #[test]
    fn preview_marks_boundaries_without_contact_and_seams_left_outside() {
        let mut session = Session::default();
        rectangular_mesh(&mut session, "Main", [-5.0, 0.0], [-2.0, 2.0], 10.0);
        rectangular_mesh(&mut session, "Branch", [-1.0, 6.0], [-1.0, 1.0], 10.25);
        let valid = session.execute("pline", &json!({"vertices":[[-2,-3],[2,-3],[2,3],[-2,3]],"closed":true})).unwrap();
        let empty = session.execute("pline", &json!({"vertices":[[3,-2],[5,-2],[5,2],[3,2]],"closed":true})).unwrap();
        let mut params = json!({"name":"Junction", "boundaries":[valid["handle"],empty["handle"]],
            "pairs":[{"main":"Main","branch":"Branch"}]});
        let report = session.execute(PREVIEW, &params).unwrap();
        assert_eq!(report["ready"], false);
        let issue = &report["boundaryIssue"];
        assert_eq!(issue["emptyHandles"], json!([empty["handle"]]));
        assert!(!issue["insideSeams"].as_array().unwrap().is_empty());
        assert!(issue["outsideSeams"].as_array().unwrap().is_empty());
        assert!(session.execute(BUILD, &params).is_err());

        params["boundaries"] = json!([empty["handle"]]);
        let report = session.execute(PREVIEW, &params).unwrap();
        assert!(!report["boundaryIssue"]["outsideSeams"].as_array().unwrap().is_empty());
        assert!(session.execute(BUILD, &params).is_err());

        params["boundaries"] = json!([valid["handle"]]);
        assert_eq!(session.execute(PREVIEW, &params).unwrap()["ready"], true);
        assert!(session.execute(BUILD, &params).is_ok());
    }

    #[test]
    fn joins_layer_meshes_and_borrows_raw_top_shape_without_separating_layers() {
        let mut session = Session::default();
        for (name, z) in [("Main top", 10.0), ("Main lower", 9.5)] {
            rectangular_mesh(&mut session, name, [-5.0, 0.0], [-3.0, 3.0], z);
        }
        for (name, z) in [("Branch top", 10.25), ("Branch lower", 9.75)] {
            rectangular_mesh(&mut session, name, [-1.0, 8.0], [-1.0, 1.0], z);
        }
        rectangular_mesh(&mut session, "Junction raw", [0.3, 3.8], [-0.9, 0.9], 10.8);
        let boundary = session.execute("pline", &json!({"vertices":[[-2,-2],[4,-2],[4,2],[-2,2]],"closed":true})).unwrap();
        let mut params = json!({"name":"Junction", "boundaries":[boundary["handle"]], "pairs":[
            {"main":"Main top","branch":"Branch top"},
            {"main":"Main lower","branch":"Branch lower","minimumThickness":0.4}
        ]});
        let no_raw = session.execute(PREVIEW, &params).unwrap();
        params["rawTop"] = json!("Junction raw");
        let preview = session.execute(PREVIEW, &params).unwrap();
        assert_eq!(preview["usedRawTop"], true);
        let maximum = |value: &Value| {
            value["layers"][0]["preview"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|triangle| triangle.as_array().unwrap())
                .map(|point| point["z"].as_f64().unwrap())
                .fold(f64::NEG_INFINITY, f64::max)
        };
        assert!(maximum(&preview) > maximum(&no_raw) + 0.1);
        assert_eq!(preview["layers"][1]["conflictCount"], 0);
        assert!((preview["layers"][1]["minimumThickness"].as_f64().unwrap() - 0.5).abs() < 1e-8);

        let report = session.execute(BUILD, &params).unwrap();
        assert_eq!(report["surfaces"], json!(["Junction - Branch top", "Junction - Branch lower"]));
        let saved = session.execute("tin.junction.get", &json!({"name":"Junction"})).unwrap();
        assert_eq!(saved["rawTop"], params["rawTop"]);
        let doc = session.doc().unwrap();
        let top = surface(doc, "Junction - Branch top", BUILD).unwrap();
        let mut at_xy = std::collections::HashMap::new();
        for point in top.iter().flatten() {
            if let Some(z) = at_xy.insert([point.x.to_bits(), point.y.to_bits()], point.z) {
                assert_eq!(z, point.z, "junction seam must have one height");
            }
        }
        assert!(top.iter().flatten().any(|p| p.x.abs() < 1e-8 && p.y.abs() <= 1.0 && p.z == 10.0));
        assert!(top.iter().flatten().any(|p| p.x == 8.0 && p.z == 10.25));
        let area = top.iter().map(|&face| terrain::signed_area2(face).abs() * 0.5).sum::<f64>();
        assert!((area - (5.0 * 6.0 + 8.0 * 2.0)).abs() < 1e-8);
        assert!(!super::super::visibility::is_visible(doc, doc.groups.iter().find(|group| group.name == "Branch top").unwrap()));

        params["pairs"][1]["minimumThickness"] = json!(0.6);
        let preview = session.execute(PREVIEW, &params).unwrap();
        assert!(preview["layers"][1]["conflictCount"].as_u64().unwrap() > 0);
        assert!(session.execute(BUILD, &params).is_err());
        assert_eq!(surface(session.doc().unwrap(), "Junction - Branch top", BUILD).unwrap(), top);
        session.execute(BUILD, &saved).unwrap();
        assert_eq!(session.execute("tin.junction.list", &json!({})).unwrap()["junctions"], json!(["Junction"]));
    }
}
