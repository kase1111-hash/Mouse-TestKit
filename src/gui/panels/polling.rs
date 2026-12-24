//! Polling rate monitoring panel
//!
//! Measures and displays the mouse's polling rate in real-time.
//! Shows current, min, max, and average Hz with a live graph.
//!
//! Needs raw input from the InputBridge. The window-system pointer (the
//! fallback when raw input is unavailable) is delivered once per display
//! frame, so it measures the screen refresh rate, not the mouse; the panel
//! says so instead of showing a number.

use eframe::egui;
use egui_plot::{Line, Plot, PlotPoints};
use std::collections::VecDeque;
use std::time::Instant;

use super::clear_button;
use crate::export::PollingRateExport;
use crate::input_bridge::{RawInputEvent, RawInputKind};
use mouse_testkit::analysis::diagnostics::raw_input_advice;
use mouse_testkit::analysis::polling::{
    rate_notes, usb_nominal_rate, window_reading, Batching, DeliveredStats, RateWatch, Shortfall,
};

/// Tell the user plainly that a measurement needs raw input.
///
/// Without raw input the panels only see the window system's pointer: one
/// update per display frame, already scaled by OS pointer acceleration, and
/// only while the pointer is over this window.
pub(super) fn raw_input_required_notice(ui: &mut egui::Ui, what: &str) {
    egui::Frame::new()
        .fill(egui::Color32::from_rgb(70, 50, 20))
        .inner_margin(12.0)
        .corner_radius(8.0)
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new("Raw input unavailable - not measurable here")
                    .strong()
                    .color(egui::Color32::YELLOW),
            );
            ui.label(format!(
                "Without raw input the app only sees the window system's pointer: one update per display frame (e.g. 60-240 Hz), already scaled by OS pointer acceleration. {} cannot be measured from that, so no reading is shown.",
                what
            ));
            ui.label(
                egui::RichText::new(match std::env::consts::OS {
                    // (the app's line above every test page)
                    "linux" | "windows" => "The top of this page says why; the Dashboard has the details.",
                    other => raw_input_advice(other),
                })
                .weak()
                .size(11.0),
            );
        });
}

/// Tell the user that a run ended because the raw input it measured
/// stopped: the mouse was unplugged, its link dropped out, or another input
/// was chosen. The run is not continued on whatever input comes next, which
/// may be another device or the window-system pointer: its readings would
/// be mixed with the measured mouse's.
pub(super) fn input_lost_notice(ui: &mut egui::Ui) {
    ui.label(
        egui::RichText::new(
            "The run stopped: raw input from the mouse stopped (it was unplugged, its receiver or link dropped out, or another input was chosen). The results shown are from before that. Press Start to measure again.",
        )
        .color(egui::Color32::LIGHT_RED),
    );
}

/// Panel for measuring mouse polling rate.
///
/// Calculates the polling rate from the median interval between consecutive
/// reports in the last second, using only intervals where the mouse was
/// moving fast enough to report at every poll (see
/// `analysis::polling::window_reading`). Slow movement and reversals
/// legitimately skip polls; windows without enough fast movement publish
/// nothing, so they cannot drag Min/Avg/Nominal down. Reports delivered in
/// batches (a Bluetooth mouse, see `analysis::polling::batched_delivery`)
/// are measured per delivery. Displays real-time statistics and a scrolling
/// graph of polling rate history. A run ends if raw input stops.
pub struct PollingPanel {
    is_running: bool,
    current_hz: u32,
    /// Whether the most recent window had enough fast movement to measure.
    live: bool,
    min_hz: u32,
    max_hz: u32,
    avg_hz: f64,
    samples: u32,
    history: VecDeque<f64>,
    /// Recent motion reports (time, dx, dy) for calculating Hz
    reports: VecDeque<(Instant, i32, i32)>,
    /// Last time we calculated and recorded a Hz sample
    last_hz_calc: Option<Instant>,
    /// Reports arrived in batches in the latest measured window...
    batching: Option<Batching>,
    /// ... and in any window of this run, so the readings are deliveries
    /// per second.
    ever_batched: bool,
    /// How many reports really arrived, and why fewer than asked for.
    delivered: DeliveredStats,
    /// Whether the rate changed during the run: then the average is no rate
    /// of the mouse. Its clock starts at `epoch`.
    rate: RateWatch,
    epoch: Option<Instant>,
    /// The run was ended because raw input stopped.
    stopped_for_input: bool,
}

