//! DPI accuracy panel
//!
//! The user moves the mouse a measured physical distance; the measured DPI is
//! the straight-line distance between where the movement started and where
//! it ended, in raw counts, divided by that distance. Using net displacement
//! (not the summed path) means wobble and an overshoot that is corrected
//! back to the mark do not inflate the result. Needs raw counts: the
//! window-system pointer is scaled by OS acceleration. The verdict and the
//! parsing of typed numbers are shared with the CLI test
//! ([`mouse_testkit::analysis::dpi`]).

use std::cell::RefCell;

use eframe::egui;

use super::clear_button;
use super::dpi_setting::{cancelled_edit, forget_typed_text, DpiSetting};
use super::measured_mouse::{self, MeasuredMouse};
use super::polling::raw_input_required_notice;
use crate::config::{DPI_DISTANCE_RANGE, DPI_TARGET_RANGE};
use crate::export::{DpiExport, DpiSampleExport};
use crate::input_bridge::{RawInputEvent, RawInputKind, Renamed};
use mouse_testkit::analysis::dpi::{
    clipping_note, deviation_pct, dpi_from_counts, judge, net_counts, parse_distance, parse_dpi,
    placement_error_pct, signed_pct, spoiled_by_clipping, summarize, DpiSummary, DpiVerdict,
    LengthUnit, MIN_SAMPLE_COUNTS, MM_PER_INCH, STAGE_FIT_PCT,
};
use mouse_testkit::analysis::stutter::ClipCheck;

/// Selectable target DPI and distance (inches): the ranges saved settings
/// are clamped to on load, so a value set here survives a restart.
const MIN_TARGET_DPI: u32 = *DPI_TARGET_RANGE.start();
const MAX_TARGET_DPI: u32 = *DPI_TARGET_RANGE.end();
const CM_PER_INCH: f32 = 2.54;
const MAX_DISTANCE_INCHES: f32 = *DPI_DISTANCE_RANGE.end();
const MIN_DISTANCE_INCHES: f32 = *DPI_DISTANCE_RANGE.start();
/// Distance offered until the user picks one, in each unit: long enough that
/// placing the mouse by hand changes the result by 2% only.
pub const DEFAULT_DISTANCE_INCHES: f32 = 4.0;
const DEFAULT_DISTANCE_CM: f32 = 10.0;

/// Measured DPI from the net displacement in counts over a known distance.
fn measured_dpi(net_dx: i64, net_dy: i64, distance_inches: f32) -> f32 {
    dpi_from_counts(
        net_counts(net_dx, net_dy),
        distance_inches as f64 * MM_PER_INCH,
    ) as f32
}

/// Accuracy score: 100% is exact, lower means deviation in either direction
/// (110% of target scores 90%).
fn accuracy_percent(measured: f32, target: u32) -> f32 {
    let raw = measured / target as f32 * 100.0;
    if raw > 100.0 { 200.0 - raw } else { raw }.max(0.0)
}

/// Up to two decimals, as the fields show them: "4", "10.16".
fn two_decimals(value: f32) -> f64 {
    (value as f64 * 100.0).round() / 100.0
}

const MOVE_SLOWLY: &str = "Move slowly, about 1-2 seconds for 10 cm (4 in).";

fn verdict_color(verdict: DpiVerdict) -> egui::Color32 {
    match verdict {
        DpiVerdict::Accurate => egui::Color32::GREEN,
        DpiVerdict::FarOff => egui::Color32::RED,
        DpiVerdict::NotJudged => egui::Color32::LIGHT_GRAY,
        DpiVerdict::TooShort
        | DpiVerdict::TooClose
        | DpiVerdict::OtherStage(_)
        | DpiVerdict::CheckSetup
        | DpiVerdict::SlightlyOff
        | DpiVerdict::SamplesDisagree => egui::Color32::YELLOW,
    }
}

/// A number the user types or drags. Text applies as it is typed, so that
/// SPACE starts a measurement with it even without Enter; text that is no
/// usable number, or cancelled with Esc, leaves the value from before the
/// edit.
struct NumberField {
    id: egui::Id,
    /// The field has the keyboard.
    editing: bool,
    /// Value when editing began.
    before: f64,
    /// Text typed since then, and whether it is a usable number.
    text: Option<(String, bool)>,
    /// Text that was refused, until the next number.
    refused: Option<String>,
}

impl NumberField {
    fn new() -> Self {
        Self {
            id: egui::Id::NULL,
            editing: false,
            before: 0.0,
            text: None,
            refused: None,
        }
    }

    /// Show the field; returns the new value and whether text was typed (or
    /// taken back: see [`Self::holds_number`]).
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        shown: f64,
        style: impl FnOnce(egui::DragValue<'_>) -> egui::DragValue<'_>,
        parse: impl Fn(&str) -> Option<f64>,
    ) -> (f64, bool) {
        let mut value = shown;
        if !self.editing {
            self.before = value;
        }
        let typed = RefCell::new(None);
        // Not `update_while_editing(false)`: the start mark, then SPACE,
        // often follows the number without Enter
        let field = egui::DragValue::new(&mut value).custom_parser(|text| {
            let number = parse(text);
            typed.replace(Some((text.to_string(), number.is_some())));
            number
        });
        let response = ui.add(style(field));
        self.id = response.id;
        if cancelled_edit(ui, &response) && self.editing {
            self.editing = false;
            self.text = None;
            return (self.before, true);
        }
        let was_editing = std::mem::replace(&mut self.editing, response.has_focus());
        if self.editing && !was_editing {
            self.text = None;
        }
        let typed = typed.into_inner();
        if typed.is_some() && !self.editing && self.text.is_none() {
            // egui reads the field again when it loses the keyboard. It was
            // only looked at, and the unit may have been changed since.
            return (shown, false);
        }
        let was_typed = typed.is_some();
        if let Some((text, usable)) = typed {
            if usable {
                self.refused = None;
            } else {
                // The number may have been usable up to the last key
                value = self.before;
                if !self.editing && !text.trim().is_empty() {
                    self.refused = Some(text.trim().to_string());
                }
            }
            self.text = Some((text, usable));
        } else if response.changed() {
            self.refused = None;
        }
        (value, was_typed)
    }

    /// The text typed so far is a usable number.
    fn holds_number(&self) -> bool {
        matches!(self.text, Some((_, true)))
    }

    /// The text being typed, if any.
    fn typing(&self) -> Option<&str> {
        let (text, _) = self.text.as_ref().filter(|_| self.editing)?;
        Some(text)
    }

    /// Give the keyboard back before a measurement. False (and the text is
    /// refused) if it holds no usable number.
    fn finish(&mut self, ctx: &egui::Context) -> bool {
        if !self.editing {
            return true;
        }
        if let Some((text, false)) = &self.text {
            if !text.trim().is_empty() {
                self.refused = Some(text.trim().to_string());
                return false;
            }
        }
        ctx.memory_mut(|m| m.surrender_focus(self.id));
        self.editing = false;
        true
    }
}

pub struct DpiPanel {
    is_running: bool,
    /// The mouse measured now, or last while none is.
    mouse: MeasuredMouse,
    /// The mouse of the last measurement started.
    last_measured: MeasuredMouse,
    dpi: DpiSetting,
    target_distance_inches: f32,
    /// Show and edit the distance in centimetres instead of inches.
    use_cm: bool,
    /// The DPI, and the distance with its unit, when the text now being
    /// typed into their field was begun.
    dpi_before: DpiSetting,
    distance_before: (f32, bool),
    measured_dpi: f32,
    accuracy_percent: f32,
    /// Net displacement since the measurement started, in raw counts.
    current_pos: (i64, i64),
    samples: Vec<DpiSample>,
    last_saved_dpi: DpiSetting,
    last_saved_distance: f32,
    /// The last measurement was cancelled because raw input stopped.
    cancelled_for_input: bool,
    /// Reports the system dropped took some of the measurement's counts
    /// (see `RawInputEvent::lost_before`): it will not be recorded...
    spoiled: bool,
    /// ... and the last one was not, for that reason.
    discarded_for_gap: bool,
    /// Reports pinned at the largest value the mouse can send.
    clip: ClipCheck,
    /// Why the last measurement was not recorded otherwise.
    not_recorded: Option<String>,
    dpi_field: NumberField,
    distance_field: NumberField,
    /// Movement since the last typed character, in counts.
    moved_since_typing: (i64, i64),
    /// SPACE started the measurement from within a number field.
    started_while_typing: bool,
}

