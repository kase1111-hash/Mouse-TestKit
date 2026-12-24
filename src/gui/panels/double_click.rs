//! Double-click detection panel
//!
//! Tests click timing consistency and detects accidental double-clicks,
//! which can indicate failing mouse switches (a common issue with aging
//! mice). Every button clicked on the target is judged on its own, with the
//! rules of Auto Diagnostics (`mouse_testkit::analysis::clicks`).

use eframe::egui;

use super::area_clicks::{nothing_counted_note, AreaClicks, LOST_CLICKS_ELSEWHERE};
use super::{clear_button, input_changed_notice};
use crate::config::DOUBLE_CLICK_THRESHOLD_RANGE;
use crate::export::{capitalised, DoubleClickButtonExport, DoubleClickExport};
use crate::input_bridge::RawInputEvent;
use mouse_testkit::analysis::clicks::{by_button, PressPair};
use mouse_testkit::analysis::diagnostics::{bounce_verdict, BounceVerdict, Config as DiagConfig};

/// Two presses of a button up to this far apart count as a double-click in
/// `DoubleClickExport::double_click_count`.
const DOUBLE_CLICK_MS: f64 = 500.0;

/// Panel for testing double-click behavior and switch health.
///
/// Measures the time between presses of each button to detect accidental
/// double-clicks (one click split in two), which indicate switch bounce or
/// switch failure. Also tracks click timing consistency.
///
/// With raw input available every hardware press is seen with its own
/// timestamp, so two presses a few milliseconds apart are both counted.
/// Without it, the panel reads egui's pointer events, which only carry the
/// display frame's time (about 16 ms steps): clicks and their intervals are
/// shown, but switch bounce, a matter of 25-50 ms, is not judged.
pub struct DoubleClickPanel {
    is_running: bool,
    /// Whether the current or last run read raw input; without it bounce
    /// is not judged.
    run_raw: bool,
    /// The run was ended because the measured input changed.
    stopped_for_input: bool,
    /// Where the click target was last drawn.
    target_rect: egui::Rect,
    clicks: AreaClicks,
    threshold_ms: f64,
    last_saved_threshold: f64,
}

impl DoubleClickPanel {
    pub fn new() -> Self {
        Self {
            is_running: false,
            run_raw: true,
            stopped_for_input: false,
            target_rect: egui::Rect::NOTHING,
            clicks: AreaClicks::new(true),
            threshold_ms: DiagConfig::default().bounce_threshold_ms,
            last_saved_threshold: DiagConfig::default().bounce_threshold_ms,
        }
    }

    /// Set threshold (from config)
    pub fn set_threshold_ms(&mut self, value: f64) {
        self.threshold_ms = value;
        self.last_saved_threshold = value;
    }

    /// Get threshold
    pub fn get_threshold_ms(&self) -> f64 {
        self.threshold_ms
    }

    /// Check if settings have changed since last save
    pub fn settings_changed(&mut self) -> bool {
        let changed = (self.threshold_ms - self.last_saved_threshold).abs() > 0.01;
        if changed {
            self.last_saved_threshold = self.threshold_ms;
        }
        changed
    }

    pub fn is_running(&self) -> bool {
        self.is_running
    }