impl PollingPanel {
    pub fn new() -> Self {
        Self {
            is_running: false,
            current_hz: 0,
            live: false,
            min_hz: u32::MAX,
            max_hz: 0,
            avg_hz: 0.0,
            samples: 0,
            history: VecDeque::with_capacity(200),
            reports: VecDeque::with_capacity(2000),
            last_hz_calc: None,
            batching: None,
            ever_batched: false,
            delivered: DeliveredStats::default(),
            rate: RateWatch::default(),
            epoch: None,
            stopped_for_input: false,
        }
    }

    /// The standard USB rate the average corresponds to, if any. Deliveries
    /// of batched reports are connection events, not a USB rate.
    fn nominal_hz(&self) -> Option<u32> {
        let one_rate = self.samples > 0 && !self.ever_batched && self.rate.change().is_none();
        usb_nominal_rate(self.avg_hz).filter(|_| one_rate)
    }

    /// The rate reports arrive at, when it is not about the average.
    fn arriving(&self) -> Option<f64> {
        self.delivered
            .apart_from(self.avg_hz)
            .filter(|_| self.rate.change().is_none())
    }

    pub fn is_running(&self) -> bool {
        self.is_running
    }

    /// The measured input changed (another device, or raw input stopped or
    /// started): a run in progress ends, whichever page is shown, so two
    /// mice are never blended (see [`input_lost_notice`]).
    pub fn input_changed(&mut self) {
        self.stopped_for_input |= self.is_running;
        self.is_running = false;
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        _ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        ui.heading("Polling Rate Monitor");
        ui.add_space(5.0);
        ui.label("Measures your mouse's polling rate in real-time.");
        if !has_bridge {
            self.stopped_for_input |= self.is_running;
            ui.add_space(5.0);
            raw_input_required_notice(ui, "The mouse's polling rate");
            self.is_running = false;
        }
        if self.stopped_for_input {
            ui.add_space(5.0);
            input_lost_notice(ui);
        }
        ui.add_space(15.0);

        // Control buttons
        ui.horizontal(|ui| {
            if self.is_running {
                if ui.button("Stop").clicked() {
                    self.is_running = false;
                }
            } else if ui
                .add_enabled(has_bridge, egui::Button::new("Start"))
                .clicked()
            {
                self.start();
            }

            if clear_button(ui, "Reset") {
                self.reset();
            }
        });

        ui.add_space(20.0);

        // Stats display
        egui::Frame::dark_canvas(ui.style())
            .inner_margin(20.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                let measured = self.samples > 0;
                let hz_or_dash = |hz: String| if measured { hz } else { "-".to_string() };
                ui.horizontal(|ui| {
                    // First, and only when it is not about the same as the
                    // polling rate: this is what the user gets
                    if let Some(delivered) = self.arriving() {
                        self.stat_box(
                            ui,
                            "Arriving",
                            &format!("{:.0} /s", delivered),
                            egui::Color32::ORANGE,
                        );
                        ui.add_space(30.0);
                    }
                    self.stat_box(
                        ui,
                        "Current",
                        &if self.live {
                            format!("{} Hz", self.current_hz)
                        } else {
                            "-".to_string()
                        },
                        egui::Color32::WHITE,
                    );
                    ui.add_space(30.0);
                    self.stat_box(
                        ui,
                        "Min",
                        &hz_or_dash(format!("{} Hz", self.min_hz)),
                        egui::Color32::LIGHT_BLUE,
                    );
                    ui.add_space(30.0);
                    self.stat_box(
                        ui,
                        "Max",
                        &hz_or_dash(format!("{} Hz", self.max_hz)),
                        egui::Color32::LIGHT_GREEN,
                    );
                    ui.add_space(30.0);
                    self.stat_box(
                        ui,
                        "Avg",
                        &hz_or_dash(format!("{:.1} Hz", self.avg_hz)),
                        egui::Color32::YELLOW,
                    );
                    ui.add_space(30.0);
                    self.stat_box(
                        ui,
                        "Nominal",
                        &match self.nominal_hz() {
                            Some(n) => format!("{} Hz", n),
                            None => "-".to_string(),
                        },
                        egui::Color32::LIGHT_GRAY,
                    );
                    ui.add_space(30.0);
                    self.stat_box(
                        ui,
                        "Samples",
                        &format!("{}", self.samples),
                        egui::Color32::GRAY,
                    );
                });
            });

