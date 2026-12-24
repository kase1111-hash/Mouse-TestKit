//! Scroll wheel test panel
//!
//! Counts wheel notches and runs the checks in
//! `mouse_testkit::analysis::scroll`: notches reported in the wrong direction
//! (encoder skipping) and a direction that never registers. Scrolling speed
//! is shown but not rated, since it describes the hand rather than the wheel.
//! How long the wheel keeps turning after a flick is timed and explained, and
//! never called a fault: with its clicks switched on, a wheel made to spin
//! freely stops like any other.
//! Without raw input, up and down are the window system's, which a "natural
//! scrolling" setting swaps, so a dead direction is then not named; and the
//! wheel events only carry the display frame's time, too coarse to time a
//! reversal or a spin, so neither is judged (as in Auto Diagnostics). A run
//! reads one input source: if it changes once notches were counted, the run
//! ends.

use eframe::egui;
use std::collections::VecDeque;
use std::time::Instant;

use super::auto_test::WheelAccumulator;
use super::clear_button;
use crate::export::ScrollExport;
use crate::input_bridge::{RawInputEvent, RawInputKind};
use mouse_testkit::analysis::scroll::{WheelCheck, WheelVerdict, LOST_NOTCHES};

/// Said instead of [`mouse_testkit::analysis::scroll::FreeSpin::title`]
/// without raw input.
const SPIN_NOT_MEASURED: &str = "Free spin not measured";

pub struct ScrollPanel {
    is_running: bool,
    /// Scroll events with their delta values
    scroll_events: VecDeque<ScrollEvent>,
    /// Total scroll up distance
    total_up: f32,
    /// Total scroll down distance
    total_down: f32,
    /// Total scroll steps (wheel reports)
    step_count: usize,
    /// Scroll speed samples for averaging
    speed_samples: VecDeque<f64>,
    /// Last scroll time for speed calculation
    last_scroll_time: Option<Instant>,
    /// Current scroll speed (steps per second)
    current_speed: f64,
    /// Skip and dead-direction checks over every wheel report
    wheel: WheelCheck,
    /// Time of the first wheel report, the origin for `wheel` timestamps
    epoch: Option<Instant>,
    /// Turns framework line scrolling into notches, as Auto Diagnostics does:
    /// fractions of a line are summed, except on macOS where each line event
    /// is one notch of accelerated size
    line_wheel: WheelAccumulator,
    /// Framework input delivered pixel (smooth) scrolling, which has no notches
    saw_smooth_scroll: bool,
    /// Some notches came from the window system, whose up and down follow
    /// the system's scroll-direction setting ("natural scrolling", the macOS
    /// default, swaps them), so the physical direction is unknown.
    system_directions: bool,
    /// Whether the run reads raw input (device-timed notches); without it
    /// skips are not judged.
    run_raw: bool,
    /// Stand-in clock (s) for frame-timed notches: one second apart, so the
    /// skip check only counts them.
    untimed_clock: f64,
    /// The run ended because its input source changed.
    stopped_for_input: bool,
}

struct ScrollEvent {
    timestamp: Instant,
    direction_up: bool,
}

impl ScrollPanel {
    pub fn new() -> Self {
        Self {
            is_running: false,
            scroll_events: VecDeque::with_capacity(500),
            total_up: 0.0,
            total_down: 0.0,
            step_count: 0,
            speed_samples: VecDeque::with_capacity(100),
            last_scroll_time: None,
            current_speed: 0.0,
            wheel: WheelCheck::new(),
            epoch: None,
            line_wheel: WheelAccumulator::for_platform(),
            saw_smooth_scroll: false,
            system_directions: false,
            run_raw: true,
            untimed_clock: 0.0,
            stopped_for_input: false,
        }
    }

    pub fn is_running(&self) -> bool {
        self.is_running
    }

    /// The measured input changed, whichever page is shown: a run that has
    /// counted something ends, so the notches of two inputs are not judged
    /// together (before that, it just reads the new input).
    pub fn input_changed(&mut self) {
        if self.is_running && (self.step_count > 0 || self.saw_smooth_scroll) {
            self.stop();
            self.stopped_for_input = true;
        }
    }

