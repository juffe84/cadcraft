//! Road surface form. All drawing changes go through registered commands.
use std::collections::BTreeMap;

use cadcraft_doc::road::{Design, Template, WidthControl};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{CadApp, Pick, control::record_widget, i18n::t};

mod live;
mod sections;
pub(crate) use live::paint_preview;

pub(crate) const COMMAND: &str = "ui.terrain.road";
pub(crate) const DIALOG: &str = "road_design";

#[derive(Clone, Deserialize)]
struct Axis {
    name: String,
    handle: String,
    range: [f64; 2],
}

#[derive(Default)]
pub(crate) struct State {
    document: Option<u64>,
    axes: Vec<Axis>,
    roads: Vec<String>,
    working_roads: BTreeMap<String, WorkingRoad>,
    design: Option<Design>,
    message: Option<String>,
    focus: bool,
    detached: bool,
    show_surface_options: bool,
    section: sections::Editor,
    live: live::Preview,
}

struct WorkingRoad {
    design: Design,
    section: sections::Editor,
}

impl State {
    fn road_names(&self) -> Vec<String> {
        let mut names = self.roads.clone();
        for design in self.working_roads.values().map(|road| &road.design).chain(self.design.iter()) {
            if !names.iter().any(|name| name.eq_ignore_ascii_case(&design.name)) {
                names.push(design.name.clone());
            }
        }
        names
    }

    fn activate(&mut self, design: Design, section: sections::Editor) {
        let next = design.name.to_ascii_lowercase();
        self.working_roads.remove(&next);
        self.section.cancel_station_pick();
        let previous_section = std::mem::replace(&mut self.section, section);
        if let Some(previous) = self.design.replace(design)
            && !previous.name.eq_ignore_ascii_case(&next)
        {
            self.working_roads.insert(previous.name.to_ascii_lowercase(), WorkingRoad { design: previous, section: previous_section });
        }
        self.live = live::Preview::default();
        self.message = None;
    }
}

fn new_design(name: String) -> Design {
    Design {
        name,
        axis: String::new(),
        range: [0.0, 0.0],
        interval: 1.0,
        centerline_number: 1,
        left: WidthControl { width: 0.0, edges: Vec::new() },
        right: WidthControl { width: 0.0, edges: Vec::new() },
        crossfall: Vec::new(),
        top: Template { inherit: false, rules: Vec::new() },
        layers: Vec::new(),
        references: Vec::new(),
        combination: None,
        skip_invalid_lines: false,
    }
}

fn set_axis(design: &mut Design, axis: &Axis) {
    design.axis.clone_from(&axis.handle);
    design.range = axis.range;
}

fn fresh_design(app: &CadApp, state: &State) -> Design {
    let doc = app.session.doc().ok();
    let names = state.road_names();
    let name = std::iter::once(t("Road").to_owned())
        .chain((2..).map(|n| crate::tf!("Road {n}", n = n)))
        .find(|name| {
            !names.iter().any(|used| used.eq_ignore_ascii_case(name))
                && doc.is_none_or(|doc| {
                    let top = format!("{name} - Top");
                    let strings = format!("{top} - Lines");
                    !doc.groups.iter().any(|group| [&*name, &top, &strings].iter().any(|n| group.name.eq_ignore_ascii_case(n)))
                })
        })
        .unwrap_or_else(|| t("Road").into());
    let mut design = new_design(name);
    if let Some(axis) = state.axes.first() {
        set_axis(&mut design, axis);
    }
    design
}

pub(crate) fn available(app: &CadApp) -> bool {
    app.session.state().is_ok_and(|d| d.space == cadcraft_doc::Space::Model && d.block_editor().is_none())
}

pub(crate) fn picking_station(app: &CadApp) -> bool {
    is_open(app) && app.road_design.section.picking_station()
}

pub(crate) fn detached(app: &CadApp) -> bool {
    app.road_design.detached
}

fn is_open(app: &CadApp) -> bool {
    detached(app) || app.ui.dialog.as_deref() == Some(DIALOG)
}

pub(crate) fn cancel_station_pick(app: &mut CadApp) -> bool {
    if !picking_station(app) {
        return false;
    }
    app.road_design.section.cancel_station_pick();
    app.road_design.message = None;
    true
}

