//! Interactive preview and station-scoped instructions for numbered road sections.
use std::collections::BTreeMap;

use cadcraft_doc::road::{
    ConstructionLayer, Design, ReferenceLine, SectionConnection, SectionConstruction, SectionExtension, SectionExtensionTarget, SectionRule, Template,
};
use cadcraft_geom::{
    Bounds2, Vec2, Vec3,
    terrain::road::{ExtensionSide, ReferencePoint, Section, SectionLayer, SectionReference, section_layer_grade_hit},
};
use egui::{Align2, Pos2, Rect, Stroke, pos2, vec2};
use serde_json::{Value, json};

use crate::{
    CadApp,
    control::record_widget,
    i18n::t,
    icons::{self, Icon},
    theme::Tokens,
};

use super::choose_button;

mod instruction_types;
use instruction_types::{Form as ConstructionForm, Kind as InstructionKind};
mod references;
mod segments;
use segments::{Segment, SegmentId, SegmentPick};

#[derive(Default)]
pub(super) struct Editor {
    axis: String,
    station: String,
    cache: Option<Preview>,
    view: SectionView,
    show_elevations: bool,
    references: references::Settings,
    layer: usize,
    new_layer: Option<String>,
    drafts: BTreeMap<usize, Draft>,
    new_kind: InstructionKind,
}

struct Preview {
    revision: u64,
    params: Value,
    section: Result<Section, String>,
}

struct SectionView {
    zoom: f32,
    center: egui::Vec2,
    reference_distance: f64,
    vertical_scale: VerticalScale,
    vertical_ratio: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VerticalScale {
    Automatic,
    Equal,
    Custom,
}

impl VerticalScale {
    fn label(self) -> &'static str {
        match self {
            Self::Automatic => t("Automatic"),
            Self::Equal => "1:1",
            Self::Custom => t("Custom"),
        }
    }
}

impl Default for SectionView {
    fn default() -> Self {
        Self { zoom: 1.0, center: egui::Vec2::ZERO, reference_distance: 50.0, vertical_scale: VerticalScale::Automatic, vertical_ratio: 10.0 }
    }
}

impl SectionView {
    fn reset_zoom(&mut self) {
        self.zoom = 1.0;
        self.center = egui::Vec2::ZERO;
    }

    fn reference_control(&mut self, ui: &mut egui::Ui) {
        let label = t("Reference Display Distance");
        let caption = ui.label(label);
        let response = ui
            .add(egui::DragValue::new(&mut self.reference_distance).speed(1.0).range(0.0..=f64::MAX).max_decimals(3))
            .labelled_by(caption.id)
            .on_hover_text(t("Maximum distance from the centerline on each side, in drawing units. Enter 0 to show all references."));
        record_widget(ui, &response, label, "spinbutton", None);
        if response.changed() {
            self.reset_zoom();
        }
    }

    fn vertical_scale_control(&mut self, ui: &mut egui::Ui) {
        let label = t("Vertical Scale");
        let caption = ui.label(label);
        let previous = self.vertical_scale;
        let description = t("Horizontal to vertical ratio. At 1:10, one unit of elevation is drawn ten times as tall as one unit of distance.");
        let response = egui::ComboBox::from_id_salt("road-section-vertical-scale")
            .selected_text(self.vertical_scale.label())
            .show_ui(ui, |ui| {
                for mode in [VerticalScale::Automatic, VerticalScale::Equal, VerticalScale::Custom] {
                    if ui.selectable_value(&mut self.vertical_scale, mode, mode.label()).clicked() {
                        ui.close();
                    }
                }
            })
            .response
            .labelled_by(caption.id)
            .on_hover_text(description);
        record_widget(ui, &response, label, "combobox", None);
        if previous != self.vertical_scale {
            self.reset_zoom();
        }
        if self.vertical_scale == VerticalScale::Custom {
            let label = t("Vertical Scale Ratio");
            let caption = ui.label(label);
            let response = ui
                .add(
                    egui::DragValue::new(&mut self.vertical_ratio)
                        .prefix("1:")
                        .speed(0.1)
                        .max_decimals(3)
                        .range(0.001..=1000.0)
                        .custom_parser(|text| decimal(text.trim().strip_prefix("1:").unwrap_or(text))),
                )
                .labelled_by(caption.id)
                .on_hover_text(description);
            record_widget(ui, &response, label, "spinbutton", None);
            if response.changed() {
                self.reset_zoom();
            }
        }
    }

    fn fitted_spans(&self, bounds: Bounds2, inner: Rect, has_pipe: bool) -> Vec2 {
        let width = bounds.width().max(0.01);
        let height = bounds.height();
        let (height, ratio) = match self.vertical_scale {
            VerticalScale::Automatic if !has_pipe => return Vec2::new(width, height.max(width * 0.07)),
            VerticalScale::Automatic => (height.max(width * 0.07), 1.0),
            VerticalScale::Equal => (height, 1.0),
            VerticalScale::Custom => (height, self.vertical_ratio),
        };
        let pixels = Vec2::new(f64::from(inner.width()), f64::from(inner.height()));
        let units_per_pixel = (width / pixels.x).max(height * ratio / pixels.y);
        Vec2::new(units_per_pixel * pixels.x, units_per_pixel * pixels.y / ratio)
    }

    fn zoom_at(&mut self, factor: f32, anchor: egui::Vec2) {
        let next = (self.zoom * factor).clamp(1.0, 32.0);
        self.center += anchor * (self.zoom.recip() - next.recip());
        self.zoom = next;
        self.clamp_center();
    }

    fn clamp_center(&mut self) {
        let limit = egui::Vec2::splat((1.0 - self.zoom.recip()) * 0.5);
        self.center = self.center.clamp(-limit, limit);
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        if navigation_button(ui, Icon::ZoomIn, "Zoom In Cross Section", self.zoom < 32.0) {
            self.zoom_at(1.5, egui::Vec2::ZERO);
        }
        if navigation_button(ui, Icon::ZoomOut, "Zoom Out Cross Section", self.zoom > 1.0) {
            self.zoom_at(1.0 / 1.5, egui::Vec2::ZERO);
        }
        if navigation_button(ui, Icon::ZoomFit, "Fit Cross Section", self.zoom > 1.0) {
            self.reset_zoom();
        }
    }

    fn pointer(&mut self, ui: &egui::Ui, response: &egui::Response, inner: Rect) {
        if response.contains_pointer() {
            let (scroll, pointer) = ui.input_mut(|input| {
                let scroll = std::mem::take(&mut input.smooth_scroll_delta.y);
                (scroll, input.pointer.hover_pos())
            });
            if scroll != 0.0
                && let Some(pointer) = pointer
            {
                let delta = pointer - inner.center();
                let anchor = vec2(delta.x / inner.width(), delta.y / inner.height());
                self.zoom_at((scroll.clamp(-300.0, 300.0) * 0.006).exp(), anchor);
            }
        }
        if response.dragged_by(egui::PointerButton::Middle) {
            let delta = response.drag_delta();
            self.center -= vec2(delta.x / inner.width(), delta.y / inner.height()) / self.zoom;
            self.clamp_center();
        }
    }

    fn project(&self, relative: egui::Vec2, inner: Rect) -> Pos2 {
        let delta = (relative - self.center) * self.zoom;
        inner.center() + vec2(delta.x * inner.width(), delta.y * inner.height())
    }
}

#[derive(Default)]
struct Draft {
    focus_number: bool,
    number: String,
    source: String,
    source_layer: Option<String>,
    from_reference: Option<ReferencePoint>,
    all: bool,
    start: String,
    end: String,
    offset: String,
    source_normal: bool,
    height: String,
    start_grade: String,
    end_grade: String,
    crossfall_only: bool,
    limit_crossfall: bool,
    crossfall_start: String,
    crossfall_end: String,
    edges: Vec<String>,
    edge_reference: Option<u32>,
    max_width: String,
    end_width: String,
    station_pick: Option<StationEndpoint>,
    extension: Option<ExtensionDraft>,
    connection: Option<ConnectionDraft>,
    kind: InstructionKind,
    form: Option<ConstructionForm>,
    helper: bool,
    editing: Option<usize>,
}

struct ConnectionDraft {
    end_number: u32,
    end: Option<SectionConnection>,
    pick_first: bool,
}

#[derive(Clone, Copy)]
enum StationEndpoint {
    Start,
    End,
}

#[derive(Default)]
struct ExtensionDraft {
    follow_segment: bool,
    grade: String,
    through: String,
    target: [String; 2],
    target_layer: Option<String>,
    alternative_targets: Vec<SectionExtensionTarget>,
    whole_layer: bool,
    target_side: Option<ExtensionSide>,
    pick: Option<SegmentPick>,
    helper_pick: Option<HelperPick>,
    error: Option<&'static str>,
}

#[derive(Clone, Copy)]
enum HelperPick {
    First,
    Second { layer: usize, number: u32 },
}

const EXTENSION_POINTS: [&str; 4] = ["Direction Start", "Direction End", "Target Start", "Target End"];

impl ExtensionDraft {
    fn primary_target(&self) -> Option<[u32; 2]> {
        Some([self.target[0].trim().parse().ok()?, self.target[1].trim().parse().ok()?])
    }
}

impl Draft {
    fn read(&self) -> Option<SectionRule> {
        let stations = if self.all { None } else { Some([parse_station(&self.start)?, parse_station(&self.end)?]) };
        let mut rule = SectionRule {
            number: self.number.trim().parse().ok()?,
            from: if self.crossfall_only { 0 } else { self.source.trim().parse().ok()? },
            from_layer: self.source_layer.clone().filter(|_| !self.crossfall_only),
            from_reference: self.from_reference.filter(|_| !self.crossfall_only),
            stations,
            offset: 0.0,
            source_normal: false,
            height: 0.0,
            crossfall: [0.0; 2],
            crossfall_stations: None,
            crossfall_only: self.crossfall_only,
            edges: Vec::new(),
            edge_reference: None,
            max_width: None,
            end_width: None,
            extension: None,
            connection: None,
            construction: None,
            offset_mode: self.kind.offset_mode(),
            helper: self.helper && !self.crossfall_only,
        };
        if let Some(form) = &self.form {
            rule.construction = Some(form.read(self.connection.as_ref().and_then(|connection| connection.end.as_ref()))?);
            return Some(rule);
        }
        if let Some(connection) = &self.connection {
            rule.connection = connection.end.clone();
            return rule.connection.is_some().then_some(rule);
        }
        if self.crossfall_only {
            let start = decimal(&self.start_grade)?;
            rule.crossfall = [start, optional_decimal(&self.end_grade, start)?];
            return Some(rule);
        }
        if let Some(extension) = &self.extension {
            let (through, grade) = if extension.follow_segment {
                (Some(extension.through.trim().parse().ok()?), None)
            } else {
                (None, Some(decimal(&extension.grade)?))
            };
            rule.extension = Some(SectionExtension {
                through,
                grade,
                target: if extension.whole_layer { None } else { Some(extension.primary_target()?) },
                target_layer: extension.target_layer.clone(),
                target_side: if extension.whole_layer { Some(extension.target_side?) } else { None },
                alternative_targets: if extension.whole_layer { Vec::new() } else { extension.alternative_targets.clone() },
            });
        } else {
            let start_grade = optional_decimal(&self.start_grade, 0.0)?;
            rule.offset = optional_decimal(&self.offset, 0.0)?;
            rule.height = optional_decimal(&self.height, 0.0)?;
            rule.crossfall = [start_grade, optional_decimal(&self.end_grade, start_grade)?];
            if self.limit_crossfall {
                rule.crossfall_stations = Some([parse_station(&self.crossfall_start)?, parse_station(&self.crossfall_end)?]);
            }
            rule.edges.clone_from(&self.edges);
            rule.edge_reference = self.edge_reference;
            rule.source_normal = self.source_normal && self.edge_reference.is_none() && self.edges.is_empty();
            if self.edge_reference.is_none() && self.edges.is_empty() && !self.end_width.trim().is_empty() {
                rule.end_width = Some(decimal(&self.end_width)?);
            }
            if self.edge_reference.is_some() && !self.max_width.trim().is_empty() {
                rule.max_width = Some(decimal(&self.max_width)?);
            }
        }
        Some(rule)
    }

    fn from_rule(index: usize, rule: &SectionRule) -> Self {
        let [start, end] = rule.stations.unwrap_or_default().map(|v| v.to_string());
        let [crossfall_start, crossfall_end] = rule.crossfall_stations.map(|range| range.map(|v| v.to_string())).unwrap_or_default();
        let (form, end_source) = rule.construction.as_ref().map(ConstructionForm::edit).map_or((None, None), |(form, end)| (Some(form), end));
        Self {
            focus_number: true,
            number: rule.number.to_string(),
            source: rule.from.to_string(),
            source_layer: rule.from_layer.clone(),
            from_reference: rule.from_reference,
            all: rule.stations.is_none(),
            start,
            end,
            offset: rule.offset.to_string(),
            source_normal: rule.source_normal,
            height: rule.height.to_string(),
            start_grade: rule.crossfall[0].to_string(),
            end_grade: rule.crossfall[1].to_string(),
            crossfall_only: rule.crossfall_only,
            limit_crossfall: rule.crossfall_stations.is_some(),
            crossfall_start,
            crossfall_end,
            edges: rule.edges.clone(),
            edge_reference: rule.edge_reference,
            max_width: rule.max_width.map_or_else(String::new, |width| width.to_string()),
            end_width: rule.end_width.map_or_else(String::new, |width| width.to_string()),
            station_pick: None,
            extension: rule.extension.as_ref().map(|extension| ExtensionDraft {
                follow_segment: extension.through.is_some(),
                grade: extension.grade.map_or_else(String::new, |grade| grade.to_string()),
                through: extension.through.map_or_else(String::new, |number| number.to_string()),
                target: extension.target.map(|points| points.map(|number| number.to_string())).unwrap_or_default(),
                target_layer: extension.target_layer.clone(),
                alternative_targets: extension.alternative_targets.clone(),
                whole_layer: extension.target_side.is_some(),
                target_side: extension.target_side,
                ..Default::default()
            }),
            form,
            kind: InstructionKind::from_offset_mode(rule.offset_mode),
            connection: end_source.or_else(|| {
                rule.connection.as_ref().map(|end| ConnectionDraft { end_number: end.number, end: Some(end.clone()), pick_first: false })
            }),
            helper: rule.helper,
            editing: Some(index),
        }
    }

    fn pick_point(&mut self, layer: Option<&str>, number: u32) {
        if self.pick_connection_end(number, layer, None) {
            return;
        }
        self.source = number.to_string();
        self.source_layer = layer.map(str::to_owned);
        self.from_reference = None;
        if let Some(extension) = &mut self.extension
            && !extension.follow_segment
        {
            extension.pick = (!extension.whole_layer).then_some(SegmentPick::TargetFromPoint);
            extension.error = None;
        }
    }

    fn pick_reference(&mut self, number: u32, point: ReferencePoint) {
        if self.pick_connection_end(number, None, Some(point)) {
            return;
        }
        self.pick_point(None, number);
        self.from_reference = Some(point);
    }

    fn pick_connection_end(&mut self, number: u32, layer: Option<&str>, reference: Option<ReferencePoint>) -> bool {
        let Some(connection) = &mut self.connection else { return false };
        if connection.pick_first {
            self.source = number.to_string();
            self.source_layer = layer.map(str::to_owned);
            self.from_reference = reference;
            connection.pick_first = false;
        } else {
            connection.end = Some(SectionConnection {
                number: connection.end_number,
                from: number,
                from_layer: layer.map(str::to_owned),
                from_reference: reference,
            });
        }
        true
    }

