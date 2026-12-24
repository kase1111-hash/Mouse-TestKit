//! Finding out what a mouse is called on Windows
//!
//! Raw Input only gives a device path with the model's number in it. The
//! name comes from elsewhere, and where depends on how the mouse is
//! connected: the mouse itself (USB), the list of Bluetooth devices, or the
//! receiver it is paired with ([`receiver`]).
//!
//! Asking takes milliseconds, or seconds when something does not answer, so
//! nothing that reads the mouse may wait for it: [`serve`] runs on a thread
//! of its own. Failing is normal and leaves the plain name.
//!
//! `windows` collects the [`Facts`]; what they say is decided here, in plain
//! functions that are tested on every system.

pub mod receiver;
#[cfg(target_os = "windows")]
pub mod windows;

use crate::device::{shown_name, Connection, DeviceInfo};
use receiver::{name_behind, names_a_mouse, Paired};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

/// What Windows and the devices say about a mouse. All of it may be missing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// What the mouse (or its receiver) says about itself.
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    /// The name in Windows' list of Bluetooth devices. The user can change it.
    pub bluetooth_name: Option<String>,
    /// The model number a Bluetooth Low Energy mouse reports.
    pub bluetooth_model: Option<String>,
    /// The product name Windows read when the USB device was plugged in.
    pub bus_description: Option<String>,
    /// What is paired with the (Logitech) receiver.
    pub paired: Option<Vec<Paired>>,
}

/// What a look-up found out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub info: DeviceInfo,
    /// Asking again would change nothing.
    pub settled: bool,
}

/// The mouse that is `plain` by its path alone, named after `facts`.
pub fn name_from(plain: &DeviceInfo, facts: &Facts) -> Named {
    if let Some(family) = plain.logitech_receiver() {
        let name = match &facts.paired {
            Some(paired) => name_behind(family, paired),
            None => family.name().to_string(),
        };
        return Named {
            info: plain.with_name(&name),
            settled: !family.can_be_asked() || facts.paired.as_deref().is_some_and(names_a_mouse),
        };
    }
    let by_maker = |name: &String| with_maker(facts.manufacturer.as_deref(), name);
    let (listed, other) = match plain.connection {
        Connection::Bluetooth => (&facts.bluetooth_name, &facts.bluetooth_model),
        _ => (&None, &facts.bus_description),
    };
    // Judged without the maker, who would make an empty or meaningless one
    // look like a name and hide the next
    let own = [&facts.product, other].into_iter().flatten();
    let known = (listed.clone().filter(|name| says_which(name)))
        .or_else(|| own.clone().find(|name| says_which(name)).map(by_maker));
    // A USB mouse says the same every time, and is not to be bothered while
    // it is tested. The Bluetooth list fills in on its own.
    let settled = known.is_some() || plain.connection != Connection::Bluetooth;
    // "USB Mouse" will do together with its maker, or just "Mouse"
    let name = known.or_else(|| {
        let generic = own.clone().find(|name| shown_name(name).is_some());
        Some(by_maker(generic.unwrap_or(&plain.name))).filter(|name| says_which(name))
    });
    Named {
        info: name.map_or_else(|| plain.clone(), |name| plain.with_name(&name)),
        settled,
    }
}

/// `product` with its maker in front, unless it names the maker itself.
fn with_maker(maker: Option<&str>, product: &str) -> String {
    let maker = maker.and_then(shown_name).unwrap_or_default();
    // "HP, Inc" is the maker of the "HP USB Optical Mouse"
    let brand = maker.split(' ').next().unwrap_or("").to_lowercase();
    let brand = brand.trim_matches(|c: char| !c.is_alphanumeric());
    let is_word = maker.chars().filter(|c| c.is_alphabetic()).count() >= 2;
    if !is_word || !says_which(&maker) || product.to_lowercase().contains(brand) {
        product.to_string()
    } else {
        format!("{maker} {product}")
    }
}

/// Whether a name says more than what kind of device it is. "HID-compliant
/// mouse" does not, nor does "Bluetooth c0:e3:e4:e8:fd:35", which Windows
/// makes up for a device without a name.
fn says_which(name: &str) -> bool {
    const SAYS_NOTHING: [&str; 17] = [
        "ble",
        "bluetooth",
        "compliant",
        "composite",
        "device",
        "energy",
        "gatt",
        "generic",
        "hid",
        "input",
        "le",
        "low",
        "mouse",
        "service",
        "unknown",
        "unnamed",
        "usb",
    ];
    shown_name(name).is_some_and(|name| {
        name.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| !word.is_empty() && !SAYS_NOTHING.contains(&word))
    })
}

