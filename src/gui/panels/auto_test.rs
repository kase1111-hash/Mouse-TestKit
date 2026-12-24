//! Automated diagnostics panel
//!
//! Drives `mouse_testkit::analysis::diagnostics::AutoTest`: a guided,
//! timed sequence of phases that looks for faults on its own (phantom input
//! at rest, stutters and unstable polling, switch bounce, sticky or stuck
//! buttons, scroll encoder skips, lift-off jumps) and produces a report.
//!
//! The engine is fed from `App::ui` every frame regardless of which panel
//! is visible, so navigating away does not lose events.
//!
//! Without the raw-input bridge the engine runs with
//! `timing_reliable: false` and skips every check that needs report timing
//! or raw sensor counts; wheel input is then summed into whole notches here.

use eframe::egui;
use std::time::Instant;

use super::accel::take_whole_points;
use super::dpi_setting::DpiSetting;
use crate::export::ExportFormat;
use crate::input_bridge::{RawInputEvent, RawInputKind, Renamed};
use crate::theme::ThemeColors;
use mouse_testkit::analysis::diagnostics::{
    AutoTest, Config, Phase, Report, Severity, StepState, Verdict,
};
use mouse_testkit::device::DeviceInfo;
use mouse_testkit::types::{MouseButton, MouseEvent};

pub struct AutoTestPanel {
    engine: AutoTest,
    /// Wall-clock origin for converting timestamps to seconds.
    epoch: Instant,
    /// Whether the last run used precise raw-input timestamps.
    last_run_raw: bool,
    /// The unit measured now (`InputDevice::unit`, see
    /// [`Self::input_changed`])...
    measured: Option<String>,
    /// ... and the mouse the raw-input run started with. Plugged back in,
    /// or reconnected over its wireless link, that mouse is a new device of
    /// the same unit; another device, even of the same model, is not
    /// measured in its place.
    run_mouse: Option<String>,
    show_metrics: bool,
    /// Framework input: partial wheel movement not yet worth a notch.
    wheel: WheelAccumulator,
    /// Framework input: pointer movement not yet worth a whole point.
    pointer_remainder: (f32, f32),
    /// The mouse's DPI for the rest and lift steps (`Config::dpi`).
    dpi: DpiSetting,
    /// Parts the user says the device does not have: their steps are left
    /// out (`Config::include_scroll`, `Config::include_lift`).
    no_wheel: bool,
    no_lift: bool,
    /// What the next run measures, for its report (`Config::device`).
    device: Option<DeviceInfo>,
    /// The user asked on this page to save the results.
    export: Option<ExportFormat>,
}

/// Which input feeds the engine this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputPath {
    Raw,
    Framework,
    /// Nothing: a raw-input run whose mouse is gone (or another device is
    /// measured instead). Frame-stamped pointer input would be judged with
    /// device-timing rules (16 ms frames read as stutters, a press and
    /// release in one frame as bounce).
    Neither,
}

/// The input path for a run that started with (`run_raw`) or without raw
/// input, when raw input is `has_bridge` now. A run keeps the kind of input
/// it started with.
fn input_path(run_raw: bool, has_bridge: bool) -> InputPath {
    match (run_raw, has_bridge) {
        (true, true) => InputPath::Raw,
        (true, false) => InputPath::Neither,
        (false, _) => InputPath::Framework,
    }
}

/// Turns window-system wheel deltas into whole notches.
///
/// Framework input reports wheel movement in lines, points or pages, and
/// high-resolution or smooth-scrolling wheels split one notch into many small
/// events. Counting every event as a notch would overcount, and a tiny
/// backwards wobble would look like an encoder skip, so partial movement is
/// summed until it reaches a whole line (one notch on a standard wheel).
///
/// macOS is the exception: it reports each notch of a standard wheel as one
/// line event whose size is accelerated (a slow notch is a fraction of a
/// line, a fast one several lines), so there each line event is one notch.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct WheelAccumulator {
    lines: f32,
    line_event_is_notch: bool,
}

impl WheelAccumulator {
    /// The accumulator for the window system this build runs on.
    pub(crate) fn for_platform() -> Self {
        Self::new(cfg!(target_os = "macos"))
    }

    pub(crate) fn new(line_event_is_notch: bool) -> Self {
        Self {
            lines: 0.0,
            line_event_is_notch,
        }
    }

    /// Add one wheel event and return the whole notches it completes
    /// (positive = up / away from the user). `points_per_line` converts
    /// point deltas; a page delta counts as one notch per page, which is what
    /// one notch scrolls with the "one screen at a time" setting.
    pub(crate) fn add(&mut self, unit: egui::MouseWheelUnit, dy: f32, points_per_line: f32) -> i32 {
        let lines = match unit {
            egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => dy,
            egui::MouseWheelUnit::Point => dy / points_per_line.max(1.0),
        };
        if !lines.is_finite() || lines == 0.0 {
            return 0;
        }
        if self.line_event_is_notch && unit == egui::MouseWheelUnit::Line {
            self.lines = 0.0;
            return lines.signum() as i32;
        }
        // Leftover from scrolling one way must not eat into the other way.
        if self.lines != 0.0 && self.lines.signum() != lines.signum() {
            self.lines = 0.0;
        }
        self.lines += lines;
        // Tolerate float error so four quarter-line events make a notch.
        let whole = (self.lines + 1e-3 * self.lines.signum()).trunc();
        self.lines -= whole;
        whole as i32
    }
}