    /// The measured input changed: a run in progress ends, whichever page
    /// is shown, keeping the clicks measured so far.
    pub fn input_changed(&mut self) {
        self.stopped_for_input |= self.is_running;
        self.is_running = false;
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        ui.heading("Double-Click Test");
        ui.add_space(5.0);
        ui.label("Detects accidental double-clicks: one click that arrives as two. Test any button: each is judged on its own.");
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

        // Raw input and frame-timed pointer events cannot be judged together,
        // so a change of input source ends the run
        if self.is_running && has_bridge != self.run_raw {
            self.input_changed();
        }
        if self.stopped_for_input {
            input_changed_notice(ui);
            ui.add_space(8.0);
        }
        ui.horizontal(|ui| {
            if self.is_running {
                if ui.button("Stop").clicked() {
                    self.is_running = false;
                }
            } else if ui.button("Start").clicked() {
                self.start(has_bridge);
            }
            if clear_button(ui, "Clear Results") {
                self.clear();
            }
        });

        ui.add_space(10.0);

        // Threshold setting
        ui.horizontal(|ui| {
            ui.label("Accidental double-click threshold:");
            ui.add(
                egui::DragValue::new(&mut self.threshold_ms)
                    .range(DOUBLE_CLICK_THRESHOLD_RANGE)
                    .speed(1.0)
                    .suffix(" ms"),
            );
        });
        ui.label(
            egui::RichText::new(
                "Two presses closer together than this are flagged when one is much shorter than your usual click.",
            )
            .weak(),
        );

        ui.add_space(20.0);

        // Big click target. Presses are read from raw input (or egui's raw
        // pointer events) rather than the widget's `clicked()`, which would
        // collapse a bounce into a single click.
        let target_size = egui::vec2(300.0, 150.0);
        let mut target_rect = egui::Rect::NOTHING;
        ui.vertical_centered(|ui| {
            let (rect, _) = ui.allocate_exact_size(target_size, egui::Sense::hover());
            target_rect = rect;
            self.target_rect = rect;
            let fill = if self.is_running {
                egui::Color32::from_rgb(60, 100, 180)
            } else {
                egui::Color32::from_rgb(50, 50, 60)
            };
            ui.painter().rect_filled(rect, 12.0, fill);
            let text = if self.is_running {
                "CLICK HERE"
            } else {
                "Press Start, then click here"
            };
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(if self.is_running { 28.0 } else { 20.0 }),
                egui::Color32::WHITE,
            );
        });

        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            ui.label("Click the target about 20 times at a normal pace, with each button you want to check");
        });

        ui.add_space(20.0);

        let stats = self.stats();

        // Stats
        egui::Frame::dark_canvas(ui.style())
            .inner_margin(20.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let clicks: usize = stats.buttons.iter().map(|b| b.clicks).sum();
                    self.stat_box(ui, "Clicks", &clicks.to_string(), egui::Color32::WHITE);
                    ui.add_space(30.0);
                    self.stat_box(
                        ui,
                        "Accidental",
                        &if self.run_raw {
                            stats.bounces.to_string()
                        } else {
                            "n/a".to_string()
                        },
                        if stats.bounces > 0 {
                            egui::Color32::RED
                        } else if self.run_raw {
                            egui::Color32::GREEN
                        } else {
                            egui::Color32::GRAY
                        },
                    );
                    ui.add_space(30.0);
                    let avg_interval = if stats.avg_interval > 0.0 {
                        format!("{:.1} ms", stats.avg_interval)
                    } else {
                        "-".to_string()
                    };
                    self.stat_box(ui, "Avg Interval", &avg_interval, egui::Color32::YELLOW);
                });
                for button in &stats.buttons {
                    ui.label(button_line(button, self.run_raw));
                }
                ui.add_space(5.0);
                ui.label(egui::RichText::new(LOST_CLICKS_ELSEWHERE).weak());
            });

        ui.add_space(20.0);

        // Interval details
        if !stats.pairs.is_empty() {
            ui.heading("Click Intervals");

            egui::Frame::new()
                .fill(ui.visuals().faint_bg_color)
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(format!("Min: {:.1} ms", stats.min_interval));
                        ui.add_space(20.0);
                        ui.label(format!("Max: {:.1} ms", stats.max_interval));
                        ui.add_space(20.0);
                        ui.label(format!(
                            "Range: {:.1} ms",
                            stats.max_interval - stats.min_interval
                        ));
                    });

                    ui.add_space(15.0);

                    // Recent intervals
                    ui.label(
                        egui::RichText::new("Recent Intervals (same button, accidental in red):")
                            .strong(),
                    );
                    ui.horizontal_wrapped(|ui| {
                        for (i, pair) in stats.pairs.iter().rev().take(20).enumerate() {
                            let color = if pair.bounce {
                                egui::Color32::RED
                            } else if pair.interval_ms < 100.0 {
                                egui::Color32::YELLOW
                            } else {
                                egui::Color32::GREEN
                            };
                            ui.label(
                                egui::RichText::new(format!("{:.0}", pair.interval_ms))
                                    .color(color),
                            );
                            if i < 19 {
                                ui.label("|");
                            }
                        }
                    });
                });
        }

        ui.add_space(20.0);

        // Analysis
        if let Some((rating, color, message)) = self.verdict(&stats) {
            ui.heading("Analysis");

            egui::Frame::dark_canvas(ui.style())
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Rating:");
                        ui.label(egui::RichText::new(rating).size(18.0).strong().color(color));
                    });
                    ui.add_space(5.0);
                    ui.label(message);
                    ui.add_space(5.0);
                    ui.label(format!(
                        "Consistency Score: {:.0}% (how even your clicking was, not the mouse)",
                        consistency(&stats.intervals())
                    ));
                });
        }
        ui.add_space(5.0);
        ui.label(egui::RichText::new(nothing_counted_note()).weak());

        // Capture presses
        if self.is_running {
            self.clicks.read(ctx, raw_events, has_bridge, target_rect);
        }
    }

    fn start(&mut self, raw: bool) {
        self.run_raw = raw;
        self.clear();
        self.is_running = true;
    }

    fn stat_box(&self, ui: &mut egui::Ui, label: &str, value: &str, color: egui::Color32) {
        ui.vertical(|ui| {
            ui.label(egui::RichText::new(label).weak().size(12.0));
            ui.label(egui::RichText::new(value).color(color).size(24.0).strong());
        });
    }

    /// Everything shown and exported, judged with the threshold set now.
    fn stats(&self) -> Stats {
        let mut log = self.clicks.log.clone();
        log.set_bounce_threshold_ms(self.threshold_ms);
        let min_clicks = DiagConfig::default().clicks_min_left;
        let buttons: Vec<DoubleClickButtonExport> = log
            .buttons()
            .map(|button| {
                let counts = log.counts(button);
                DoubleClickButtonExport {
                    button: button.name().to_string(),
                    clicks: counts.clicks,
                    accidental_double_clicks: counts.bounces,
                    bounced_clicks_percent: counts.bounced_percent(),
                    enough_clicks: counts.clicks >= min_clicks,
                }
            })
            .collect();
        let pairs = log.pairs();
        let intervals = || pairs.iter().map(|p| p.interval_ms);
        Stats {
            presses: log.presses(),
            bounces: log.bounces(),
            bounce_summary: log.bounce_summary(),
            judged: by_button(
                log.clicks_by_button()
                    .into_iter()
                    .filter(|&(_, n)| n >= min_clicks),
            ),
            buttons,
            avg_interval: if pairs.is_empty() {
                0.0
            } else {
                intervals().sum::<f64>() / pairs.len() as f64
            },
            min_interval: intervals().reduce(f64::min).unwrap_or(0.0),
            max_interval: intervals().fold(0.0, f64::max),
            pairs,
        }
    }

    /// Rating, colour and explanation, once there is something to say: a
    /// bounce, or enough clicks of a button without one.
    fn verdict(&self, stats: &Stats) -> Option<(&'static str, egui::Color32, String)> {
        // Primary concern is detecting switch issues (accidental double-clicks)
        // Consistency is secondary - humans naturally vary in click timing
        Some(match bounce_verdict(stats.bounces) {
            BounceVerdict::Failing => (
                "Switch Issue",
                egui::Color32::RED,
                format!(
                    "{} accidental double-clicks: {}. That points to a worn switch. If you clicked very fast, or with two fingers, that can look the same: run the test again at a normal pace.",
                    stats.bounces, stats.bounce_summary
                ),
            ),
            BounceVerdict::Possible => (
                "Possible Issue",
                egui::Color32::YELLOW,
                format!(
                    "{} accidental double-click(s): {}. Run the test again at a normal pace; if it happens again the switch is starting to fail.",
                    stats.bounces, stats.bounce_summary
                ),
            ),
            BounceVerdict::None if stats.judged.is_empty() => return None,
            BounceVerdict::None if !self.run_raw => (
                "Switch not judged",
                egui::Color32::GRAY,
                "Without raw input presses are only known to the display frame (about 16 ms), too coarse for the 25-50 ms bounce check, so accidental double-clicks are not counted. Clicks and intervals are shown.".to_string(),
            ),
            BounceVerdict::None => (
                "Good",
                egui::Color32::GREEN,
                format!(
                    "No accidental double-clicks: {}. A fault that comes and goes can need 50 or more clicks to show.",
                    stats.judged
                ),
            ),
        })
    }

    #[cfg(test)]
    pub(crate) fn target_center_for_test(&self) -> egui::Pos2 {
        self.target_rect.center()
    }

    #[cfg(test)]
    pub(crate) fn start_for_test(&mut self) {
        self.start(true);
    }

    fn clear(&mut self) {
        self.stopped_for_input = false;
        self.clicks = AreaClicks::new(self.run_raw);
    }

    pub fn export(&self) -> Option<DoubleClickExport> {
        let stats = self.stats();
        if stats.presses == 0 {
            return None;
        }
        let quick = stats
            .pairs
            .iter()
            .filter(|p| !p.bounce && p.interval_ms <= DOUBLE_CLICK_MS);
        let too_few = || {
            let need = DiagConfig::default().clicks_min_left;
            format!("Inconclusive: no button was clicked {need} times")
        };
        Some(DoubleClickExport {
            verdict: self
                .verdict(&stats)
                .map_or_else(too_few, |(rating, ..)| rating.to_string()),
            total_clicks: stats.presses,
            double_click_count: quick.count() as u32,
            accidental_double_clicks: stats.bounces as u32,
            bounce_measured: self.run_raw,
            avg_interval_ms: stats.avg_interval,
            min_interval_ms: stats.min_interval,
            max_interval_ms: stats.max_interval,
            threshold_ms: self.threshold_ms,
            consistency_percent: consistency(&stats.intervals()),
            intervals: stats.intervals(),
            buttons: stats.buttons,
        })
    }
}

