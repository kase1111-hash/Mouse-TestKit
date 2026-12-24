use eframe::egui;
use std::time::Instant;

use super::area_clicks::{nothing_counted_note, AreaClicks, LOST_CLICKS_ELSEWHERE};
use super::dpi_setting::DpiSetting;
use super::polling::{input_lost_notice, raw_input_required_notice};
use super::{clear_button, input_changed_notice};
use crate::export::{
    ClickButtonExport, ClickResponseExport, ClickStickyExport, LiftOffExport, StickyButtonExport,
};
use crate::input_bridge::{RawInputEvent, RawInputKind};
use mouse_testkit::analysis::clicks::{HoldKind, RhythmVerdict, CLICKS_TO_FIND_LOSSES};
use mouse_testkit::analysis::diagnostics::Config as DiagConfig;
use mouse_testkit::analysis::liftoff::{
    self, counts_to_mm, mm_to_counts, Burst, LiftDetector, LiftState, LiftTally, LiftVerdict,
    JUMP_THRESHOLD_MM, JUMP_WINDOW_MS, MIN_LIFTS,
};
use mouse_testkit::types::MouseButton;

/// When the lift-off test is stopped by clicking Stop, motion that ended
/// this recently (s) was the hand taking the measured mouse to the button,
/// not a lift (the acceleration test uses the same window). Enter or Esc
/// stop the test without moving the mouse.
const LIFTOFF_STOP_TRIP_S: f64 = 0.6;

/// How a lift-off run was stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiftoffStop {
    /// From the keyboard: the mouse did not move to stop it.
    Key,
    /// With the Stop button, which the measured mouse moved to.
    Button,
    /// The measured input changed (the mouse went away, or another input
    /// was chosen): motion still under way was cut off.
    InputChanged,
}

/// Smallest value in the iterator, or 0.0 when it is empty (so an export
/// never contains `f64::MAX`).
fn min_or_zero(values: impl Iterator<Item = f64>) -> f64 {
    values
        .fold(None, |acc: Option<f64>, v| {
            Some(acc.map_or(v, |a| a.min(v)))
        })
        .unwrap_or(0.0)
}

/// Average and largest hold time (0.0 without any).
fn avg_and_max(holds_ms: &[f64]) -> (f64, f64) {
    if holds_ms.is_empty() {
        return (0.0, 0.0);
    }
    let avg = holds_ms.iter().sum::<f64>() / holds_ms.len() as f64;
    (avg, holds_ms.iter().copied().fold(0.0, f64::max))
}

/// A time worked out from `holds_ms`: a dash, not a 0, while there are none.
fn ms_or_dash(value_ms: f64, holds_ms: &[f64]) -> String {
    if holds_ms.is_empty() {
        "-".to_string()
    } else {
        format!("{:.1} ms", value_ms)
    }
}

/// What the stickiness test says about one button.
#[derive(Debug, Clone, Copy, PartialEq)]
enum StickyVerdict {
    /// The button has been down longer than any click lasts.
    HeldDown { held_ms: f64 },
    /// It still was when the user stopped the run.
    HeldAtStop { held_ms: f64 },
    /// Fewer clicks than needed to judge.
    NeedMoreClicks { need: usize },
    /// The hold times say something, judged as in Auto Diagnostics and the
    /// CLI test (`analysis::clicks`).
    Holds(HoldKind),
    /// No click held past the threshold.
    NoSlowReleases,
}

impl StickyVerdict {
    /// The conclusion in one line, for exports.
    fn summary(self) -> String {
        match self {
            StickyVerdict::HeldDown { .. } => "Button held down".to_string(),
            StickyVerdict::HeldAtStop { held_ms } => format!(
                "Still held down at Stop after {:.1} s: if you were not pressing it, the switch is stuck",
                held_ms / 1000.0
            ),
            StickyVerdict::NeedMoreClicks { need } => {
                format!("Inconclusive: fewer than {} clicks", need)
            }
            StickyVerdict::Holds(HoldKind::OneLong) => {
                "One long click, usually the hand, not the switch".to_string()
            }
            StickyVerdict::Holds(kind @ HoldKind::LongClicks) => {
                format!("{}, most likely how you click", kind.title())
            }
            StickyVerdict::Holds(kind @ HoldKind::LongerThanOther) => {
                format!("Inconclusive: {}", kind.title().to_lowercase())
            }
            StickyVerdict::Holds(kind) => kind.title().to_string(),
            StickyVerdict::NoSlowReleases => "No slow releases".to_string(),
        }
    }
}

/// The test area's colour while `button` is down on it.
fn pressed_color(button: MouseButton) -> egui::Color32 {
    match button {
        MouseButton::Left => egui::Color32::from_rgb(50, 200, 50), // Green for left
        _ => egui::Color32::from_rgb(50, 150, 200),                // Blue for the others
    }
}

fn beyond_left_and_right(clicks: &AreaClicks) -> impl Iterator<Item = MouseButton> + '_ {
    clicks
        .log
        .buttons()
        .filter(|b| !matches!(b, MouseButton::Left | MouseButton::Right))
}

/// Shown on the click panels without raw input.
const FRAME_TIMED_NOTE: &str = "Raw input unavailable: presses and releases are only known to the display frame (about 16 ms), so hold times are rounded to frames and the shortest hold is not shown.";

pub struct ClickPanel {
    // Click Response - real click testing
    response_running: bool,
    /// Whether the current or last Click Test run read raw input.
    response_raw: bool,
    /// It was ended because the measured input changed.
    response_stopped_for_input: bool,
    /// The button whose results are shown; every button is recorded.
    response_button: MouseButton,
    response: AreaClicks,
    /// Last moment of the run (s), for the clicks in the last second.
    response_now: f64,

    // Click Sticky
    sticky_running: bool,
    /// Whether the current or last stickiness run read raw input.
    sticky_raw: bool,
    /// It was ended because the measured input changed.
    sticky_stopped_for_input: bool,
    sticky_button: MouseButton,
    sticky: AreaClicks,
    /// When the user stopped the run (s): a button still down then may be
    /// stuck.
    sticky_stopped_at: Option<f64>,

    // Lift Off (judged by `analysis::liftoff`, like the CLI test and Auto
    // Diagnostics)
    liftoff_running: bool,
    /// The mouse's DPI for the next run.
    liftoff_dpi_setting: DpiSetting,
    /// DPI the current or last run judges with, and whether it was assumed.
    liftoff_dpi: (f64, bool),
    liftoff_detector: LiftDetector,
    liftoff_tally: LiftTally,
    /// SPACE presses: the lifts the user says they made. A clean lift
    /// produces no motion, so only these show that lifting was tested.
    liftoff_lifts: usize,
    /// Start of the current run; event times are seconds after it, and
    /// events from before it are ignored.
    liftoff_epoch: Instant,
    /// Bursts that ended less than [`LIFTOFF_STOP_TRIP_S`] ago, kept out of
    /// `liftoff_tally` until then: if Stop is clicked first, they were the
    /// trip to the button.
    liftoff_pending: Vec<Burst>,
    /// The run was ended because the measured input changed.
    liftoff_stopped_for_input: bool,
}

impl ClickPanel {
    /// Start a Click Test run, or with `running` false just clear the last.
    fn reset_response(&mut self, running: bool, raw: bool) {
        self.response_running = running;
        self.response_raw = raw;
        self.response_stopped_for_input = false;
        self.response = AreaClicks::new(raw);
        self.response_now = 0.0;
    }

    /// The same for a stickiness run.
    fn reset_sticky(&mut self, running: bool, raw: bool) {
        self.sticky_running = running;
        self.sticky_raw = raw;
        self.sticky_stopped_for_input = false;
        self.sticky = AreaClicks::new(raw);
        self.sticky_stopped_at = None;
    }

    /// The input of the stickiness run went away. A press still open never
    /// gets its release here, so it says nothing about the switch.
    fn stop_sticky_for_input(&mut self) {
        self.sticky_running = false;
        self.sticky_stopped_for_input = true;
        self.sticky.log.input_gap();
    }

    pub fn new() -> Self {
        Self {
            response_running: false,
            response_raw: true,
            response_stopped_for_input: false,
            response_button: MouseButton::Left,
            response: AreaClicks::new(true),
            response_now: 0.0,

            sticky_running: false,
            sticky_raw: true,
            sticky_stopped_for_input: false,
            sticky_button: MouseButton::Left,
            sticky: AreaClicks::new(true),
            sticky_stopped_at: None,

            liftoff_running: false,
            liftoff_dpi_setting: DpiSetting::default(),
            liftoff_dpi: liftoff::dpi_or_default(None),
            liftoff_detector: LiftDetector::new(liftoff::DEFAULT_DPI),
            liftoff_tally: LiftTally::default(),
            liftoff_lifts: 0,
            liftoff_epoch: Instant::now(),
            liftoff_pending: Vec::new(),
            liftoff_stopped_for_input: false,
        }
    }

    pub fn is_running(&self) -> bool {
        self.response_running || self.sticky_running || self.liftoff_running
    }

    pub fn response_is_running(&self) -> bool {
        self.response_running
    }

    pub fn sticky_is_running(&self) -> bool {
        self.sticky_running
    }

    pub fn liftoff_is_running(&self) -> bool {
        self.liftoff_running
    }

    /// The measured input changed (another device, or raw input stopped or
    /// started): every run in progress ends, whichever page is shown,
    /// keeping what was measured so far. A press still open or a lift-off
    /// motion still under way is not judged.
    pub fn input_changed(&mut self) {
        self.response_stopped_for_input |= self.response_running;
        self.response_running = false;
        if self.sticky_running {
            self.stop_sticky_for_input();
        }
        if self.liftoff_running {
            self.stop_liftoff_at(Instant::now(), LiftoffStop::InputChanged);
        }
    }

    #[cfg(test)]
    pub(crate) fn start_response_for_test(&mut self) {
        self.reset_response(true, true);
    }

    #[cfg(test)]
    pub(crate) fn start_sticky_for_test(&mut self) {
        self.reset_sticky(true, true);
    }