    fn connection_guide(&self, layers: &[SectionLayer], active: usize, references: &[SectionReference]) -> Option<[Vec2; 2]> {
        if self.form.is_some() {
            return None;
        }
        let end = self.connection.as_ref()?.end.as_ref()?;
        let start = self.source_position(layers, active, references)?;
        let last = if let Some(part) = end.from_reference {
            references.iter().find(|hit| hit.number == end.from)?.point(part)?
        } else {
            let row = match end.from_layer.as_deref() {
                Some(name) => layers.iter().find(|layer| layer.name == name)?,
                None => layers.get(active)?,
            };
            row.nodes.iter().find(|node| node.number == end.from)?.point()
        };
        Some([start, last])
    }

    fn selected_reference(&self) -> Option<(u32, ReferencePoint)> {
        Some((self.source.trim().parse().ok()?, self.from_reference?))
    }

    fn select_width_reference(&mut self, number: u32) {
        if self.edge_reference != Some(number) {
            self.edge_reference = Some(number);
            self.edges.clear();
            self.offset.clear();
        }
    }

    fn pick_segment(&mut self, picked: Segment, segments: &[Segment], layers: &[SectionLayer], active: usize) {
        let Some(extension) = &mut self.extension else { return };
        let Some(pick) = extension.pick else { return };
        let name = |id: SegmentId| (id.layer != active).then(|| layers[id.layer].name.clone());
        if matches!(pick, SegmentPick::AlternativeTarget) {
            let target = SectionExtensionTarget { points: picked.id.numbers, layer: name(picked.id) };
            if (target.layer == extension.target_layer && extension.primary_target().is_some_and(|points| picked.id.matches(points)))
                || extension.alternative_targets.iter().any(|existing| existing.layer == target.layer && picked.id.matches(existing.points))
            {
                extension.error = Some("This target segment is already in the list.");
                return;
            }
            extension.alternative_targets.push(target);
            extension.pick = None;
            extension.error = None;
            return;
        }
        if matches!(pick, SegmentPick::TargetFromPoint) {
            extension.target = picked.id.numbers.map(|number| number.to_string());
            extension.target_layer = name(picked.id);
            extension.pick = None;
            extension.error = None;
            return;
        }
        let SegmentPick::Target(source) = pick else {
            extension.pick = Some(SegmentPick::Target(picked.id));
            extension.error = None;
            return;
        };
        let Some(source) = segments.iter().find(|segment| segment.id == source) else {
            extension.pick = Some(SegmentPick::Source);
            extension.error = Some("The source segment is unavailable at this station. Pick it again.");
            return;
        };
        let Some((direction, _)) = source.continuation_to(picked) else {
            extension.error = Some("The source does not reach that segment beyond either endpoint. Pick another target.");
            return;
        };
        [self.source, extension.through] = direction.map(|number| number.to_string());
        self.source_layer = name(source.id);
        extension.target = picked.id.numbers.map(|number| number.to_string());
        extension.target_layer = name(picked.id);
        extension.pick = None;
        extension.error = None;
    }

    fn selected_segments(&self, segments: &[Segment], layers: &[SectionLayer], active: usize, target: Option<Segment>) -> Option<[Segment; 2]> {
        let extension = self.extension.as_ref()?;
        if !extension.follow_segment {
            return None;
        }
        let first = self.source.trim().parse::<u32>().ok()?;
        let second = extension.through.trim().parse::<u32>().ok()?;
        let source = find_segment(segments, layers, active, self.source_layer.as_deref(), [first, second])?.oriented(first);
        Some([source, target?])
    }

    fn target_segment(
        &self,
        layers: &[SectionLayer],
        active: usize,
        references: &[SectionReference],
        project: impl Fn(f64, f64) -> Pos2,
    ) -> Option<Segment> {
        let extension = self.extension.as_ref().filter(|extension| !extension.whole_layer)?;
        let at = |name: Option<&str>, points| {
            let layer = match name {
                Some(name) => layers.iter().position(|layer| layer.name.eq_ignore_ascii_case(name))?,
                None => active,
            };
            section_segment(layers, layer, points, &project)
        };
        let primary = at(extension.target_layer.as_deref(), extension.primary_target()?);
        if extension.alternative_targets.is_empty() {
            return primary;
        }
        primary
            .into_iter()
            .chain(extension.alternative_targets.iter().filter_map(|target| at(target.layer.as_deref(), target.points)))
            .find(|&target| {
                if extension.follow_segment {
                    let source = self.source.trim().parse::<u32>().ok().zip(extension.through.trim().parse::<u32>().ok());
                    source
                        .and_then(|(first, last)| at(self.source_layer.as_deref(), [first, last]).map(|segment| segment.oriented(first)))
                        .and_then(|source| source.hit(target))
                        .is_some()
                } else {
                    self.grade_guide(layers, active, references, target).is_some()
                }
            })
            .or(primary)
    }

    fn pick_helper(
        &mut self,
        picked: (usize, u32),
        layers: &[SectionLayer],
        segments: &[Segment],
        active: usize,
        project: impl Fn(f64, f64) -> Pos2,
    ) {
        let Some(extension) = &mut self.extension else { return };
        let (picked_layer, picked_number) = picked;
        let Some(HelperPick::Second { layer, number }) = extension.helper_pick else {
            extension.helper_pick = Some(HelperPick::Second { layer: picked_layer, number: picked_number });
            extension.error = None;
            return;
        };
        if picked_layer != layer || picked_number == number {
            extension.error = Some("Choose a different helper point on the same layer.");
            return;
        }
        let Some(target) = section_segment(layers, layer, [number, picked_number], project) else {
            extension.helper_pick = Some(HelperPick::First);
            extension.error = Some("The first helper point is unavailable at this station. Pick it again.");
            return;
        };
        self.pick_segment(target, segments, layers, active);
        if let Some(extension) = &mut self.extension
            && matches!(extension.pick, None | Some(SegmentPick::Source))
        {
            extension.helper_pick = None;
        }
    }

    fn source_position(&self, layers: &[SectionLayer], active: usize, references: &[SectionReference]) -> Option<Vec2> {
        let number = self.source.trim().parse::<u32>().ok()?;
        if let Some(part) = self.from_reference {
            return references.iter().find(|reference| reference.number == number)?.point(part);
        }
        let layer = match &self.source_layer {
            Some(name) => layers.iter().find(|layer| &layer.name == name)?,
            None => layers.get(active)?,
        };
        Some(layer.nodes.iter().find(|point| point.number == number)?.point())
    }

    fn reference_side(&self, section: &Section, layer: usize) -> Option<f64> {
        let source = self.source_position(&section.layers, layer, &section.references)?;
        let number = self.edge_reference?;
        let target = section.references.iter().find(|hit| hit.number == number)?;
        let offset = target.line.x - source.x;
        (offset.abs() > 1e-8).then(|| offset.signum())
    }

    fn grade_guide(&self, layers: &[SectionLayer], active: usize, references: &[SectionReference], target: Segment) -> Option<(Segment, Vec2, Vec2)> {
        let extension = self.extension.as_ref().filter(|extension| !extension.follow_segment)?;
        let start = self.source_position(layers, active, references)?;
        let grade = decimal(&extension.grade)?;
        Some((target, start, target.hit_at_grade(start, grade)?))
    }

    fn layer_guide(&self, layers: &[SectionLayer], active: usize, references: &[SectionReference], segments: &[Segment]) -> Option<(Vec2, Vec2)> {
        let extension = self.extension.as_ref().filter(|extension| extension.whole_layer)?;
        let layer = layers.iter().position(|layer| layer.name.eq_ignore_ascii_case(extension.target_layer.as_deref().unwrap_or_default()))?;
        let start = self.source_position(layers, active, references)?;
        let targets = segments.iter().copied().filter(|segment| segment.id.layer == layer).map(Segment::points);
        Some((start, section_layer_grade_hit(start, decimal(&extension.grade)?, extension.target_side?, targets)?))
    }

    fn segment_pick(&self) -> Option<SegmentPick> {
        self.extension.as_ref()?.pick
    }

    fn points_are_selectable(&self) -> bool {
        !self.crossfall_only
            && self
                .extension
                .as_ref()
                .is_none_or(|extension| !extension.follow_segment && extension.pick.is_none() && extension.helper_pick.is_none())
    }

    fn helper_pick(&self) -> Option<HelperPick> {
        self.extension.as_ref()?.helper_pick
    }

    fn references(&self, layer: Option<&str>, number: u32) -> bool {
        let matches = |input: &str| input.trim().parse::<u32>().ok() == Some(number);
        if self.from_reference.is_none()
            && self.source_layer.as_deref() == layer
            && (matches(&self.source) || self.extension.as_ref().is_some_and(|extension| extension.follow_segment && matches(&extension.through)))
        {
            return true;
        }
        if self
            .connection
            .as_ref()
            .and_then(|connection| connection.end.as_ref())
            .is_some_and(|end| end.from_reference.is_none() && end.from_layer.as_deref() == layer && end.from == number)
        {
            return true;
        }
        self.extension.as_ref().is_some_and(|extension| {
            !extension.whole_layer
                && ((extension.target_layer.as_deref() == layer && extension.target.iter().any(|number| matches(number)))
                    || extension.alternative_targets.iter().any(|target| target.layer.as_deref() == layer && target.points.contains(&number)))
        })
    }
}

fn section_segment(layers: &[SectionLayer], layer: usize, [first, last]: [u32; 2], project: impl Fn(f64, f64) -> Pos2) -> Option<Segment> {
    let nodes = &layers.get(layer)?.nodes;
    let find = |number| nodes.iter().copied().find(|node| node.number == number);
    Some(Segment::from_nodes(layer, [find(first)?, find(last)?], project))
}

fn find_segment(segments: &[Segment], layers: &[SectionLayer], active: usize, layer: Option<&str>, numbers: [u32; 2]) -> Option<Segment> {
    segments.iter().copied().find(|segment| {
        let name = (segment.id.layer != active).then(|| layers[segment.id.layer].name.as_str());
        name == layer && segment.id.matches(numbers)
    })
}

