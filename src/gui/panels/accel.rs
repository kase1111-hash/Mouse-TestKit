//! Acceleration and angle-snapping panels
//!
//! Both tests reason about whole strokes (runs of movement separated by short
//! pauses) rather than individual reports. See
//! `mouse_testkit::analysis::{strokes, acceleration, angle_snap}` for the
//! analysis; this module only collects input and draws the results.
//!
//! With raw input the acceleration test sees the mouse's own counts, before
//! the OS applies pointer acceleration, so it covers sensor/firmware
//! acceleration only and must not be read as a verdict on the OS setting.
//! Without raw input it sees the on-screen pointer, which includes OS
//! acceleration.

use eframe::egui;
use egui_plot::{Line, Plot, PlotPoints, Points};
use std::collections::VecDeque;
use std::time::Instant;

use super::{clear_button, input_changed_notice};
use crate::export::{AccelerationExport, AngleSnapExport};
use crate::input_bridge::{RawInputEvent, RawInputKind};
use mouse_testkit::analysis::acceleration::{
    analyze_strokes, distance_advice, select_passes, stroke_sample, within_percent, AccelAnalysis,
    AccelVerdict, StrokeSample, MIN_STROKES_PER_GROUP, MIN_STROKE_COUNTS,
};
use mouse_testkit::analysis::angle_snap::{
    AngleSnapAnalysis, Lines, SnapVerdict, MIN_NEAR_AXIS_STROKES, PAUSE_ADVICE, SPEED_ADVICE,
    TILT_ADVICE,
};
use mouse_testkit::analysis::strokes::{Stroke, StrokeSegmenter};
use mouse_testkit::analysis::stutter::ClipCheck;

/// A pause this long (seconds) ends a stroke.
const STROKE_GAP_S: f64 = 0.25;
/// When the test is stopped with the Stop button, a stroke that ended this
/// recently (seconds) was the pointer moving to the button. A real last pass
/// ended earlier: a pause of [`STROKE_GAP_S`] split it from that trip, and
/// another such pause passed before the trip was recorded.
const STOP_TRIP_S: f64 = 0.6;
/// Points kept for the angle-snap path drawing.
const MAX_PATH_POINTS: usize = 4000;

/// How an acceleration run was stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopBy {
    /// From the keyboard: the mouse did not move to stop it.
    Key,
    /// With the Stop button, which the measured mouse moved to.
    Button,
    /// The measured input changed: the pass in progress was cut off.
    InputChanged,
}

pub struct AccelPanel {
    // Acceleration detection
    is_running: bool,
    /// Wall-clock origin for converting event timestamps to seconds.
    epoch: Instant,
    accel_segmenter: StrokeSegmenter,
    /// Every movement of the run, in order; the analysis sorts out which
    /// are passes.
    accel_strokes: Vec<StrokeSample>,
    /// End time (s) of the stroke behind the last entry of `accel_strokes`.
    accel_last_end: Option<f64>,
    /// Reports pinned at the largest value the mouse can send: fast passes
    /// come up short then, whatever the sensor does.
    accel_clip: ClipCheck,
    /// Reports were lost during a pass (see `RawInputEvent::lost_before`):
    /// the next stroke finished is the rest of it, not a pass of its own.
    accel_skip_stroke: bool,
    accel_result: Option<AccelAnalysis>,
    /// Whether the current or last acceleration run read raw counts (true)
    /// or the on-screen pointer, which includes OS acceleration.
    accel_raw: bool,
    /// The run was ended because the measured input changed.
    accel_stopped_for_input: bool,

    // Angle snapping detection
    angle_running: bool,
    /// Whether the current angle-snapping run reads raw counts.
    angle_raw: bool,
    /// The run was ended because the measured input changed.
    angle_stopped_for_input: bool,
    angle_segmenter: StrokeSegmenter,
    angle_lines: Lines,
    angle_result: Option<AngleSnapAnalysis>,
    /// Cumulative path for visualisation (plot coordinates: y up).
    angle_points: VecDeque<(f64, f64)>,
    angle_accumulated_pos: (f64, f64),

    /// Pointer movement (points) not yet passed on as whole points in the
    /// framework-input fallback.
    pointer_remainder: (f32, f32),
}

/// Add a frame's pointer movement to `remainder` and take out the whole
/// points. Rounding each frame on its own would lose or add up to half a
/// point per frame, and a slow pass moves only a point or two per frame on a
/// high-refresh display: the counts of slow passes would be off by tens of
/// percent and look like acceleration, and the creep of an untouched mouse
/// would not show at all in Auto Diagnostics.
pub(super) fn take_whole_points(remainder: &mut (f32, f32), delta: egui::Vec2) -> (i32, i32) {
    remainder.0 += delta.x;
    remainder.1 += delta.y;
    let (dx, dy) = (remainder.0.round(), remainder.1.round());
    remainder.0 -= dx;
    remainder.1 -= dy;
    (dx as i32, dy as i32)
}

