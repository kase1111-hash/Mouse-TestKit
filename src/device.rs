//! Naming the mouse under test
//!
//! [`DeviceInfo`] says which mouse a result belongs to: product name, vendor
//! and product ID, and how it is connected. It is shown in reports and
//! written to exports people pass on, so it never holds what identifies one
//! person's unit: no serial number, no Bluetooth address, no system path.
//! On Windows the name has to be looked up, see [`crate::mouse_name`].
//!
//! [`NoRawInput`] is why no mouse can be read directly, with what to do.

use crate::mouse_name::receiver::{is_wireless_id, Family};
use serde::Serialize;

/// How a mouse is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Connection {
    /// By cable, or through a receiver that is not known to be one: both are
    /// USB to the computer.
    #[serde(rename = "USB")]
    Usb,
    /// Wireless, through a receiver in a USB port.
    #[serde(rename = "USB receiver")]
    UsbReceiver,
    Bluetooth,
    #[serde(rename = "PS/2")]
    Ps2,
    /// Built into the computer (I2C, SPI).
    #[serde(rename = "built-in")]
    BuiltIn,
    /// Made by a program (a remapping tool, a remote desktop).
    #[serde(rename = "software")]
    Software,
    /// The window system's pointer, whatever moves it.
    #[serde(rename = "system pointer")]
    SystemPointer,
    #[serde(rename = "unknown")]
    Unknown,
}

impl Connection {
    /// `None` when it is not known.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Connection::Usb => Some("USB"),
            Connection::UsbReceiver => Some("USB receiver"),
            Connection::Bluetooth => Some("Bluetooth"),
            Connection::Ps2 => Some("PS/2"),
            Connection::BuiltIn => Some("built-in"),
            Connection::Software => Some("made by software"),
            Connection::SystemPointer => Some("which mouse moves it is not known"),
            Connection::Unknown => None,
        }
    }

    /// From an evdev bus type (`BUS_*` in linux/input.h).
    pub fn from_evdev_bus(bus: u16) -> Self {
        match bus {
            0x03 => Connection::Usb,
            0x05 => Connection::Bluetooth,
            0x06 => Connection::Software,
            0x11 => Connection::Ps2,
            0x18 | 0x19 | 0x1c | 0x1d => Connection::BuiltIn,
            _ => Connection::Unknown,
        }
    }
}

/// The mouse a result was measured on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceInfo {
    /// Product name, as far as the system gives one (or the name the user
    /// gave a Bluetooth mouse).
    pub name: String,
    /// USB or Bluetooth vendor and product ID, e.g. `046D:C08B`: the model,
    /// or that of the receiver.
    pub vid_pid: Option<String>,
    pub connection: Connection,
}

impl DeviceInfo {
    /// The window system's pointer, measured when raw input is not used.
    pub fn system_pointer() -> Self {
        Self {
            name: "System pointer".to_string(),
            vid_pid: None,
            connection: Connection::SystemPointer,
        }
    }

    /// From what evdev knows about a device. Only USB and Bluetooth IDs name
    /// a model; the others are made up by the kernel driver.
    pub fn from_evdev(name: &str, connection: Connection, vendor: u16, product: u16) -> Self {
        let has_ids = matches!(connection, Connection::Usb | Connection::Bluetooth);
        let by_receiver = connection == Connection::Usb
            && (Family::of(vendor, product).is_some() || is_wireless_id(vendor, product));
        Self {
            name: String::new(),
            vid_pid: (has_ids && vendor != 0).then(|| format!("{vendor:04X}:{product:04X}")),
            connection: if by_receiver {
                Connection::UsbReceiver
            } else {
                connection
            },
        }
        .with_name(name)
    }

    /// The same mouse under another name. One called a receiver is behind
    /// one.
    pub fn with_name(&self, name: &str) -> Self {
        let name = clean_name(name);
        let connection = match self.connection {
            Connection::Usb if names_a_receiver(&name) => Connection::UsbReceiver,
            known => known,
        };
        Self {
            name,
            vid_pid: self.vid_pid.clone(),
            connection,
        }
    }

    /// The Logitech receiver the mouse is behind, going by the product ID.
    pub fn logitech_receiver(&self) -> Option<Family> {
        let (vendor, product) = self.vid_pid.as_deref()?.split_once(':')?;
        let id = |digits| u16::from_str_radix(digits, 16).ok();
        Family::of(id(vendor)?, id(product)?)
            .filter(|_| matches!(self.connection, Connection::Usb | Connection::UsbReceiver))
    }