impl Editor {
    pub(super) fn layers(&mut self, ui: &mut egui::Ui, design: &mut Design, message: &mut Option<String>) {
        self.layer = self.layer.min(design.layers.len());
        let adding = ui
            .horizontal_wrapped(|ui| {
                let caption = ui.label(t("Layer"));
                let previous = self.layer;
                let combo = egui::ComboBox::from_id_salt("road-layer")
                    .selected_text(layer_name(self.selected_layer(design)))
                    .show_ui(ui, |ui| {
                        for (index, name) in std::iter::once("Top").chain(design.layers.iter().map(|layer| layer.name.as_str())).enumerate() {
                            ui.selectable_value(&mut self.layer, index, layer_name(name));
                        }
                    })
                    .response
                    .labelled_by(caption.id);
                record_widget(ui, &combo, t("Layer"), "combobox", None);
                if self.layer != previous {
                    *message = None;
                }
                if design.layers.len() > 1 {
                    if navigation_button(ui, Icon::ChevronUp, "Move Layer Up", self.layer > 1) {
                        self.move_layer(design, self.layer - 1, message);
                    }
                    if navigation_button(ui, Icon::ChevronDown, "Move Layer Down", self.layer > 0 && self.layer < design.layers.len()) {
                        self.move_layer(design, self.layer + 1, message);
                    }
                }
                self.new_layer.is_none() && choose_button(ui, "Add Layer")
            })
            .inner;
        if adding {
            self.new_layer = Some(String::new());
        }
        if let Some(name) = &mut self.new_layer {
            let (create, cancel) = ui
                .horizontal_wrapped(|ui| {
                    let input = field(ui, "Layer Name", name);
                    if adding {
                        input.request_focus();
                    }
                    let create = choose_button(ui, "Create Layer") || (input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                    (create, choose_button(ui, "Cancel"))
                })
                .inner;
            if create {
                let name = name.trim();
                if !cadcraft_doc::road::valid_name(name)
                    || name.eq_ignore_ascii_case("Top")
                    || design.layers.iter().any(|layer| layer.name.eq_ignore_ascii_case(name))
                {
                    *message = Some(t("Enter a valid and unique layer name.").into());
                } else if design.layers.len() == cadcraft_doc::road::MAX_LAYERS {
                    *message = Some(t("The road has reached its layer limit.").into());
                } else {
                    design.layers.push(ConstructionLayer {
                        name: name.into(),
                        thickness: 0.0,
                        template: Template { inherit: false, rules: Vec::new() },
                    });
                    self.layer = design.layers.len();
                    self.new_layer = None;
                    *message = None;
                }
            } else if cancel {
                self.new_layer = None;
                *message = None;
            }
        }
    }

    fn move_layer(&mut self, design: &mut Design, destination: usize, message: &mut Option<String>) {
        let mut moved = design.clone();
        moved.layers.swap(self.layer - 1, destination - 1);
        let names =
            |design: &Design| std::iter::once("Top".to_owned()).chain(design.layers.iter().map(|layer| layer.name.clone())).collect::<Vec<_>>();
        let before = names(design);
        let after = names(&moved);
        for (index, layer) in moved.layers.iter().enumerate() {
            let name = &layer.name;
            let position = index + 1;
            if layer.template.inherit && before.iter().position(|old| old == name).is_some_and(|old| before[old - 1] != after[index]) {
                *message = Some(crate::tf!("Cannot move the layer because {name} would inherit from a different layer.", name = name));
                return;
            }
            for rule in &layer.template.rules {
                let targets = rule.extension.iter().flat_map(|extension| {
                    extension
                        .target_layer
                        .as_deref()
                        .into_iter()
                        .chain(extension.alternative_targets.iter().filter_map(|target| target.layer.as_deref()))
                });
                let end_source = rule.connection.as_ref().and_then(|end| end.from_layer.as_deref());
                let construction_source = match &rule.construction {
                    Some(SectionConstruction::CatchSlope { target_layer, .. }) => Some(target_layer.as_str()),
                    Some(SectionConstruction::IntersectSlopes { other_layer, .. }) => other_layer.as_deref(),
                    _ => None,
                };
                for dependency in rule.from_layer.as_deref().into_iter().chain(end_source).chain(construction_source).chain(targets) {
                    if !after[..position].iter().any(|earlier| earlier.eq_ignore_ascii_case(dependency)) {
                        *message = Some(crate::tf!(
                            "Cannot move the layer because line {line} on {name} needs {dependency} above it.",
                            line = rule.number,
                            name = name,
                            dependency = dependency
                        ));
                        return;
                    }
                }
            }
        }
        design.layers = moved.layers;
        let source_draft = self.drafts.remove(&self.layer);
        if let Some(other) = self.drafts.remove(&destination) {
            self.drafts.insert(self.layer, other);
        }
        if let Some(draft) = source_draft {
            self.drafts.insert(destination, draft);
        }
        self.layer = destination;
        *message = None;
    }

    pub(super) fn selected_layer<'a>(&self, design: &'a Design) -> &'a str {
        self.layer.checked_sub(1).and_then(|i| design.layers.get(i)).map_or("Top", |layer| &layer.name)
    }

    pub(super) fn reference_controls(
        &mut self,
        app: &CadApp,
        ui: &mut egui::Ui,
        design: &mut Design,
        selection: &[String],
        message: &mut Option<String>,
    ) {
        self.references.show(app, ui, design, selection, message);
    }

    pub(super) fn graph(&mut self, app: &mut CadApp, ui: &mut egui::Ui, design: &Design) {
        if self.axis != design.axis {
            self.axis.clone_from(&design.axis);
            self.station = design.range[0].to_string();
            self.cache = None;
            self.view.reset_zoom();
        }
        ui.strong(t("Cross Section"));
        if design.axis.is_empty() {
            ui.label(t("Choose a centerline to see the cross section."));
            return;
        }
        let [from, to] = design.range;
        ui.horizontal_wrapped(|ui| {
            field(ui, "Section Station", &mut self.station);
            if from >= to {
                return;
            }
            let station = parse_station(&self.station);
            let mut position = station.unwrap_or(from).clamp(from, to);
            let previous = navigation_button(ui, Icon::ChevronLeft, "Previous Section", position > from);
            let label = t("Section Position");
            let slider = ui.add(egui::Slider::new(&mut position, from..=to).show_value(false).max_decimals(3));
            slider.widget_info(|| egui::WidgetInfo::slider(slider.enabled(), position, label));
            record_widget(ui, &slider, label, "slider", None);
            let next = navigation_button(ui, Icon::ChevronRight, "Next Section", position < to);
            if previous {
                self.station = (position - design.interval).max(from).to_string();
            } else if next {
                self.station = (position + design.interval).min(to).to_string();
            } else if slider.changed() {
                self.station = position.to_string();
            }
            self.view.controls(ui);
            let label = t("Show Elevations");
            let show = ui.checkbox(&mut self.show_elevations, label);
            record_widget(ui, &show, label, "checkbox", Some(self.show_elevations));
            self.view.reference_control(ui);
            self.view.vertical_scale_control(ui);
        });
        let Some(station) = parse_station(&self.station) else {
            ui.label(t("Enter a station number."));
            return;
        };
        let revision = app.session.state().map_or(0, |s| s.revision);
        let params = json!({"station":station, "design":design});
        if self.cache.as_ref().is_none_or(|p| p.params != params || p.revision != revision) {
            // A draft can be incomplete while typing; query without sending every validation error to command history.
            let section = app
                .session
                .execute("tin.road.section", &params)
                .map_err(|e| e.to_string())
                .and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string()));
            self.cache = Some(Preview { revision, params, section });
            ui.ctx().request_repaint();
        }
        if let Some(cache) = &self.cache {
            match &cache.section {
                Ok(section) => {
                    let active = self.layer;
                    if let Some(visible) = section.layers.get(..=active) {
                        let draft = self.drafts.get_mut(&active);
                        let targets = if draft.as_ref().is_some_and(|draft| draft.crossfall_only) {
                            crossfall_targets(design, active, &visible[active])
                        } else {
                            BTreeMap::new()
                        };
                        graph(ui, section, active, draft, &mut self.view, self.show_elevations, &targets);
                        for layer in visible.iter().filter(|layer| !layer.missed_extensions.is_empty()) {
                            let numbers = layer.missed_extensions.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
                            let name = layer_name(&layer.name);
                            let status = ui.label(crate::tf!(
                                "Lines {numbers} on {name} do not reach their targets at this station.",
                                numbers = numbers,
                                name = name
                            ));
                            ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
                            for conflict in &layer.extension_conflicts {
                                ui.label(crate::tf!(
                                    "Line {line} starts at point {source} at elevation {start}. {target} has elevation {end} there.",
                                    line = conflict.line,
                                    source = conflict.source,
                                    start = format!("{:.3}", conflict.source_elevation),
                                    target = layer_name(&conflict.target),
                                    end = format!("{:.3}", conflict.target_elevation)
                                ));
                            }
                        }
                        for layer in visible.iter().filter(|layer| !layer.skipped_extensions.is_empty()) {
                            let status = ui.label(crate::tf!(
                                "Lines {numbers} on {name} pause here because their target segments are outside their active ranges.",
                                numbers = layer.skipped_extensions.iter().map(u32::to_string).collect::<Vec<_>>().join(", "),
                                name = layer_name(&layer.name)
                            ));
                            ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
                        }
                        let numbers = visible[active]
                            .clipped
                            .iter()
                            .filter(|number| {
                                !visible[active].missed_extensions.contains(number) && !visible[active].skipped_extensions.contains(number)
                            })
                            .map(u32::to_string)
                            .collect::<Vec<_>>()
                            .join(", ");
                        if !numbers.is_empty() {
                            ui.label(crate::tf!("Source geometry is unavailable at this station for lines {numbers}.", numbers = numbers));
                        }
                    }
                }
                Err(message) => {
                    ui.label(message);
                }
            }
        }
    }

    pub(super) fn marker(&self) -> Option<(f64, [Vec3; 2])> {
        let station = parse_station(&self.station)?;
        let section = self.cache.as_ref()?.section.as_ref().ok()?;
        let [min, max] = section
            .layers
            .iter()
            .take(self.layer + 1)
            .flat_map(|layer| &layer.nodes)
            .filter(|node| !node.helper)
            .fold([0.0_f64; 2], |[min, max], node| [min.min(node.offset), max.max(node.offset)]);
        let margin = ((max - min) * 0.12).max(2.0);
        Some((station, [min - margin, max + margin].map(|offset| section.origin + section.right * offset)))
    }

    pub(super) fn layer_index(&self) -> usize {
        self.layer
    }

    pub(super) fn is_editing(&self) -> bool {
        self.drafts.contains_key(&self.layer)
    }

    pub(super) fn picking_station(&self) -> bool {
        self.drafts.get(&self.layer).is_some_and(|draft| draft.station_pick.is_some())
    }

    pub(super) fn cancel_station_pick(&mut self) {
        if let Some(draft) = self.drafts.get_mut(&self.layer) {
            draft.station_pick = None;
        }
    }

    pub(super) fn pick_station(&mut self, station: f64, [from, to]: [f64; 2]) -> Result<(), &'static str> {
        let Some(draft) = self.drafts.get_mut(&self.layer) else { return Ok(()) };
        let Some(endpoint) = draft.station_pick else { return Ok(()) };
        let (start, end) =
            if draft.all { (from, to) } else { (parse_station(&draft.start).unwrap_or(from), parse_station(&draft.end).unwrap_or(to)) };
        let [start, end] = match endpoint {
            StationEndpoint::Start if station.is_finite() && station < end => [station, end],
            StationEndpoint::End if station.is_finite() && start < station => [start, station],
            StationEndpoint::Start => return Err("Pick a start station before the end station."),
            StationEndpoint::End => return Err("Pick an end station after the start station."),
        };
        draft.all = false;
        draft.start = start.to_string();
        draft.end = end.to_string();
        draft.station_pick = None;
        self.station = station.to_string();
        Ok(())
    }

    pub(super) fn instruction_list(&mut self, ui: &mut egui::Ui, design: &mut Design, message: &mut Option<String>) {
        let layer = self.layer;
        let template = if layer == 0 { &design.top } else { &design.layers[layer - 1].template };
        let active = self
            .cache
            .as_ref()
            .and_then(|cache| cache.section.as_ref().ok())
            .and_then(|section| section.layers.get(layer))
            .map(|layer| layer.active_rules.as_slice())
            .unwrap_or_default();
        let mut remove = None;
        let editing = self.drafts.get(&layer);
        let mut edit = None;
        for (index, rule) in template.rules.iter().enumerate() {
            ui.push_id(("instruction", layer, index), |ui| {
                let current = active.contains(&index);
                let mut frame = egui::Frame::new().inner_margin(4.0);
                if current {
                    let tokens = Tokens::get();
                    frame = frame.fill(tokens.list_row).stroke(Stroke::new(1.0, tokens.accent)).corner_radius(4.0);
                }
                frame.show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        let range = rule.stations.map_or_else(|| t("Whole Road").to_owned(), |[from, to]| format!("{from:.3} – {to:.3}"));
                        ui.label(instruction_label(rule, &range));
                        if current {
                            ui.strong(t("Active at this station"));
                        }
                        if editing.is_some_and(|draft| draft.editing == Some(index)) {
                            ui.label(t("Editing"));
                        }
                        if editing.is_none() {
                            if choose_button(ui, "Edit Instruction") {
                                edit = Some(Draft::from_rule(index, rule));
                            } else if !rule.crossfall_only
                                && !rule.helper
                                && rule.extension.is_none()
                                && rule.connection.is_none()
                                && rule.construction.is_none()
                                && let Some([_, end]) = rule.stations.filter(|range| range[1] < design.range[1])
                                && choose_button(ui, "Continue from End Station")
                            {
                                let mut next = Draft::from_rule(index, rule);
                                next.editing = None;
                                next.all = false;
                                next.start = end.to_string();
                                next.end = design.range[1].to_string();
                                next.limit_crossfall = false;
                                next.max_width.clear();
                                if let Some(width) = rule.end_width {
                                    next.offset = width.copysign(rule.offset).to_string();
                                    next.end_width.clear();
                                }
                                next.start_grade.clone_from(&next.end_grade);
                                edit = Some(next);
                            } else if choose_button(ui, "Remove Instruction") {
                                remove = Some(index);
                            }
                        }
                    });
                });
                ui.separator();
            });
        }
        if let Some(index) = remove {
            template_mut(design, layer).rules.remove(index);
            *message = None;
        }
        if let Some(draft) = edit {
            self.drafts.insert(layer, draft);
        }
    }

    pub(super) fn instruction_form(
        &mut self,
        ui: &mut egui::Ui,
        session: &mut cadcraft_engine::Session,
        design: &mut Design,
        selection: &[String],
        message: &mut Option<String>,
    ) {
        let layer = self.layer;
        let earlier: Vec<_> = std::iter::once("Top").chain(design.layers.iter().map(|layer| layer.name.as_str())).take(layer).collect();
        if let Some(draft) = self.drafts.get_mut(&layer) {
            let apply = ui
                .push_id(("instruction-form", layer), |ui| {
                    instruction_row(ui, draft, &earlier, design.range, &self.station, selection, &design.references)
                })
                .inner;
            if apply {
                self.apply_instruction(session, design, message);
            }
        }
        if self.is_editing() {
            if choose_button(ui, "Cancel Instruction") {
                self.drafts.remove(&layer);
                *message = None;
            }
        } else {
            InstructionKind::select(&mut self.new_kind, ui, layer > 0);
            if choose_button(ui, "Add Instruction") {
                self.start_instruction(design, self.new_kind, message);
            } else if choose_button(ui, "Connect Points") {
                self.start_instruction(design, InstructionKind::Connect, message);
            }
        }
    }

    fn start_instruction(&mut self, design: &Design, kind: InstructionKind, message: &mut Option<String>) {
        let number = next_line_number(design);
        let Some(extra) = number.checked_add(1) else {
            *message = Some(t("There are no available line numbers.").into());
            return;
        };
        let target = (self.layer > 0).then(|| if self.layer == 1 { "Top" } else { &design.layers[self.layer - 2].name });
        let mut draft = Draft {
            number: number.to_string(),
            source: design.centerline_number.to_string(),
            source_layer: (self.layer > 0).then(|| "Top".into()),
            all: true,
            focus_number: true,
            ..Default::default()
        };
        kind.start(&mut draft, extra, target);
        self.drafts.insert(self.layer, draft);
        *message = None;
    }

    fn apply_instruction(&mut self, session: &mut cadcraft_engine::Session, design: &mut Design, message: &mut Option<String>) {
        let layer = self.layer;
        let Some(draft) = self.drafts.get(&layer) else { return };
        if draft.extension.as_ref().is_some_and(|extension| matches!(extension.pick, Some(SegmentPick::AlternativeTarget))) {
            *message = Some(t("Select the alternative target segment or stop picking before applying.").into());
            return;
        }
        let Some(mut rule) = draft.read().filter(|rule| {
            rule.number > 0
                && (layer > 0 || rule.number != design.centerline_number)
                && (rule.from_layer.is_some() || rule.number != rule.from)
                && !design.references.iter().any(|reference| reference.number == rule.number)
                && rule.crossfall.iter().all(|grade| grade.abs() <= 100.0)
                && [rule.stations, rule.crossfall_stations].into_iter().flatten().all(|[a, b]| a < b && a >= design.range[0] && b <= design.range[1])
        }) else {
            let label = if draft.form.is_some() {
                "Complete the construction sources and dimensions."
            } else if draft.connection.is_some() {
                "Choose two points or elevation references in the cross section and check the station range."
            } else if draft.extension.is_some() {
                "Check the extension points, grade and station range."
            } else {
                "Check the line numbers, dimensions and station range."
            };
            *message = Some(t(label).into());
            return;
        };
        if let Some(SectionConstruction::CatchSlope { ditch: Some(ditch), .. }) = &mut rule.construction
            && ditch.number == 0
        {
            ditch.number = next_line_number(design);
        }
        if let Some(width) = rule.max_width {
            if width <= 0.0 || width > 1e12 {
                *message = Some(t("Enter a positive maximum width in drawing units.").into());
                return;
            }
            if rule.offset == 0.0 {
                let inferred =
                    self.cache.as_ref().and_then(|cache| cache.section.as_ref().ok()).and_then(|section| draft.reference_side(section, layer));
                let Some(side) = inferred else {
                    *message = Some(t("Set Edge Side to -1 for left or +1 for right to use a maximum width.").into());
                    return;
                };
                rule.offset = side;
            }
        }
        if rule.crossfall_only
            || rule.extension.is_some()
            || rule.connection.is_some()
            || rule.construction.is_some()
            || rule.from_layer.is_some()
            || rule.from_reference.is_some()
            || !rule.edges.is_empty()
            || rule.edge_reference.is_some()
            || rule.end_width.is_some()
        {
            let mut preview = design.clone();
            save_rule(template_mut(&mut preview, layer), draft.editing, rule.clone());
            let [from, to] = rule.stations.unwrap_or(design.range);
            let station = parse_station(&self.station).unwrap_or(from).clamp(from, to);
            if let Err(error) = session.execute("tin.road.section", &json!({"design":preview, "station":station})) {
                *message = Some(error.to_string());
                return;
            }
        }
        if let Some([from, _]) = rule.stations.or(rule.crossfall_stations) {
            self.station = from.to_string();
        }
        save_rule(template_mut(design, layer), draft.editing, rule);
        self.drafts.remove(&layer);
        *message = None;
    }
}

fn navigation_button(ui: &mut egui::Ui, icon: Icon, name: &'static str, enabled: bool) -> bool {
    ui.add_enabled_ui(enabled, |ui| icons::button(ui, icon, 24.0, name, false)).inner.clicked()
}

fn template_mut(design: &mut Design, layer: usize) -> &mut Template {
    if layer == 0 { &mut design.top } else { &mut design.layers[layer - 1].template }
}

fn design_rules(design: &Design) -> impl Iterator<Item = &SectionRule> {
    std::iter::once(&design.top).chain(design.layers.iter().map(|layer| &layer.template)).flat_map(|template| &template.rules)
}

fn next_line_number(design: &Design) -> u32 {
    let reserved = design.centerline_number + if design.top.inherit { 2 } else { 0 };
    design_rules(design)
        .flat_map(|rule| std::iter::once(rule.number).chain(rule.extra_output()))
        .chain(design.references.iter().map(|reference| reference.number))
        .fold(reserved, u32::max)
        .saturating_add(1)
}