pub(super) fn to_lib_event(kind: &RawInputKind) -> MouseEvent {
    match *kind {
        RawInputKind::Move { dx, dy } => MouseEvent::Move { dx, dy },
        RawInputKind::ButtonPress(b) => MouseEvent::ButtonPress(b.into()),
        RawInputKind::ButtonRelease(b) => MouseEvent::ButtonRelease(b.into()),
        RawInputKind::Scroll { delta } => MouseEvent::Scroll { delta },
    }
}

fn severity_color(s: Severity) -> egui::Color32 {
    match s {
        Severity::Info => ThemeColors::text_secondary(),
        Severity::Warning => egui::Color32::YELLOW,
        Severity::Critical => egui::Color32::from_rgb(255, 90, 90),
    }
}

fn verdict_color(report: &Report) -> egui::Color32 {
    match report.verdict {
        // Green is for a run that made every check
        _ if report.is_limited() => ThemeColors::text_secondary(),
        Verdict::Healthy => ThemeColors::success(),
        Verdict::Attention => egui::Color32::YELLOW,
        Verdict::Faulty => egui::Color32::from_rgb(255, 90, 90),
        Verdict::Inconclusive => ThemeColors::text_secondary(),
    }
}

impl AutoTestPanel {
    pub fn new() -> Self {
        Self {
            engine: AutoTest::new(Config::default()),
            epoch: Instant::now(),
            last_run_raw: true,
            measured: None,
            run_mouse: None,
            show_metrics: false,
            wheel: WheelAccumulator::for_platform(),
            pointer_remainder: (0.0, 0.0),
            dpi: DpiSetting::default(),
            no_wheel: false,
            no_lift: false,
            device: None,
            export: None,
        }
    }

    /// The kind of file the user asked to save the results as, once.
    pub fn take_export(&mut self) -> Option<ExportFormat> {
        self.export.take()
    }

    /// The mouse's DPI, for judging distances in mm. Until the user has
    /// confirmed it, 800 is assumed and the report says so. Used from the
    /// next run on.
    pub fn set_dpi(&mut self, dpi: DpiSetting) {
        self.dpi = dpi;
    }

    /// The same, as edited on this page.
    pub fn dpi(&self) -> DpiSetting {
        self.dpi
    }

    /// The mouse the next run measures, named in its report.
    pub fn set_device(&mut self, device: DeviceInfo) {
        self.device = Some(device);
    }

    /// Whether the device can be lifted, as the user said on this page.
    pub fn liftable(&self) -> bool {
        !self.no_lift
    }

    /// Settings of the next run.
    fn next_config(&self, has_bridge: bool) -> Config {
        Config {
            timing_reliable: has_bridge,
            dpi: self.dpi.known(),
            include_scroll: !self.no_wheel,
            include_lift: self.liftable(),
            device: self.device.clone(),
            ..Config::default()
        }
    }

    pub fn is_running(&self) -> bool {
        self.engine.is_running()
    }

    pub fn report(&self) -> Option<&Report> {
        self.engine.report()
    }

    fn secs(&self, t: Instant) -> f64 {
        t.duration_since(self.epoch).as_secs_f64()
    }

    /// The measured input changed: `device` (its unit, see
    /// `InputDevice::unit`) is measured now, or nothing. Called by the app before the frame's input, whichever page
    /// is shown. The step in progress of a raw-input run did not see all of
    /// its mouse's input, so it is not judged.
    pub fn input_changed(&mut self, device: Option<&str>) {
        self.measured = device.map(str::to_owned);
        if self.engine.is_running() && self.last_run_raw {
            self.engine.input_lost();
        }
    }

    /// A mouse got its real name: a run on it goes on, and its report uses
    /// the name.
    pub fn mouse_renamed(&mut self, renamed: &Renamed) {
        if let Some(device) = self.engine.device_mut() {
            renamed.apply(self.run_mouse.as_deref(), device);
        }
    }

    /// Whether the device measured now is the mouse the run started with
    /// (any, when the run did not record one).
    fn on_run_mouse(&self) -> bool {
        self.run_mouse
            .as_ref()
            .is_none_or(|name| self.measured.as_ref() == Some(name))
    }

    /// Feed this frame's input into the engine. Called every frame from the
    /// app, whether or not this panel is visible.
    pub fn process_input(
        &mut self,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        if !self.engine.is_running() {
            return;
        }
        // Another device is not measured in place of the run's mouse
        let path = input_path(self.last_run_raw, has_bridge && self.on_run_mouse());
        if path == InputPath::Neither {
            // The step in progress did not see everything: the engine says
            // so instead of judging it on what it saw.
            self.engine.input_lost();
        }
        if path == InputPath::Raw {
            for ev in raw_events {
                let t = self.secs(ev.timestamp);
                if ev.lost_before {
                    // Reports were dropped: nothing is judged across the gap
                    self.engine.input_gap(t);
                }
                self.engine.feed(t, &to_lib_event(&ev.kind));
            }
        } else if path == InputPath::Framework {
            // Framework fallback: frame-quantised timing, no per-report data.
            let now = self.secs(Instant::now());
            let (delta, events) = ctx.input(|i| (i.pointer.delta(), i.raw.events.clone()));
            let points_per_line = ctx.options(|o| o.input_options.line_scroll_speed);
            let (dx, dy) = take_whole_points(&mut self.pointer_remainder, delta);
            if dx != 0 || dy != 0 {
                self.engine.feed(now, &MouseEvent::Move { dx, dy });
            }
            for e in &events {
                match e {
                    egui::Event::PointerButton {
                        button, pressed, ..
                    } => {
                        let b = match button {
                            egui::PointerButton::Primary => MouseButton::Left,
                            egui::PointerButton::Secondary => MouseButton::Right,
                            egui::PointerButton::Middle => MouseButton::Middle,
                            egui::PointerButton::Extra1 => MouseButton::Side,
                            egui::PointerButton::Extra2 => MouseButton::Extra,
                        };
                        let ev = if *pressed {
                            MouseEvent::ButtonPress(b)
                        } else {
                            MouseEvent::ButtonRelease(b)
                        };
                        self.engine.feed(now, &ev);
                    }
                    egui::Event::MouseWheel { unit, delta, .. } if delta.y != 0.0 => {
                        let notches = self.wheel.add(*unit, delta.y, points_per_line);
                        if notches != 0 {
                            self.engine
                                .feed(now, &MouseEvent::Scroll { delta: notches });
                        }
                    }
                    _ => {}
                }
            }
        }
        self.engine.tick(self.secs(Instant::now()));
    }

