//! Road reference settings and pickable widths and pipe points.
use std::collections::HashSet;

use cadcraft_doc::{
    Handle,
    road::{self, Design, MAX_REFERENCE_VERTICES, MAX_REFERENCES, ReferenceLine, ReferenceMode},
    terrain::{JUNCTION_GUIDES_PREFIX, junction_guide_label},
};
use cadcraft_geom::terrain::road::{Pipe, PipeLevel, ReferencePoint, SectionReference};
use egui::{Align2, Painter, Pos2, Rect, Stroke, vec2};

use crate::{CadApp, control::record_widget, i18n::t, theme::Tokens};

use super::{choose_button, decimal, design_rules, field, next_line_number};

#[derive(Default)]
pub(super) struct Settings {
    pipe: Option<PipeForm>,
    junction: Option<String>,
}

struct PipeForm {
    number: u32,
    diameter: String,
    level: PipeLevel,
    focus: bool,
}

impl Settings {
    pub(super) fn show(&mut self, app: &CadApp, ui: &mut egui::Ui, design: &mut Design, selection: &[String], message: &mut Option<String>) {
        ui.collapsing(t("Reference Lines"), |ui| {
            let label = t("Add Selected Reference Lines");
            let add = ui.add_enabled(!selection.is_empty(), egui::Button::new(label));
            record_widget(ui, &add, label, "button", None);
            if add.clicked() {
                *message = add_selection(app, design, selection).err();
            }
            self.junction_guides(app, ui, design, message);
            let mut remove = None;
            let mut as_line = None;
            let mut change_mode = None;
            for reference in &design.references {
                ui.push_id(reference.number, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(reference_label(reference.number)).on_hover_text(&reference.handle);
                        if let Ok(doc) = app.session.doc()
                            && let Some(label) = Handle::parse_hex(&reference.handle)
                                .and_then(|handle| doc.model.get(handle))
                                .and_then(|entity| junction_guide_label(entity))
                        {
                            ui.label(label);
                        }
                        let edit = if reference.pipe.is_some() { "Edit Pipe" } else { "Configure Pipe" };
                        if reference.mode != ReferenceMode::Plan && choose_button(ui, edit) {
                            self.pipe = Some(PipeForm {
                                number: reference.number,
                                diameter: reference.pipe.map_or_else(String::new, |pipe| pipe.diameter.to_string()),
                                level: reference.pipe.map_or(PipeLevel::Invert, |pipe| pipe.level),
                                focus: true,
                            });
                        }
                        if let Some(pipe) = reference.pipe {
                            let level = level_label(pipe.level);
                            ui.label(crate::tf!("Diameter {diameter} · {level}", diameter = pipe.diameter, level = level));
                            if choose_button(ui, "Use as Line") {
                                as_line = Some(reference.number);
                            }
                        } else if reference.mode == ReferenceMode::Plan {
                            ui.label(t("Offset Only"));
                            if choose_button(ui, "Use Line Elevation") {
                                change_mode = Some((reference.number, ReferenceMode::Elevation));
                            }
                        } else if choose_button(ui, "Use Offset Only") {
                            change_mode = Some((reference.number, ReferenceMode::Plan));
                        }
                        if choose_button(ui, "Remove Reference") {
                            remove = Some(reference.number);
                        }
                    });
                });
            }
            if let Some(number) = remove.or(as_line) {
                if remove.is_some() && design_rules(design).any(|rule| rule.edge_reference == Some(number)) {
                    *message = Some(t("Remove the instructions that use this width reference first.").to_owned());
                } else if design_rules(design)
                    .flat_map(|rule| rule.elevation_references())
                    .any(|(id, part)| id == number && (remove.is_some() || part != ReferencePoint::Line))
                {
                    *message = Some(t("Remove the instructions that use this reference point first.").to_owned());
                } else if remove.is_some() {
                    design.references.retain(|reference| reference.number != number);
                    self.pipe = self.pipe.take().filter(|form| form.number != number);
                    *message = None;
                } else if let Some(reference) = design.references.iter_mut().find(|reference| reference.number == number) {
                    reference.pipe = None;
                    *message = None;
                }
            }
            if let Some((number, mode)) = change_mode {
                if mode == ReferenceMode::Plan && design_rules(design).flat_map(|rule| rule.elevation_references()).any(|(id, _)| id == number) {
                    *message = Some(t("Remove the instructions that use this reference's elevation first.").into());
                } else if let Some(reference) = design.references.iter_mut().find(|reference| reference.number == number) {
                    reference.mode = mode;
                    self.pipe = None;
                    *message = None;
                }
            }
            self.pipe_form(ui, design, message);
        });
    }

    fn junction_guides(&mut self, app: &CadApp, ui: &mut egui::Ui, design: &mut Design, message: &mut Option<String>) {
        let Ok(doc) = app.session.doc() else { return };
        let groups: Vec<_> =
            doc.groups.iter().filter(|group| group.description.starts_with(JUNCTION_GUIDES_PREFIX) && !group.members.is_empty()).collect();
        if groups.is_empty() {
            return;
        }
        if self.junction.as_ref().is_none_or(|name| !groups.iter().any(|group| group.name == *name)) {
            self.junction = Some(groups[0].name.clone());
        }
        ui.horizontal_wrapped(|ui| {
            let label = t("Junction Guide Group");
            let caption = ui.label(label);
            let combo = egui::ComboBox::from_id_salt("road-junction-guides")
                .selected_text(self.junction.as_deref().unwrap_or_default())
                .show_ui(ui, |ui| {
                    for group in &groups {
                        ui.selectable_value(&mut self.junction, Some(group.name.clone()), &group.name);
                    }
                })
                .response
                .labelled_by(caption.id);
            record_widget(ui, &combo, label, "combobox", None);
            if choose_button(ui, "Add Junction Guides")
                && let Some(group) = groups.iter().find(|group| Some(&group.name) == self.junction.as_ref())
            {
                let handles = group.members.iter().map(|handle| handle.hex()).collect::<Vec<_>>();
                *message = add_selection(app, design, &handles).err();
            }
        });
    }

    fn pipe_form(&mut self, ui: &mut egui::Ui, design: &mut Design, message: &mut Option<String>) {
        let Some(form) = &mut self.pipe else { return };
        ui.separator();
        ui.strong(reference_label(form.number));
        let (save, cancel) = ui
            .horizontal_wrapped(|ui| {
                let diameter = field(ui, "Pipe Diameter", &mut form.diameter);
                if std::mem::take(&mut form.focus) {
                    diameter.request_focus();
                }
                let label = t("Line Height Represents");
                let caption = ui.label(label);
                let level = egui::ComboBox::from_id_salt("pipe-level")
                    .selected_text(level_label(form.level))
                    .show_ui(ui, |ui| {
                        for value in [PipeLevel::Invert, PipeLevel::Crown] {
                            ui.selectable_value(&mut form.level, value, level_label(value));
                        }
                    })
                    .response
                    .labelled_by(caption.id);
                record_widget(ui, &level, label, "combobox", None);
                let save = choose_button(ui, "Apply Pipe");
                (save, choose_button(ui, "Cancel Pipe Edit"))
            })
            .inner;
        if cancel {
            self.pipe = None;
            *message = None;
        } else if save {
            let pipe = Pipe { diameter: decimal(&form.diameter).unwrap_or(0.0), level: form.level };
            if !pipe.valid() {
                *message = Some(t("Enter a positive pipe diameter in drawing units.").into());
                return;
            }
            if let Some(reference) = design.references.iter_mut().find(|reference| reference.number == form.number) {
                reference.pipe = Some(pipe);
            }
            self.pipe = None;
            *message = None;
        }
    }
}

