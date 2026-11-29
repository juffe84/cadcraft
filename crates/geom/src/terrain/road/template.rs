//! Resolve numbered points in a road cross section and join corresponding points along the road.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{
    Crossfall, ReferenceInput, ReferencePoint, RoadSections, SectionReference, Triangle, Width, WidthQuery, check_overlap, indexed,
    reference::ReferenceQuery, section, signed_area2, slope, vertex_normal,
};
use crate::{Vec2, Vec3, line_line_infinite};

pub struct Rule<'a> {
    pub number: u32,
    pub from: u32,
    pub from_layer: Option<usize>,
    pub from_reference: Option<ReferencePoint>,
    pub stations: Option<[f64; 2]>,
    pub offset: f64,
    pub source_normal: bool,
    pub height: f64,
    pub crossfall: [f64; 2],
    pub crossfall_stations: Option<[f64; 2]>,
    pub crossfall_only: bool,
    pub edges: Option<&'a [[Vec2; 2]]>,
    pub edge_reference: Option<u32>,
    pub max_width: Option<f64>,
    pub end_width: Option<f64>,
    pub extension: Option<Extension>,
    pub connection: Option<Connection>,
    pub construction: Option<Construction>,
    pub helper: bool,
}

#[derive(Clone, Copy)]
pub struct Connection {
    pub number: u32,
    pub from: u32,
    pub from_layer: Option<usize>,
    pub from_reference: Option<ReferencePoint>,
}

#[derive(Clone, Copy)]
pub enum Construction {
    SlopeToHeight { grade: f64, height: f64, side: ExtensionSide },
    IntersectSlopes { other: Connection, grades: [f64; 2] },
    CatchSlope { layer: usize, side: ExtensionSide, cut: Option<f64>, fill: Option<f64>, ditch: Option<(u32, f64)> },
}

pub struct Extension {
    pub direction: ExtensionDirection,
    pub target: ExtensionTarget,
}

pub enum ExtensionTarget {
    Segments(Vec<ExtensionSegment>),
    Layer { index: usize, side: ExtensionSide },
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ExtensionSegment {
    pub points: [u32; 2],
    pub layer: Option<usize>,
}

impl Extension {
    fn has_alternatives(&self) -> bool {
        matches!(&self.target, ExtensionTarget::Segments(segments) if segments.len() > 1)
    }