/// The numbers of one run.
struct Stats {
    /// Presses, accidental ones included.
    presses: usize,
    bounces: usize,
    bounce_summary: String,
    /// "left 20, right 18" for the buttons with enough clicks to judge.
    judged: String,
    buttons: Vec<DoubleClickButtonExport>,
    pairs: Vec<PressPair>,
    avg_interval: f64,
    min_interval: f64,
    max_interval: f64,
}

impl Stats {
    fn intervals(&self) -> Vec<f64> {
        self.pairs.iter().map(|p| p.interval_ms).collect()
    }
}

/// "Left: 20 clicks, 3 accidental (15% of clicks)" for one button.
fn button_line(b: &DoubleClickButtonExport, bounce_measured: bool) -> String {
    let result = if !bounce_measured {
        "bounce not judged".to_string()
    } else if b.accidental_double_clicks > 0 {
        format!(
            "{} accidental ({:.0}% of clicks)",
            b.accidental_double_clicks, b.bounced_clicks_percent
        )
    } else if b.enough_clicks {
        "no accidental double-click".to_string()
    } else {
        format!(
            "too few to judge (at least {})",
            DiagConfig::default().clicks_min_left
        )
    };
    format!(
        "{}: {} clicks, {}",
        capitalised(&b.button),
        b.clicks,
        result
    )
}