pub(crate) fn pick_station(app: &mut CadApp, point: cadcraft_geom::Vec2) {
    let Some(design) = &app.road_design.design else { return };
    let [from, to] = design.range;
    let params = json!({"axis":design.axis, "point":[point.x, point.y]});
    app.road_design.message = match app.run("tin.road.station", params) {
        Ok(value) => value["station"]
            .as_f64()
            .and_then(|station| app.road_design.section.pick_station(station.clamp(from, to), [from, to]).err().map(|message| t(message).to_owned())),
        Err(error) => Some(error),
    };
}

pub(crate) fn open(app: &mut CadApp) -> Result<Value, String> {
    if !available(app) {
        return Err(t("Open the Model tab to design a road.").into());
    }
    app.road_design.focus = true;
    app.ui.dialog = Some(DIALOG.into());
    Ok(Value::Null)
}

fn reload(app: &mut CadApp, state: &mut State) -> Result<(), String> {
    let value = app.run("tin.road.axis", json!({}))?;
    state.axes = serde_json::from_value(value["axes"].clone()).map_err(|e| e.to_string())?;
    let value = app.run("tin.road.list", json!({}))?;
    state.roads = serde_json::from_value(value["roads"].clone()).map_err(|e| e.to_string())?;
    Ok(())
}

fn load(app: &mut CadApp, name: &str) -> Result<Design, String> {
    app.run("tin.road.get", json!({"name":name})).and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string()))
}

fn choose_button(ui: &mut egui::Ui, label: &'static str) -> bool {
    enabled_button(ui, label, true)
}

fn enabled_button(ui: &mut egui::Ui, label: &'static str, enabled: bool) -> bool {
    let button = ui.add_enabled(enabled, egui::Button::new(t(label)));
    record_widget(ui, &button, t(label), "button", None);
    button.clicked()
}

fn set_instruction_status(app: &mut CadApp, result: Result<(), String>, success: &'static str) -> Result<Value, String> {
    let message = result.as_ref().err().cloned().unwrap_or_else(|| t(success).into());
    app.road_design.message = Some(message);
    result.map(|()| Value::Null)
}

fn save_instructions(app: &mut CadApp, design: Design) {
    let name = format!("{}.road.json", design.name);
    app.pick_then(Pick::Save(name), move |app, path| {
        let result = serde_json::to_value(design)
            .map_err(|error| error.to_string())
            .and_then(|design| app.run("tin.road.instructions.save", json!({"path":path, "design":design})))
            .map(|_| ());
        set_instruction_status(app, result, "Road instructions saved.")
    });
}

fn load_instructions(app: &mut CadApp) {
    app.pick_then(Pick::RoadInstructions, |app, path| {
        let result = app
            .run("tin.road.instructions.load", json!({"path":path}))
            .and_then(|value| serde_json::from_value::<Design>(value).map_err(|error| error.to_string()))
            .map(|design| {
                app.road_design.activate(design, sections::Editor::default());
            });
        set_instruction_status(app, result, "Road instructions loaded.")
    });
}

fn export_landxml(app: &mut CadApp, design: Design) {
    let name = format!("{}.xml", design.name);
    app.pick_then(Pick::Save(name), move |app, path| {
        let result = app.run("export", json!({"path":path, "format":"landxml", "roadDesign":design}));
        match &result {
            Ok(value) => app.road_design.message = Some(road_status(value, "roadWarnings", "Road LandXML exported.")),
            Err(error) => app.road_design.message = Some(error.clone()),
        }
        result
    });
}

fn road_status(report: &Value, key: &str, success: &'static str) -> String {
    let Some(warnings) = report[key].as_array().filter(|warnings| !warnings.is_empty()) else { return t(success).into() };
    for warning in warnings {
        if let Some(omission) = warning["omitted"].as_array().and_then(|items| items.first()) {
            let name = warning["layer"].as_str().unwrap_or_default();
            let lines = omission["lines"].as_array().into_iter().flatten().map(Value::to_string).collect::<Vec<_>>().join(", ");
            let from = format!("{:.3}", omission["stations"][0].as_f64().unwrap_or_default());
            let to = format!("{:.3}", omission["stations"][1].as_f64().unwrap_or_default());
            return format!(
                "{} {}",
                t(success),
                crate::tf!("Partial result. Lines {lines} on {name} omitted at {from}–{to}.", lines = lines, name = name, from = from, to = to)
            );
        }
    }
    format!("{} {}", t(success), t("Some road surfaces are incomplete."))
}