    fn start(&mut self, has_bridge: bool) {
        self.engine = AutoTest::new(self.next_config(has_bridge));
        self.last_run_raw = has_bridge;
        self.run_mouse = self.measured.clone().filter(|_| has_bridge);
        self.wheel = WheelAccumulator::for_platform();
        self.pointer_remainder = (0.0, 0.0);
        self.engine.start(self.secs(Instant::now()));
    }

    #[cfg(test)]
    pub(crate) fn start_for_test(&mut self, has_bridge: bool) {
        self.start(has_bridge);
    }

    /// Use the wheel conversion of every platform but macOS.
    #[cfg(test)]
    fn use_line_wheel_for_test(&mut self) {
        self.wheel = WheelAccumulator::new(false);
    }

    /// Time origin: tests build event timestamps as `epoch + seconds`.
    #[cfg(test)]
    pub(crate) fn epoch_for_test(&self) -> Instant {
        self.epoch
    }

    /// Advance the engine's clock to `secs` after the epoch without input.
    #[cfg(test)]
    pub(crate) fn tick_for_test(&mut self, secs: f64) {
        self.engine.tick(secs);
    }

    /// Whether the run's input is measured now (see [`Self::on_run_mouse`]).
    #[cfg(test)]
    pub(crate) fn on_run_mouse_for_test(&self) -> bool {
        self.on_run_mouse()
    }

    /// Titles of the findings so far.
    #[cfg(test)]
    pub(crate) fn finding_titles_for_test(&self) -> Vec<String> {
        self.engine
            .findings_so_far()
            .iter()
            .map(|f| f.title.clone())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn set_show_metrics_for_test(&mut self, show: bool) {
        self.show_metrics = show;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, has_bridge: bool) {
        ui.heading("Auto Diagnostics");
        ui.add_space(5.0);
        // Not during a run: what to do, and the place to click, must be in view
        // in the window as it opens
        if !self.engine.is_running() {
            ui.label("Runs a short guided check-up and looks for faults by itself: phantom input, stutters, switch bounce, lost clicks, sticky buttons, scroll skips and lift-off jumps.");
        }
        if !has_bridge {
            ui.label(
                egui::RichText::new(
                    "Note: Raw input unavailable — only the rest, button and scroll-direction checks can run. Polling rate, stutter, switch bounce, scroll skips and lift-off need raw input. Keep the pointer inside this window: clicks and scrolls outside it are not seen.",
                )
                .color(egui::Color32::YELLOW)
                .size(11.0),
            );
        }
        ui.add_space(15.0);

        let running = self.engine.is_running();
        if running && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.engine.abort();
        }
        ui.horizontal(|ui| {
            if self.engine.is_running() {
                // Abort sits at the far right, away from where Start / Run
                // Again was (the pointer is often still there when the click
                // step begins), and ignores the mouse during the click step.
                ui.label(
                    egui::RichText::new("Running — follow the instruction below.")
                        .weak()
                        .size(11.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let clicking = self.engine.current_phase() == Some(Phase::Clicks);
                    let abort = ui
                        .add_enabled(!clicking, egui::Button::new("Abort (Esc)"))
                        .on_disabled_hover_text("Press Esc to stop during the click step");
                    if abort.clicked() {
                        self.engine.abort();
                    }
                });
            } else {
                if ui
                    .button(if self.engine.report().is_some() {
                        "Run Again"
                    } else {
                        "Start Diagnostics"
                    })
                    .clicked()
                {
                    self.start(has_bridge);
                }
                if self.engine.report().is_some() {
                    for format in [ExportFormat::Json, ExportFormat::Csv] {
                        let save = ui
                            .button(format!("Save as {}", format.name()))
                            .on_hover_text("Save the results of every test to a file");
                        if save.clicked() {
                            self.export = Some(format);
                        }
                    }
                } else {
                    // Beside the buttons above there is no room for it
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new(
                            "Takes about one minute. Follow the instruction shown for each step.",
                        )
                        .weak()
                        .size(11.0),
                    );
                }
            }
        });

        if !self.engine.is_running() {
            self.ui_options(ui, has_bridge);
        }
        ui.add_space(20.0);