fn add_selection(app: &CadApp, design: &mut Design, selection: &[String]) -> Result<(), String> {
    let doc = app.session.doc().map_err(|error| error.to_string())?;
    let mut handles = HashSet::new();
    let mut added = Vec::new();
    let mut remaining = MAX_REFERENCE_VERTICES;
    let axis = Handle::parse_hex(&design.axis);
    for (handle, existing) in
        design.references.iter().map(|reference| (&reference.handle, true)).chain(selection.iter().map(|handle| (handle, false)))
    {
        let Some(handle) = Handle::parse_hex(handle) else { continue };
        if (!existing && Some(handle) == axis) || !handles.insert(handle) {
            continue;
        }
        let Some(entity) = doc.model.get(handle).filter(|entity| road::is_reference_entity(entity)) else { continue };
        let path = cadcraft_doc::terrain::source_vertices(entity, remaining).map_err(t)?;
        if !path.windows(2).any(|pair| pair[0].xy() != pair[1].xy()) {
            continue;
        }
        remaining -= path.len();
        if !existing {
            let mode = if junction_guide_label(entity).is_some() { ReferenceMode::Elevation } else { ReferenceMode::from_points(&path) };
            added.push((handle, mode));
        }
    }
    if added.is_empty() {
        return Err(t("Select new lines or polylines with a horizontal extent in the drawing.").into());
    }
    if design.references.len() + added.len() > MAX_REFERENCES {
        return Err(t("The road exceeds the limit on reference lines.").into());
    }
    let first = next_line_number(design);
    let count = u32::try_from(added.len()).map_err(|error| error.to_string())?;
    if first == u32::MAX || first.checked_add(count - 1).is_none() {
        return Err(t("There are no available line numbers.").into());
    }
    design.references.extend(added.into_iter().enumerate().map(|(index, (handle, mode))| ReferenceLine {
        number: first + index as u32,
        handle: handle.hex(),
        mode,
        pipe: None,
    }));
    Ok(())
}