fn save_rule(template: &mut Template, editing: Option<usize>, rule: SectionRule) {
    if let Some(current) = editing.and_then(|index| template.rules.get_mut(index)) {
        *current = rule;
    } else {
        template.rules.push(rule);
    }
}

fn instruction_label(rule: &SectionRule, range: &str) -> String {
    let n = rule.number;
    if let Some(end) = &rule.connection {
        return crate::tf!("Connect Points {first}–{last} · {range}", first = n, last = end.number, range = range);
    }
    if let Some(shape) = &rule.construction {
        return match shape {
            SectionConstruction::SlopeToHeight { .. } => crate::tf!("Line {n} · Slope to Height · {range}", n = n, range = range),
            SectionConstruction::IntersectSlopes { .. } => crate::tf!("Line {n} · Intersect Two Slopes · {range}", n = n, range = range),
            SectionConstruction::CatchSlope { .. } => crate::tf!("Line {n} · Cut or Fill Slope · {range}", n = n, range = range),
        };
    }
    let label = if rule.helper { crate::tf!("Helper Point {n}", n = n) } else { crate::tf!("Line {n}", n = n) };
    if rule.crossfall_only || rule.crossfall_stations.is_some() {
        let [start, end] = rule.crossfall;
        let scope = rule.crossfall_stations.map_or_else(|| range.to_owned(), |[from, to]| format!("{from:.3} – {to:.3}"));
        if rule.crossfall_only {
            return crate::tf!("{label} · Crossfall Only {start}% to {end}% · {scope}", label = label, start = start, end = end, scope = scope);
        }
        return crate::tf!(
            "{label} from {from} · {range} · Crossfall {start}% to {end}% at {scope}",
            label = label,
            from = rule.from,
            range = range,
            start = start,
            end = end,
            scope = scope
        );
    }
    if let Some(extension) = &rule.extension {
        if let (Some(layer), Some(side)) = (&extension.target_layer, extension.target_side) {
            let grade = extension.grade.unwrap_or_default();
            let side = side_label(side);
            return crate::tf!(
                "{label} · Extend {from} to {layer} at {grade}% · {side} · {range}",
                label = label,
                from = rule.from,
                layer = layer_name(layer),
                grade = grade,
                side = side,
                range = range
            );
        }
        let [first, last] = extension.target.unwrap_or_default();
        if !extension.alternative_targets.is_empty() {
            let mut targets = format!("{first}–{last}");
            for item in &extension.alternative_targets {
                let [a, b] = item.points;
                targets = crate::tf!("{earlier} or {next}", earlier = targets, next = format!("{a}–{b}"));
            }
            return if let Some(through) = extension.through {
                crate::tf!(
                    "{label} · Extend {from} through {through} to {targets} · {range}",
                    label = label,
                    from = rule.from,
                    through = through,
                    targets = targets,
                    range = range
                )
            } else {
                crate::tf!(
                    "{label} · Extend {from} to {targets} at {grade}% · {range}",
                    label = label,
                    from = rule.from,
                    targets = targets,
                    grade = extension.grade.unwrap_or_default(),
                    range = range
                )
            };
        }
        if let Some(through) = extension.through {
            crate::tf!(
                "{label} · Extend {from} through {through} to {first}–{last} · {range}",
                label = label,
                from = rule.from,
                through = through,
                first = first,
                last = last,
                range = range
            )
        } else {
            let grade = extension.grade.unwrap_or_default();
            crate::tf!(
                "{label} · Extend {from} to {first}–{last} at {grade}% · {range}",
                label = label,
                from = rule.from,
                first = first,
                last = last,
                grade = grade,
                range = range
            )
        }
    } else if let Some(number) = rule.edge_reference {
        if let Some(width) = rule.max_width {
            crate::tf!(
                "{label} from {from} to reference {number} · Max width {width} · {range}",
                label = label,
                from = rule.from,
                number = number,
                width = width,
                range = range
            )
        } else {
            crate::tf!("{label} from {from} to reference {number} · {range}", label = label, from = rule.from, number = number, range = range)
        }
    } else if let Some(width) = rule.end_width {
        crate::tf!(
            "{label} from {from} · Width {start} to {end} · {range}",
            label = label,
            from = rule.from,
            start = rule.offset.abs(),
            end = width,
            range = range
        )
    } else if let Some(point) = rule.from_reference {
        let point = references::part_label(point);
        crate::tf!("{label} from reference {from} · {point} · {range}", label = label, from = rule.from, point = point, range = range)
    } else {
        crate::tf!("{label} from {from} · {range}", label = label, from = rule.from, range = range)
    }
}

fn instruction_row(
    ui: &mut egui::Ui,
    draft: &mut Draft,
    earlier: &[&str],
    range: [f64; 2],
    station: &str,
    selection: &[String],
    lines: &[ReferenceLine],
) -> bool {
    if draft.form.is_some() {
        let number = field(ui, "Line Number", &mut draft.number);
        if std::mem::take(&mut draft.focus_number) {
            number.request_focus();
        }
        instruction_types::show(ui, draft, earlier, lines);
    } else if let Some(connection) = &mut draft.connection {
        ui.horizontal_wrapped(|ui| {
            ui.label(crate::tf!("Connect Points {first}–{last}", first = draft.number, last = connection.end_number));
            instruction_types::pick_pair(ui, connection);
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            let number = field(ui, "Line Number", &mut draft.number);
            if std::mem::take(&mut draft.focus_number) {
                number.request_focus();
            }
            if draft.kind != InstructionKind::General {
                return;
            }
            let label = t("Crossfall Only");
            let mode = ui.checkbox(&mut draft.crossfall_only, label);
            record_widget(ui, &mode, label, "checkbox", Some(draft.crossfall_only));
            if draft.crossfall_only {
                return;
            }
            let label = t("Helper Point");
            let helper = ui
                .checkbox(&mut draft.helper, label)
                .on_hover_text(t("Keep this point available to other instructions and leave it out of the surface."));
            record_widget(ui, &helper, label, "checkbox", Some(draft.helper));
            let mut extend = draft.extension.is_some();
            let label = t("Extend to Segment");
            let mode = ui.checkbox(&mut extend, label);
            record_widget(ui, &mode, label, "checkbox", Some(extend));
            if mode.changed() {
                draft.extension =
                    extend.then(|| ExtensionDraft { target_layer: earlier.first().map(|name| (*name).to_owned()), ..Default::default() });
                if extend {
                    draft.source.clear();
                    draft.source_layer = None;
                    draft.from_reference = None;
                }
            }
        });
        if draft.crossfall_only {
            ui.horizontal_wrapped(|ui| crossfall_fields(ui, draft));
        } else if draft.extension.is_some() {
            extension_fields(ui, draft, earlier, lines);
        } else {
            offset_fields(ui, draft, earlier, selection, lines);
        }
    }
    ui.horizontal_wrapped(|ui| {
        let all = ui.checkbox(&mut draft.all, t("Whole Road"));
        record_widget(ui, &all, t("Whole Road"), "checkbox", Some(draft.all));
        if !draft.all {
            if draft.start.is_empty() {
                draft.start = parse_station(station).unwrap_or(range[0]).to_string();
            }
            if draft.end.is_empty() {
                draft.end = range[1].to_string();
            }
            field(ui, "From Station", &mut draft.start);
            field(ui, "To Station", &mut draft.end);
        }
        if draft.station_pick.is_some() {
            if choose_button(ui, "Cancel Map Pick") {
                draft.station_pick = None;
            }
        } else if choose_button(ui, "Pick Start Station") {
            draft.station_pick = Some(StationEndpoint::Start);
        } else if choose_button(ui, "Pick End Station") {
            draft.station_pick = Some(StationEndpoint::End);
        }
    });
    if let Some(endpoint) = draft.station_pick {
        let status = ui.label(t(match endpoint {
            StationEndpoint::Start => "Pick the start station in the plan view.",
            StationEndpoint::End => "Pick the end station in the plan view.",
        }));
        ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
    }
    if !draft.crossfall_only
        && draft.extension.is_none()
        && draft.connection.is_none()
        && draft.form.is_none()
        && draft.kind != InstructionKind::OffsetHeight
    {
        ui.horizontal_wrapped(|ui| {
            let label = t("Limit Crossfall to Station Range");
            let limit = ui.checkbox(&mut draft.limit_crossfall, label);
            record_widget(ui, &limit, label, "checkbox", Some(draft.limit_crossfall));
            if draft.limit_crossfall {
                if draft.crossfall_start.is_empty() {
                    draft.crossfall_start = parse_station(station).unwrap_or(range[0]).to_string();
                }
                if draft.crossfall_end.is_empty() {
                    draft.crossfall_end = range[1].to_string();
                }
                field(ui, "Crossfall From Station", &mut draft.crossfall_start);
                field(ui, "Crossfall To Station", &mut draft.crossfall_end);
            }
        });
    }
    choose_button(ui, "Apply Section Instruction")
}