    /// `G502 HERO Gaming Mouse (046D:C08B, USB)`.
    pub fn label(&self) -> String {
        self.label_at("")
    }

    /// The label with where the device is attached (if not empty), to tell
    /// two of one model apart: `... (046D:C08B, USB, event5)`.
    pub fn label_at(&self, location: &str) -> String {
        let details: Vec<&str> = self
            .vid_pid
            .as_deref()
            .into_iter()
            .chain(self.connection.label())
            .chain((!location.is_empty()).then_some(location))
            .collect();
        if details.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, details.join(", "))
        }
    }
}

/// More characters than any product name needs. A name is part of one line
/// on every page.
const MAX_NAME_CHARS: usize = 64;

/// A device name fit to show.
fn clean_name(name: &str) -> String {
    shown_name(name).unwrap_or_else(|| "Unnamed mouse".to_string())
}

/// What may be shown of a name, if that is anything: a Bluetooth mouse whose
/// name is not known can be named by its address, which must not end up in a
/// report.
pub(crate) fn shown_name(name: &str) -> Option<String> {
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c.is_control() || is_invisible(c))
        .filter(|w| !w.is_empty() && !is_address(w))
        .collect();
    let name = words.join(" ");
    if name.chars().count() > MAX_NAME_CHARS {
        let start: String = name.chars().take(MAX_NAME_CHARS - 3).collect();
        return Some(format!("{}...", start.trim_end()));
    }
    (!name.is_empty()).then_some(name)
}

/// Characters that show nothing but can garble the text around them (marks
/// for the writing direction), and what stands for bytes that are no text.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fffd}')
}

/// Whether a product name is that of a receiver: "USB Receiver", "2.4G
/// Dongle", "Nano Transceiver".
fn names_a_receiver(name: &str) -> bool {
    let name = name.to_lowercase();
    ["receiver", "transceiver", "dongle"]
        .iter()
        .any(|word| name.contains(word))
}

/// `C0:E3:E4:E8:FD:35`, with dashes, or as 12 digits in a row.
fn is_address(word: &str) -> bool {
    let word = word.trim_matches(|c: char| !c.is_ascii_hexdigit());
    let digits = word.chars().filter(char::is_ascii_hexdigit).count();
    let separators = word.chars().filter(|c| matches!(c, ':' | '-')).count();
    digits == 12 && digits + separators == word.chars().count() && matches!(separators, 0 | 5)
}

/// A mouse as Windows' Raw Input names it: what to call it, and what tells
/// it apart from the other entries of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsDevice {
    pub info: DeviceInfo,
    /// Interface and instance, e.g. `MI_00, instance 7&2a1b&0&0000`.
    pub location: String,
}

