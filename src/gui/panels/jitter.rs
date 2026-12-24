//! Jitter test panel
//!
//! Records motion while the mouse lies untouched. The mouse under test is
//! also the one that clicks "Take Sample", so recording starts only after a
//! settle period: the click and the hand leaving the mouse are not sensor
//! noise. Samples are judged by `analysis::rest`, as in the rest step of Auto
//! Diagnostics and the CLI Jitter test: one that shows a bump or the hand
//! instead of the sensor is set aside with the reason.

use eframe::egui;
use egui_plot::{Plot, PlotPoints, Points};
use std::time::{Duration, Instant};

use mouse_testkit::analysis::diagnostics::Config;
use mouse_testkit::analysis::rest::{self, RestJudgement, RestRecording, Scale};

use super::auto_test::to_lib_event;
use super::dpi_setting::DpiSetting;
use crate::export::{JitterExport, JitterSampleExport};
use crate::input_bridge::{RawInputEvent, RawInputKind};

/// Seconds between clicking "Take Sample" and the start of recording: time to
/// release the button and take the hand off the mouse.
const SETTLE_SECS: u64 = 2;
/// Recording length in seconds.
const SAMPLE_SECS: u64 = 5;

/// Shown instead of a rating when only window-system pointer data exists.
const NOT_RATED: &str = "Not rated (no raw input)";

pub struct JitterPanel {
    is_sampling: bool,
    samples: Vec<JitterSample>,
    /// Movement of the current sample, for its totals.
    current_deltas: Vec<(f64, f64)>,
    /// The same input with its times, for the judge.
    recording: RestRecording,
    /// Accumulated positions for visualization
    current_positions: Vec<(f64, f64)>,
    /// When "Take Sample" was clicked; recording starts SETTLE_SECS later.
    sample_start: Option<Instant>,
    /// Accumulated position for visualization (sum of deltas)
    accumulated_pos: (f64, f64),
    /// Why the last sample is not among `samples`.
    set_aside: Option<String>,
    /// Samples set aside for the hand or a bump, in all...
    set_aside_total: usize,
    /// ... and since the last one that could be rated.
    set_aside_in_a_row: usize,
    /// The system dropped some of the sample's reports (see
    /// `RawInputEvent::lost_before`): movement is missing, so a quiet
    /// sample could be a noisy sensor.
    lost_reports: bool,
    /// Whether the current sample reads raw counts (false: pointer points).
    current_raw: bool,
    dpi: DpiSetting,
}

struct JitterSample {
    events: usize,
    total_distance: f64,
    max_single: f64,
    /// Raw counts (true) or window-system pointer points (false).
    raw: bool,
    judged: RestJudgement,
}

impl JitterSample {
    fn rating(&self) -> &'static str {
        if self.raw {
            self.judged.kind.rating()
        } else {
            NOT_RATED
        }
    }
}

const INPUT_CHANGED: &str = "raw input from the mouse stopped or started while it was taken (unplugged, its link dropped out, or another input was chosen), so it was not measured throughout";

impl JitterPanel {
    pub fn new() -> Self {
        Self {
            is_sampling: false,
            samples: Vec::new(),
            current_deltas: Vec::new(),
            recording: RestRecording::default(),
            current_positions: Vec::new(),
            sample_start: None,
            accumulated_pos: (0.0, 0.0),
            set_aside: None,
            set_aside_total: 0,
            set_aside_in_a_row: 0,
            lost_reports: false,
            current_raw: true,
            dpi: DpiSetting::default(),
        }
    }

    /// DPI for judging the samples taken from now on.
    pub fn set_dpi(&mut self, dpi: DpiSetting) {
        self.dpi = dpi;
    }

    /// The same, as edited on this page.
    pub fn dpi(&self) -> DpiSetting {
        self.dpi
    }