    fn between_targets(&self, row: &Row, earlier: &[Row]) -> bool {
        let ExtensionTarget::Segments(segments) = &self.target else { return false };
        segments.len() > 1
            && segments.iter().all(|segment| {
                let layer = segment.layer.map_or(row, |index| &earlier[index]);
                segment.points.iter().any(|point| !layer.nodes.contains_key(point) && layer.clipped.contains(point) && !layer.failed.contains(point))
            })
    }
}

fn describe_segments(segments: &[ExtensionSegment]) -> String {
    let mut targets = segments.iter().map(|segment| {
        let [a, b] = segment.points;
        format!("segment {a}–{b}")
    });
    let mut description = targets.next().unwrap_or_default();
    for target in targets {
        description.push_str(" or ");
        description.push_str(&target);
    }
    description
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionSide {
    Left,
    Right,
}

#[derive(Clone, Copy)]
pub enum ExtensionDirection {
    Through(u32),
    Grade(f64),
}

impl ExtensionDirection {
    fn through(self) -> Option<u32> {
        match self {
            Self::Through(number) => Some(number),
            Self::Grade(_) => None,
        }
    }
}

impl Rule<'_> {
    fn second_source(&self) -> Option<Connection> {
        self.connection.or(match self.construction {
            Some(Construction::IntersectSlopes { other, .. }) => Some(other),
            _ => None,
        })
    }

    fn extra_output(&self) -> Option<u32> {
        self.connection.map(|end| end.number).or(match self.construction {
            Some(Construction::CatchSlope { ditch: Some((number, _)), .. }) => Some(number),
            _ => None,
        })
    }

    fn valid_construction(&self, earlier: usize, outputs: &mut BTreeSet<u32>, centerline: u32, inherit: bool) -> bool {
        let Some(construction) = self.construction else { return true };
        if self.connection.is_some()
            || self.extension.is_some()
            || self.edge_reference.is_some()
            || self.edges.is_some()
            || self.offset != 0.0
            || self.height != 0.0
            || self.crossfall != [0.0; 2]
            || self.crossfall_only
            || self.crossfall_stations.is_some()
            || self.end_width.is_some()
            || self.max_width.is_some()
        {
            return false;
        }
        let grade_ok = |value: f64| value.is_finite() && value.abs() <= 1e6;
        match construction {
            Construction::SlopeToHeight { grade, height, .. } => grade_ok(grade) && grade.abs() > 1e-8 && height.is_finite() && height / grade > 0.0,
            Construction::IntersectSlopes { other, grades } => {
                grades.into_iter().all(grade_ok)
                    && other.from_layer.is_none_or(|layer| layer < earlier)
                    && !(other.from_layer.is_some() && other.from_reference.is_some())
                    && (other.from_layer.is_some() || other.from_reference.is_some() || other.from != self.number)
            }
            Construction::CatchSlope { layer, cut, fill, ditch, .. } => {
                layer < earlier
                    && (cut.is_some() || fill.is_some())
                    && cut.into_iter().chain(fill).all(|value| grade_ok(value) && value > 0.0)
                    && ditch.is_none_or(|(number, width)| {
                        cut.is_some()
                            && !self.helper
                            && number > 0
                            && (earlier > 0 || number > centerline + u32::from(inherit) * 2)
                            && (0.0..=1e12).contains(&width)
                            && width > 0.0
                            && outputs.insert(number)
                    })
            }
        }
    }

    fn elevation_references(&self) -> impl Iterator<Item = (u32, ReferencePoint)> {
        let first = self.from_reference.map(|part| (self.from, part));
        let second = self.second_source().and_then(|end| end.from_reference.map(|part| (end.from, part)));
        [first, second].into_iter().flatten()
    }

    fn fixed_offset_at(&self, station: f64, limits: [f64; 2]) -> f64 {
        let Some(width) = self.end_width else { return self.offset };
        let [start, end] = self.stations.unwrap_or(limits);
        let t = ((station - start) / (end - start)).clamp(0.0, 1.0);
        let end_offset = width.copysign(self.offset);
        self.offset + (end_offset - self.offset) * t
    }

    fn crossfall_at(&self, station: f64, limits: [f64; 2]) -> f64 {
        let [a, b] = self.crossfall_stations.or(self.stations).unwrap_or(limits);
        let t = ((station - a) / (b - a)).clamp(0.0, 1.0);
        self.crossfall[0] + (self.crossfall[1] - self.crossfall[0]) * t
    }

    fn valid_extension(&self, earlier: usize) -> bool {
        self.extension.as_ref().is_none_or(|extension| {
            let direction_valid = match extension.direction {
                ExtensionDirection::Through(through) => {
                    self.from_reference.is_none() && through != self.from && (self.from_layer.is_some() || through != self.number)
                }
                ExtensionDirection::Grade(grade) => grade.is_finite(),
            };
            let target_valid = match &extension.target {
                ExtensionTarget::Segments(segments) => {
                    let mut unique = BTreeSet::new();
                    !segments.is_empty()
                        && segments.iter().all(|&ExtensionSegment { mut points, layer }| {
                            points.sort_unstable();
                            points[0] != points[1]
                                && layer.is_none_or(|index| index < earlier)
                                && (layer.is_some() || !points.contains(&self.number))
                                && unique.insert(ExtensionSegment { points, layer })
                        })
                }
                ExtensionTarget::Layer { index, .. } => *index < earlier && matches!(extension.direction, ExtensionDirection::Grade(_)),
            };
            direction_valid
                && target_valid
                && self.edges.is_none()
                && self.edge_reference.is_none()
                && self.offset == 0.0
                && self.height == 0.0
                && self.crossfall == [0.0; 2]
        })
    }

    fn references_ready(&self, row: &Row, earlier: &[Row]) -> bool {
        let source = self.from_layer.map_or(row, |i| &earlier[i]);
        (self.from_reference.is_some() || source.nodes.contains_key(&self.from))
            && self
                .connection
                .is_none_or(|end| end.from_reference.is_some() || end.from_layer.map_or(row, |i| &earlier[i]).nodes.contains_key(&end.from))
            && self.extension.as_ref().is_none_or(|extension| {
                extension.direction.through().is_none_or(|number| source.nodes.contains_key(&number))
                    && match &extension.target {
                        ExtensionTarget::Segments(segments) => segments.iter().all(|segment| {
                            let target = segment.layer.map_or(row, |i| &earlier[i]);
                            segment.points.iter().all(|number| target.nodes.contains_key(number))
                                || segment.points.iter().any(|number| target.clipped.contains(number))
                        }),
                        ExtensionTarget::Layer { .. } => true,
                    }
            })
    }

    fn references_clipped(&self, row: &Row, earlier: &[Row], references: &BTreeMap<u32, SectionReference>) -> bool {
        let source = self.from_layer.map_or(row, |i| &earlier[i]);
        let clipped_source = if self.from_reference.is_some() { !references.contains_key(&self.from) } else { source.clipped.contains(&self.from) };
        clipped_source
            || self.second_source().is_some_and(|end| {
                if end.from_reference.is_some() {
                    !references.contains_key(&end.from)
                } else {
                    end.from_layer.map_or(row, |i| &earlier[i]).clipped.contains(&end.from)
                }
            })
            || self.extension.as_ref().is_some_and(|extension| {
                extension.direction.through().is_some_and(|number| source.clipped.contains(&number))
                    || match &extension.target {
                        ExtensionTarget::Segments(segments) => {
                            matches!(segments.as_slice(), [segment]
                            if segment.points.iter().any(|number| segment.layer.map_or(row, |i| &earlier[i]).clipped.contains(number)))
                        }
                        ExtensionTarget::Layer { .. } => false,
                    }
            })
    }

    fn references_failed(&self, row: &Row, earlier: &[Row]) -> bool {
        let source = self.from_layer.map_or(row, |i| &earlier[i]);
        (self.from_reference.is_none() && source.failed.contains(&self.from))
            || self
                .connection
                .is_some_and(|end| end.from_reference.is_none() && end.from_layer.map_or(row, |i| &earlier[i]).failed.contains(&end.from))
            || self.extension.as_ref().is_some_and(|extension| {
                extension.direction.through().is_some_and(|number| source.failed.contains(&number))
                    || matches!(&extension.target, ExtensionTarget::Segments(segments)
                        if matches!(segments.as_slice(), [segment]
                            if segment.points.iter().any(|number| segment.layer.map_or(row, |i| &earlier[i]).failed.contains(number))))
            })
    }

    fn extended_point(&self, extension: &Extension, start: Vec2, row: &Row, earlier: &[Row]) -> Option<Vec2> {
        let source = self.from_layer.map_or(row, |i| &earlier[i]);
        match &extension.target {
            ExtensionTarget::Segments(segments) => segments.iter().find_map(|segment| {
                let target = &segment.layer.map_or(row, |i| &earlier[i]).nodes;
                let [a, b] = segment.points;
                let target = [target.get(&a)?.point(), target.get(&b)?.point()];
                match extension.direction {
                    ExtensionDirection::Through(through) => section_extension_hit([start, source.nodes[&through].point()], target),
                    ExtensionDirection::Grade(grade) => section_grade_hit(start, grade, target),
                }
            }),
            ExtensionTarget::Layer { index, side } => {
                let ExtensionDirection::Grade(grade) = extension.direction else { return None };
                let row = &earlier[*index];
                if !row.missed_extensions.is_empty() {
                    return None;
                }
                section_layer_grade_hit(start, grade, *side, row.surface_segments())
            }
        }
    }
}

/// Continue past the second source point until the ray reaches the finite target segment.
/// Both pairs use section offset and elevation as their coordinates.
pub fn section_extension_hit([start, end]: [Vec2; 2], [first, last]: [Vec2; 2]) -> Option<Vec2> {
    target_hit(start, end - start, [first, last], 1.0)
}

/// Reach the target at a signed rise per horizontal run, choosing the nearest valid side.
pub fn section_grade_hit(start: Vec2, grade: f64, target: [Vec2; 2]) -> Option<Vec2> {
    [-1.0, 1.0]
        .into_iter()
        .filter_map(|side| target_hit(start, Vec2::new(side, grade * 0.01), target, 0.0))
        .min_by(|left, right| left.dist(start).total_cmp(&right.dist(start)))
}

pub fn section_layer_grade_hit(start: Vec2, grade: f64, side: ExtensionSide, segments: impl IntoIterator<Item = [Vec2; 2]>) -> Option<Vec2> {
    let sign = match side {
        ExtensionSide::Left => -1.0,
        ExtensionSide::Right => 1.0,
    };
    segments
        .into_iter()
        .filter_map(|segment| target_hit(start, Vec2::new(sign, grade * 0.01), segment, 0.0))
        .min_by(|left, right| left.dist(start).total_cmp(&right.dist(start)))
}

fn target_hit(start: Vec2, direction: Vec2, [first, last]: [Vec2; 2], minimum: f64) -> Option<Vec2> {
    let (_, ray, segment) = line_line_infinite(Vec2::ZERO, direction, first - start, last - start)?;
    const TOLERANCE: f64 = 1e-9;
    if !(ray.is_finite() && ray >= minimum - TOLERANCE && (-TOLERANCE..=1.0 + TOLERANCE).contains(&segment)) {
        return None;
    }
    // Snap a hit within the tolerance of a target endpoint to the endpoint itself.
    Some(first + (last - first) * segment.clamp(0.0, 1.0))
}

pub struct Template<'a> {
    pub name: &'a str,
    pub thickness: f64,
    pub inherit: bool,
    pub rules: Vec<Rule<'a>>,
}

struct PreparedRule<'a> {
    rule: Rule<'a>,
    edge: Option<WidthQuery>,
}

impl PreparedRule<'_> {
    fn offset(&self, xy: Vec2, normal: Vec2, layer: &str, station: f64) -> Result<Option<f64>, String> {
        let Some(edge) = &self.edge else { return Ok(Some(self.rule.offset)) };
        let on_side = |sign| edge.at(xy, -normal * sign).map(|width| sign * width);
        let width = if self.rule.offset == 0.0 {
            match (on_side(-1.0), on_side(1.0)) {
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "Selected edges for line {} on {layer} intersect both sides at station {station:.3}. Set a negative side for left or a positive side for right.",
                        self.rule.number
                    ));
                }
                (left, right) => left.or(right),
            }
        } else {
            on_side(self.rule.offset.signum())
        };
        Ok(width)
    }
}

struct PreparedLayer<'a> {
    connections_only: bool,
    name: &'a str,
    thickness: f64,
    inherit: bool,
    rules: Vec<PreparedRule<'a>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct SectionNode {
    pub number: u32,
    pub offset: f64,
    pub elevation: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub helper: bool,
}

pub(super) fn is_false(value: &bool) -> bool {
    !*value
}

impl SectionNode {
    pub fn point(self) -> Vec2 {
        Vec2::new(self.offset, self.elevation)
    }

    fn world(self, [center, normal]: [Vec3; 2]) -> Vec3 {
        (center.xy() - normal.xy() * self.offset).to3(self.elevation)
    }
}
#[derive(Deserialize, Serialize)]
pub struct SectionLayer {
    pub name: String,
    pub nodes: Vec<SectionNode>,
    /// Zero-based instruction rows that control this section.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_rules: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clipped: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missed_extensions: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_extensions: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extension_conflicts: Vec<ExtensionConflict>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<[u32; 2]>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub connections_only: bool,
}