pub(super) fn reference_label(number: u32) -> String {
    crate::tf!("Reference {number}", number = number)
}

pub(super) fn part_label(part: ReferencePoint) -> &'static str {
    t(match part {
        ReferencePoint::Line => "Line Point",
        ReferencePoint::LeftEdge => "Pipe Left Edge",
        ReferencePoint::RightEdge => "Pipe Right Edge",
        ReferencePoint::Crown => "Pipe Crown",
        ReferencePoint::Invert => "Pipe Invert",
    })
}

fn level_label(level: PipeLevel) -> &'static str {
    part_label(match level {
        PipeLevel::Invert => ReferencePoint::Invert,
        PipeLevel::Crown => ReferencePoint::Crown,
    })
}

pub(super) fn source(ui: &mut egui::Ui, source: &mut String, part: &mut ReferencePoint, lines: &[ReferenceLine]) {
    let number = source.trim().parse::<u32>().ok();
    let eligible = || lines.iter().filter(|line| line.mode != ReferenceMode::Plan);
    let mut selected = eligible().find(|line| Some(line.number) == number);
    let label = t("Reference Line");
    let caption = ui.label(label);
    let response = egui::ComboBox::from_id_salt("source-reference-line")
        .selected_text(selected.map_or_else(|| t("Choose a Reference").into(), |line| reference_label(line.number)))
        .show_ui(ui, |ui| {
            for line in eligible() {
                if ui.selectable_label(Some(line.number) == number, reference_label(line.number)).clicked() {
                    *source = line.number.to_string();
                    selected = Some(line);
                    if line.pipe.is_none() {
                        *part = ReferencePoint::Line;
                    }
                }
            }
        })
        .response
        .labelled_by(caption.id);
    record_widget(ui, &response, label, "combobox", None);
    if selected.is_some_and(|line| line.pipe.is_some()) {
        let label = t("Reference Point");
        let caption = ui.label(label);
        let response = egui::ComboBox::from_id_salt("source-reference-point")
            .selected_text(part_label(*part))
            .show_ui(ui, |ui| {
                for value in std::iter::once(ReferencePoint::Line).chain(ReferencePoint::PIPE_POINTS) {
                    ui.selectable_value(part, value, part_label(value));
                }
            })
            .response
            .labelled_by(caption.id);
        record_widget(ui, &response, label, "combobox", None);
    }
}

pub(super) fn describe(reference: SectionReference, show_elevations: bool) -> String {
    let mut label = reference_label(reference.number);
    if reference.plan_only {
        return crate::tf!("{label} · Offset {offset}", label = label, offset = format!("{:.3}", reference.line.x));
    }
    if show_elevations {
        label = crate::tf!("{label} · Elevation {height}", label = label, height = format!("{:.3}", reference.line.y));
    }
    if let Some(pipe) = reference.pipe { crate::tf!("{label} · Pipe diameter {diameter}", label = label, diameter = pipe.diameter) } else { label }
}

