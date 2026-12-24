//! Clicks made in a page's test area, shared by the click pages

use eframe::egui;
use std::time::Instant;

use crate::input_bridge::{RawInputEvent, RawInputKind};
use mouse_testkit::analysis::clicks::{ClickLog, NOT_READABLE};
use mouse_testkit::analysis::diagnostics::Config as DiagConfig;
use mouse_testkit::types::MouseButton;

/// The buttons every click page offers.
pub(super) const BUTTONS: [MouseButton; 5] = [
    MouseButton::Left,
    MouseButton::Right,
    MouseButton::Middle,
    MouseButton::Side,
    MouseButton::Extra,
];

/// Feeds a [`ClickLog`] with the clicks of one run.
pub(super) struct AreaClicks {
    pub log: ClickLog,
    /// Origin of the log's times.
    epoch: Instant,
}

impl AreaClicks {
    /// `raw`: the run reads raw input. Without it presses only carry the
    /// display frame's time, too coarse to judge bounce.
    pub fn new(raw: bool) -> Self {
        Self {
            log: ClickLog::new(&DiagConfig {
                timing_reliable: raw,
                ..DiagConfig::default()
            }),
            epoch: Instant::now(),
        }
    }

    /// Seconds since the start of the run (negative before it).
    pub fn secs(&self, t: Instant) -> f64 {
        match t.checked_duration_since(self.epoch) {
            Some(after) => after.as_secs_f64(),
            None => -self.epoch.duration_since(t).as_secs_f64(),
        }
    }

    /// This frame's presses in `area` and all releases, of every button.
    /// Raw input sees clicks anywhere (Stop, the sidebar), so a press counts
    /// only with the pointer over the area; a release closes the button's
    /// open press wherever it happens, and is ignored without one. Without
    /// raw input egui's button events are used, even a press and release
    /// within one frame.
    pub fn read(
        &mut self,
        ctx: &egui::Context,
        raw_events: &[RawInputEvent],
        has_bridge: bool,
        area: egui::Rect,
    ) {
        if has_bridge {
            let in_area = ctx
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|pos| area.contains(pos));
            for e in raw_events {
                if e.lost_before {
                    self.log.input_gap();
                }
                let t = self.secs(e.timestamp);
                match e.kind {
                    RawInputKind::ButtonPress(b) if in_area => self.log.press(t, b.into()),
                    // Not counted, but no lost click either
                    RawInputKind::ButtonPress(_) => self.log.ignored_press(),
                    RawInputKind::ButtonRelease(b) => {
                        self.log.release(t, b.into());
                    }
                    _ => {}
                }
            }
        } else {
            let t = self.secs(Instant::now());
            let edges: Vec<(MouseButton, bool, bool)> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::PointerButton {
                            pos,
                            button,
                            pressed,
                            ..
                        } => {
                            let button = match button {
                                egui::PointerButton::Primary => MouseButton::Left,
                                egui::PointerButton::Secondary => MouseButton::Right,
                                egui::PointerButton::Middle => MouseButton::Middle,
                                egui::PointerButton::Extra1 => MouseButton::Side,
                                egui::PointerButton::Extra2 => MouseButton::Extra,
                            };
                            Some((button, *pressed, area.contains(*pos)))
                        }
                        _ => None,
                    })
                    .collect()
            });
            for (button, pressed, in_area) in edges {
                if !pressed {
                    self.log.release(t, button);
                } else if in_area {
                    self.log.press(t, button);
                } else {
                    self.log.ignored_press();
                }
            }
        }
    }

    /// Whether `button` is down on the test area.
    pub fn is_down(&self, button: MouseButton) -> bool {
        self.log.held().iter().any(|&(b, _)| b == button)
    }

    /// A row of buttons to choose from: the usual ones, and any other that
    /// was clicked.
    pub fn button_selector(&self, ui: &mut egui::Ui, selected: &mut MouseButton) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Test Button:");
            let others = self.log.buttons().filter(|b| !BUTTONS.contains(b));
            for button in BUTTONS.into_iter().chain(others) {
                let name = match button {
                    MouseButton::Left | MouseButton::Right => format!("{} Click", button.label()),
                    _ => button.label(),
                };
                ui.selectable_value(selected, button, name);
            }
        });
        if let Some(message) = self.other_button_notice(*selected) {
            ui.label(egui::RichText::new(message).color(egui::Color32::YELLOW));
        }
    }

    /// Said when the button being clicked is not the one whose results are
    /// shown.
    fn other_button_notice(&self, selected: MouseButton) -> Option<String> {
        let (_, clicked) = self.log.last_press().filter(|&(_, b)| b != selected)?;
        Some(format!(
            "The last click came from the {} button, but the results shown are for the {} button: choose {} above to see its results.",
            clicked.name(),
            selected.name(),
            clicked.label()
        ))
    }
}

/// Said on the click pages that do not look for lost clicks.
pub(super) const LOST_CLICKS_ELSEWHERE: &str =
    "Lost clicks are not looked for here: the Click Response page does that.";

/// Said in the instructions of the click pages.
pub(super) fn nothing_counted_note() -> String {
    format!(
        "If a button's clicks are not counted, its switch may be dead, or it is {}",
        NOT_READABLE
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_of_another_button_are_pointed_out() {
        let mut clicks = AreaClicks::new(true);
        assert_eq!(clicks.other_button_notice(MouseButton::Left), None);
        clicks.log.press(0.0, MouseButton::Left);
        assert_eq!(clicks.other_button_notice(MouseButton::Left), None);
        clicks.log.press(0.5, MouseButton::Other(6));
        let notice = clicks.other_button_notice(MouseButton::Left).unwrap();
        assert!(notice.contains("forward button") && notice.contains("choose Forward"));
        assert_eq!(clicks.other_button_notice(MouseButton::Other(6)), None);
    }
}
