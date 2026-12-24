//! The mouse a run, or a sample that stays on its page, was taken with

use crate::input_bridge::{InputDevice, Renamed};
use mouse_testkit::device::DeviceInfo;

#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredMouse {
    pub info: DeviceInfo,
    /// `InputDevice::unit`, or `None` for the system pointer. Only compared:
    /// it must not reach the page or an export.
    pub unit: Option<String>,
}

impl MeasuredMouse {
    pub fn system_pointer() -> Self {
        Self {
            info: DeviceInfo::system_pointer(),
            unit: None,
        }
    }

    /// `None`: no mouse is read, so the system pointer is measured.
    pub fn new(device: Option<&InputDevice>) -> Self {
        device.map_or_else(Self::system_pointer, |device| Self {
            info: device.info.clone(),
            unit: Some(device.unit.clone()),
        })
    }

    pub fn is(&self, other: &Self) -> bool {
        self.unit == other.unit
    }

    /// Take the new name if this is the mouse that got one.
    pub fn renamed(&mut self, renamed: &Renamed) {
        renamed.apply(self.unit.as_deref(), &mut self.info);
    }
}

/// What to call the mouse of each sample. Another unit of the same model
/// (or the same mouse in another port) gets a number.
pub(super) fn names<'a>(mice: impl Iterator<Item = &'a MeasuredMouse>) -> Vec<String> {
    let mut known: Vec<&MeasuredMouse> = Vec::new();
    mice.map(|mouse| {
        if !known.iter().any(|m| m.is(mouse)) {
            known.push(mouse);
        }
        let label = mouse.info.label();
        let same_name = known.iter().filter(|m| m.info.label() == label);
        match same_name.take_while(|m| !m.is(mouse)).count() {
            0 => label,
            before => format!("{label} #{}", before + 1),
        }
    })
    .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mouse_testkit::device::Connection;

    /// A USB mouse called `name`; `unit` tells it from others of that name.
    pub(crate) fn mouse(name: &str, unit: &str) -> MeasuredMouse {
        MeasuredMouse {
            info: DeviceInfo::from_evdev(name, Connection::Usb, 0x046d, 0xc077),
            unit: Some(unit.to_string()),
        }
    }

    #[test]
    fn two_units_of_one_model_get_different_names() {
        let (a, b) = (mouse("Mouse", "port 1"), mouse("Mouse", "port 2"));
        let pointer = MeasuredMouse::system_pointer();
        let samples = [&a, &b, &pointer, &a, &b];
        let label = "Mouse (046D:C077, USB)";
        assert_eq!(
            names(samples.into_iter()),
            [
                label,
                "Mouse (046D:C077, USB) #2",
                &pointer.info.label(),
                label,
                "Mouse (046D:C077, USB) #2",
            ]
        );
    }
}