    /// Furthest the cursor got from its start in any sample, and in mm when
    /// the DPI was known for all of them.
    fn max_reach(&self) -> (f64, Option<f64>) {
        let reach = |s: &JitterSample| s.judged.reach;
        let mm = |s: &JitterSample| match s.judged.scale {
            Scale::Dpi(_) => s.judged.scale.mm(s.judged.reach),
            _ => None,
        };
        let all_mm: Option<Vec<f64>> = self.samples.iter().map(mm).collect();
        (
            self.samples.iter().map(reach).fold(0.0, f64::max),
            all_mm.map(|mm| mm.into_iter().fold(0.0, f64::max)),
        )
    }

    /// The sample the rating is taken from.
    fn overall(&self) -> Option<RestJudgement> {
        let judged: Vec<RestJudgement> = self.samples.iter().map(|s| s.judged.clone()).collect();
        rest::overall(&judged)
    }

    pub fn is_running(&self) -> bool {
        self.is_sampling
    }

    /// The measured input changed: a sample in progress was not taken on
    /// one input throughout and is set aside.
    pub fn input_changed(&mut self) {
        if self.is_sampling {
            self.is_sampling = false;
            self.sample_start = None;
            self.set_aside = Some(INPUT_CHANGED.to_string());
        }
    }