fn extension_fields(ui: &mut egui::Ui, draft: &mut Draft, earlier: &[&str], lines: &[ReferenceLine]) {
    let Some(extension) = &mut draft.extension else { return };
    ui.horizontal_wrapped(|ui| {
        let label = t("Follow Source Segment");
        let method = ui.checkbox(&mut extension.follow_segment, label);
        record_widget(ui, &method, label, "checkbox", Some(extension.follow_segment));
        if method.changed() {
            extension.pick = extension.follow_segment.then_some(SegmentPick::Source);
            extension.helper_pick = None;
            extension.error = None;
            if extension.follow_segment {
                draft.from_reference = None;
                extension.whole_layer = false;
            }
        }
        if !extension.follow_segment {
            field(ui, "Extension Grade (%)", &mut extension.grade)
                .on_hover_text(t("Positive rises away from the source. Negative falls away from it."));
        }
    });
    if !extension.follow_segment {
        source_fields(ui, draft, earlier, lines);
    }
    let Some(extension) = &mut draft.extension else { return };
    if !extension.follow_segment && !earlier.is_empty() {
        let label = t("Target Whole Layer");
        let mode = ui.checkbox(&mut extension.whole_layer, label);
        record_widget(ui, &mode, label, "checkbox", Some(extension.whole_layer));
        if mode.changed() {
            extension.pick = None;
            extension.helper_pick = None;
            extension.error = None;
            if extension.whole_layer && extension.target_layer.is_none() {
                extension.target_layer = earlier.last().map(|name| (*name).to_owned());
            }
        }
    }
    if extension.whole_layer {
        ui.horizontal_wrapped(|ui| {
            extension_layer_fields(ui, extension, earlier);
        });
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if let Some(helper) = extension.helper_pick {
            if choose_button(ui, "Stop Picking Helper Points") {
                extension.helper_pick = None;
                extension.error = None;
            } else {
                let message = match helper {
                    HelperPick::First => "Click the first helper point number in the cross section.",
                    HelperPick::Second { .. } => "Click the second helper point number on the same layer.",
                };
                let status = ui.label(t(extension.error.unwrap_or(message)));
                ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
            }
            return;
        }
        let can_pick_helpers = if extension.follow_segment {
            matches!(extension.pick, Some(SegmentPick::Target(_)))
        } else {
            draft.source.trim().parse::<u32>().is_ok()
        };
        if can_pick_helpers && choose_button(ui, "Pick Two Helper Points") {
            extension.helper_pick = Some(HelperPick::First);
            if !extension.follow_segment {
                extension.pick = Some(SegmentPick::TargetFromPoint);
            }
            extension.error = None;
            return;
        }
        if let Some(pick) = extension.pick {
            if choose_button(ui, "Stop Picking") {
                extension.pick = None;
                extension.error = None;
            } else {
                let message = match pick {
                    SegmentPick::Source => t("Click the segment to extend.").to_owned(),
                    SegmentPick::Target(source) => {
                        let [first, last] = source.numbers;
                        crate::tf!("Click the target segment for {first}–{last}.", first = first, last = last)
                    }
                    SegmentPick::TargetFromPoint => t("Click the target segment.").to_owned(),
                    SegmentPick::AlternativeTarget => t("Move to its station and select the alternative target segment.").to_owned(),
                };
                let status = ui.label(extension.error.map_or(message.as_str(), t));
                ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
            }
        } else if extension.follow_segment {
            if choose_button(ui, "Pick Segments") {
                extension.pick = Some(SegmentPick::Source);
                extension.error = None;
            }
        } else if !draft.source.trim().is_empty() {
            if choose_button(ui, "Pick Target Segment") {
                extension.pick = Some(SegmentPick::TargetFromPoint);
            }
        } else {
            ui.label(t("Click a starting point in the cross section."));
        }
        if extension.pick.is_none() && extension.target.iter().all(|number| !number.is_empty()) {
            ui.label(crate::tf!(
                "Target {layer} · {first}–{last}",
                layer = extension.target_layer.as_deref().map_or(t("This Layer"), layer_name),
                first = extension.target[0],
                last = extension.target[1]
            ));
        }
    });
    if extension.primary_target().is_some() && extension.pick.is_none() && extension.helper_pick.is_none() {
        let mut remove = None;
        for (index, target) in extension.alternative_targets.iter().enumerate() {
            ui.push_id(("alternative-target", index), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let [a, b] = target.points;
                    ui.label(crate::tf!(
                        "Then try {layer} · {a}–{b}",
                        layer = target.layer.as_deref().map_or(t("This Layer"), layer_name),
                        a = a,
                        b = b
                    ));
                    if choose_button(ui, "Remove Alternative Target") {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some(index) = remove {
            extension.alternative_targets.remove(index);
        }
        if choose_button(ui, "Add Alternative Target") {
            extension.pick = Some(SegmentPick::AlternativeTarget);
            extension.error = None;
        }
    }
    ui.collapsing(t("Point Numbers"), |ui| {
        if extension.follow_segment {
            ui.horizontal_wrapped(|ui| {
                layer_field(ui, "Direction Layer", &mut draft.source_layer, earlier);
                field(ui, EXTENSION_POINTS[0], &mut draft.source);
                field(ui, EXTENSION_POINTS[1], &mut extension.through);
            });
        }
        ui.horizontal_wrapped(|ui| {
            layer_field(ui, "Target Layer", &mut extension.target_layer, earlier);
            field(ui, EXTENSION_POINTS[2], &mut extension.target[0]);
            field(ui, EXTENSION_POINTS[3], &mut extension.target[1]);
        });
    });
}

fn side_label(side: ExtensionSide) -> &'static str {
    match side {
        ExtensionSide::Left => t("Left"),
        ExtensionSide::Right => t("Right"),
    }
}

fn extension_layer_fields(ui: &mut egui::Ui, extension: &mut ExtensionDraft, earlier: &[&str]) {
    let caption = ui.label(t("Target Layer"));
    let layer = egui::ComboBox::from_id_salt("extension-target-layer")
        .selected_text(extension.target_layer.as_deref().map_or(t("Choose a layer"), layer_name))
        .show_ui(ui, |ui| {
            for &name in earlier {
                ui.selectable_value(&mut extension.target_layer, Some(name.to_owned()), layer_name(name));
            }
        })
        .response
        .labelled_by(caption.id);
    record_widget(ui, &layer, t("Target Layer"), "combobox", None);
    let caption = ui.label(t("Extension Side"));
    let side = egui::ComboBox::from_id_salt("extension-side")
        .selected_text(extension.target_side.map_or(t("Choose a side"), side_label))
        .show_ui(ui, |ui| {
            for side in [ExtensionSide::Left, ExtensionSide::Right] {
                ui.selectable_value(&mut extension.target_side, Some(side), side_label(side));
            }
        })
        .response
        .labelled_by(caption.id);
    record_widget(ui, &side, t("Extension Side"), "combobox", None);
}

fn offset_fields(ui: &mut egui::Ui, draft: &mut Draft, earlier: &[&str], selection: &[String], lines: &[ReferenceLine]) {
    source_fields(ui, draft, earlier, lines);
    ui.horizontal_wrapped(|ui| {
        if draft.edges.is_empty() && draft.edge_reference.is_none() {
            field(ui, "Offset (− Left, + Right)", &mut draft.offset);
            let label = t("Perpendicular to Source Line");
            let response = ui.checkbox(&mut draft.source_normal, label).on_hover_text(t(
                "Measure width and crossfall from the source line at a right angle in plan. Very oblique sections may have no usable crossing.",
            ));
            record_widget(ui, &response, label, "checkbox", Some(draft.source_normal));
            field(ui, "End Width", &mut draft.end_width)
                .on_hover_text(t("Optional. Taper from the start offset to this width over the instruction's station range."));
        } else {
            field(ui, "Edge Side (Optional)", &mut draft.offset)
                .on_hover_text(t("Leave blank to use the edge's side. Negative is left and positive is right."));
        }
        if draft.edge_reference.is_some() {
            field(ui, "Maximum Width", &mut draft.max_width).on_hover_text(t(
                "Distance from the source point. Use this width when the reference has no crossing within it. Leave blank for no limit.",
            ));
        }
        if draft.kind != InstructionKind::OffsetSlope {
            field(ui, "Height Difference", &mut draft.height);
        }
        if draft.kind != InstructionKind::OffsetHeight {
            crossfall_fields(ui, draft);
        }
    });
    ui.horizontal_wrapped(|ui| {
        let label = t("Use Selected Edge Lines");
        let button = ui.add_enabled(!selection.is_empty(), egui::Button::new(label));
        record_widget(ui, &button, label, "button", None);
        if button.clicked() {
            draft.edges = selection.to_vec();
            draft.edge_reference = None;
        }
        if !draft.edges.is_empty() {
            ui.label(crate::tf!("{n} edge objects", n = draft.edges.len()));
        }
        if !lines.is_empty() {
            let label = t("Width Reference");
            let caption = ui.label(label);
            let response = egui::ComboBox::from_id_salt("width-reference")
                .selected_text(draft.edge_reference.map_or_else(|| t("Choose a Reference").into(), references::reference_label))
                .show_ui(ui, |ui| {
                    for line in lines {
                        if ui.selectable_label(draft.edge_reference == Some(line.number), references::reference_label(line.number)).clicked() {
                            draft.select_width_reference(line.number);
                        }
                    }
                })
                .response
                .labelled_by(caption.id);
            record_widget(ui, &response, label, "combobox", None);
        }
        if (!draft.edges.is_empty() || draft.edge_reference.is_some()) && choose_button(ui, "Use Fixed Offset") {
            draft.edges.clear();
            draft.edge_reference = None;
        }
    });
}

fn crossfall_fields(ui: &mut egui::Ui, draft: &mut Draft) {
    field(ui, "Start Crossfall (%)", &mut draft.start_grade);
    field(ui, "End Crossfall (%)", &mut draft.end_grade);
}

fn source_fields(ui: &mut egui::Ui, draft: &mut Draft, earlier: &[&str], lines: &[ReferenceLine]) {
    ui.horizontal_wrapped(|ui| {
        if let Some(line) = lines.first() {
            let mut from_reference = draft.from_reference.is_some();
            let label = t("Use Reference Point");
            let button = ui.checkbox(&mut from_reference, label);
            record_widget(ui, &button, label, "checkbox", Some(from_reference));
            if button.changed() {
                if from_reference {
                    draft.pick_reference(line.number, ReferencePoint::Line);
                } else {
                    draft.from_reference = None;
                    draft.source.clear();
                }
            }
        }
        if let Some(part) = &mut draft.from_reference {
            references::source(ui, &mut draft.source, part, lines);
        } else {
            field(ui, "From Point", &mut draft.source);
            layer_field(ui, "From Layer", &mut draft.source_layer, earlier);
        }
    });
}

fn layer_field(ui: &mut egui::Ui, name: &'static str, layer: &mut Option<String>, earlier: &[&str]) {
    if earlier.is_empty() {
        return;
    }
    let label = t(name);
    let caption = ui.label(label);
    let response = egui::ComboBox::from_id_salt(name)
        .selected_text(layer.as_deref().map_or(t("This Layer"), layer_name))
        .show_ui(ui, |ui| {
            ui.selectable_value(layer, None, t("This Layer"));
            for &name in earlier {
                ui.selectable_value(layer, Some(name.to_owned()), layer_name(name));
            }
        })
        .response
        .labelled_by(caption.id);
    record_widget(ui, &response, label, "combobox", None);
}

fn layer_name(name: &str) -> &str {
    if name == "Top" { t("Top") } else { name }
}

fn field(ui: &mut egui::Ui, name: &'static str, value: &mut String) -> egui::Response {
    let caption = ui.label(t(name));
    let field = ui.add(egui::TextEdit::singleline(value).desired_width(74.0)).labelled_by(caption.id);
    record_widget(ui, &field, t(name), "textbox", None);
    field
}

fn decimal(text: &str) -> Option<f64> {
    text.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

fn optional_decimal(text: &str, default: f64) -> Option<f64> {
    if text.trim().is_empty() { Some(default) } else { decimal(text) }
}

fn parse_station(text: &str) -> Option<f64> {
    if let Some((km, metres)) = text.split_once('+') {
        Some(decimal(km)? * 1000.0 + decimal(metres)?).filter(|v| v.is_finite())
    } else {
        decimal(text)
    }
}

fn crossfall_targets(design: &Design, active: usize, section: &SectionLayer) -> BTreeMap<u32, Option<u32>> {
    let template = if active == 0 { &design.top } else { &design.layers[active - 1].template };
    let geometry: BTreeMap<_, _> = section
        .active_rules
        .iter()
        .filter_map(|&index| template.rules.get(index))
        .filter(|rule| !rule.crossfall_only)
        .map(|rule| (rule.number, rule))
        .collect();
    section
        .nodes
        .iter()
        .filter_map(|node| {
            let rule = geometry.get(&node.number).filter(|rule| rule.extension.is_none())?;
            let source = (rule.from_layer.is_none() && rule.from_reference.is_none()).then_some(rule.from);
            Some((node.number, source))
        })
        .collect()
}

fn graph(
    ui: &mut egui::Ui,
    section: &Section,
    active: usize,
    draft: Option<&mut Draft>,
    view: &mut SectionView,
    show_elevations: bool,
    crossfall_targets: &BTreeMap<u32, Option<u32>>,
) {
    let layers = &section.layers[..=active];
    let displayed: Vec<_> = section
        .references
        .iter()
        .copied()
        .filter(|reference| view.reference_distance == 0.0 || reference.line.x.abs() <= view.reference_distance)
        .collect();
    let references = displayed.as_slice();
    let hidden = section.references.len() - references.len();
    if hidden > 0 {
        let status = ui.label(crate::tf!("References beyond display distance: {count}", count = hidden));
        ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
    }
    let (mut draft, mut crossfall) = match draft {
        Some(draft) if draft.crossfall_only => (None, Some(&mut draft.number)),
        other => (other, None),
    };
    let tokens = Tokens::get();
    let pick = draft.as_deref().and_then(Draft::segment_pick);
    let picking_helpers = draft.as_deref().and_then(Draft::helper_pick).is_some();
    let segment_pick = pick.filter(|_| !picking_helpers);
    let sense = if segment_pick.is_some() || crossfall.is_some() { egui::Sense::click_and_drag() } else { egui::Sense::drag() };
    let available = ui.available_height();
    let height = if available.is_finite() { (available * 0.65).max(96.0) } else { 200.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width().max(230.0), height), sense);
    let points = || layers.iter().flat_map(|l| &l.nodes);
    let inner = rect.shrink2(vec2(29.0, 26.0));
    view.pointer(ui, &response, inner);
    let ref_bounds = references.iter().filter(|reference| !reference.plan_only).flat_map(|reference| {
        reference.circle().map_or([reference.line; 2], |(center, radius)| {
            let delta = Vec2::new(radius, radius);
            [center - delta, center + delta]
        })
    });
    let mut bounds = Bounds2::from_points(points().map(|node| Vec2::new(node.offset, node.elevation)).chain(ref_bounds));
    for reference in references.iter().filter(|reference| reference.plan_only) {
        bounds.min.x = bounds.min.x.min(reference.line.x);
        bounds.max.x = bounds.max.x.max(reference.line.x);
    }
    let center = bounds.center();
    let span = view.fitted_spans(bounds, inner, references.iter().any(|reference| reference.pipe.is_some()));
    let project = |x: f64, z: f64| -> Pos2 { view.project(vec2(((x - center.x) / span.x) as f32, -((z - center.y) / span.y) as f32), inner) };
    let segments = Segment::collect(layers, project);
    let painter = ui.painter_at(rect);
    let mut description = String::new();
    for layer in layers {
        if !layer.nodes.is_empty() {
            let layer_title = layer_name(&layer.name);
            let numbers = layer.nodes.iter().map(|node| point_label(node, show_elevations)).collect::<Vec<_>>().join(", ");
            description.push_str(&crate::tf!("{name} · Points {numbers}. ", name = layer_title, numbers = numbers));
        }
    }
    for segment in &segments {
        description.push_str(&segment.description(layers));
        description.push_str(". ");
    }
    for &reference in references {
        description.push_str(&references::describe(reference, show_elevations));
        description.push_str(". ");
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, format!("{} {description}", t("Cross Section"))));
    painter.rect_filled(rect, 4.0, tokens.canvas);
    painter.rect_stroke(rect, 4.0, Stroke::new(1.0, tokens.border), egui::StrokeKind::Inside);
    if points().count() > 1 || !references.is_empty() {
        let origin = project(0.0, center.y).x;
        if inner.x_range().contains(origin) {
            painter.line_segment([pos2(origin, inner.top()), pos2(origin, inner.bottom())], Stroke::new(1.0, tokens.grid_major));
        }
        painter.text(rect.left_bottom() + vec2(8.0, -6.0), Align2::LEFT_BOTTOM, t("Left"), crate::theme::small(), tokens.text);
        painter.text(rect.right_bottom() + vec2(-8.0, -6.0), Align2::RIGHT_BOTTOM, t("Right"), crate::theme::small(), tokens.text);
    }
    let hovered = segment_pick.and_then(|pick| {
        response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos().filter(|&at| rect.contains(at)))
            .and_then(|at| Segment::nearest(&segments, at, pick, active))
    });
    let saved_target = draft.as_deref().filter(|_| pick.is_none()).and_then(|draft| draft.target_segment(layers, active, references, project));
    if let Some(target) = saved_target.filter(|target| target.uses_helper()) {
        target.paint_helper_target(&painter);
    }
    paint_segments(
        &painter,
        &segments,
        active,
        draft.as_deref().and_then(|draft| draft.selected_segments(&segments, layers, active, saved_target)),
        pick,
        hovered,
        project,
    );
    if let Some(draft) = draft.as_deref()
        && let Some(target) = hovered.or(saved_target)
        && let Some((target, source, hit)) = draft.grade_guide(layers, active, references, target)
    {
        if !target.uses_helper() {
            target.paint(&painter, active, true, false);
        }
        segments::paint_extension(&painter, project(source.x, source.y), project(hit.x, hit.y));
    }
    if let Some((source, hit)) = draft.as_deref().and_then(|draft| draft.layer_guide(layers, active, references, &segments)) {
        segments::paint_extension(&painter, project(source.x, source.y), project(hit.x, hit.y));
    }
    if let Some([start, end]) = draft.as_deref().and_then(|draft| draft.connection_guide(layers, active, references)) {
        segments::paint_extension(&painter, project(start.x, start.y), project(end.x, end.y));
    }
    if let Some(number) = crossfall.take() {
        let segments = segments.iter().copied().filter(|segment| segment.id.layer == active);
        pick_crossfall(ui, &response, &painter, active, segments, crossfall_targets, number);
    }
    Segment::paint_grades(&painter, rect.shrink(5.0), &segments, active);
    if let Some(pick) = segment_pick
        && let Some(draft) = draft.as_deref_mut()
    {
        let chosen = Segment::choice(ui, layers, &segments, pick);
        if let Some(segment) = chosen.or(hovered.filter(|_| response.clicked())) {
            draft.pick_segment(segment, &segments, layers, active);
        }
    }
    let width = references::paint_plan(
        ui,
        &painter,
        references,
        draft.as_deref().is_some_and(|draft| draft.extension.is_none() && draft.connection.is_none() && draft.form.is_none()),
        draft.as_deref().and_then(|draft| draft.edge_reference),
        |x| project(x, center.y).x,
    );
    let point = paint_points(ui, &painter, layers, active, draft.as_deref(), project, show_elevations);
    let reference = references::paint(
        ui,
        &painter,
        references,
        draft.as_deref().is_some_and(Draft::points_are_selectable),
        draft.as_deref().and_then(Draft::selected_reference),
        project,
        show_elevations,
    );
    if let Some(draft) = draft {
        if let Some(number) = width {
            draft.select_width_reference(number);
        } else if let Some((number, part)) = reference {
            draft.pick_reference(number, part);
        } else if let Some((layer, number)) = point {
            if picking_helpers {
                draft.pick_helper((layer, number), layers, &segments, active, project);
            } else {
                draft.pick_point((layer != active).then(|| layers[layer].name.as_str()), number);
            }
        }
    }
}

fn pick_crossfall(
    ui: &mut egui::Ui,
    chart: &egui::Response,
    painter: &egui::Painter,
    active: usize,
    segments: impl Iterator<Item = Segment>,
    targets: &BTreeMap<u32, Option<u32>>,
    number: &mut String,
) {
    let eligible: Vec<_> = segments
        .filter_map(|segment| {
            let [a, b] = segment.id.numbers;
            let line = [(a, b), (b, a)].into_iter().find(|&(end, source)| targets.get(&end) == Some(&Some(source)))?.0;
            Some((segment, line))
        })
        .collect();
    let hovered = chart.hover_pos().or_else(|| chart.interact_pointer_pos()).filter(|point| chart.rect.contains(*point)).and_then(|pointer| {
        eligible.iter().filter_map(|(segment, line)| Some((segment.pick_distance(pointer)?, segment.id, *line))).min_by(|a, b| a.0.total_cmp(&b.0))
    });
    if let Some((_, _, line)) = hovered.filter(|_| chart.clicked()) {
        *number = line.to_string();
    }
    let mut selected = number.trim().parse::<u32>().ok().filter(|line| targets.contains_key(line));
    ui.horizontal_wrapped(|ui| {
        let label = t("Crossfall Line");
        let caption = ui.label(label);
        let picker = egui::ComboBox::from_id_salt("crossfall-line")
            .selected_text(selected.map_or_else(|| t("Choose a line").into(), |n| crate::tf!("Line {n}", n = n)))
            .show_ui(ui, |ui| {
                for &line in targets.keys() {
                    if ui.selectable_value(&mut selected, Some(line), crate::tf!("Line {n}", n = line)).clicked() {
                        *number = line.to_string();
                    }
                }
            })
            .response
            .labelled_by(caption.id);
        record_widget(ui, &picker, label, "combobox", None);
        if !eligible.is_empty() {
            ui.label(t("Click the segment whose crossfall you want to change."));
        }
    });
    for (segment, line) in eligible {
        if selected == Some(line) || hovered.is_some_and(|(_, id, _)| id == segment.id) {
            segment.paint(painter, active, true, false);
        }
    }
}

