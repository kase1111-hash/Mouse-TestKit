//! Shared mouse event types
//!
//! Platform-agnostic event and button types used by both CLI and GUI binaries.
//! Platform-specific input modules re-export these types so existing imports
//! continue to work.

/// Parsed mouse event types.
///
/// These types are available on all platforms for use in shared code.
#[derive(Debug, Clone)]
pub enum MouseEvent {
    Move {
        dx: i32,
        dy: i32,
    },
    ButtonPress(MouseButton),
    ButtonRelease(MouseButton),
    Scroll {
        #[allow(dead_code)]
        delta: i32,
    },
}

/// A mouse event stamped with the time the device reported it.
///
/// On Linux the time is the kernel's event timestamp and on Windows the
/// moment the raw-input thread received the report, so it does not depend on
/// how often the caller drains the queue. Timing measurements (polling rate,
/// stutter, lift-off) must use this rather than `Instant::now()` at read time.
#[derive(Debug, Clone)]
pub struct TimedEvent {
    pub time: std::time::Instant,
    pub event: MouseEvent,
}

/// What one read of the mouse returned.
#[derive(Debug, Clone, Default)]
pub struct InputBatch {
    /// The events in the order the device reported them.
    pub events: Vec<TimedEvent>,
    /// Reports were lost just before `events`: the reader fell behind and
    /// the system dropped the reports it had queued (the mouse itself stayed
    /// connected). The time from the last event before this batch to the
    /// first one in it is not a real gap between reports, and whole clicks
    /// can be missing, so timing must not be judged across it: forget the
    /// previous report and any press still waiting for its release. A button
    /// whose release was lost is released at the start of `events`; one
    /// pressed during the gap is not reported, so its release can arrive
    /// without a press.
    pub lost_data: bool,
}

/// The mouse stopped delivering input for good: it was unplugged, its
/// receiver was removed, or reading it failed. Nothing more will come from
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceLost;

impl std::fmt::Display for DeviceLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the mouse stopped responding (unplugged or disconnected)")
    }
}

impl std::error::Error for DeviceLost {}

/// Mouse button identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    /// Side button (often "back" on gaming mice)
    Side,
    /// Extra button (often "forward" on gaming mice)
    Extra,
    /// Any further button, by its number in the mouse's reports (6 to 16;
    /// Linux only: Windows Raw Input has no buttons past the fifth). Each
    /// keeps its own identity: two buttons seen as one would look like one
    /// button pressed twice.
    Other(u8),
    Unknown,
}

impl MouseButton {
    /// Name for the middle of a sentence. Buttons 6 to 8 go by the kernel's
    /// names, since mice do not agree on which physical button is number 6.
    pub fn name(self) -> &'static str {
        match self {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
            MouseButton::Middle => "middle",
            MouseButton::Side => "side",
            MouseButton::Extra => "extra",
            MouseButton::Other(6) => "forward",
            MouseButton::Other(7) => "back",
            MouseButton::Other(8) => "task",
            MouseButton::Other(9) => "button 9",
            MouseButton::Other(10) => "button 10",
            MouseButton::Other(11) => "button 11",
            MouseButton::Other(12) => "button 12",
            MouseButton::Other(13) => "button 13",
            MouseButton::Other(14) => "button 14",
            MouseButton::Other(15) => "button 15",
            MouseButton::Other(16) => "button 16",
            MouseButton::Other(_) | MouseButton::Unknown => "unknown",
        }
    }

    /// [`Self::name`] with a capital, for labels and the start of a line.
    pub fn label(self) -> String {
        let name = self.name();
        name[..1].to_uppercase() + &name[1..]
    }
}

/// Key codes of mouse buttons 6 (`BTN_FORWARD`) to 16.
#[cfg(target_os = "linux")]
const OTHER_FIRST: u16 = 0x115;
#[cfg(target_os = "linux")]
const OTHER_LAST: u16 = 0x11f;

#[cfg(target_os = "linux")]
impl From<evdev::KeyCode> for MouseButton {
    fn from(key: evdev::KeyCode) -> Self {
        match key {
            evdev::KeyCode::BTN_LEFT => MouseButton::Left,
            evdev::KeyCode::BTN_RIGHT => MouseButton::Right,
            evdev::KeyCode::BTN_MIDDLE => MouseButton::Middle,
            evdev::KeyCode::BTN_SIDE => MouseButton::Side,
            evdev::KeyCode::BTN_EXTRA => MouseButton::Extra,
            // The kernel gives mouse button n the code BTN_LEFT + n - 1, up
            // to 16; the codes after that belong to joysticks.
            evdev::KeyCode(code @ OTHER_FIRST..=OTHER_LAST) => {
                MouseButton::Other((code - OTHER_FIRST) as u8 + 6)
            }
            _ => MouseButton::Unknown,
        }
    }
}

#[cfg(target_os = "linux")]
impl MouseButton {
    /// The evdev key code of this button (`None` when it has none).
    pub fn key_code(self) -> Option<evdev::KeyCode> {
        match self {
            MouseButton::Left => Some(evdev::KeyCode::BTN_LEFT),
            MouseButton::Right => Some(evdev::KeyCode::BTN_RIGHT),
            MouseButton::Middle => Some(evdev::KeyCode::BTN_MIDDLE),
            MouseButton::Side => Some(evdev::KeyCode::BTN_SIDE),
            MouseButton::Extra => Some(evdev::KeyCode::BTN_EXTRA),
            MouseButton::Other(n @ 6..=16) => Some(evdev::KeyCode(OTHER_FIRST + u16::from(n) - 6)),
            MouseButton::Other(_) => None,
            MouseButton::Unknown => None,
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use evdev::KeyCode;

    #[test]
    fn test_every_mouse_button_keeps_its_own_identity() {
        let mut seen: Vec<MouseButton> = Vec::new();
        for code in 0x110..=0x11f {
            let button = MouseButton::from(KeyCode(code));
            assert_ne!(button, MouseButton::Unknown, "{:#x}", code);
            assert!(!seen.contains(&button), "{:#x}", code);
            // The key state is looked up by code after dropped reports
            assert_eq!(button.key_code(), Some(KeyCode(code)));
            assert_ne!(button.name(), "unknown");
            seen.push(button);
        }
        assert_eq!(MouseButton::from(KeyCode::BTN_FORWARD).name(), "forward");
        assert_eq!(MouseButton::from(KeyCode::BTN_TASK).label(), "Task");
        assert_eq!(MouseButton::from(KeyCode(0x118)).label(), "Button 9");
        // Keyboard keys and joystick buttons are no mouse buttons
        for code in [KeyCode::KEY_1.0, KeyCode::BTN_TOOL_PEN.0, 0x120, 0x10f] {
            assert_eq!(MouseButton::from(KeyCode(code)), MouseButton::Unknown);
        }
    }
}