        if self.engine.is_running() {
            self.ui_running(ui);
            ctx.request_repaint();
        } else if let Some(report) = self.engine.report().cloned() {
            self.ui_report(ui, &report);
        } else {
            self.ui_idle(ui, has_bridge);
        }
    }

    /// What the next run should know about the device: all optional.
    fn ui_options(&mut self, ui: &mut egui::Ui, has_bridge: bool) {
        ui.add_space(8.0);
        if has_bridge {
            self.dpi.ui(ui);
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Leave out:");
            ui.checkbox(&mut self.no_wheel, "No scroll wheel");
            ui.checkbox(
                &mut self.no_lift,
                "Cannot be lifted (trackball, pointing stick)",
            );
        });
    }

    fn ui_idle(&self, ui: &mut egui::Ui, has_bridge: bool) {
        // The steps depend on the input source the run will use.
        let preview = AutoTest::new(self.next_config(has_bridge));
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .inner_margin(15.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.label(egui::RichText::new("What happens").strong());
                ui.add_space(5.0);
                for (i, phase) in preview.phases().iter().enumerate() {
                    ui.label(format!(
                        "{}. {} — {}",
                        i + 1,
                        phase.title(),
                        preview.config().instruction(*phase)
                    ));
                }
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(
                        "Each step ends on its own once enough data is collected or its time is up. Press Start Diagnostics, then take your hand off the mouse.",
                    )
                    .weak(),
                );
            });
    }

    fn ui_running(&self, ui: &mut egui::Ui) {
        let Some(status) = self.engine.status() else {
            return;
        };

        // Step list
        egui::Frame::dark_canvas(ui.style())
            .inner_margin(15.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (i, phase) in self.engine.phases().iter().enumerate() {
                        let undecided = self.engine.step_undecided(*phase);
                        let (marker, color) = if i < status.index && undecided {
                            ("?", ThemeColors::text_secondary())
                        } else if i < status.index {
                            ("✔", ThemeColors::success())
                        } else if i == status.index {
                            ("▶", ThemeColors::accent())
                        } else {
                            ("○", ThemeColors::text_muted())
                        };
                        ui.label(
                            egui::RichText::new(format!("{} {}", marker, phase.title()))
                                .color(color),
                        );
                        ui.add_space(12.0);
                    }
                });
            });

        ui.add_space(15.0);

        // Current instruction
        egui::Frame::new()
            .fill(egui::Color32::from_rgb(40, 60, 40))
            .inner_margin(20.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "Step {} of {}: {}",
                        status.index + 1,
                        status.total,
                        status.phase.title()
                    ))
                    .strong()
                    .color(egui::Color32::GREEN),
                );
                ui.add_space(8.0);
                let instruction = self.engine.config().short_instruction(status.phase);
                ui.label(egui::RichText::new(instruction).size(18.0));
                ui.add_space(12.0);
                ui.add(
                    egui::ProgressBar::new(status.progress as f32)
                        .show_percentage()
                        .desired_width(ui.available_width()),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(status.detail.clone());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{:.0} s left",
                                status.remaining_secs.ceil()
                            ))
                            .weak(),
                        );
                    });
                });
            });

        // A dedicated place to click, so the clicks of this step do not land
        // on buttons (Abort, the sidebar's export) and, without raw input,
        // stay inside the window where they can be seen.
        if status.phase == Phase::Clicks {
            ui.add_space(12.0);
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 140.0),
                egui::Sense::click(),
            );
            ui.painter()
                .rect_filled(rect, 8.0, egui::Color32::from_rgb(50, 60, 80));
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Point here and click in a steady beat",
                egui::FontId::proportional(22.0),
                egui::Color32::WHITE,
            );
        }
        if let Some(details) = status.phase.details() {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(details).weak());
        }

        // Findings so far
        let so_far = self.engine.findings_so_far();
        if !so_far.is_empty() {
            ui.add_space(15.0);
            ui.label(egui::RichText::new("Found so far").strong());
            for f in so_far {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(f.severity.label())
                            .size(11.0)
                            .strong()
                            .color(severity_color(f.severity)),
                    );
                    ui.label(&f.title);
                });
            }
        }
    }

    fn ui_report(&mut self, ui: &mut egui::Ui, report: &Report) {
        egui::Frame::dark_canvas(ui.style())
            .inner_margin(20.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("Verdict").weak().size(12.0));
                        ui.label(
                            egui::RichText::new(report.headline())
                                .size(26.0)
                                .strong()
                                .color(verdict_color(report)),
                        );
                    });
                    ui.add_space(30.0);
                    for (label, sev) in [
                        ("Critical", Severity::Critical),
                        ("Warnings", Severity::Warning),
                        ("Notes", Severity::Info),
                    ] {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(label).weak().size(12.0));
                            ui.label(
                                egui::RichText::new(format!("{}", report.count(sev)))
                                    .size(22.0)
                                    .color(severity_color(sev)),
                            );
                        });
                        ui.add_space(20.0);
                    }
                });
                ui.add_space(6.0);
                for line in report.left_out_line().iter().chain(&report.undecided_lines()) {
                    ui.label(line);
                }
                if let Some(mouse) = report.device_line() {
                    ui.label(egui::RichText::new(mouse).weak());
                }
                ui.label(egui::RichText::new(report.steps_line()).weak());
                if !report.timing_reliable {
                    ui.label(
                        egui::RichText::new(
                            "Limited check: without raw input, switch bounce, polling rate, stutter, scroll-wheel skips and lift-off jumps were not tested.",
                        )
                        .color(egui::Color32::YELLOW)
                        .size(12.0),
                    );
                }
            });

        ui.add_space(15.0);

        for (heading, sev, items) in report.finding_groups() {
            ui.label(
                egui::RichText::new(heading)
                    .strong()
                    .color(severity_color(sev)),
            );
            ui.add_space(4.0);
            for f in items {
                egui::Frame::new()
                    .fill(ui.visuals().faint_bg_color)
                    .stroke(egui::Stroke::new(
                        1.0,
                        severity_color(sev).gamma_multiply(0.5),
                    ))
                    .inner_margin(12.0)
                    .corner_radius(8.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&f.title).strong());
                            ui.label(
                                egui::RichText::new(format!("[{}]", report.finding_steps(f)))
                                    .weak()
                                    .size(11.0),
                            );
                        });
                        ui.label(
                            egui::RichText::new(&f.detail).color(ThemeColors::text_secondary()),
                        );
                    });
                ui.add_space(6.0);
            }
            ui.add_space(8.0);
        }

        ui.label(egui::RichText::new(report.not_covered_line()).weak());
        ui.add_space(8.0);

        ui.checkbox(&mut self.show_metrics, "Show raw measurements");
        if self.show_metrics {
            let m = &report.metrics;
            egui::Frame::new()
                .fill(ui.visuals().faint_bg_color)
                .inner_margin(12.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    egui::Grid::new("auto_test_metrics")
                        .num_columns(2)
                        .spacing([24.0, 4.0])
                        .show(ui, |ui| {
                            // A check that was not run or had too little
                            // data shows "not tested", not a 0
                            let or_not_tested =
                                |v: Option<String>| v.unwrap_or_else(|| "not tested".to_string());
                            let rows: Vec<(&str, String)> = vec![
                                ("Rest: movement reports", m.rest_move_events.to_string()),
                                (
                                    "Rest: movement distance",
                                    format!("{:.1} {}", m.rest_distance_counts, report.rest_unit()),
                                ),
                                ("Rest: clicks", m.rest_clicks.to_string()),
                                ("Rest: scroll events", m.rest_scroll_events.to_string()),
                                (
                                    "Rest: seconds with movement",
                                    m.rest_motion_seconds.to_string(),
                                ),
                                (
                                    "Movement: fast report intervals",
                                    m.move_intervals.to_string(),
                                ),
                                (
                                    "Movement: polling rate",
                                    match (m.polling_hz, m.polling_nominal_hz) {
                                        (Some(h), _) if m.rate_slow_hz.is_some() => {
                                            let slow = m.rate_slow_hz.unwrap_or(h);
                                            format!("changed between {} and {} Hz", slow, h)
                                        }
                                        (Some(h), Some(n)) => {
                                            format!("{} Hz (nominal {} Hz)", h, n)
                                        }
                                        (Some(h), None) => format!("{} Hz", h),
                                        (None, _) => "n/a".to_string(),
                                    },
                                ),
                                (
                                    "Movement: arriving",
                                    m.delivered_hz
                                        .map_or("n/a".to_string(), |h| format!("{} a second", h)),
                                ),
                                (
                                    "Movement: stutters",
                                    or_not_tested(
                                        report.stutter_rate_percent().map(|rate| {
                                            format!("{} ({:.2}%)", m.stutter_count, rate)
                                        }),
                                    ),
                                ),
                                (
                                    "Movement: unstable intervals",
                                    or_not_tested(
                                        report
                                            .unstable_interval_percent()
                                            .map(|rate| format!("{:.1}%", rate)),
                                    ),
                                ),
                                (
                                    "Movement: worst interval",
                                    or_not_tested(
                                        report
                                            .stutter_rate_percent()
                                            .map(|_| format!("{:.1} ms", m.max_interval_ms)),
                                    ),
                                ),
                                (
                                    "Movement: freezes (0.1-3 s)",
                                    or_not_tested(report.movement_freezes().map(|v| v.to_string())),
                                ),
                                (
                                    "Movement: gaps of 0.1-1 s",
                                    or_not_tested(report.movement_freezes().map(|_| {
                                        if m.movement_gaps == 0 {
                                            "0".to_string()
                                        } else {
                                            format!(
                                                "{}, longest {:.0} ms",
                                                m.movement_gaps, m.longest_gap_ms
                                            )
                                        }
                                    })),
                                ),
                                (
                                    "Movement: pauses > 1 s",
                                    or_not_tested(
                                        report
                                            .movement_freezes()
                                            .map(|_| m.movement_pauses.to_string()),
                                    ),
                                ),
                                (
                                    "Clicks: left / right / other",
                                    format!(
                                        "{} / {} / {}",
                                        m.left_clicks, m.right_clicks, m.other_clicks
                                    ),
                                ),
                                (
                                    "Clicks: bounce events",
                                    or_not_tested(report.bounce_events().map(|v| v.to_string())),
                                ),
                                (
                                    "Clicks: micro presses",
                                    or_not_tested(report.micro_presses().map(|v| v.to_string())),
                                ),
                                (
                                    "Clicks: possibly lost",
                                    or_not_tested(report.missing_clicks()),
                                ),
                                ("Clicks: long holds", m.sticky_releases.to_string()),
                                ("Clicks: stuck buttons", m.stuck_buttons.to_string()),
                                (
                                    "Clicks: hold avg / max",
                                    format!("{:.0} / {:.0} ms", m.avg_hold_ms, m.max_hold_ms),
                                ),
                                (
                                    "Clicks: shortest press interval",
                                    m.min_press_interval_ms
                                        .map(|v| format!("{:.1} ms", v))
                                        .unwrap_or_else(|| "n/a".to_string()),
                                ),
                                (
                                    "Scroll: down / up",
                                    format!("{} / {}", m.scroll_down, m.scroll_up),
                                ),
                                (
                                    "Scroll: reversals",
                                    or_not_tested(report.scroll_reversals().map(|v| v.to_string())),
                                ),
                                (
                                    "Scroll: lone wrong-way notches",
                                    or_not_tested(
                                        report.scroll_lone_reversals().map(|v| v.to_string()),
                                    ),
                                ),
                                (
                                    "Lift: jumps",
                                    or_not_tested(report.lift_jump_split().map(
                                        |(jumps, possible)| match possible {
                                            0 => jumps.to_string(),
                                            _ => format!("{} +{} possible", jumps, possible),
                                        },
                                    )),
                                ),
                                (
                                    "Lift: largest jump",
                                    or_not_tested(
                                        report.lift_jumps().map(|_| {
                                            format!("{:.0} counts", m.lift_max_jump_counts)
                                        }),
                                    ),
                                ),
                            ];
                            for (k, v) in rows {
                                ui.label(egui::RichText::new(k).weak());
                                ui.label(v);
                                ui.end_row();
                            }
                        });
                });
        }

        ui.add_space(10.0);
        ui.label(
            egui::RichText::new(
                "Use the JSON / CSV export in the sidebar to save this report together with any other test results.",
            )
            .weak()
            .size(11.0),
        );

        // Keep the phase list handy below the report
        ui.add_space(15.0);
        ui.collapsing("Steps in this check-up", |ui| {
            for (i, phase) in self.engine.phases().iter().enumerate() {
                ui.label(format!(
                    "{} {}. {} — {}",
                    match report.step_state(*phase) {
                        StepState::Judged => "✔",
                        StepState::Undecided => "?",
                        StepState::NotFinished => "○",
                    },
                    i + 1,
                    phase.title(),
                    self.engine.config().instruction(*phase)
                ));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_bridge::RawButton;
    use std::time::Duration;

    #[test]
    fn the_start_page_choices_reach_the_run() {
        let mut p = AutoTestPanel::new();
        p.start(true);
        assert_eq!(p.engine.phases().len(), 5);
        assert_eq!(p.engine.config().dpi, None);
        // A wheel-less trackball at a confirmed 800 DPI
        p.no_wheel = true;
        p.no_lift = true;
        p.set_dpi(DpiSetting::given(800));
        p.start(true);
        assert_eq!(
            p.engine.phases(),
            [Phase::Rest, Phase::Movement, Phase::Clicks]
        );
        assert_eq!(p.engine.config().dpi, Some(800.0));
    }

    #[test]
    fn a_run_keeps_the_input_it_started_with() {
        assert_eq!(input_path(true, true), InputPath::Raw);
        // The mouse reconnecting mid-run: frame-timed pointer input must not
        // reach an engine that judges device timing
        assert_eq!(input_path(true, false), InputPath::Neither);
        // A device claimed during a framework run: its counts are not the
        // pointer units the run measures
        assert_eq!(input_path(false, true), InputPath::Framework);
        assert_eq!(input_path(false, false), InputPath::Framework);
    }

    #[test]
    fn losing_raw_input_mid_run_is_noted_and_feeds_nothing() {
        // The mouse is unplugged during the rest step; the pointer still
        // reports a frame-timed click from another input
        let ctx = egui::Context::default();
        let mut panel = AutoTestPanel::new();
        panel.start_for_test(true);
        let input = egui::RawInput {
            events: vec![egui::Event::PointerButton {
                pos: egui::pos2(10.0, 10.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        for _ in 0..2 {
            let _ = ctx.run_ui(input.clone(), |ui| {
                let c = ui.ctx().clone();
                panel.process_input(&c, &[], false);
            });
        }
        // Noted once for the step, which is then not judged
        let findings = panel.engine.findings_so_far();
        assert_eq!(findings.len(), 1, "{:?}", findings);
        assert_eq!(findings[0].title, "Input lost during the step");
        assert_eq!(findings[0].phase, Phase::Rest);
        panel.engine.abort();
        assert!(panel
            .engine
            .report()
            .unwrap()
            .untested
            .contains(&Phase::Rest));
    }
    use egui::MouseWheelUnit::{Line, Page, Point};

    fn run_frame(
        ctx: &egui::Context,
        panel: &mut AutoTestPanel,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            panel.process_input(&ctx, &[], false);
            panel.ui(ui, &ctx, false);
        })
    }

    #[test]
    fn a_slow_creep_shows_without_raw_input() {
        // Under half a point a frame each frame rounds to nothing, over half
        // a point to too much; the creep is the same
        for per_frame in [0.4f32, 0.6] {
            let ctx = egui::Context::default();
            let mut panel = AutoTestPanel::new();
            panel.start(false);
            let mut x = 300.0f32;
            while panel.engine.current_phase() == Some(Phase::Rest) {
                x += per_frame;
                let moved = egui::Event::PointerMoved(egui::pos2(x, 400.0));
                run_frame(&ctx, &mut panel, vec![moved]);
                // The next frame, 16 ms later
                panel.epoch -= Duration::from_millis(16);
            }
            panel.engine.abort();
            let report = panel.report().unwrap();
            assert_eq!(report.findings[0].title, "Sensor moves on its own");
            let per_minute = report.metrics.rest_drift_per_minute.unwrap();
            let sent = f64::from(x - 300.0) / report.duration_secs * 60.0;
            assert!(
                (0.9 * sent..1.1 * sent).contains(&per_minute),
                "{} of {}",
                per_minute,
                sent
            );
        }
    }

    fn button_at(pos: egui::Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn button(button: egui::PointerButton, pressed: bool) -> egui::Event {
        button_at(egui::pos2(600.0, 500.0), button, pressed)
    }

    /// Centre of the first text drawn as exactly `label`.
    fn text_center(out: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        fn find(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()).center())
                }
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, label)),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|c| find(&c.shape, label))
    }

    /// Click with the pointer at `pos`: one frame down, one frame up.
    fn click_at(
        ctx: &egui::Context,
        panel: &mut AutoTestPanel,
        pos: egui::Pos2,
        b: egui::PointerButton,
    ) {
        run_frame(
            ctx,
            panel,
            vec![egui::Event::PointerMoved(pos), button_at(pos, b, true)],
        );
        run_frame(ctx, panel, vec![button_at(pos, b, false)]);
    }

    #[test]
    fn another_mouse_is_not_measured_in_place_of_the_runs() {
        // A click during the rest step at 3 s and 4 s: phantom input of
        // the measured mouse
        let rest_clicks = |chosen_after_start: &str| {
            let ctx = egui::Context::default();
            let mut panel = AutoTestPanel::new();
            panel.input_changed(Some("Office Mouse"));
            panel.start_for_test(true);
            panel.input_changed(Some(chosen_after_start));
            let epoch = panel.epoch_for_test();
            for secs in [3, 4] {
                let press = RawInputEvent {
                    kind: RawInputKind::ButtonPress(RawButton::Left),
                    timestamp: epoch + Duration::from_secs(secs),
                    lost_before: false,
                };
                panel.process_input(&ctx, &[press], true);
            }
            let noted = panel
                .finding_titles_for_test()
                .contains(&"Input lost during the step".to_string());
            panel.engine.abort();
            (panel.report().unwrap().metrics.rest_clicks, noted)
        };
        // Another mouse chosen: the step is noted and its clicks not counted
        assert_eq!(rest_clicks("Gaming Mouse"), (0, true));
        // The run's mouse back (plugged in again: a new device of the same
        // name): measured again, though the interrupted step is not judged
        assert_eq!(rest_clicks("Office Mouse"), (2, true));
    }

    /// Movement-step findings of a run fed 4 s of a 1 kHz mouse moving
    /// briskly, from whose reports the kernel drops 42 ms every 0.5 s (the
    /// reader fell behind); the first report after each hole is marked when
    /// `marked`.
    fn movement_with_dropped_reports(marked: bool) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut panel = AutoTestPanel::new();
        panel.start_for_test(true);
        panel.tick_for_test(7.5);
        assert_eq!(panel.engine.current_phase(), Some(Phase::Movement));
        let epoch = panel.epoch_for_test();
        let mut events = Vec::new();
        let mut after_hole = false;
        for k in 1..=4000u64 {
            if k > 500 && k % 500 < 42 {
                after_hole = true;
                continue;
            }
            events.push(RawInputEvent {
                kind: RawInputKind::Move { dx: 3, dy: 1 },
                timestamp: epoch + Duration::from_millis(7500 + k),
                lost_before: marked && after_hole,
            });
            after_hole = false;
        }
        for frame in events.chunks(16) {
            panel.process_input(&ctx, frame, true);
        }
        panel.tick_for_test(30.0);
        panel
            .engine
            .findings_so_far()
            .iter()
            .filter(|f| f.phase == Phase::Movement)
            .map(|f| f.title.clone())
            .collect()
    }

    #[test]
    fn reports_the_system_dropped_are_not_judged_as_stutters() {
        let found = movement_with_dropped_reports(true);
        assert!(found.iter().all(|t| !t.contains("stutter")), "{:?}", found);
        // Unmarked, the holes read as the mouse stuttering
        let found = movement_with_dropped_reports(false);
        assert!(found.iter().any(|t| t.contains("stutter")), "{:?}", found);
    }

    #[test]
    fn clicking_where_run_again_was_does_not_abort_the_click_step() {
        let ctx = egui::Context::default();
        ctx.set_fonts(egui::FontDefinitions::default());
        let mut panel = AutoTestPanel::new();
        // Start a run with the button, stop it with Esc to get "Run Again"
        let out = run_frame(&ctx, &mut panel, Vec::new());
        let start = text_center(&out, "Start Diagnostics").expect("start button");
        click_at(&ctx, &mut panel, start, egui::PointerButton::Primary);
        assert!(panel.is_running());
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        run_frame(&ctx, &mut panel, vec![esc]);
        assert!(!panel.is_running());
        let out = run_frame(&ctx, &mut panel, Vec::new());
        let again = text_center(&out, "Run Again").expect("run again button");
        click_at(&ctx, &mut panel, again, egui::PointerButton::Primary);
        assert!(panel.is_running());

        // Without raw input the click step follows the rest step directly,
        // with the pointer still where Run Again was.
        // (well past the 7 s: the clock ran while the page was drawn)
        panel.tick_for_test(15.0);
        assert_eq!(panel.engine.current_phase(), Some(Phase::Clicks));
        for b in [egui::PointerButton::Primary; 20]
            .into_iter()
            .chain([egui::PointerButton::Secondary; 10])
        {
            click_at(&ctx, &mut panel, again, b);
            assert!(
                panel.is_running(),
                "a click during the click step stopped the run"
            );
        }
        assert_eq!(panel.engine.current_phase(), Some(Phase::Scroll));
    }

    fn wheel(unit: egui::MouseWheelUnit, dy: f32) -> egui::Event {
        egui::Event::MouseWheel {
            unit,
            delta: egui::vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn framework_input_counts_whole_notches_and_skips_timing_checks() {
        let ctx = egui::Context::default();
        ctx.set_fonts(egui::FontDefinitions::default());
        let mut panel = AutoTestPanel::new();
        panel.start_for_test(false);
        panel.use_line_wheel_for_test();
        assert_eq!(
            panel.engine.phases(),
            &[Phase::Rest, Phase::Clicks, Phase::Scroll]
        );
        // Skip the rest step on the engine's clock
        panel.tick_for_test(15.0);
        assert_eq!(panel.engine.current_phase(), Some(Phase::Clicks));
        // Quick clicks: press and release arrive in the same frame
        for b in [egui::PointerButton::Primary; 20]
            .into_iter()
            .chain([egui::PointerButton::Secondary; 10])
        {
            run_frame(&ctx, &mut panel, vec![button(b, true), button(b, false)]);
        }
        assert_eq!(panel.engine.current_phase(), Some(Phase::Scroll));
        // Hi-res wheel: quarter-line steps, plus one tiny backwards wobble
        for _ in 0..40 {
            run_frame(&ctx, &mut panel, vec![wheel(Line, -0.25)]);
        }
        run_frame(&ctx, &mut panel, vec![wheel(Line, 0.1)]);
        for _ in 0..10 {
            run_frame(
                &ctx,
                &mut panel,
                vec![wheel(Point, 20.0), wheel(Point, 20.0)],
            );
        }
        assert!(!panel.is_running());
        let r = panel.report().expect("report");
        assert_eq!(r.metrics.left_clicks, 20);
        assert_eq!(r.metrics.right_clicks, 10);
        assert_eq!(r.metrics.scroll_down, 10);
        assert_eq!(r.metrics.scroll_up, 10);
        assert_eq!(r.metrics.scroll_reversals, 0);
        assert_eq!(r.metrics.micro_presses, 0);
        assert_eq!(r.metrics.bounce_events, 0);
        assert!(!r.timing_reliable);
        assert_eq!(r.verdict, Verdict::Healthy, "{:?}", r.findings);
        // The report view does not call half a check-up healthy
        let out = run_frame(&ctx, &mut panel, Vec::new());
        assert!(text_center(&out, "No fault found (limited check)").is_some());
        assert!(text_center(&out, "Healthy").is_none());
    }

    #[test]
    fn the_report_names_the_mouse_and_the_steps_without_a_result() {
        let ctx = egui::Context::default();
        ctx.set_fonts(egui::FontDefinitions::default());
        let mut panel = AutoTestPanel::new();
        panel.set_device(DeviceInfo::system_pointer());
        panel.start_for_test(false);
        panel.tick_for_test(15.0);
        assert_eq!(panel.engine.current_phase(), Some(Phase::Clicks));
        run_frame(
            &ctx,
            &mut panel,
            vec![
                button(egui::PointerButton::Primary, true),
                button(egui::PointerButton::Primary, false),
            ],
        );
        panel.engine.abort();
        let out = run_frame(&ctx, &mut panel, Vec::new());
        let report = panel.report().unwrap().clone();
        for text in [
            report.headline().to_string(),
            report.device_line().unwrap(),
            report.steps_line(),
            report.undecided_lines()[0].clone(),
            report.not_covered_line(),
        ] {
            assert!(text_center(&out, &text).is_some(), "not shown: {text}");
        }
    }

    #[test]
    fn a_finished_run_can_be_saved_from_its_own_page() {
        let ctx = egui::Context::default();
        let mut panel = AutoTestPanel::new();
        let out = run_frame(&ctx, &mut panel, Vec::new());
        assert!(text_center(&out, "Save as JSON").is_none(), "nothing yet");
        panel.start_for_test(false);
        let out = run_frame(&ctx, &mut panel, Vec::new());
        assert!(text_center(&out, "Save as JSON").is_none(), "running");
        panel.engine.abort();
        for (label, format) in [
            ("Save as JSON", ExportFormat::Json),
            ("Save as CSV", ExportFormat::Csv),
        ] {
            let out = run_frame(&ctx, &mut panel, Vec::new());
            let button = text_center(&out, label).expect(label);
            click_at(&ctx, &mut panel, button, egui::PointerButton::Primary);
            assert_eq!(panel.take_export(), Some(format));
            assert_eq!(panel.take_export(), None, "asked once");
        }
        assert!(!panel.is_running());
    }

    #[test]
    fn whole_notches_count_once() {
        let mut w = WheelAccumulator::default();
        assert_eq!(w.add(Line, -1.0, 40.0), -1);
        assert_eq!(w.add(Line, 3.0, 40.0), 3);
        assert_eq!(w.add(Page, -1.0, 40.0), -1);
    }

    #[test]
    fn high_resolution_steps_add_up_to_one_notch() {
        let mut w = WheelAccumulator::default();
        // A hi-res wheel sending quarter notches
        let total: i32 = (0..8).map(|_| w.add(Line, 0.25, 40.0)).sum();
        assert_eq!(total, 2);
        // Smooth scrolling in points: 40 points per line
        let mut w = WheelAccumulator::default();
        let total: i32 = (0..10).map(|_| w.add(Point, -12.0, 40.0)).sum();
        assert_eq!(total, -3);
    }

    #[test]
    fn macos_line_events_are_one_notch_each_whatever_their_size() {
        let mut w = WheelAccumulator::new(true);
        // A slow notch is a fraction of a line, a fast one several lines
        assert_eq!(w.add(Line, -0.1, 40.0), -1);
        assert_eq!(w.add(Line, -4.5, 40.0), -1);
        assert_eq!(w.add(Line, 0.3, 40.0), 1);
        // Smooth-scrolling devices still add up point deltas
        assert_eq!(w.add(Point, 25.0, 40.0), 0);
        assert_eq!(w.add(Point, 25.0, 40.0), 1);
    }

    #[test]
    fn small_backwards_wobble_is_not_a_notch() {
        let mut w = WheelAccumulator::default();
        assert_eq!(w.add(Line, -0.75, 40.0), 0);
        assert_eq!(w.add(Line, 0.1, 40.0), 0);
        // The leftover from the other direction does not delay a real notch
        assert_eq!(w.add(Line, 0.95, 40.0), 1);
        assert_eq!(w.add(Line, f32::NAN, 40.0), 0);
    }
}