/// The device instance ID in a HID interface path: `\\?\HID#A#B#{class}` is
/// `HID\A\B`. None for a device that is not a HID one (PS/2, remote
/// desktop): it has no name to ask for.
pub fn instance_id(path: &str) -> Option<String> {
    let path = path.strip_prefix(r"\\?\")?;
    let (device, _class) = path.rsplit_once("#{")?;
    let is_hid = |bus: &str| bus.eq_ignore_ascii_case("HID#");
    device
        .get(..4)
        .is_some_and(is_hid)
        .then(|| device.replace('#', r"\"))
}

/// `USB\VID_046D&PID_C548` of `USB\VID_046D&PID_C548&MI_01\7&2a1b&0&0001`.
fn usb_model(instance_id: &str) -> Option<String> {
    let mut parts = instance_id.split('\\');
    let (bus, hardware) = (parts.next()?, parts.next()?.to_ascii_uppercase());
    let mut ids = hardware.split('&');
    let (vendor, product) = (ids.next()?, ids.next()?);
    let usb = bus.eq_ignore_ascii_case("USB");
    (usb && vendor.starts_with("VID_") && product.starts_with("PID_"))
        .then(|| format!("{vendor}&{product}"))
}

/// Of the devices a HID interface hangs off (`parents`, the nearest first),
/// which one is the USB device in the user's hand: past the interfaces of
/// one with several, but not as far as the hub it is plugged into.
pub fn usb_device(parents: &[String]) -> Option<usize> {
    let first = parents.iter().position(|id| usb_model(id).is_some())?;
    let model = usb_model(&parents[first]);
    let same = parents[first..].iter().take_while(|id| {
        let of_parent = usb_model(id);
        of_parent == model
    });
    Some(first + same.count() - 1)
}

/// Which of the `parents` is a Bluetooth Low Energy device itself (and not
/// one of its services).
pub fn bluetooth_device(parents: &[String]) -> Option<usize> {
    parents
        .iter()
        .position(|id| id.to_ascii_uppercase().starts_with(r"BTHLE\DEV_"))
}

/// Whether `other` is the Bluetooth device that `service` (its mouse part)
/// belongs to. Classic Bluetooth lists the two side by side, and only the
/// address says that they belong together:
///
/// ```text
/// BTHENUM\{00001124-...}_VID&0002046d_PID&b013\7&1c2d&0&C0E3E4E8FD35_C00000000
/// BTHENUM\DEV_C0E3E4E8FD35\7&1c2d&0&BLUETOOTHDEVICE_C0E3E4E8FD35
/// ```
pub fn is_bluetooth_device_of(service: &str, other: &str) -> bool {
    let other = other.to_ascii_uppercase();
    let address = other
        .strip_prefix(r"BTHENUM\DEV_")
        .and_then(|rest| rest.split('\\').next())
        .filter(|address| address.len() == 12);
    let service = service.to_ascii_uppercase();
    let instance = service
        .strip_prefix(r"BTHENUM\")
        .and_then(|rest| rest.rsplit('\\').next());
    address
        .zip(instance)
        .is_some_and(|(address, instance)| instance.contains(address))
}

/// How long after a look-up that did not settle the name to look again: a
/// receiver just plugged in is not complete at once, and another program can
/// keep it busy.
pub const LOOK_AGAIN_AFTER: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// A mouse whose name is wanted.
#[derive(Debug, Clone)]
pub struct Request {
    /// Whatever the asker knows it by. A new request with the same one
    /// takes the place of an older one.
    pub id: u64,
    pub path: String,
    /// What the path alone says.
    pub plain: DeviceInfo,
}

struct Waiting {
    request: Request,
    due: Instant,
    /// Look-ups done so far.
    looked: usize,
}

/// Look up the names asked for, one mouse at a time, again after each of the
/// `again` pauses while a name is not settled. `answer` gets what each look-up
/// found ([`Named::settled`] on the last one). Ends when nobody can ask any
/// more, or when `answer` says (false) that nobody listens.
pub fn serve(
    requests: &Receiver<Request>,
    again: &[Duration],
    mut look_up: impl FnMut(&Request) -> Named,
    mut answer: impl FnMut(&Request, Named) -> bool,
) {
    let mut waiting: Vec<Waiting> = Vec::new();
    loop {
        // Requests come first: they are for mice without any name yet
        let next = waiting.iter().map(|w| w.due).min();
        let request = match next {
            Some(due) => requests.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => requests.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match request {
            Ok(request) => {
                waiting.retain(|w| w.request.id != request.id);
                waiting.push(Waiting {
                    request,
                    due: Instant::now(),
                    looked: 0,
                });
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let Some(at) = waiting.iter().position(|w| Some(w.due) == next) else {
            continue;
        };
        let mut found = look_up(&waiting[at].request);
        let pause = again.get(waiting[at].looked);
        found.settled |= pause.is_none();
        let settled = found.settled;
        if !answer(&waiting[at].request, found) {
            return;
        }
        match pause.filter(|_| !settled) {
            Some(&pause) => {
                waiting[at].looked += 1;
                waiting[at].due = Instant::now() + pause;
            }
            None => {
                waiting.swap_remove(at);
            }
        }
    }
}

/// The names of these mice (device path and plain name), for a caller that
/// has nothing else to do meanwhile. After `limit` it goes on with the names
/// known by then: a look-up can hang in a driver, and then the thread stays
/// behind until it returns. Otherwise the thread has ended.
pub fn look_up_within(
    mice: Vec<(String, DeviceInfo)>,
    limit: Duration,
    again: &'static [Duration],
    look_up: impl FnMut(&Request) -> Named + Send + 'static,
) -> Vec<DeviceInfo> {
    let give_up = Instant::now() + limit;
    let mut names: Vec<DeviceInfo> = mice.iter().map(|(_, plain)| plain.clone()).collect();
    let (ask, requests) = mpsc::channel();
    let (tell, answers) = mpsc::channel();
    let thread = thread::Builder::new()
        .name("mouse-names".into())
        .spawn(move || {
            serve(&requests, again, look_up, |request, named| {
                tell.send((request.id, named)).is_ok()
            });
        });
    let Ok(thread) = thread else {
        return names;
    };
    let mut open = mice.len();
    for (id, (path, plain)) in (0..).zip(mice) {
        // It cannot fail while the thread waits for requests
        let _ = ask.send(Request { id, path, plain });
    }
    while open > 0 {
        let left = give_up.saturating_duration_since(Instant::now());
        let Ok((id, named)) = answers.recv_timeout(left) else {
            break;
        };
        names[id as usize] = named.info;
        open -= usize::from(named.settled);
    }
    drop(ask);
    if open == 0 {
        let _ = thread.join();
    }
    names
}

#[cfg(test)]
mod tests {
    use super::receiver::tests::FakeReceiver;
    use super::receiver::{paired_devices, Family, Kind};
    use super::*;
    use crate::device::windows_device;

    const GUID: &str = "{378de44c-56ef-11d1-bc8c-00a0c91405dd}";

    fn usb(ids: &str) -> DeviceInfo {
        windows_device(&format!(r"\\?\HID#{ids}&MI_00#7&2a1b3c&0&0000#{GUID}"), 1).info
    }

    fn low_energy() -> DeviceInfo {
        let path = format!(
            r"\\?\HID#{{00001812-0000-1000-8000-00805f9b34fb}}_Dev_VID&02046d_PID&b034_REV&0015_c0e3e4e8fd35&Col01#9&b7ebdfd&0&0000#{GUID}"
        );
        windows_device(&path, 1).info
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_string())
    }

    fn label(plain: &DeviceInfo, facts: &Facts) -> (String, bool) {
        let named = name_from(plain, facts);
        (named.info.label(), named.settled)
    }

    #[test]
    fn a_bluetooth_mouse_is_called_what_windows_lists_it_as() {
        let mut facts = Facts {
            manufacturer: some("Logitech"),
            bluetooth_name: some("MX Master 3S"),
            bluetooth_model: some("MR0077"),
            ..Facts::default()
        };
        let named = "MX Master 3S (046D:B034, Bluetooth)".to_string();
        assert_eq!(label(&low_energy(), &facts), (named, true));
        // Without a name of its own: the model number, never the address
        for unnamed in ["Bluetooth c0:e3:e4:e8:fd:35", "C0E3E4E8FD35", " \0"] {
            facts.bluetooth_name = some(unnamed);
            let model = "Logitech MR0077 (046D:B034, Bluetooth)".to_string();
            assert_eq!(label(&low_energy(), &facts), (model, true));
        }
        facts.bluetooth_model = None;
        let maker = "Logitech Mouse (046D:B034, Bluetooth)".to_string();
        assert_eq!(label(&low_energy(), &facts), (maker, false));
        // Classic Bluetooth: the mouse's own name when it is not listed
        facts.product = some("Bluetooth Travel Mouse");
        assert_eq!(
            name_from(&low_energy(), &facts).info.name,
            "Logitech Bluetooth Travel Mouse"
        );
    }

    #[test]
    fn a_usb_mouse_is_called_what_it_says() {
        let name = |maker: &str, product: &str| {
            let facts = Facts {
                manufacturer: some(maker),
                product: some(product),
                ..Facts::default()
            };
            name_from(&usb("VID_1532&PID_0084"), &facts).info.name
        };
        for (maker, product, expected) in [
            (
                "Logitech",
                "G502 HERO Gaming Mouse",
                "Logitech G502 HERO Gaming Mouse",
            ),
            ("Razer", "Razer DeathAdder V2", "Razer DeathAdder V2"),
            (
                "SteelSeries ApS",
                "SteelSeries Rival 3",
                "SteelSeries Rival 3",
            ),
            ("PixArt", "USB Optical Mouse", "PixArt USB Optical Mouse"),
            ("Logitech", "USB Mouse", "Logitech USB Mouse"),
            ("HP, Inc", "HP USB Optical Mouse", "HP USB Optical Mouse"),
            // A maker that says nothing
            ("", "Gaming Mouse", "Gaming Mouse"),
            ("1", "Gaming Mouse", "Gaming Mouse"),
            ("USB", "Gaming  Mouse\n", "Gaming Mouse"),
            // Nor does the name: the model number has to do
            ("", "HID-compliant mouse", "Mouse"),
            ("HID", "USB Input Device", "Mouse"),
            ("", "", "Mouse"),
            // Only the maker is known
            ("Logitech", "", "Logitech Mouse"),
            ("Logitech", " \0", "Logitech Mouse"),
        ] {
            assert_eq!(name(maker, product), expected, "{maker} / {product}");
        }
        // What Windows noted when it was plugged in, when it does not say
        let facts = Facts {
            manufacturer: some("Razer"),
            bus_description: some("DeathAdder V2"),
            ..Facts::default()
        };
        let named = name_from(&usb("VID_1532&PID_0084"), &facts);
        assert_eq!(named.info.label(), "Razer DeathAdder V2 (1532:0084, USB)");
        assert!(named.settled);
        // One without a name is not asked over and over
        assert!(name_from(&usb("VID_1532&PID_0084"), &Facts::default()).settled);
    }

    #[test]
    fn an_answer_that_says_nothing_does_not_hide_the_next() {
        for product in [None, some(""), some(" \0"), some("HID-compliant mouse")] {
            let mut facts = Facts {
                manufacturer: some("Logitech"),
                product: product.clone(),
                bluetooth_model: some("MR0077"),
                bus_description: some("USB Optical Mouse"),
                ..Facts::default()
            };
            assert_eq!(
                label(&usb("VID_046D&PID_C077"), &facts).0,
                "Logitech USB Optical Mouse (046D:C077, USB)",
                "{product:?}"
            );
            let named = "Logitech MR0077 (046D:B034, Bluetooth)".to_string();
            assert_eq!(label(&low_energy(), &facts), (named, true), "{product:?}");
            // Windows may have the name in its list a moment later
            facts.bluetooth_model = None;
            assert!(!name_from(&low_energy(), &facts).settled, "{product:?}");
        }
    }

    #[test]
    fn a_mouse_behind_a_receiver_is_called_what_the_receiver_says() {
        let mut facts = Facts {
            manufacturer: some("Logitech"),
            product: some("USB Receiver"),
            ..Facts::default()
        };
        let bolt = usb("VID_046D&PID_C548");
        assert_eq!(bolt.label(), "Logi Bolt receiver (046D:C548, USB receiver)");
        // It did not answer: worth another try
        let named = (bolt.label(), false);
        assert_eq!(label(&bolt, &facts), named);
        let mut receiver = FakeReceiver::bolt(&[(1, 2, "MX Master 3S"), (2, 1, "MX Keys")]);
        facts.paired = paired_devices(&mut receiver, Family::Bolt);
        let named = ("MX Master 3S (046D:C548, USB receiver)".to_string(), true);
        assert_eq!(label(&bolt, &facts), named);
        // Several: said, not guessed
        facts.paired = Some(vec![
            Paired {
                kind: Kind::Pointing,
                name: some("MX Master 3S"),
            };
            2
        ]);
        assert_eq!(
            label(&bolt, &facts).0,
            "MX Master 3S, one of 2 paired (046D:C548, USB receiver)"
        );
        // There is a mouse, so a list without one is not complete yet
        for paired in [
            vec![],
            vec![Paired {
                kind: Kind::Other,
                name: some("MX Keys"),
            }],
        ] {
            facts.paired = Some(paired);
            assert!(!name_from(&bolt, &facts).settled);
        }
        // An old one cannot be asked, so nothing is left to try
        let old = usb("VID_046D&PID_C517");
        assert!(name_from(&old, &Facts::default()).settled);
        // Another brand's receiver has only its own name
        let facts = Facts {
            manufacturer: some("Compx"),
            product: some("2.4G Wireless Receiver"),
            ..Facts::default()
        };
        assert_eq!(
            label(&usb("VID_25A7&PID_FA07"), &facts),
            (
                "Compx 2.4G Wireless Receiver (25A7:FA07, USB receiver)".to_string(),
                true
            )
        );
    }

    #[test]
    fn the_devices_above_a_hid_interface_are_told_apart() {
        let path = format!(r"\\?\HID#VID_046D&PID_C548&MI_01&Col01#8&2f0d&0&0000#{GUID}");
        assert_eq!(
            instance_id(&path).as_deref(),
            Some(r"HID\VID_046D&PID_C548&MI_01&Col01\8&2f0d&0&0000")
        );
        let low_energy = r"\\?\hid#{00001812-0000-1000-8000-00805f9b34fb}_Dev_VID&02046d_PID&b034_REV&0015_c0e3e4e8fd35&Col01#9&b7&0&0000#{378de44c-56ef-11d1-bc8c-00a0c91405dd}";
        assert_eq!(
            instance_id(low_energy).as_deref(),
            Some(
                r"hid\{00001812-0000-1000-8000-00805f9b34fb}_Dev_VID&02046d_PID&b034_REV&0015_c0e3e4e8fd35&Col01\9&b7&0&0000"
            )
        );
        for other in [
            r"\\?\ACPI#PNP0F13#4&1&0#{378de44c-56ef-11d1-bc8c-00a0c91405dd}",
            r"\\?\Root#RDP_MOU#0000#{378de44c-56ef-11d1-bc8c-00a0c91405dd}",
            r"\\?\WINE_MOUSE",
            r"\\?\HID",
            "",
        ] {
            assert_eq!(instance_id(other), None, "{other}");
        }

        let ids = |ids: &[&str]| -> Vec<String> { ids.iter().map(|s| s.to_string()).collect() };
        // A receiver in a hub: past its interface, not as far as the hub
        let receiver = ids(&[
            r"USB\VID_046D&PID_C548&MI_01\7&2a1b&0&0001",
            r"USB\VID_046D&PID_C548\6&1c2d&0&2",
            r"USB\VID_05E3&PID_0610\5&99&0&1",
            r"USB\ROOT_HUB30\4&88&0&0",
        ]);
        assert_eq!(usb_device(&receiver), Some(1));
        let simple = ids(&[r"usb\vid_1532&pid_0084\5&1", r"USB\ROOT_HUB30\4&88&0&0"]);
        assert_eq!(usb_device(&simple), Some(0));
        assert_eq!(usb_device(&ids(&[r"ACPI\PNP0C50\1"])), None);
        assert_eq!(usb_device(&[]), None);

        let mouse = ids(&[
            r"BTHLEDEVICE\{00001812-0000-1000-8000-00805F9B34FB}_DEV_VID&02046D_PID&B034\9&1&0&1E",
            r"BTHLE\DEV_C0E3E4E8FD35\8&1&0&C0E3E4E8FD35",
            r"BTH\MS_BTHLE\7&1&0&3",
        ]);
        assert_eq!(bluetooth_device(&mouse), Some(1));
        assert_eq!(usb_device(&mouse), None);
        assert_eq!(bluetooth_device(&receiver), None);
    }

    #[test]
    fn a_classic_bluetooth_device_is_found_by_its_address() {
        let service = r"BTHENUM\{00001124-0000-1000-8000-00805f9b34fb}_VID&0002046d_PID&b013\7&1c2d&0&C0E3E4E8FD35_C00000000";
        let device = r"BTHENUM\Dev_C0E3E4E8FD35\7&1c2d&0&BluetoothDevice_C0E3E4E8FD35";
        assert!(is_bluetooth_device_of(service, device));
        for other in [
            r"BTHENUM\Dev_C0E3E4E8FD36\7&1c2d&0&BluetoothDevice_C0E3E4E8FD36",
            r"BTHENUM\Dev_\7&1c2d&0",
            r"BTH\MS_BTHBRB\7&1c2d&0&1",
            service,
            "",
        ] {
            assert!(!is_bluetooth_device_of(service, other), "{other}");
        }
        assert!(!is_bluetooth_device_of("", device));
    }

    fn request(id: u64) -> Request {
        Request {
            id,
            path: format!("path {id}"),
            plain: usb("VID_046D&PID_C548"),
        }
    }

    fn found(name: &str, settled: bool) -> Named {
        Named {
            info: usb("VID_046D&PID_C548").with_name(name),
            settled,
        }
    }

    #[test]
    fn an_unsettled_name_is_looked_up_again() {
        let (ask, requests) = mpsc::channel();
        for id in [1, 2] {
            ask.send(request(id)).unwrap();
        }
        let mut ask = Some(ask);
        let mut looked = Vec::new();
        let mut told = Vec::new();
        // Mouse 1 is known at the third look, mouse 2 at once
        let again = [Duration::from_millis(1); 3];
        serve(
            &requests,
            &again,
            |request| {
                looked.push(request.id);
                let third = looked.iter().filter(|id| **id == 1).count() == 3;
                found("Mouse", request.id == 2 || third)
            },
            |request, named| {
                told.push((request.id, named.settled));
                if told.iter().filter(|(_, settled)| *settled).count() == 2 {
                    ask = None;
                }
                true
            },
        );
        told.sort();
        assert_eq!(told, [(1, false), (1, false), (1, true), (2, true)]);

        // One that never settles is given up after the last look
        let (ask, requests) = mpsc::channel();
        ask.send(request(7)).unwrap();
        let mut ask = Some(ask);
        let mut told = Vec::new();
        serve(
            &requests,
            &again,
            |_| found("Mouse", false),
            |_, named| {
                told.push(named.settled);
                if named.settled {
                    ask = None;
                }
                true
            },
        );
        assert_eq!(told, [false, false, false, true]);
    }

    #[test]
    fn serving_ends_when_nobody_listens() {
        let (ask, requests) = mpsc::channel();
        ask.send(request(1)).unwrap();
        ask.send(request(2)).unwrap();
        let mut answers = 0;
        serve(
            &requests,
            &LOOK_AGAIN_AFTER,
            |_| found("Mouse", false),
            |_, _| {
                answers += 1;
                false
            },
        );
        assert_eq!(answers, 1);
    }

    #[test]
    fn a_look_up_that_hangs_does_not_hold_up_the_caller() {
        let mice = |count: u64| -> Vec<(String, DeviceInfo)> {
            (0..count)
                .map(|id| (format!("path {id}"), request(id).plain))
                .collect()
        };
        let names = |infos: Vec<DeviceInfo>| -> Vec<String> {
            infos.into_iter().map(|info| info.name).collect()
        };
        let quick = look_up_within(mice(2), Duration::from_secs(20), &[], |request| {
            found(&format!("G{}", request.id + 1), true)
        });
        assert_eq!(names(quick), ["G1", "G2"]);

        // The second one never comes back
        let started = Instant::now();
        let stuck = look_up_within(mice(2), Duration::from_millis(100), &[], |request| {
            if request.id == 1 {
                thread::sleep(Duration::from_secs(3));
            }
            found("G1", true)
        });
        assert_eq!(names(stuck), ["G1", "Logi Bolt receiver"]);
        assert!(started.elapsed() < Duration::from_secs(2));
        let none = look_up_within(Vec::new(), Duration::ZERO, &[], |_| found("", true));
        assert!(none.is_empty());
    }
}
