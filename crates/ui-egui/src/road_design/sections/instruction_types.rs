//! Type-specific controls layered on the existing numbered section editor.
//! Behavior references are listed in docs/roadmap.d/road-instruction-types.md.
use cadcraft_doc::road::{ReferenceLine, SectionConnection, SectionConstruction, SectionDitch, SectionOffsetMode};
use cadcraft_geom::terrain::road::ExtensionSide;

use super::{ConnectionDraft, Draft, decimal, field, layer_name, source_fields};
use crate::{control::record_widget, i18n::t, road_design::choose_button};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    General,
    OffsetSlope,
    OffsetHeight,
    CatchSlope,
    IntersectSlopes,
    SlopeToHeight,
    Connect,
}

impl Kind {
    pub(super) fn offset_mode(self) -> Option<SectionOffsetMode> {
        match self {
            Self::OffsetSlope => Some(SectionOffsetMode::Slope),
            Self::OffsetHeight => Some(SectionOffsetMode::Height),
            _ => None,
        }
    }

    pub(super) fn from_offset_mode(mode: Option<SectionOffsetMode>) -> Self {
        match mode {
            Some(SectionOffsetMode::Slope) => Self::OffsetSlope,
            Some(SectionOffsetMode::Height) => Self::OffsetHeight,
            None => Self::General,
        }
    }

    fn label(self) -> &'static str {
        t(match self {
            Self::General => "General Offset",
            Self::OffsetSlope => "Offset and Slope",
            Self::OffsetHeight => "Offset and Height",
            Self::CatchSlope => "Cut or Fill Slope",
            Self::IntersectSlopes => "Intersect Two Slopes",
            Self::SlopeToHeight => "Slope to Height",
            Self::Connect => "Connect Points",
        })
    }

    pub(super) fn select(value: &mut Self, ui: &mut egui::Ui, has_target_layer: bool) {
        if *value == Self::CatchSlope && !has_target_layer {
            *value = Self::General;
        }
        ui.horizontal_wrapped(|ui| {
            let label = t("Instruction Type");
            let caption = ui.label(label);
            let response = craft_ui::ComboBox::from_id_salt("section-instruction-type")
                .selected_text(value.label())
                .show_ui(ui, |ui| {
                    for kind in [
                        Self::OffsetSlope,
                        Self::OffsetHeight,
                        Self::CatchSlope,
                        Self::IntersectSlopes,
                        Self::SlopeToHeight,
                        Self::Connect,
                        Self::General,
                    ] {
                        let option =
                            ui.add_enabled(kind != Self::CatchSlope || has_target_layer, egui::Button::new(kind.label()).selected(*value == kind));
                        if option.clicked() {
                            *value = kind;
                        }
                    }
                })
                .response
                .labelled_by(caption.id);
            record_widget(ui, &response, label, "combobox", None);
        });
    }

    pub(super) fn start(self, draft: &mut Draft, extra: u32, target: Option<&str>) {
        draft.kind = self;
        match self {
            Self::Connect | Self::IntersectSlopes => {
                draft.source.clear();
                draft.source_layer = None;
                draft.connection = Some(ConnectionDraft { end_number: extra, end: None, pick_first: true });
                draft.form = (self == Self::IntersectSlopes).then(|| Form::Intersection { grades: Default::default() });
            }
            Self::SlopeToHeight => {
                draft.form = Some(Form::Height { grade: String::new(), height: String::new(), side: ExtensionSide::Right });
            }
            Self::CatchSlope => {
                draft.form = Some(Form::Catch {
                    target: target.map(str::to_owned),
                    side: ExtensionSide::Right,
                    cut: String::new(),
                    fill: String::new(),
                    ditch: String::new(),
                    ditch_number: extra,
                });
            }
            _ => {}
        }
    }
}

pub(super) enum Form {
    Height { grade: String, height: String, side: ExtensionSide },
    Intersection { grades: [String; 2] },
    Catch { target: Option<String>, side: ExtensionSide, cut: String, fill: String, ditch: String, ditch_number: u32 },
}

impl Form {
    pub(super) fn read(&self, end: Option<&SectionConnection>) -> Option<SectionConstruction> {
        let optional = |text: &str| if text.trim().is_empty() { Some(None) } else { decimal(text).map(Some) };
        Some(match self {
            Self::Height { grade, height, side } => {
                SectionConstruction::SlopeToHeight { grade: decimal(grade)?, height: decimal(height)?, side: *side }
            }
            Self::Intersection { grades } => {
                let end = end?;
                SectionConstruction::IntersectSlopes {
                    other: end.from,
                    other_layer: end.from_layer.clone(),
                    other_reference: end.from_reference,
                    first_grade: decimal(&grades[0])?,
                    second_grade: decimal(&grades[1])?,
                }
            }
            Self::Catch { target, side, cut, fill, ditch, ditch_number } => SectionConstruction::CatchSlope {
                target_layer: target.clone()?,
                side: *side,
                cut: optional(cut)?,
                fill: optional(fill)?,
                ditch: optional(ditch)?.filter(|width| *width != 0.0).map(|width| SectionDitch { number: *ditch_number, width }),
            },
        })
    }

