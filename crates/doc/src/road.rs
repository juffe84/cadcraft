//! Drawing metadata for road designs and imported alignment stationing.
use serde::{Deserialize, Serialize};

use crate::{Common, Drawing, RawTag};
use cadcraft_geom::terrain::road::{ExtensionSide, Pipe, ReferencePoint};

pub const ALIGNMENT_GROUP: &str = "LandXML alignment";
pub const DESIGN_GROUP: &str = "CADCraft road design";
pub const SURFACE_PREFIX: &str = "CADCraft road TIN ";
pub const STRING_PREFIX: &str = "CADCraft road strings ";
pub const STATION_APP: &str = "CADCRAFT_STATION";
pub const DESIGN_APP: &str = "CADCRAFT_ROAD";
pub const LINE_APP: &str = "CADCRAFT_ROAD_LINE";
pub const EDIT_APP: &str = "CADCRAFT_ROAD_EDIT";
pub const MAX_LAYERS: usize = 12;
pub const MAX_REFERENCES: usize = 64;
pub const MAX_REFERENCE_VERTICES: usize = 50_000;
const MAX_TEXT: usize = 10_000;

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 90 && !name.chars().any(|c| c.is_control() || "<>/\\\":;?*|,=`".contains(c))
}

#[derive(Serialize, Deserialize)]
pub struct Stationing {
    pub from: f64,
    pub to: f64,
    pub chord_length: f64,
    /// Exact stations at tessellated alignment vertices, when they fit in DXF extended data.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vertices: Vec<f64>,
}

pub fn metadata(common: &Common, app: &str) -> Option<String> {
    let tags = common.xdata.iter().skip_while(|tag| tag.code != 1001 || tag.value != app).skip(1);
    let text: String = tags.take_while(|tag| tag.code == 1000).map(|tag| tag.value.as_str()).collect();
    (!text.is_empty() && text.len() <= MAX_TEXT).then_some(text)
}

pub fn store_metadata(common: &mut Common, app: &str, text: &str) -> bool {
    if text.is_empty() || text.len() > MAX_TEXT {
        return false;
    }
    let mut inside = false;
    common.xdata.retain(|tag| {
        if tag.code == 1001 {
            inside = tag.value == app;
        }
        !inside
    });
    common.xdata.push(RawTag { code: 1001, value: app.into() });
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + 240).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        common.xdata.push(RawTag { code: 1000, value: text[start..end].into() });
        start = end;
    }
    true
}

pub fn register(drawing: &mut Drawing, app: &str) {
    if !drawing.foreign.appids.iter().any(|name| name.eq_ignore_ascii_case(app)) {
        std::sync::Arc::make_mut(&mut drawing.foreign).appids.push(app.into());
    }
}