        if let Some(b) = self.batching {
            ui.add_space(8.0);
            ui.label(format!(
                "Reports arrive in batches, {:.1} per delivery on average, one delivery every {:.1} ms, as a Bluetooth mouse sends the reports it has ready once per connection event. The cursor moves once per delivery, so the rate shown is deliveries per second.",
                b.reports_per_event, b.event_period_ms
            ));
        }

        if self.samples > 0 {
            for note in rate_notes(
                self.avg_hz,
                &self.delivered,
                self.ever_batched,
                self.rate.change(),
            ) {
                ui.add_space(8.0);
                ui.label(note);
            }
        }

        if self.is_running && !self.live {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "Move the mouse faster, or raise its DPI to 1600 or more if it runs at 2000 Hz and up. A reading is only taken while it moves fast enough to send a report at every poll; slow movement and direction changes legitimately send fewer.",
                )
                .color(egui::Color32::YELLOW),
            );
        }

        ui.add_space(20.0);

        // Graph
        ui.heading("Polling Rate History");
        let points: PlotPoints = self
            .history
            .iter()
            .enumerate()
            .map(|(i, &hz)| [i as f64, hz])
            .collect();

        let line = Line::new("Polling Rate", points).color(egui::Color32::from_rgb(100, 200, 255));

        Plot::new("polling_plot")
            .height(250.0)
            .show_axes(true)
            .show_grid(true)
            .allow_drag(false)
            .allow_zoom(false)
            .show(ui, |plot_ui| {
                plot_ui.line(line);
            });

        ui.add_space(20.0);

        // Instructions
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .inner_margin(15.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Instructions").strong());
                ui.label("1. Click 'Start' to begin monitoring");
                ui.label("2. Move the mouse quickly and continuously, e.g. in circles");
                ui.label("3. The graph shows the polling rate of each fast-movement window");
                ui.add_space(5.0);
                ui.label(
                    egui::RichText::new(
                        "Only fast movement counts: at 4000-8000 Hz a report holds very few counts, so move briskly or use 1600+ DPI. Slow-movement windows are skipped and do not lower Min/Avg/Nominal.",
                    )
                    .weak(),
                );
                ui.label(
                    egui::RichText::new(
                        "Common polling rates: 125Hz, 250Hz, 500Hz, 1000Hz, 2000Hz, 4000Hz, 8000Hz",
                    )
                    .weak(),
                );
            });

        // Capture input and calculate polling rate (raw input only)
        if self.is_running && has_bridge {
            let now = Instant::now();
            self.process_raw_events(raw_events, now);
            self.calculate_hz(now);
        }
    }

    /// Keep the motion reports of the last second. Reports were lost before
    /// an event marked `lost_before`: the interval across the hole is no
    /// poll, so the window starts again after it (as in the CLI monitor).
    fn process_raw_events(&mut self, raw_events: &[RawInputEvent], now: Instant) {
        for event in raw_events {
            if event.lost_before {
                self.reports.clear();
                self.rate.break_continuity();
            }
            if let RawInputKind::Move { dx, dy } = event.kind {
                self.reports.push_back((event.timestamp, dx, dy));
                let epoch = *self.epoch.get_or_insert(event.timestamp);
                let at = event.timestamp.saturating_duration_since(epoch);
                self.rate.report(at.as_secs_f64() * 1000.0, dx, dy);
            }
        }
        while let Some(&(front, ..)) = self.reports.front() {
            if now.saturating_duration_since(front).as_secs_f64() > 1.0 {
                self.reports.pop_front();
            } else {
                break;
            }
        }
    }

    /// Calculate Hz from the fast-movement intervals of the last second
    /// (runs every 100ms). Uses the median so that a partially filled window
    /// or a single missed report does not distort the reading. A window
    /// without enough fast movement publishes nothing.
    fn calculate_hz(&mut self, now: Instant) {
        let should_calc = match self.last_hz_calc {
            None => true,
            Some(last) => now.saturating_duration_since(last).as_millis() >= 100,
        };
        if !should_calc {
            return;
        }
        self.last_hz_calc = Some(now);

        let Some(&(origin, ..)) = self.reports.front() else {
            self.live = false;
            return;
        };
        let reports: Vec<(f64, i32, i32)> = self
            .reports
            .iter()
            .map(|&(t, dx, dy)| {
                (
                    t.saturating_duration_since(origin).as_secs_f64() * 1000.0,
                    dx,
                    dy,
                )
            })
            .collect();
        match window_reading(&reports) {
            Some(reading) => {
                let hz = reading.poll_hz();
                self.batching = reading.batching;
                self.ever_batched |= self.batching.is_some();
                self.delivered.update(&reading);
                self.live = true;
                self.current_hz = hz;
                self.min_hz = self.min_hz.min(hz);
                self.max_hz = self.max_hz.max(hz);
                self.samples += 1;
                self.avg_hz =
                    (self.avg_hz * (self.samples - 1) as f64 + hz as f64) / self.samples as f64;
                self.history.push_back(hz as f64);
                if self.history.len() > 200 {
                    self.history.pop_front();
                }
            }
            None => self.live = false,
        }
    }

    fn stat_box(&self, ui: &mut egui::Ui, label: &str, value: &str, color: egui::Color32) {
        ui.vertical(|ui| {
            ui.label(egui::RichText::new(label).weak().size(12.0));
            ui.label(egui::RichText::new(value).color(color).size(24.0).strong());
        });
    }

    /// Start a new measurement. The previous one's statistics are cleared:
    /// a new run is usually another polling-rate setting or another mouse,
    /// and blending them would show a rate neither has.
    fn start(&mut self) {
        self.reset();
        self.is_running = true;
    }

    #[cfg(test)]
    pub(crate) fn start_for_test(&mut self) {
        self.start();
    }

    fn reset(&mut self) {
        self.is_running = false;
        self.current_hz = 0;
        self.live = false;
        self.min_hz = u32::MAX;
        self.max_hz = 0;
        self.avg_hz = 0.0;
        self.samples = 0;
        self.history.clear();
        self.reports.clear();
        self.last_hz_calc = None;
        self.batching = None;
        self.ever_batched = false;
        self.delivered = DeliveredStats::default();
        self.rate = RateWatch::default();
        self.epoch = None;
        self.stopped_for_input = false;
    }

    pub fn export(&self) -> Option<PollingRateExport> {
        if self.samples == 0 {
            return None;
        }
        Some(PollingRateExport {
            current_hz: self.current_hz,
            min_hz: if self.min_hz == u32::MAX {
                0
            } else {
                self.min_hz
            },
            max_hz: self.max_hz,
            avg_hz: self.avg_hz,
            samples: self.samples,
            batched_delivery: self.ever_batched,
            delivered_hz: self.delivered.avg_hz(),
            changed_between_hz: self.rate.change().map(|c| c.rates()),
            own_pace: self.arriving().is_some()
                && matches!(self.delivered.shortfall(), Shortfall::OwnPace { .. }),
            history: self.history.iter().cloned().collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mouse_testkit::analysis::polling::nominal_rate;
    use std::time::Duration;

    fn mv(t: Instant, dx: i32, dy: i32) -> RawInputEvent {
        RawInputEvent {
            kind: RawInputKind::Move { dx, dy },
            timestamp: t,
            lost_before: false,
        }
    }

    /// Feed `events` frame by frame (every 16 ms of event time) and run the
    /// 100 ms calculation as the GUI would.
    fn drive(panel: &mut PollingPanel, events: &[RawInputEvent]) {
        for frame in events
            .chunk_by(|a, b| b.timestamp.duration_since(a.timestamp) < Duration::from_millis(16))
        {
            let now = frame.last().unwrap().timestamp;
            panel.process_raw_events(frame, now);
            panel.calculate_hz(now);
        }
    }

    #[test]
    fn slow_movement_is_not_published_as_a_low_rate() {
        // A 1 kHz mouse moved slowly: one count every ~3 ms for a whole second
        let mut p = PollingPanel::new();
        p.start();
        let t0 = Instant::now();
        let events: Vec<_> = (0..330)
            .map(|i| mv(t0 + Duration::from_millis(3 * i), 1, 0))
            .collect();
        drive(&mut p, &events);
        assert!(p.export().is_none(), "slow motion produced a Hz reading");
        assert!(!p.live);
    }

    #[test]
    fn slow_passes_and_reversals_do_not_pollute_min_avg_nominal() {
        // 1 kHz: alternate 400 ms fast passes with slow turnarounds (1-count
        // reports 2-12 ms apart) for 6 seconds.
        let mut p = PollingPanel::new();
        p.start();
        let mut t = Instant::now();
        let mut events = Vec::new();
        let mut dir = 1;
        for _ in 0..12 {
            for _ in 0..400 {
                t += Duration::from_millis(1);
                events.push(mv(t, 4 * dir, 1));
            }
            for gap in [2, 3, 5, 8, 12, 12, 12, 8, 5, 3, 2] {
                t += Duration::from_millis(gap);
                events.push(mv(t, dir, 0));
            }
            dir = -dir;
            // a slow drag in between passes
            for _ in 0..30 {
                t += Duration::from_millis(4);
                events.push(mv(t, dir, 0));
            }
        }
        drive(&mut p, &events);
        let e = p.export().expect("fast passes produce readings");
        assert!(e.min_hz >= 990, "min polluted: {}", e.min_hz);
        assert!(e.max_hz <= 1010, "max: {}", e.max_hz);
        assert!((e.avg_hz - 1000.0).abs() < 5.0, "avg {}", e.avg_hz);
        assert_eq!(nominal_rate(e.avg_hz), 1000);
    }

    #[test]
    fn eight_khz_fast_movement_reads_8000() {
        let mut p = PollingPanel::new();
        p.start();
        let t0 = Instant::now();
        let events: Vec<_> = (0..8000u32)
            .map(|i| mv(t0 + Duration::from_micros(125 * i as u64), 3, -2))
            .collect();
        drive(&mut p, &events);
        let e = p.export().unwrap();
        assert!((7900..=8100).contains(&e.min_hz), "{}", e.min_hz);
        assert_eq!(nominal_rate(e.avg_hz), 8000);
    }

    #[test]
    fn eight_khz_at_moderate_speed_reads_nothing_instead_of_4000() {
        // Under a count a poll: most reports hold one count, now and then
        // two of them hold 2 counts with an empty poll between
        let mut p = PollingPanel::new();
        p.start();
        let t0 = Instant::now();
        let mut poll = 0u64;
        let mut events = Vec::new();
        for i in 0..12_000 {
            let (dx, polls) = if i % 10 < 3 { (2, 2) } else { (1, 1) };
            events.push(mv(t0 + Duration::from_micros(125 * poll), dx, 0));
            poll += polls;
        }
        drive(&mut p, &events);
        assert!(p.export().is_none());
        assert!(!p.live);
    }

    #[test]
    fn a_mouse_at_its_own_pace_shows_the_reports_that_arrive() {
        // A 1000 Hz port, a mouse with 750 reports a second: every fourth
        // poll brings nothing
        let mut p = PollingPanel::new();
        p.start();
        let t0 = Instant::now();
        let events: Vec<_> = (0..4000u64)
            .filter(|i| i % 4 != 3)
            .map(|i| mv(t0 + Duration::from_millis(i), 9, 2))
            .collect();
        drive(&mut p, &events);
        let e = p.export().unwrap();
        assert!((e.avg_hz - 1000.0).abs() < 5.0, "{}", e.avg_hz);
        let delivered = e.delivered_hz.unwrap();
        assert!((delivered - 750.0).abs() < 10.0, "{}", delivered);
        assert!(e.own_pace);
    }

    #[test]
    fn a_rate_that_changes_is_named_instead_of_the_average() {
        // 1000 and 500 Hz, two seconds each: 750 Hz is no rate of this mouse
        let mut p = PollingPanel::new();
        p.start();
        let t0 = Instant::now();
        let events: Vec<_> = (0..8000u64)
            .filter(|i| i / 2000 % 2 == 0 || i % 2 == 0)
            .map(|i| mv(t0 + Duration::from_millis(i), 9, 2))
            .collect();
        drive(&mut p, &events);
        assert_eq!(p.nominal_hz(), None);
        assert_eq!(p.arriving(), None);
        let e = p.export().unwrap();
        assert_eq!(e.changed_between_hz, Some([500, 1000]));
        assert!(!e.own_pace);
        let ctx = egui::Context::default();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let c = ui.ctx().clone();
            p.ui(ui, &c, &[], true);
        });
        let shown = format!("{:?}", output.shapes);
        assert!(shown.contains("changed between 500 and 1000 Hz"));
        assert!(!shown.contains("rates of their own"));
        p.start();
        assert_eq!(p.rate.change(), None);
    }

    #[test]
    fn a_new_run_does_not_blend_with_the_last_one() {
        // 1000 Hz for a second, Stop, switch the mouse to 4000 Hz, Start
        let mut p = PollingPanel::new();
        p.start();
        let t0 = Instant::now();
        let first: Vec<_> = (0..1000)
            .map(|i| mv(t0 + Duration::from_millis(i), 3, 0))
            .collect();
        drive(&mut p, &first);
        assert_eq!(nominal_rate(p.export().unwrap().avg_hz), 1000);
        p.is_running = false;
        p.start();
        let t1 = t0 + Duration::from_secs(5);
        let second: Vec<_> = (0..4000u64)
            .map(|i| mv(t1 + Duration::from_micros(250 * i), 3, 0))
            .collect();
        drive(&mut p, &second);
        let e = p.export().unwrap();
        assert!((3900..=4100).contains(&e.min_hz), "{}", e.min_hz);
        assert_eq!(nominal_rate(e.avg_hz), 4000);
    }

    #[test]
    fn bluetooth_rate_gets_no_usb_nominal() {
        // A healthy Bluetooth mouse: one report per 11.25 ms connection interval
        let mut p = PollingPanel::new();
        p.start();
        let t0 = Instant::now();
        let events: Vec<_> = (0..300u64)
            .map(|i| mv(t0 + Duration::from_micros(11_250 * i), 8, 2))
            .collect();
        drive(&mut p, &events);
        let avg = p.export().unwrap().avg_hz;
        assert!((avg - 89.0).abs() < 1.0, "{}", avg);
        assert_eq!(usb_nominal_rate(avg), None);
        // ... or one report per 7.5 ms interval: 133 Hz, not a 125 Hz mouse
        let mut p = PollingPanel::new();
        p.start();
        let events: Vec<_> = (0..300u64)
            .map(|i| mv(t0 + Duration::from_micros(7_500 * i), 8, 2))
            .collect();
        drive(&mut p, &events);
        assert!(!p.ever_batched);
        assert!((p.avg_hz - 133.3).abs() < 1.0, "{}", p.avg_hz);
        assert_eq!(p.nominal_hz(), None);
        // ... also through a receiver, which passes each report on with the
        // next USB frame, after 7 or 8 ms
        let mut p = PollingPanel::new();
        p.start();
        let events: Vec<_> = (0..300u64)
            .map(|i| mv(t0 + Duration::from_millis((7 * i + i / 2) + i % 2), 8, 2))
            .collect();
        drive(&mut p, &events);
        assert!((p.avg_hz - 133.3).abs() < 1.0, "{}", p.avg_hz);
        assert_eq!(p.nominal_hz(), None);
    }

    #[test]
    fn losing_raw_input_ends_the_run_without_mixing() {
        // A 1 kHz mouse is measured, then unplugged; another mouse (4 kHz)
        // is read afterwards. Its reports must not join the run.
        let ctx = egui::Context::default();
        let frame = |p: &mut PollingPanel, events: &[RawInputEvent], raw: bool| {
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
                let c = ui.ctx().clone();
                p.ui(ui, &c, events, raw);
            });
        };
        let mut p = PollingPanel::new();
        p.start();
        let t0 = Instant::now();
        let first: Vec<_> = (0..1000)
            .map(|i| mv(t0 + Duration::from_millis(i), 3, 0))
            .collect();
        drive(&mut p, &first);
        let measured = p.export().unwrap();
        frame(&mut p, &[], false);
        assert!(!p.is_running() && p.stopped_for_input);
        let t1 = Instant::now();
        let second: Vec<_> = (0..4000u64)
            .map(|i| mv(t1 + Duration::from_micros(250 * i), 3, 0))
            .collect();
        frame(&mut p, &second, true);
        assert!(!p.is_running());
        assert!(p.stopped_for_input, "the note stays until a new run");
        let after = p.export().unwrap();
        assert_eq!(after.samples, measured.samples);
        assert_eq!(nominal_rate(after.avg_hz), 1000);
        p.start();
        assert!(!p.stopped_for_input);
    }

    #[test]
    fn bluetooth_batches_read_as_deliveries() {
        // A Bluetooth mouse sampling at 250 Hz, served every 11.25 ms (about
        // 2.8 reports per connection event, 0.4 ms apart) or every 7.5 ms;
        // and one sampling at 100 Hz, served every 11.25 ms (two reports in
        // one event of eight)
        for (event_us, sample_us) in [(11_250u64, 4_000u64), (7_500, 4_000), (11_250, 10_000)] {
            let mut p = PollingPanel::new();
            p.start();
            let t0 = Instant::now();
            let mut events = Vec::new();
            let mut sent = 0u64;
            // 3 s of movement
            for k in 1..=3_000_000 / event_us {
                let made = k * event_us / sample_us;
                for (i, _) in (sent..made).enumerate() {
                    let at = t0 + Duration::from_micros(k * event_us + 400 * i as u64);
                    events.push(mv(at, 6, 2));
                }
                sent = made;
            }
            drive(&mut p, &events);
            let e = p.export().unwrap();
            let hz = 1e6 / event_us as f64;
            assert!((e.avg_hz - hz).abs() < 2.0, "{} {}", event_us, e.avg_hz);
            assert!(e.batched_delivery, "{}", event_us);
            assert!(p.batching.is_some(), "{}", event_us);
            // 133 deliveries a second are not a 125 Hz USB mouse
            assert_eq!(p.nominal_hz(), None, "{}", event_us);
        }
    }

    #[test]
    fn the_window_starts_again_after_dropped_reports() {
        // A 1 kHz mouse: the kernel drops 40 ms of reports. The window is
        // emptied there, so its intervals and the time across the hole are
        // not mixed.
        let mut p = PollingPanel::new();
        p.start();
        let t0 = Instant::now();
        let mut events: Vec<_> = (0..500)
            .map(|i| mv(t0 + Duration::from_millis(i), 3, 0))
            .collect();
        let mut resumed = mv(t0 + Duration::from_millis(540), 3, 0);
        resumed.lost_before = true;
        events.push(resumed);
        p.process_raw_events(&events, t0 + Duration::from_millis(540));
        assert_eq!(p.reports.len(), 1);
    }

    #[test]
    fn fallback_never_measures() {
        let ctx = egui::Context::default();
        let mut p = PollingPanel::new();
        p.start();
        let t0 = Instant::now();
        let events: Vec<_> = (0..300)
            .map(|i| mv(t0 + Duration::from_millis(i), 3, 0))
            .collect();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let c = ui.ctx().clone();
            p.ui(ui, &c, &events, false);
        });
        assert!(!p.is_running());
        assert!(p.export().is_none());
    }
}