fn combination_controls(ui: &mut egui::Ui, design: &mut Design) {
    let label = t("Skip Invalid Road Lines");
    let skip = ui.checkbox(&mut design.skip_invalid_lines, label);
    record_widget(ui, &skip, label, "checkbox", Some(design.skip_invalid_lines));
    if design.layers.is_empty() {
        return;
    }
    let label = t("Combine Road Surfaces (Lowest)");
    let mut enabled = design.combination.is_some();
    let checkbox = ui.checkbox(&mut enabled, label);
    record_widget(ui, &checkbox, label, "checkbox", Some(enabled));
    if checkbox.changed() {
        let name = std::iter::once("Combined".to_owned())
            .chain((2..).map(|n| format!("Combined {n}")))
            .find(|name| !design.layers.iter().any(|layer| layer.name.eq_ignore_ascii_case(name)))
            .unwrap_or_default();
        design.combination =
            enabled.then(|| cadcraft_doc::road::SurfaceCombination { base: "Top".into(), inset: design.layers[0].name.clone(), name });
    }
    if let Some(combination) = &mut design.combination {
        ui.horizontal_wrapped(|ui| {
            for (label, value) in [("Base Surface", &mut combination.base), ("Inset Surface", &mut combination.inset)] {
                let caption = ui.label(t(label));
                let response = egui::ComboBox::from_id_salt(label)
                    .selected_text(value.as_str())
                    .show_ui(ui, |ui| {
                        for name in std::iter::once("Top").chain(design.layers.iter().map(|layer| layer.name.as_str())) {
                            if ui.selectable_label(value == name, name).clicked() {
                                *value = name.to_owned();
                            }
                        }
                    })
                    .response
                    .labelled_by(caption.id);
                record_widget(ui, &response, t(label), "combobox", None);
            }
        });
    }
}