    #[cfg(test)]
    pub(crate) fn start_liftoff_for_test(&mut self) {
        self.start_liftoff();
    }

    #[cfg(test)]
    pub(crate) fn stop_liftoff_for_test(&mut self) {
        self.stop_liftoff();
    }

    pub fn ui_response(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        ui.heading("Click Test");
        ui.add_space(5.0);
        ui.label("Counts clicks, measures how long each press is held and looks for lost clicks.");
        ui.label(
            egui::RichText::new(
                "Click latency (the delay inside the mouse) is not measured: that needs external hardware.",
            )
            .weak(),
        );
        ui.add_space(15.0);

        self.response.button_selector(ui, &mut self.response_button);

        ui.add_space(10.0);

        // Device-timed and frame-timed holds cannot be mixed in one run, and
        // the export names one timing for it: a change of input source ends
        // the run, keeping the clicks measured so far.
        if self.response_running && has_bridge != self.response_raw {
            self.response_running = false;
            self.response_stopped_for_input = true;
        }
        if self.response_stopped_for_input {
            input_changed_notice(ui);
            ui.add_space(8.0);
        }

        // Controls
        ui.horizontal(|ui| {
            if self.response_running {
                if ui.button("Stop").clicked() {
                    self.response_running = false;
                }
            } else if ui.button("Start").clicked() {
                self.reset_response(true, has_bridge);
            }

            if clear_button(ui, "Reset") {
                self.reset_response(false, has_bridge);
            }
        });

        ui.add_space(20.0);

        // Click area - changes color when pressed
        let (rect, _response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 150.0),
            egui::Sense::hover(),
        );

        let button = self.response_button;
        let is_pressed = self.response_running && self.response.is_down(button);

        let color = if is_pressed {
            pressed_color(button)
        } else if self.response_running {
            egui::Color32::from_rgb(60, 60, 80) // Dark when waiting
        } else {
            egui::Color32::from_rgb(50, 50, 50)
        };

        ui.painter().rect_filled(rect, 8.0, color);

        let button_name = button.label();