/// Describe a Raw Input device by its path alone, which holds no name:
/// [`crate::mouse_name`] looks that up. Formats seen:
///
/// ```text
/// \\?\HID#VID_046D&PID_C08B&MI_00#7&2a1b&0&0000#{...}                 USB
/// \\?\HID#{00001124-...}_VID&0002046d_PID&b013&Col01#8&1c2d&0&0000#{...}
/// \\?\HID#{00001812-...}_Dev_VID&02046d_PID&b35b_REV&0013_c0e3e4e8fd35&Col01#...
/// \\?\ACPI#PNP0F13#4&1c2d&0#{...}                                     PS/2
/// ```
///
/// The third (Bluetooth Low Energy) ends in the mouse's Bluetooth address, so
/// only the parts known to be harmless are kept. `handle` tells entries apart
/// when the path does not.
pub fn windows_device(path: &str, handle: u64) -> WindowsDevice {
    let trimmed = path.trim_start_matches(r"\\?\");
    let mut segments = trimmed.split('#');
    let bus = segments.next().unwrap_or("").to_ascii_uppercase();
    let hardware = segments.next().unwrap_or("").to_ascii_uppercase();
    let instance = segments.next().unwrap_or("");

    // The Bluetooth services a mouse is reached through: HID over classic
    // Bluetooth and HID over GATT (Low Energy)
    let bluetooth = ["{00001124-", "{00001812-"]
        .iter()
        .any(|guid| hardware.contains(guid))
        || bus.starts_with("BTH");
    let vid_pid = match (id_after(&hardware, "VID"), id_after(&hardware, "PID")) {
        (Some(vid), Some(pid)) => Some(format!("{vid}:{pid}")),
        _ => None,
    };
    let remote = hardware.starts_with("RDP") || bus == "TERMINPUT_BUS";
    let connection = if bluetooth {
        Connection::Bluetooth
    } else if remote {
        Connection::Software
    } else if bus == "ACPI" {
        Connection::Ps2
    } else if bus == "HID" && vid_pid.is_some() {
        Connection::Usb
    } else {
        Connection::Unknown
    };
    let name = if remote {
        "Remote desktop mouse".to_string()
    } else if vid_pid.is_some() || bluetooth {
        "Mouse".to_string()
    } else {
        // A short model code such as PNP0F13 or ELAN1200
        match hardware.split('&').next() {
            Some(code) if is_model_code(code) => format!("Mouse {code}"),
            _ => "Mouse".to_string(),
        }
    };
    let mut info = DeviceInfo {
        name,
        vid_pid,
        connection,
    };
    if let Some(receiver) = info.logitech_receiver() {
        info = info.with_name(receiver.name());
    }

    let mut location: Vec<String> = Vec::new();
    let interface: Vec<&str> = hardware
        .split('&')
        .filter(|part| part.starts_with("MI_") || part.starts_with("COL"))
        .collect();
    if !interface.is_empty() {
        location.push(interface.join(" "));
    }
    // An instance ID made by Windows has several short parts and depends on
    // the port; a single or long one can be a serial number or an address
    let generated = instance.contains('&') && instance.split('&').all(|part| part.len() < 12);
    location.push(if generated {
        format!("instance {instance}")
    } else {
        format!("handle {handle:#x}")
    });
    WindowsDevice {
        info,
        location: location.join(", "),
    }
}

/// The ID after `VID` or `PID` in an upper-case hardware ID: USB writes
/// `VID_046D`, Bluetooth `VID&0002046D` with the ID's source in front, so
/// the last four digits are the ID.
fn id_after<'a>(hardware: &'a str, key: &str) -> Option<&'a str> {
    hardware.match_indices(key).find_map(|(at, _)| {
        let rest = hardware[at + key.len()..].strip_prefix(['_', '&'])?;
        let end = rest
            .find(|c: char| !c.is_ascii_hexdigit())
            .unwrap_or(rest.len());
        rest[..end].get(end.checked_sub(4)?..)
    })
}

