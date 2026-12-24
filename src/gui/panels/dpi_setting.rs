//! The mouse's DPI as the user gave it
//!
//! Several tests turn counts into millimetres. The program cannot read the
//! DPI from the mouse, and its starting value of 800 may or may not be right,
//! so a value only counts as known once the user has said so: by editing it,
//! by confirming it, or by accepting a measurement.

use std::cell::Cell;

use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::config::DPI_TARGET_RANGE;
use mouse_testkit::analysis::dpi::parse_dpi;
use mouse_testkit::analysis::liftoff::DEFAULT_DPI;

/// The DPI value and whether the user vouched for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpiSetting {
    pub value: u32,
    pub confirmed: bool,
    /// Taken from the samples of the DPI Accuracy page. Right for distances
    /// in mm, but it does not say what the mouse is set to, so it cannot
    /// show that the mouse measures its setting.
    pub measured: bool,
}

impl Default for DpiSetting {
    fn default() -> Self {
        Self {
            value: DEFAULT_DPI as u32,
            confirmed: false,
            measured: false,
        }
    }
}

/// Throw away the text in the number fields. egui reads it once more after
/// a field has lost the keyboard, over what a button has set since.
pub fn forget_typed_text(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove_by_type::<String>());
}

/// Whether Esc has just ended typing into a `DragValue`. egui keeps the
/// text and would still read it a frame later, so it is thrown away.
pub(super) fn cancelled_edit(ui: &egui::Ui, field: &egui::Response) -> bool {
    let cancelled = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));
    if cancelled {
        ui.data_mut(|data| data.remove::<String>(field.id));
    }
    cancelled
}

impl DpiSetting {
    /// The user said that the mouse is set to `value`.
    pub fn given(value: u32) -> Self {
        Self {
            value,
            confirmed: true,
            measured: false,
        }
    }

    /// Whether the user said so: a measured DPI can be judged by it.
    pub fn is_given(self) -> bool {
        self.confirmed && !self.measured
    }

    /// The DPI for judging distances, None when the user has not said it.
    pub fn known(self) -> Option<f64> {
        self.confirmed.then_some(f64::from(self.value))
    }

    /// The value field: giving a DPI says what the mouse's is. Text that is
    /// no usable DPI, or cancelled with Esc, says nothing: the setting stays
    /// what it was before the edit, not what the text was a key earlier.
    pub fn ui_value(&mut self, ui: &mut egui::Ui) {
        let shown = *self;
        let refused = Cell::new(false);
        let usable = |dpi: &f64| DPI_TARGET_RANGE.contains(&(dpi.round() as u32));
        let field = ui.add(
            egui::DragValue::new(&mut self.value)
                .range(DPI_TARGET_RANGE)
                .speed(50)
                .custom_parser(|text| {
                    let dpi = parse_dpi(text).filter(usable);
                    refused.set(dpi.is_none());
                    dpi
                }),
        );
        // (kept with the field: the setting itself moves between pages)
        let editing = field.has_focus() || field.lost_focus();
        let before = ui
            .data(|data| data.get_temp(field.id))
            .filter(|_| editing)
            .unwrap_or(shown);
        ui.data_mut(|data| data.insert_temp(field.id, before));
        if refused.get() || cancelled_edit(ui, &field) {
            *self = before;
        } else if field.changed() {
            *self = Self::given(self.value);
        }
    }

    /// The control beside it. A field that already shows the right value
    /// cannot be edited to it, so it can be confirmed with a click.
    pub fn ui_confirm(&mut self, ui: &mut egui::Ui) {
        let before = *self;
        if !self.confirmed {
            if ui
                .button("This is my mouse's DPI")
                .on_hover_text(
                    "Distances in mm are then judged with it instead of being called uncertain",
                )
                .clicked()
            {
                *self = Self::given(self.value);
            }
        } else if ui
            .button("Not sure")
            .on_hover_text(format!("Go back to an assumed {:.0} DPI", DEFAULT_DPI))
            .clicked()
        {
            *self = Self::default();
        }
        if *self != before {
            forget_typed_text(ui.ctx());
        }
    }

    /// One line: the value, the control and what it is used for.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Mouse DPI:");
            self.ui_value(ui);
            self.ui_confirm(ui);
            ui.label(
                egui::RichText::new(if self.confirmed {
                    "Distances in mm use this value."
                } else {
                    "Not confirmed: distances in mm are a guess, and some results stay inconclusive. The DPI is shown in the mouse's software; the DPI Accuracy page can measure it."
                })
                .weak()
                .size(11.0),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key};

    /// The setting after `keys` in its field, one per frame, starting from
    /// `setting`; the field has the keyboard first.
    fn after_typing(mut setting: DpiSetting, keys: &[Event]) -> DpiSetting {
        let ctx = egui::Context::default();
        let mut frame = |events: Vec<Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| setting.ui(ui));
        };
        frame(Vec::new());
        for key in [press(Key::Tab)].iter().chain(keys) {
            frame(vec![key.clone()]);
            frame(Vec::new());
        }
        setting
    }

    fn press(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn typed(text: &str, then: Key) -> Vec<Event> {
        let mut keys: Vec<Event> = text.chars().map(|c| Event::Text(c.to_string())).collect();
        keys.push(press(then));
        keys
    }

    #[test]
    fn only_a_usable_dpi_that_was_entered_confirms_it() {
        let known = DpiSetting::given;
        let assumed = DpiSetting::default();
        for (text, then) in [
            ("no idea", Key::Tab),
            ("5", Key::Tab),
            ("5", Key::Escape),
            // Usable on the way there
            ("160x", Key::Tab),
            ("1600", Key::Escape),
            // Looked at, not edited
            ("", Key::Tab),
        ] {
            for before in [assumed, known(3200)] {
                let after = after_typing(before, &typed(text, then));
                assert_eq!(after, before, "{text:?} {then:?}");
            }
        }
        // Cleared, or typed and cleared again
        for text in ["", "1600"] {
            let mut keys = typed(text, Key::Backspace);
            keys.extend(vec![press(Key::Backspace); 4]);
            keys.push(press(Key::Tab));
            assert_eq!(after_typing(assumed, &keys), assumed, "{text:?}");
        }
        for (text, dpi) in [("1600", 1600), ("800", 800), ("3,2k", 3200)] {
            for then in [Key::Tab, Key::Enter] {
                let after = after_typing(assumed, &typed(text, then));
                assert_eq!(after, known(dpi), "{text:?}");
            }
        }
        // The arrow keys do not go through the parser
        let after = after_typing(assumed, &[press(Key::ArrowUp)]);
        assert_eq!(after, known(850));
    }
}
