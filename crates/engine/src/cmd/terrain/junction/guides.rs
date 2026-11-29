//! Generate and keep stable the references to a junction's fitted top.
use std::collections::{BTreeMap, HashSet};

use cadcraft_doc::{
    Common, Drawing, EntityKind, Group, Handle, Layer, Polyline3d, Space, road,
    terrain::{JUNCTION_GUIDE_APP, JUNCTION_GUIDES_PREFIX, junction_guide_label, source_vertices},
};
use cadcraft_geom::terrain::{SurfaceDrape, Triangle};
use serde_json::{Value, json};

use super::{BUILD, Design, Result, Session, reject};

pub(super) fn list(session: &mut Session, params: &Value) -> Result<Value> {
    let doc = session.doc()?;
    let name = params["group"].as_str();
    let groups: Vec<_> = doc
        .groups
        .iter()
        .filter(|g| g.description.starts_with(JUNCTION_GUIDES_PREFIX) && !g.members.is_empty())
        .filter(|g| name.is_none_or(|name| g.name.eq_ignore_ascii_case(name)))
        .map(|g| {
            json!({"name":g.name, "guides": g.members.iter().filter_map(|&h| {
            let label = junction_guide_label(doc.model.get(h)?)?;
            Some(json!({"handle":h.hex(), "label":label}))
        }).collect::<Vec<_>>() })
        })
        .collect();
    Ok(json!({"groups":groups}))
}

pub(super) fn selected(session: &mut Session, _: &Value) -> Result<Value> {
    let doc = session.doc()?;
    let handles: Vec<_> = session
        .selection()
        .iter()
        .filter_map(|&h| {
            let line = doc.model.get(h)?;
            (road::is_reference_entity(line) && junction_guide_label(line).is_none()).then(|| h.hex())
        })
        .collect();
    if handles.is_empty() || handles.len() > road::MAX_REFERENCES {
        return Err(reject("tin.junction.selectguides", "Select up to 64 source guide lines or polylines."));
    }
    Ok(json!({"handles":handles}))
}

struct Guide {
    key: String,
    label: String,
    line: Polyline3d,
}

fn sources(doc: &Drawing, design: &Design, triangles: &[Triangle]) -> Result<Vec<Guide>> {
    let Some(top) = design.pairs.first() else { return Ok(Vec::new()) };
    let mut candidates = BTreeMap::new();
    for name in [&top.main, &top.branch] {
        let Some(id) = doc.groups.iter().find(|g| g.name.eq_ignore_ascii_case(name)).and_then(|g| g.description.strip_prefix(road::SURFACE_PREFIX))
        else {
            continue;
        };
        let strings = format!("{name} - Lines");
        let tag = format!("{}{id}", road::STRING_PREFIX);
        if let Some(group) = doc.groups.iter().find(|g| g.name.eq_ignore_ascii_case(&strings) && g.description == tag) {
            for &handle in &group.members {
                candidates.insert(handle, (name.as_str(), false));
            }
        }
    }
    for text in &design.guide_lines {
        let handle = Handle::parse_hex(text).ok_or_else(|| reject(BUILD, "A selected guide handle is invalid."))?;
        if let Some(candidate) = candidates.get_mut(&handle) {
            candidate.1 = true;
        } else {
            candidates.insert(handle, ("", true));
        }
    }
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let drape = SurfaceDrape::new(triangles).ok_or_else(|| reject(BUILD, "Build a top surface before fitting guide lines."))?;
    let mut remaining_input = road::MAX_REFERENCE_VERTICES;
    let mut remaining_output = road::MAX_REFERENCE_VERTICES;
    let mut guides = Vec::new();
    for (handle, (name, manual)) in candidates {
        let entity = doc
            .model
            .get(handle)
            .filter(|entity| road::is_reference_entity(entity) && junction_guide_label(entity).is_none())
            .ok_or_else(|| reject(BUILD, format!("Missing or invalid guide line {}.", handle.hex())))?;
        let path = source_vertices(entity, remaining_input).map_err(|error| reject(BUILD, error))?;
        remaining_input = remaining_input.saturating_sub(path.len());
        let pieces = drape.path(&path, remaining_output).map_err(|error| reject(BUILD, error))?;
        if pieces.is_empty() && manual {
            return Err(reject(BUILD, format!("Guide {} has no length on the fitted top surface.", handle.hex())));
        }
        let base = road::line_number(&entity.common).filter(|_| !name.is_empty()).map_or_else(|| handle.hex(), |number| format!("{name} · {number}"));
        let split = pieces.len() > 1;
        for (part, mut points) in pieces.into_iter().enumerate() {
            remaining_output -= points.len();
            let closed = points.len() > 2 && points.first() == points.last();
            if closed {
                points.pop();
            }
            let label = if split { format!("{base} ({})", part + 1) } else { base.clone() };
            guides.push(Guide { key: format!("{}-{part}", handle.hex()), label, line: Polyline3d { points, closed } });
        }
    }
    Ok(guides)
}