impl AccelPanel {
    pub fn new() -> Self {
        Self {
            is_running: false,
            epoch: Instant::now(),
            accel_segmenter: StrokeSegmenter::new(STROKE_GAP_S),
            accel_strokes: Vec::new(),
            accel_last_end: None,
            accel_clip: ClipCheck::new(),
            accel_skip_stroke: false,
            accel_result: None,
            accel_raw: true,
            accel_stopped_for_input: false,
            angle_running: false,
            angle_raw: true,
            angle_stopped_for_input: false,
            angle_segmenter: StrokeSegmenter::new(STROKE_GAP_S),
            angle_lines: Lines::default(),
            angle_result: None,
            angle_points: VecDeque::new(),
            angle_accumulated_pos: (0.0, 0.0),
            pointer_remainder: (0.0, 0.0),
        }
    }

    pub fn is_running(&self) -> bool {
        self.is_running || self.angle_running
    }

    pub fn accel_is_running(&self) -> bool {
        self.is_running
    }

    pub fn angle_is_running(&self) -> bool {
        self.angle_running
    }

    /// The measured input changed (another device, or raw input stopped or
    /// started): runs in progress end, whichever page is shown, keeping the
    /// passes and lines measured so far but not the one cut off.
    pub fn input_changed(&mut self) {
        if self.is_running {
            self.stop_accel(self.secs(Instant::now()), StopBy::InputChanged);
        }
        if self.angle_running {
            self.stop_angle_for_input();
        }
    }

    fn secs(&self, t: Instant) -> f64 {
        t.duration_since(self.epoch).as_secs_f64()
    }

    /// Collect (time, dx, dy) motion for this frame from raw input or the
    /// egui fallback, and where reports were lost: indices into the motion,
    /// each the first after a gap (its length when no motion followed).
    fn frame_motion(
        &mut self,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) -> (Vec<(f64, i32, i32)>, Vec<usize>) {
        if has_bridge {
            let mut motion = Vec::new();
            let mut gaps = Vec::new();
            for ev in raw_events {
                if ev.lost_before && gaps.last() != Some(&motion.len()) {
                    gaps.push(motion.len());
                }
                if let RawInputKind::Move { dx, dy } = ev.kind {
                    motion.push((self.secs(ev.timestamp), dx, dy));
                }
            }
            (motion, gaps)
        } else {
            let delta = ctx.input(|i| i.pointer.delta());
            let (dx, dy) = take_whole_points(&mut self.pointer_remainder, delta);
            if dx != 0 || dy != 0 {
                (vec![(self.secs(Instant::now()), dx, dy)], Vec::new())
            } else {
                (Vec::new(), Vec::new())
            }
        }
    }

    // ── Acceleration ───────────────────────────────────────────────────