pub(crate) fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    if !available(app) {
        app.road_design.detached = false;
        app.road_design.section.cancel_station_pick();
        *open = false;
        return;
    }
    let doc = app.session.state().ok().map(|state| state.uid);
    let mut state = std::mem::take(&mut app.road_design);
    let focus = std::mem::take(&mut state.focus);
    let native_windows = !ctx.embed_viewports();
    let detached = state.detached && native_windows;
    if state.document != doc {
        state = State { document: doc, detached, ..Default::default() };
    }
    if state.design.is_none() || focus {
        if let Err(error) = reload(app, &mut state) {
            state.message = Some(error);
        }
        if state.design.is_none() {
            state.design = Some(match state.roads.first() {
                Some(name) => load(app, name).unwrap_or_else(|error| {
                    state.message = Some(error);
                    fresh_design(app, &state)
                }),
                None => fresh_design(app, &state),
            });
        }
    }

    let selection: Vec<_> = app.session.selection().iter().map(|handle| handle.hex()).collect();
    let roads = state.road_names();
    let show_road_picker = roads.len() > 1 || !state.roads.is_empty();
    let mut load_name = None;
    let mut create = false;
    let mut build = false;
    let mut edit_surface = None;
    let mut save_file = false;
    let mut load_file = false;
    let mut export_file = false;
    let mut toggle_window = false;
    show_window(ctx, open, detached, focus, |ui, compact| {
        if !compact {
            ui.set_min_height(ui.available_height());
        }
        let Some(design) = &mut state.design else { return };
        if show_road_picker {
            ui.horizontal_wrapped(|ui| {
                let caption = ui.label(t("Road"));
                let response = egui::ComboBox::from_id_salt("saved-road")
                    .selected_text(&design.name)
                    .show_ui(ui, |ui| {
                        for name in &roads {
                            if ui.selectable_label(name.eq_ignore_ascii_case(&design.name), name).clicked()
                                && !name.eq_ignore_ascii_case(&design.name)
                            {
                                load_name = Some(name.clone());
                            }
                        }
                    })
                    .response
                    .labelled_by(caption.id);
                record_widget(ui, &response, t("Road"), "combobox", None);
                create = choose_button(ui, "New Road");
            });
        }
        if !design.axis.is_empty() {
            state.section.layers(ui, design, &mut state.message);
        }
        ui.horizontal_wrapped(|ui| {
            if !state.axes.is_empty() {
                let caption = ui.label(t("Centerline"));
                let active = state.axes.iter().find(|axis| axis.handle == design.axis);
                let combo = egui::ComboBox::from_id_salt("road-axis")
                    .selected_text(active.map_or(if design.axis.is_empty() { t("Choose a centerline") } else { &design.axis }, |axis| &axis.name))
                    .show_ui(ui, |ui| {
                        let mut picked = None;
                        for axis in &state.axes {
                            if ui.selectable_label(axis.handle == design.axis, &axis.name).clicked() {
                                picked = Some(axis);
                            }
                        }
                        picked
                    });
                record_widget(ui, &combo.response.labelled_by(caption.id), t("Centerline"), "combobox", None);
                if let Some(axis) = combo.inner.flatten() {
                    set_axis(design, axis);
                }
            }
            if choose_button(ui, "Use Selected Centerline") {
                state.message = match selection.as_slice() {
                    [handle] => match app
                        .run("tin.road.axis", json!({"handle":handle}))
                        .and_then(|value| serde_json::from_value::<Axis>(value).map_err(|e| e.to_string()))
                    {
                        Ok(axis) => {
                            set_axis(design, &axis);
                            None
                        }
                        Err(message) => Some(message),
                    },
                    _ => Some(t("Select one open line or polyline on the canvas.").into()),
                };
            }
            let label = t("Section Interval");
            let caption = ui.label(label);
            let response =
                ui.add(egui::DragValue::new(&mut design.interval).speed(0.1).max_decimals(4).range(0.0001..=f64::MAX)).labelled_by(caption.id);
            record_widget(ui, &response, label, "slider", None);
            if !app.services.no_file_system {
                if app.services.pick_save.is_some() {
                    save_file = enabled_button(ui, "Save Instructions…", !design.axis.is_empty());
                }
                if app.services.pick_road_instructions.is_some() {
                    load_file = choose_button(ui, "Load Instructions…");
                }
            }
            if !design.axis.is_empty() {
                let label = t("Road Surface Options");
                let button = ui.add(egui::Button::new(label).selected(state.show_surface_options));
                if button.clicked() {
                    state.show_surface_options = !state.show_surface_options;
                }
                record_widget(ui, &button, label, "button", Some(state.show_surface_options));
                ui.ctx().accesskit_node_builder(button.id, |node| node.set_expanded(state.show_surface_options));
            }
            if native_windows {
                toggle_window = choose_button(ui, if detached { "Move to Main Window" } else { "Open in Separate Window" });
            }
            if !show_road_picker {
                create = choose_button(ui, "New Road");
            }
        });
        if state.show_surface_options && !design.axis.is_empty() {
            ui.group(|ui| combination_controls(ui, design));
        }
        if compact || design.axis.is_empty() {
            state.section.graph(app, ui, design);
        } else {
            let width = ui.available_width();
            let footer = 2.0 * (ui.spacing().interact_size.y + ui.spacing().item_spacing.y);
            let height = (ui.available_height() - footer).max(225.0);
            ui.allocate_ui(egui::vec2(width, height), |ui| {
                egui::Panel::right("road-instructions-sidebar")
                    .default_size((width * 0.30).clamp(205.0, 360.0))
                    .size_range(190.0..=(width * 0.48).min(540.0))
                    .resizable(true)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.strong(t("Instructions"));
                        egui::ScrollArea::vertical().id_salt("road-instructions").show(ui, |ui| {
                            state.section.instruction_list(ui, design, &mut state.message);
                        });
                    });
                state.section.graph(app, ui, design);
                egui::ScrollArea::vertical()
                    .id_salt("road-instruction-form")
                    .min_scrolled_height(0.0)
                    .max_height(ui.available_height().max(64.0))
                    .show(ui, |ui| {
                        state.section.reference_controls(app, ui, design, &selection, &mut state.message);
                        state.section.instruction_form(ui, &mut app.session, design, &selection, &mut state.message);
                    });
            });
        }
        if let Some(status) = state.live.status() {
            let response = ui.label(status);
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_live(egui::accesskit::Live::Polite));
        }
        if !design.axis.is_empty() {
            ui.separator();
            if compact {
                state.section.reference_controls(app, ui, design, &selection, &mut state.message);
                state.section.instruction_form(ui, &mut app.session, design, &selection, &mut state.message);
                ui.strong(t("Instructions"));
                state.section.instruction_list(ui, design, &mut state.message);
            }
            ui.horizontal_wrapped(|ui| {
                if design.top.inherit || !design.top.rules.is_empty() {
                    build = enabled_button(ui, "Build Road Surfaces", !state.section.is_editing());
                    if app.services.pick_save.is_some() {
                        export_file = enabled_button(ui, "Export Road LandXML…", !state.section.is_editing());
                    }
                }
                let surface = format!("{} - {}", design.name, state.section.selected_layer(design));
                if app.session.doc().is_ok_and(|doc| {
                    doc.groups.iter().any(|group| group.name == surface && group.description.starts_with(cadcraft_doc::road::SURFACE_PREFIX))
                }) && choose_button(ui, "Open in Surface Editor")
                {
                    edit_surface = Some(surface);
                }
            });
        }
        if let Some(message) = &state.message {
            let status = ui.label(message);
            ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
        }
    });
    state.detached = *open && (detached != toggle_window);
    if toggle_window && *open {
        if detached {
            app.ui.dialog = Some(DIALOG.into());
        }
        ctx.request_repaint();
    }

    if let Some(name) = load_name {
        if let Some(working) = state.working_roads.remove(&name.to_ascii_lowercase()) {
            state.activate(working.design, working.section);
        } else {
            match load(app, &name) {
                Ok(design) => state.activate(design, sections::Editor::default()),
                Err(error) => state.message = Some(error),
            }
        }
    }
    if create {
        let design = fresh_design(app, &state);
        state.activate(design, sections::Editor::default());
    }
    if let Some(name) = edit_surface {
        state.message = crate::surface_editor::open_surface(app, &name).err();
    }
    if build && let Some(design) = &mut state.design {
        design.name = design.name.trim().to_owned();
        design.crossfall.sort_by(|a, b| a.station.total_cmp(&b.station));
        state.message = match serde_json::to_value(&design).map_err(|e| e.to_string()).and_then(|value| app.run("tin.road.build", value)) {
            Ok(report) => {
                let _ = reload(app, &mut state);
                Some(road_status(&report, "warnings", "Road surfaces updated."))
            }
            Err(error) => Some(error),
        };
    }
    if *open
        && let Some(design) = state.design.as_ref().filter(|design| !design.axis.is_empty())
        && let Ok(drawing) = app.session.state()
    {
        state.live.update(ctx, drawing.doc.clone(), drawing.revision, design);
    }
    if !*open {
        state.section.cancel_station_pick();
    }
    app.road_design = state;
    if save_file && let Some(design) = app.road_design.design.clone() {
        save_instructions(app, design);
    } else if load_file {
        load_instructions(app);
    } else if export_file && let Some(design) = app.road_design.design.clone() {
        export_landxml(app, design);
    }
}