    pub(super) fn edit(shape: &SectionConstruction) -> (Self, Option<ConnectionDraft>) {
        let text = |number: Option<f64>| number.map_or_else(String::new, |v| v.to_string());
        match shape {
            SectionConstruction::SlopeToHeight { grade, height, side } => {
                (Self::Height { grade: grade.to_string(), height: height.to_string(), side: *side }, None)
            }
            SectionConstruction::IntersectSlopes { other, other_layer, other_reference, first_grade, second_grade } => (
                Self::Intersection { grades: [first_grade.to_string(), second_grade.to_string()] },
                Some(ConnectionDraft {
                    end_number: 0,
                    pick_first: false,
                    end: Some(SectionConnection { number: 0, from: *other, from_layer: other_layer.clone(), from_reference: *other_reference }),
                }),
            ),
            SectionConstruction::CatchSlope { target_layer, side, cut, fill, ditch } => (
                Self::Catch {
                    target: Some(target_layer.clone()),
                    side: *side,
                    cut: text(*cut),
                    fill: text(*fill),
                    ditch: text(ditch.map(|ditch| ditch.width)),
                    ditch_number: ditch.map_or(0, |ditch| ditch.number),
                },
                None,
            ),
        }
    }
}

pub(super) fn show(ui: &mut egui::Ui, draft: &mut Draft, earlier: &[&str], references: &[ReferenceLine]) {
    if let Some(connection) = &mut draft.connection {
        pick_pair(ui, connection);
    } else {
        source_fields(ui, draft, earlier, references);
    }
    ui.horizontal_wrapped(|ui| match &mut draft.form {
        Some(Form::Height { grade, height, side }) => {
            field(ui, "Slope (%)", grade);
            field(ui, "Height Difference", height);
            side_choice(ui, side);
        }
        Some(Form::Intersection { grades }) => {
            field(ui, "First Slope (%)", &mut grades[0]);
            field(ui, "Second Slope (%)", &mut grades[1]);
            ui.label(t("Both slopes run toward the other point."));
        }
        Some(Form::Catch { target, side, cut, fill, ditch, .. }) => {
            let label = t("Catch Layer");
            let name = ui.label(label);
            let combo = craft_ui::ComboBox::from_id_salt("section-catch-layer")
                .selected_text(target.as_deref().map_or(t("Choose a layer"), layer_name))
                .show_ui(ui, |ui| {
                    for &layer in earlier {
                        ui.selectable_value(target, Some(layer.to_owned()), layer_name(layer));
                    }
                })
                .response
                .labelled_by(name.id);
            record_widget(ui, &combo, label, "combobox", None);
            side_choice(ui, side);
            field(ui, "Cut Slope (%)", cut).on_hover_text(t("Enter a positive rise or leave blank."));
            field(ui, "Fill Slope (%)", fill).on_hover_text(t("Enter a positive slope magnitude or leave blank."));
            field(ui, "Ditch Bottom Width", ditch).on_hover_text(t("Optional flat bottom before the cut slope."));
        }
        None => {}
    });
}

pub(super) fn pick_pair(ui: &mut egui::Ui, connection: &mut ConnectionDraft) {
    if choose_button(ui, "Pick First Point") {
        connection.pick_first = true;
    }
    if choose_button(ui, "Pick Second Point") {
        connection.pick_first = false;
    }
    let step = if connection.pick_first {
        "Choose the first point or elevation reference."
    } else if connection.end.is_none() {
        "Choose the second point or elevation reference."
    } else {
        "Both endpoints are selected."
    };
    let status = ui.label(t(step));
    ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
}

fn side_choice(ui: &mut egui::Ui, direction: &mut ExtensionSide) {
    let label = t("Side");
    let caption = ui.label(label);
    let name = |side| if side == ExtensionSide::Left { t("Left") } else { t("Right") };
    let combo = craft_ui::ComboBox::from_id_salt("construction-side")
        .selected_text(name(*direction))
        .show_ui(ui, |ui| {
            for side in [ExtensionSide::Left, ExtensionSide::Right] {
                ui.selectable_value(direction, side, name(side));
            }
        })
        .response
        .labelled_by(caption.id);
    record_widget(ui, &combo, label, "combobox", None);
}