        let text = if !self.response_running {
            format!(
                "Click Start, then {} click here",
                button_name.to_lowercase()
            )
        } else if is_pressed {
            "PRESSED".to_string()
        } else {
            format!("{} click here!", button_name)
        };

        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(28.0),
            egui::Color32::WHITE,
        );

        ui.add_space(20.0);

        // Stats display - show stats for selected button
        let counts = self.response.log.counts(button);
        let hold_times = self.response.log.holds_ms(button);
        let (avg_hold, max_hold) = avg_and_max(&hold_times);
        let rates = self.response.log.click_rates(button);

        // Hold times follow the input the run used
        let raw = if self.response_running || counts.clicks > 0 {
            self.response_raw
        } else {
            has_bridge
        };
        if !raw {
            ui.label(egui::RichText::new(FRAME_TIMED_NOTE).color(egui::Color32::YELLOW));
            ui.add_space(8.0);
        }

        egui::Frame::dark_canvas(ui.style())
            .inner_margin(20.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let stat = |ui: &mut egui::Ui, label: &str, value: String, color| {
                        ui.vertical(|ui| {
                            ui.label(label);
                            ui.label(egui::RichText::new(value).size(22.0).color(color));
                        });
                        // Seven of them fit in the window as it opens
                        ui.add_space(2.0);
                    };
                    let white = egui::Color32::WHITE;
                    stat(
                        ui,
                        &format!("{} Clicks", button_name),
                        counts.clicks.to_string(),
                        white,
                    );
                    if self.response_running {
                        let now = self
                            .response
                            .log
                            .clicks_in_last_second(button, self.response_now);
                        stat(ui, "CPS now", now.to_string(), egui::Color32::YELLOW);
                    }
                    let rate = |pick: fn((f64, f64)) -> f64| {
                        rates.map_or("-".to_string(), |r| format!("{:.1}", pick(r)))
                    };
                    stat(ui, "Best CPS", rate(|(best, _)| best), egui::Color32::YELLOW);
                    stat(ui, "Avg CPS", rate(|(_, avg)| avg), egui::Color32::YELLOW);
                    stat(ui, "Avg Hold", ms_or_dash(avg_hold, &hold_times), white);
                    // A press shorter than a frame reads as 0 ms or a frame
                    // without raw input: not a measurement.
                    let min_hold = if hold_times.is_empty() || !raw {
                        "-".to_string()
                    } else {
                        format!("{:.1} ms", min_or_zero(hold_times.iter().copied()))
                    };
                    stat(ui, "Min Hold", min_hold, egui::Color32::LIGHT_GREEN);
                    stat(
                        ui,
                        "Max Hold",
                        ms_or_dash(max_hold, &hold_times),
                        egui::Color32::LIGHT_RED,
                    );
                });
                if counts.bounces > 0 {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} more press(es) came from one click arriving as two and are not counted: see the Double-Click Test.",
                            counts.bounces
                        ))
                        .color(egui::Color32::YELLOW),
                    );
                }
            });

        ui.add_space(10.0);
        self.lost_clicks_result(ui, button);

        ui.add_space(20.0);

        // Instructions
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .inner_margin(15.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Instructions").strong());
                ui.label("1. Select the button to test (Side and Extra are often the thumb buttons)");
                ui.label("2. Click Start to begin testing");
                ui.label("3. Click in the box above - it changes color when pressed");
                ui.label(format!(
                    "4. To look for lost clicks, click {} times in a steady beat, like a slow clock, without a pause: a missing beat is noticed. Count along: if the counter shows fewer twice in a row, clicks are being lost",
                    CLICKS_TO_FIND_LOSSES
                ));
                ui.label("5. Hold duration = time between press and release");
                ui.label("6. CPS = clicks per second: now (in the last second), best (the most in any one second) and average (from the first click to the last)");
                ui.label(format!("7. {}", nothing_counted_note()));
            });

        // Capture real mouse button input
        if self.response_running {
            self.response.read(ctx, raw_events, has_bridge, rect);
            self.response_now = self.response.secs(Instant::now());
        }
    }

    /// What the beat of the clicks says about lost ones (`analysis::clicks`,
    /// as in Auto Diagnostics).
    fn lost_clicks_result(&self, ui: &mut egui::Ui, button: MouseButton) {
        let rhythm = self.response.log.rhythm(button);
        let color = match rhythm.verdict {
            RhythmVerdict::NoneMissing if rhythm.waits_after.is_empty() => egui::Color32::GREEN,
            RhythmVerdict::MaybeMissing if rhythm.is_open() => egui::Color32::ORANGE,
            // So few, a hand skips too
            RhythmVerdict::MaybeMissing => egui::Color32::YELLOW,
            _ => egui::Color32::LIGHT_GRAY,
        };
        egui::Frame::dark_canvas(ui.style())
            .inner_margin(15.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Lost clicks:");
                    // Nothing to tell before the first click, as above
                    let nothing_yet = self.response.log.clicks(button) == 0;
                    let summary = if nothing_yet {
                        "-".into()
                    } else {
                        rhythm.summary()
                    };
                    ui.label(
                        egui::RichText::new(summary)
                            .size(18.0)
                            .strong()
                            .color(color),
                    );
                });
                ui.add_space(5.0);
                ui.label(rhythm.explanation());
            });
    }

    /// What the stickiness test says about `button`, and why. Uses the Auto
    /// Diagnostics rules, so the GUI, the CLI and Auto Diagnostics agree.
    fn sticky_verdict(&self, button: MouseButton) -> (StickyVerdict, String) {
        let cfg = DiagConfig::default();
        let log = &self.sticky.log;
        let clicks = log.clicks(button);
        let until = if self.sticky_running {
            Some(self.sticky.secs(Instant::now()))
        } else {
            self.sticky_stopped_at
        };
        let held_ms = log
            .held()
            .iter()
            .find(|&&(b, _)| b == button)
            .and_then(|&(_, since)| Some((until? - since) * 1000.0))
            .filter(|&ms| ms > cfg.stuck_threshold_ms);
        if let Some(held_ms) = held_ms {
            return if self.sticky_running {
                (
                    StickyVerdict::HeldDown { held_ms },
                    format!(
                        "The {} button has been down for {:.1} s. If you are not pressing it, the switch is stuck.",
                        button.name(),
                        held_ms / 1000.0
                    ),
                )
            } else {
                (
                    StickyVerdict::HeldAtStop { held_ms },
                    format!(
                        "The {} button was still down when you clicked Stop, after {:.1} s. If you were not pressing it, the switch is stuck.",
                        button.name(),
                        held_ms / 1000.0
                    ),
                )
            };
        }
        let notes = log.hold_notes(&[button], &cfg);
        let need = cfg.clicks_min_left;
        match notes.first() {
            Some(worst) if clicks >= need || worst.kind.is_problem() => {
                let text: Vec<&str> = notes.iter().map(|n| n.text.as_str()).collect();
                (StickyVerdict::Holds(worst.kind), text.join(" "))
            }
            _ if clicks < need => (
                StickyVerdict::NeedMoreClicks { need },
                format!(
                    "Click quickly at least {} times to check the releases ({} so far).",
                    need, clicks
                ),
            ),
            _ => (
                StickyVerdict::NoSlowReleases,
                format!(
                    "None of {} clicks was held longer than {:.0} ms.",
                    clicks, cfg.sticky_threshold_ms
                ),
            ),
        }
    }

    pub fn ui_sticky(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        let cfg = DiagConfig::default();
        let sticky_ms = cfg.sticky_threshold_ms;

        ui.heading("Click Stickiness Test");
        ui.add_space(5.0);
        ui.label(format!(
            "Tests for slow or stuck click releases. Clicks held longer than {:.0} ms are counted; two or more that stand out from your other clicks suggest a sticky switch.",
            sticky_ms
        ));
        ui.add_space(15.0);

        self.sticky.button_selector(ui, &mut self.sticky_button);

        ui.add_space(10.0);

        // Device-timed and frame-timed holds are not judged together: a
        // change of input source ends the run, keeping the clicks so far.
        if self.sticky_running && has_bridge != self.sticky_raw {
            self.stop_sticky_for_input();
        }
        if self.sticky_stopped_for_input {
            input_changed_notice(ui);
            ui.add_space(8.0);
        }

        // Controls
        ui.horizontal(|ui| {
            if self.sticky_running {
                if ui.button("Stop").clicked() {
                    self.sticky_running = false;
                    self.sticky_stopped_at = Some(self.sticky.secs(Instant::now()));
                }
            } else if ui.button("Start").clicked() {
                self.reset_sticky(true, has_bridge);
            }

            if clear_button(ui, "Reset") {
                self.reset_sticky(false, has_bridge);
            }
        });

        ui.add_space(20.0);

        // Test area
        let (rect, _response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 150.0),
            egui::Sense::hover(),
        );

        let button = self.sticky_button;
        let is_pressed = self.sticky_running && self.sticky.is_down(button);

        let color = if is_pressed {
            pressed_color(button)
        } else if self.sticky_running {
            egui::Color32::from_rgb(60, 60, 80)
        } else {
            ui.visuals().faint_bg_color
        };

        ui.painter().rect_filled(rect, 8.0, color);

        let button_name = button.label();

        let text = if !self.sticky_running {
            "Click Start to begin".to_string()
        } else if is_pressed {
            "HELD".to_string()
        } else {
            format!("{} click rapidly to test", button_name)
        };

        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(20.0),
            egui::Color32::WHITE,
        );

        ui.add_space(20.0);

        // Stats - show for selected button
        let holds = self.sticky.log.holds_ms(button);
        let long_holds = holds.iter().filter(|&&h| h > sticky_ms).count();
        let (avg_hold, max_hold) = avg_and_max(&holds);
        let (verdict, message) = self.sticky_verdict(button);
        let slow = verdict == StickyVerdict::Holds(HoldKind::Late);
        let warn_color = egui::Color32::ORANGE;

        egui::Frame::dark_canvas(ui.style())
            .inner_margin(15.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(format!("{} Clicks", button_name));
                        ui.label(
                            egui::RichText::new(format!("{}", self.sticky.log.clicks(button)))
                                .size(20.0)
                                .strong(),
                        );
                    });
                    ui.add_space(30.0);
                    ui.vertical(|ui| {
                        ui.label(format!("Long holds (>{:.0} ms)", sticky_ms));
                        let color = if slow {
                            warn_color
                        } else {
                            egui::Color32::WHITE
                        };
                        ui.label(
                            egui::RichText::new(format!("{}", long_holds))
                                .size(20.0)
                                .color(color),
                        );
                    });
                    ui.add_space(30.0);
                    ui.vertical(|ui| {
                        ui.label("Avg Hold");
                        ui.label(egui::RichText::new(ms_or_dash(avg_hold, &holds)).size(20.0));
                    });
                    ui.add_space(30.0);
                    ui.vertical(|ui| {
                        ui.label("Max Hold");
                        let color = if slow {
                            warn_color
                        } else {
                            egui::Color32::WHITE
                        };
                        ui.label(
                            egui::RichText::new(ms_or_dash(max_hold, &holds))
                                .size(20.0)
                                .color(color),
                        );
                    });
                });
            });

        ui.label(egui::RichText::new(LOST_CLICKS_ELSEWHERE).weak());
        ui.add_space(10.0);

        // Verdict for the selected button
        let (title, color) = match verdict {
            StickyVerdict::HeldDown { .. } => ("Button held down", egui::Color32::YELLOW),
            StickyVerdict::HeldAtStop { .. } => ("Still held down at Stop", egui::Color32::YELLOW),
            StickyVerdict::NeedMoreClicks { .. } => ("Keep clicking", egui::Color32::LIGHT_GRAY),
            StickyVerdict::Holds(kind) if kind.is_problem() => (kind.title(), warn_color),
            StickyVerdict::Holds(kind) => (kind.title(), egui::Color32::WHITE),
            StickyVerdict::NoSlowReleases => ("No slow releases", egui::Color32::GREEN),
        };
        egui::Frame::dark_canvas(ui.style())
            .inner_margin(15.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.label(egui::RichText::new(title).size(18.0).strong().color(color));
                ui.add_space(5.0);
                ui.label(message);
            });

        ui.add_space(5.0);
        ui.label(egui::RichText::new(nothing_counted_note()).weak());

        // Capture real mouse button input
        if self.sticky_running {
            self.sticky.read(ctx, raw_events, has_bridge, rect);
        }
    }

    /// Set the mouse's DPI for the lift-off test. Until the user has
    /// confirmed it, 800 is assumed and the panel says so. Takes effect at
    /// the next Start.
    pub fn set_liftoff_dpi(&mut self, dpi: DpiSetting) {
        self.liftoff_dpi_setting = dpi;
    }

    /// The same, as edited on the lift-off page.
    pub fn liftoff_dpi_setting(&self) -> DpiSetting {
        self.liftoff_dpi_setting
    }

    fn start_liftoff(&mut self) {
        self.liftoff_dpi = liftoff::dpi_or_default(self.liftoff_dpi_setting.known());
        // The hand has just clicked Start: motion is judged only once the
        // mouse has been seen still.
        self.liftoff_detector = LiftDetector::new(self.liftoff_dpi.0).watching_from(0.0);
        self.liftoff_tally = LiftTally::default();
        self.liftoff_pending.clear();
        self.liftoff_lifts = 0;
        self.liftoff_epoch = Instant::now();
        self.liftoff_stopped_for_input = false;
        self.liftoff_running = true;
    }

    /// Seconds from the start of the run to `t`.
    fn liftoff_secs(&self, t: Instant) -> f64 {
        t.saturating_duration_since(self.liftoff_epoch)
            .as_secs_f64()
    }

    /// End the run from the keyboard; motion still under way is judged as
    /// it stands, as in the CLI test.
    fn stop_liftoff(&mut self) {
        self.stop_liftoff_at(Instant::now(), LiftoffStop::Key);
    }

    /// End the run at `now`. Clicking Stop moved the measured mouse: the
    /// motion under way, and any that ended within [`LIFTOFF_STOP_TRIP_S`],
    /// was that trip and is not judged. Motion cut off by the input
    /// changing is not judged either (as in the CLI test), and the page
    /// says the run was cut short.
    fn stop_liftoff_at(&mut self, now: Instant, by: LiftoffStop) {
        let open = self.liftoff_detector.flush();
        let pending = std::mem::take(&mut self.liftoff_pending);
        let dpi = self.liftoff_dpi.0;
        match by {
            LiftoffStop::Key => {
                for burst in pending.iter().chain(&open) {
                    self.liftoff_tally.record(burst, dpi);
                }
            }
            LiftoffStop::InputChanged => {
                for burst in &pending {
                    self.liftoff_tally.record(burst, dpi);
                }
                self.liftoff_stopped_for_input = true;
            }
            LiftoffStop::Button => {
                let trip_from = self.liftoff_secs(now) - LIFTOFF_STOP_TRIP_S;
                for burst in pending.iter().filter(|b| b.end_s < trip_from) {
                    self.liftoff_tally.record(burst, dpi);
                }
            }
        }
        self.liftoff_running = false;
    }

    fn reset_liftoff(&mut self) {
        self.liftoff_running = false;
        self.liftoff_stopped_for_input = false;
        self.liftoff_detector = LiftDetector::new(self.liftoff_dpi.0);
        self.liftoff_tally = LiftTally::default();
        self.liftoff_pending.clear();
        self.liftoff_lifts = 0;
    }

    /// Hold a finished burst back until it is [`LIFTOFF_STOP_TRIP_S`] old.
    fn record_liftoff(&mut self, burst: Option<Burst>) {
        self.liftoff_pending.extend(burst);
    }

    /// Feed raw motion reports (from the bridge) and advance to `now`. After
    /// reports the system dropped, part of a movement may be gone: it is
    /// not judged, and the detector starts over once the mouse is seen
    /// still again (as in the CLI test).
    fn feed_liftoff(&mut self, raw_events: &[RawInputEvent], now: Instant) {
        let epoch = self.liftoff_epoch;
        let secs = |t: Instant| t.duration_since(epoch).as_secs_f64();
        for event in raw_events {
            if event.timestamp < epoch {
                continue;
            }
            if event.lost_before {
                self.liftoff_detector =
                    LiftDetector::new(self.liftoff_dpi.0).watching_from(secs(event.timestamp));
            }
            if let RawInputKind::Move { dx, dy } = event.kind {
                let burst = self.liftoff_detector.feed(secs(event.timestamp), dx, dy);
                self.record_liftoff(burst);
            }
        }
        let now_s = secs(now.max(epoch));
        let burst = self.liftoff_detector.tick(now_s);
        self.record_liftoff(burst);
        // Bursts old enough that a Stop click now cannot be their trip.
        let pending = std::mem::take(&mut self.liftoff_pending);
        let (settled, recent): (Vec<Burst>, Vec<Burst>) = pending
            .into_iter()
            .partition(|b| b.end_s < now_s - LIFTOFF_STOP_TRIP_S);
        for burst in &settled {
            self.liftoff_tally.record(burst, self.liftoff_dpi.0);
        }
        self.liftoff_pending = recent;
    }

    /// The totals so far, with the bursts still held back counted in.
    fn liftoff_view(&self) -> LiftTally {
        let mut tally = self.liftoff_tally.clone();
        for burst in &self.liftoff_pending {
            tally.record(burst, self.liftoff_dpi.0);
        }
        tally
    }

    fn liftoff_verdict(&self) -> LiftVerdict {
        self.liftoff_view().test_verdict(self.liftoff_lifts)
    }

    /// Jumps measured at an assumed DPI: the counts are no distance (2 mm
    /// at 800 DPI is 0.5 mm at 3200, an ordinary set-down shift), so they
    /// are only possible jumps, as in the CLI test and Auto Diagnostics.
    fn liftoff_jumps_dpi_unknown(&self) -> bool {
        self.liftoff_dpi.1 && self.liftoff_verdict() == LiftVerdict::Jumps
    }

    /// The verdict as shown and exported.
    fn liftoff_verdict_label(&self) -> &'static str {
        if self.liftoff_jumps_dpi_unknown() {
            "Possible jumps - DPI not set"
        } else {
            self.liftoff_verdict().label()
        }
    }

    /// What the status cell shows.
    fn liftoff_status(&self) -> &'static str {
        if !self.liftoff_running {
            return "Stopped";
        }
        match self.liftoff_detector.state() {
            LiftState::Settling => "Waiting for the mouse to be still",
            LiftState::Still => "Still",
            LiftState::Moving => "Moving",
        }
    }

    pub fn ui_liftoff(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        // Input first, before any button is drawn: SPACE is consumed so it
        // cannot "click" a focused button such as Stop. Enter or Esc stop the
        // test without moving the mouse, so the last lift still counts.
        if self.liftoff_running {
            if has_bridge {
                let stop_key = ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                        | i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                });
                self.liftoff_lifts += take_space_presses(ctx);
                self.feed_liftoff(raw_events, Instant::now());
                if stop_key {
                    self.stop_liftoff();
                }
            } else {
                // The measured mouse went away: keep what was measured.
                self.stop_liftoff_at(Instant::now(), LiftoffStop::InputChanged);
            }
        }

        let (dpi, dpi_assumed) = if self.liftoff_running || self.has_liftoff_data() {
            self.liftoff_dpi
        } else {
            liftoff::dpi_or_default(self.liftoff_dpi_setting.known())
        };

        ui.heading("Lift-Off Jump Test");
        ui.add_space(5.0);
        ui.label("Detects cursor jumps when the mouse is lifted or set down.");
        if !has_bridge {
            ui.add_space(5.0);
            raw_input_required_notice(
                ui,
                "A lift-off jump (sensor counts summed over the first 100 ms of motion)",
            );
        }
        if self.liftoff_stopped_for_input {
            ui.add_space(5.0);
            input_lost_notice(ui);
        }
        ui.add_space(10.0);
        if !self.liftoff_running {
            self.liftoff_dpi_setting.ui(ui);
        }
        if self.liftoff_running || self.has_liftoff_data() {
            let next = liftoff::dpi_or_default(self.liftoff_dpi_setting.known());
            ui.label(
                egui::RichText::new(format!(
                    "The distances below use {}{:.0} DPI.{}",
                    if dpi_assumed { "an assumed " } else { "" },
                    dpi,
                    if next == (dpi, dpi_assumed) {
                        ""
                    } else {
                        " Press Start to repeat the test with the value above."
                    }
                ))
                .weak(),
            );
        }
        ui.add_space(10.0);

        // Controls
        ui.horizontal(|ui| {
            if self.liftoff_running {
                if ui.button("Stop").clicked() {
                    self.stop_liftoff_at(Instant::now(), LiftoffStop::Button);
                }
            } else if ui
                .add_enabled(has_bridge, egui::Button::new("Start"))
                .clicked()
            {
                self.start_liftoff();
            }

            if clear_button(ui, "Reset") {
                self.reset_liftoff();
            }
        });

        ui.add_space(20.0);

        // Stats
        let tally = &self.liftoff_view();
        let jumps = tally.jumps.len();
        let possible = tally.possible.len();
        egui::Frame::dark_canvas(ui.style())
            .inner_margin(20.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label("Lifts (SPACE)");
                        ui.label(
                            egui::RichText::new(format!("{} / {}", self.liftoff_lifts, MIN_LIFTS))
                                .size(20.0),
                        );
                    });
                    ui.add_space(40.0);
                    ui.vertical(|ui| {
                        ui.label("Jumps Detected");
                        let color = match (jumps, jumps + possible) {
                            (_, 0) => egui::Color32::WHITE,
                            (0 | 1, _) => egui::Color32::YELLOW,
                            _ if self.liftoff_jumps_dpi_unknown() => egui::Color32::YELLOW,
                            _ => egui::Color32::RED,
                        };
                        ui.label(
                            egui::RichText::new(format!("{}", jumps))
                                .size(24.0)
                                .color(color),
                        );
                        if possible > 0 {
                            ui.label(
                                egui::RichText::new(format!("+{} possible", possible))
                                    .color(egui::Color32::YELLOW),
                            );
                        }
                    });
                    ui.add_space(40.0);
                    ui.vertical(|ui| {
                        ui.label("Largest lift/set-down");
                        ui.label(
                            egui::RichText::new(format!(
                                "{:.1} mm",
                                counts_to_mm(tally.largest_counts, dpi)
                            ))
                            .size(20.0),
                        );
                    });
                    ui.add_space(40.0);
                    ui.vertical(|ui| {
                        ui.label("Slides ignored");
                        ui.label(egui::RichText::new(format!("{}", tally.slides)).size(20.0));
                        if tally.nudges > 0 {
                            ui.label(
                                egui::RichText::new(format!("+{} hand nudges", tally.nudges))
                                    .weak(),
                            );
                        }
                    });
                    ui.add_space(40.0);
                    ui.vertical(|ui| {
                        ui.label("Status");
                        // The long "waiting" text in a smaller size
                        let settling = self.liftoff_running
                            && self.liftoff_detector.state() == LiftState::Settling;
                        let size = if settling { 14.0 } else { 20.0 };
                        ui.label(egui::RichText::new(self.liftoff_status()).size(size));
                    });
                });
            });

        ui.add_space(10.0);

        // Verdict: the same rule as the CLI test
        if self.liftoff_running || self.has_liftoff_data() {
            let dpi_unknown = self.liftoff_jumps_dpi_unknown();
            let (title, color, message) = match self.liftoff_verdict() {
                LiftVerdict::Jumps if dpi_unknown => (
                    "Possible jumps - DPI not set",
                    egui::Color32::YELLOW,
                    format!(
                        "{} jumps, measured at an assumed {:.0} DPI. If the mouse is set to {:.0} DPI or lower, the cursor jumps when it is lifted or set down: lower the lift-off distance (LOD). At a higher DPI the same counts are a shorter distance and may be ordinary set-down shifts: set the mouse's DPI above and repeat the test.",
                        jumps + possible,
                        dpi,
                        dpi
                    ),
                ),
                LiftVerdict::Jumps => (
                    "Cursor jumps on lift",
                    egui::Color32::RED,
                    "The cursor jumps when the mouse is lifted or set down, too abruptly for the hand to have moved it. Lower the lift-off distance (LOD) in the mouse software, or try a plainer surface.".to_string(),
                ),
                LiftVerdict::PossibleJumps => (
                    "Possible jumps",
                    egui::Color32::YELLOW,
                    format!(
                        "{} movements carried the cursor more than {:.1} mm, but the hand could have made them: {}. Set the mouse straight down without sliding it and repeat the test: if they come back, the lift-off distance (LOD) is likely too high.",
                        jumps + possible,
                        JUMP_THRESHOLD_MM,
                        tally.why_possible()
                    ),
                ),
                LiftVerdict::OneJump => (
                    "One jump",
                    egui::Color32::YELLOW,
                    "A single jump is often the hand sliding the mouse on set-down. Repeat the test: a second jump points to a high lift-off distance.".to_string(),
                ),
                LiftVerdict::TooFewLifts => (
                    "Not enough lifts yet",
                    egui::Color32::LIGHT_GRAY,
                    format!(
                        "No jumps so far, but only {} lift(s) recorded. Lift and set down the mouse at least {} times, pressing SPACE after each: a clean lift moves nothing, so the lifts must be counted.",
                        self.liftoff_lifts, MIN_LIFTS
                    ),
                ),
                LiftVerdict::MovedInLifts => (
                    "Inconclusive - the cursor moved during the lifts",
                    egui::Color32::YELLOW,
                    format!(
                        "The cursor moved smoothly {} time(s) in {} lifts. Either the mouse was slid on the pad, or its sensor keeps tracking in the air (lift-off distance too high). Lift it straight up at least 1 cm, keep it still between lifts and repeat: if the cursor still moves, lower the lift-off distance.",
                        tally.hand_movements(),
                        self.liftoff_lifts
                    ),
                ),
                LiftVerdict::Clean => (
                    "No jumps",
                    egui::Color32::GREEN,
                    format!(
                        "No jumps in {} lifts. Lift-off behaviour appears normal.{}",
                        self.liftoff_lifts,
                        if dpi_assumed {
                            format!(
                                " This assumes {:.0} DPI: at a lower setting, larger jumps than {:.1} mm could have passed.",
                                dpi, JUMP_THRESHOLD_MM
                            )
                        } else {
                            String::new()
                        }
                    ),
                ),
            };
            egui::Frame::dark_canvas(ui.style())
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(title).size(18.0).strong().color(color));
                    ui.add_space(5.0);
                    ui.label(message);
                    if dpi_assumed && jumps + possible > 0 && !dpi_unknown {
                        // At a higher DPI the same counts are a shorter
                        // distance: 2 mm at 800 DPI is 0.5 mm at 3200.
                        ui.add_space(5.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "These distances assume {:.0} DPI. If your mouse is set higher, the jumps are shorter than shown and may be ordinary set-down shifts: set its DPI above and repeat the test.",
                                dpi
                            ))
                            .color(egui::Color32::YELLOW),
                        );
                    }
                    if tally.slides > 0 {
                        ui.add_space(5.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "{} longer movement(s) were treated as sliding and not judged. If the mouse was in the air at those moments, the sensor is tracking while lifted (lift-off distance too high).",
                                tally.slides
                            ))
                            .weak(),
                        );
                    }
                    if tally.nudges > 0 {
                        ui.add_space(5.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "{} movement(s) sped up and slowed down smoothly, as the hand moves the mouse, and were not judged.",
                                tally.nudges
                            ))
                            .weak(),
                        );
                    }
                });
            ui.add_space(10.0);
        }

        // Jump history
        if tally.jump_sized_count() > 0 {
            egui::Frame::dark_canvas(ui.style())
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new("Jump History").strong());
                    ui.horizontal(|ui| {
                        ui.label(format!(
                            "Average: {:.1} mm",
                            counts_to_mm(tally.avg_jump_counts(), dpi)
                        ));
                        ui.add_space(20.0);
                        ui.label(format!(
                            "Max: {:.1} mm",
                            counts_to_mm(tally.max_jump_counts(), dpi)
                        ));
                    });
                    ui.collapsing("All jumps", |ui| {
                        let all = tally
                            .jumps
                            .iter()
                            .map(|j| (j, "too abrupt for a hand"))
                            .chain(
                                tally
                                    .possible
                                    .iter()
                                    .map(|j| (j, "possible: could also be the hand")),
                            );
                        for (i, (jump, kind)) in all.enumerate() {
                            ui.label(format!(
                                "#{}: {:.1} mm (dx {:+}, dy {:+} counts) within {:.0} ms - {}",
                                i + 1,
                                counts_to_mm(jump.peak_counts, dpi),
                                jump.peak_dx,
                                jump.peak_dy,
                                jump.peak_ms,
                                kind
                            ));
                        }
                    });
                });

            ui.add_space(10.0);
        }

        // Instructions
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .inner_margin(15.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Instructions").strong());
                ui.label("1. Rest the mouse on the pad and click Start, then keep it still");
                ui.label("2. Lift it straight up about 1 cm, hold it there a moment, then set it straight back down - try not to slide it");
                ui.label("3. Press SPACE (with your other hand) after each lift and set-down, so the test knows how many lifts you made");
                ui.label(format!(
                    "4. Wait about a second and repeat - at least {} times - then press Enter (or click Stop)",
                    MIN_LIFTS
                ));
                ui.label(
                    egui::RichText::new(format!(
                        "Enter or Esc stop the test without moving the mouse. Clicking Stop does move it, so motion in the last {:.1} s before the click is taken as the trip to the button and not judged.",
                        LIFTOFF_STOP_TRIP_S
                    ))
                    .weak(),
                );
                ui.add_space(5.0);
                ui.label(
                    egui::RichText::new(format!(
                        "Jump-sized: motion that starts from stillness and carries the cursor more than {:.1} mm ({:.0} counts at {:.0} DPI) within {:.0} ms. Longer sliding movements are not judged, nor are movements that speed up and slow down smoothly as the hand moves the mouse. One that starts and stops too abruptly for a hand is a jump; one that could also be the hand (for example the mouse landing while it still slid sideways) is a possible jump.",
                        JUMP_THRESHOLD_MM,
                        mm_to_counts(JUMP_THRESHOLD_MM, dpi),
                        dpi,
                        JUMP_WINDOW_MS
                    ))
                    .weak(),
                );
            });
    }

    fn has_liftoff_data(&self) -> bool {
        self.liftoff_lifts > 0 || self.liftoff_tally.bursts() + self.liftoff_pending.len() > 0
    }

    pub fn export_response(&self) -> Option<ClickResponseExport> {
        let log = &self.response.log;
        if log.buttons().all(|b| log.clicks(b) == 0) {
            return None;
        }
        let export = |button: MouseButton| {
            let counts = log.counts(button);
            let hold_times = log.holds_ms(button);
            let (avg_hold_ms, max_hold_ms) = avg_and_max(&hold_times);
            let rates = log.click_rates(button);
            ClickButtonExport {
                button: button.name().to_string(),
                click_count: counts.clicks,
                bounces: counts.bounces,
                cps: log.clicks_in_last_second(button, self.response_now) as f64,
                best_cps: rates.map(|(best, _)| best),
                avg_cps: rates.map(|(_, avg)| avg),
                avg_hold_ms,
                min_hold_ms: min_or_zero(hold_times.iter().copied()),
                max_hold_ms,
                hold_times,
                click_intervals_ms: log.intervals_ms(button),
                lost_clicks: log.rhythm(button).summary(),
                rhythm: log.rhythm(button),
            }
        };
        Some(ClickResponseExport {
            hold_timing: if self.response_raw {
                "device"
            } else {
                "display frame"
            }
            .to_string(),
            left: export(MouseButton::Left),
            right: export(MouseButton::Right),
            others: beyond_left_and_right(&self.response).map(export).collect(),
        })
    }

    pub fn export_sticky(&self) -> Option<ClickStickyExport> {
        let log = &self.sticky.log;
        let held_at_stop = |button| match self.sticky_verdict(button).0 {
            StickyVerdict::HeldAtStop { held_ms } => Some(held_ms),
            _ => None,
        };
        if log
            .buttons()
            .all(|b| log.clicks(b) == 0 && held_at_stop(b).is_none())
        {
            return None;
        }
        let cfg = DiagConfig::default();
        let export = |button: MouseButton| {
            let hold_times = log.holds_ms(button);
            let (avg_hold_ms, max_hold_ms) = avg_and_max(&hold_times);
            let long = hold_times
                .iter()
                .filter(|&&h| h > cfg.sticky_threshold_ms)
                .count();
            StickyButtonExport {
                button: button.name().to_string(),
                click_count: log.clicks(button),
                sticky_count: long,
                long_hold_count: long,
                held_at_stop_ms: held_at_stop(button),
                verdict: self.sticky_verdict(button).0.summary(),
                avg_hold_ms,
                max_hold_ms,
                hold_times,
            }
        };
        Some(ClickStickyExport {
            long_hold_threshold_ms: cfg.sticky_threshold_ms,
            left: export(MouseButton::Left),
            right: export(MouseButton::Right),
            others: beyond_left_and_right(&self.sticky).map(export).collect(),
        })
    }

    pub fn export_liftoff(&self) -> Option<LiftOffExport> {
        if !self.has_liftoff_data() {
            return None;
        }
        let (dpi, dpi_assumed) = self.liftoff_dpi;
        let tally = &self.liftoff_view();
        // Jumps, then possible jumps (counted apart, as on the page)
        let counts: Vec<f64> = tally.jump_sized().map(|j| j.peak_counts).collect();
        Some(LiftOffExport {
            jump_count: tally.jumps.len(),
            possible_jumps: tally.possible.len(),
            hand_movements_ignored: tally.nudges,
            avg_distance_px: tally.avg_jump_counts(),
            max_distance_px: tally.max_jump_counts(),
            jump_distances_mm: counts.iter().map(|&c| counts_to_mm(c, dpi)).collect(),
            jump_distances: counts,
            max_distance_mm: counts_to_mm(tally.max_jump_counts(), dpi),
            lifts_recorded: self.liftoff_lifts,
            slides_ignored: tally.slides,
            dpi,
            dpi_assumed,
            jump_threshold_mm: JUMP_THRESHOLD_MM,
            verdict: self.liftoff_verdict_label().to_string(),
        })
    }
}