fn is_model_code(code: &str) -> bool {
    (3..=10).contains(&code.len()) && code.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Why no mouse can be read directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRawInput {
    /// Linux: `/dev/input` is missing or holds no devices.
    NoInputDevices,
    /// Linux: this many input devices may not be opened by this user.
    Denied(usize),
    /// Input devices are readable, but none of them is a mouse.
    NoMouse,
    /// Windows refused to send this program raw mouse input.
    RegistrationFailed,
    /// This platform has no raw reader (macOS).
    Unsupported,
}

/// How to get at devices the user may not open. The second command is for
/// systems that keep their groups in /usr/lib/group, where usermod does not
/// look; it adds nothing when run twice.
pub const INPUT_GROUP_ADVICE: &str = "Add your user to the 'input' group, then log out and back in:
    sudo usermod -aG input $USER
If it says the group does not exist (Bazzite, Silverblue, Kinoite), first run:
    grep -q '^input:' /etc/group || getent group input | sudo tee -a /etc/group
Programs you run can then read every input device, the keyboard included.";

impl NoRawInput {
    /// Why a scan of `/dev/input` found no mouse, from the number of event
    /// nodes there and how many of them could not be opened for lack of
    /// permission.
    pub fn after_scan(nodes: usize, denied: usize) -> Self {
        match (nodes, denied) {
            (_, 1..) => NoRawInput::Denied(denied),
            (0, 0) => NoRawInput::NoInputDevices,
            _ => NoRawInput::NoMouse,
        }
    }

    /// What is the matter and what to do about it.
    pub fn explain(self) -> String {
        match self {
            NoRawInput::NoInputDevices => "This system has no input devices for programs to read (/dev/input is missing or empty), as in a container, in WSL or on a server. Run Mouse TRAP on the computer the mouse is connected to.".to_string(),
            NoRawInput::Denied(devices) => format!(
                "{devices} input device(s) cannot be read: permission denied. {INPUT_GROUP_ADVICE}"
            ),
            NoRawInput::NoMouse => "No mouse is connected: none of the input devices found is one. Check the cable or receiver; a wireless mouse may be switched off, asleep or out of battery.".to_string(),
            NoRawInput::RegistrationFailed => "Windows did not give this program raw mouse input. Close other mouse software and start Mouse TRAP again.".to_string(),
            NoRawInput::Unsupported => "Mouse TRAP cannot read a mouse directly on this system. Timing can only be tested on Linux or Windows.".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUID: &str = "{378de44c-56ef-11d1-bc8c-00a0c91405dd}";

    #[test]
    fn a_usb_mouse_is_named_by_model_and_connection() {
        let path = format!(r"\\?\HID#VID_046D&PID_C08B&MI_00#7&2a1b3c&0&0000#{GUID}");
        let d = windows_device(&path, 1);
        assert_eq!(d.info.label(), "Mouse (046D:C08B, USB)");
        assert_eq!(d.location, "MI_00, instance 7&2a1b3c&0&0000");
        // Case and separator do not matter
        let d = windows_device(r"\\?\hid#vid&1532_pid&0084#7&1&0&0#{...}", 1);
        assert_eq!(d.info.vid_pid.as_deref(), Some("1532:0084"));
        assert_eq!(d.info.connection, Connection::Usb);
        // Nothing after the model: the handle tells entries apart
        let d = windows_device(r"\\?\HID#VID_1234&PID_0001", 0x20);
        assert_eq!(d.info.label(), "Mouse (1234:0001, USB)");
        assert_eq!(d.location, "handle 0x20");
    }

    #[test]
    fn bluetooth_mice_are_recognised_and_their_address_is_dropped() {
        let low_energy = format!(
            r"\\?\HID#{{00001812-0000-1000-8000-00805f9b34fb}}_Dev_VID&02046d_PID&b35b_REV&0013_c0e3e4e8fd35&Col01#9&b7ebdfd&0&0000#{GUID}"
        );
        let d = windows_device(&low_energy, 1);
        assert_eq!(d.info.label(), "Mouse (046D:B35B, Bluetooth)");
        assert_eq!(d.location, "COL01, instance 9&b7ebdfd&0&0000");
        let classic = format!(
            r"\\?\HID#{{00001124-0000-1000-8000-00805F9B34FB}}_VID&0002046d_PID&b013&Col01#8&1c2d&4&0000#{GUID}"
        );
        assert_eq!(
            windows_device(&classic, 1).info.label(),
            "Mouse (046D:B013, Bluetooth)"
        );
        // An address or a serial number as the instance is not shown either
        let odd = format!(r"\\?\HID#VID_046D&PID_C08B#8&1&0&C0E3E4E8FD35_0#{GUID}");
        assert_eq!(windows_device(&odd, 0x7).location, "handle 0x7");
        let serial = format!(r"\\?\HID#VID_046D&PID_C08B#1234567890AB#{GUID}");
        assert_eq!(windows_device(&serial, 0x7).location, "handle 0x7");
        for path in [low_energy, classic, odd, serial] {
            let d = windows_device(&path, 1);
            let shown = format!("{} {}", d.info.label(), d.location).to_lowercase();
            for secret in ["c0e3e4e8fd35", "1234567890ab", "00805f9b34fb"] {
                assert!(!shown.contains(secret), "{shown}");
            }
        }
    }

    #[test]
    fn other_windows_mice_say_what_is_known() {
        let d = windows_device(r"\\?\ACPI#PNP0F13#4&1&0#{...}", 0x10);
        assert_eq!(d.info.label(), "Mouse PNP0F13 (PS/2)");
        assert_eq!(d.location, "instance 4&1&0");
        let d = windows_device(r"\\?\HID#ELAN1200&Col01#5&1&0&0000#{...}", 1);
        assert_eq!(d.info.label(), "Mouse ELAN1200");
        let d = windows_device(r"\\?\Root#RDP_MOU#0000#{...}", 1);
        assert_eq!(d.info.label(), "Remote desktop mouse (made by software)");
        let d = windows_device("", 3);
        assert_eq!(
            (d.info.label().as_str(), &*d.location),
            ("Mouse", "handle 0x3")
        );
    }

    #[test]
    fn evdev_devices_are_named_without_made_up_ids() {
        let info = |name, bus, v, p| {
            DeviceInfo::from_evdev(name, Connection::from_evdev_bus(bus), v, p).label()
        };
        assert_eq!(
            info("Logitech G502 HERO Gaming Mouse", 0x03, 0x046d, 0xc08b),
            "Logitech G502 HERO Gaming Mouse (046D:C08B, USB)"
        );
        assert_eq!(
            info("MX Master 3 Mouse", 0x05, 0x046d, 0xb023),
            "MX Master 3 Mouse (046D:B023, Bluetooth)"
        );
        // Behind a receiver, by the IDs or by the name
        assert_eq!(
            info("Logitech USB Receiver Mouse", 0x03, 0x046d, 0xc548),
            "Logitech USB Receiver Mouse (046D:C548, USB receiver)"
        );
        assert_eq!(
            info("Logitech MX Master 3", 0x03, 0x046d, 0x4082),
            "Logitech MX Master 3 (046D:4082, USB receiver)"
        );
        assert_eq!(
            info("Compx 2.4G Receiver Mouse", 0x03, 0x25a7, 0xfa07),
            "Compx 2.4G Receiver Mouse (25A7:FA07, USB receiver)"
        );
        // The PS/2 driver's own numbers are no model
        assert_eq!(
            info("ImPS/2 Generic Wheel Mouse", 0x11, 2, 5),
            "ImPS/2 Generic Wheel Mouse (PS/2)"
        );
        assert_eq!(info("Pad", 0x42, 1, 2), "Pad");
        let pad = DeviceInfo::from_evdev("Pad", Connection::Unknown, 0, 0);
        assert_eq!(pad.label_at("event3"), "Pad (event3)");
    }

    #[test]
    fn a_bluetooth_address_as_the_name_is_not_shown() {
        for name in ["C0:E3:E4:E8:FD:35", "c0-e3-e4-e8-fd-35", "C0E3E4E8FD35"] {
            assert_eq!(clean_name(name), "Unnamed mouse");
            assert_eq!(clean_name(&format!("Mouse {name}")), "Mouse");
        }
        assert_eq!(clean_name("  "), "Unnamed mouse");
        // Model numbers stay
        for name in ["G502 X PLUS", "MX518", "Mouse 1000-2000", "M720 12:34"] {
            assert_eq!(clean_name(name), name);
        }
    }

    #[test]
    fn names_are_kept_short_and_plain() {
        assert_eq!(
            clean_name("Dave's\u{202e} MX\tMaster\u{0}"),
            "Dave's MX Master"
        );
        assert_eq!(clean_name("\u{fffd}\u{fffd}"), "Unnamed mouse");
        assert_eq!(clean_name("Мышь Васи"), "Мышь Васи");
        let long = clean_name(&"Мышь ".repeat(60));
        assert!(long.chars().count() <= MAX_NAME_CHARS, "{long}");
        assert!(long.starts_with("Мышь Мышь"), "{long}");
        assert!(long.ends_with("..."), "{long}");
        let exact = "x".repeat(MAX_NAME_CHARS);
        assert_eq!(clean_name(&exact), exact);
    }

    #[test]
    fn a_logitech_receiver_is_recognised_by_its_path() {
        let path = |ids: &str| format!(r"\\?\HID#{ids}&MI_01&Col01#8&2f0d&0&0000#{GUID}");
        let label = |ids| windows_device(&path(ids), 1).info.label();
        for (ids, expected) in [
            (
                "VID_046D&PID_C548",
                "Logi Bolt receiver (046D:C548, USB receiver)",
            ),
            (
                "VID_046D&PID_C52B",
                "Logitech Unifying receiver (046D:C52B, USB receiver)",
            ),
            ("VID_046D&PID_C08B", "Mouse (046D:C08B, USB)"),
            ("VID_1532&PID_C548", "Mouse (1532:C548, USB)"),
        ] {
            assert_eq!(label(ids), expected);
        }
        let bluetooth = DeviceInfo::from_evdev("M", Connection::Bluetooth, 0x046d, 0xc548);
        assert_eq!(bluetooth.logitech_receiver(), None);
    }

    #[test]
    fn help_follows_the_cause() {
        let denied = NoRawInput::Denied(4).explain();
        assert!(denied.contains("usermod -aG input"), "{denied}");
        assert!(denied.contains("getent group input"), "{denied}");
        assert!(denied.contains("keyboard included"), "{denied}");
        // The group helps nobody without a permission problem
        for other in [
            NoRawInput::NoInputDevices,
            NoRawInput::NoMouse,
            NoRawInput::RegistrationFailed,
            NoRawInput::Unsupported,
        ] {
            assert!(!other.explain().contains("group"), "{}", other.explain());
        }
        assert!(NoRawInput::NoInputDevices.explain().contains("WSL"));

        assert_eq!(NoRawInput::after_scan(0, 0), NoRawInput::NoInputDevices);
        assert_eq!(NoRawInput::after_scan(5, 0), NoRawInput::NoMouse);
        assert_eq!(NoRawInput::after_scan(5, 3), NoRawInput::Denied(3));
    }

    #[test]
    fn exports_hold_only_name_model_and_connection() {
        let info = DeviceInfo::from_evdev("G305", Connection::Usb, 0x046d, 0xc53f);
        assert_eq!(
            serde_json::to_string(&info).unwrap(),
            r#"{"name":"G305","vid_pid":"046D:C53F","connection":"USB receiver"}"#
        );
    }
}