struct DpiSample {
    /// The mouse it was taken with.
    mouse: MeasuredMouse,
    target_dpi: u32,
    /// The user had said that the mouse is set to `target_dpi`.
    target_given: bool,
    measured_dpi: f32,
    accuracy: f32,
    distance_inches: f32,
}

impl DpiSample {
    fn distance_mm(&self) -> f64 {
        self.distance_inches as f64 * MM_PER_INCH
    }

    /// Signed deviation from the target, in percent.
    fn deviation(&self) -> f64 {
        deviation_pct(self.measured_dpi as f64, self.target_dpi as f64)
    }

    /// `known`: see [`DpiPanel::target_is_known`].
    fn verdict(&self, known: bool) -> DpiVerdict {
        if !known {
            return DpiVerdict::NotJudged;
        }
        judge(
            self.measured_dpi as f64,
            self.target_dpi as f64,
            self.distance_mm(),
        )
    }
}

impl DpiPanel {
    pub fn new() -> Self {
        Self {
            is_running: false,
            mouse: MeasuredMouse::system_pointer(),
            last_measured: MeasuredMouse::system_pointer(),
            dpi: DpiSetting::default(),
            target_distance_inches: DEFAULT_DISTANCE_INCHES,
            use_cm: false,
            dpi_before: DpiSetting::default(),
            distance_before: (DEFAULT_DISTANCE_INCHES, false),
            measured_dpi: 0.0,
            accuracy_percent: 0.0,
            current_pos: (0, 0),
            samples: Vec::new(),
            last_saved_dpi: DpiSetting::default(),
            last_saved_distance: DEFAULT_DISTANCE_INCHES,
            cancelled_for_input: false,
            spoiled: false,
            discarded_for_gap: false,
            clip: ClipCheck::new(),
            not_recorded: None,
            dpi_field: NumberField::new(),
            distance_field: NumberField::new(),
            moved_since_typing: (0, 0),
            started_while_typing: false,
        }
    }

    /// Set the DPI (from config)
    pub fn load_dpi_setting(&mut self, dpi: DpiSetting) {
        self.dpi = dpi;
        self.last_saved_dpi = dpi;
    }

    /// The mouse's DPI as every page uses it.
    pub fn dpi_setting(&self) -> DpiSetting {
        self.dpi
    }

    /// Take over the DPI edited here or on another page.
    pub fn set_dpi_setting(&mut self, dpi: DpiSetting) {
        self.dpi = dpi;
    }

    /// Set target distance in inches (from config). One that is round in
    /// centimetres only was entered in centimetres.
    pub fn set_target_distance(&mut self, value: f32) {
        let is_round = |v: f32| (v * 10.0 - (v * 10.0).round()).abs() < 0.01;
        self.use_cm = is_round(value * CM_PER_INCH) && !is_round(value);
        self.target_distance_inches = value;
        self.last_saved_distance = value;
    }

    /// Get target distance in inches
    pub fn get_target_distance(&self) -> f32 {
        self.target_distance_inches
    }

    /// Check if settings have changed since last save
    pub fn settings_changed(&mut self) -> bool {
        let changed = self.dpi != self.last_saved_dpi
            || (self.target_distance_inches - self.last_saved_distance).abs() > 0.001;
        if changed {
            self.last_saved_dpi = self.dpi;
            self.last_saved_distance = self.target_distance_inches;
        }
        changed
    }

    pub fn is_running(&self) -> bool {
        self.is_running
    }

    /// The measured input changed to `mouse`: a measurement in progress is
    /// cancelled, whichever page is shown. Another input's counts are never
    /// added to it, nor another mouse's samples to the ones taken so far.
    /// While no mouse is measured (the touchpad is used, or a wireless mouse
    /// dropped out) the page stays about the last one.
    pub fn input_changed(&mut self, mouse: &MeasuredMouse) {
        self.cancelled_for_input |= self.is_running;
        self.is_running = false;
        if mouse.unit.is_some() {
            self.mouse = mouse.clone();
        }
    }

    /// A mouse got its real name: the samples taken with it use it too.
    pub fn mouse_renamed(&mut self, renamed: &Renamed) {
        let taken_with = self.samples.iter_mut().map(|s| &mut s.mouse);
        for mouse in taken_with.chain([&mut self.mouse, &mut self.last_measured]) {
            mouse.renamed(renamed);
        }
    }

    /// Why the last measurement, though finished, is not in the table.
    pub fn not_recorded(&self) -> Option<&str> {
        self.not_recorded.as_deref()
    }

    /// Whether the user said that the mouse is set to the sample's target:
    /// before it was taken, or since. Otherwise it was only assumed.
    fn target_is_known(&self, sample: &DpiSample) -> bool {
        sample.target_given
            || (self.dpi.is_given()
                && sample.target_dpi == self.dpi.value
                && sample.mouse.is(&self.mouse))
    }

    fn verdict_of(&self, sample: &DpiSample) -> DpiVerdict {
        sample.verdict(self.target_is_known(sample))
    }

    fn distance_label(&self) -> String {
        if self.use_cm {
            format!(
                "{} cm",
                two_decimals(self.target_distance_inches * CM_PER_INCH)
            )
        } else {
            format!("{} inches", two_decimals(self.target_distance_inches))
        }
    }

    /// The target DPI and distance fields and the unit choice.
    fn settings_row(&mut self, ui: &mut egui::Ui) {
        ui.label("Target DPI:");
        let usable = |dpi: &f64| (MIN_TARGET_DPI as f64..=MAX_TARGET_DPI as f64).contains(dpi);
        if !self.dpi_field.editing {
            self.dpi_before = self.dpi;
        }
        let (dpi, dpi_typed) = self.dpi_field.show(
            ui,
            self.dpi.value as f64,
            |field| {
                field
                    .range(MIN_TARGET_DPI..=MAX_TARGET_DPI)
                    .speed(50)
                    .max_decimals(0)
            },
            |text| parse_dpi(text).filter(usable),
        );
        let dpi = dpi.round() as u32;
        // Giving a DPI says what the mouse's is, also when it is the value
        // that was there; text that is refused says nothing
        if dpi_typed && !self.dpi_field.holds_number() {
            self.dpi = self.dpi_before;
        } else if dpi_typed || dpi != self.dpi.value {
            self.dpi = DpiSetting::given(dpi);
        }

        ui.add_space(20.0);

        ui.label("Distance:");
        let (unit, suffix) = if self.use_cm {
            (LengthUnit::Centimetres, " cm")
        } else {
            (LengthUnit::Inches, " in")
        };
        let shown = self.target_distance_inches as f64 * MM_PER_INCH / unit.mm();
        let range = MIN_DISTANCE_INCHES as f64 * MM_PER_INCH / unit.mm()
            ..=MAX_DISTANCE_INCHES as f64 * MM_PER_INCH / unit.mm();
        let typed_unit = RefCell::new(None);
        if !self.distance_field.editing {
            self.distance_before = (self.target_distance_inches, self.use_cm);
        }
        let (distance, distance_typed) = self.distance_field.show(
            ui,
            shown,
            |field| {
                field
                    .range(range.clone())
                    .speed(0.1)
                    .max_decimals(2)
                    .suffix(suffix)
            },
            |text| {
                let distance = parse_distance(text, unit)?;
                let value = distance.mm / unit.mm();
                // (a hair of tolerance for limits typed in the other unit)
                let usable = value >= range.start() - 1e-3 && value <= range.end() + 1e-3;
                typed_unit.replace(distance.unit.filter(|_| usable));
                usable.then_some(value)
            },
        );
        if distance_typed && !self.distance_field.holds_number() {
            // With its unit: the text may have switched it, and 4 in are
            // not 4 cm
            (self.target_distance_inches, self.use_cm) = self.distance_before;
        } else {
            if distance != shown {
                self.target_distance_inches = (distance * unit.mm() / MM_PER_INCH) as f32;
            }
            if let Some(unit) = typed_unit.into_inner() {
                self.use_cm = unit != LengthUnit::Inches;
            }
        }
        if dpi_typed || distance_typed {
            self.moved_since_typing = (0, 0);
        }

        let was_cm = self.use_cm;
        ui.selectable_value(&mut self.use_cm, false, "in");
        ui.selectable_value(&mut self.use_cm, true, "cm");
        if self.use_cm != was_cm && self.samples.is_empty() {
            // Offer the round default of the other ruler, not 10.16 cm
            let (from, to) = if self.use_cm {
                (DEFAULT_DISTANCE_INCHES, DEFAULT_DISTANCE_CM / CM_PER_INCH)
            } else {
                (DEFAULT_DISTANCE_CM / CM_PER_INCH, DEFAULT_DISTANCE_INCHES)
            };
            if (self.target_distance_inches - from).abs() < 1e-3 {
                self.target_distance_inches = to;
            }
        }

        ui.add_space(20.0);
        self.dpi.ui_confirm(ui);
    }