/// SPACE presses this frame (key repeat ignored). Every SPACE event is
/// consumed, so it cannot activate a focused button.
fn take_space_presses(ctx: &egui::Context) -> usize {
    ctx.input_mut(|i| {
        let mut presses = 0;
        i.events.retain(|e| match e {
            egui::Event::Key {
                key: egui::Key::Space,
                pressed,
                repeat,
                ..
            } => {
                presses += usize::from(*pressed && !*repeat);
                false
            }
            _ => true,
        });
        presses
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_bridge::RawButton;
    use std::time::Duration;
    use MouseButton::{Left, Right};

    /// Pointer positions inside and outside (on the heading) the
    /// stickiness test area, in a 1280x900 window.
    const IN_TEST_AREA: egui::Pos2 = egui::pos2(400.0, 230.0);
    const ON_HEADING: egui::Pos2 = egui::pos2(60.0, 10.0);

    /// One frame of the stickiness panel with the pointer at `pointer`,
    /// fed `events` through the raw-input path.
    fn sticky_frame(panel: &mut ClickPanel, pointer: egui::Pos2, events: &[RawInputEvent]) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            events: vec![egui::Event::PointerMoved(pointer)],
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            panel.ui_sticky(ui, &ctx, events, true);
        });
    }

    /// Raw left press/release pairs with the given hold times (ms), 300 ms
    /// apart.
    fn left_clicks(holds_ms: &[u64]) -> Vec<RawInputEvent> {
        clicks_of(RawButton::Left, Instant::now(), holds_ms)
    }

    /// The same for any button, starting at `t`.
    fn clicks_of(button: RawButton, mut t: Instant, holds_ms: &[u64]) -> Vec<RawInputEvent> {
        let mut events = Vec::new();
        for &hold in holds_ms {
            events.push(RawInputEvent {
                kind: RawInputKind::ButtonPress(button),
                timestamp: t,
                lost_before: false,
            });
            events.push(RawInputEvent {
                kind: RawInputKind::ButtonRelease(button),
                timestamp: t + Duration::from_millis(hold),
                lost_before: false,
            });
            t += Duration::from_millis(hold + 300);
        }
        events
    }

    /// Run the stickiness panel over left clicks in the test area with the
    /// given hold times (ms), through the raw-input path.
    fn sticky_panel_with_holds(holds_ms: &[u64]) -> ClickPanel {
        let mut panel = ClickPanel::new();
        panel.reset_sticky(true, true);
        sticky_frame(&mut panel, IN_TEST_AREA, &left_clicks(holds_ms));
        panel
    }

    /// One frame of the Click Test panel with the pointer at `pointer`,
    /// `raw` events through the raw-input path when `has_bridge`, and
    /// `pointer_events` as the window system's input.
    fn response_frame(
        panel: &mut ClickPanel,
        pointer: egui::Pos2,
        raw: &[RawInputEvent],
        pointer_events: Vec<egui::Event>,
        has_bridge: bool,
    ) {
        let ctx = egui::Context::default();
        let mut events = vec![egui::Event::PointerMoved(pointer)];
        events.extend(pointer_events);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            panel.ui_response(ui, &ctx, raw, has_bridge);
        });
    }

    #[test]
    fn click_test_counts_only_presses_in_its_box() {
        // A press on the heading (the sidebar, Stop) whose release comes
        // with a later click in the box must not become a long hold
        let mut panel = ClickPanel::new();
        panel.start_response_for_test();
        let events = left_clicks(&[30_000]);
        response_frame(&mut panel, ON_HEADING, &events[..1], vec![], true);
        assert!(!panel.response.is_down(Left));
        response_frame(&mut panel, IN_TEST_AREA, &events[1..], vec![], true);
        assert!(panel.export_response().is_none());
        // Clicks in the box count
        response_frame(
            &mut panel,
            IN_TEST_AREA,
            &left_clicks(&[90, 80]),
            vec![],
            true,
        );
        let left = panel.export_response().unwrap().left;
        assert_eq!(left.click_count, 2);
        assert_eq!(left.hold_times.len(), 2);
    }

    #[test]
    fn missing_beats_are_shown_and_exported() {
        // A click every 400 ms; the 15th and the 33rd never arrive
        let t = Instant::now();
        let beat = |i: u64| clicks_of(RawButton::Left, t + Duration::from_millis(400 * i), &[85]);
        let events = |lost: [u64; 2]| -> Vec<RawInputEvent> {
            (0..62)
                .filter(|i| !lost.contains(i))
                .flat_map(beat)
                .collect()
        };
        let run = |events: &[RawInputEvent]| {
            let mut panel = ClickPanel::new();
            panel.start_response_for_test();
            response_frame(&mut panel, IN_TEST_AREA, events, vec![], true);
            panel
        };
        let left = run(&events([14, 32])).export_response().unwrap().left;
        assert_eq!(left.click_count, 60);
        assert_eq!(
            left.lost_clicks,
            "2 clicks may be missing, after click 14 and 31"
        );
        assert_eq!(left.rhythm.missing_after, [14, 31]);
        assert_eq!(left.click_intervals_ms.len(), 59);
        assert_eq!(left.click_intervals_ms[13..15], [Some(800.0), Some(400.0)]);

        // The same clicks, made beside the box: nothing is lost there
        let mut panel = ClickPanel::new();
        panel.start_response_for_test();
        let all = events([99, 99]);
        for (from, to, pointer) in [
            (0, 28, IN_TEST_AREA),
            (28, 30, ON_HEADING),
            (30, 64, IN_TEST_AREA),
            (64, 66, ON_HEADING),
            (66, 124, IN_TEST_AREA),
        ] {
            response_frame(&mut panel, pointer, &all[from..to], vec![], true);
        }
        let left = panel.export_response().unwrap().left;
        assert_eq!(left.click_count, 60);
        assert_eq!(left.lost_clicks, "None seen (every beat has its click)");
        assert_eq!(left.click_intervals_ms[13], None);
    }

    #[test]
    fn click_rates_are_kept_after_stop() {
        // 8 clicks a second for 2 s, then a pause before Stop
        let mut panel = ClickPanel::new();
        panel.start_response_for_test();
        let t = Instant::now();
        let events: Vec<RawInputEvent> = (0..16)
            .flat_map(|i| clicks_of(RawButton::Left, t + Duration::from_millis(125 * i), &[60]))
            .collect();
        response_frame(&mut panel, IN_TEST_AREA, &events, vec![], true);
        panel.response_running = false;
        panel.response_now = 10.0;
        let left = panel.export_response().unwrap().left;
        assert_eq!(left.cps, 0.0);
        assert_eq!(left.best_cps, Some(8.0));
        assert!((left.avg_cps.unwrap() - 8.0).abs() < 0.01);
        // A single click has no rate
        let mut panel = ClickPanel::new();
        panel.start_response_for_test();
        response_frame(&mut panel, IN_TEST_AREA, &left_clicks(&[90]), vec![], true);
        assert_eq!(panel.export_response().unwrap().left.best_cps, None);
    }

    #[test]
    fn every_button_is_recorded_and_bounces_are_no_clicks() {
        let mut panel = ClickPanel::new();
        panel.start_response_for_test();
        let t = Instant::now();
        let at = |ms: u64| t + Duration::from_millis(ms);
        let mut events = clicks_of(RawButton::Middle, at(0), &[90, 95, 90]);
        events.extend(clicks_of(RawButton::Other(6), at(2000), &[80]));
        // One right click split in two
        events.extend(clicks_of(RawButton::Right, at(3000), &[90]));
        events.extend(clicks_of(RawButton::Right, at(3098), &[4]));
        response_frame(&mut panel, IN_TEST_AREA, &events, vec![], true);
        let export = panel.export_response().unwrap();
        assert_eq!(export.left.click_count, 0);
        assert_eq!((export.right.click_count, export.right.bounces), (1, 1));
        let others: Vec<(&str, usize)> = export
            .others
            .iter()
            .map(|b| (b.button.as_str(), b.click_count))
            .collect();
        assert_eq!(others, [("middle", 3), ("forward", 1)]);
    }

    #[test]
    fn click_test_stops_when_the_input_source_changes() {
        // A raw run whose mouse is unplugged: its frame-timed clicks must
        // not join holds the export calls device-timed
        let mut panel = ClickPanel::new();
        panel.start_response_for_test();
        response_frame(&mut panel, IN_TEST_AREA, &left_clicks(&[90]), vec![], true);
        assert_eq!(panel.export_response().unwrap().left.click_count, 1);
        let button = |pressed| egui::Event::PointerButton {
            pos: IN_TEST_AREA,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        response_frame(
            &mut panel,
            IN_TEST_AREA,
            &[],
            vec![button(true), button(false)],
            false,
        );
        assert!(!panel.response_running);
        let export = panel.export_response().unwrap();
        assert_eq!(export.left.click_count, 1);
        assert_eq!(export.hold_timing, "device");
    }

    #[test]
    fn framework_clicks_within_one_frame_are_counted() {
        // A fast click: press and release reach egui in the same frame
        let mut panel = ClickPanel::new();
        panel.reset_response(true, false);
        let button = |pressed| egui::Event::PointerButton {
            pos: IN_TEST_AREA,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        response_frame(
            &mut panel,
            IN_TEST_AREA,
            &[],
            vec![button(true), button(false)],
            false,
        );
        assert!(!panel.response.is_down(Left));
        let export = panel.export_response().unwrap();
        assert_eq!(export.left.click_count, 1);
        assert_eq!(export.hold_timing, "display frame");

        // The same in the stickiness panel
        let mut panel = ClickPanel::new();
        panel.reset_sticky(true, false);
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            events: vec![
                egui::Event::PointerMoved(IN_TEST_AREA),
                button(true),
                button(false),
            ],
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            panel.ui_sticky(ui, &ctx, &[], false);
        });
        assert_eq!(panel.sticky.log.holds_ms(Left).len(), 1);
    }

    #[test]
    fn clicks_outside_the_test_area_are_not_holds() {
        // Raw input sees every click. A press on the sidebar or the Stop
        // button whose release arrives after leaving the panel (5 s later)
        // must not become a 5 s hold or a button left held down.
        let mut panel = ClickPanel::new();
        panel.reset_sticky(true, true);
        let events = left_clicks(&[5000]);
        sticky_frame(&mut panel, ON_HEADING, &events[..1]);
        assert!(!panel.sticky.is_down(Left));
        sticky_frame(&mut panel, IN_TEST_AREA, &events[1..]);
        assert!(panel.export_sticky().is_none());
    }

    #[test]
    fn deliberate_clicks_are_not_sticky() {
        // A person clicking deliberately holds ~80-150 ms
        let panel = sticky_panel_with_holds(&[90, 110, 150, 120, 100, 140, 95, 130, 105, 115]);
        let export = panel.export_sticky().unwrap();
        assert_eq!(export.left.click_count, 10);
        assert_eq!(export.left.sticky_count, 0);
        assert_eq!(export.left.verdict, "No slow releases");
        assert_eq!(export.right.verdict, "Inconclusive: fewer than 10 clicks");
        assert_eq!(panel.sticky_verdict(Left).0, StickyVerdict::NoSlowReleases);
    }

    #[test]
    fn switch_releasing_late_is_flagged() {
        // Normal finger holds, but the switch keeps 3 of them closed 250+ ms longer
        let panel = sticky_panel_with_holds(&[90, 380, 110, 420, 100, 350, 120]);
        let export = panel.export_sticky().unwrap();
        assert_eq!(export.left.sticky_count, 3);
        assert_eq!(export.left.long_hold_count, 3);
        assert_eq!(export.left.verdict, "Slow or sticky releases");
        assert_eq!(export.long_hold_threshold_ms, 250.0);
        let (verdict, message) = panel.sticky_verdict(Left);
        assert_eq!(verdict, StickyVerdict::Holds(HoldKind::Late));
        assert!(message.contains("left 3 of 7"), "{}", message);
    }

    #[test]
    fn an_uneven_clicker_is_not_called_sticky() {
        // 80 to 420 ms with every length in between
        let holds: Vec<u64> = (0..23)
            .map(|i| (80.0 * 5.25f64.powf((i * 7 % 23) as f64 / 22.0)) as u64)
            .collect();
        let panel = sticky_panel_with_holds(&holds);
        assert_eq!(
            panel.export_sticky().unwrap().left.verdict,
            "Long clicks, most likely how you click"
        );
    }

    #[test]
    fn a_slow_clicker_is_not_called_sticky() {
        let panel = sticky_panel_with_holds(&[280, 240, 310, 330, 260, 300, 290, 270, 350, 255]);
        let export = panel.export_sticky().unwrap();
        assert_eq!(export.left.long_hold_count, 9);
        assert_eq!(
            export.left.verdict,
            "Long clicks, most likely how you click"
        );
    }

    #[test]
    fn releases_restored_after_dropped_reports_are_not_slow_releases() {
        // The kernel dropped two releases while the reader fell behind; they
        // were restored after the gap with the time of the drop, 400 ms
        // after their press
        let mut events = left_clicks(&[400, 100, 400, 100, 100, 100]);
        for release in [1, 5] {
            events[release].lost_before = true;
        }
        let mut panel = ClickPanel::new();
        panel.reset_sticky(true, true);
        sticky_frame(&mut panel, IN_TEST_AREA, &events);
        let left = panel.export_sticky().unwrap().left;
        assert_eq!(left.long_hold_count, 0);
        assert_eq!(left.hold_times.len(), 4);
        // Unmarked, they read as a switch releasing late
        let panel = sticky_panel_with_holds(&[400, 100, 400, 100, 100, 100]);
        assert_eq!(panel.export_sticky().unwrap().left.long_hold_count, 2);
    }

    #[test]
    fn one_long_click_is_not_called_sticky() {
        let mut holds = [110; 12];
        holds[2] = 400;
        let panel = sticky_panel_with_holds(&holds);
        assert_eq!(
            panel.sticky_verdict(Left).0,
            StickyVerdict::Holds(HoldKind::OneLong)
        );
        // The export says the same, not "1 sticky click"
        let export = panel.export_sticky().unwrap();
        assert_eq!(export.left.long_hold_count, 1);
        assert_eq!(
            export.left.verdict,
            "One long click, usually the hand, not the switch"
        );
        // Just under the threshold is still a normal click
        holds[2] = 249;
        holds[3] = 249;
        let panel = sticky_panel_with_holds(&holds);
        assert_eq!(panel.sticky_verdict(Left).0, StickyVerdict::NoSlowReleases);
    }

    #[test]
    fn too_few_clicks_are_inconclusive() {
        let need = StickyVerdict::NeedMoreClicks { need: 10 };
        let panel = sticky_panel_with_holds(&[400, 500]);
        assert_eq!(panel.sticky_verdict(Left).0, need);
        assert_eq!(panel.sticky_verdict(Right).0, need);
    }

    #[test]
    fn button_down_past_the_stuck_threshold_is_reported() {
        // Pressed `ms` ago and not released since
        let pressed_for = |ms: f64| {
            let mut panel = sticky_panel_with_holds(&[100; 12]);
            let since = panel.sticky.secs(Instant::now()) - ms / 1000.0;
            panel.sticky.log.press(since, Right);
            panel
        };
        let mut panel = pressed_for(1500.0);
        assert!(matches!(
            panel.sticky_verdict(Right).0,
            StickyVerdict::HeldDown { held_ms } if (1500.0..3000.0).contains(&held_ms)
        ));
        // Stop does not turn it into a pass
        panel.sticky_running = false;
        panel.sticky_stopped_at = Some(panel.sticky.secs(Instant::now()));
        let export = panel.export_sticky().unwrap();
        assert!(export.right.held_at_stop_ms.unwrap() >= 1500.0);
        assert!(export
            .right
            .verdict
            .starts_with("Still held down at Stop after "));
        assert_eq!(export.left.held_at_stop_ms, None);
        // Nor does a new run keep it
        panel.reset_sticky(true, true);
        assert!(panel.export_sticky().is_none());

        // A press in progress that is not yet long says nothing
        let panel = pressed_for(400.0);
        assert!(matches!(
            panel.sticky_verdict(Right).0,
            StickyVerdict::NeedMoreClicks { .. }
        ));
        // Neither does one whose release was missed with the mouse gone
        let mut panel = pressed_for(5000.0);
        panel.input_changed();
        assert!(!panel.sticky_running);
        assert_eq!(panel.export_sticky().unwrap().right.held_at_stop_ms, None);
    }

    /// One frame of the lift-off panel with raw `events`. With `space`,
    /// SPACE is pressed, held long enough to auto-repeat, and released.
    fn liftoff_frame(
        panel: &mut ClickPanel,
        events: &[RawInputEvent],
        space: bool,
        has_bridge: bool,
    ) {
        let ctx = egui::Context::default();
        let key = |pressed, repeat| egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed,
            repeat,
            modifiers: egui::Modifiers::NONE,
        };
        let keys = if space {
            vec![key(true, false), key(true, true), key(false, false)]
        } else {
            Vec::new()
        };
        let input = egui::RawInput {
            events: keys,
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            panel.ui_liftoff(ui, &ctx, events, has_bridge);
        });
    }

    /// `n` raw motion reports of `(dx, dy)`, `every_ms` apart, starting
    /// `at_ms` after `start`.
    fn reports(
        start: Instant,
        at_ms: u64,
        n: usize,
        every_ms: u64,
        dx: i32,
        dy: i32,
    ) -> Vec<RawInputEvent> {
        (0..n as u64)
            .map(|i| RawInputEvent {
                kind: RawInputKind::Move { dx, dy },
                timestamp: start + Duration::from_millis(at_ms + i * every_ms),
                lost_before: false,
            })
            .collect()
    }

    #[test]
    fn liftoff_finds_jumps_spread_over_many_reports() {
        // Two set-down jumps of 200 counts (6.4 mm at 800 DPI), each sent
        // at 1000 Hz as 10 counts per report: no single report is large.
        let mut panel = ClickPanel::new();
        panel.start_liftoff();
        let t0 = panel.liftoff_epoch;
        let mut events = reports(t0, 500, 20, 1, 10, 0);
        events.extend(reports(t0, 1500, 20, 1, 0, -10));
        liftoff_frame(&mut panel, &events, true, true);
        // Frames go on until the second set-down has been still a while.
        panel.feed_liftoff(&[], t0 + Duration::from_millis(3000));
        panel.stop_liftoff();
        assert_eq!(panel.liftoff_tally.jumps.len(), 2);
        assert_eq!(panel.liftoff_verdict(), LiftVerdict::Jumps);
        let export = panel.export_liftoff().unwrap();
        assert_eq!(export.jump_count, 2);
        assert!((export.max_distance_mm - 6.35).abs() < 0.01);
        // At an assumed DPI the counts are no distance: on a 3200 DPI mouse
        // these are 1.6 mm, an ordinary set-down shift (as in the CLI test
        // and Auto Diagnostics)
        assert!(export.dpi_assumed);
        assert_eq!(export.verdict, "Possible jumps - DPI not set");

        // With the DPI confirmed: jumps
        let mut panel = ClickPanel::new();
        panel.set_liftoff_dpi(DpiSetting::given(800));
        panel.start_liftoff();
        let t0 = panel.liftoff_epoch;
        let mut events = reports(t0, 500, 20, 1, 10, 0);
        events.extend(reports(t0, 1500, 20, 1, 0, -10));
        liftoff_frame(&mut panel, &events, true, true);
        panel.feed_liftoff(&[], t0 + Duration::from_millis(3000));
        panel.stop_liftoff();
        let export = panel.export_liftoff().unwrap();
        assert!(!export.dpi_assumed);
        assert_eq!(export.verdict, "Cursor jumps on lift");
    }

    #[test]
    fn liftoff_does_not_judge_motion_cut_by_dropped_reports() {
        // A set-down jump of 200 counts at 1000 Hz, part of which the system
        // dropped while the reader fell behind: what is left is not judged
        for marked in [true, false] {
            let mut panel = ClickPanel::new();
            panel.start_liftoff();
            let t0 = panel.liftoff_epoch;
            let mut events = reports(t0, 500, 20, 1, 10, 0);
            events[10].lost_before = marked;
            liftoff_frame(&mut panel, &events, true, true);
            panel.feed_liftoff(&[], t0 + Duration::from_millis(3000));
            panel.stop_liftoff();
            let jumps = panel.liftoff_view().jump_sized_count();
            assert_eq!(jumps, usize::from(!marked), "marked: {}", marked);
        }
    }

    #[test]
    fn liftoff_does_not_judge_motion_cut_off_by_an_input_change() {
        // A burst still under way (7 ms of a sideways slide) when the
        // receiver drops out: the CLI does not judge it either
        for input_lost in [true, false] {
            let mut panel = ClickPanel::new();
            panel.start_liftoff();
            let t0 = panel.liftoff_epoch;
            panel.feed_liftoff(
                &reports(t0, 500, 7, 1, 30, 0),
                t0 + Duration::from_millis(507),
            );
            if input_lost {
                panel.input_changed();
            } else {
                panel.stop_liftoff();
            }
            assert!(!panel.liftoff_running);
            let judged = panel.liftoff_view().jump_sized_count();
            assert_eq!(judged, usize::from(!input_lost), "lost: {}", input_lost);
            // ... and the page says the run was cut short until the next Start
            assert_eq!(panel.liftoff_stopped_for_input, input_lost);
        }
        let mut panel = ClickPanel::new();
        panel.start_liftoff();
        liftoff_frame(&mut panel, &[], false, false);
        assert!(!panel.liftoff_running && panel.liftoff_stopped_for_input);
        panel.start_liftoff();
        assert!(!panel.liftoff_stopped_for_input);
    }

    #[test]
    fn stickiness_ends_when_the_input_source_changes() {
        // Raw clicks, then the mouse goes away: frame-timed holds are not
        // judged with device-timed ones
        let mut panel = ClickPanel::new();
        panel.reset_sticky(true, true);
        sticky_frame(&mut panel, IN_TEST_AREA, &left_clicks(&[100, 100]));
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            panel.ui_sticky(ui, &ctx, &[], false);
        });
        assert!(!panel.sticky_running);
        assert_eq!(panel.sticky.log.holds_ms(Left).len(), 2);
        // Another mouse chosen while the page is not shown
        panel.sticky_running = true;
        panel.input_changed();
        assert!(!panel.sticky_running);
    }

    #[test]
    fn liftoff_normal_starts_at_125hz_and_high_dpi_are_not_jumps() {
        // 1600 DPI (set on the DPI page), 125 Hz: an ordinary movement after
        // a pause starts with a 60-count report. Seven lifts were made and
        // set down cleanly in between.
        let mut panel = ClickPanel::new();
        panel.set_liftoff_dpi(DpiSetting::given(1600));
        panel.start_liftoff();
        let t0 = panel.liftoff_epoch;
        let mut events = Vec::new();
        for k in 0..3 {
            events.extend(reports(t0, 500 + k * 1500, 60, 8, 60, 5));
        }
        for k in 0..7 {
            // A set-down shifts the mouse 0.3 mm
            events.extend(reports(t0, 5000 + k * 1000, 4, 2, 5, 0));
        }
        for _ in 0..7 {
            liftoff_frame(&mut panel, &[], true, true);
        }
        liftoff_frame(&mut panel, &events, false, true);
        panel.stop_liftoff();
        let tally = &panel.liftoff_tally;
        assert_eq!((tally.jumps.len(), tally.slides, tally.quiet), (0, 3, 7));
        assert_eq!(panel.liftoff_verdict(), LiftVerdict::Clean);
        let export = panel.export_liftoff().unwrap();
        assert_eq!((export.dpi, export.dpi_assumed), (1600.0, false));
        assert_eq!(export.lifts_recorded, 7);

        // The same three movements in five lifts: the sensor may be tracking
        // all through the air, so the result is not clean
        panel.liftoff_lifts = MIN_LIFTS;
        assert_eq!(panel.liftoff_verdict(), LiftVerdict::MovedInLifts);
        assert_eq!(
            panel.export_liftoff().unwrap().verdict,
            "Inconclusive - the cursor moved during the lifts"
        );
    }

    #[test]
    fn liftoff_without_lifts_is_not_called_clean() {
        // Started and stopped without lifting: nothing measured.
        let mut panel = ClickPanel::new();
        panel.start_liftoff();
        liftoff_frame(&mut panel, &[], false, true);
        panel.stop_liftoff();
        assert_eq!(panel.liftoff_verdict(), LiftVerdict::TooFewLifts);
        assert!(panel.export_liftoff().is_none());

        // Quiet set-downs but SPACE never pressed: still not a clean result.
        let mut panel = ClickPanel::new();
        panel.start_liftoff();
        let t0 = panel.liftoff_epoch;
        let mut events = reports(t0, 500, 4, 2, 5, 0);
        events.extend(reports(t0, 1500, 4, 2, -5, 0));
        liftoff_frame(&mut panel, &events, false, true);
        panel.stop_liftoff();
        assert_eq!(panel.liftoff_tally.quiet, 2);
        assert_eq!(panel.liftoff_verdict(), LiftVerdict::TooFewLifts);
        let export = panel.export_liftoff().unwrap();
        assert_eq!(export.verdict, "Inconclusive - too few lifts");
    }

    #[test]
    fn space_counts_lifts_without_key_repeat_or_stopping_the_test() {
        let mut panel = ClickPanel::new();
        panel.start_liftoff();
        for _ in 0..3 {
            liftoff_frame(&mut panel, &[], true, true);
        }
        assert_eq!(panel.liftoff_lifts, 3);
        assert!(panel.liftoff_running);
        // Not counted while stopped
        panel.stop_liftoff();
        liftoff_frame(&mut panel, &[], true, true);
        assert_eq!(panel.liftoff_lifts, 3);
    }

    #[test]
    fn liftoff_needs_raw_input() {
        // Without raw input the run stops instead of judging accelerated,
        // per-frame pointer motion; what was measured is kept.
        let mut panel = ClickPanel::new();
        panel.start_liftoff();
        liftoff_frame(&mut panel, &[], true, true);
        liftoff_frame(&mut panel, &[], true, false);
        assert!(!panel.liftoff_running);
        assert_eq!(panel.liftoff_lifts, 1);
    }

    /// One frame of the lift-off panel with `keys` pressed and released.
    fn liftoff_frame_keys(panel: &mut ClickPanel, keys: &[egui::Key]) {
        let ctx = egui::Context::default();
        let events = keys
            .iter()
            .flat_map(|&key| {
                [true, false].map(|pressed| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
            })
            .collect();
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            panel.ui_liftoff(ui, &ctx, &[], true);
        });
    }

    #[test]
    fn liftoff_stop_button_does_not_count_the_trip_to_it() {
        // A set-down jump, then the hand takes the mouse to the Stop button:
        // a quick 3 mm move that ends 0.3 s before the click (and that a
        // stray count after it has already closed), and a last correction
        // still under way at the click. Neither is a lift.
        let mut panel = ClickPanel::new();
        panel.start_liftoff();
        let t0 = panel.liftoff_epoch;
        let mut events = reports(t0, 500, 10, 1, 10, 0);
        events.extend(reports(t0, 1690, 10, 1, -10, 0));
        events.extend(reports(t0, 1900, 1, 1, 1, 0));
        events.extend(reports(t0, 1990, 6, 1, 0, 12));
        liftoff_frame(&mut panel, &events, false, true);
        assert_eq!(panel.liftoff_view().jumps.len(), 2);
        panel.stop_liftoff_at(t0 + Duration::from_millis(2000), LiftoffStop::Button);
        assert_eq!(
            panel.liftoff_tally.jumps.len(),
            1,
            "{:?}",
            panel.liftoff_tally
        );
        assert_eq!(panel.liftoff_tally.jumps[0].peak_dx, 100);
        assert!(panel.liftoff_pending.is_empty());

        // Stopped from the keyboard the mouse did not move: all of it counts,
        // the motion under way included (judged as it stands, which without
        // its stop makes it a possible jump at most).
        let mut panel = ClickPanel::new();
        panel.start_liftoff();
        let t0 = panel.liftoff_epoch;
        let mut shifted = events.clone();
        for e in &mut shifted {
            e.timestamp =
                t0 + e.timestamp.duration_since(events[0].timestamp) + Duration::from_millis(500);
        }
        liftoff_frame(&mut panel, &shifted, false, true);
        panel.stop_liftoff_at(t0 + Duration::from_millis(2000), LiftoffStop::Key);
        let tally = &panel.liftoff_tally;
        assert_eq!(
            (tally.jumps.len(), tally.possible.len()),
            (2, 1),
            "{:?}",
            tally
        );
    }

    #[test]
    fn liftoff_enter_or_esc_stops_without_the_mouse() {
        for key in [egui::Key::Enter, egui::Key::Escape] {
            let mut panel = ClickPanel::new();
            panel.start_liftoff();
            let t0 = panel.liftoff_epoch;
            // A jump still under way when the key is pressed is kept.
            panel.feed_liftoff(
                &reports(t0, 500, 10, 1, 10, 0),
                t0 + Duration::from_millis(505),
            );
            assert!(panel.liftoff_detector.in_burst());
            liftoff_frame_keys(&mut panel, &[key]);
            assert!(!panel.liftoff_running, "{:?}", key);
            assert_eq!(panel.liftoff_tally.jump_sized_count(), 1);
        }
        // Not a stop key while stopped (Enter could start a test again).
        let mut panel = ClickPanel::new();
        liftoff_frame_keys(&mut panel, &[egui::Key::Enter]);
        assert!(!panel.liftoff_running);
    }

    #[test]
    fn liftoff_status_says_when_it_waits_for_stillness() {
        let mut panel = ClickPanel::new();
        assert_eq!(panel.liftoff_status(), "Stopped");
        panel.start_liftoff();
        let t0 = panel.liftoff_epoch;
        // Still moving from the click on Start: nothing is judged yet, and
        // the panel says so rather than "Still".
        panel.feed_liftoff(
            &reports(t0, 10, 30, 2, 4, 0),
            t0 + Duration::from_millis(70),
        );
        assert_eq!(panel.liftoff_status(), "Waiting for the mouse to be still");
        assert!(panel.liftoff_view().bursts() == 0);
        // A whole idle window without motion.
        panel.feed_liftoff(&[], t0 + Duration::from_millis(200));
        assert_eq!(panel.liftoff_status(), "Still");
        panel.feed_liftoff(
            &reports(t0, 300, 3, 1, 20, 0),
            t0 + Duration::from_millis(303),
        );
        assert_eq!(panel.liftoff_status(), "Moving");
        // It renders with every status.
        liftoff_frame(&mut panel, &[], false, true);
    }

    #[test]
    fn liftoff_hand_nudges_and_possible_jumps_are_told_apart() {
        // 800 DPI, 1000 Hz. Two smooth 3 mm hand nudges are not judged;
        // two set-downs that land sliding (full speed at once, then slowing)
        // could be the hand: possible jumps, not "cursor jumps on lift".
        let mut panel = ClickPanel::new();
        panel.start_liftoff();
        let t0 = panel.liftoff_epoch;
        let f = |tau: f64| 10.0 * tau.powi(3) - 15.0 * tau.powi(4) + 6.0 * tau.powi(5);
        let mut events = Vec::new();
        for k in 0..2u64 {
            let (mut carried, mut last) = (0.0, 0.0);
            for ms in 1..=60u64 {
                let x = 3.0 * f(ms as f64 / 60.0);
                carried += mm_to_counts(x - last, 800.0);
                last = x;
                if carried >= 1.0 {
                    let dx = carried.trunc();
                    carried -= dx;
                    events.extend(reports(t0, 500 + k * 1000 + ms, 1, 1, dx as i32, 0));
                }
            }
        }
        for k in 0..2u64 {
            for (i, dx) in [12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 2, 1, 1, 1]
                .into_iter()
                .enumerate()
            {
                events.extend(reports(t0, 3000 + k * 1000 + i as u64, 1, 1, dx, 0));
            }
        }
        for _ in 0..MIN_LIFTS {
            liftoff_frame(&mut panel, &[], true, true);
        }
        liftoff_frame(&mut panel, &events, false, true);
        panel.stop_liftoff();
        let tally = &panel.liftoff_tally;
        assert_eq!(
            (tally.nudges, tally.possible.len(), tally.jumps.len()),
            (2, 2, 0),
            "{:?}",
            tally
        );
        assert_eq!(panel.liftoff_verdict(), LiftVerdict::PossibleJumps);
        // The export splits them as the page does ("0 +2 possible")
        let export = panel.export_liftoff().unwrap();
        assert_eq!(export.jump_count, 0);
        assert_eq!(export.possible_jumps, 2);
        assert_eq!(export.hand_movements_ignored, 2);
        assert_eq!(export.jump_distances.len(), 2);
        assert_eq!(export.verdict, "Possible jumps - repeat the test");
        let csv = crate::export::TestResultsExport {
            liftoff: Some(export),
            ..crate::export::TestResultsExport::empty_for_test()
        }
        .to_csv();
        assert!(csv.contains("Lift-Off,Jump Count,0\n"), "{}", csv);
        assert!(csv.contains("Lift-Off,Possible Jumps,2\n"), "{}", csv);
        liftoff_frame(&mut panel, &[], false, true);
    }

    #[test]
    fn thresholds_match_auto_diagnostics() {
        let cfg = DiagConfig::default();
        assert_eq!(cfg.sticky_threshold_ms, 250.0);
        assert_eq!(cfg.clicks_min_left, 10);
    }
}