#[derive(Deserialize, Serialize)]
pub struct ExtensionConflict {
    pub line: u32,
    pub source: u32,
    pub source_elevation: f64,
    pub target_elevation: f64,
    pub target: String,
}

#[derive(Deserialize, Serialize)]
pub struct Section {
    pub layers: Vec<SectionLayer>,
    pub origin: Vec3,
    pub right: Vec3,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<SectionReference>,
}

#[derive(Default)]
pub struct Mesh {
    pub triangles: Vec<Triangle>,
    pub lines: BTreeMap<u32, Vec<Vec<Vec3>>>,
    pub incomplete: bool,
    pub omitted: Vec<OmittedLines>,
}

#[derive(Serialize)]
pub struct OmittedLines {
    pub stations: [f64; 2],
    pub lines: Vec<u32>,
}

pub struct Sampler<'a> {
    axis: &'a [(f64, Vec3)],
    normals: Vec<Vec2>,
    limits: [f64; 2],
    interval: f64,
    centerline_number: u32,
    crossfall: &'a [Crossfall],
    widths: Option<[WidthQuery; 2]>,
    layers: Vec<PreparedLayer<'a>>,
    references: Vec<ReferenceQuery<'a>>,
    mesh_rules: BTreeSet<(usize, u32)>,
    source_normals: bool,
}

struct NearbySection {
    frame: [Vec3; 2],
    rows: Vec<Row>,
    references: BTreeMap<u32, SectionReference>,
}

impl NearbySection {
    fn source(&self, rule: &Rule<'_>, layer: usize) -> Option<Vec2> {
        let offset = if let Some(part) = rule.from_reference {
            self.references.get(&rule.from)?.point(part)?.x
        } else {
            self.rows.get(rule.from_layer.unwrap_or(layer))?.nodes.get(&rule.from)?.offset
        };
        Some(self.frame[0].xy() - self.frame[1].xy() * offset)
    }
}

fn section_offset(
    rule: &Rule<'_>,
    layer: usize,
    source_offset: f64,
    [center, normal]: [Vec3; 2],
    nearby: Option<&[Option<NearbySection>; 2]>,
    width: f64,
) -> Option<(f64, f64)> {
    let Some(nearby) = nearby.filter(|_| rule.source_normal && width != 0.0) else { return Some((width, width.abs())) };
    let source = center.xy() - normal.xy() * source_offset;
    let [before, after] = nearby.each_ref().map(|section| section.as_ref().and_then(|section| section.source(rule, layer)));
    let tangent = (after.unwrap_or(source) - before.unwrap_or(source)).normalized();
    // Intersect the source's parallel offset with the alignment's section plane in XY.
    // Nearly parallel section and source lines would put the intersection unreasonably far away.
    let projection = tangent.perp().dot(normal.xy()).abs();
    (projection > 0.05).then(|| (width / projection, width.abs()))
}

#[derive(Default)]
struct Row {
    nodes: BTreeMap<u32, SectionNode>,
    clipped: BTreeSet<u32>,
    missed_extensions: Vec<u32>,
    skipped_extensions: BTreeSet<u32>,
    failed: BTreeSet<u32>,
    extension_conflicts: Vec<ExtensionConflict>,
    active_rules: Vec<usize>,
    connections: Vec<[u32; 2]>,
    connections_only: bool,
}

impl Row {
    fn keep_axis_as_reference(&mut self, number: u32, layer_index: usize) {
        if layer_index != 0 && number != 0 {
            return;
        }
        let inside = self.connections.iter().any(|[a, b]| {
            let [x, y] = [self.nodes[a].offset, self.nodes[b].offset];
            x.min(y) <= 1e-5 && x.max(y) >= -1e-5
        });
        if (self.connections_only || inside)
            && let Some(axis) = self.nodes.get_mut(&number)
        {
            axis.helper = true;
        }
    }

    fn add_construction(
        &mut self,
        rule: &Rule<'_>,
        start: Vec2,
        mode: Construction,
        earlier: &[Self],
        references: &BTreeMap<u32, SectionReference>,
        (layer, station, purpose, has_crossfall_override): (&str, f64, RowPurpose, bool),
    ) -> Result<(), String> {
        if has_crossfall_override {
            return Err(format!("Line {} on {layer} takes its slope from its construction at station {station:.3}.", rule.number));
        }
        let side_sign = |side| if side == ExtensionSide::Left { -1.0 } else { 1.0 };
        let mut ditch_node = None;
        let hit = match mode {
            Construction::SlopeToHeight { grade, height, side } => Some(start + Vec2::new(side_sign(side) * height / (grade * 0.01), height)),
            Construction::IntersectSlopes { other, grades } => {
                let second = if let Some(part) = other.from_reference {
                    references.get(&other.from).and_then(|reference| reference.point(part))
                } else {
                    other.from_layer.map_or(&*self, |layer| &earlier[layer]).nodes.get(&other.from).map(|node| node.point())
                };
                second.and_then(|second| {
                    let side = (second.x - start.x).signum();
                    let a = Vec2::new(side, grades[0] * 0.01);
                    let b = Vec2::new(-side, grades[1] * 0.01);
                    if side == 0.0 {
                        return None;
                    }
                    line_line_infinite(start, start + a, second, second + b).filter(|&(_, u, v)| u >= -1e-8 && v >= -1e-8).map(|(hit, _, _)| hit)
                })
            }
            Construction::CatchSlope { layer, side, cut, fill, ditch } => {
                let target = &earlier[layer];
                let grade = if let Some(z) = target.edge_height(start.x, side) {
                    let grade = if z >= start.y { cut } else { fill.map(|slope| -slope) };
                    if grade.is_none() {
                        self.clipped.insert(rule.number);
                        self.clipped.extend(rule.extra_output());
                        return Ok(());
                    }
                    grade
                } else {
                    None
                };
                grade.and_then(|grade| {
                    let toe = match ditch {
                        Some((number, width)) if grade > 0.0 => {
                            let toe = start + Vec2::new(side_sign(side) * width, 0.0);
                            ditch_node = Some((number, toe));
                            toe
                        }
                        _ => start,
                    };
                    section_layer_grade_hit(toe, grade, side, target.surface_segments())
                })
            }
        };
        let Some(hit) = hit else {
            if purpose == RowPurpose::Build {
                return Err(format!("Line {} on {layer} has no construction intersection at station {station:.3}.", rule.number));
            }
            self.clipped.insert(rule.number);
            self.clipped.extend(rule.extra_output());
            self.failed.insert(rule.number);
            self.missed_extensions.push(rule.number);
            return Ok(());
        };
        if let Some((number, pos)) = ditch_node {
            self.nodes.insert(number, SectionNode { number, offset: pos.x, elevation: pos.y, helper: false });
        } else {
            self.clipped.extend(rule.extra_output());
        }
        self.nodes.insert(rule.number, SectionNode { number: rule.number, offset: hit.x, elevation: hit.y, helper: rule.helper });
        Ok(())
    }

    fn add_connection(
        &mut self,
        (number, source): (u32, Vec2),
        end: Connection,
        earlier: &[Self],
        references: &BTreeMap<u32, SectionReference>,
        (layer, station): (&str, f64),
        has_crossfall_override: bool,
    ) -> Result<(), String> {
        if has_crossfall_override {
            return Err(format!("Connection {number}–{} on {layer} takes its slope from its endpoints.", end.number));
        }
        let point = if let Some(part) = end.from_reference {
            references.get(&end.from).and_then(|reference| reference.point(part))
        } else {
            end.from_layer.map_or(&*self, |i| &earlier[i]).nodes.get(&end.from).map(|node| node.point())
        };
        let Some(point) = point else {
            self.clipped.extend([number, end.number]);
            return Ok(());
        };
        if (source.x - point.x).abs() <= 1e-8 {
            return Err(format!("Connected points {number} and {} need different offsets on {layer} at station {station:.3}.", end.number));
        }
        for (number, pos) in [(number, source), (end.number, point)] {
            self.nodes.insert(number, SectionNode { number, offset: pos.x, elevation: pos.y, helper: false });
        }
        self.connections.push([number, end.number]);
        Ok(())
    }