fn show_window(ctx: &egui::Context, open: &mut bool, detached: bool, focus: bool, mut contents: impl FnMut(&mut egui::Ui, bool)) {
    let is_compact = |size: egui::Vec2| size.y < 400.0 || size.x < 720.0;
    let title = t("Road Design");
    if detached {
        let id = egui::ViewportId::from_hash_of(DIALOG);
        let builder = egui::ViewportBuilder::default().with_title(title).with_inner_size([1100.0, 690.0]).with_min_inner_size([480.0, 370.0]);
        ctx.show_viewport_immediate(id, builder, |ui, class| {
            if class != egui::ViewportClass::EmbeddedWindow && ui.input(|input| input.viewport().close_requested()) {
                *open = false;
                return;
            }
            if focus && class != egui::ViewportClass::EmbeddedWindow {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            let compact = is_compact(ui.available_size());
            egui::CentralPanel::default().show(ui, |ui| {
                if compact {
                    egui::ScrollArea::vertical().show(ui, |ui| contents(ui, true));
                } else {
                    contents(ui, false);
                }
            });
        });
    } else {
        let bounds = ctx.content_rect();
        let compact = is_compact(bounds.size());
        egui::Window::new(title)
            .id(egui::Id::unique(DIALOG))
            .open(open)
            .default_size(egui::vec2(1000.0, 580.0))
            .min_size(egui::vec2(if compact { 340.0_f32.min(bounds.width()) } else { 720.0 }, 350.0_f32.min(bounds.height())))
            .constrain_to(bounds)
            .resizable(true)
            .vscroll(compact)
            .show(ctx, |ui| contents(ui, compact));
    }
}