    /// End the run: the last notches are judged with what followed them.
    fn stop(&mut self) {
        self.is_running = false;
        self.wheel.finish();
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
    ) {
        ui.heading("Scroll Wheel Test");
        ui.add_space(5.0);
        ui.label(
            "Counts wheel notches and checks for skipping (notches reported in the wrong direction) and a direction that does not register. Longest Spin is how long the wheel kept turning after a flick: for a wheel that can spin freely.",
        );
        if !has_bridge {
            ui.label(
                egui::RichText::new(
                    "Note: Raw input unavailable — counting the scroll lines your system reports. System scroll acceleration, and remote desktops that send every notch twice, can make these differ from physical notches, and up and down are as your system reports them: natural scrolling (the macOS default) swaps them.",
                )
                .color(egui::Color32::YELLOW)
                .size(11.0),
            );
        }
        ui.add_space(15.0);

        // Controls
        ui.horizontal(|ui| {
            if self.is_running {
                if ui.button("Stop").clicked() {
                    self.stop();
                }
            } else if ui.button("Start").clicked() {
                self.is_running = true;
                self.reset();
                self.run_raw = has_bridge;
            }

            if clear_button(ui, "Reset") {
                self.is_running = false;
                self.reset();
            }
        });

        // Device-timed and frame-timed notches, or the notches of two
        // devices, are not judged together: a change of input source ends
        // the run once it has counted something (before that, the run just
        // reads the new source).
        if self.is_running && has_bridge != self.run_raw {
            if self.step_count == 0 && !self.saw_smooth_scroll {
                self.run_raw = has_bridge;
            } else {
                self.stop();
                self.stopped_for_input = true;
            }
        }
        if self.stopped_for_input {
            ui.add_space(5.0);
            ui.label(
                egui::RichText::new(
                    "The run stopped: raw input from the mouse started or stopped (it was plugged in or used, unplugged, or another input was chosen). The counts shown are from before that. Press Start to test again.",
                )
                .color(egui::Color32::LIGHT_RED),
            );
        }

        ui.add_space(20.0);

        // Scroll test area
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 200.0),
            egui::Sense::hover(),
        );
        // Keep the wheel from scrolling the page while testing. Otherwise a
        // few notches move the test area out from under the pointer, and
        // framework input (counted only while hovering it) loses notches.
        if self.is_running && response.hovered() {
            ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
        }

        // Visual scroll indicator
        let scroll_indicator = if let Some(event) = self.scroll_events.back() {
            let age = event.timestamp.elapsed().as_secs_f32();
            if age < 0.3 {
                let alpha = ((1.0 - age / 0.3) * 255.0) as u8;
                if event.direction_up {
                    Some((
                        egui::Color32::from_rgba_unmultiplied(50, 200, 100, alpha),
                        "UP",
                    ))
                } else {
                    Some((
                        egui::Color32::from_rgba_unmultiplied(200, 100, 50, alpha),
                        "DOWN",
                    ))
                }
            } else {
                None
            }
        } else {
            None
        };

        let base_color = if self.is_running {
            egui::Color32::from_rgb(50, 55, 70)
        } else {
            egui::Color32::from_rgb(40, 40, 50)
        };

        ui.painter().rect_filled(rect, 8.0, base_color);

        // Draw scroll direction indicator
        if let Some((color, direction)) = scroll_indicator {
            let arrow_rect = if direction == "UP" {
                egui::Rect::from_center_size(
                    egui::pos2(rect.center().x, rect.center().y - 30.0),
                    egui::vec2(60.0, 40.0),
                )
            } else {
                egui::Rect::from_center_size(
                    egui::pos2(rect.center().x, rect.center().y + 30.0),
                    egui::vec2(60.0, 40.0),
                )
            };

            ui.painter().rect_filled(arrow_rect, 4.0, color);
            ui.painter().text(
                arrow_rect.center(),
                egui::Align2::CENTER_CENTER,
                direction,
                egui::FontId::proportional(16.0),
                egui::Color32::WHITE,
            );
        }

        let text = if !self.is_running {
            "Click Start and scroll here to test"
        } else {
            "Scroll your mouse wheel here"
        };

        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(20.0),
            egui::Color32::from_rgb(180, 180, 190),
        );

        ui.add_space(20.0);

        // Stats display
        egui::Frame::dark_canvas(ui.style())
            .inner_margin(20.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label("Total Steps");
                        ui.label(
                            egui::RichText::new(format!("{}", self.step_count))
                                .size(24.0)
                                .strong(),
                        );
                    });
                    ui.add_space(30.0);
                    ui.vertical(|ui| {
                        ui.label("Scroll Up");
                        ui.label(
                            egui::RichText::new(format!("{:.0}", self.total_up.abs()))
                                .size(24.0)
                                .color(egui::Color32::LIGHT_GREEN),
                        );
                    });
                    ui.add_space(30.0);
                    ui.vertical(|ui| {
                        ui.label("Scroll Down");
                        ui.label(
                            egui::RichText::new(format!("{:.0}", self.total_down.abs()))
                                .size(24.0)
                                .color(egui::Color32::from_rgb(255, 150, 100)),
                        );
                    });
                    ui.add_space(30.0);
                    ui.vertical(|ui| {
                        ui.label("Speed (sps)");
                        ui.label(
                            egui::RichText::new(format!("{:.1}", self.current_speed))
                                .size(24.0)
                                .color(egui::Color32::YELLOW),
                        );
                    });
                    ui.add_space(30.0);
                    // What it means is said further down, out of view in a
                    // small window, and the wheel under test scrolls there
                    ui.vertical(|ui| {
                        ui.label("Longest Spin");
                        ui.label(egui::RichText::new(self.longest_spin()).size(24.0).strong());
                    });
                });
                ui.add_space(5.0);
                ui.label(egui::RichText::new(LOST_NOTCHES).weak());
            });

        ui.add_space(15.0);

        // Secondary stats
        egui::Frame::dark_canvas(ui.style())
            .inner_margin(15.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (label, count) in [
                        ("Skips", self.wheel.skips),
                        ("Lone Wrong-Way", self.wheel.lone),
                    ] {
                        ui.vertical(|ui| {
                            ui.label(label);
                            let color = if count == 0 {
                                egui::Color32::WHITE
                            } else {
                                egui::Color32::YELLOW
                            };
                            let text = if self.run_raw {
                                format!("{}", count)
                            } else {
                                "not measured".to_string()
                            };
                            ui.label(egui::RichText::new(text).size(18.0).color(color));
                        });
                        ui.add_space(30.0);
                    }
                    ui.vertical(|ui| {
                        ui.label("Direction Changes");
                        ui.label(
                            egui::RichText::new(format!("{}", self.wheel.direction_changes))
                                .size(18.0),
                        );
                    });
                    ui.add_space(30.0);
                    ui.vertical(|ui| {
                        ui.label("Avg Step Size");
                        let avg = if self.step_count > 0 {
                            let total = self.total_up.abs() + self.total_down.abs();
                            format!("{:.1}", total / self.step_count as f32)
                        } else {
                            "-".to_string()
                        };
                        ui.label(egui::RichText::new(avg).size(18.0));
                    });
                    ui.add_space(30.0);
                    ui.vertical(|ui| {
                        ui.label("Balance");
                        let total = self.total_up.abs() + self.total_down.abs();
                        let balance = if total > 0.0 {
                            format!("{:.0}% up", self.total_up.abs() / total * 100.0)
                        } else {
                            "-".to_string()
                        };
                        ui.label(egui::RichText::new(balance).size(18.0));
                    });
                });
            });

        ui.add_space(20.0);

        // Wheel checks
        if self.step_count > 0 || self.saw_smooth_scroll {
            ui.heading("Analysis");

            let (title, color, message) = self.verdict_text();

            egui::Frame::dark_canvas(ui.style())
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(title).size(18.0).strong().color(color));
                    ui.add_space(5.0);
                    ui.label(message);
                    if self.saw_smooth_scroll {
                        ui.add_space(5.0);
                        ui.label(
                            egui::RichText::new(
                                "Smooth (pixel) scrolling from a touchpad or touch-surface mouse was received and not counted: it has no notches to check.",
                            )
                            .weak(),
                        );
                    }
                });
        }

        // How long the wheel turns by itself: described, never a fault
        if self.step_count > 0 {
            ui.add_space(10.0);
            let (title, message) = self.spin_text();
            egui::Frame::dark_canvas(ui.style())
                .inner_margin(15.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label("Longest Spin");
                    ui.label(egui::RichText::new(title).size(18.0).strong());
                    ui.add_space(5.0);
                    ui.label(message);
                });
        }

        ui.add_space(20.0);

        // Instructions
        let target = self.wheel.target_each();
        let skip_ms = mouse_testkit::analysis::diagnostics::Config::default().scroll_reversal_ms;
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .inner_margin(15.0)
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Instructions").strong());
                ui.label("1. Click Start, then hover over the test area");
                ui.label(format!(
                    "2. Scroll steadily down at least {} notches, then up at least {}",
                    target, target
                ));
                ui.label(format!(
                    "3. A notch reported the opposite way within {:.0} ms of the previous one, while the wheel turns on, is a skip: a finger cannot turn the wheel back that fast. A slower one that comes alone during a turn is counted as Lone Wrong-Way (both with raw input only: the system's wheel events are timed by display frame)",
                    skip_ms
                ));
                ui.label("4. To find lost notches, press Reset and Start and roll the wheel slowly down by 10 clicks you can feel: Scroll Down should rise by 10 and Scroll Up stay the same (9 to 11 is fine on a high-resolution wheel). Then the same upwards");
                ui.label("5. If your wheel can spin freely, switch its clicks off, flick it hard once and let go: Longest Spin shows how long it keeps turning (with raw input only)");
                ui.add_space(5.0);
                ui.label(
                    egui::RichText::new(
                        "sps = steps per second. Speed describes your hand, not the wheel, and is not rated.",
                    )
                    .weak(),
                );
            });

        // Capture scroll input
        if self.is_running {
            if has_bridge {
                // Use raw input events from the input bridge (no hover check needed)
                for event in raw_events {
                    if event.lost_before {
                        self.wheel.input_gap();
                    }
                    if let RawInputKind::Scroll { delta } = &event.kind {
                        self.record(event.timestamp, *delta, true);
                    }
                }
            } else if response.hovered() {
                // Fallback: egui scroll input (requires hover over test area).
                // Each wheel event is handled on its own so a reversed notch
                // is not cancelled out by a forward one in the same frame.
                let now = Instant::now();
                let wheel_events: Vec<(egui::MouseWheelUnit, f32)> = ctx.input(|i| {
                    i.raw
                        .events
                        .iter()
                        .filter_map(|e| match e {
                            egui::Event::MouseWheel { unit, delta, .. } => Some((*unit, delta.y)),
                            _ => None,
                        })
                        .collect()
                });
                for (unit, lines) in wheel_events {
                    if lines == 0.0 {
                        continue;
                    }
                    match unit {
                        egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => {
                            let notches = self.line_wheel.add(unit, lines, 1.0);
                            if notches != 0 {
                                self.system_directions = true;
                                self.record(now, notches, false);
                            }
                        }
                        egui::MouseWheelUnit::Point => self.saw_smooth_scroll = true,
                    }
                }
            }
        }
    }

    /// Record one wheel report of `delta` notches (positive = up). `timed`:
    /// `now` is when the device reported it (raw input), not the display
    /// frame's time.
    fn record(&mut self, now: Instant, delta: i32, timed: bool) {
        if delta == 0 {
            return;
        }
        let direction_up = delta > 0;
        let abs_delta = delta.unsigned_abs() as f32;

        // Record event
        self.scroll_events.push_back(ScrollEvent {
            timestamp: now,
            direction_up,
        });

        // Keep only last 500 events
        while self.scroll_events.len() > 500 {
            self.scroll_events.pop_front();
        }

        // Update totals
        if direction_up {
            self.total_up += abs_delta;
        } else {
            self.total_down += abs_delta;
        }

        self.step_count += 1;

        // Skip and dead-direction checks, on seconds since the first report.
        // A frame's wheel events share one time stamp, so a frame-timed
        // notch is only counted: fed a second after the last, it is never a
        // skip.
        let t = if timed {
            let epoch = *self.epoch.get_or_insert(now);
            match now.checked_duration_since(epoch) {
                Some(d) => d.as_secs_f64(),
                None => -epoch.duration_since(now).as_secs_f64(),
            }
        } else {
            self.untimed_clock += 1.0;
            self.untimed_clock
        };
        self.wheel.feed(t, delta);

        // Calculate scroll speed
        if let Some(last_time) = self.last_scroll_time {
            let delta_secs = now.duration_since(last_time).as_secs_f64();
            if delta_secs > 0.0 && delta_secs < 1.0 {
                let speed = 1.0 / delta_secs;
                self.speed_samples.push_back(speed);
                if self.speed_samples.len() > 100 {
                    self.speed_samples.pop_front();
                }
            }
        }
        self.last_scroll_time = Some(now);

        // Update current speed (rolling average of last 10 samples)
        let recent: Vec<_> = self.speed_samples.iter().rev().take(10).collect();
        if !recent.is_empty() {
            self.current_speed = recent.iter().copied().sum::<f64>() / recent.len() as f64;
        }
    }

    /// Title, colour and explanation for the current wheel verdict.
    fn verdict_text(&self) -> (String, egui::Color32, String) {
        let w = &self.wheel;
        match w.verdict() {
            WheelVerdict::Skipping => (
                "Wheel is skipping".to_string(),
                egui::Color32::from_rgb(255, 90, 90),
                format!(
                    "{} That is faster than a finger can turn the wheel back: the encoder is worn or dirty, and the page will jump back while scrolling.",
                    w.wrong_way_summary()
                ),
            ),
            WheelVerdict::OneDirectionOnly { .. } if self.system_directions => (
                "One direction does not register".to_string(),
                egui::Color32::YELLOW,
                format!(
                    "{} notches registered one way and none the other. Turn the wheel the other way too: if nothing registers, that direction of the wheel encoder is dead. Up and down are not named because the system's scroll-direction setting may have swapped them.",
                    w.total()
                ),
            ),
            WheelVerdict::OneDirectionOnly { missing_up } => {
                let (seen, missing, count) = if missing_up {
                    ("down", "up", w.down)
                } else {
                    ("up", "down", w.up)
                };
                (
                    format!("No {} notches registered", missing),
                    egui::Color32::YELLOW,
                    format!(
                        "{} notches {} and none {}. Scroll {} too: if nothing registers, that direction of the wheel encoder is dead.",
                        count, seen, missing, missing
                    ),
                )
            }
            WheelVerdict::PossibleSkip => (
                "Possible skip".to_string(),
                egui::Color32::YELLOW,
                format!(
                    "{} A finger turning the wheel back for a moment can look the same. Scroll steadily one way, then the other; if it repeats, the encoder is worn or dirty.",
                    w.wrong_way_summary()
                ),
            ),
            WheelVerdict::ComesBackAtStops => (
                "Notches that came back".to_string(),
                egui::Color32::YELLOW,
                format!(
                    "{} times the wheel reported a notch back just as it stopped. A healthy wheel let go between two clicks springs back like that, but a worn encoder looks the same when the wheel is turned a click at a time. Turn the wheel in longer strokes to tell them apart.",
                    w.came_back
                ),
            ),
            WheelVerdict::KeepScrolling => (
                "Keep scrolling".to_string(),
                egui::Color32::LIGHT_GRAY,
                format!(
                    "Scroll at least {} notches each way to check the wheel ({} down, {} up so far).",
                    w.target_each(),
                    w.down,
                    w.up
                ),
            ),
            WheelVerdict::NoFaultFound if !self.run_raw => (
                "Both directions register".to_string(),
                egui::Color32::GREEN,
                format!(
                    "{} notches, both directions register. Skipping was not checked: it needs raw input, because the system's wheel events only carry the time of the display frame, too coarse to time a reversal.",
                    w.total()
                ),
            ),
            WheelVerdict::NoFaultFound => (
                "No skipping detected".to_string(),
                egui::Color32::GREEN,
                self.no_fault_text(),
            ),
        }
    }

    /// How long the wheel turned after a flick, "-" without one or when it
    /// cannot be timed.
    fn longest_spin(&self) -> String {
        let spin = self.wheel.free_spin().longest().filter(|_| self.run_raw);
        spin.map_or("-".to_string(), |spin| spin.time())
    }

    /// Title and explanation of how long the wheel turns after a flick.
    fn spin_text(&self) -> (String, String) {
        if !self.run_raw {
            return (
                SPIN_NOT_MEASURED.to_string(),
                "Timing how long the wheel keeps turning needs raw input: the system's wheel events only carry the time of the display frame.".to_string(),
            );
        }
        let spin = self.wheel.free_spin();
        (spin.title(), spin.text())
    }

    /// What was checked, and what the notches do not tell.
    fn no_fault_text(&self) -> String {
        let w = &self.wheel;
        let skip_ms = mouse_testkit::analysis::diagnostics::Config::default().scroll_reversal_ms;
        format!(
            "{} notches, both directions register. While the wheel was turning, none came back within {:.0} ms and none came alone the wrong way.{}",
            w.total(),
            skip_ms,
            w.remarks()
        )
    }

    #[cfg(test)]
    pub(crate) fn start_for_test(&mut self) {
        self.is_running = true;
        self.reset();
    }

    fn reset(&mut self) {
        self.scroll_events.clear();
        self.total_up = 0.0;
        self.total_down = 0.0;
        self.step_count = 0;
        self.speed_samples.clear();
        self.last_scroll_time = None;
        self.current_speed = 0.0;
        self.wheel = WheelCheck::new();
        self.epoch = None;
        self.line_wheel = WheelAccumulator::for_platform();
        self.saw_smooth_scroll = false;
        self.system_directions = false;
        self.untimed_clock = 0.0;
        self.stopped_for_input = false;
    }

    pub fn export(&self) -> Option<ScrollExport> {
        if self.step_count == 0 {
            return None;
        }
        let avg_speed = if self.speed_samples.is_empty() {
            0.0
        } else {
            self.speed_samples.iter().sum::<f64>() / self.speed_samples.len() as f64
        };

        // Share of wheel reports that went the way the wheel was being
        // turned (100 = no skips). Scrolling speed is deliberately not part
        // of it: speed variation measures the hand, not the wheel.
        let consistency =
            ((1.0 - self.wheel.skips as f64 / self.step_count as f64) * 100.0).round() as u32;

        let spin = self.wheel.free_spin().longest().filter(|_| self.run_raw);

        Some(ScrollExport {
            total_steps: self.step_count,
            scroll_up: self.total_up,
            scroll_down: self.total_down,
            direction_changes: self.wheel.direction_changes,
            avg_speed_sps: avg_speed,
            consistency_percent: consistency,
            skips: self.wheel.skips,
            lone_reversals: self.wheel.lone,
            came_back_at_stops: self.wheel.came_back,
            skips_measured: self.run_raw,
            skip_window_ms: mouse_testkit::analysis::diagnostics::Config::default()
                .scroll_reversal_ms,
            longest_spin_secs: spin.map(|s| s.secs),
            longest_spin_notches: spin.map(|s| s.notches),
            free_spin: self.spin_text().0,
            verdict: self.export_verdict(),
        })
    }

    /// The verdict in one line, for exports.
    fn export_verdict(&self) -> String {
        match self.wheel.verdict() {
            WheelVerdict::KeepScrolling => format!(
                "Inconclusive: fewer than {} notches each way",
                self.wheel.min_each()
            ),
            _ => self.verdict_text().0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn run(panel: &mut ScrollPanel, notches: &[(u64, i32)]) {
        let ctx = egui::Context::default();
        let start = Instant::now();
        let events: Vec<RawInputEvent> = notches
            .iter()
            .map(|&(ms, delta)| RawInputEvent {
                kind: RawInputKind::Scroll { delta },
                timestamp: start + Duration::from_millis(ms),
                lost_before: false,
            })
            .collect();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            panel.ui(ui, &ctx, &events, true);
        });
    }

    /// Stroke-style scrolling: bursts of 5 notches 30 ms apart, with a
    /// 200 ms pause to reposition the finger, 4 strokes down then 4 up.
    /// Every other stroke is slow (120 ms per notch), as the old
    /// instructions asked ("scroll at different speeds").
    fn stroke_scrolling() -> Vec<(u64, i32)> {
        let mut t = 0;
        let mut out = Vec::new();
        for dir in [-1, 1] {
            for stroke in 0..4 {
                for _ in 0..5 {
                    t += if stroke % 2 == 0 { 30 } else { 120 };
                    out.push((t, dir));
                }
                t += 200;
            }
            t += 500;
        }
        out
    }

    #[test]
    fn another_input_ends_a_run_once_it_has_counted() {
        // Chosen before the first notch: the run reads the new input
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        panel.input_changed();
        assert!(panel.is_running());
        // After notches were counted: ended, and the page says why
        panel.record(Instant::now(), -1, true);
        panel.input_changed();
        assert!(!panel.is_running());
        assert!(panel.stopped_for_input);
    }

    #[test]
    fn healthy_wheel_with_stroke_scrolling_is_not_rated_poor() {
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        run(&mut panel, &stroke_scrolling());
        let export = panel.export().unwrap();
        assert_eq!(export.total_steps, 40);
        assert_eq!(export.consistency_percent, 100);
        assert_eq!(export.skips, 0);
        assert_eq!(export.verdict, "No skipping detected");
        assert_eq!(panel.wheel.verdict(), WheelVerdict::NoFaultFound);
    }

    #[test]
    fn skipping_wheel_is_reported_from_raw_events() {
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        // Steady scrolling down, 25 ms per notch; every 5th report jumps up
        let mut notches: Vec<(u64, i32)> = (1..=42)
            .map(|i| (i * 25, if i % 5 == 0 { 1 } else { -1 }))
            .collect();
        notches.extend((1..=12).map(|i| (2000 + i * 25, 1)));
        run(&mut panel, &notches);
        assert_eq!(panel.step_count, 54);
        assert_eq!(panel.wheel.skips, 8);
        assert_eq!(panel.wheel.verdict(), WheelVerdict::Skipping);
        let export = panel.export().unwrap();
        assert_eq!(export.skips, 8);
        assert_eq!(export.consistency_percent, 85);
        assert_eq!(export.verdict, "Wheel is skipping");
    }

    /// A wheel pushed at `ms` that then coasts: it starts at 100 notches a
    /// second and stands still after 3 s.
    fn coast(ms: u64, dir: i32) -> Vec<(u64, i32)> {
        (0..=148)
            .map(|i| 1.0 - (1.0 - i as f64 / 150.0).sqrt())
            .map(|share| (ms + (3000.0 * share) as u64, dir))
            .collect()
    }

    #[test]
    fn a_wheel_that_turns_freely_is_timed() {
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let mut notches = coast(0, -1);
        notches.extend(coast(5000, 1));
        run(&mut panel, &notches);
        assert_eq!(panel.verdict_text().0, "No skipping detected");
        let (title, message) = panel.spin_text();
        assert_eq!(title, "The wheel turned freely for 2.6 s");
        assert!(message.contains("2.6 s (149 notches)"), "{}", message);
        let export = panel.export().unwrap();
        assert_eq!(export.free_spin, title);
        assert_eq!(panel.longest_spin(), "2.6 s");
        assert_eq!(export.longest_spin_notches, Some(149));
        assert!((export.longest_spin_secs.unwrap() - 2.65).abs() < 0.01);
    }

    #[test]
    fn a_wheel_that_stops_soon_is_no_fault() {
        // Quick strokes on a wheel with clicks
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let notches: Vec<(u64, i32)> = (0..48)
            .map(|i| (i * 20 + i / 8 * 250, if i < 24 { -1 } else { 1 }))
            .collect();
        run(&mut panel, &notches);
        let (title, message) = panel.spin_text();
        assert_eq!(title, "No free spin seen");
        assert!(message.contains("0.1 s (8 notches)"), "{}", message);
        assert!(message.contains("that is normal"), "{}", message);
        assert!(message.contains("switch its clicks off"), "{}", message);
        assert_eq!(panel.export().unwrap().verdict, "No skipping detected");
    }

    #[test]
    fn a_spin_is_not_timed_across_lost_reports() {
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let start = Instant::now();
        let events: Vec<RawInputEvent> = coast(0, -1)
            .into_iter()
            .enumerate()
            .map(|(i, (ms, delta))| RawInputEvent {
                kind: RawInputKind::Scroll { delta },
                timestamp: start + Duration::from_millis(ms),
                lost_before: i == 60,
            })
            .collect();
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            panel.ui(ui, &ctx, &events, true);
        });
        // 0.68 s before the hole, 1.97 s after it
        let secs = panel.export().unwrap().longest_spin_secs.unwrap();
        assert!((1.9..2.0).contains(&secs), "{}", secs);
    }

    #[test]
    fn a_pass_says_what_was_checked() {
        // Turned to and fro by hand, two notches at a time
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let notches: Vec<(u64, i32)> = (0..24)
            .map(|i| (i * 150, if i / 2 % 2 == 0 { -1 } else { 1 }))
            .collect();
        run(&mut panel, &notches);
        let (title, _, message) = panel.verdict_text();
        assert_eq!(title, "No skipping detected");
        assert!(!message.contains("none were reversed"), "{}", message);
        assert!(
            message.contains("The direction changed 11 times"),
            "{}",
            message
        );

        // A wrong notch at a slow pace asks for a re-test
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let mut notches: Vec<(u64, i32)> = (1..=16)
            .map(|i| (i * 180, if i == 8 { 1 } else { -1 }))
            .collect();
        notches.extend((1..=12).map(|i| (4000 + i * 180, 1)));
        run(&mut panel, &notches);
        let export = panel.export().unwrap();
        assert_eq!((export.skips, export.lone_reversals), (0, 1));
        assert_eq!(export.verdict, "Possible skip");
    }

    #[test]
    fn a_wheel_springing_back_as_it_stops_is_not_skipping() {
        // A notch at a time; every time the wheel falls back one
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let notches: Vec<(u64, i32)> = (0..20)
            .flat_map(|i| {
                let dir = if i < 10 { -1 } else { 1 };
                [(i * 400, dir), (i * 400 + 25, -dir)]
            })
            .collect();
        run(&mut panel, &notches);
        // The last one is judged when the run ends
        assert_eq!(panel.wheel.came_back, 19);
        panel.input_changed();
        let export = panel.export().unwrap();
        assert_eq!((export.skips, export.came_back_at_stops), (0, 20));
        assert_eq!(export.verdict, "Notches that came back");
    }

    #[test]
    fn framework_input_counts_each_wheel_event_in_a_frame() {
        let ctx = egui::Context::default();
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let screen = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 900.0),
        ));
        let wheel = |unit, y| egui::Event::MouseWheel {
            unit,
            delta: egui::vec2(0.0, y),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        let frames = [
            vec![egui::Event::PointerMoved(egui::pos2(400.0, 200.0))],
            vec![
                wheel(egui::MouseWheelUnit::Line, -1.0),
                wheel(egui::MouseWheelUnit::Line, -1.0),
                // Encoder skip: one notch the wrong way within the frame
                wheel(egui::MouseWheelUnit::Line, 1.0),
                wheel(egui::MouseWheelUnit::Line, -1.0),
                wheel(egui::MouseWheelUnit::Point, -12.0),
            ],
        ];
        for events in frames {
            let input = egui::RawInput {
                screen_rect: screen,
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                panel.ui(ui, &ctx, &[], false);
            });
        }
        assert_eq!(panel.step_count, 4);
        assert_eq!(panel.total_down, 3.0);
        assert_eq!(panel.total_up, 1.0);
        assert!(panel.saw_smooth_scroll);
        // The wrong-way notch shares the frame's time stamp with the others:
        // it cannot be timed, so it is not judged a skip (as in Auto
        // Diagnostics without raw input)
        assert_eq!(panel.wheel.skips, 0);
        assert!(!panel.export().unwrap().skips_measured);
    }

    #[test]
    fn framework_notches_are_never_judged_skips() {
        // A person scrolling down, then flicking back up, with the system
        // delivering several wheel events per frame (a busy frame): the
        // frame times say nothing about how fast the wheel turned back
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let mut lines = vec![-1.0; 12];
        lines.extend([1.0, -1.0, 1.0]);
        lines.extend([1.0; 12]);
        run_framework(&mut panel, &lines);
        assert_eq!(panel.wheel.skips, 0);
        let (title, _, message) = panel.verdict_text();
        assert_eq!(title, "Both directions register");
        assert!(message.contains("not checked"), "{}", message);
        let export = panel.export().unwrap();
        assert!(!export.skips_measured);
        assert_eq!(export.verdict, "Both directions register");
        assert_eq!(export.free_spin, SPIN_NOT_MEASURED);
        assert_eq!(panel.longest_spin(), "-");
        assert_eq!(export.longest_spin_secs, None);
    }

    #[test]
    fn a_change_of_input_source_ends_the_run() {
        // Raw notches, then the mouse is unplugged and the system's wheel
        // events would follow: they are not mixed in
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let notches: Vec<(u64, i32)> = (1..=5).map(|i| (i * 80, -1)).collect();
        run(&mut panel, &notches);
        assert_eq!(panel.step_count, 5);
        run_framework(&mut panel, &[1.0; 3]);
        assert!(!panel.is_running());
        assert!(panel.stopped_for_input);
        assert_eq!(panel.step_count, 5);
        assert!(panel.export().unwrap().skips_measured);

        // A run started before the mouse was read takes raw input once the
        // mouse is used, if nothing was counted yet
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        panel.run_raw = false;
        run(&mut panel, &notches);
        assert!(panel.is_running());
        assert!(panel.run_raw);
        assert_eq!(panel.step_count, 5);
    }

    #[test]
    fn framework_input_keeps_every_notch_when_the_page_could_scroll() {
        // In the app the panel sits in a scrolling page taller than the
        // default window. The wheel must not scroll the test area away
        // from the pointer, or framework input stops counting notches and
        // the "count 10 detents" check would wrongly suggest lost notches.
        let ctx = egui::Context::default();
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let frame = |panel: &mut ScrollPanel, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(700.0, 600.0),
                )),
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                egui::ScrollArea::vertical().show(ui, |ui| panel.ui(ui, &ctx, &[], false));
            });
        };
        frame(
            &mut panel,
            vec![egui::Event::PointerMoved(egui::pos2(300.0, 200.0))],
        );
        for dir in [-1.0, 1.0] {
            for _ in 0..10 {
                let notch = egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, dir),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                };
                frame(&mut panel, vec![notch]);
                // Let egui's smooth scrolling play out between notches
                for _ in 0..10 {
                    frame(&mut panel, Vec::new());
                }
            }
        }
        assert_eq!(panel.total_down, 10.0);
        assert_eq!(panel.total_up, 10.0);
    }

    /// Frames of framework (window-system) wheel input over the test area.
    fn run_framework(panel: &mut ScrollPanel, lines: &[f32]) {
        let ctx = egui::Context::default();
        let frame = |panel: &mut ScrollPanel, events: Vec<egui::Event>| {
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
                panel.ui(ui, &ctx, &[], false);
            });
        };
        frame(
            panel,
            vec![egui::Event::PointerMoved(egui::pos2(400.0, 200.0))],
        );
        for &y in lines {
            let notch = egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, y),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            };
            frame(panel, vec![notch]);
        }
    }

    #[test]
    fn dead_direction_from_raw_input_is_named() {
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        let notches: Vec<(u64, i32)> = (1..=15).map(|i| (i * 80, -1)).collect();
        run(&mut panel, &notches);
        let (title, _, message) = panel.verdict_text();
        assert_eq!(title, "No up notches registered");
        assert!(message.contains("15 notches down and none up"));
        assert_eq!(panel.export().unwrap().verdict, "No up notches registered");
    }

    #[test]
    fn dead_direction_from_system_input_is_not_named() {
        // Without raw input the system's scroll direction applies: with
        // natural scrolling (the macOS default) a dead physical "down"
        // arrives as notches going up only. Naming "down" as the dead
        // direction would send the user to check the wrong one.
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        run_framework(&mut panel, &[1.0; 15]);
        assert_eq!(panel.total_up, 15.0);
        let (title, _, message) = panel.verdict_text();
        assert_eq!(title, "One direction does not register");
        assert!(message.contains("15 notches registered one way and none the other"));
        assert!(!message.contains("none down") && !message.contains("Scroll down"));
    }

    #[test]
    fn export_carries_skips_and_verdict() {
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        run(&mut panel, &[(100, -1), (200, -1)]);
        let export = panel.export().unwrap();
        assert_eq!(export.skips, 0);
        assert_eq!(export.skip_window_ms, 60.0);
        assert_eq!(
            export.verdict,
            "Inconclusive: fewer than 5 notches each way"
        );
    }

    #[test]
    fn framework_line_deltas_make_whole_notches() {
        // Windows, X11 and Wayland: one line per notch, fractions summed
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        panel.line_wheel = WheelAccumulator::new(false);
        // Classic wheel, then a high-resolution wheel at 1/8 notch per event
        let mut lines = vec![-1.0, 1.0];
        lines.extend([0.125; 16]);
        run_framework(&mut panel, &lines);
        assert_eq!((panel.total_down, panel.total_up), (1.0, 3.0));
        // A reversed notch is not swallowed by a leftover fraction, and
        // a multi-line event from fast scrolling counts every line
        run_framework(&mut panel, &[0.5, -1.0, -3.0]);
        assert_eq!((panel.total_down, panel.total_up), (5.0, 3.0));
    }

    #[test]
    fn macos_slow_notches_are_not_lost() {
        // macOS sends one line event per notch of a standard wheel, sized
        // by its scroll acceleration: a slow notch is a fraction of a line.
        // Summed, the "roll 10 slow clicks" check would show 1 and suggest
        // a wheel that loses notches.
        let mut panel = ScrollPanel::new();
        panel.start_for_test();
        panel.line_wheel = WheelAccumulator::new(true);
        run_framework(&mut panel, &[-0.1; 10]);
        assert_eq!(panel.total_down, 10.0);
        run_framework(&mut panel, &[0.1, 0.3, 4.5]);
        assert_eq!(panel.total_up, 3.0);
    }
}