    fn validate_connections(&self, layer: &str, station: f64) -> Result<(), String> {
        for [a, b] in &self.connections {
            let [first, last] = [self.nodes[a].point(), self.nodes[b].point()];
            let left = first.x.min(last.x);
            let right = first.x.max(last.x);
            if let Some(node) = self.nodes.values().find(|node| {
                !node.helper
                    && node.offset > left + 1e-8
                    && node.offset < right - 1e-8
                    && (node.elevation - first.lerp(last, (node.offset - first.x) / (last.x - first.x)).y).abs() > 1e-6
            }) {
                return Err(format!("Point {} on {layer} conflicts with the straight connection {a}–{b} at station {station:.3}.", node.number));
            }
        }
        Ok(())
    }

    fn validate_positions(&self, center: Vec3, normal: Vec3, layer: &str, station: f64) -> Result<(), String> {
        for node in self.nodes.values() {
            let xy = center.xy() - normal.xy() * node.offset;
            if !xy.is_finite() || !node.elevation.is_finite() || xy.x.abs().max(xy.y.abs()).max(node.elevation.abs()) > 1e12 {
                return Err(format!("Line {} of layer {layer} is outside the drawing range at station {station:.3}.", node.number));
            }
        }
        Ok(())
    }

    fn surface_points(&self) -> Vec<Vec2> {
        let mut points: Vec<_> = self.nodes.values().filter(|node| !node.helper).map(|node| node.point()).collect();
        points.sort_by(|a, b| a.x.total_cmp(&b.x));
        points
    }