    /// Draw the page. Input is recorded by [`Self::process_input`].
    pub fn ui(&mut self, ui: &mut egui::Ui, has_bridge: bool) {
        ui.heading("Jitter Test");
        ui.add_space(5.0);
        ui.label("Measures sensor noise when the mouse is stationary.");
        if !has_bridge {
            ui.add_space(5.0);
            egui::Frame::new()
                .fill(egui::Color32::from_rgb(70, 50, 20))
                .inner_margin(12.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("Raw input unavailable - jitter cannot be measured")
                            .strong()
                            .color(egui::Color32::YELLOW),
                    );
                    ui.label("Without raw input only the window-system pointer is visible: movement in screen points after OS acceleration, and only while the pointer is over this window. Sensor noise below one point is invisible, so no rating is given. Any movement shown still means the pointer moved while nobody touched the mouse.");
                });
        }
        ui.add_space(15.0);
        if has_bridge && !self.is_sampling {
            self.dpi.ui(ui);
            ui.add_space(8.0);
        }

        // Controls
        ui.horizontal(|ui| {
            if self.is_sampling {
                ui.label(self.progress_text(Instant::now()));
            } else if ui
                .button(format!("Take Sample ({}s)", SAMPLE_SECS))
                .clicked()
            {
                self.start_sample(has_bridge);
            }

            if ui.button("Clear All").clicked() {
                self.samples.clear();
                self.current_deltas.clear();
                self.current_positions.clear();
                self.set_aside = None;
                self.set_aside_total = 0;
                self.set_aside_in_a_row = 0;
            }
        });

        ui.add_space(10.0);
        ui.label(
            egui::RichText::new(format!(
                "After clicking, let go of the mouse: recording starts {} s later. DO NOT touch the mouse while recording!",
                SETTLE_SECS
            ))
            .color(egui::Color32::YELLOW),
        );
        if let Some(text) = self.set_aside_text() {
            ui.label(egui::RichText::new(text).color(egui::Color32::LIGHT_RED));
        }
        ui.add_space(20.0);

        // Jitter visualization
        ui.heading("Jitter Visualization");

        let points: PlotPoints = self
            .current_positions
            .iter()
            .map(|(x, y)| [*x, *y])
            .collect();

        let scatter = Points::new("Jitter Events", points)
            .color(egui::Color32::from_rgb(255, 100, 100))
            .radius(3.0);

        Plot::new("jitter_plot")
            .height(250.0)
            .data_aspect(1.0)
            .show_axes(true)
            .show_grid(true)
            .allow_drag(false)
            .allow_zoom(false)
            .show(ui, |plot_ui| {
                plot_ui.points(scatter);
            });

        ui.add_space(20.0);

        // Results
        if !self.samples.is_empty() {
            ui.heading("Sample Results");

            let raw = self.samples.iter().all(|s| s.raw);
            let unit = if raw { "counts" } else { "points" };
            egui::Frame::dark_canvas(ui.style())
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    let avg_events: f64 = self.samples.iter().map(|s| s.events as f64).sum::<f64>()
                        / self.samples.len() as f64;
                    let avg_distance: f64 =
                        self.samples.iter().map(|s| s.total_distance).sum::<f64>()
                            / self.samples.len() as f64;
                    let max_jitter: f64 = self
                        .samples
                        .iter()
                        .map(|s| s.max_single)
                        .fold(0.0, f64::max);

                    let (max_reach, max_reach_mm) = self.max_reach();
                    let overall = self.overall();
                    let scale = overall.as_ref().map(|o| o.scale);

                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label("Samples");
                            ui.label(
                                egui::RichText::new(format!("{}", self.samples.len()))
                                    .size(20.0)
                                    .strong(),
                            );
                        });
                        ui.add_space(30.0);
                        ui.vertical(|ui| {
                            ui.label("Avg Events");
                            ui.label(egui::RichText::new(format!("{:.1}", avg_events)).size(20.0));
                        });
                        ui.add_space(30.0);
                        ui.vertical(|ui| {
                            ui.label("Furthest From Start");
                            ui.label(
                                egui::RichText::new(match max_reach_mm {
                                    Some(mm) => format!(
                                        "{:.1} {} ({} mm)",
                                        max_reach,
                                        unit,
                                        rest::mm_text(mm)
                                    ),
                                    None => format!("{:.1} {}", max_reach, unit),
                                })
                                .size(20.0),
                            );
                        });
                        ui.add_space(30.0);
                        ui.vertical(|ui| {
                            ui.label("Avg Path Length");
                            ui.label(
                                egui::RichText::new(format!("{:.1} {}", avg_distance, unit))
                                    .size(20.0),
                            );
                        });
                        ui.add_space(30.0);
                        ui.vertical(|ui| {
                            ui.label("Largest Report");
                            ui.label(
                                egui::RichText::new(format!("{:.1} {}", max_jitter, unit))
                                    .size(20.0),
                            );
                        });
                        ui.add_space(30.0);
                        ui.vertical(|ui| {
                            ui.label("Rating");
                            match &overall {
                                Some(overall) if raw => {
                                    let color = match overall.kind.rank() {
                                        0 => egui::Color32::GREEN,
                                        1 | 2 => egui::Color32::YELLOW,
                                        _ => egui::Color32::RED,
                                    };
                                    ui.label(
                                        egui::RichText::new(overall.kind.rating())
                                            .size(20.0)
                                            .color(color),
                                    );
                                }
                                _ => {
                                    ui.label(
                                        egui::RichText::new(NOT_RATED)
                                            .size(14.0)
                                            .color(egui::Color32::GRAY),
                                    );
                                }
                            }
                        });
                    });
                    if let Some(overall) = overall.filter(|_| raw) {
                        ui.add_space(8.0);
                        ui.label(overall.movement_text(false));
                    }
                    if self.samples.len() > 1 {
                        ui.add_space(8.0);
                        for (i, s) in self.samples.iter().enumerate() {
                            ui.label(format!(
                                "Sample {}: {} - {} report(s), up to {:.1} {} from the start",
                                i + 1,
                                s.rating(),
                                s.events,
                                s.judged.reach,
                                unit
                            ));
                        }
                    }
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(match scale {
                            _ if !raw => "Screen points after OS acceleration; not comparable to sensor counts.".to_string(),
                            Some(Scale::Dpi(dpi)) => format!(
                                "Per 5 s sample, at {:.0} DPI. A healthy sensor that nobody touches reports little or nothing.",
                                dpi
                            ),
                            _ => "Per 5 s sample. The DPI was not given, so 800 was assumed. A healthy sensor that nobody touches reports little or nothing.".to_string(),
                        })
                        .weak()
                        .size(11.0),
                    );
                });
        }
    }

    /// What became of the last sample when it was set aside.
    fn set_aside_text(&self) -> Option<String> {
        let reason = self.set_aside.as_ref()?;
        let next = if self.set_aside_in_a_row >= rest::MAX_SET_ASIDE {
            rest::set_aside_statement(self.set_aside_in_a_row)
        } else {
            "Take another one without touching the mouse or the desk.".to_string()
        };
        Some(format!("Last sample set aside: {}. {}", reason, next))
    }

    /// Record this frame's input for a sample in progress. The app calls
    /// this every frame, whichever page is shown: input drained while
    /// another page was displayed would otherwise never be seen, and a
    /// sample finished on return would claim an untouched mouse.
    pub fn process_input(
        &mut self,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        self.process_frame(ctx, raw_events, has_bridge, Instant::now());
    }

    fn process_frame(
        &mut self,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
        now: Instant,
    ) {
        if !self.is_sampling {
            return;
        }
        // Raw counts and pointer points cannot be mixed in one sample, and a
        // mouse that stopped delivering raw input was not watched: a quiet
        // sample would read as a still sensor.
        if has_bridge != self.current_raw {
            self.input_changed();
            return;
        }
        if has_bridge {
            self.record_raw(raw_events);
        } else if let Some((from, _)) = self
            .recording_window()
            .filter(|&(from, until)| now >= from && now < until)
        {
            // Fallback: window-system pointer delta (points, OS-accelerated)
            let t = (now - from).as_secs_f64();
            let (delta, clicked) = ctx.input(|i| {
                (
                    i.pointer.delta(),
                    i.pointer.any_pressed() || i.pointer.any_released(),
                )
            });
            if clicked {
                self.recording.release();
            }
            if delta.x != 0.0 || delta.y != 0.0 {
                self.record_delta(t, delta.x as f64, delta.y as f64);
            }
        }
        self.tick(now);
    }

    /// (start, end) of the recording window of the current sample.
    fn recording_window(&self) -> Option<(Instant, Instant)> {
        self.sample_start.map(|start| {
            let from = start + Duration::from_secs(SETTLE_SECS);
            (from, from + Duration::from_secs(SAMPLE_SECS))
        })
    }

    fn progress_text(&self, now: Instant) -> String {
        match self.recording_window() {
            Some((from, _)) if now < from => format!(
                "Let go of the mouse... recording starts in {:.0} s",
                (from - now).as_secs_f64().ceil()
            ),
            Some((_, until)) => format!(
                "Recording... {:.0} s left - do not touch",
                until.saturating_duration_since(now).as_secs_f64().ceil()
            ),
            None => String::new(),
        }
    }

    /// Record raw events whose timestamps fall inside the recording window.
    fn record_raw(&mut self, raw_events: &[RawInputEvent]) {
        let Some((from, until)) = self.recording_window() else {
            return;
        };
        for event in raw_events {
            if event.timestamp < from || event.timestamp >= until {
                continue;
            }
            self.lost_reports |= event.lost_before;
            let t = (event.timestamp - from).as_secs_f64();
            match event.kind {
                RawInputKind::Move { dx, dy } if dx != 0 || dy != 0 => {
                    self.record_delta(t, dx as f64, dy as f64);
                }
                ref kind => self.recording.event(t, &to_lib_event(kind)),
            }
        }
    }

    /// `t`: seconds since recording began.
    fn record_delta(&mut self, t: f64, dx: f64, dy: f64) {
        self.recording.movement(t, dx, dy);
        self.current_deltas.push((dx, dy));
        // Negate Y because raw counts and screen coordinates have Y
        // increasing downward, but plot coordinates have Y increasing upward
        self.accumulated_pos.0 += dx;
        self.accumulated_pos.1 -= dy;
        self.current_positions
            .push((self.accumulated_pos.0, self.accumulated_pos.1));
    }

    /// Finish the sample once its recording window has passed.
    fn tick(&mut self, now: Instant) {
        if self
            .recording_window()
            .is_some_and(|(_, until)| now >= until)
        {
            self.finish_sample();
        }
    }

    fn start_sample(&mut self, raw: bool) {
        self.start_sample_at(Instant::now(), raw);
    }

    fn start_sample_at(&mut self, at: Instant, raw: bool) {
        self.is_sampling = true;
        self.sample_start = Some(at);
        self.current_deltas.clear();
        self.current_positions.clear();
        self.accumulated_pos = (0.0, 0.0);
        self.recording = RestRecording::default();
        self.set_aside = None;
        self.lost_reports = false;
        self.current_raw = raw;
    }

    fn finish_sample(&mut self) {
        self.is_sampling = false;
        self.sample_start = None;
        if self.lost_reports {
            self.set_aside = Some("some of its movement was lost (the computer did not read the mouse in time and the system dropped reports)".to_string());
            return;
        }
        let judged = rest::judge(
            &self.recording,
            SAMPLE_SECS as usize,
            Config::default().rest_spread_windows,
            Scale::new(self.current_raw, self.dpi.known()),
        );
        if let Some(reason) = judged.set_aside() {
            self.set_aside = Some(reason);
            self.set_aside_total += 1;
            self.set_aside_in_a_row += 1;
            return;
        }
        self.set_aside_in_a_row = 0;

        // Calculate jitter metrics from raw deltas
        let total_distance: f64 = self
            .current_deltas
            .iter()
            .map(|(dx, dy)| (dx * dx + dy * dy).sqrt())
            .sum();

        let max_single = self
            .current_deltas
            .iter()
            .map(|(dx, dy)| (dx * dx + dy * dy).sqrt())
            .fold(0.0, f64::max);

        self.samples.push(JitterSample {
            events: self.current_deltas.len(),
            total_distance,
            max_single,
            raw: self.current_raw,
            judged,
        });
    }

    pub fn export(&self) -> Option<JitterExport> {
        if self.samples.is_empty() {
            return None;
        }
        let avg_events =
            self.samples.iter().map(|s| s.events as f64).sum::<f64>() / self.samples.len() as f64;
        let avg_distance =
            self.samples.iter().map(|s| s.total_distance).sum::<f64>() / self.samples.len() as f64;
        let max_jitter = self
            .samples
            .iter()
            .map(|s| s.max_single)
            .fold(0.0, f64::max);

        let raw = self.samples.iter().all(|s| s.raw);
        let (max_reach, max_reach_mm) = self.max_reach();
        let overall = self.overall()?;
        let dpi = match overall.scale {
            Scale::Dpi(dpi) => Some(dpi),
            _ => None,
        };
        let rating = if raw {
            overall.kind.rating()
        } else {
            NOT_RATED
        };

        Some(JitterExport {
            sample_count: self.samples.len(),
            avg_events,
            distance_unit: if raw { "counts" } else { "points" }.to_string(),
            avg_distance_px: avg_distance,
            max_jitter_px: max_jitter,
            max_reach,
            max_reach_mm,
            dpi,
            rating: rating.to_string(),
            samples_set_aside: self.set_aside_total,
            samples: self
                .samples
                .iter()
                .map(|s| JitterSampleExport {
                    events: s.events,
                    total_distance: s.total_distance,
                    max_single: s.max_single,
                    reach: s.judged.reach,
                    drift_per_minute: s.judged.drift_per_minute(),
                    rating: s.rating().to_string(),
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_bridge::RawButton;

    fn at(start: Instant, ms: u64, kind: RawInputKind) -> RawInputEvent {
        RawInputEvent {
            kind,
            timestamp: start + Duration::from_millis(ms),
            lost_before: false,
        }
    }

    fn mv(dx: i32, dy: i32) -> RawInputKind {
        RawInputKind::Move { dx, dy }
    }

    /// The click on "Take Sample" and the hand leaving a 1600 DPI mouse.
    fn click_and_let_go(start: Instant) -> Vec<RawInputEvent> {
        let mut ev = vec![at(start, 0, RawInputKind::ButtonRelease(RawButton::Left))];
        for (i, (dx, dy)) in [(3, -2), (5, -1), (4, 0), (2, 1), (1, 0), (1, 1)]
            .into_iter()
            .enumerate()
        {
            ev.push(at(start, 150 + 40 * i as u64, mv(dx, dy)));
        }
        ev
    }

    fn known(value: u32) -> DpiSetting {
        DpiSetting::given(value)
    }

    fn run_sample(p: &mut JitterPanel, events: &[RawInputEvent], start: Instant) {
        p.start_sample_at(start, true);
        p.record_raw(events);
        p.tick(start + Duration::from_secs(SETTLE_SECS + SAMPLE_SECS));
    }

    #[test]
    fn click_and_hand_release_are_not_jitter() {
        let mut p = JitterPanel::new();
        let start = Instant::now();
        run_sample(&mut p, &click_and_let_go(start), start);
        let e = p.export().unwrap();
        assert_eq!(e.avg_events, 0.0);
        assert_eq!(e.rating, "Excellent");
        assert_eq!(e.distance_unit, "counts");
        assert!(!p.is_running());
    }

    #[test]
    fn phantom_motion_while_untouched_is_detected() {
        // A count or two every few hundred ms, ~24 counts in all, of which
        // ten lead one way
        let mut p = JitterPanel::new();
        p.set_dpi(known(800));
        let start = Instant::now();
        let mut events = click_and_let_go(start);
        for i in 0..20u64 {
            let (dx, dy) = if i % 2 == 0 { (1, 1) } else { (-1, 0) };
            events.push(at(start, 2_100 + 240 * i, mv(dx, dy)));
        }
        run_sample(&mut p, &events, start);
        let e = p.export().unwrap();
        assert_eq!(e.avg_events, 20.0);
        assert!((e.avg_distance_px - 24.14).abs() < 0.01);
        assert_eq!(e.max_reach, 10.0_f64.hypot(1.0));
        assert_eq!(e.rating, "Slow drift");
    }

    #[test]
    fn a_sample_that_lost_reports_is_set_aside() {
        // Some of the recording's reports were dropped by the system: a
        // quiet result could be a noisy sensor
        let mut p = JitterPanel::new();
        let start = Instant::now();
        let mut events = click_and_let_go(start);
        let mut after_gap = at(start, 3_000, mv(1, 0));
        after_gap.lost_before = true;
        events.push(after_gap);
        run_sample(&mut p, &events, start);
        assert!(p.export().is_none());
        assert!(p.set_aside_text().unwrap().contains("movement was lost"));
        // Not the hand: it does not count towards the closing statement
        assert_eq!(p.set_aside_in_a_row, 0);
    }

    #[test]
    fn touching_the_mouse_while_recording_discards_the_sample() {
        let mut p = JitterPanel::new();
        let start = Instant::now();
        let mut events = click_and_let_go(start);
        events.push(at(
            start,
            4_000,
            RawInputKind::ButtonPress(RawButton::Right),
        ));
        events.push(at(start, 4_010, mv(12, 3)));
        run_sample(&mut p, &events, start);
        assert!(p.export().is_none());
        assert!(p.set_aside_text().unwrap().contains("right button"));
    }

    #[test]
    fn a_bumped_sample_is_set_aside_but_not_for_ever() {
        // The hand is still leaving when the recording starts
        let start = Instant::now();
        let late: Vec<_> = (0..30u64)
            .map(|i| at(start, 2_050 + 20 * i, mv(4, -2)))
            .collect();
        let mut p = JitterPanel::new();
        for taken in 1..=3 {
            run_sample(&mut p, &late, start);
            assert!(p.export().is_none());
            let text = p.set_aside_text().unwrap();
            assert!(text.contains("short bursts"), "{}", text);
            // The third time it says what that means instead of asking again
            assert_eq!(text.contains("Take another one"), taken < 3, "{}", text);
            assert_eq!(text.contains("3 samples in a row"), taken == 3, "{}", text);
        }
        run_sample(&mut p, &[], start);
        assert_eq!(p.set_aside_text(), None);
        let e = p.export().unwrap();
        assert_eq!((e.sample_count, e.samples_set_aside), (1, 3));
        assert_eq!(e.rating, "Excellent");
    }

    #[test]
    fn ratings_follow_the_dpi_and_name_drift() {
        let start = Instant::now();
        let rated = |dpi: Option<u32>, moves: &[(i32, i32)]| {
            let mut p = JitterPanel::new();
            p.set_dpi(dpi.map_or(DpiSetting::default(), known));
            let events: Vec<_> = moves
                .iter()
                .enumerate()
                .map(|(i, &(dx, dy))| at(start, 2_050 + 120 * i as u64, mv(dx, dy)))
                .collect();
            run_sample(&mut p, &events, start);
            p.export().unwrap()
        };
        // Out and back between places 8 counts apart
        let trembling: Vec<(i32, i32)> = (0..40)
            .map(|i| [(8, 0), (-16, 0), (8, 0), (0, 8), (0, -8)][i % 5])
            .collect();
        let e = rated(Some(800), &trembling);
        assert_eq!(e.rating, "Moderate");
        assert_eq!((e.max_reach, e.dpi), (8.0, Some(800.0)));
        assert!((e.max_reach_mm.unwrap() - 0.254).abs() < 0.001);
        assert_eq!(rated(Some(12_000), &trembling).rating, "Good");
        let e = rated(None, &trembling);
        assert_eq!(e.rating, "Possible jitter - DPI not set");
        assert_eq!((e.dpi, e.max_reach_mm), (None, None));
        // A steady creep is drift, whatever its path
        let e = rated(Some(800), &[(0, 1); 40]);
        assert_eq!(e.rating, "Drift");
        assert_eq!(e.samples[0].drift_per_minute, Some(480.0));
    }

    #[test]
    fn a_cursor_that_jumps_by_itself_is_not_rated_good() {
        // 5 mm in 10 ms at 1600 DPI, and still again before the sample ends
        let start = Instant::now();
        let throws = |at_ms: &[u64]| -> Vec<RawInputEvent> {
            let one = |&t: &u64| (0..10).map(move |i| at(start, t + i, mv(30, 9)));
            at_ms.iter().flat_map(one).collect()
        };
        let mut p = JitterPanel::new();
        p.set_dpi(known(1600));
        run_sample(&mut p, &throws(&[2_500, 3_500, 4_500]), start);
        assert_eq!(p.set_aside_text(), None);
        let e = p.export().unwrap();
        assert_eq!((e.rating.as_str(), e.sample_count), ("Cursor jumps", 1));

        // One in a sample stays open; the next sample with one settles it
        let mut p = JitterPanel::new();
        p.set_dpi(known(1600));
        run_sample(&mut p, &throws(&[4_200]), start);
        assert_eq!(p.export().unwrap().rating, "Possible jumps");
        run_sample(&mut p, &[], start);
        run_sample(&mut p, &throws(&[5_100]), start);
        assert_eq!(p.export().unwrap().rating, "Cursor jumps");

        // A 125 Hz mouse shows them in a report or two, never clearly: still
        // no good rating when more than one sample has them
        let slow = |at_ms: u64| {
            [
                at(start, at_ms, mv(150, 45)),
                at(start, at_ms + 8, mv(150, 45)),
            ]
        };
        let mut p = JitterPanel::new();
        p.set_dpi(known(1600));
        for thrown in [Some(3_000), None, None, None, Some(5_000)] {
            let events: Vec<_> = thrown.into_iter().flat_map(slow).collect();
            run_sample(&mut p, &events, start);
        }
        let e = p.export().unwrap();
        assert_eq!((e.rating.as_str(), e.sample_count), ("Possible jumps", 5));
        let text = p.overall().unwrap().movement_text(false);
        assert!(text.starts_with("The cursor jumped 2 times"), "{}", text);
        assert!(text.contains("Run again without touching"), "{}", text);
    }

    #[test]
    fn input_while_another_page_is_shown_still_counts() {
        // Take Sample, then the user opens another page during the settle
        // time and comes back 20 s later: the panel's ui() never ran, but
        // the app fed every frame. The mouse moved and clicked meanwhile.
        let ctx = egui::Context::default();
        let mut p = JitterPanel::new();
        let start = Instant::now();
        p.start_sample_at(start, true);
        let away = [
            at(start, 3_000, mv(40, 12)),
            at(start, 3_500, RawInputKind::ButtonPress(RawButton::Left)),
            at(start, 3_600, RawInputKind::ButtonRelease(RawButton::Left)),
        ];
        p.process_frame(&ctx, &away, true, start + Duration::from_millis(3_700));
        p.process_frame(&ctx, &[], true, start + Duration::from_secs(20));
        assert!(!p.is_running());
        assert!(p.export().is_none(), "touched sample was kept");
        assert!(p.set_aside_text().is_some());

        // Untouched but moving on its own while away: recorded, not Excellent
        p.start_sample_at(start, true);
        let drift: Vec<_> = (0..20u64)
            .map(|i| at(start, 2_100 + 240 * i, mv(1, 1)))
            .collect();
        p.process_frame(&ctx, &drift, true, start + Duration::from_millis(7_000));
        p.process_frame(&ctx, &[], true, start + Duration::from_secs(20));
        assert_ne!(p.export().unwrap().rating, "Excellent");
    }

    #[test]
    fn a_sample_whose_input_changes_is_discarded() {
        // The mouse is unplugged during a raw sample: the frames after it
        // saw nothing and must not make an Excellent sample
        let ctx = egui::Context::default();
        let mut p = JitterPanel::new();
        let start = Instant::now();
        p.start_sample_at(start, true);
        p.process_frame(&ctx, &[], true, start + Duration::from_millis(2_500));
        p.process_frame(&ctx, &[], false, start + Duration::from_millis(3_000));
        p.process_frame(&ctx, &[], false, start + Duration::from_secs(20));
        assert!(!p.is_running());
        assert!(p.export().is_none());
        assert!(p.set_aside_text().unwrap().contains("raw input"));

        // A device claimed during a pointer sample: its counts are no points
        p.start_sample_at(start, false);
        assert_eq!(p.set_aside_text(), None);
        let drift = [at(start, 2_500, mv(3, 2))];
        p.process_frame(&ctx, &drift, true, start + Duration::from_millis(2_600));
        p.process_frame(&ctx, &[], true, start + Duration::from_secs(20));
        assert!(p.export().is_none());
    }

    #[test]
    fn events_after_the_window_are_ignored() {
        let mut p = JitterPanel::new();
        let start = Instant::now();
        let end_ms = (SETTLE_SECS + SAMPLE_SECS) * 1000;
        let events = vec![at(start, end_ms + 5, mv(9, 9))];
        run_sample(&mut p, &events, start);
        assert_eq!(p.export().unwrap().avg_distance_px, 0.0);
    }

    #[test]
    fn without_raw_input_nothing_is_rated() {
        let mut p = JitterPanel::new();
        let start = Instant::now();
        p.start_sample_at(start, false);
        p.record_delta(0.1, 0.5, 0.0);
        p.tick(start + Duration::from_secs(SETTLE_SECS + SAMPLE_SECS));
        let e = p.export().unwrap();
        assert_eq!(e.rating, NOT_RATED);
        assert_eq!(e.distance_unit, "points");
    }
}