pub fn line_number(common: &Common) -> Option<u32> {
    metadata(common, LINE_APP)?.parse().ok()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Design {
    pub name: String,
    pub axis: String,
    pub range: [f64; 2],
    pub interval: f64,
    /// Designs saved before the numbered centerline used point 0.
    #[serde(default)]
    pub centerline_number: u32,
    pub left: WidthControl,
    pub right: WidthControl,
    pub crossfall: Vec<cadcraft_geom::terrain::road::Crossfall>,
    #[serde(default, skip_serializing_if = "Template::is_default")]
    pub top: Template,
    #[serde(default)]
    pub layers: Vec<ConstructionLayer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<ReferenceLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combination: Option<SurfaceCombination>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub skip_invalid_lines: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SurfaceCombination {
    pub base: String,
    pub inset: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceLine {
    pub number: u32,
    pub handle: String,
    #[serde(default, skip_serializing_if = "ReferenceMode::is_auto")]
    pub mode: ReferenceMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipe: Option<Pipe>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReferenceMode {
    #[default]
    Auto,
    Plan,
    Elevation,
}

impl ReferenceMode {
    fn is_auto(&self) -> bool {
        *self == Self::Auto
    }

    pub fn from_points(points: &[cadcraft_geom::Vec3]) -> Self {
        if points.iter().all(|point| point.z.abs() <= 1e-9) { Self::Plan } else { Self::Elevation }
    }
}

pub fn is_reference_entity(entity: &crate::Entity) -> bool {
    matches!(entity.kind, crate::EntityKind::Line(_) | crate::EntityKind::LwPolyline(_) | crate::EntityKind::Polyline3d(_))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WidthControl {
    pub width: f64,
    #[serde(default)]
    pub edges: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConstructionLayer {
    pub name: String,
    /// Vertical thickness below the previous interface.
    pub thickness: f64,
    #[serde(default, skip_serializing_if = "Template::is_default")]
    pub template: Template,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Template {
    /// Use the standard road edges for Top, or copy the section above at a vertical offset.
    pub inherit: bool,
    /// Instructions in authoring order. Later instructions win where station ranges overlap.
    pub rules: Vec<SectionRule>,
}

impl Default for Template {
    fn default() -> Self {
        Self { inherit: true, rules: Vec::new() }
    }
}

impl Template {
    pub fn is_default(&self) -> bool {
        self.inherit && self.rules.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionRule {
    pub number: u32,
    pub from: u32,
    /// An earlier surface name, or the current surface when absent.
    pub from_layer: Option<String>,
    /// The part of numbered reference `from` to use in place of a surface point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_reference: Option<ReferencePoint>,
    pub stations: Option<[f64; 2]>,
    /// Relative horizontal offset, or the search side for an edge. Zero detects the edge side.
    #[serde(default)]
    pub offset: f64,
    /// Measure a fixed width perpendicular to the source string in plan.
    #[serde(default, skip_serializing_if = "is_false")]
    pub source_normal: bool,
    #[serde(default)]
    pub height: f64,
    #[serde(default)]
    pub crossfall: [f64; 2],
    /// Limit the crossfall while keeping the instruction's geometry for its full station range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossfall_stations: Option<[f64; 2]>,
    /// Override the crossfall of a separately defined line.
    #[serde(default, skip_serializing_if = "is_false")]
    pub crossfall_only: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_reference: Option<u32>,
    /// Maximum horizontal distance from the source on the selected side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<SectionExtension>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<SectionConnection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub construction: Option<SectionConstruction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_mode: Option<SectionOffsetMode>,
    /// Available to other instructions, omitted from surface triangles and output strings.
    #[serde(default, skip_serializing_if = "is_false")]
    pub helper: bool,
}

/// A second endpoint made together with the first point of the instruction.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionConnection {
    pub number: u32,
    pub from: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_layer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_reference: Option<ReferencePoint>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SectionOffsetMode {
    Slope,
    Height,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SectionConstruction {
    SlopeToHeight {
        grade: f64,
        height: f64,
        side: ExtensionSide,
    },
    IntersectSlopes {
        other: u32,
        #[serde(default)]
        other_layer: Option<String>,
        #[serde(default)]
        other_reference: Option<ReferencePoint>,
        first_grade: f64,
        second_grade: f64,
    },
    CatchSlope {
        target_layer: String,
        side: ExtensionSide,
        #[serde(default)]
        cut: Option<f64>,
        #[serde(default)]
        fill: Option<f64>,
        #[serde(default)]
        ditch: Option<SectionDitch>,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SectionDitch {
    pub number: u32,
    pub width: f64,
}

impl SectionRule {
    pub fn elevation_references(&self) -> impl Iterator<Item = (u32, ReferencePoint)> {
        let first = self.from_reference.map(|part| (self.from, part));
        let second = self.connection.as_ref().and_then(|end| end.from_reference.map(|part| (end.from, part)));
        let third = match &self.construction {
            Some(SectionConstruction::IntersectSlopes { other, other_reference: Some(part), .. }) => Some((*other, *part)),
            _ => None,
        };
        [first, second, third].into_iter().flatten()
    }

    pub fn extra_output(&self) -> Option<u32> {
        self.connection.as_ref().map(|end| end.number).or(match &self.construction {
            Some(SectionConstruction::CatchSlope { ditch: Some(ditch), .. }) => Some(ditch.number),
            _ => None,
        })
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Extend to a section segment or meet a layer at a specified grade.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionExtension {
    /// The second point on the source layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<u32>,
    /// Percentage rise away from the starting point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<[u32; 2]>,
    /// An earlier surface name, or the current surface when absent.
    pub target_layer: Option<String>,
    /// Further segments to try in order when the primary segment cannot be reached.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternative_targets: Vec<SectionExtensionTarget>,
    /// Search the whole named layer in this direction instead of targeting a pair of points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_side: Option<ExtensionSide>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionExtensionTarget {
    pub points: [u32; 2],
    /// An earlier surface name, or the current surface when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
}