    /// Whether a space pressed now belongs to the number being typed, as in
    /// "26 000" and "10 cm", rather than starting a measurement.
    fn space_is_typed(&self) -> bool {
        if let Some(text) = self.dpi_field.typing() {
            // Two digits are not a DPI yet; from three on ("800", "1600",
            // "26 000") the number is complete
            let text = text.trim();
            return !text.is_empty() && text.len() < 3 && text.chars().all(|c| c.is_ascii_digit());
        }
        let Some(text) = self.distance_field.typing() else {
            return false;
        };
        // After a bare number a unit may follow - unless the hand went to
        // the mouse and put it on the mark, or this is the second space
        let (dx, dy) = self.moved_since_typing;
        let moved_mm = net_counts(dx, dy) / self.dpi.value as f64 * MM_PER_INCH;
        text.trim_end().ends_with(|c: char| c.is_ascii_digit())
            && !text.ends_with("  ")
            && !(moved_mm >= 2.0 && net_counts(dx, dy) >= 100.0)
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        ui.heading("DPI Accuracy Test");
        ui.add_space(5.0);
        ui.label("Measures actual DPI against your mouse's configured DPI setting.");
        if !has_bridge {
            // Counts seen so far are only part of the movement, and counts
            // from whatever input comes next must not be added to them
            self.cancelled_for_input |= self.is_running;
            ui.add_space(5.0);
            raw_input_required_notice(ui, "DPI (counts per inch)");
            self.is_running = false;
        }
        if self.cancelled_for_input {
            ui.add_space(5.0);
            ui.label(
                egui::RichText::new(
                    "The last measurement was cancelled: raw input from the mouse stopped during it (it was unplugged, its receiver or link dropped out, or another input was chosen), so not all of its movement was counted. Press SPACE to measure again.",
                )
                .color(egui::Color32::LIGHT_RED),
            );
        }
        if self.discarded_for_gap {
            ui.add_space(5.0);
            ui.label(
                egui::RichText::new(
                    "The last measurement was not recorded: some of its movement was lost (the computer did not read the mouse in time and the system dropped reports). Press SPACE to measure again.",
                )
                .color(egui::Color32::LIGHT_RED),
            );
        }
        ui.add_space(15.0);

        // Configuration
        ui.horizontal(|ui| {
            // Changing the target halfway would judge the movement by it
            if self.is_running {
                ui.disable();
            }
            self.settings_row(ui);
        });
        // Notes go below the fields: anything appearing above them would take
        // the keyboard from the one being typed in
        for (field, wanted) in [
            (
                &self.dpi_field,
                format!("a DPI from {MIN_TARGET_DPI} to {MAX_TARGET_DPI}, such as 1600"),
            ),
            (
                &self.distance_field,
                format!(
                    "a distance from {MIN_DISTANCE_INCHES} to {MAX_DISTANCE_INCHES:.0} in ({} to {} cm), such as 4 in or 10 cm",
                    two_decimals(MIN_DISTANCE_INCHES * CM_PER_INCH),
                    two_decimals(MAX_DISTANCE_INCHES * CM_PER_INCH)
                ),
            ),
        ] {
            if let Some(text) = &field.refused {
                ui.label(
                    egui::RichText::new(format!(
                        "Could not use \"{text}\", so nothing was changed. Type {wanted}."
                    ))
                    .color(egui::Color32::YELLOW),
                );
            }
        }

        ui.add_space(15.0);

        // Keyboard controls
        let space_pressed = ctx.input(|i| i.key_pressed(egui::Key::Space));
        let escape_pressed = ctx.input(|i| i.key_pressed(egui::Key::Escape));

        if self.is_running {
            // "1600 dpi": the space after a complete number was the user
            // typing after all
            let typed_on = self.started_while_typing
                && ctx.input(|i| {
                    i.events.iter().any(
                        |e| matches!(e, egui::Event::Text(t) if t.chars().any(char::is_alphabetic)),
                    )
                });
            if space_pressed {
                self.finish_measurement();
            }
            if escape_pressed || typed_on {
                self.is_running = false;
            }
        } else if space_pressed && has_bridge && !self.space_is_typed() {
            let typing = self.dpi_field.editing || self.distance_field.editing;
            // Both, so that both can say what is wrong with them
            let dpi_ok = self.dpi_field.finish(ctx);
            if self.distance_field.finish(ctx) && dpi_ok {
                self.start_measurement();
                self.started_while_typing = typing;
            }
        }

        // Controls display
        ui.horizontal(|ui| {
            if self.is_running {
                ui.label(
                    egui::RichText::new("Press SPACE to finish | ESC to cancel")
                        .strong()
                        .color(egui::Color32::GREEN),
                );
            } else if has_bridge {
                let typing = self.dpi_field.editing || self.distance_field.editing;
                ui.label(
                    egui::RichText::new(if typing {
                        "Press Enter to finish typing, then SPACE to start measurement"
                    } else {
                        "Press SPACE to start measurement"
                    })
                    .strong(),
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if clear_button(ui, "Clear Results") {
                    self.samples.clear();
                    self.not_recorded = None;
                    self.discarded_for_gap = false;
                    self.cancelled_for_input = false;
                }
            });
        });
        if let Some(why) = &self.not_recorded {
            ui.add_space(5.0);
            ui.label(egui::RichText::new(why).color(egui::Color32::LIGHT_RED));
        }

        ui.add_space(20.0);

        // Instructions
        if self.is_running {
            egui::Frame::new()
                .fill(egui::Color32::from_rgb(40, 60, 40))
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("Measurement in Progress")
                            .strong()
                            .color(egui::Color32::GREEN),
                    );
                    ui.add_space(5.0);
                    ui.label(format!(
                        "Move the mouse exactly {} from the start mark to the end mark. {}",
                        self.distance_label(),
                        MOVE_SLOWLY
                    ));
                    ui.label("Use a ruler or mousepad markings. Wobble or overshooting and coming back to the mark is fine: only the start-to-end distance counts.");
                    ui.add_space(10.0);
                    let (x, y) = self.current_pos;
                    ui.label(format!(
                        "Start-to-end distance: {:.0} counts",
                        net_counts(x, y)
                    ));
                    ui.label(format!(
                        "Expected counts at {} DPI: {:.0}",
                        self.dpi.value,
                        self.dpi.value as f32 * self.target_distance_inches
                    ));
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new("Press SPACE when the mouse is on the end mark")
                            .color(egui::Color32::YELLOW),
                    );
                    if self.spoiled {
                        ui.label(
                            egui::RichText::new(
                                "Some movement was lost (the computer fell behind reading the mouse), so this measurement will not be recorded. Finish it with SPACE, then measure again.",
                            )
                            .color(egui::Color32::LIGHT_RED),
                        );
                    }
                });
        } else {
            egui::Frame::new()
                .fill(ui.visuals().faint_bg_color)
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new("Instructions").strong());
                    ui.label("1. Set your mouse's DPI in its software/hardware");
                    ui.label("2. Enter that DPI above. If you do not know it, leave the field alone: the DPI is then measured, but not judged");
                    ui.label("3. Mark a distance on your mousepad with a ruler (inches or cm); longer is more accurate, e.g. 10 cm (4 in) or more");
                    ui.label("4. Put the mouse on the start mark and press SPACE");
                    ui.label(format!("5. Move the mouse to the end mark. {MOVE_SLOWLY}"));
                    ui.label("6. Press SPACE to finish. Repeat it: 3 samples that agree rule out a slip of the hand");
                });
        }

        ui.add_space(20.0);

        // Results
        if !self.samples.is_empty() {
            ui.heading("Test Results");

            egui::Frame::dark_canvas(ui.style())
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    let names = measured_mouse::names(self.samples.iter().map(|s| &s.mouse));
                    let several_mice = names.iter().any(|name| *name != names[0]);
                    // The mouse of the last run may have no sample yet
                    let last = self.samples.last().zip(names.last());
                    if let Some((_, name)) = last.filter(|(s, _)| !s.mouse.is(&self.last_measured))
                    {
                        ui.label(format!(
                            "These results are about {name}, the last mouse with a recorded measurement."
                        ));
                        ui.add_space(8.0);
                    }
                    egui::Grid::new("dpi_results")
                        .num_columns(4 + usize::from(several_mice))
                        .spacing([20.0, 8.0])
                        .show(ui, |ui| {
                            if several_mice {
                                ui.label(egui::RichText::new("Mouse").strong());
                            }
                            ui.label(egui::RichText::new("Target DPI").strong());
                            ui.label(egui::RichText::new("Measured DPI").strong());
                            ui.label(egui::RichText::new("Deviation (± placement)").strong());
                            ui.label(egui::RichText::new("Rating").strong());
                            ui.end_row();

                            for (sample, name) in self.samples.iter().zip(&names) {
                                if several_mice {
                                    ui.label(name);
                                }
                                let verdict = self.verdict_of(sample);
                                let assumed = if self.target_is_known(sample) {
                                    ""
                                } else {
                                    " (assumed)"
                                };
                                ui.label(format!("{}{}", sample.target_dpi, assumed));
                                ui.label(format!("{:.0}", sample.measured_dpi));

                                let color = verdict_color(verdict);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} (±{:.1}%)",
                                        signed_pct(sample.deviation()),
                                        placement_error_pct(sample.distance_mm())
                                    ))
                                    .color(color),
                                );
                                ui.label(
                                    egui::RichText::new(verdict.rating(sample.deviation()))
                                        .color(color),
                                );
                                ui.end_row();
                            }
                        });
                });

            if let Some(summary) = self.summary() {
                ui.add_space(10.0);
                ui.label(egui::RichText::new(summary.headline()).size(16.0).strong());
                let color = match summary.judged.map(|j| j.verdict) {
                    // A single sample far off may be a slip of the hand
                    Some(verdict) if summary.is_confirmed() || verdict != DpiVerdict::FarOff => {
                        verdict_color(verdict)
                    }
                    _ => egui::Color32::YELLOW,
                };
                ui.label(egui::RichText::new(summary.advice()).color(color));
                if summary.samples < self.samples.len() {
                    ui.label(
                        egui::RichText::new(
                            "Only the samples with the mouse, target DPI and distance of the last one are counted here.",
                        )
                        .weak(),
                    );
                }
            }
            self.ui_use_measured(ui);
        }

        // Capture mouse input while running (raw counts only)
        if self.is_running && has_bridge {
            self.process_raw_events(raw_events);
        } else {
            for ev in raw_events {
                if let RawInputKind::Move { dx, dy } = ev.kind {
                    self.moved_since_typing.0 += dx as i64;
                    self.moved_since_typing.1 += dy as i64;
                }
            }
        }
    }

    /// The DPI the measurements suggest: another common setting they fit,
    /// the target when they are within 10% of it (the rest is hand
    /// placement; one nobody gave is a common setting like the others), else
    /// what was measured. None while no majority of the samples agrees, once
    /// that is the mouse's confirmed DPI, and once another mouse is measured.
    fn suggested_dpi(&self) -> Option<DpiSetting> {
        let last = self.samples.last()?;
        if !last.mouse.is(&self.mouse) {
            return None;
        }
        let summary = self.compared()?;
        let judged = summary.judged?;
        let known = self.target_is_known(last);
        let tolerance = if known { 10.0 } else { STAGE_FIT_PCT };
        let value = match judged.verdict {
            DpiVerdict::SamplesDisagree => return None,
            // The hand explains the difference to the DPI the user gave
            DpiVerdict::TooShort if known => return None,
            DpiVerdict::OtherStage(stage) => stage,
            _ if judged.deviation_pct.abs() <= tolerance => judged.target.round() as u32,
            _ => (summary.typical_dpi.round() as u32).clamp(MIN_TARGET_DPI, MAX_TARGET_DPI),
        };
        (self.dpi.known() != Some(f64::from(value))).then_some(DpiSetting {
            value,
            confirmed: true,
            measured: true,
        })
    }

    /// Offer the measurement to a user who does not know the DPI. The
    /// samples keep the target they had.
    fn ui_use_measured(&mut self, ui: &mut egui::Ui) {
        let Some(suggested) = self.suggested_dpi() else {
            return;
        };
        ui.add_space(8.0);
        if ui
            .button(format!("Use {} as my mouse's DPI", suggested.value))
            .on_hover_text(
                "Taken from the measurements above. The other tests then use it for distances in mm.",
            )
            .clicked()
        {
            self.dpi = suggested;
            forget_typed_text(ui.ctx());
        }
    }

    /// Whether `sample` was taken with the mouse and settings of the last
    /// one: only those are summed up.
    fn is_counted(&self, sample: &DpiSample) -> bool {
        self.samples.last().is_some_and(|last| {
            sample.mouse.is(&last.mouse)
                && sample.target_dpi == last.target_dpi
                && (sample.distance_inches - last.distance_inches).abs() < 1e-3
        })
    }

    fn latest_samples(&self) -> impl Iterator<Item = &DpiSample> {
        self.samples.iter().filter(|s| self.is_counted(s))
    }

    /// These samples summed up, compared with their target.
    fn compared(&self) -> Option<DpiSummary> {
        let last = self.samples.last()?;
        let measured: Vec<f64> = self
            .latest_samples()
            .map(|s| s.measured_dpi as f64)
            .collect();
        summarize(&measured, Some(last.target_dpi as f64), last.distance_mm())
    }

    /// The same, as judged: not by a target nobody gave.
    fn summary(&self) -> Option<DpiSummary> {
        let compared = self.compared()?;
        Some(if self.target_is_known(self.samples.last()?) {
            compared
        } else {
            compared.if_assumed()
        })
    }

    /// Track the net displacement in raw counts.
    fn process_raw_events(&mut self, raw_events: &[RawInputEvent]) {
        for ev in raw_events {
            self.spoiled |= ev.lost_before;
            if let RawInputKind::Move { dx, dy } = ev.kind {
                self.clip.feed(dx, dy);
                self.current_pos.0 += dx as i64;
                self.current_pos.1 += dy as i64;
            }
        }
    }

    fn start_measurement(&mut self) {
        self.is_running = true;
        self.last_measured = self.mouse.clone();
        self.cancelled_for_input = false;
        self.spoiled = false;
        self.discarded_for_gap = false;
        self.not_recorded = None;
        self.clip = ClipCheck::new();
        self.current_pos = (0, 0);
    }

    /// End the measurement on the end mark. One that lost counts is not
    /// recorded: it would read low (as in the CLI test).
    fn finish_measurement(&mut self) {
        self.is_running = false;
        if std::mem::take(&mut self.spoiled) {
            self.discarded_for_gap = true;
            return;
        }
        let (dx, dy) = self.current_pos;
        let counts = net_counts(dx, dy);
        if counts < MIN_SAMPLE_COUNTS {
            self.not_recorded = Some(format!(
                "Not recorded: the mouse ended {counts:.0} counts from where it started. Press SPACE on the start mark, move it to the end mark, and only then press SPACE again."
            ));
            return;
        }

        self.measured_dpi = measured_dpi(dx, dy, self.target_distance_inches);
        let measured = self.measured_dpi as f64;
        if let Some(clipping) = self.clip.clipping() {
            let target = self.dpi.known();
            if spoiled_by_clipping(measured, target, Some(clipping)) {
                self.not_recorded = Some(clipping_note(measured, clipping));
                return;
            }
        }
        self.accuracy_percent = accuracy_percent(self.measured_dpi, self.dpi.value);

        self.samples.push(DpiSample {
            mouse: self.mouse.clone(),
            target_dpi: self.dpi.value,
            target_given: self.dpi.is_given(),
            measured_dpi: self.measured_dpi,
            accuracy: self.accuracy_percent,
            distance_inches: self.target_distance_inches,
        });
    }

    pub fn export(&self) -> Option<DpiExport> {
        let summary = self.summary()?;
        let judged = summary.judged?;
        let avg_accuracy =
            self.latest_samples().map(|s| s.accuracy).sum::<f32>() / summary.samples as f32;
        let names = measured_mouse::names(self.samples.iter().map(|s| &s.mouse));
        Some(DpiExport {
            device: names.last()?.clone(),
            // What the samples were compared with; the setting may have been
            // changed since
            target_dpi: judged.target.round() as u32,
            target_assumed: !self.target_is_known(self.samples.last()?),
            samples: self
                .samples
                .iter()
                .zip(names)
                .map(|(s, device)| DpiSampleExport {
                    device,
                    in_median: self.is_counted(s),
                    target_dpi: s.target_dpi,
                    target_assumed: !self.target_is_known(s),
                    measured_dpi: s.measured_dpi,
                    accuracy_percent: s.accuracy,
                    rating: self.verdict_of(s).rating(s.deviation()).to_string(),
                    distance_mm: s.distance_mm(),
                    deviation_percent: s.deviation(),
                    placement_error_percent: placement_error_pct(s.distance_mm()),
                })
                .collect(),
            avg_accuracy_percent: avg_accuracy,
            median_dpi: summary.typical_dpi,
            median_deviation_percent: judged.deviation_pct,
            median_sample_count: summary.samples,
            samples_agree: !summary.disagree,
            verdict: judged.verdict.rating(judged.deviation_pct).to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::measured_mouse::tests::mouse;
    use super::*;
    use std::time::Instant;

    fn mv(dx: i32, dy: i32) -> RawInputEvent {
        RawInputEvent {
            kind: RawInputKind::Move { dx, dy },
            timestamp: Instant::now(),
            lost_before: false,
        }
    }

    /// Rating of a sample over 10 cm.
    fn dpi_rating(measured: f32, target: u32) -> &'static str {
        let sample = DpiSample {
            mouse: MeasuredMouse::system_pointer(),
            target_dpi: target,
            target_given: true,
            measured_dpi: measured,
            accuracy: accuracy_percent(measured, target),
            distance_inches: DEFAULT_DISTANCE_CM / CM_PER_INCH,
        };
        sample.verdict(true).rating(sample.deviation())
    }

    fn measure(panel: &mut DpiPanel, events: &[RawInputEvent]) -> f32 {
        panel.start_measurement();
        panel.process_raw_events(events);
        panel.finish_measurement();
        panel.samples.last().map(|s| s.measured_dpi).unwrap_or(0.0)
    }

    #[test]
    fn wobble_and_overshoot_do_not_inflate_dpi() {
        // An exact 800 DPI mouse moved 2 inches (1600 counts) by a real hand:
        // a little vertical wobble, an 80-count overshoot and back to the mark.
        let mut p = DpiPanel::new();
        p.set_dpi_setting(DpiSetting::given(800));
        p.set_target_distance(2.0);
        let mut events = Vec::new();
        for i in 0..800 {
            let dy = match i % 8 {
                0 => 1,
                4 => -1,
                _ => 0,
            };
            events.push(mv(2, dy));
        }
        events.extend((0..40).map(|_| mv(2, 0)));
        events.extend((0..40).map(|_| mv(-2, 0)));
        let dpi = measure(&mut p, &events);
        assert!((dpi - 800.0).abs() < 1.0, "{}", dpi);
        assert_eq!(dpi_rating(dpi, 800), "Excellent");
    }

    #[test]
    fn a_measurement_is_offered_as_the_dpi_but_not_taken_by_itself() {
        let suggested = |p: &DpiPanel| p.suggested_dpi().and_then(DpiSetting::known);
        let mut p = DpiPanel::new();
        assert_eq!(suggested(&p), None);
        // 1190 over 4 in with the target still at 800: the 1200 setting
        measure(&mut p, &[mv(4760, 0)]);
        assert_eq!(suggested(&p), Some(1200.0));
        // A second sample that contradicts it suggests nothing
        measure(&mut p, &[mv(3300, 0)]);
        assert_eq!(suggested(&p), None);

        // 3% off is the hand: the setting is 800
        let mut p = DpiPanel::new();
        measure(&mut p, &[mv(3300, 0)]);
        assert_eq!(suggested(&p), Some(800.0));
        assert_eq!(p.dpi_setting().known(), None);
        assert!(!p.settings_changed());
        // Accepted: known, saved once, no longer offered
        let accepted = p.suggested_dpi().unwrap();
        p.set_dpi_setting(accepted);
        assert_eq!(p.dpi_setting().known(), Some(800.0));
        assert_eq!(p.suggested_dpi(), None);
        assert!(p.settings_changed());
        assert!(!p.settings_changed());
    }

    #[test]
    fn a_dpi_that_was_not_really_measured_is_not_offered() {
        // Three samples over 10 cm that all differ, as of a sensor that was
        // outrun: their median is near the 500 setting by chance
        let mut p = DpiPanel::new();
        p.set_dpi_setting(DpiSetting::given(1000));
        p.set_target_distance(10.0 / CM_PER_INCH);
        for counts in [1075, 2815, 2030] {
            measure(&mut p, &[mv(counts, 0)]);
        }
        assert_eq!(p.export().unwrap().verdict, "Samples disagree");
        assert_eq!(p.suggested_dpi(), None);
        // Four more that are right: most samples agree
        for counts in [3925, 3950, 3960, 3910] {
            measure(&mut p, &[mv(counts, 0)]);
        }
        assert_eq!(p.export().unwrap().verdict, "Excellent");

        // 12% high over an inch is the hand, not a DPI of 896
        let mut p = DpiPanel::new();
        p.set_dpi_setting(DpiSetting::given(800));
        p.set_target_distance(1.0);
        for _ in 0..3 {
            measure(&mut p, &[mv(896, 0)]);
        }
        assert_eq!(p.export().unwrap().verdict, "Too short to judge");
        assert_eq!(p.suggested_dpi(), None);
    }

    #[test]
    fn a_sensor_that_overcounts_is_still_caught() {
        // 8% high: 1728 counts over 2 inches at a nominal 800 DPI
        let mut p = DpiPanel::new();
        p.set_dpi_setting(DpiSetting::given(800));
        p.set_target_distance(2.0);
        let events: Vec<_> = (0..864).map(|_| mv(2, 0)).collect();
        let dpi = measure(&mut p, &events);
        assert!((dpi - 864.0).abs() < 0.5);
        assert_eq!(dpi_rating(dpi, 800), "Fair");
    }

    #[test]
    fn export_keeps_the_check_setup_rating() {
        // A 1600 DPI stage measured against a target of 800: 0% accuracy
        // in the export must not read as a dead sensor
        let mut p = DpiPanel::new();
        p.set_dpi_setting(DpiSetting::given(800));
        p.set_target_distance(2.0);
        let events: Vec<_> = (0..1600).map(|_| mv(2, 0)).collect();
        measure(&mut p, &events);
        let e = p.export().unwrap();
        assert_eq!(e.samples[0].rating, "Check setup");
        // The direction of the deviation, and what the hand can explain
        assert_eq!(e.samples[0].deviation_percent, 100.0);
        assert!((e.samples[0].distance_mm - 50.8).abs() < 1e-3);
        assert!((e.samples[0].placement_error_percent - 3.94).abs() < 0.01);
        assert_eq!(e.verdict, "Check setup");
    }

    #[test]
    fn diagonal_movement_uses_straight_line_distance() {
        // 3-4-5 triangle: 1200 right, 1600 down = 2000 counts
        assert!((measured_dpi(1200, 1600, 2.5) - 800.0).abs() < 1e-3);
        assert!((measured_dpi(-1200, -1600, 2.5) - 800.0).abs() < 1e-3);
    }

    #[test]
    fn far_off_results_point_at_the_setup_not_the_sensor() {
        assert_eq!(dpi_rating(1600.0, 800), "Check setup");
        assert_eq!(dpi_rating(400.0, 800), "Check setup");
        assert_eq!(dpi_rating(700.0, 800), "Poor");
        assert_eq!(dpi_rating(26_000.0, 26_000), "Excellent");
        assert!((accuracy_percent(880.0, 800) - 90.0).abs() < 1e-3);
    }

    #[test]
    fn no_movement_records_nothing() {
        let mut p = DpiPanel::new();
        assert_eq!(measure(&mut p, &[mv(5, 0), mv(-5, 0)]), 0.0);
        assert!(p.export().is_none());
        // A second SPACE too early, with a trembling hand, is no 1 DPI mouse
        assert_eq!(measure(&mut p, &[mv(3, 0)]), 0.0);
        assert!(p.export().is_none());
        assert!(p.not_recorded.as_ref().unwrap().contains("3 counts"));
        measure(&mut p, &[mv(3200, 0)]);
        assert!(p.not_recorded.is_none());
    }

    #[test]
    fn the_summary_takes_the_last_settings_and_the_median() {
        let mut p = DpiPanel::new();
        p.set_dpi_setting(DpiSetting::given(800));
        // Two samples over 2 in, then three over 4 in, one of them lifted
        p.set_target_distance(2.0);
        measure(&mut p, &[mv(1500, 0)]);
        measure(&mut p, &[mv(1500, 0)]);
        p.set_target_distance(4.0);
        for counts in [3180, 2500, 3230] {
            measure(&mut p, &[mv(counts, 0)]);
        }
        let s = p.summary().unwrap();
        assert_eq!((s.samples, s.typical_dpi), (3, 795.0));
        assert_eq!(s.judged.unwrap().verdict, DpiVerdict::Accurate);
        let e = p.export().unwrap();
        assert_eq!((e.median_sample_count, e.median_dpi), (3, 795.0));
        assert_eq!(e.samples.len(), 5);
        assert!(!e.samples_agree);
        assert_eq!(e.verdict, "Excellent");
    }

    #[test]
    fn a_sample_cut_by_the_report_size_is_not_recorded() {
        // 127 counts per report at most: a fast movement at 1600 DPI, whose
        // 6400 counts only partly fit
        let mut p = DpiPanel::new();
        p.set_dpi_setting(DpiSetting::given(1600));
        let clipped: Vec<_> = [40, 80, 110]
            .into_iter()
            .chain([127; 35])
            .chain([100, 60, 20])
            .map(|dx| mv(dx, 0))
            .collect();
        assert_eq!(measure(&mut p, &clipped), 0.0);
        let note = p.not_recorded.clone().unwrap();
        assert!(note.contains("largest possible report (127 counts) 35 times"));
        assert!(note.contains("Move more slowly"), "{}", note);
        assert!(p.export().is_none());
        // A mouse that sends the rest later measures right
        let mut kept = clipped;
        kept.extend(vec![mv(127, 0); 12]);
        kept.push(mv(6400 - 47 * 127 - 410, 0));
        assert_eq!(measure(&mut p, &kept), 1600.0);
        // Compared with a DPI nobody gave, a cut sample can read high: it
        // must not be offered as the mouse's DPI
        let mut p = DpiPanel::new();
        let cut = vec![mv(127, 0); 34];
        assert_eq!(measure(&mut p, &cut), 0.0);
        assert!(p.not_recorded.is_some());
        assert_eq!(p.suggested_dpi(), None);
    }

    #[test]
    fn the_export_names_the_target_it_was_judged_against() {
        // Set to 800 and measured at 1190; then the page's offer is taken,
        // or the DPI is changed on another page
        let mut p = DpiPanel::new();
        p.set_dpi_setting(DpiSetting::given(800));
        // An earlier sample over another distance is not averaged in
        p.set_target_distance(6.0);
        measure(&mut p, &[mv(4800, 0)]);
        p.set_target_distance(4.0);
        for _ in 0..3 {
            measure(&mut p, &[mv(4760, 0)]);
        }
        let offer = p.suggested_dpi().unwrap();
        assert_eq!(offer.value, 1200);
        for later in [None, Some(offer)] {
            if let Some(setting) = later {
                p.set_dpi_setting(setting);
            }
            let e = p.export().unwrap();
            assert_eq!((e.target_dpi, e.target_assumed), (800, false));
            assert_eq!((e.median_dpi, e.median_sample_count), (1190.0, 3));
            assert!((e.median_deviation_percent - 48.75).abs() < 0.01);
            assert!((e.avg_accuracy_percent - 51.25).abs() < 0.01);
            assert_eq!(e.verdict, "Check setup");
            assert_eq!(e.samples.len(), 4);
        }
    }

    #[test]
    fn a_reading_is_only_judged_by_a_dpi_the_user_entered() {
        // The field is left at 800. Mice at 900 and 750, one at 750 that the
        // hand moved a little far, and one that reads 805: healthy, or set
        // to 1000 and counting 20% short
        for (counts, offered, once_given) in [
            (3600, 900, "Poor"),
            (3000, 750, "Fair"),
            (3040, 760, "Too close to call"),
            (3220, 800, "Excellent"),
        ] {
            let mut p = DpiPanel::new();
            for _ in 0..3 {
                measure(&mut p, &[mv(counts, 0)]);
            }
            let not_judged = |p: &DpiPanel| {
                let e = p.export().unwrap();
                assert!(e.target_assumed);
                assert_eq!(e.verdict, "Not judged");
                assert!(e.samples.iter().all(|s| s.rating == "Not judged"));
                let text = p.summary().unwrap().advice();
                let compare = format!("compare {} with", counts / 4);
                assert!(text.contains(&compare), "{text}");
            };
            not_judged(&p);
            assert_eq!(p.export().unwrap().target_dpi, 800);
            // Taken from these samples, it cannot judge them or the next
            let offer = p.suggested_dpi().unwrap();
            assert_eq!(offer.known(), Some(f64::from(offered)));
            p.set_dpi_setting(offer);
            not_judged(&p);
            measure(&mut p, &[mv(counts, 0)]);
            not_judged(&p);
            assert_eq!(p.suggested_dpi(), None);
            // Once the user says that the mouse is set to 800
            p.samples.truncate(3);
            p.set_dpi_setting(DpiSetting::given(800));
            let e = p.export().unwrap();
            assert_eq!((e.verdict.as_str(), e.target_assumed), (once_given, false));
        }
    }

    #[test]
    fn samples_of_two_mice_are_not_mixed() {
        let (a, b) = (mouse("Mouse", "port 1"), mouse("Mouse", "port 2"));
        let none = MeasuredMouse::system_pointer();
        let mut p = DpiPanel::new();
        p.input_changed(&a);
        for _ in 0..3 {
            measure(&mut p, &[mv(4760, 0)]);
        }
        assert_eq!(p.suggested_dpi().unwrap().value, 1200);
        // The offer is about mouse A, also while the touchpad that goes for
        // the button moves the pointer
        p.input_changed(&none);
        assert_eq!(p.suggested_dpi().unwrap().value, 1200);
        p.input_changed(&b);
        assert_eq!(p.suggested_dpi(), None);
        p.input_changed(&none);
        assert_eq!(p.suggested_dpi(), None);
        p.input_changed(&b);
        measure(&mut p, &[mv(1600, 0)]);
        let e = p.export().unwrap();
        assert_eq!((e.median_dpi, e.median_sample_count), (400.0, 1));
        assert!(e.samples_agree);
        assert_eq!(p.suggested_dpi().unwrap().value, 400);
        // Every sample says whose it is, and which ones the median is of
        let of: Vec<(&str, bool)> = e
            .samples
            .iter()
            .map(|s| (s.device.as_str(), s.in_median))
            .collect();
        let (first, second) = ("Mouse (046D:C077, USB)", "Mouse (046D:C077, USB) #2");
        assert_eq!(
            of,
            [
                (first, false),
                (first, false),
                (first, false),
                (second, true)
            ]
        );
        assert_eq!(e.device, second);
    }

    #[test]
    fn the_table_names_the_mouse_of_each_sample_of_two_mice() {
        let (a, b) = (mouse("Office Mouse", "1"), mouse("Gaming Mouse", "2"));
        let mut s = Screen::new();
        s.panel.input_changed(&a);
        measure(&mut s.panel, &[mv(3150, 0)]);
        measure(&mut s.panel, &[mv(3150, 0)]);
        // One mouse: its name is above the page
        let shown = s.frame(&[], Vec::new());
        assert!(!shown.contains("Office Mouse"), "{shown}");
        s.panel.input_changed(&b);
        measure(&mut s.panel, &[mv(1600, 0)]);
        let shown = s.frame(&[], Vec::new());
        let rows = |name: &str| shown.lines().filter(|l| l.starts_with(name)).count();
        assert_eq!((rows("Office Mouse"), rows("Gaming Mouse")), (2, 1));
        assert!(shown.lines().any(|l| l == "Mouse"), "{shown}");
    }

    #[test]
    fn esc_gives_the_dpi_field_its_old_value_back() {
        let mut s = Screen::new();
        s.focus(1);
        s.type_text("1600");
        s.key(egui::Key::Escape);
        assert_eq!(s.panel.dpi_setting(), DpiSetting::default());
        s.focus(1);
        s.type_text("1600");
        s.key(egui::Key::Enter);
        assert_eq!(s.panel.dpi_setting().known(), Some(1600.0));
    }

    #[test]
    fn a_distance_that_is_taken_back_keeps_its_unit() {
        for (before, typed, end) in [
            ((4.0, false), "12cm", egui::Key::Escape),
            ((4.0, false), "12cmx", egui::Key::Tab),
            ((4.0, false), "12c", egui::Key::Tab),
            ((10.0 / CM_PER_INCH, true), "4in", egui::Key::Escape),
            ((10.0 / CM_PER_INCH, true), "4inx", egui::Key::Tab),
        ] {
            let mut s = Screen::new();
            (s.panel.target_distance_inches, s.panel.use_cm) = before;
            s.focus(2);
            s.type_text(typed);
            s.key(end);
            let after = (s.panel.target_distance_inches, s.panel.use_cm);
            assert_eq!(after, before, "{typed:?} {end:?}");
        }
    }

    #[test]
    fn a_field_that_was_only_looked_at_changes_nothing() {
        let mut s = Screen::new();
        s.focus(1);
        s.key(egui::Key::Enter);
        assert_eq!(s.panel.dpi_setting(), DpiSetting::default());
        // The unit chosen while the field has the keyboard: 4 in are not
        // 4 cm
        s.focus(2);
        s.panel.use_cm = true;
        s.key(egui::Key::Enter);
        assert_eq!(s.panel.target_distance_inches, 4.0);
        // The arrow keys do change it
        s.panel.use_cm = false;
        s.focus(1);
        s.key(egui::Key::ArrowUp);
        s.key(egui::Key::Enter);
        assert_eq!(s.panel.dpi_setting(), DpiSetting::given(850));
    }

    /// The panel on screen, for typing into it.
    struct Screen {
        ctx: egui::Context,
        panel: DpiPanel,
    }

    impl Screen {
        fn new() -> Self {
            let mut s = Self {
                ctx: egui::Context::default(),
                panel: DpiPanel::new(),
            };
            s.frame(&[], Vec::new());
            s
        }

        /// One frame; returns the text shown.
        fn frame(&mut self, raw: &[RawInputEvent], events: Vec<egui::Event>) -> String {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 1600.0),
                )),
                events,
                ..Default::default()
            };
            let output = self.ctx.run_ui(input, |ui| {
                let c = ui.ctx().clone();
                self.panel.ui(ui, &c, raw, true);
            });
            let mut text = String::new();
            for shape in &output.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    text += &t.galley.job.text;
                    text.push('\n');
                }
            }
            text
        }

        fn key(&mut self, key: egui::Key) -> String {
            let press = |pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            let mut events = vec![press(true)];
            if key == egui::Key::Space {
                events.push(egui::Event::Text(" ".to_string()));
            }
            events.push(press(false));
            self.frame(&[], events);
            self.frame(&[], Vec::new())
        }

        /// Type one key at a time, as a keyboard does.
        fn type_text(&mut self, text: &str) {
            for c in text.chars() {
                if c == ' ' {
                    self.key(egui::Key::Space);
                } else {
                    self.frame(&[], vec![egui::Event::Text(c.to_string())]);
                }
            }
        }

        /// Give the keyboard to the first (target DPI) or second (distance)
        /// field.
        fn focus(&mut self, field: usize) {
            for _ in 0..field {
                self.key(egui::Key::Tab);
            }
            assert_eq!(self.panel.dpi_field.editing, field == 1);
            assert_eq!(self.panel.distance_field.editing, field == 2);
        }

        fn move_mouse(&mut self, counts: i32) {
            self.frame(&[mv(counts, 0)], Vec::new());
        }
    }

    #[test]
    fn space_right_after_the_number_measures_with_it() {
        // Type 1600, put the mouse on the mark, SPACE, 4 in, SPACE
        for moved in [0, 500] {
            let mut s = Screen::new();
            s.focus(1);
            s.type_text("1600");
            s.move_mouse(moved);
            s.key(egui::Key::Space);
            assert!(s.panel.is_running());
            s.move_mouse(6400);
            s.key(egui::Key::Space);
            assert!(!s.panel.is_running());
            let e = s.panel.export().unwrap();
            assert_eq!(e.samples[0].target_dpi, 1600);
            assert_eq!(e.samples[0].measured_dpi, 1600.0);
            // The next SPACE starts again
            s.key(egui::Key::Space);
            assert!(s.panel.is_running());
        }
    }

    #[test]
    fn a_space_inside_a_number_does_not_start_a_measurement() {
        let mut s = Screen::new();
        s.focus(1);
        for c in ["2", "6", " ", "0", "0", "0"] {
            s.type_text(c);
            assert!(!s.panel.is_running(), "{:?}", c);
        }
        assert_eq!(s.panel.dpi.value, 26_000);
        // Now the number is complete
        s.key(egui::Key::Space);
        assert!(s.panel.is_running());

        // The unit after a DPI shows that the space was part of the text
        let mut s = Screen::new();
        s.focus(1);
        s.type_text("1600 dpi");
        assert!(!s.panel.is_running());
        assert_eq!(s.panel.dpi.value, 1600);
        assert!(s.panel.export().is_none());
        s.key(egui::Key::Space);
        assert!(s.panel.is_running());

        // The unit after a distance, in the other unit than shown
        let mut s = Screen::new();
        s.focus(2);
        s.type_text("12,5 cm");
        assert!(!s.panel.is_running());
        assert!((s.panel.get_target_distance() - 12.5 / 2.54).abs() < 1e-4);
        assert_eq!(s.panel.distance_label(), "12.5 cm");
        let text = s.key(egui::Key::Enter);
        assert!(text.contains("12.5\n cm"), "{}", text);
        s.key(egui::Key::Space);
        assert!(s.panel.is_running());

        // A bare number, then the hand goes to the mouse
        let mut s = Screen::new();
        s.focus(2);
        s.type_text("6");
        let text = s.key(egui::Key::Space);
        assert!(!s.panel.is_running());
        assert!(text.contains("Press Enter to finish typing, then SPACE"));
        s.move_mouse(400);
        s.key(egui::Key::Space);
        assert!(s.panel.is_running());
        assert_eq!(s.panel.get_target_distance(), 6.0);
    }

    #[test]
    fn typed_numbers_are_read_as_people_write_them() {
        for (text, dpi) in [
            ("1,600", 1600),
            ("1.6k", 1600),
            ("1 600", 1600),
            ("26,000", 26_000),
            ("50", 50),
        ] {
            let mut s = Screen::new();
            s.focus(1);
            s.type_text(text);
            s.key(egui::Key::Enter);
            assert_eq!(s.panel.dpi.value, dpi, "{}", text);
            assert!(s.panel.dpi_field.refused.is_none());
        }
        for (text, inches) in [("3,5", 3.5), ("10cm", 10.0 / 2.54), ("120mm", 12.0 / 2.54)] {
            let mut s = Screen::new();
            s.focus(2);
            s.type_text(text);
            s.key(egui::Key::Enter);
            let got = s.panel.get_target_distance();
            assert!((got - inches).abs() < 1e-4, "{}: {}", text, got);
        }
    }

    #[test]
    fn an_unusable_number_changes_nothing_and_is_named() {
        // "160" on the way to "160x" was a usable number for a moment
        for text in ["160x", "20", "99999", "abc"] {
            let mut s = Screen::new();
            s.focus(1);
            s.type_text(text);
            let shown = s.key(egui::Key::Enter);
            assert_eq!(s.panel.dpi.value, 800, "{}", text);
            assert!(
                shown.contains(&format!("Could not use \"{text}\"")),
                "{}",
                shown
            );
            assert!(shown.contains("50 to 64000"));
            // Gone with the next number
            s.focus(1);
            s.type_text("400");
            let shown = s.key(egui::Key::Enter);
            assert!(!shown.contains("Could not use"));
            assert_eq!(s.panel.dpi.value, 400);
        }
        // Nor is a measurement started with it
        let mut s = Screen::new();
        s.focus(1);
        s.type_text("160x");
        let shown = s.key(egui::Key::Space);
        assert!(!s.panel.is_running());
        assert!(shown.contains("Could not use \"160x\""), "{}", shown);
        // Out of range in the unit typed
        let mut s = Screen::new();
        s.focus(2);
        s.type_text("5 mm");
        let shown = s.key(egui::Key::Enter);
        assert_eq!(s.panel.get_target_distance(), 4.0);
        assert!(shown.contains("Could not use \"5 mm\""), "{}", shown);
    }

    #[test]
    fn the_unit_choice_is_kept_and_the_default_is_round_in_both() {
        let mut p = DpiPanel::new();
        assert_eq!(p.distance_label(), "4 inches");
        for (inches, label) in [
            (DEFAULT_DISTANCE_CM / CM_PER_INCH, "10 cm"),
            (15.0 / CM_PER_INCH, "15 cm"),
            (4.0, "4 inches"),
            (2.5, "2.5 inches"),
        ] {
            p.set_target_distance(inches);
            assert_eq!(p.distance_label(), label);
        }
    }

    #[test]
    fn centimetre_distance_converts_to_inches() {
        let mut p = DpiPanel::new();
        p.use_cm = true;
        p.set_target_distance(10.0 / CM_PER_INCH);
        assert_eq!(p.distance_label(), "10 cm");
        p.set_dpi_setting(DpiSetting::given(1000));
        // 10 cm = 3.937 in, at 1000 DPI = 3937 counts
        let dpi = measure(&mut p, &[mv(3937, 0)]);
        assert!((dpi - 1000.0).abs() < 2.0, "{}", dpi);
    }

    #[test]
    fn a_measurement_that_lost_counts_is_not_recorded() {
        // 800 DPI over 2 in: 1600 counts, of which the system dropped about
        // a fifth while the reader fell behind
        let mut p = DpiPanel::new();
        p.set_target_distance(2.0);
        let mut events: Vec<_> = (0..320).map(|_| mv(4, 0)).collect();
        events[160].lost_before = true;
        events.truncate(320 - 80);
        assert_eq!(measure(&mut p, &events), 0.0);
        assert!(p.export().is_none());
        assert!(p.discarded_for_gap);
        // Measured again without a gap: recorded
        let dpi = measure(&mut p, &[mv(1600, 0)]);
        assert!((dpi - 800.0).abs() < 1.0, "{}", dpi);
        assert!(!p.discarded_for_gap);
        assert_eq!(p.export().unwrap().samples.len(), 1);
    }

    #[test]
    fn fallback_does_not_measure() {
        let ctx = egui::Context::default();
        let mut p = DpiPanel::new();
        p.start_measurement();
        let events: Vec<_> = (0..100).map(|_| mv(4, 0)).collect();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let c = ui.ctx().clone();
            p.ui(ui, &c, &events, false);
        });
        assert!(!p.is_running());
        assert_eq!(p.current_pos, (0, 0));
    }

    #[test]
    fn losing_raw_input_cancels_the_measurement_without_mixing() {
        // Half the movement from the measured mouse, then it is unplugged
        // and another one is read: nothing of either is recorded, and the
        // panel says why
        let ctx = egui::Context::default();
        let frame = |p: &mut DpiPanel, events: &[RawInputEvent], raw: bool| {
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
                let c = ui.ctx().clone();
                p.ui(ui, &c, events, raw);
            });
        };
        let mut p = DpiPanel::new();
        p.start_measurement();
        let half: Vec<_> = (0..400).map(|_| mv(2, 0)).collect();
        frame(&mut p, &half, true);
        assert_eq!(p.current_pos, (800, 0));
        frame(&mut p, &[], false);
        assert!(!p.is_running() && p.cancelled_for_input);
        frame(&mut p, &half, true);
        assert_eq!(p.current_pos, (800, 0));
        assert!(p.export().is_none());
        // The next measurement starts clean
        p.start_measurement();
        assert!(!p.cancelled_for_input);
        assert_eq!(p.current_pos, (0, 0));
    }
}