fn paint_segments(
    painter: &egui::Painter,
    segments: &[Segment],
    active: usize,
    selected: Option<[Segment; 2]>,
    pick: Option<SegmentPick>,
    hovered: Option<Segment>,
    project: impl Fn(f64, f64) -> Pos2,
) {
    let source_id = match pick {
        Some(SegmentPick::Target(source)) => Some(source),
        _ => None,
    };
    for &segment in segments {
        let selected = source_id == Some(segment.id)
            || (pick.is_none()
                && selected.is_some_and(|pair| pair.iter().any(|item| item.id.layer == segment.id.layer && item.id.matches(segment.id.numbers))));
        segment.paint(painter, active, selected, hovered.is_some_and(|hover| hover.id == segment.id));
    }
    if let Some(source) = source_id.and_then(|id| segments.iter().copied().find(|segment| segment.id == id))
        && let Some(target) = hovered
        && let Some((direction, hit)) = source.continuation_to(target)
    {
        source.oriented(direction[0]).paint_continuation(painter, hit, project);
    } else if pick.is_none()
        && let Some([source, target]) = selected
        && let Some(hit) = source.hit(target)
    {
        source.paint_continuation(painter, hit, project);
    }
}

fn paint_points(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    layers: &[SectionLayer],
    active: usize,
    draft: Option<&Draft>,
    project: impl Fn(f64, f64) -> Pos2,
    show_elevations: bool,
) -> Option<(usize, u32)> {
    let tokens = Tokens::get();
    let rect = painter.clip_rect();
    let mut clicked = None;
    for (index, layer) in layers.iter().enumerate() {
        let color = if index == active { tokens.accent } else { tokens.text_dim };
        for (node_index, node) in layer.nodes.iter().enumerate() {
            let at = project(node.offset, node.elevation);
            if !rect.contains(at) {
                continue;
            }
            if node.helper {
                let corners = [vec2(-4.5, 0.0), vec2(0.0, -4.5), vec2(4.5, 0.0), vec2(0.0, 4.5)].map(|offset| at + offset);
                painter.add(egui::Shape::closed_line(corners.to_vec(), Stroke::new(1.5, tokens.icon_point)));
            } else {
                painter.circle_filled(at, 3.4, color);
            }
            let offset = if index == active && active > 0 { 15.0 } else { -15.0 };
            let label = point_label(node, show_elevations);
            let width = 24.0_f32.max(label.len() as f32 * 7.0 + 12.0);
            let center = rect.shrink2(vec2(width * 0.5, 12.0)).clamp(at + vec2(0.0, offset));
            let selected = draft.is_some_and(|draft| {
                if let Some(helper) = draft.helper_pick() {
                    matches!(helper, HelperPick::Second { layer, number } if (layer, number) == (index, node.number))
                } else {
                    draft.references((index != active).then_some(layer.name.as_str()), node.number)
                }
            });
            let selectable = draft.is_some_and(|draft| draft.points_are_selectable() || (node.helper && draft.helper_pick().is_some()));
            if !selectable {
                if selected {
                    painter.circle_stroke(at, 6.0, Stroke::new(1.5, tokens.hover));
                }
                painter.text(center, Align2::CENTER_CENTER, label, crate::theme::small(), tokens.text);
                continue;
            }
            let tooltip = crate::tf!(
                "{name} · {kind} {n} · Offset {offset} · Elevation {height}",
                name = layer_name(&layer.name),
                kind = if node.helper { t("Helper Point") } else { t("Point") },
                n = node.number,
                offset = format!("{:.3}", node.offset),
                height = format!("{:.3}", node.elevation)
            );
            let marker = Rect::from_center_size(center, vec2(width, 24.0));
            let button = ui
                .push_id(("section-point", index, node_index), |ui| {
                    ui.put(marker, egui::Button::new(&label).wrap_mode(egui::TextWrapMode::Extend).selected(selected))
                })
                .inner;
            button.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, button.enabled(), selected, format!("{label} · {tooltip}")));
            record_widget(ui, &button, &tooltip, "button", Some(selected));
            if button.on_hover_text(tooltip).clicked() {
                clicked = Some((index, node.number));
            }
        }
    }
    clicked
}