    pub fn ui_accel(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        // Raw counts and OS-accelerated pointer movement cannot be compared
        // within one run: stop it, keeping the passes measured so far.
        if self.is_running && has_bridge != self.accel_raw {
            self.stop_accel(self.secs(Instant::now()), StopBy::InputChanged);
        }
        // Stopping from the keyboard does not move the mouse, so the pass in
        // progress is a real one. The key is consumed so it cannot also
        // press a focused button such as Start Test.
        if self.is_running {
            let stop_key = ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                    | i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
            });
            if stop_key {
                self.stop_accel(self.secs(Instant::now()), StopBy::Key);
            }
        }
        // Labels describe the input the run used, not the current one
        let raw = if self.is_running || self.accel_result.is_some() {
            self.accel_raw
        } else {
            has_bridge
        };
        ui.heading("Acceleration Detection");
        ui.add_space(5.0);
        if raw {
            ui.label(
                "Detects acceleration in the mouse's sensor or firmware (more counts for the same distance when you move faster).",
            );
            ui.label(
                egui::RichText::new(
                    "Covers sensor/firmware acceleration only. OS pointer acceleration (Windows \"Enhance pointer precision\", macOS or libinput acceleration) is applied after the raw counts this test reads, so it cannot be seen here - check that setting separately.",
                )
                .weak()
                .size(11.0),
            );
        } else {
            ui.label(
                "Detects acceleration in the on-screen pointer (more movement for the same distance when you move faster).",
            );
            ui.label(
                egui::RichText::new(
                    "Note: Raw input unavailable - measuring the pointer after OS processing, so OS pointer acceleration is included. Keep the pointer inside this window: the screen edge stops it and spoils a pass.",
                )
                .color(egui::Color32::YELLOW)
                .size(11.0),
            );
        }
        ui.add_space(15.0);

        if self.accel_stopped_for_input {
            input_changed_notice(ui);
            ui.add_space(8.0);
        }
        ui.horizontal(|ui| {
            if self.is_running {
                if ui.button("Stop Test").clicked() {
                    self.stop_accel(self.secs(Instant::now()), StopBy::Button);
                }
            } else if ui.button("Start Test").clicked() {
                self.start_accel(has_bridge);
            }
            if clear_button(ui, "Clear Data") {
                self.clear_accel();
            }
        });

        ui.add_space(15.0);

        if self.is_running {
            egui::Frame::new()
                .fill(egui::Color32::from_rgb(40, 60, 40))
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("Test in Progress")
                            .strong()
                            .color(egui::Color32::GREEN),
                    );
                    ui.add_space(5.0);
                    ui.label(format!(
                        "Move the mouse across the SAME physical distance each time: between two marks {}, or against a hard stop at each end.",
                        distance_advice(raw)
                    ));
                    ui.label("Stop for half a second after every pass. Do about 5 passes slowly, then 5 passes quickly.");
                    ui.label("Press Enter or Esc to stop without moving the mouse.");
                    ui.add_space(10.0);
                    let (dx, dy) = self
                        .accel_segmenter
                        .in_progress()
                        .map(|s| s.net_displacement())
                        .unwrap_or_default();
                    let picked = select_passes(&self.accel_strokes);
                    ui.label(format!(
                        "Passes recorded: {}   |   current pass: {:.0} counts",
                        picked.passes.len(),
                        dx.hypot(dy)
                    ));
                    if let Some(note) = picked.left_out_note() {
                        ui.label(egui::RichText::new(note).color(egui::Color32::YELLOW));
                    }
                });
        } else {
            egui::Frame::new()
                .fill(ui.visuals().faint_bg_color)
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new("How This Test Works").strong());
                    ui.add_space(5.0);
                    ui.label("Without acceleration, moving the mouse a fixed distance always produces the same number of counts, however fast you move.");
                    ui.label("With acceleration, fast passes produce more counts than slow passes.");
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new("During the test:").strong());
                    ui.label(format!(
                        "1. Make two marks {}. A hard stop at each end is even better.",
                        distance_advice(raw)
                    ));
                    ui.label("2. Move across it, stop for half a second, move back, stop again - about 5 passes slowly.");
                    ui.label("3. Make about 5 more passes quickly, then press Enter (or Stop Test).");
                    ui.label(format!(
                        "At least {} slow and {} fast passes are needed for a verdict.",
                        MIN_STROKES_PER_GROUP, MIN_STROKES_PER_GROUP
                    ));
                });
        }

        ui.add_space(20.0);

        ui.heading("Counts per Pass vs Duration");
        let picked = select_passes(&self.accel_strokes);
        let median_counts = {
            let mut c: Vec<f64> = picked.passes.iter().map(|s| s.counts).collect();
            mouse_testkit::analysis::polling::median_in_place(&mut c).unwrap_or(1.0)
        };
        // Every pass covers the same distance, so its duration is its speed;
        // counts per second would make a pass that lost counts look slow
        let points: PlotPoints = picked
            .passes
            .iter()
            .map(|s| [s.secs, s.counts / median_counts.max(1.0)])
            .collect();
        let longest = picked.passes.iter().map(|s| s.secs).fold(1.0, f64::max);

        let scatter = Points::new("Passes", points)
            .color(egui::Color32::from_rgb(100, 200, 255))
            .radius(5.0);
        let ideal_line = Line::new(
            "No Acceleration (Ideal)",
            PlotPoints::from_explicit_callback(|_x| 1.0, 0.0..longest * 1.1, 2),
        )
        .color(egui::Color32::GREEN)
        .width(2.0);

        Plot::new("accel_plot")
            .height(250.0)
            .x_axis_label("Duration of the pass (s) - fast passes on the left")
            .y_axis_label("Counts relative to median pass")
            .include_y(0.0)
            .include_y(2.0)
            .show_axes(true)
            .show_grid(true)
            .allow_drag(false)
            .allow_zoom(false)
            .show(ui, |plot_ui| {
                plot_ui.line(ideal_line);
                plot_ui.points(scatter);
            });

        ui.add_space(20.0);

        if let Some(result) = &self.accel_result {
            ui.heading("Detection Result");
            egui::Frame::dark_canvas(ui.style())
                .inner_margin(20.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    let status = result.title(raw);
                    let color = match result.verdict {
                        AccelVerdict::NoAcceleration => egui::Color32::GREEN,
                        AccelVerdict::Acceleration | AccelVerdict::LosesCounts => {
                            egui::Color32::RED
                        }
                        AccelVerdict::SpeedsTooSimilar
                        | AccelVerdict::PassesDiffer
                        | AccelVerdict::SmallDifference
                        | AccelVerdict::ReportsFull(_) => egui::Color32::YELLOW,
                    };
                    ui.label(egui::RichText::new(status).size(24.0).strong().color(color));
                    ui.add_space(15.0);
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label("Fast / slow counts");
                            ui.label(
                                egui::RichText::new(format!("{:.2}x", result.factor)).size(20.0),
                            );
                        });
                        ui.add_space(40.0);
                        ui.vertical(|ui| {
                            ui.label("Fast / slow speed");
                            ui.label(
                                egui::RichText::new(format!("{:.1}x", result.speed_ratio))
                                    .size(20.0),
                            );
                        });
                        ui.add_space(40.0);
                        ui.vertical(|ui| {
                            ui.label("Passes agree within");
                            ui.label(
                                egui::RichText::new(format!(
                                    "{:.0}%",
                                    within_percent(result.spread_percent)
                                ))
                                .size(20.0),
                            );
                        });
                    });
                    ui.add_space(10.0);
                    ui.label(format!(
                        "Slow passes: {}, typically {:.0} counts in {:.2} s   |   Fast passes: {}, typically {:.0} counts in {:.2} s (medians)",
                        result.slow_count,
                        result.slow_median_counts,
                        result.slow_median_secs,
                        result.fast_count,
                        result.fast_median_counts,
                        result.fast_median_secs
                    ));
                    ui.add_space(10.0);
                    let advice = result.advice(raw);
                    ui.label(if result.verdict == AccelVerdict::NoAcceleration {
                        egui::RichText::new(advice)
                    } else {
                        egui::RichText::new(advice).color(egui::Color32::YELLOW)
                    });
                    if let Some(note) = picked.left_out_note() {
                        ui.label(egui::RichText::new(note).weak());
                    }
                    if result.verdict.is_conclusive() && raw {
                        ui.add_space(5.0);
                        ui.label(
                            egui::RichText::new(
                                "This result does not tell you whether OS pointer acceleration is on: the OS applies it after the raw counts measured here.",
                            )
                            .weak()
                            .size(11.0),
                        );
                    }
                });
        } else if !self.is_running && !self.accel_strokes.is_empty() {
            let mut text = format!(
                "{} pass(es) recorded - not enough for a verdict. Need at least {} slow and {} fast passes of {:.0}+ counts.",
                picked.passes.len(),
                MIN_STROKES_PER_GROUP,
                MIN_STROKES_PER_GROUP,
                MIN_STROKE_COUNTS
            );
            if let Some(note) = picked.left_out_note() {
                text = format!("{text} {note}");
            }
            ui.label(egui::RichText::new(text).color(egui::Color32::YELLOW));
        }

        if self.is_running {
            let (motion, gaps) = self.frame_motion(ctx, raw_events, has_bridge);
            let now = self.secs(Instant::now());
            self.feed_accel_with_gaps(&motion, &gaps, now);
        }
    }

    /// Feed one frame's motion `(t, dx, dy)` and advance time to `now` (s).
    #[cfg(test)]
    fn feed_accel(&mut self, motion: &[(f64, i32, i32)], now: f64) {
        self.feed_accel_with_gaps(motion, &[], now);
    }

    /// [`Self::feed_accel`] with reports lost before `motion[i]` for each
    /// `i` in `gaps`. The pass in progress lost some of its counts (reports
    /// only flow while the mouse moves): neither its part before the gap
    /// nor the rest after it is recorded (as in the CLI test).
    fn feed_accel_with_gaps(&mut self, motion: &[(f64, i32, i32)], gaps: &[usize], now: f64) {
        for (i, &(t, dx, dy)) in motion.iter().enumerate() {
            if gaps.contains(&i) {
                self.accel_input_gap();
            }
            if self.accel_raw {
                self.accel_clip.feed(dx, dy);
            }
            if let Some(stroke) = self.accel_segmenter.feed(t, dx, dy) {
                self.record_accel_stroke(&stroke);
            }
        }
        if gaps.contains(&motion.len()) {
            self.accel_input_gap();
        }
        if let Some(stroke) = self.accel_segmenter.tick(now) {
            self.record_accel_stroke(&stroke);
        }
    }

    fn accel_input_gap(&mut self) {
        self.accel_segmenter.reset();
        self.accel_skip_stroke = true;
    }

    fn record_accel_stroke(&mut self, stroke: &Stroke) {
        if std::mem::take(&mut self.accel_skip_stroke) {
            return;
        }
        if let Some(sample) = stroke_sample(stroke) {
            self.accel_strokes.push(sample);
            self.accel_last_end = Some(stroke.end);
        }
    }

    fn start_accel(&mut self, has_bridge: bool) {
        self.is_running = true;
        self.accel_raw = has_bridge;
        self.pointer_remainder = (0.0, 0.0);
        self.accel_segmenter.reset();
        self.accel_strokes.clear();
        self.accel_last_end = None;
        self.accel_clip = ClipCheck::new();
        self.accel_skip_stroke = false;
        self.accel_stopped_for_input = false;
        self.accel_result = None;
    }

    /// Stop at time `now` (s). Reaching the Stop button moves the measured
    /// mouse, and that trip is no pass: it is the stroke in progress, or one
    /// that ended within [`STOP_TRIP_S`].
    fn stop_accel(&mut self, now: f64, by: StopBy) {
        self.is_running = false;
        self.accel_stopped_for_input = matches!(by, StopBy::InputChanged);
        match by {
            StopBy::Key => {
                if let Some(stroke) = self.accel_segmenter.flush() {
                    self.record_accel_stroke(&stroke);
                }
            }
            StopBy::Button => {
                self.accel_segmenter.reset();
                if self
                    .accel_last_end
                    .is_some_and(|end| now - end < STOP_TRIP_S)
                {
                    self.accel_strokes.pop();
                }
            }
            StopBy::InputChanged => self.accel_segmenter.reset(),
        }
        self.accel_result = analyze_strokes(&self.accel_strokes, self.accel_clip.clipping());
    }

    fn clear_accel(&mut self) {
        self.accel_segmenter.reset();
        self.accel_strokes.clear();
        self.accel_last_end = None;
        self.accel_clip = ClipCheck::new();
        self.accel_skip_stroke = false;
        self.accel_stopped_for_input = false;
        self.accel_result = None;
    }

    // ── Angle snapping ─────────────────────────────────────────────────

    pub fn ui_angle(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        // Raw counts and OS-processed pointer movement cannot be mixed in one
        // run: stop it, keeping the lines measured so far.
        if self.angle_running && has_bridge != self.angle_raw {
            self.stop_angle_for_input();
        }
        ui.heading("Angle Snapping Detection");
        ui.add_space(5.0);
        ui.label(
            "Detects firmware that straightens near-horizontal or near-vertical hand movements.",
        );
        if !has_bridge {
            ui.label(
                egui::RichText::new(
                    "Note: Raw input unavailable — using framework input (reduced accuracy)",
                )
                .color(egui::Color32::YELLOW)
                .size(11.0),
            );
        }
        ui.add_space(15.0);

        if self.angle_stopped_for_input {
            input_changed_notice(ui);
            ui.add_space(8.0);
        }
        ui.horizontal(|ui| {
            if self.angle_running {
                if ui.button("Stop Test").clicked() {
                    self.stop_angle();
                }
            } else if ui.button("Start Test").clicked() {
                self.start_angle(has_bridge);
            }
            if clear_button(ui, "Clear Data") {
                self.clear_angle();
            }
        });

        ui.add_space(15.0);

        if self.angle_running {
            egui::Frame::new()
                .fill(egui::Color32::from_rgb(40, 60, 40))
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("Test in Progress")
                            .strong()
                            .color(egui::Color32::GREEN),
                    );
                    ui.add_space(5.0);
                    ui.label(format!(
                        "Draw freehand lines of 5-10 cm that are ALMOST horizontal or vertical ({TILT_ADVICE}), one at a time."
                    ));
                    ui.label(format!(
                        "Always {SPEED_ADVICE} and {PAUSE_ADVICE}. Do not use a ruler or a pad edge - a natural hand wobble is what the test looks for."
                    ));
                    ui.add_space(10.0);
                    ui.label(self.angle_lines.progress());
                });
        } else {
            egui::Frame::new()
                .fill(ui.visuals().faint_bg_color)
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new("What is Angle Snapping?").strong());
                    ui.add_space(5.0);
                    ui.label("Angle snapping (prediction) forces near-horizontal or near-vertical movements onto a perfectly straight axis line.");
                    ui.label("A hand cannot draw a perfectly straight line, so slightly tilted freehand lines that run exactly along the axis with zero wobble are the signature of snapping.");
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new("During the test:").strong());
                    ui.label(format!(
                        "Draw 5 or more freehand lines of 5-10 cm, {TILT_ADVICE}. Always {SPEED_ADVICE} and {PAUSE_ADVICE}. Then press Stop Test."
                    ));
                    ui.label(format!(
                        "Snapping acts only within a few degrees of an axis: steeper lines cannot show it. At least {MIN_NEAR_AXIS_STROKES} usable lines are needed for a verdict."
                    ));
                });
        }

        ui.add_space(20.0);

        ui.heading("Movement Path Visualization");
        let points: PlotPoints = self.angle_points.iter().map(|(x, y)| [*x, *y]).collect();
        let scatter = Points::new("Movement Path", points)
            .color(egui::Color32::from_rgb(100, 200, 255))
            .radius(2.0);
        Plot::new("angle_snap_plot")
            .height(300.0)
            .data_aspect(1.0)
            .show_axes(true)
            .show_grid(true)
            .allow_drag(false)
            .allow_zoom(false)
            .show(ui, |plot_ui| {
                plot_ui.points(scatter);
            });

        ui.add_space(20.0);

        if let Some(result) = &self.angle_result {
            ui.heading("Detection Result");
            egui::Frame::dark_canvas(ui.style())
                .inner_margin(20.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    let color = match result.verdict {
                        SnapVerdict::Snapping => egui::Color32::RED,
                        SnapVerdict::NoneSeen => egui::Color32::GREEN,
                        SnapVerdict::Unclear
                        | SnapVerdict::NoPauses
                        | SnapVerdict::TooQuick
                        | SnapVerdict::TooTilted
                        | SnapVerdict::TooFewLines => egui::Color32::YELLOW,
                    };
                    ui.label(
                        egui::RichText::new(result.title())
                            .size(24.0)
                            .strong()
                            .color(color),
                    );
                    ui.add_space(15.0);
                    ui.label(result.summary());
                    if !result.dominant_angles.is_empty() {
                        ui.add_space(10.0);
                        ui.label("Snapped axes:");
                        for angle in &result.dominant_angles {
                            let name = if *angle == 0.0 {
                                "horizontal"
                            } else {
                                "vertical"
                            };
                            ui.label(format!("  • {:.0}° ({})", angle, name));
                        }
                    }
                    ui.add_space(10.0);
                    ui.label(if result.verdict == SnapVerdict::NoneSeen {
                        egui::RichText::new(result.advice())
                    } else {
                        egui::RichText::new(result.advice()).color(egui::Color32::YELLOW)
                    });
                });
        }

        if self.angle_running {
            let (motion, gaps) = self.frame_motion(ctx, raw_events, has_bridge);
            for (i, (t, dx, dy)) in motion.into_iter().enumerate() {
                if gaps.contains(&i) {
                    // Dropped reports cut a piece out of the line in
                    // progress: it is not judged (as in the CLI test)
                    self.angle_segmenter.reset();
                }
                self.angle_accumulated_pos.0 += dx as f64;
                // Screen y grows downward; plot y grows upward
                self.angle_accumulated_pos.1 -= dy as f64;
                self.angle_points.push_back(self.angle_accumulated_pos);
                if self.angle_points.len() > MAX_PATH_POINTS {
                    self.angle_points.pop_front();
                }
                if let Some(stroke) = self.angle_segmenter.feed(t, dx, dy) {
                    self.angle_lines.add(&stroke.deltas);
                }
            }
            let now = self.secs(Instant::now());
            if let Some(stroke) = self.angle_segmenter.tick(now) {
                self.angle_lines.add(&stroke.deltas);
            }
        }
    }

    fn start_angle(&mut self, has_bridge: bool) {
        self.angle_running = true;
        self.angle_raw = has_bridge;
        self.pointer_remainder = (0.0, 0.0);
        self.angle_segmenter.reset();
        self.angle_lines.clear();
        self.angle_stopped_for_input = false;
        self.angle_result = None;
        self.angle_points.clear();
        self.angle_accumulated_pos = (0.0, 0.0);
    }

    fn stop_angle(&mut self) {
        self.angle_running = false;
        if let Some(stroke) = self.angle_segmenter.flush() {
            self.angle_lines.add(&stroke.deltas);
        }
        self.angle_result = Some(self.angle_lines.analyze());
    }

    /// The measured input changed: the line being drawn is not judged.
    fn stop_angle_for_input(&mut self) {
        self.angle_segmenter.reset();
        self.stop_angle();
        self.angle_stopped_for_input = true;
    }

    fn clear_angle(&mut self) {
        self.angle_segmenter.reset();
        self.angle_lines.clear();
        self.angle_stopped_for_input = false;
        self.angle_result = None;
        self.angle_points.clear();
        self.angle_accumulated_pos = (0.0, 0.0);
    }

    #[cfg(test)]
    pub(crate) fn start_accel_for_test(&mut self) {
        self.start_accel(true);
    }

    /// Stop as with Enter: the pass in progress counts.
    #[cfg(test)]
    pub(crate) fn stop_accel_for_test(&mut self) {
        self.stop_accel(self.secs(Instant::now()), StopBy::Key);
    }

    #[cfg(test)]
    pub(crate) fn start_angle_for_test(&mut self) {
        self.start_angle(true);
    }

    #[cfg(test)]
    pub(crate) fn stop_angle_for_test(&mut self) {
        self.stop_angle();
    }

    // ── Export ─────────────────────────────────────────────────────────

    pub fn export_accel(&self) -> Option<AccelerationExport> {
        self.accel_result.as_ref().map(|result| AccelerationExport {
            verdict: result.verdict.label().to_string(),
            input: if self.accel_raw {
                "raw sensor counts (sensor/firmware acceleration only)"
            } else {
                "on-screen pointer (includes OS pointer acceleration)"
            }
            .to_string(),
            has_acceleration: result.verdict == AccelVerdict::Acceleration,
            conclusive: result.verdict.is_conclusive(),
            accel_factor: result.factor,
            speed_ratio: result.speed_ratio,
            confidence_percent: result.confidence_percent,
            slow_sample_count: result.slow_count,
            fast_sample_count: result.fast_count,
            passes_differ_percent: result.spread_percent,
            left_out_count: {
                let picked = select_passes(&self.accel_strokes);
                picked.short + picked.turned_back
            },
            clipped_at_counts: self.accel_clip.clipping().map(|c| c.limit),
        })
    }

    pub fn export_angle(&self) -> Option<AngleSnapExport> {
        self.angle_result.as_ref().map(|result| AngleSnapExport {
            has_snapping: result.has_snapping(),
            conclusive: result.is_conclusive(),
            snap_strength_percent: result.snap_strength * 100.0,
            dominant_angles: result.dominant_angles.clone(),
            stroke_count: result.total_strokes,
            near_axis_stroke_count: result.near_axis_strokes,
            snapped_stroke_count: result.snapped_strokes,
            verdict: result.title().to_string(),
            usable_stroke_count: result.usable_strokes,
            flat_stretch_percent: result.flat_share * 100.0,
            too_quick_stroke_count: result.too_quick,
            without_pause_stroke_count: result.without_pause,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed passes of `counts` along X at `per_ms` counts per millisecond,
    /// alternating direction, with a 0.4 s pause after each; returns the time
    /// after the last pause.
    fn passes(p: &mut AccelPanel, mut t: f64, n: usize, counts: i32, per_ms: i32) -> f64 {
        for i in 0..n {
            let dir = if i % 2 == 0 { 1 } else { -1 };
            let motion: Vec<(f64, i32, i32)> = (0..counts / per_ms)
                .map(|k| (t + 0.001 * k as f64, dir * per_ms, 0))
                .collect();
            t += 0.001 * motion.len() as f64;
            p.feed_accel(&motion, t);
            t += 0.4;
            p.feed_accel(&[], t);
        }
        t
    }

    #[test]
    fn the_trip_to_the_stop_button_is_not_a_pass() {
        // A linear mouse: 5 slow and 5 fast passes of 8000 counts, then the
        // pointer moved a short way to Stop Test, slowly, and clicked.
        for pause_before_click in [0.1, 0.4] {
            let mut p = AccelPanel::new();
            p.start_accel(true);
            let t = passes(&mut p, 0.0, 5, 8000, 4);
            let t = passes(&mut p, t, 5, 8000, 40);
            let trip: Vec<(f64, i32, i32)> =
                (0..300).map(|k| (t + 0.002 * k as f64, 2, 1)).collect();
            let end = t + 0.6;
            p.feed_accel(&trip, end);
            p.feed_accel(&[], end + pause_before_click);
            p.stop_accel(end + pause_before_click, StopBy::Button);
            let r = p.accel_result.as_ref().unwrap();
            assert_eq!(r.verdict, AccelVerdict::NoAcceleration, "{}", r.factor);
            assert_eq!(p.accel_strokes.len(), 10);
        }

        // Stopped with Enter, the pass in progress is a pass
        let mut p = AccelPanel::new();
        p.start_accel(true);
        let t = passes(&mut p, 0.0, 5, 8000, 4);
        let t = passes(&mut p, t, 4, 8000, 40);
        let last: Vec<(f64, i32, i32)> = (0..200).map(|k| (t + 0.001 * k as f64, 40, 0)).collect();
        p.feed_accel(&last, t + 0.2);
        p.stop_accel(t + 0.25, StopBy::Key);
        assert_eq!(p.accel_strokes.len(), 10);
    }

    #[test]
    fn a_hand_trembling_between_passes_does_not_join_them() {
        // A count this way or that every 20 ms while the mouse rests on the
        // mark: no pause without reports in the whole run
        let mut p = AccelPanel::new();
        p.start_accel(true);
        let mut t = 0.0;
        for pass in 0..10 {
            t = passes(&mut p, t, 1, 8000, if pass < 5 { 4 } else { 40 }) - 0.4;
            let tremor: Vec<(f64, i32, i32)> = (1..50)
                .map(|k| {
                    (
                        t + 0.02 * k as f64,
                        [1, 0, -1, 0][k % 4],
                        [0, 1, 0, -1][k % 4],
                    )
                })
                .collect();
            t += 1.0;
            p.feed_accel(&tremor, t);
        }
        p.stop_accel(t, StopBy::Key);
        let r = p.accel_result.as_ref().unwrap();
        assert_eq!(r.verdict, AccelVerdict::NoAcceleration);
        assert_eq!((r.slow_count, r.fast_count), (5, 5));
    }

    #[test]
    fn short_reports_are_not_blamed_on_the_sensor() {
        // 125 Hz, at most 127 counts per report: the fast passes come up
        // short of the slow ones' 8000 counts
        let mut p = AccelPanel::new();
        p.start_accel(true);
        let mut t = 0.0;
        for pass in 0..10 {
            let steady = if pass < 5 {
                vec![33; 230]
            } else {
                vec![127; 34]
            };
            let motion: Vec<(f64, i32, i32)> = [30, 70, 110]
                .into_iter()
                .chain(steady)
                .chain([110, 70, 30])
                .enumerate()
                .map(|(k, dx)| (t + 0.008 * k as f64, dx, 0))
                .collect();
            t += 0.008 * motion.len() as f64 + 0.5;
            p.feed_accel(&motion, t);
        }
        p.stop_accel(t, StopBy::Key);
        let r = p.accel_result.as_ref().unwrap();
        assert!(matches!(r.verdict, AccelVerdict::ReportsFull(c) if c.limit == 127));
        let e = p.export_accel().unwrap();
        assert_eq!(e.clipped_at_counts, Some(127));
        assert_eq!((e.verdict.as_str(), e.conclusive), ("inconclusive", false));
    }

    #[test]
    fn a_pass_cut_by_dropped_reports_is_not_recorded() {
        // A fast pass of 8000 counts loses 40 ms of its reports (1600
        // counts) while the reader falls behind. Neither its part before the
        // gap nor the rest after it is a pass.
        for marked in [true, false] {
            let mut p = AccelPanel::new();
            p.start_accel(true);
            let t = passes(&mut p, 0.0, 5, 8000, 4);
            let t = passes(&mut p, t, 5, 8000, 40);
            let motion: Vec<(f64, i32, i32)> = (0..200)
                .filter(|k| !(80..120).contains(k))
                .map(|k| (t + 0.001 * k as f64, 40, 0))
                .collect();
            let gaps: &[usize] = if marked { &[80] } else { &[] };
            p.feed_accel_with_gaps(&motion, gaps, t + 0.2);
            p.feed_accel(&[], t + 0.6);
            p.stop_accel(t + 1.5, StopBy::Key);
            let expected = if marked { 10 } else { 11 };
            assert_eq!(p.accel_strokes.len(), expected, "marked: {}", marked);
        }
    }

    #[test]
    fn a_pass_cut_off_by_an_input_change_is_not_recorded() {
        // Another input is chosen halfway through a fast pass
        let mut p = AccelPanel::new();
        p.start_accel(true);
        let t = passes(&mut p, 0.0, 5, 8000, 4);
        let t = passes(&mut p, t, 4, 8000, 40);
        let half: Vec<(f64, i32, i32)> = (0..100).map(|k| (t + 0.001 * k as f64, 40, 0)).collect();
        p.feed_accel(&half, t + 0.1);
        p.input_changed();
        assert!(!p.is_running());
        assert_eq!(p.accel_strokes.len(), 9);
    }

    #[test]
    fn passes_run_together_are_left_out() {
        let mut p = AccelPanel::new();
        p.start_accel(true);
        let t = passes(&mut p, 0.0, 5, 8000, 4);
        let t = passes(&mut p, t, 4, 8000, 40);
        // Out and back without a pause: one stroke of 16000 counts
        let mut motion: Vec<(f64, i32, i32)> =
            (0..200).map(|k| (t + 0.001 * k as f64, 40, 0)).collect();
        motion.extend((200..400).map(|k| (t + 0.001 * k as f64, -40, 0)));
        p.feed_accel(&motion, t + 1.0);
        p.stop_accel(t + 1.5, StopBy::Key);
        let picked = select_passes(&p.accel_strokes);
        assert_eq!(picked.turned_back, 1);
        assert_eq!(picked.passes.len(), 9);
    }

    #[test]
    fn a_pass_runs_from_rest_on_one_mark_to_rest_on_the_other() {
        // Three slow passes halt halfway, and the fast ones go a fifth too
        // far and are brought back after a moment
        let mut p = AccelPanel::new();
        p.start_accel(true);
        let mut t = 0.0;
        let mut go = |counts: i32, per_ms: i32, rest: f64| {
            let motion: Vec<(f64, i32, i32)> = (0..counts / per_ms.abs())
                .map(|k| (t + 0.001 * k as f64, per_ms, 0))
                .collect();
            t += 0.001 * motion.len() as f64 + rest;
            p.feed_accel(&motion, t);
        };
        for i in 0..10 {
            let dir = if i % 2 == 0 { 1 } else { -1 };
            if i >= 5 {
                go(9600, 40 * dir, 0.35);
                go(1600, -8 * dir, 0.8);
            } else if i >= 2 {
                go(4000, 4 * dir, 0.4);
                go(4000, 4 * dir, 0.8);
            } else {
                go(8000, 4 * dir, 0.8);
            }
        }
        p.stop_accel(t, StopBy::Key);
        let r = p.accel_result.as_ref().unwrap();
        assert_eq!(r.verdict, AccelVerdict::NoAcceleration);
        assert_eq!((r.slow_count, r.fast_count, r.factor), (5, 5, 1.0));
        // They are part of their pass, not left out
        assert_eq!(p.export_accel().unwrap().left_out_count, 0);
    }

    #[test]
    fn lines_that_were_too_quick_are_counted_and_named() {
        let mut p = AccelPanel::new();
        p.start_angle(true);
        for _ in 0..6 {
            p.angle_lines.add(&[(150, 4); 8]);
        }
        p.stop_angle();
        let result = p.angle_result.as_ref().unwrap();
        assert!(result.summary().starts_with("Lines: 6,"));
        assert!(result.advice().contains("about a second for each line"));
        let e = p.export_angle().unwrap();
        assert_eq!(e.verdict, "Inconclusive - your lines were too quick");
        assert!(!e.conclusive);
        assert_eq!((e.stroke_count, e.too_quick_stroke_count), (0, 6));
        // Nothing is carried into the next run
        p.start_angle(true);
        assert_eq!(p.angle_lines.count(), 0);
    }

    #[test]
    fn verdict_and_export_follow_the_input_the_run_used() {
        let ctx = egui::Context::default();
        // Fast passes lose a quarter of their counts on raw input
        let mut p = AccelPanel::new();
        p.start_accel(true);
        let t = passes(&mut p, 0.0, 5, 8000, 4);
        passes(&mut p, t, 5, 6000, 40);
        p.stop_accel(100.0, StopBy::Key);
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            // The mouse is released afterwards: the result stays a raw one
            p.ui_accel(ui, &ctx, &[], false);
        });
        let e = p.export_accel().unwrap();
        assert_eq!(e.verdict, "fast passes lose counts");
        assert!(!e.has_acceleration);
        assert!(e.input.starts_with("raw sensor counts"), "{}", e.input);

        // A run that loses raw input part way is stopped, not mixed with
        // OS-accelerated pointer movement
        let mut p = AccelPanel::new();
        p.start_accel(true);
        passes(&mut p, 0.0, 3, 8000, 4);
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            p.ui_accel(ui, &ctx, &[], false);
        });
        assert!(!p.is_running);
        assert!(p.accel_raw);
    }

    #[test]
    fn fallback_pointer_movement_is_not_lost_to_rounding() {
        // A slow pass on a 240 Hz display: 1.3 points per frame
        let mut remainder = (0.0, 0.0);
        let (mut x, mut y) = (0, 0);
        for _ in 0..100 {
            let (dx, dy) = take_whole_points(&mut remainder, egui::vec2(1.3, -0.4));
            x += dx;
            y += dy;
        }
        // (rounding every frame on its own would give 100 and 0)
        assert_eq!((x, y), (130, -40));
    }
}