fn saved_references(doc: &Drawing) -> HashSet<Handle> {
    doc.groups
        .iter()
        .filter(|g| g.description == road::DESIGN_GROUP)
        .filter_map(|g| doc.model.get(*g.members.first()?))
        .filter_map(|entity| road::metadata(&entity.common, road::DESIGN_APP))
        .filter_map(|text| serde_json::from_str::<road::Design>(&text).ok())
        .flat_map(|design| design.references.into_iter().filter_map(|r| Handle::parse_hex(&r.handle)))
        .collect()
}

pub(super) fn rebuild(doc: &mut Drawing, design: &Design, marker: Handle, triangles: &[Triangle]) -> Result<usize> {
    let guides = sources(doc, design, triangles)?;
    let name = format!("{} - Guides", design.name);
    let tag = format!("{JUNCTION_GUIDES_PREFIX}{}", marker.hex());
    let old = doc.groups.iter().find(|group| group.description == tag);
    if old.is_none() && guides.is_empty() {
        return Ok(0);
    }
    if doc.groups.iter().any(|group| group.name.eq_ignore_ascii_case(&name) && group.description != tag) {
        return Err(reject(BUILD, format!("A different group already uses the name {name}.")));
    }
    let former: BTreeMap<_, _> = old
        .into_iter()
        .flat_map(|group| &group.members)
        .filter_map(|&handle| {
            let metadata = road::metadata(&doc.model.get(handle)?.common, JUNCTION_GUIDE_APP)?;
            Some((metadata.split_once(' ')?.0.to_owned(), handle))
        })
        .collect();

    let new_keys: HashSet<_> = guides.iter().map(|guide| guide.key.as_str()).collect();
    let old_keys: HashSet<_> = former.keys().map(String::as_str).collect();
    let changed_paths: HashSet<_> =
        old_keys.symmetric_difference(&new_keys).filter_map(|key| key.split_once('-').map(|(source, _)| source)).collect();
    if !changed_paths.is_empty() {
        let protected = saved_references(doc);
        if former
            .iter()
            .any(|(key, handle)| key.split_once('-').is_some_and(|(source, _)| changed_paths.contains(source)) && protected.contains(handle))
        {
            return Err(reject(
                BUILD,
                "The fitted guide coverage would change a road reference. Remove that reference before changing the guide's coverage.",
            ));
        }
    }

    road::register(doc, JUNCTION_GUIDE_APP);
    let layer = format!("JUNCTION - {name}");
    if doc.layer(&layer).is_none() {
        doc.layers.push(Layer::new(&layer));
    }
    let mut handles = former;
    let mut members = Vec::new();
    for guide in guides {
        let mut common = Common { layer: layer.clone(), ..Default::default() };
        let metadata = format!("{} {}", guide.key, guide.label);
        road::store_metadata(&mut common, JUNCTION_GUIDE_APP, &metadata);
        let kind = EntityKind::Polyline3d(guide.line);
        let handle = if let Some(handle) = handles.remove(&guide.key) {
            doc.modify_entity(handle, |entity| {
                entity.kind = kind;
                road::store_metadata(&mut entity.common, JUNCTION_GUIDE_APP, &metadata);
            })?;
            handle
        } else {
            doc.add(&Space::Model, common, kind)?
        };
        members.push(handle);
    }
    for handle in handles.into_values() {
        doc.remove_entity(handle);
    }
    doc.groups.retain(|group| group.description != tag);
    let count = members.len();
    if count > 0 {
        doc.groups.push(Group { name, description: tag, selectable: false, members });
    }
    Ok(count)
}