fn point_label(node: &cadcraft_geom::terrain::road::SectionNode, show_elevations: bool) -> String {
    if show_elevations { format!("{} · {:.3}", node.number, node.elevation) } else { node.number.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    fn road_harness() -> Harness<'static, CadApp> {
        road_harness_with_map(false)
    }

    fn road_harness_with_map(show_map: bool) -> Harness<'static, CadApp> {
        let xml = br#"<LandXML><Alignments><Alignment name="Test" staStart="1000"><CoordGeom>
          <Line><Start>0 0 10</Start><End>0 100 11</End></Line>
        </CoordGeom></Alignment></Alignments></LandXML>"#;
        let mut session = cadcraft_engine::Session::default();
        session.open_drawing(cadcraft_io::read(xml, "road.landxml").unwrap(), "Road", None);
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1300.0, 1040.0)).build_ui_state(
            move |ui, app: &mut CadApp| {
                if show_map {
                    crate::canvas::show(app, ui);
                }
                crate::dialogs::show(app, ui.ctx());
            },
            CadApp::new(session, Default::default()),
        );
        h.state_mut().start(crate::road_design::COMMAND);
        h.run_steps(4);
        h
    }

    #[test]
    fn snaps_both_stations_and_adds_a_taper_below_the_cross_section() {
        let mut h = road_harness_with_map(true);
        let app = h.state_mut();
        app.session.state_mut().unwrap().set_view_quiet(cadcraft_engine::View { center: Vec2::new(50., 0.), height: 100., twist: 0. });
        app.session.settings.osmode = cadcraft_engine::snap::mode::END;
        let guide = app.session.execute("pline", &json!({"vertices":[[0,-2.5],[100,-2.5]]})).unwrap();
        app.session.execute("line", &json!({"points":[[10.375,-43],[10.375,-48]]})).unwrap();
        app.session.execute("line", &json!({"points":[[30.125,-43],[30.125,-48]]})).unwrap();
        let design = app.road_design.design.as_mut().unwrap();
        design.references = serde_json::from_value(json!([{"number":4,"handle":guide["handle"]}])).unwrap();
        design.top.rules = serde_json::from_value(json!([{"number":2,"from":1,"edgeReference":4}])).unwrap();
        h.run_steps(4);
        let chart = h.get_by_role(egui::Role::Image).rect();
        let add = h.get_by_label("Add Instruction").rect();
        assert!(add.top() >= chart.bottom() && chart.x_range().contains(add.center().x));
        h.get_by_label("Edit Instruction").click_accesskit();
        h.run_steps(4);
        for (button, x) in [("Pick Start Station", 10.375), ("Pick End Station", 30.125)] {
            h.get_by_label(button).click_accesskit();
            h.run_steps(4);
            assert!(crate::road_design::picking_station(h.state()));
            let at = h.state().canvas.xf.unwrap().to_screen(Vec2::new(x, -43.0)) + vec2(3.0, 0.0);
            h.event(egui::Event::PointerMoved(at));
            h.run_steps(3);
            assert_eq!(h.state().canvas.snap.unwrap().mode, cadcraft_engine::snap::mode::END);
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
                h.run_steps(2);
            }
            assert!(!crate::road_design::picking_station(h.state()));
        }
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(4);
        let rules = &h.state().road_design.design.as_ref().unwrap().top.rules;
        assert_eq!(rules[0].stations, Some([1010.375, 1030.125]));
        assert!(h.state().session.selection().is_empty());
        let chart = h.get_by_role(egui::Role::Image).rect();
        let continue_button = h.get_by_label("Continue from End Station");
        assert!(continue_button.rect().center().x > chart.right());
        continue_button.click_accesskit();
        h.run_steps(4);
        let draft = h.state_mut().road_design.section.drafts.get_mut(&0).unwrap();
        assert_eq!(parse_station(&draft.start), Some(1030.125));
        draft.edge_reference = None;
        draft.offset = "2,5".into();
        draft.end_width = "2,25".into();
        draft.end = "1060.125".into();
        h.run_steps(4);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(4);
        let rules = &h.state().road_design.design.as_ref().unwrap().top.rules;
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[1].number, rules[0].number);
        assert_eq!(rules[1].stations, Some([1030.125, 1060.125]));
        assert_eq!(rules[1].end_width, Some(2.25));
    }

    #[test]
    fn switches_between_the_saved_road_and_a_second_road_with_an_unfinished_instruction() {
        let mut h = road_harness_with_map(true);
        let app = h.state_mut();
        let design = app.road_design.design.as_mut().unwrap();
        let original_axis = design.axis.clone();
        let original_name = design.name.clone();
        design.top.rules = serde_json::from_value(json!([{"number":2,"from":1,"offset":3}])).unwrap();
        app.session.execute("tin.road.build", &json!(design)).unwrap();
        let added = app.session.execute("3dpoly", &json!({"points":[[10,20,12],[70,20,12]]})).unwrap();
        app.session.execute("select", &json!({"handles":[added["handle"]]})).unwrap();
        app.start(crate::road_design::COMMAND);
        h.run_steps(4);
        h.get_by_label("New Road").click_accesskit();
        h.run_steps(4);
        h.get_by_label("Use Selected Centerline").click_accesskit();
        h.run_steps(4);
        let app = h.state_mut();
        let design = app.road_design.design.as_ref().unwrap();
        assert_eq!(design.axis, added["handle"]);
        assert_eq!(design.range, [0.0, 60.0]);
        let second_name = design.name.clone();
        assert_ne!(second_name, original_name);
        let saved = app.session.execute("tin.road.get", &json!({"name":original_name})).unwrap();
        assert_eq!(saved["axis"], original_axis);

        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(4);
        h.state_mut().road_design.section.drafts.get_mut(&0).unwrap().offset = "2.25".into();
        let switch = |h: &mut Harness<'_, CadApp>, name: &str| {
            h.get_by_role_and_label(egui::Role::ComboBox, "Road").click();
            h.run_steps(4);
            h.get_by_role_and_label(egui::Role::Button, name).click();
            h.run_steps(4);
            assert_eq!(h.state().road_design.design.as_ref().unwrap().name, name);
        };
        switch(&mut h, &original_name);
        assert!(!h.state().road_design.section.is_editing());
        assert_eq!(h.state().road_design.design.as_ref().unwrap().axis, original_axis);
        switch(&mut h, &second_name);
        assert_eq!(h.state().road_design.section.drafts[&0].offset, "2.25");
        assert_eq!(h.state().road_design.design.as_ref().unwrap().axis, added["handle"]);

        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(4);
        h.get_by_label("Build Road Surfaces").click_accesskit();
        h.run_steps(4);
        switch(&mut h, &original_name);
        switch(&mut h, &second_name);
        let result = h.state_mut().session.execute("tin.road.list", &json!({})).unwrap();
        assert_eq!(result["roads"], json!([original_name, second_name]));

        let app = h.state_mut();
        app.road_design = crate::road_design::State::default();
        app.start(crate::road_design::COMMAND);
        h.run_steps(4);
        switch(&mut h, &second_name);
        assert_eq!(h.state().road_design.design.as_ref().unwrap().axis, added["handle"]);
    }

    #[test]
    fn selects_both_combination_surfaces_from_the_road_options_with_the_mouse() {
        let mut h = road_harness();
        let design = h.state_mut().road_design.design.as_mut().unwrap();
        design.layers = ["kantava", "leikkaus", "kanaali"]
            .into_iter()
            .map(|name| ConstructionLayer { name: name.into(), thickness: 0.0, template: Template { inherit: false, rules: Vec::new() } })
            .collect();
        h.run_steps(3);
        h.get_by_label("Road Surface Options").click();
        h.run_steps(3);
        h.get_by_label("Combine Road Surfaces (Lowest)").click();
        h.run_steps(3);
        for (picker, surface) in [("Base Surface", "leikkaus"), ("Inset Surface", "kanaali")] {
            h.get_by_role_and_label(egui::Role::ComboBox, picker).click();
            h.run_steps(3);
            h.get_by_label(surface).click();
            h.run_steps(3);
        }
        let combination = h.state().road_design.design.as_ref().unwrap().combination.as_ref().unwrap();
        assert_eq!((combination.base.as_str(), combination.inset.as_str()), ("leikkaus", "kanaali"));
    }

    #[test]
    fn clicking_a_crossfall_segment_selects_the_rule_that_controls_its_slope() {
        let mut h = road_harness();
        h.state_mut().road_design.design.as_mut().unwrap().top.rules = serde_json::from_value(json!([
            {"number":2,"from":1,"offset":-4},
            {"number":4,"from":2,"offset":-2,"height":-1}
        ]))
        .unwrap();
        h.run_steps(3);
        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Crossfall Only").click_accesskit();
        h.run_steps(3);
        // Nearer to point 1, but it is the other endpoint that controls this slope.
        click_section_segment(&mut h, -1.0, 10.0);
        let draft = &mut h.state_mut().road_design.section.drafts.get_mut(&0).unwrap();
        assert_eq!(draft.number, "2");
        draft.start_grade = "-3".into();
        draft.end_grade = "3".into();
        h.run_steps(3);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(3);
        let design = h.state().road_design.design.as_ref().unwrap();
        let rule = design.top.rules.last().unwrap();
        assert_eq!((rule.number, rule.crossfall_only), (2, true));
    }

    #[test]
    fn reorders_independent_layers_and_warns_when_a_rule_would_lose_its_source() {
        let mut h = road_harness();
        let road = &mut h.state_mut().road_design;
        let design = road.design.as_mut().unwrap();
        design.layers = serde_json::from_value(json!([
            {"name":"Base","thickness":0,"template":{"inherit":false,"rules":[{"number":4,"from":1,"fromLayer":"Top","offset":2}]}},
            {"name":"Trench","thickness":0,"template":{"inherit":false,"rules":[]}}
        ]))
        .unwrap();
        road.section.layer = 2;
        h.run_steps(3);
        h.get_by_label("Move Layer Up").click_accesskit();
        h.run_steps(3);
        let road = &mut h.state_mut().road_design;
        let design = road.design.as_mut().unwrap();
        assert_eq!(design.layers[0].name, "Trench");
        assert_eq!(road.section.layer, 1);
        design.layers[0].template.rules = serde_json::from_value(json!([{"number":3,"from":1,"fromLayer":"Top","offset":-2}])).unwrap();
        design.layers[1].template.rules[0].from = 3;
        design.layers[1].template.rules[0].from_layer = Some("Trench".into());
        h.run_steps(3);
        h.get_by_label("Move Layer Down").click_accesskit();
        h.run_steps(3);
        let road = &h.state().road_design;
        assert_eq!(road.design.as_ref().unwrap().layers[0].name, "Trench");
        assert!(road.message.as_deref().is_some_and(|message| message.contains("line 4") && message.contains("Trench")));
    }

    #[test]
    fn toggling_section_elevations_adds_the_value_to_the_point_label() {
        let mut h = road_harness();
        h.get_by_label("Show Elevations").click_accesskit();
        h.run_steps(3);
        let chart = h.get_by_role(egui::Role::Image);
        assert!(chart.accesskit_node().label().unwrap().contains("1 · 10.000"));
    }

    #[test]
    fn dragging_the_road_window_corner_enlarges_the_cross_section() {
        let mut h = road_harness();
        let window = h.get_by_role_and_label(egui::Role::Window, "Road Design").rect();
        let section = h.get_by_role(egui::Role::Image).rect();
        let from = window.right_bottom() - vec2(2.0, 2.0);
        let to = from + vec2(130.0, 160.0);
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        h.event(egui::Event::PointerMoved(from));
        h.run_steps(2);
        h.event(button(from, true));
        h.run_steps(2);
        for step in 1..=8 {
            h.event(egui::Event::PointerMoved(from.lerp(to, step as f32 / 8.0)));
            h.run_steps(1);
        }
        h.event(button(to, false));
        h.run_steps(4);
        let resized = h.get_by_role(egui::Role::Image).rect();
        assert!(resized.width() > section.width() + 40.0, "{section:?} → {resized:?}");
        assert!(resized.height() > section.height() + 40.0, "{section:?} → {resized:?}");
    }

    #[test]
    fn road_mesh_and_station_marker_are_drawn_in_model_coordinates() {
        let mut h = road_harness();
        let app = h.state_mut();
        let design = app.road_design.design.as_mut().unwrap();
        design.top.rules = serde_json::from_value(json!([{"number":2,"from":1,"offset":-4}])).unwrap();
        let revision = app.session.state().unwrap().revision;
        let context = egui::Context::default();
        let paint = |app: &CadApp| {
            let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0));
            let mut output = context.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
                let painter = ui.ctx().layer_painter(egui::LayerId::background());
                crate::road_design::paint_preview(app, &painter, |point| Some(pos2(100.0 + point.x as f32 * 5.0, 200.0 - point.y as f32 * 5.0)));
            });
            output.textures_delta.clear();
            output.shapes
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let shapes = loop {
            h.run_steps(1);
            let shapes = paint(h.state());
            if shapes.iter().any(|shape| matches!(shape.shape, egui::Shape::Mesh(_))) {
                break shapes;
            }
            assert!(std::time::Instant::now() < deadline, "the model preview should contain triangles");
            std::thread::yield_now();
        };
        let marker = |shapes: &[egui::epaint::ClippedShape]| {
            shapes
                .iter()
                .find_map(|shape| match shape.shape {
                    egui::Shape::LineSegment { points, stroke } if stroke.color == Tokens::get().hover => Some(points),
                    _ => None,
                })
                .unwrap()
        };
        let before = marker(&shapes);
        assert!((before[0].x - before[1].x).abs() < f32::EPSILON);
        assert!((before[0].y - before[1].y).abs() > 10.0);
        h.get_by_label("Next Section").click_accesskit();
        h.run_steps(3);
        let after = marker(&paint(h.state()));
        assert!(after[0].x > before[0].x);
        assert_eq!(h.state().session.state().unwrap().revision, revision);
    }

    #[test]
    fn saves_and_loads_applied_instructions_in_the_road_dialog_before_building() {
        let mut h = road_harness();
        let path = std::env::temp_dir().join(format!("cadcraft-road-dialog-{}.road.json", std::process::id()));
        let app = h.state_mut();
        let picked = path.to_string_lossy().into_owned();
        let destination = picked.clone();
        app.services.pick_save = Some(Box::new(move |_| Some(destination.clone())));
        app.services.pick_road_instructions = Some(Box::new(move || Some(picked.clone())));
        let design = app.road_design.design.as_mut().unwrap();
        design.top.rules = serde_json::from_value(json!([{"number":2,"from":1,"offset":-4}])).unwrap();
        h.run_steps(3);
        h.get_by_label("Save Instructions…").click_accesskit();
        h.run_steps(3);
        assert!(h.query_by_label("Road instructions saved.").is_some());
        h.state_mut().road_design.design.as_mut().unwrap().top.rules.clear();
        h.get_by_label("Load Instructions…").click_accesskit();
        h.run_steps(3);
        std::fs::remove_file(path).unwrap();
        assert!(h.query_by_label("Road instructions loaded.").is_some());
        let design = h.state().road_design.design.as_ref().unwrap();
        assert_eq!(design.top.rules[0].number, 2);
    }

    #[test]
    fn zooms_the_section_with_the_wheel_and_fits_it_again() {
        let mut h = road_harness();
        let chart = h.get_by_role(egui::Role::Image).rect();
        h.event(egui::Event::PointerMoved(chart.center()));
        h.run_steps(2);
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 120.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(12);
        assert!(h.state().road_design.section.view.zoom > 1.0);
        h.get_by_label("Fit Cross Section").click_accesskit();
        h.run_steps(16);
        assert_eq!(h.state().road_design.section.view.zoom, 1.0);
    }

    #[test]
    fn locks_the_vertical_to_horizontal_scale_ratio_while_fitting_and_zooming() {
        let mut h = road_harness();
        let bounds = Bounds2::new(Vec2::new(-20.0, 5.0), Vec2::new(20.0, 25.0));
        let choose = |h: &mut Harness<'_, CadApp>, choice: &str| {
            h.get_by_role_and_label(egui::Role::ComboBox, "Vertical Scale").click();
            h.run_steps(3);
            h.get_by_label(choice).click();
            h.run_steps(3);
        };
        let check_ratio = |view: &SectionView, ratio: f32| {
            for size in [vec2(600.0, 180.0), vec2(740.0, 445.0)] {
                let inner = Rect::from_min_size(Pos2::ZERO, size);
                for has_pipe in [false, true] {
                    let span = view.fitted_spans(bounds, inner, has_pipe);
                    assert!(span.x >= bounds.width() - 1e-9 && span.y >= bounds.height() - 1e-9);
                    let unit = |x, z| view.project(vec2((x / span.x) as f32, (z / span.y) as f32), inner);
                    let horizontal = unit(1.0, 0.0).x - unit(0.0, 0.0).x;
                    let vertical = unit(0.0, 1.0).y - unit(0.0, 0.0).y;
                    assert!((vertical / horizontal - ratio).abs() < 0.001);
                }
            }
        };
        choose(&mut h, "1:1");
        check_ratio(&h.state().road_design.section.view, 1.0);
        choose(&mut h, "Custom");
        check_ratio(&h.state().road_design.section.view, 10.0);
        h.get_by_label("Vertical Scale Ratio").set_value_accesskit(6.0);
        h.run_steps(3);
        h.get_by_label("Zoom In Cross Section").click_accesskit();
        h.run_steps(3);
        let view = &h.state().road_design.section.view;
        assert!(view.zoom > 1.0);
        check_ratio(view, 6.0);
    }

    #[test]
    fn limits_displayed_references_without_removing_them_from_the_design() {
        let mut h = road_harness();
        let app = h.state_mut();
        let near = app.session.execute("line", &json!({"points":[[0,3,10],[100,3,11]]})).unwrap();
        let far = app.session.execute("line", &json!({"points":[[0,-250,30],[100,-250,31]]})).unwrap();
        let design = app.road_design.design.as_mut().unwrap();
        design.references = serde_json::from_value(json!([
            {"number": 10, "handle": near["handles"][0]},
            {"number": 11, "handle": far["handles"][0]},
        ]))
        .unwrap();
        h.run_steps(3);
        let chart = h.get_by_role(egui::Role::Image);
        let label = chart.accesskit_node().label().unwrap();
        assert!(label.contains("Reference 10"));
        assert!(!label.contains("Reference 11"));
        assert!(chart.rect().width() > h.get_by_role_and_label(egui::Role::Window, "Road Design").rect().width() * 0.5);
        h.get_by_label("Reference Display Distance").set_value_accesskit(0.0);
        h.run_steps(3);
        assert!(h.get_by_role(egui::Role::Image).accesskit_node().label().unwrap().contains("Reference 11"));
        assert_eq!(h.state().road_design.design.as_ref().unwrap().references.len(), 2);
    }

    #[test]
    fn adds_numbered_width_references_in_one_selection_and_builds_to_the_picked_line() {
        let mut h = road_harness();
        let session = &mut h.state_mut().session;
        let edge = session.execute("pline", &json!({"vertices":[[0,3],[57.5,5]]})).unwrap();
        let zero = session.execute("3dpoly", &json!({"points":[[0,-4,0],[100,-4,0]]})).unwrap();
        let pipe = session.execute("3dpoly", &json!({"points":[[0,1,9],[100,1,9]]})).unwrap();
        session.execute("select", &json!({"handles":[edge["handle"],zero["handle"],pipe["handle"]]})).unwrap();
        h.run_steps(3);
        h.get_by_label("Reference Lines").click();
        h.run_steps(6);
        h.get_by_label("Add Selected Reference Lines").click_accesskit();
        h.run_steps(5);
        let section = h.state().road_design.section.cache.as_ref().unwrap().section.as_ref().unwrap();
        let edge_number = section.references.iter().find(|r| (r.line.x + 3.0).abs() < 1e-8).unwrap().number;
        assert_eq!(section.references.len(), 3);
        assert_eq!(section.references.iter().filter(|r| r.plan_only).count(), 2);
        assert!(section.references.iter().any(|r| !r.plan_only && (r.line.y - 9.0).abs() < 1e-8));

        h.get_by_label("Reference Lines").click();
        h.run_steps(6);
        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        let width = format!("Reference {edge_number} · Width · Offset -3.000");
        h.get_by_label(&width).click();
        h.run_steps(4);
        let draft = h.state_mut().road_design.section.drafts.get_mut(&0).unwrap();
        assert_eq!(draft.edge_reference, Some(edge_number));
        assert_eq!(draft.source, "1");
        draft.start_grade = "-3".into();
        h.run_steps(3);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(4);

        let app = h.state_mut();
        let design = app.road_design.design.as_ref().unwrap();
        let rule = &design.top.rules[0];
        assert_eq!(rule.edge_reference, Some(edge_number));
        let path = std::env::temp_dir().join(format!("cadcraft-road-width-reference-{}.road.json", std::process::id()));
        app.session.execute("tin.road.instructions.save", &json!({"path":path,"design":design})).unwrap();
        let restored = app.session.execute("tin.road.instructions.load", &json!({"path":path})).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(restored["top"]["rules"][0]["edgeReference"], edge_number);
        let section = |session: &mut cadcraft_engine::Session, station| {
            let value = session.execute("tin.road.section", &json!({"design":restored,"station":station})).unwrap();
            serde_json::from_value::<Section>(value).unwrap()
        };
        let at_start = section(&mut app.session, 1000.0);
        let at_end = section(&mut app.session, 1057.5);
        for (cut, offset) in [(at_start, -3.0), (at_end, -5.0)] {
            let edge = cut.layers[0].nodes.iter().find(|node| node.number == rule.number).unwrap();
            assert!((edge.offset - offset).abs() < 1e-8);
            assert!((edge.elevation - (cut.origin.z - 0.03 * offset.abs())).abs() < 1e-8);
        }
        let beyond = section(&mut app.session, 1060.0);
        assert!(beyond.layers[0].nodes.iter().all(|node| node.number != rule.number));
        assert!(beyond.layers[0].clipped.contains(&rule.number));
        app.session.execute("tin.road.build", &restored).unwrap();
        let doc = app.session.doc().unwrap();
        let lines = doc.groups.iter().find(|group| group.name.ends_with(" - Top - Lines")).unwrap();
        let edge = lines
            .members
            .iter()
            .filter_map(|&handle| doc.model.get(handle))
            .find(|entity| cadcraft_doc::road::line_number(&entity.common) == Some(rule.number))
            .unwrap();
        assert!(matches!(&edge.kind, cadcraft_doc::EntityKind::Polyline3d(line) if (line.points.last().unwrap().x - 57.5).abs() < 1e-8));

        h.run_steps(3);
        h.get_by_label("Edit Instruction").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Maximum Width").click();
        h.event(egui::Event::Text("4,5".into()));
        h.run_steps(3);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(4);
        let app = h.state_mut();
        let design = app.road_design.design.as_ref().unwrap();
        let rule = &design.top.rules[0];
        assert_eq!(rule.max_width, Some(4.5));
        assert_eq!(rule.offset, -1.0);
        let value = app.session.execute("tin.road.section", &json!({"design":design,"station":1060.0})).unwrap();
        let cut: Section = serde_json::from_value(value).unwrap();
        let point = cut.layers[0].nodes.iter().find(|node| node.number == rule.number).unwrap();
        assert!((point.offset + 4.5).abs() < 1e-8);
    }

    #[test]
    fn choosing_an_instruction_type_opens_its_dimensions() {
        let mut h = road_harness();
        h.get_by_role_and_label(egui::Role::ComboBox, "Instruction Type").click();
        h.run_steps(3);
        h.get_by_label("Offset and Height").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        assert!(h.query_by_label("Height Difference").is_some());
        assert!(h.query_by_label("Start Crossfall (%)").is_none());
        h.get_by_label("Cancel Instruction").click_accesskit();
        h.run_steps(3);
        h.get_by_role_and_label(egui::Role::ComboBox, "Instruction Type").click();
        h.run_steps(3);
        h.get_by_label("Slope to Height").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        assert!(h.query_by_label("Slope (%)").is_some());
        assert!(h.query_by_label("Height Difference").is_some());
        assert!(h.query_by_label("Offset (− Left, + Right)").is_none());
    }

    #[test]
    fn connects_two_reference_points_with_one_instruction() {
        let mut h = road_harness();
        let app = h.state_mut();
        let first = app.session.execute("line", &json!({"points":[[0,2,9],[100,2,9]]})).unwrap();
        let second = app.session.execute("line", &json!({"points":[[0,-3,8],[100,-3,8]]})).unwrap();
        let design = app.road_design.design.as_mut().unwrap();
        design.references = serde_json::from_value(json!([
            {"number":2,"handle":first["handles"][0],"mode":"elevation"},
            {"number":3,"handle":second["handles"][0],"mode":"elevation"}
        ]))
        .unwrap();
        design.layers = serde_json::from_value(json!([{"name":"Base","thickness":0,"template":{"inherit":false}}])).unwrap();
        app.road_design.section.layer = 1;
        h.run_steps(3);
        h.get_by_label("Connect Points").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Reference 2 · Line Point · Offset -2.000 · Elevation 9.000").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Reference 3 · Line Point · Offset 3.000 · Elevation 8.000").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(3);
        let design = h.state().road_design.design.as_ref().unwrap();
        let [connection] = design.layers[0].template.rules.as_slice() else { panic!("expected one connection") };
        assert_eq!(connection.from, 2);
        assert_eq!(connection.connection.as_ref().unwrap().from, 3);
        let section = h.state().road_design.section.cache.as_ref().unwrap().section.as_ref().unwrap();
        assert_eq!(section.layers[1].connections, vec![[connection.number, connection.connection.as_ref().unwrap().number]]);
    }

    #[test]
    fn imports_junction_guides_as_numbered_elevation_references() {
        let mut h = road_harness();
        let session = &mut h.state_mut().session;
        let output = session.execute("3dpoly", &json!({"points":[[0,-2,0],[100,-2,0]]})).unwrap();
        let guide = cadcraft_doc::Handle::parse_hex(output["handle"].as_str().unwrap()).unwrap();
        let mut document = session.doc().unwrap().clone();
        document
            .modify_entity(guide, |entity| {
                cadcraft_doc::road::store_metadata(&mut entity.common, cadcraft_doc::terrain::JUNCTION_GUIDE_APP, "A-0 Edge");
            })
            .unwrap();
        document.groups.push(cadcraft_doc::Group {
            name: "Fit - Guides".into(),
            description: format!("{}A", cadcraft_doc::terrain::JUNCTION_GUIDES_PREFIX),
            selectable: false,
            members: vec![guide],
        });
        session.state_mut().unwrap().doc = std::sync::Arc::new(document);
        h.run_steps(3);
        h.get_by_label("Reference Lines").click();
        h.run_steps(6);
        h.get_by_label("Add Junction Guides").click_accesskit();
        h.run_steps(3);
        let design = h.state().road_design.design.as_ref().unwrap();
        let [reference] = design.references.as_slice() else { panic!("expected one guide") };
        assert_eq!(reference.handle, guide.hex());
        assert_eq!(reference.mode, cadcraft_doc::road::ReferenceMode::Elevation);
        assert!(reference.number > design.centerline_number);
    }

    #[test]
    fn adds_a_3d_reference_configures_a_pipe_and_picks_its_invert_for_a_rule() {
        let mut h = road_harness();
        let session = &mut h.state_mut().session;
        let line = session.execute("3dpoly", &json!({"points":[[0,-3,6],[100,-3,7]]})).unwrap();
        session.execute("select", &json!({"handles":[line["handle"]]})).unwrap();
        h.run_steps(3);
        h.get_by_label("Reference Lines").click();
        h.run_steps(6);
        h.get_by_label("Add Selected Reference Lines").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Configure Pipe").click_accesskit();
        h.run_steps(3);
        assert!(h.get_by_label("Pipe Diameter").is_focused());
        h.event(egui::Event::Text("1,2".into()));
        h.run_steps(3);
        h.get_by_role_and_label(egui::Role::ComboBox, "Line Height Represents").click();
        h.run_steps(3);
        h.get_by_label("Pipe Crown").click();
        h.run_steps(3);
        h.get_by_label("Apply Pipe").click_accesskit();
        h.run_steps(3);
        assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Circle(circle) if circle.stroke.color == Tokens::get().icon_point && circle.radius > 0.0)));

        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Reference 2 · Pipe Invert · Offset 3.000 · Elevation 4.800").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(3);
        let road = &h.state().road_design;
        let rule = &road.design.as_ref().unwrap().top.rules[0];
        assert_eq!((rule.from, rule.from_reference), (2, Some(ReferencePoint::Invert)));
        let section = road.section.cache.as_ref().unwrap().section.as_ref().unwrap();
        let node = section.layers[0].nodes.iter().find(|node| node.number == rule.number).unwrap();
        assert!((node.elevation - 4.8).abs() < 1e-9);
    }

    #[test]
    fn picks_a_direction_and_target_on_different_layers() {
        let mut h = road_harness();
        let road = &mut h.state_mut().road_design;
        let design = road.design.as_mut().unwrap();
        design.top.rules = serde_json::from_value(json!([
            {"number":2,"from":1,"offset":-4},
            {"number":4,"from":2,"offset":-2,"height":-1}
        ]))
        .unwrap();
        design.layers = serde_json::from_value(json!([{"name":"Base","thickness":0,"template":{"inherit":false,"rules":[
            {"number":8,"from":1,"fromLayer":"Top","height":-0.15},
            {"number":9,"from":2,"fromLayer":"Top","height":-0.15}
        ]}}]))
        .unwrap();
        road.section.layer = 1;
        h.run_steps(3);
        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Extend to Segment").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Follow Source Segment").click_accesskit();
        h.run_steps(3);
        let chart = h.get_by_role(egui::Role::Image);
        let node = chart.accesskit_node();
        let description = node.label().unwrap();
        assert!(description.contains("Base · 8 to 9 · 0.0%"));
        assert!(description.contains("Top · 2 to 4 · -50.0%"));
        click_section_segment(&mut h, -2.0, 9.85);
        assert!(h.query_by_role_and_label(egui::Role::ComboBox, "Target Segment").is_some());
        click_section_segment(&mut h, -2.0, 10.0);
        assert!(h.query_by_label("The source does not reach that segment beyond either endpoint. Pick another target.").is_some());
        click_section_segment(&mut h, -5.0, 9.5);
        h.get_by_label("Add Alternative Target").click_accesskit();
        h.state_mut().road_design.section.station = "1040".into();
        h.run_steps(3);
        h.get_by_role_and_label(egui::Role::ComboBox, "Alternative Target Segment").click();
        h.run_steps(3);
        h.get_by_label("Top · 1 to 2 · 0.0%").click();
        h.run_steps(3);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(3);
        let road = &h.state().road_design;
        let rule = road.design.as_ref().unwrap().layers[0].template.rules.last().unwrap();
        assert_eq!(rule.from, 8);
        let extension = rule.extension.as_ref().unwrap();
        let mut target = extension.target.unwrap();
        target.sort_unstable();
        assert_eq!((extension.through, target, extension.target_layer.as_deref()), (Some(9), [2, 4], Some("Top")));
        let [alternate] = extension.alternative_targets.as_slice() else { panic!("expected one alternative") };
        assert_eq!(alternate.layer.as_deref(), Some("Top"));
        assert!(alternate.points.contains(&1) && alternate.points.contains(&2));
    }

    #[test]
    fn picks_a_numbered_helper_then_extends_at_a_typed_grade_to_the_target() {
        let mut h = road_harness();
        let road = &mut h.state_mut().road_design;
        let design = road.design.as_mut().unwrap();
        design.top.rules = serde_json::from_value(json!([{"number":2,"from":1,"offset":-4},{"number":4,"from":2,"offset":-2,"height":-1}])).unwrap();
        design.layers = serde_json::from_value(json!([{"name":"Base","thickness":0,"template":{"inherit":false,"rules":[]}}])).unwrap();
        road.section.layer = 1;
        h.run_steps(3);
        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Helper Point").click_accesskit();
        h.state_mut().road_design.section.drafts.get_mut(&1).unwrap().height = "-0,3".into();
        h.run_steps(3);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Extend to Segment").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Extension Grade (%)").click();
        h.event(egui::Event::Text("-3".into()));
        h.run_steps(3);
        h.get_by_label("5 · Base · Helper Point 5 · Offset 0.000 · Elevation 9.700").click_accesskit();
        h.run_steps(3);
        click_section_segment(&mut h, -5.0, 9.5);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(3);

        let road = &h.state().road_design;
        let rules = &road.design.as_ref().unwrap().layers[0].template.rules;
        assert!(rules[0].helper);
        let extension = rules[1].extension.as_ref().unwrap();
        assert_eq!((rules[1].from, extension.grade), (5, Some(-3.0)));
        let preview = road.section.cache.as_ref().unwrap().section.as_ref().unwrap();
        let result = preview.layers[1].nodes.iter().find(|node| node.number == rules[1].number).unwrap();
        assert!((result.elevation - (9.7 - 0.03 * result.offset.abs())).abs() < 1e-9);
    }

    #[test]
    fn follows_the_existing_slope_to_the_segment_between_two_helpers() {
        let mut h = road_harness();
        let road = &mut h.state_mut().road_design;
        let design = road.design.as_mut().unwrap();
        design.top.rules = serde_json::from_value(json!([
            {"number":2,"from":1,"offset":-4},
            {"number":4,"from":2,"offset":-2,"height":-1},
            {"number":10,"from":1,"offset":-4.5,"height":-0.1,"helper":true},
            {"number":11,"from":1,"offset":-5.5,"height":-0.9,"helper":true}
        ]))
        .unwrap();
        design.layers = serde_json::from_value(json!([{"name":"Base","thickness":0,"template":{"inherit":false,"rules":[
            {"number":8,"from":1,"fromLayer":"Top","height":-0.15},
            {"number":9,"from":2,"fromLayer":"Top","height":-0.35}
        ]}}]))
        .unwrap();
        road.section.layer = 1;
        h.run_steps(3);
        for label in ["Add Instruction", "Extend to Segment", "Follow Source Segment"] {
            h.get_by_label(label).click_accesskit();
            h.run_steps(3);
        }
        click_section_segment(&mut h, -2.0, 9.75);
        h.get_by_label("Pick Two Helper Points").click_accesskit();
        h.run_steps(3);
        let first = "10 · Top · Helper Point 10 · Offset -4.500 · Elevation 9.900";
        h.get_by_label(first).click_accesskit();
        h.run_steps(3);
        h.get_by_label(first).click_accesskit();
        h.run_steps(3);
        assert!(h.query_by_label("Choose a different helper point on the same layer.").is_some());
        h.get_by_label("11 · Top · Helper Point 11 · Offset -5.500 · Elevation 9.100").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(3);
        let road = &h.state().road_design;
        let rule = road.design.as_ref().unwrap().layers[0].template.rules.last().unwrap();
        let extension = rule.extension.as_ref().unwrap();
        assert_eq!((rule.from, extension.through, extension.target), (8, Some(9), Some([10, 11])));
        let section = road.section.cache.as_ref().unwrap().section.as_ref().unwrap();
        let node = section.layers[1].nodes.iter().find(|node| node.number == rule.number).unwrap();
        assert!((-5.5..-4.5).contains(&node.offset));
        assert!((node.elevation - (9.85 + node.offset * 0.05)).abs() < 1e-9);
        assert!((node.elevation - (9.9 + (node.offset + 4.5) * 0.8)).abs() < 1e-9);
    }

    fn click_section_segment(h: &mut Harness<'_, CadApp>, offset: f32, elevation: f32) {
        let inner = h.get_by_role(egui::Role::Image).rect().shrink2(vec2(29.0, 26.0));
        let position = inner.center() + vec2((offset + 3.0) / 6.0 * inner.width(), -(elevation - 9.5) * inner.height());
        h.event(egui::Event::PointerMoved(position));
        h.run_steps(2);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: position, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.run_steps(2);
        }
    }

    fn add_scoped_instruction(h: &mut Harness<'_, CadApp>) {
        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        assert_eq!(h.state().road_design.section.drafts[&0].number, "2");
        h.state_mut().road_design.section.drafts.insert(
            0,
            Draft {
                number: "3".into(),
                source: "1".into(),
                all: false,
                start: "1+020".into(),
                end: "1+080".into(),
                offset: "-0,25".into(),
                height: "0,2".into(),
                start_grade: "0".into(),
                end_grade: "0".into(),
                ..Default::default()
            },
        );
        h.run_steps(3);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(4);
    }

    #[test]
    fn moves_the_cross_section_and_highlights_the_instruction_at_its_station() {
        let mut h = road_harness();
        let section = &h.state().road_design.section;
        assert_eq!(section.station, "1000");
        let nodes = &section.cache.as_ref().unwrap().section.as_ref().unwrap().layers[0].nodes;
        assert_eq!(nodes.iter().map(|node| node.number).collect::<Vec<_>>(), [1]);
        assert_eq!(h.state().road_design.design.as_ref().unwrap().interval, 1.0);
        assert!(h.query_by_label("From Point").is_none());
        h.get_by_label("Section Position").click();
        h.run_steps(3);
        let at = parse_station(&h.state().road_design.section.station).unwrap();
        assert!(1000.0 < at && at < 1100.0);
        add_scoped_instruction(&mut h);
        let section = &h.state().road_design.section;
        assert_eq!(section.station, "1020");
        let nodes = &section.cache.as_ref().unwrap().section.as_ref().unwrap().layers[0].nodes;
        let node = nodes.iter().find(|n| n.number == 3).unwrap();
        let source = nodes.iter().find(|n| n.number == 1).unwrap();
        assert!((node.offset - source.offset + 0.25).abs() < 1e-9);
        assert!((node.elevation - source.elevation - 0.2).abs() < 1e-9);
        assert!(h.query_by_label("Active at this station").is_some());
        h.get_by_label("Previous Section").click_accesskit();
        h.run_steps(3);
        assert_eq!(h.state().road_design.section.station, "1019");
        assert!(h.query_by_label("Active at this station").is_none());
        h.get_by_label("Next Section").click_accesskit();
        h.run_steps(3);
        assert_eq!(h.state().road_design.section.station, "1020");
        assert!(h.query_by_label("Active at this station").is_some());
    }

    #[test]
    fn switches_layer_instructions_and_opens_the_built_road_in_surface_editor() {
        let mut h = road_harness();
        add_scoped_instruction(&mut h);
        h.get_by_label("Add Layer").click_accesskit();
        h.run_steps(3);
        assert!(h.get_by_label("Layer Name").is_focused());
        h.event(egui::Event::Text("Base".into()));
        h.run_steps(3);
        h.get_by_label("Create Layer").click_accesskit();
        h.run_steps(3);
        assert!(h.query_by_label("Edit Instruction").is_none());
        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        let draft = h.state_mut().road_design.section.drafts.get_mut(&1).unwrap();
        draft.offset = "-0.5".into();
        draft.height = "-0.2".into();
        h.get_by_role_and_label(egui::Role::ComboBox, "Layer").click();
        h.run_steps(3);
        h.get_by_label("Top").click();
        h.run_steps(3);
        assert_eq!(h.query_all_by_label("Edit Instruction").count(), 1);
        assert!(h.query_by_label("Apply Section Instruction").is_none());
        h.get_by_role_and_label(egui::Role::ComboBox, "Layer").click();
        h.run_steps(3);
        h.get_by_label("Base").click();
        h.run_steps(3);
        assert_eq!(h.state().road_design.section.drafts[&1].offset, "-0.5");
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(3);
        h.get_by_label("Add Instruction").click_accesskit();
        h.run_steps(3);
        let draft = h.state_mut().road_design.section.drafts.get_mut(&1).unwrap();
        draft.height = "-0.2".into();
        h.run_steps(3);
        h.get_by_label("Apply Section Instruction").click_accesskit();
        h.run_steps(3);
        assert_eq!(h.query_all_by_label("Edit Instruction").count(), 2);
        h.get_by_label("Add Layer").click_accesskit();
        h.run_steps(3);
        h.event(egui::Event::Text("Future".into()));
        h.run_steps(3);
        h.get_by_label("Create Layer").click_accesskit();
        h.run_steps(3);
        assert!(h.query_by_label("Edit Instruction").is_none());
        h.get_by_label("Build Road Surfaces").click_accesskit();
        h.run_steps(3);
        let app = h.state();
        assert_eq!(app.road_design.message.as_deref(), Some("Road surfaces updated."));
        let doc = app.session.doc().unwrap();
        let strings = doc.groups.iter().find(|group| group.name == "Road - Top - Lines").unwrap();
        let axis = strings.members.iter().filter_map(|&h| doc.model.get(h)).find(|e| cadcraft_doc::road::line_number(&e.common) == Some(1)).unwrap();
        assert!(matches!(&axis.kind, cadcraft_doc::EntityKind::Polyline3d(line)
            if line.points.first().unwrap().x == 0.0 && line.points.last().unwrap().x == 100.0));
        assert!(doc.groups.iter().any(|group| group.name == "Road - Base" && group.is_terrain_surface()));
        assert!(!doc.groups.iter().any(|group| group.name == "Road - Future"));
        h.state_mut().start(crate::surface_editor::COMMAND);
        h.run_steps(3);
        assert!(h.query_by_label("No editable terrain surfaces in this drawing.").is_none());
        h.get_by_label("Open Editable Copy").click_accesskit();
        h.run_steps(3);
        let group = crate::surface_editor::selected_surface(h.state()).unwrap();
        assert!(group.linked_terrain_id().is_some());
        assert!(group.name.ends_with(" - Editable"));
    }
}