pub(super) fn paint_plan(
    ui: &mut egui::Ui,
    painter: &Painter,
    references: &[SectionReference],
    selectable: bool,
    selected: Option<u32>,
    project_x: impl Fn(f64) -> f32,
) -> Option<u32> {
    let tokens = Tokens::get();
    let rect = painter.clip_rect().shrink(5.0);
    let mut picked = None;
    let mut references: Vec<_> = references.iter().filter(|reference| reference.plan_only).collect();
    references.sort_by(|a, b| a.line.x.total_cmp(&b.line.x));
    let mut label_ends = [f32::NEG_INFINITY; 3];
    for reference in references {
        let x = project_x(reference.line.x);
        if !rect.x_range().contains(x) {
            continue;
        }
        let number = reference.number;
        let active = selected == Some(number);
        let mut highlight = active;
        let start = egui::pos2(x, rect.top());
        let end = egui::pos2(x, rect.bottom() - 22.0);
        if selectable {
            let hit = Rect::from_two_pos(start - vec2(8.0, 0.0), end + vec2(8.0, 0.0)).intersect(rect);
            let button = ui.interact(hit, ui.scope_id().with(("road-reference-width", number)), egui::Sense::click());
            let name =
                crate::tf!("{reference} · Width · Offset {offset}", reference = reference_label(number), offset = format!("{:.3}", reference.line.x));
            button.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, &name));
            record_widget(ui, &button, &name, "button", Some(active));
            highlight |= button.hovered() || button.has_focus();
            if button.on_hover_text(name).clicked() {
                picked = Some(number);
            }
        }
        let color = if highlight { tokens.hover } else { tokens.icon_point };
        let stroke = Stroke::new(if highlight { 2.5 } else { 1.3 }, color);
        painter.extend(egui::Shape::dashed_line(&[start, end], stroke, 5.0, 4.0));
        let lane = label_ends.iter().position(|&right| x >= right).unwrap_or(label_ends.len() - 1);
        label_ends[lane] = x + 24.0;
        painter.text(start + vec2(4.0, 3.0 + lane as f32 * 14.0), Align2::LEFT_TOP, number.to_string(), crate::theme::small(), color);
    }
    picked
}

pub(super) fn paint(
    ui: &mut egui::Ui,
    painter: &Painter,
    references: &[SectionReference],
    selectable: bool,
    selected: Option<(u32, ReferencePoint)>,
    project: impl Fn(f64, f64) -> Pos2,
    show_elevations: bool,
) -> Option<(u32, ReferencePoint)> {
    let tokens = Tokens::get();
    let clip = painter.clip_rect();
    let mut picked = None;
    for &reference in references.iter().filter(|reference| !reference.plan_only) {
        let color = tokens.icon_point;
        let mut parts: &[ReferencePoint] = &[ReferencePoint::Line];
        let mut handle_size = 24.0;
        if let Some((center, radius)) = reference.circle() {
            let at = project(center.x, center.y);
            let rx = (project(center.x + radius, center.y).x - at.x).abs();
            let ry = (project(center.x, center.y + radius).y - at.y).abs();
            let stroke = Stroke::new(1.6, color);
            if (rx - ry).abs() < 0.01 {
                painter.circle_stroke(at, rx, stroke);
            } else {
                painter.add(egui::Shape::ellipse_stroke(at, vec2(rx, ry), stroke));
            }
            handle_size = (rx.min(ry) * 1.25).clamp(2.0, 24.0);
            parts = &ReferencePoint::PIPE_POINTS;
        }
        let number_at = reference.point(ReferencePoint::Crown).unwrap_or(reference.line);
        let number_at = project(number_at.x, number_at.y);
        if clip.contains(number_at) {
            let label = if show_elevations { format!("{} · {:.3}", reference.number, reference.line.y) } else { reference.number.to_string() };
            painter.text(number_at + vec2(0.0, -11.0), Align2::CENTER_BOTTOM, label, crate::theme::small(), color);
        }
        for &part in parts {
            let Some(point) = reference.point(part) else { continue };
            let at = project(point.x, point.y);
            if !clip.contains(at) {
                continue;
            }
            let active = selected == Some((reference.number, part));
            let mut highlight = active;
            if selectable {
                let hit = Rect::from_center_size(at, egui::Vec2::splat(handle_size)).intersect(clip);
                let button = ui.interact(hit, ui.scope_id().with(("road-reference-point", reference.number, part as u8)), egui::Sense::click());
                let name = crate::tf!(
                    "{reference} · {point} · Offset {offset} · Elevation {height}",
                    reference = reference_label(reference.number),
                    point = part_label(part),
                    offset = format!("{:.3}", point.x),
                    height = format!("{:.3}", point.y)
                );
                button.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, &name));
                record_widget(ui, &button, &name, "button", Some(active));
                highlight |= button.hovered() || button.has_focus();
                if button.on_hover_text(name).clicked() {
                    picked = Some((reference.number, part));
                }
            }
            painter.circle_filled(at, if highlight { 4.5 } else { 2.7 }, if highlight { tokens.hover } else { color });
        }
    }
    picked
}