/// How even the clicking was: 100% when every interval is the same.
fn consistency(intervals: &[f64]) -> f64 {
    if intervals.len() < 2 {
        return 0.0;
    }
    let mean = intervals.iter().sum::<f64>() / intervals.len() as f64;
    let variance =
        intervals.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / intervals.len() as f64;

    // Convert to consistency score (lower std_dev = higher consistency)
    let coefficient_of_variation = variance.sqrt() / mean.max(1.0);
    (1.0 - coefficient_of_variation.min(1.0)) * 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_bridge::{RawButton, RawInputKind};
    use mouse_testkit::types::MouseButton;
    use std::time::{Duration, Instant};

    /// A click pressed `t_ms` into the run.
    fn click(panel: &mut DoubleClickPanel, button: MouseButton, t_ms: f64, hold_ms: f64) {
        panel.clicks.log.press(t_ms / 1000.0, button);
        panel.clicks.log.release((t_ms + hold_ms) / 1000.0, button);
    }

    fn started() -> DoubleClickPanel {
        let mut panel = DoubleClickPanel::new();
        panel.start_for_test();
        panel
    }

    fn rating(panel: &DoubleClickPanel) -> Option<&'static str> {
        panel.verdict(&panel.stats()).map(|(rating, ..)| rating)
    }

    // ── consistency tests ───────────────────────────────────────────────

    #[test]
    fn test_consistency_needs_two_intervals() {
        assert_eq!(consistency(&[]), 0.0);
        assert_eq!(consistency(&[200.0]), 0.0);
    }

    #[test]
    fn test_consistency_identical_intervals() {
        // Std dev is 0, CoV is 0, consistency is 100%
        let result = consistency(&[200.0; 4]);
        assert!((result - 100.0).abs() < 0.01, "got {}", result);
        // mean.max(1.0) clamps the denominator
        let result = consistency(&[0.5, 0.5]);
        assert!((result - 100.0).abs() < 0.01, "got {}", result);
    }

    #[test]
    fn test_consistency_high_variation() {
        // Std dev = 225, CoV = 225/275 ≈ 0.818, consistency ≈ 18.2%
        let result = consistency(&[50.0, 500.0, 50.0, 500.0]);
        assert!(result > 15.0 && result < 25.0, "got {}", result);
    }

    #[test]
    fn test_consistency_moderate_variation() {
        // Std dev ≈ 7.07, CoV ≈ 0.035, consistency ≈ 96.5%
        let result = consistency(&[200.0, 210.0, 190.0, 205.0, 195.0]);
        assert!(result > 90.0, "got {}", result);
    }

    // ── click tests ─────────────────────────────────────────────────────

    #[test]
    fn test_first_click_has_no_interval() {
        let mut panel = started();
        assert!(panel.export().is_none());
        click(&mut panel, MouseButton::Left, 0.0, 80.0);
        let export = panel.export().unwrap();
        assert_eq!(export.total_clicks, 1);
        assert!(export.intervals.is_empty());
        assert_eq!((export.min_interval_ms, export.max_interval_ms), (0.0, 0.0));
        click(&mut panel, MouseButton::Left, 250.0, 80.0);
        let export = panel.export().unwrap();
        assert_eq!(export.intervals.len(), 1);
        assert!((export.avg_interval_ms - 250.0).abs() < 1e-6);
        assert_eq!(export.double_click_count, 1);
    }

    #[test]
    fn test_press_right_after_release_is_accidental() {
        // 65 ms press-to-press (above the 50 ms threshold) but only 5 ms
        // after the release, and over in 4 ms
        let mut panel = started();
        click(&mut panel, MouseButton::Left, 0.0, 60.0);
        click(&mut panel, MouseButton::Left, 65.0, 4.0);
        let export = panel.export().unwrap();
        assert_eq!(export.accidental_double_clicks, 1);
        assert_eq!(export.double_click_count, 0);
        assert_eq!(export.total_clicks, 2);
        assert_eq!(rating(&panel), Some("Possible Issue"));
    }

    #[test]
    fn test_two_presses_in_same_instant_are_accidental() {
        let mut panel = started();
        panel.clicks.log.press(0.0, MouseButton::Left);
        click(&mut panel, MouseButton::Left, 0.0, 80.0);
        click(&mut panel, MouseButton::Left, 200.0, 80.0);
        let export = panel.export().unwrap();
        assert_eq!(export.total_clicks, 3);
        assert_eq!(export.accidental_double_clicks, 1);
        assert_eq!(export.double_click_count, 1);
    }

    #[test]
    fn test_every_button_is_judged_on_its_own() {
        // Left and right pressed together are no bounce; a worn right
        // switch is found and named
        let mut panel = started();
        for i in 0..20 {
            let t = 400.0 * i as f64;
            click(&mut panel, MouseButton::Left, t, 90.0);
            click(&mut panel, MouseButton::Right, t + 5.0, 95.0);
        }
        let export = panel.export().unwrap();
        assert_eq!(export.accidental_double_clicks, 0);
        assert_eq!(rating(&panel), Some("Good"));
        for i in 0..10 {
            let t = 9000.0 + 400.0 * i as f64;
            click(&mut panel, MouseButton::Right, t, 90.0);
            click(&mut panel, MouseButton::Right, t + 98.0, 3.5);
        }
        click(&mut panel, MouseButton::Other(6), 20_000.0, 90.0);
        let export = panel.export().unwrap();
        assert_eq!(rating(&panel), Some("Switch Issue"));
        let (_, _, message) = panel.verdict(&panel.stats()).unwrap();
        assert!(
            message.contains("right 10 (33% of 30 clicks)"),
            "{}",
            message
        );
        assert!(!message.contains("left"), "{}", message);
        let lines: Vec<String> = export
            .buttons
            .iter()
            .map(|b| button_line(b, true))
            .collect();
        assert_eq!(
            lines,
            [
                "Left: 20 clicks, no accidental double-click",
                "Right: 30 clicks, 10 accidental (33% of clicks)",
                "Forward: 1 clicks, too few to judge (at least 10)",
            ]
        );
    }

    #[test]
    fn test_fast_clicking_is_not_a_switch_issue() {
        // 10 clicks a second with 15 ms between release and press
        let mut panel = started();
        for i in 0..40 {
            click(&mut panel, MouseButton::Left, 100.0 * i as f64, 85.0);
        }
        assert_eq!(panel.export().unwrap().accidental_double_clicks, 0);
        assert_eq!(rating(&panel), Some("Good"));
        // The threshold can be changed afterwards
        panel.threshold_ms = 100.5;
        assert_eq!(panel.export().unwrap().accidental_double_clicks, 0);
    }

    #[test]
    fn test_too_few_clicks_have_no_rating() {
        let mut panel = started();
        for i in 0..9 {
            click(&mut panel, MouseButton::Left, 400.0 * i as f64, 90.0);
        }
        assert_eq!(rating(&panel), None);
        click(&mut panel, MouseButton::Right, 5000.0, 90.0);
        assert_eq!(rating(&panel), None);
        click(&mut panel, MouseButton::Left, 6000.0, 90.0);
        assert_eq!(rating(&panel), Some("Good"));
    }

    #[test]
    fn test_export_has_the_rating_of_the_page() {
        let mut panel = started();
        let verdict = |panel: &DoubleClickPanel| panel.export().unwrap().verdict;
        for i in 0..9 {
            click(&mut panel, MouseButton::Left, 400.0 * i as f64, 90.0);
        }
        assert_eq!(rating(&panel), None);
        let too_few = "Inconclusive: no button was clicked 10 times";
        assert_eq!(verdict(&panel), too_few);
        for i in 9..40 {
            click(&mut panel, MouseButton::Left, 400.0 * i as f64, 90.0);
        }
        assert_eq!(verdict(&panel), "Good");
        // A short second press 10 ms after the release, up to three times
        let ratings = ["Possible Issue", "Possible Issue", "Switch Issue"];
        for (i, expected) in ratings.into_iter().enumerate() {
            let t = 20_000.0 + 400.0 * i as f64;
            click(&mut panel, MouseButton::Left, t, 80.0);
            click(&mut panel, MouseButton::Left, t + 90.0, 10.0);
            assert_eq!(verdict(&panel), expected);
            assert_eq!(rating(&panel), Some(expected));
        }
    }

    #[test]
    fn test_frame_timed_presses_are_not_judged_as_bounce() {
        // Without raw input two presses in one frame (a frame hitch) or a
        // release and press in adjacent frames are timing artefacts
        let mut panel = DoubleClickPanel::new();
        panel.start(false);
        for i in 0..5 {
            let t = 300.0 * i as f64;
            click(&mut panel, MouseButton::Left, t, 17.0);
            click(&mut panel, MouseButton::Left, t + 33.0, 0.0);
            click(&mut panel, MouseButton::Left, t + 33.0, 0.0);
        }
        let export = panel.export().unwrap();
        assert_eq!(export.accidental_double_clicks, 0);
        assert_eq!(export.total_clicks, 15);
        assert!(!export.bounce_measured);
        assert_eq!(rating(&panel), Some("Switch not judged"));
    }

    /// One frame with the pointer at `pointer` and these raw events.
    fn frame(panel: &mut DoubleClickPanel, pointer: egui::Pos2, events: &[RawInputEvent]) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            events: vec![egui::Event::PointerMoved(pointer)],
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            let c = ui.ctx().clone();
            panel.ui(ui, &c, events, true);
        });
    }

    fn event(t: Instant, ms: u64, kind: RawInputKind) -> RawInputEvent {
        RawInputEvent {
            kind,
            timestamp: t + Duration::from_millis(ms),
            lost_before: false,
        }
    }

    #[test]
    fn test_raw_presses_off_the_target_are_not_clicks() {
        // A left press on Stop or the sidebar while the run is on
        let mut panel = started();
        let press = RawInputKind::ButtonPress(RawButton::Left);
        let press = [event(Instant::now(), 0, press)];
        frame(&mut panel, egui::pos2(5.0, 5.0), &press);
        assert!(panel.export().is_none());
        // Any button counts on the target
        let target = panel.target_center_for_test();
        let right = RawInputKind::ButtonPress(RawButton::Right);
        let right = [event(Instant::now(), 0, right)];
        frame(&mut panel, target, &right);
        assert_eq!(panel.export().unwrap().buttons[0].button, "right");
    }

    #[test]
    fn test_a_release_restored_after_dropped_reports_is_not_a_bounce() {
        // The kernel dropped a release while the reader fell behind; it was
        // restored after the gap with the time of the drop, 10 ms before
        // the next press
        for marked in [true, false] {
            let mut panel = started();
            frame(&mut panel, egui::Pos2::ZERO, &[]);
            let t = Instant::now();
            let press = RawInputKind::ButtonPress(RawButton::Left);
            let release = RawInputKind::ButtonRelease(RawButton::Left);
            let mut events = [
                event(t, 0, press.clone()),
                event(t, 290, release.clone()),
                event(t, 300, press.clone()),
                event(t, 400, release.clone()),
                event(t, 700, press),
                event(t, 800, release),
            ];
            events[1].lost_before = marked;
            let target = panel.target_center_for_test();
            frame(&mut panel, target, &events);
            let export = panel.export().unwrap();
            assert_eq!(export.total_clicks, 3);
            assert_eq!(
                export.accidental_double_clicks,
                u32::from(!marked),
                "marked: {}",
                marked
            );
        }
    }

    // ── settings_changed tests ──────────────────────────────────────────

    #[test]
    fn test_settings_changed_detection() {
        let mut panel = DoubleClickPanel::new();
        // Fresh panel — no change
        assert!(!panel.settings_changed());
        // Mutate threshold
        panel.threshold_ms = 80.0;
        assert!(panel.settings_changed());
        // Called again — last_saved_threshold was updated, so no change
        assert!(!panel.settings_changed());
    }

    // ── clear tests ─────────────────────────────────────────────────────

    #[test]
    fn test_clear_resets_all_state() {
        let mut panel = started();
        click(&mut panel, MouseButton::Left, 0.0, 80.0);
        click(&mut panel, MouseButton::Left, 88.0, 4.0);
        panel.clear();
        assert!(panel.export().is_none());
        let stats = panel.stats();
        assert_eq!((stats.presses, stats.bounces), (0, 0));
        assert!(stats.buttons.is_empty() && stats.pairs.is_empty());
    }
}