    fn strip_pairs<'a>(&self, nodes: &[&'a SectionNode]) -> Vec<[&'a SectionNode; 2]> {
        if !self.connections_only {
            return nodes.windows(2).map(|pair| [pair[0], pair[1]]).collect();
        }
        self.connections
            .iter()
            .filter_map(|[a, b]| {
                let a = nodes.iter().copied().find(|node| node.number == *a)?;
                let b = nodes.iter().copied().find(|node| node.number == *b)?;
                Some(if a.offset <= b.offset { [a, b] } else { [b, a] })
            })
            .collect()
    }

    fn surface_segments(&self) -> Vec<[Vec2; 2]> {
        if self.connections_only {
            return self.connections.iter().map(|[a, b]| [self.nodes[a].point(), self.nodes[b].point()]).collect();
        }
        self.surface_points().windows(2).map(|p| [p[0], p[1]]).collect()
    }

    fn surface_height_at(&self, offset: f64) -> Option<f64> {
        self.surface_segments().into_iter().find_map(|[a, b]| {
            (a.x != b.x && a.x.min(b.x) <= offset && offset <= a.x.max(b.x)).then(|| a.y + (b.y - a.y) * ((offset - a.x) / (b.x - a.x)))
        })
    }

    fn edge_height(&self, offset: f64, side: ExtensionSide) -> Option<f64> {
        self.surface_height_at(offset).or_else(|| {
            let sign = if side == ExtensionSide::Left { -1.0 } else { 1.0 };
            self.surface_segments()
                .into_iter()
                .flatten()
                .filter(|point| (point.x - offset) * sign >= 0.0)
                .min_by(|a, b| (a.x - offset).abs().total_cmp(&(b.x - offset).abs()))
                .map(|point| point.y)
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowPurpose {
    Section,
    PreviewMesh,
    PartialBuild,
    Combination { base: usize, inset: usize },
    Build,
}

fn required_rules(layers: &[PreparedLayer<'_>]) -> BTreeSet<(usize, u32)> {
    let mut by_number = BTreeMap::<_, Vec<_>>::new();
    let mut pending = Vec::new();
    for (index, layer) in layers.iter().enumerate() {
        for prepared in &layer.rules {
            let rule = &prepared.rule;
            if rule.crossfall_only {
                continue;
            }
            let id = (index, rule.number);
            by_number.entry(id).or_default().push(rule);
            if let Some(number) = rule.extra_output() {
                by_number.entry((index, number)).or_default().push(rule);
            }
            if !rule.helper {
                pending.push(id);
            }
        }
    }
    let mut required = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !required.insert(id) {
            continue;
        }
        for rule in by_number.get(&id).into_iter().flatten() {
            let source_layer = rule.from_layer.unwrap_or(id.0);
            if rule.from_reference.is_none() {
                pending.push((source_layer, rule.from));
            }
            if let Some(end) = rule.second_source()
                && end.from_reference.is_none()
            {
                pending.push((end.from_layer.unwrap_or(id.0), end.from));
            }
            if let Some(extension) = &rule.extension {
                pending.extend(extension.direction.through().map(|point| (source_layer, point)));
                if let ExtensionTarget::Segments(segments) = &extension.target {
                    pending.extend(segments.iter().flat_map(|segment| segment.points.map(|point| (segment.layer.unwrap_or(id.0), point))));
                }
            }
        }
    }
    required
}

impl<'a> Sampler<'a> {
    pub fn new(
        input: RoadSections<'a>,
        templates: impl IntoIterator<Item = Template<'a>>,
        centerline_number: u32,
        sampled_alignment: bool,
        references: impl IntoIterator<Item = ReferenceInput<'a>>,
    ) -> Result<Self, String> {
        let RoadSections { axis, limits: [from, to], interval, left, right, crossfall } = input;
        if centerline_number > 1 {
            return Err("The centerline number must be 0 or 1.".into());
        }
        if axis.len() < 2
            || axis.iter().any(|(station, p)| !station.is_finite() || !p.is_finite())
            || axis.windows(2).any(|v| v[0].0 >= v[1].0 || v[0].1.xy() == v[1].1.xy())
        {
            return Err("The road centerline must advance at every point.".into());
        }
        if !(from >= axis[0].0 - 1e-8 && to <= axis[axis.len() - 1].0 + 1e-8 && from < to && interval.is_finite() && interval > 0.0) {
            return Err("Set increasing start and end stations within the centerline and a positive section interval.".into());
        }
        let limits = [from.max(axis[0].0), to.min(axis[axis.len() - 1].0)];
        if limits[0] >= limits[1] {
            return Err("The road range must have a positive length.".into());
        }
        let mut layers = Vec::new();
        for template in templates {
            if !template.thickness.is_finite() || template.thickness < 0.0 {
                return Err("The vertical thickness must be finite and non-negative.".into());
            }
            let mut rules = Vec::new();
            let mut outputs = BTreeSet::new();
            for rule in &template.rules {
                outputs.insert(rule.number);
            }
            for rule in template.rules {
                if let Some(end) = rule.connection {
                    let invalid_source = |from, layer: Option<usize>, reference: Option<ReferencePoint>| {
                        layer.is_some_and(|index| index >= layers.len())
                            || (layer.is_some() && reference.is_some())
                            || (layer.is_none() && reference.is_none() && [rule.number, end.number].contains(&from))
                    };
                    if end.number == 0
                        || (layers.is_empty() && end.number <= centerline_number + u32::from(template.inherit) * 2)
                        || !outputs.insert(end.number)
                        || invalid_source(end.from, end.from_layer, end.from_reference)
                        || invalid_source(rule.from, rule.from_layer, rule.from_reference)
                        || rule.extension.is_some()
                        || rule.helper
                        || rule.crossfall_only
                        || rule.crossfall_stations.is_some()
                        || rule.offset != 0.0
                        || rule.height != 0.0
                        || rule.crossfall != [0.0; 2]
                        || rule.edges.is_some()
                        || rule.edge_reference.is_some()
                        || rule.end_width.is_some()
                    {
                        return Err(format!("Invalid point connection {}–{} on {}.", rule.number, end.number, template.name));
                    }
                }
                if !rule.valid_construction(layers.len(), &mut outputs, centerline_number, template.inherit) {
                    return Err(format!(
                        "Invalid construction for line {} on {}. Check points, slopes, heights and target layer.",
                        rule.number, template.name
                    ));
                }
                if rule
                    .max_width
                    .is_some_and(|width| rule.edge_reference.is_none() || rule.offset == 0.0 || !width.is_finite() || width <= 0.0 || width > 1e12)
                {
                    return Err(format!("Line {} on {} needs a width reference, a side and a positive maximum width.", rule.number, template.name));
                }
                if rule.end_width.is_some_and(|width| {
                    rule.edge_reference.is_some()
                        || rule.edges.is_some()
                        || rule.extension.is_some()
                        || rule.crossfall_only
                        || !width.is_finite()
                        || !(0.0..=1e12).contains(&width)
                        || (rule.offset == 0.0 && width > 0.0)
                }) {
                    return Err(format!(
                        "Line {} on {} needs a signed start offset and a nonnegative end width for a width transition.",
                        rule.number, template.name
                    ));
                }
                if rule.number == 0
                    || (layers.is_empty() && rule.number == centerline_number)
                    || rule.from_layer.is_some_and(|i| i >= layers.len())
                    || rule.from_layer.is_none() && rule.number == rule.from
                    || rule.from_reference.is_some() && rule.from_layer.is_some()
                    || rule.edge_reference.is_some() && rule.edges.is_some()
                    || !rule.offset.is_finite()
                    || !rule.height.is_finite()
                    || rule.crossfall.iter().any(|s| !s.is_finite() || s.abs() > 100.0)
                    || rule.stations.is_some_and(|[a, b]| !a.is_finite() || !b.is_finite() || a >= b)
                    || rule
                        .crossfall_stations
                        .is_some_and(|[a, b]| !a.is_finite() || !b.is_finite() || a >= b || rule.crossfall_only || rule.extension.is_some())
                {
                    return Err(format!(
                        "Invalid instruction for line {} on {}. Use a positive line number, an earlier layer or another point, and a valid station range.",
                        rule.number, template.name
                    ));
                }
                if !rule.valid_extension(layers.len()) {
                    return Err(format!(
                        "Invalid extension for line {} on {}. Use a grade or a second source point, and two distinct target points.",
                        rule.number, template.name
                    ));
                }
                if rule.crossfall_only
                    && (rule.extension.is_some()
                        || rule.edges.is_some()
                        || rule.edge_reference.is_some()
                        || rule.offset != 0.0
                        || rule.height != 0.0
                        || rule.helper
                        || rule.from_layer.is_some()
                        || rule.from_reference.is_some())
                {
                    return Err(format!(
                        "Crossfall-only instruction {} on {} must specify only a crossfall and station range.",
                        rule.number, template.name
                    ));
                }
                let edge = rule.edges.map(|edges| WidthQuery::new(Width::FromEdges(edges))).transpose()?;
                rules.push(PreparedRule { rule, edge });
            }
            for override_rule in rules.iter().filter(|prepared| prepared.rule.crossfall_only) {
                let number = override_rule.rule.number;
                if !rules.iter().any(|prepared| {
                    let rule = &prepared.rule;
                    rule.number == number && !rule.crossfall_only && rule.extension.is_none()
                }) {
                    return Err(format!("Define the geometry for line {number} on {} before overriding its crossfall.", template.name));
                }
            }
            let connections_only = !template.inherit
                && rules.iter().any(|rule| rule.rule.connection.is_some())
                && rules.iter().all(|rule| rule.rule.connection.is_some() || rule.rule.helper || rule.rule.crossfall_only);
            layers.push(PreparedLayer { name: template.name, thickness: template.thickness, inherit: template.inherit, rules, connections_only });
        }
        let Some(top) = layers.first() else { return Err("Add a top road section.".into()) };
        let widths = if top.inherit {
            if crossfall.is_empty()
                || crossfall
                    .iter()
                    .any(|v| !v.station.is_finite() || !v.left.is_finite() || !v.right.is_finite() || v.left.abs().max(v.right.abs()) > 100.0)
                || crossfall.windows(2).any(|pair| pair[0].station >= pair[1].station)
            {
                return Err("Use increasing crossfall stations and percentages between -100 and 100.".into());
            }
            Some([WidthQuery::new(left)?, WidthQuery::new(right)?])
        } else {
            None
        };
        let normals = (0..axis.len()).map(|index| vertex_normal(axis, index, sampled_alignment)).collect();
        let mesh_rules = required_rules(&layers);
        let source_normals = layers.iter().flat_map(|layer| &layer.rules).any(|prepared| prepared.rule.source_normal);
        Self { axis, normals, limits, interval, centerline_number, crossfall, widths, layers, references: Vec::new(), mesh_rules, source_normals }
            .with_references(references)
    }

    fn with_references(mut self, references: impl IntoIterator<Item = ReferenceInput<'a>>) -> Result<Self, String> {
        let rules = || self.layers.iter().flat_map(|layer| layer.rules.iter().map(|rule| &rule.rule));
        let reserved = self.centerline_number + if self.widths.is_some() { 2 } else { 0 };
        let mut numbers = BTreeSet::new();
        for reference in references {
            let number = reference.number;
            if number <= reserved || !numbers.insert(number) || rules().any(|rule| rule.number == number || rule.extra_output() == Some(number)) {
                return Err(format!("Reference number {number} must be unique and distinct from the road line numbers."));
            }
            let used = self
                .surface_rules()
                .any(|rule| rule.rule.elevation_references().any(|(id, _)| id == number) || rule.rule.edge_reference == Some(number));
            self.references.push(ReferenceQuery::new(reference, used)?);
        }
        for rule in rules() {
            if let Some(number) = rule.edge_reference
                && !numbers.contains(&number)
            {
                return Err(format!("Line {} uses missing width reference {number}.", rule.number));
            }
            for (id, part) in rule.elevation_references() {
                let reference = self
                    .references
                    .iter()
                    .find(|reference| reference.number == id)
                    .ok_or_else(|| format!("Line {} uses missing reference {id}.", rule.number))?;
                if reference.plan_only {
                    return Err(format!("Line {} needs an elevation source. Reference {id} provides only a width.", rule.number));
                }
                if part != ReferencePoint::Line && reference.pipe.is_none() {
                    return Err(format!("Line {} uses a pipe point on reference {id}, which has no pipe.", rule.number));
                }
            }
        }
        Ok(self)
    }

    pub fn preview(&self, station: f64) -> Result<Section, String> {
        if !station.is_finite() || station < self.limits[0] - 1e-8 || station > self.limits[1] + 1e-8 {
            return Err("The section station is outside the road range.".into());
        }
        let at = station.clamp(self.limits[0], self.limits[1]);
        let [center, normal] = self.frame(at);
        let references = self.reference_hits(center, normal, true);
        let layers = self
            .rows_with_references(at, at, center, normal, &references, RowPurpose::Section)?
            .into_iter()
            .zip(&self.layers)
            .map(|(row, layer)| {
                let mut nodes: Vec<_> = row.nodes.into_values().collect();
                nodes.sort_by(|a, b| a.offset.total_cmp(&b.offset));
                let mut missed_extensions = row.missed_extensions;
                missed_extensions.sort_unstable();
                SectionLayer {
                    name: layer.name.into(),
                    nodes,
                    active_rules: row.active_rules,
                    clipped: row.clipped.into_iter().collect(),
                    missed_extensions,
                    skipped_extensions: row.skipped_extensions.into_iter().collect(),
                    extension_conflicts: row.extension_conflicts,
                    connections: row.connections,
                    connections_only: row.connections_only,
                }
            })
            .collect();
        Ok(Section { layers, origin: center, right: -normal, references: references.into_values().collect() })
    }

    fn frame(&self, station: f64) -> [Vec3; 2] {
        let (center, normal) = section(self.axis, &self.normals, station);
        [center, normal.to3(0.0)]
    }

    fn rows(&self, station: f64, scope: f64, center: Vec3, normal: Vec3, purpose: RowPurpose) -> Result<Vec<Row>, String> {
        let references = self.reference_hits(center, normal, false);
        self.rows_with_references(station, scope, center, normal, &references, purpose)
    }

    fn reference_hits(&self, center: Vec3, normal: Vec3, show_all: bool) -> BTreeMap<u32, SectionReference> {
        self.references
            .iter()
            .filter(|reference| show_all || reference.used)
            .filter_map(|reference| reference.at(center.xy(), normal.xy()).map(|hit| (reference.number, hit)))
            .collect()
    }

    fn rows_with_references(
        &self,
        station: f64,
        scope: f64,
        center: Vec3,
        normal: Vec3,
        references: &BTreeMap<u32, SectionReference>,
        purpose: RowPurpose,
    ) -> Result<Vec<Row>, String> {
        let nearby = self.source_normals.then(|| self.nearby_sections(station, scope, purpose));
        self.evaluate_rows([station, scope], [center, normal], references, purpose, nearby.as_ref())
    }

    fn nearby_sections(&self, station: f64, scope: f64, purpose: RowPurpose) -> [Option<NearbySection>; 2] {
        // Estimate the source tangent from its ordinary section geometry without recursively sampling offsets.
        let step = (self.interval * 0.1).clamp(0.02, 0.25);
        [station - step, station + step].map(|at| {
            let at = at.clamp(self.limits[0], self.limits[1]);
            if at == station {
                return None;
            }
            let frame = self.frame(at);
            let references = self.reference_hits(frame[0], frame[1], purpose == RowPurpose::Section);
            let rows = self.evaluate_rows([at, scope], frame, &references, purpose, None).ok()?;
            Some(NearbySection { frame, rows, references })
        })
    }

    fn evaluate_rows(
        &self,
        [station, scope]: [f64; 2],
        [center, normal]: [Vec3; 2],
        references: &BTreeMap<u32, SectionReference>,
        purpose: RowPurpose,
        nearby: Option<&[Option<NearbySection>; 2]>,
    ) -> Result<Vec<Row>, String> {
        let mut result: Vec<Row> = Vec::with_capacity(self.layers.len());
        let mut tapered = Vec::new();
        for (layer_index, layer) in self.layers.iter().enumerate() {
            let available = |rule: &PreparedRule<'_>| purpose == RowPurpose::Section || self.mesh_rules.contains(&(layer_index, rule.rule.number));
            let scoped =
                layer.rules.iter().enumerate().filter(|(_, r)| available(r) && r.rule.stations.is_none_or(|[a, b]| a <= scope && scope <= b));
            let mut active = BTreeMap::<_, (usize, &PreparedRule<'_>)>::new();
            let mut crossfalls = BTreeMap::new();
            for (index, prepared) in scoped {
                let rule = &prepared.rule;
                if rule.crossfall_only {
                    crossfalls.insert(rule.number, (index, rule));
                } else {
                    active.insert(rule.number, (index, prepared));
                }
            }
            let mut row = Row { connections_only: layer.connections_only, ..Row::default() };
            if purpose == RowPurpose::Section {
                row.active_rules.extend(active.values().map(|(index, _)| *index).chain(crossfalls.values().map(|(index, _)| *index)));
            }
            // A shorter helper can support a longer instruction. The dependent
            // line stops where the helper is absent from the section.
            row.clipped.extend(
                layer
                    .rules
                    .iter()
                    .filter(|r| {
                        (r.rule.helper || (r.rule.stations.is_some() && !r.rule.crossfall_only))
                            && available(r)
                            && !active.contains_key(&r.rule.number)
                    })
                    .map(|r| r.rule.number),
            );
            row.clipped.extend(layer.rules.iter().enumerate().filter_map(|(index, prepared)| {
                let number = prepared.rule.extra_output()?;
                (available(prepared) && active.get(&prepared.rule.number).is_none_or(|&(active, _)| active != index)).then_some(number)
            }));
            if let Some(upper) = result.last() {
                if layer.inherit {
                    row.clipped.extend(upper.clipped.iter().copied().filter(|number| !active.contains_key(number)));
                    row.failed.extend(upper.failed.iter().copied().filter(|number| !active.contains_key(number)));
                }
                for node in upper.nodes.values().filter(|node| !node.helper && (layer.inherit || (self.centerline_number == 0 && node.number == 0))) {
                    if !active.contains_key(&node.number) {
                        row.clipped.remove(&node.number);
                        row.nodes.insert(node.number, SectionNode { elevation: node.elevation - layer.thickness, ..*node });
                    }
                }
            } else {
                row.nodes
                    .insert(self.centerline_number, SectionNode { number: self.centerline_number, offset: 0.0, elevation: center.z, helper: false });
                if let Some(queries) = &self.widths {
                    let grades = slope(self.crossfall, station);
                    for (i, (sign, grade)) in [(-1.0, grades.x), (1.0, grades.y)].into_iter().enumerate() {
                        let number = self.centerline_number + i as u32 + 1;
                        if !active.contains_key(&number) {
                            if let Some(width) = queries[i].at(center.xy(), -normal.xy() * sign) {
                                row.clipped.remove(&number);
                                row.nodes.insert(
                                    number,
                                    SectionNode { number, offset: sign * width, elevation: center.z + grade * width / 100.0, helper: false },
                                );
                            } else {
                                row.clipped.insert(number);
                            }
                        }
                    }
                }
            }

            let mut pending: Vec<_> = active.into_values().map(|(_, prepared)| prepared).collect();
            while !pending.is_empty() {
                let ready = pending.iter().position(|prepared| {
                    prepared.rule.references_ready(&row, &result) || prepared.rule.references_clipped(&row, &result, references)
                });
                let Some(ready) = ready else {
                    let rule = &pending[0].rule;
                    if let Some(ExtensionTarget::Segments(segments)) = rule.extension.as_ref().map(|extension| &extension.target) {
                        let targets = describe_segments(segments);
                        return Err(format!(
                            "Line {} on {} has a missing or circular source or target reference for {targets} at station {station:.3}.",
                            rule.number, layer.name,
                        ));
                    }
                    return Err(format!(
                        "Line {} on {} has a missing or circular reference to line {} at station {station:.3}.",
                        rule.number, layer.name, rule.from
                    ));
                };
                let prepared = pending.swap_remove(ready);
                let rule = &prepared.rule;
                if rule.references_clipped(&row, &result, references) {
                    if rule.references_failed(&row, &result) {
                        row.failed.insert(rule.number);
                        row.failed.extend(rule.extra_output());
                    }
                    row.clipped.insert(rule.number);
                    row.clipped.extend(rule.extra_output());
                    continue;
                }
                let source = if let Some(part) = rule.from_reference {
                    references.get(&rule.from).and_then(|reference| reference.point(part))
                } else {
                    let source = rule.from_layer.map_or(&row, |i| &result[i]).nodes[&rule.from];
                    Some(source.point())
                };
                let Some(source) = source else {
                    row.clipped.insert(rule.number);
                    row.clipped.extend(rule.extra_output());
                    continue;
                };
                match (rule.connection, rule.construction) {
                    (Some(end), _) => {
                        row.add_connection(
                            (rule.number, source),
                            end,
                            &result,
                            references,
                            (layer.name, station),
                            crossfalls.contains_key(&rule.number) || crossfalls.contains_key(&end.number),
                        )?;
                        continue;
                    }
                    (_, Some(construction)) => {
                        row.add_construction(
                            rule,
                            source,
                            construction,
                            &result,
                            references,
                            (layer.name, station, purpose, crossfalls.contains_key(&rule.number)),
                        )?;
                        continue;
                    }
                    _ => {}
                }
                if let Some(extension) = &rule.extension {
                    if crossfalls.contains_key(&rule.number) {
                        return Err(format!(
                            "Line {} on {} is an extension at station {station:.3}. Set its extension grade instead.",
                            rule.number, layer.name
                        ));
                    }
                    let Some(hit) = rule.extended_point(extension, source, &row, &result) else {
                        if extension.between_targets(&row, &result) {
                            row.clipped.insert(rule.number);
                            row.skipped_extensions.insert(rule.number);
                            continue;
                        }
                        if purpose == RowPurpose::Build {
                            let target = match &extension.target {
                                ExtensionTarget::Segments(segments) => describe_segments(segments),
                                ExtensionTarget::Layer { index, .. } => format!("layer {} on the chosen side", self.layers[*index].name),
                            };
                            return Err(format!(
                                "Line {} on {} cannot extend from point {} to {target} at station {station:.3}. Check the grade or direction.",
                                rule.number, layer.name, rule.from
                            ));
                        }
                        row.clipped.insert(rule.number);
                        row.missed_extensions.push(rule.number);
                        row.failed.insert(rule.number);
                        if let RowPurpose::Combination { base, inset } = purpose
                            && layer_index == inset
                            && !rule.helper
                            && matches!(extension.target, ExtensionTarget::Layer { index, .. } if index == base)
                            && matches!(extension.direction, ExtensionDirection::Grade(grade) if grade > 0.0)
                            && result[base].failed.is_empty()
                            && result[base].surface_height_at(source.x).is_some_and(|elevation| source.y >= elevation)
                        {
                            // The cut has reached the base at its inner edge. Collapse the
                            // outer edge here for the overlay, keeping the source rule failed.
                            tapered.push(SectionNode { number: rule.number, offset: source.x, elevation: source.y, helper: false });
                        }
                        if purpose == RowPurpose::Section
                            && let ExtensionTarget::Layer { index, .. } = extension.target
                            && let Some(target_elevation) = result[index].surface_height_at(source.x)
                        {
                            row.extension_conflicts.push(ExtensionConflict {
                                line: rule.number,
                                source: rule.from,
                                source_elevation: source.y,
                                target_elevation,
                                target: self.layers[index].name.into(),
                            });
                        }
                        continue;
                    };
                    row.nodes.insert(rule.number, SectionNode { number: rule.number, offset: hit.x, elevation: hit.y, helper: rule.helper });
                    continue;
                }
                let offset = if let (Some(number), Some(width)) = (rule.edge_reference, rule.max_width) {
                    let limit = width.copysign(rule.offset);
                    let offset = self
                        .references
                        .iter()
                        .find(|reference| reference.number == number)
                        .and_then(|reference| reference.width_offset(center.xy(), normal.xy(), source.x, limit));
                    Some(offset.unwrap_or(limit))
                } else if let Some(number) = rule.edge_reference {
                    references
                        .get(&number)
                        .map(|reference| reference.line.x - source.x)
                        .filter(|offset| rule.offset == 0.0 || offset * rule.offset.signum() >= -1e-8)
                } else if prepared.edge.is_some() {
                    let xy = center.xy() - normal.xy() * source.x;
                    prepared.offset(xy, normal.xy(), layer.name, station)?
                } else {
                    Some(rule.fixed_offset_at(station, self.limits))
                };
                let Some((offset, width)) = offset.and_then(|offset| section_offset(rule, layer_index, source.x, [center, normal], nearby, offset))
                else {
                    row.clipped.insert(rule.number);
                    continue;
                };
                let grade = crossfalls
                    .get(&rule.number)
                    .map(|(_, rule)| *rule)
                    .or_else(|| rule.crossfall_stations.is_none_or(|[a, b]| a <= scope && scope <= b).then_some(rule))
                    .map_or(0.0, |rule| rule.crossfall_at(station, self.limits));
                let elevation = source.y + rule.height + grade * width / 100.0;
                row.nodes.insert(rule.number, SectionNode { number: rule.number, offset: source.x + offset, elevation, helper: rule.helper });
            }
            row.keep_axis_as_reference(self.centerline_number, layer_index);
            row.validate_connections(layer.name, station)?;
            row.validate_positions(center, normal, layer.name, station)?;
            result.push(row);
        }
        if let RowPurpose::Combination { inset, .. } = purpose {
            result[inset].nodes.extend(tapered.into_iter().map(|node| (node.number, node)));
        }
        Ok(result)
    }

    fn surface_rules(&self) -> impl Iterator<Item = &PreparedRule<'a>> {
        self.layers
            .iter()
            .enumerate()
            .flat_map(move |(index, layer)| layer.rules.iter().filter(move |rule| self.mesh_rules.contains(&(index, rule.rule.number))))
    }

    fn edge_queries(&self) -> impl Iterator<Item = &WidthQuery> {
        self.widths
            .iter()
            .flatten()
            .chain(self.surface_rules().filter_map(|rule| rule.edge.as_ref()))
            .filter(|query| matches!(query, WidthQuery::Edges(_)))
    }

    fn stations(&self, max_sections: usize) -> Result<Vec<f64>, String> {
        let [from, to] = self.limits;
        let steps = ((to - from) / self.interval).ceil().max(1.0);
        if steps >= max_sections as f64 {
            return Err("The section interval produces too many road sections.".into());
        }
        let mut stations: Vec<_> = (0..steps as usize).map(|n| from + (to - from) * n as f64 / steps).collect();
        stations.extend(self.crossfall.iter().map(|v| v.station).chain(self.axis.iter().map(|(s, _)| *s)).filter(|&s| s > from && s < to));
        let rule_limits = self
            .surface_rules()
            .flat_map(|r| [r.rule.stations, r.rule.crossfall_stations].into_iter().flatten().flatten())
            .filter(|&s| s > from && s < to);
        let mut breaks: Vec<_> = rule_limits.collect();
        breaks.extend(self.limits);
        breaks.sort_unstable_by(f64::total_cmp);
        breaks.dedup();
        if self.edge_queries().next().is_some() || self.references.iter().any(|reference| reference.used) {
            let index = indexed(self.axis.windows(2).map(|pair| [pair[0].1.xy(), pair[1].1.xy()]));
            let mut edge_stations = Vec::new();
            for query in self.edge_queries() {
                query.add_stations(self.axis, &self.normals, &index, &mut edge_stations, self.limits);
            }
            for reference in self.references.iter().filter(|reference| reference.used) {
                reference.add_stations(self.axis, &self.normals, &index, &mut edge_stations, self.limits);
            }
            edge_stations.sort_unstable_by(f64::total_cmp);
            edge_stations.dedup_by(|b, a| *b - *a <= 1e-8);
            edge_stations.retain(|&station| {
                let index = breaks.partition_point(|&limit| limit < station - 1e-8);
                !breaks.get(index).is_some_and(|&limit| limit <= station + 1e-8)
            });
            breaks.extend(edge_stations);
            breaks.sort_unstable_by(f64::total_cmp);
        }
        // Keep exact rule boundaries even when another sample is almost coincident.
        stations.retain(|s| {
            let i = breaks.partition_point(|&b| b < *s);
            !breaks.get(i).is_some_and(|&b| b - *s <= 1e-7) && !i.checked_sub(1).is_some_and(|j| *s - breaks[j] <= 1e-7)
        });
        stations.sort_unstable_by(f64::total_cmp);
        stations.dedup_by(|b, a| *b - *a <= 1e-7);
        stations.extend(breaks);
        stations.sort_unstable_by(f64::total_cmp);
        if stations.len() > max_sections {
            return Err("The road has too many sections, including centerline vertices, instruction limits and edge points.".into());
        }
        Ok(stations)
    }

    pub fn mesh(&self, max_sections: usize, max_faces: usize) -> Result<Vec<Mesh>, String> {
        self.make_mesh(max_sections, max_faces, RowPurpose::Build)
    }

    pub fn preview_mesh(&self, max_sections: usize, max_faces: usize) -> Result<Vec<Mesh>, String> {
        self.make_mesh(max_sections, max_faces, RowPurpose::PreviewMesh)
    }

    pub fn partial_mesh(&self, max_sections: usize, max_faces: usize) -> Result<Vec<Mesh>, String> {
        self.make_mesh(max_sections, max_faces, RowPurpose::PartialBuild)
    }

    /// Join a cut slope to its base where the slope stops reaching it because
    /// the cut edge has risen above the base. Only the overlay uses these faces.
    pub fn combination_inset(&self, base: usize, inset: usize, max_sections: usize, max_faces: usize) -> Result<Mesh, String> {
        if base >= self.layers.len() || inset >= self.layers.len() || base == inset {
            return Err("Choose two different road layers to combine.".into());
        }
        self.make_mesh(max_sections, max_faces, RowPurpose::Combination { base, inset }).map(|mut meshes| std::mem::take(&mut meshes[inset]))
    }

    fn make_mesh(&self, max_sections: usize, max_faces: usize, purpose: RowPurpose) -> Result<Vec<Mesh>, String> {
        let stations = self.stations(max_sections)?;
        let has_external_controls = self.edge_queries().next().is_some() || self.references.iter().any(|reference| reference.used);
        let has_alternative_targets = self.surface_rules().any(|rule| rule.rule.extension.as_ref().is_some_and(Extension::has_alternatives));
        let combination = if let RowPurpose::Combination { inset, .. } = purpose { Some(inset) } else { None };
        let partial = purpose == RowPurpose::PartialBuild || combination.is_some();
        let mut meshes: Vec<_> = self.layers.iter().map(|_| Mesh::default()).collect();
        let mut count = 0;
        for pair in stations.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let scope = a + (b - a) * 0.5;
            let [ca, na] = self.frame(a);
            let [cb, nb] = self.frame(b);
            let rows_a = self.rows(a, scope, ca, na, purpose)?;
            let rows_b = self.rows(b, scope, cb, nb, purpose)?;
            let middle = if has_external_controls || partial || has_alternative_targets {
                let [center, normal] = self.frame(scope);
                Some(self.rows(scope, scope, center, normal, purpose)?)
            } else {
                None
            };
            for (index, ((left, right), (mesh, layer))) in rows_a.iter().zip(&rows_b).zip(meshes.iter_mut().zip(&self.layers)).enumerate() {
                if combination.is_some_and(|inset| index != inset) {
                    continue;
                }
                let middle_row = middle.as_ref().map(|rows| &rows[index]);
                let rows = [Some(left), Some(right), middle_row];
                let missed: BTreeSet<_> = rows.into_iter().flatten().flat_map(|row| row.failed.iter().copied()).collect();
                if !missed.is_empty() {
                    mesh.incomplete = true;
                    if purpose == RowPurpose::PreviewMesh {
                        continue;
                    }
                    let lines: Vec<_> = missed.into_iter().collect();
                    if let Some(last) = mesh.omitted.last_mut().filter(|last| last.stations[1] == a && last.lines == lines) {
                        last.stations[1] = b;
                    } else {
                        mesh.omitted.push(OmittedLines { stations: [a, b], lines });
                    }
                }
                let mut ordered: Vec<_> = left
                    .nodes
                    .values()
                    .filter(|node| {
                        !node.helper
                            && right.nodes.get(&node.number).is_some_and(|node| !node.helper)
                            && middle_row.is_none_or(|row| row.nodes.get(&node.number).is_some_and(|node| !node.helper))
                    })
                    .collect();
                for node in ordered.iter().filter(|_| purpose != RowPurpose::PreviewMesh && combination.is_none()) {
                    let end = &right.nodes[&node.number];
                    let (start, end) = (node.world([ca, na]), end.world([cb, nb]));
                    let lines = mesh.lines.entry(node.number).or_default();
                    if let Some(last) = lines.last_mut().filter(|line| line.last() == Some(&start)) {
                        last.push(end);
                    } else {
                        lines.push(vec![start, end]);
                    }
                }
                ordered.sort_by(|x, y| {
                    x.offset.total_cmp(&y.offset).then_with(|| {
                        if combination.is_some() {
                            right.nodes[&x.number].offset.total_cmp(&right.nodes[&y.number].offset)
                        } else {
                            std::cmp::Ordering::Equal
                        }
                    })
                });
                let previous = mesh.triangles.len();
                for pair in left.strip_pairs(&ordered) {
                    if partial && rows.into_iter().flatten().any(|row| skips_failed_line(row, &pair)) {
                        continue;
                    }
                    let before_pair = mesh.triangles.len();
                    if let Err(error) = append_strip_faces(&mut mesh.triangles, &pair, right, [[ca, na], [cb, nb]], layer.name, scope) {
                        if purpose == RowPurpose::Build {
                            return Err(error);
                        }
                        mesh.incomplete = true;
                        mesh.triangles.truncate(before_pair);
                        if purpose == RowPurpose::PreviewMesh {
                            mesh.triangles.truncate(previous);
                            break;
                        }
                    }
                }
                count += mesh.triangles.len() - previous;
                if count > max_faces {
                    return Err("The road exceeds the triangle limit.".into());
                }
            }
        }
        if purpose == RowPurpose::PreviewMesh {
            return Ok(meshes);
        }
        for (index, (mesh, layer)) in meshes.iter().zip(&self.layers).enumerate() {
            if mesh.triangles.is_empty() {
                if partial {
                    continue;
                }
                if index > 0 && !layer.inherit && layer.rules.iter().all(|rule| rule.rule.helper) {
                    continue;
                }
                return Err(format!("{} needs at least two section points over a station interval.", layer.name));
            }
            check_overlap(&mesh.triangles)?;
        }
        Ok(meshes)
    }
}

fn skips_failed_line(row: &Row, pair: &[&SectionNode]) -> bool {
    let (Some(a), Some(b)) = (row.nodes.get(&pair[0].number), row.nodes.get(&pair[1].number)) else { return true };
    let [min, max] = [a.offset.min(b.offset), a.offset.max(b.offset)];
    row.nodes.values().any(|node| !node.helper && node.offset > min + 1e-8 && node.offset < max - 1e-8)
}

fn append_strip_faces(
    triangles: &mut Vec<Triangle>,
    ordered: &[&SectionNode],
    right: &Row,
    [start, end]: [[Vec3; 2]; 2],
    layer: &str,
    station: f64,
) -> Result<(), String> {
    for nodes in ordered.windows(2) {
        let [x, y] = [nodes[0], nodes[1]];
        let (end_x, end_y) = (&right.nodes[&x.number], &right.nodes[&y.number]);
        if end_x.offset > end_y.offset + 1e-8 {
            return Err(format!("Lines {} and {} cross on {layer} around station {station:.3}.", x.number, y.number));
        }
        for (u, v) in [(x, y), (end_x, end_y)] {
            if (u.offset - v.offset).abs() < 1e-8 && (u.elevation - v.elevation).abs() > 1e-6 {
                return Err(format!(
                    "Lines {} and {} have different heights at the same offset on {layer} around station {station:.3}.",
                    u.number, v.number
                ));
            }
        }
        let [a, b, c, d] = [x.world(start), y.world(start), end_y.world(end), end_x.world(end)];
        for face in [[a, b, c], [a, c, d]] {
            let area = signed_area2(face);
            if area < -1e-12 {
                return Err(format!(
                    "Road sections fold between lines {} and {} on {layer} around station {station:.3}. Check the widths and centerline turn.",
                    x.number, y.number
                ));
            }
            if area > 1e-12 {
                triangles.push(face);
            }
        }
    }
    Ok(())
}
