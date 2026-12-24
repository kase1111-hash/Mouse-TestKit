//! What is paired with a Logitech receiver
//!
//! To the computer every mouse behind a receiver is "USB Receiver". The
//! receiver knows better: it keeps the kind and the name of each device
//! paired with it, and tells a program that asks (HID++ 1.0, register 0xB5).
//! It answers itself, so the mouse may be asleep.
//!
//! Registers are only read here, never written, and pairing is not touched.
//! Other programs (Logi Options+) talk to the receiver at the same time and
//! everybody sees every answer: what does not answer our question is skipped.
//! An answer that does not come, or makes no sense, means "not known".

use std::time::{Duration, Instant};

const LOGITECH: u16 = 0x046d;

/// HID++ reports: a short one is 7 bytes long and a long one 20.
const SHORT_REPORT: u8 = 0x10;
const LONG_REPORT: u8 = 0x11;
/// The "device number" of the receiver itself.
const RECEIVER: u8 = 0xff;
const GET_LONG_REGISTER: u8 = 0x83;
const PAIRING_REGISTER: u8 = 0xb5;
const ERROR: u8 = 0x8f;
/// The error that means "ask again later".
const ERROR_BUSY: u8 = 0x07;

/// How long to wait for an answer. Most come within a few milliseconds, but
/// other programs, too, are this patient with a long register.
const REPLY_WAIT: Duration = Duration::from_millis(1800);
/// An error does not say which question it is about. It can be the answer to
/// another program's, and then ours is still to come: within this time of
/// asking, also from a receiver that has to answer the other one first.
const REFUSAL_WAIT: Duration = Duration::from_millis(60);
/// After this long without an answer to anybody no more are on their way, and
/// it is longer than the pauses of a program that asks one thing after another.
const QUIET: Duration = Duration::from_millis(100);
const QUIET_LIMIT: Duration = Duration::from_secs(1);
/// Reports of others skipped while waiting for one answer. A receiver sends
/// at most 1000 a second.
const MAX_SKIPPED: usize = 2000;
/// How often a busy receiver is asked, and how often the list is read.
const MAX_TRIES: usize = 5;
const MAX_READINGS: usize = 4;
/// When to give up on the whole list. It mostly takes less than a second,
/// and other mice wait for their names meanwhile.
const LIST_LIMIT: Duration = Duration::from_secs(10);

/// The receiver families, told apart by product ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Bolt,
    Unifying,
    Lightspeed,
    Nano,
    /// From before Unifying (27 MHz): it cannot be asked.
    Cordless,
    /// In the range Logitech uses for receivers, but not a known one.
    Other,
}

impl Family {
    pub fn of(vendor: u16, product: u16) -> Option<Self> {
        if vendor != LOGITECH {
            return None;
        }
        Some(match product {
            0xc548 => Family::Bolt,
            0xc52b | 0xc532 => Family::Unifying,
            0xc539 | 0xc53a | 0xc53d | 0xc53f | 0xc541 | 0xc545 | 0xc547 | 0xc54d => {
                Family::Lightspeed
            }
            0xc518 | 0xc51a | 0xc51b | 0xc521 | 0xc525 | 0xc526 | 0xc52e | 0xc52f | 0xc531
            | 0xc534 | 0xc535 | 0xc537 => Family::Nano,
            0xc517 => Family::Cordless,
            0xc500..=0xc5ff => Family::Other,
            _ => return None,
        })
    }

    /// What to call the receiver when nothing is known about the mouse.
    pub fn name(self) -> &'static str {
        match self {
            Family::Bolt => "Logi Bolt receiver",
            Family::Unifying => "Logitech Unifying receiver",
            Family::Lightspeed => "Logitech Lightspeed receiver",
            Family::Nano | Family::Cordless | Family::Other => "Logitech receiver",
        }
    }

    /// How its pairing register may be laid out, in the order to try.
    fn layouts(self) -> &'static [Layout] {
        match self {
            Family::Bolt => &[Layout::Bolt],
            Family::Unifying | Family::Lightspeed | Family::Nano => &[Layout::Unifying],
            Family::Cordless => &[],
            Family::Other => &[Layout::Unifying, Layout::Bolt],
        }
    }

    /// Whether [`paired_devices`] can find anything out.
    pub fn can_be_asked(self) -> bool {
        !self.layouts().is_empty()
    }
}

/// The product ID a paired device has of its own on Linux, where the kernel
/// shows it instead of the receiver. Logitech's mice with a cable are 0xC0xx.
pub fn is_wireless_id(vendor: u16, product: u16) -> bool {
    vendor == LOGITECH && (0x1000..0x5000).contains(&product)
}

/// Whether a paired device can be what moves the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Mouse, trackball or touchpad.
    Pointing,
    /// Perhaps: a presenter, a remote, or a kind the receiver does not know.
    Unclear,
    /// Keyboard, numeric pad, headset, ...
    Other,
}

impl Kind {
    fn from_code(code: u8) -> Self {
        match code & 0x0f {
            0x02 | 0x08 | 0x09 => Kind::Pointing,
            0x01 | 0x03 | 0x0b | 0x0c | 0x0d | 0x0f => Kind::Other,
            _ => Kind::Unclear,
        }
    }
}

/// A device paired with the receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    pub kind: Kind,
    pub name: Option<String>,
}

impl Paired {
    /// Whether it can be what moves the pointer.
    fn may_point(&self) -> bool {
        /// Keyboards with a touchpad: to the receiver they are keyboards.
        const WITH_TOUCHPAD: [&str; 3] = ["K400", "K600", "K830"];
        let has_touchpad = |name: &String| WITH_TOUCHPAD.iter().any(|k| name.starts_with(k));
        self.kind != Kind::Other || self.name.as_ref().is_some_and(has_touchpad)
    }
}

/// Whether the list says what the mouse is. There is one, so a list without
/// any was read too early.
pub fn names_a_mouse(paired: &[Paired]) -> bool {
    paired.iter().any(|d| d.may_point() && d.name.is_some())
}

/// The connection to a receiver.
pub trait Link {
    /// Send one short report. False when it could not be sent.
    fn send(&mut self, report: &[u8; 7]) -> bool;

    /// The next report that comes in, waiting up to `wait` for one. None
    /// when none came or the receiver is gone.
    fn receive(&mut self, wait: Duration) -> Option<Vec<u8>>;
}

/// One of the HID devices Windows shows for a receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub path: String,
    /// The USB interface it belongs to.
    pub interface: String,
    /// Usage page and usage.
    pub usage: (u16, u16),
    /// Length of its reports in bytes, the report's number included.
    pub input_length: usize,
    pub output_length: usize,
}

/// The ones that carry the short and the long HID++ reports.
pub fn hidpp_collections(all: &[Collection]) -> Option<(&Collection, &Collection)> {
    let is_short =
        |c: &&Collection| c.usage == (0xff00, 1) && c.input_length >= 7 && c.output_length >= 7;
    all.iter().filter(is_short).find_map(|short| {
        let fits = |c: &&Collection| {
            c.usage == (0xff00, 2) && c.input_length >= 20 && c.interface == short.interface
        };
        all.iter().find(fits).map(|long| (short, long))
    })
}

/// What a register holds: the 16 bytes after the register's number, the
/// first of which repeats which part was asked for.
type Value = [u8; 16];

/// The two ways the pairing register is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    Bolt,
    Unifying,
}

impl Layout {
    /// Places for paired devices. Some receivers have one more than the six
    /// they name (Powerplay's charging mat).
    fn slots(self) -> std::ops::RangeInclusive<u8> {
        match self {
            Layout::Bolt => 1..=6,
            Layout::Unifying => 1..=7,
        }
    }

    fn pairing_part(self, slot: u8) -> [u8; 3] {
        match self {
            Layout::Bolt => [0x50 + slot, 0, 0],
            Layout::Unifying => [0x20 + slot - 1, 0, 0],
        }
    }

    fn name_part(self, slot: u8) -> [u8; 3] {
        match self {
            Layout::Bolt => [0x60 + slot, 1, 0],
            Layout::Unifying => [0x40 + slot - 1, 0, 0],
        }
    }

    /// The kind of the paired device. None: there is none, or it is no
    /// input device.
    fn kind(self, pairing: &Value) -> Option<Kind> {
        let (kind, wireless_id) = match self {
            Layout::Bolt => (pairing[1], [pairing[3], pairing[2]]),
            Layout::Unifying => (pairing[7], [pairing[3], pairing[4]]),
        };
        match u16::from_be_bytes(wireless_id) {
            0 => None,
            // The Powerplay mat charges the mouse and moves nothing
            0x405f if self == Layout::Unifying => None,
            _ => Some(Kind::from_code(kind)),
        }
    }

    fn name(self, value: &Value) -> Option<String> {
        match self {
            Layout::Bolt => text(value[2], &value[3..]),
            Layout::Unifying => text(value[1], &value[2..]),
        }
    }
}

/// A name of `length` characters, of which `room` holds the beginning. One
/// that does not fit ends in dots: "MX Anywhere 3S" without its last letter
/// would be another mouse.
fn text(length: u8, room: &[u8]) -> Option<String> {
    let length = usize::from(length);
    let shown = &room[..length.min(room.len())];
    let end = shown.iter().position(|&b| b == 0);
    let name = &shown[..end.unwrap_or(shown.len())];
    if !name.iter().all(|b| (0x20..0x7f).contains(b)) {
        return None;
    }
    let name: String = name.iter().map(|&b| char::from(b)).collect();
    let name = name.trim();
    let cut = end.is_none() && length > room.len();
    match (name.is_empty(), cut) {
        (true, _) => None,
        (false, true) => Some(format!("{name}...")),
        (false, false) => Some(name.to_string()),
    }
}

/// A report that answers a question about the pairing register.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Value(Value),
    Error(u8),
}

/// `report` as the answer about `part` of the pairing register, if it is.
/// An error does not say which part it is about.
fn answer_about(part: [u8; 3], report: &[u8]) -> Option<Answer> {
    match report {
        [LONG_REPORT, RECEIVER, GET_LONG_REGISTER, PAIRING_REGISTER, value @ ..] => {
            let value: Value = value.get(..16)?.try_into().ok()?;
            // A Bolt name comes in pieces: another one is not our answer
            let other_piece = part[1] != 0 && value[1] > part[1];
            (value[0] == part[0] && !other_piece).then_some(Answer::Value(value))
        }
        [SHORT_REPORT, RECEIVER, ERROR, GET_LONG_REGISTER, PAIRING_REGISTER, code, ..] => {
            Some(Answer::Error(*code))
        }
        _ => None,
    }
}

/// Ask for a part of the register. An error means that the receiver has no
/// such part (the slot is empty). None: no answer.
fn read_part(link: &mut dyn Link, part: [u8; 3]) -> Option<Answer> {
    let request = [
        SHORT_REPORT,
        RECEIVER,
        GET_LONG_REGISTER,
        PAIRING_REGISTER,
        part[0],
        part[1],
        part[2],
    ];
    for _ in 0..MAX_TRIES {
        if !link.send(&request) {
            return None;
        }
        match wait_for_answer(link, part)? {
            Answer::Error(ERROR_BUSY) => {}
            answer => return Some(answer),
        }
    }
    None
}

/// The answer about `part`, just asked for. An error counts only when no value
/// comes, as it can be somebody else's. If one of several says "busy", it is
/// that one: then asking again does no harm.
fn wait_for_answer(link: &mut dyn Link, part: [u8; 3]) -> Option<Answer> {
    let asked = Instant::now();
    let mut error = None;
    for _ in 0..MAX_SKIPPED {
        let wait = match error {
            Some(_) => REFUSAL_WAIT,
            None => REPLY_WAIT,
        };
        let left = wait.checked_sub(asked.elapsed());
        let Some(report) = left.and_then(|left| link.receive(left)) else {
            break;
        };
        match answer_about(part, &report) {
            Some(Answer::Error(code)) if error != Some(ERROR_BUSY) => error = Some(code),
            Some(Answer::Value(value)) => return Some(Answer::Value(value)),
            _ => {}
        }
    }
    error.map(Answer::Error)
}

/// Wait until nobody gets answers about the pairing register any more. False
/// when there is no end to them.
fn wait_for_quiet(link: &mut dyn Link) -> bool {
    let started = Instant::now();
    let mut last_answer = started;
    while started.elapsed() < QUIET_LIMIT {
        let left = QUIET.checked_sub(last_answer.elapsed());
        match left.and_then(|left| link.receive(left)).as_deref() {
            None => return true,
            Some(
                [_, RECEIVER, GET_LONG_REGISTER, PAIRING_REGISTER, ..]
                | [_, RECEIVER, ERROR, GET_LONG_REGISTER, PAIRING_REGISTER, ..],
            ) => last_answer = Instant::now(),
            Some(_) => {}
        }
    }
    false
}

/// Everything paired with the receiver, asleep or not. None when that is not
/// certain: then a device could be missing from the list.
///
/// When the receiver is slow and another program asks it too, that program's
/// errors can still pass for ours and make a slot look empty. So the list
/// counts only when it reads the same twice in a row.
pub fn paired_devices(link: &mut dyn Link, family: Family) -> Option<Vec<Paired>> {
    let give_up = Instant::now() + LIST_LIMIT;
    let mut last = read_list(link, family, give_up)?;
    for _ in 1..MAX_READINGS {
        if !wait_for_quiet(link) {
            return None;
        }
        let list = read_list(link, family, give_up)?;
        if list == last {
            return Some(list);
        }
        last = list;
    }
    None
}

/// What the receiver lists as paired. None when it left a question
/// unanswered, or when `give_up` is reached.
fn read_list(link: &mut dyn Link, family: Family, give_up: Instant) -> Option<Vec<Paired>> {
    let mut found = Vec::new();
    for &layout in family.layouts() {
        for slot in layout.slots() {
            if Instant::now() >= give_up {
                return None;
            }
            let Answer::Value(pairing) = read_part(link, layout.pairing_part(slot))? else {
                continue;
            };
            let Some(kind) = layout.kind(&pairing) else {
                continue;
            };
            let name = match read_part(link, layout.name_part(slot))? {
                Answer::Value(value) => layout.name(&value),
                Answer::Error(_) => None,
            };
            found.push(Paired { kind, name });
        }
        if !found.is_empty() {
            break;
        }
    }
    Some(found)
}

/// What to call the mouse behind a receiver of this family with `paired`
/// paired with it. Windows does not say which of several mice moved, so then
/// the name says between which it is open.
pub fn name_behind(family: Family, paired: &[Paired]) -> String {
    let receiver = family.name();
    let mice: Vec<&Paired> = paired.iter().filter(|d| d.may_point()).collect();
    let mut names: Vec<&str> = Vec::new();
    for name in mice.iter().filter_map(|d| d.name.as_deref()) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let unnamed = mice.iter().filter(|d| d.name.is_none()).count();
    match (&mice[..], &names[..]) {
        // No mouse, but there may be a keyboard with a touchpad we do not know
        ([], _) => {
            let others: Vec<&str> = paired.iter().filter_map(|d| d.name.as_deref()).collect();
            if others.is_empty() {
                receiver.to_string()
            } else {
                format!("{receiver} with {}", one_of(&others, "and", 0))
            }
        }
        (_, []) => receiver.to_string(),
        ([only], [name]) if only.kind == Kind::Pointing => name.to_string(),
        ([_], [name]) => format!("{receiver} with {name}"),
        // Two units of one model
        (several, [name]) if unnamed == 0 => format!("{name}, one of {} paired", several.len()),
        _ => one_of(&names, "or", unnamed),
    }
}

/// `A`, `A or B`, `A, B or 2 others`: at most two names, then how many more
/// there are, counting `unnamed` devices.
fn one_of(names: &[&str], word: &str, unnamed: usize) -> String {
    let shown = &names[..names.len().min(2)];
    let more = match names.len() - shown.len() + unnamed {
        0 => None,
        1 => Some("another".to_string()),
        n => Some(format!("{n} others")),
    };
    let mut parts: Vec<&str> = shown.to_vec();
    parts.extend(more.as_deref());
    match &parts[..] {
        [] => String::new(),
        [only] => only.to_string(),
        [first @ .., last] => format!("{} {word} {last}", first.join(", ")),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// A receiver that answers like the real ones, and can misbehave.
    #[derive(Default)]
    pub(crate) struct FakeReceiver {
        /// What the parts of the pairing register hold.
        parts: Vec<(u8, Value)>,
        waiting: VecDeque<Vec<u8>>,
        /// Reports of others that come in before each answer.
        pub(crate) noise: Vec<Vec<u8>>,
        /// Answers BUSY this many times first.
        busy: usize,
        /// Answers nothing from this request on.
        silent_from: Option<usize>,
        /// Before the answer to this request (0 is the first), this many
        /// refusals of what another program asked.
        refused_others: Option<(usize, usize)>,
        /// The answers to these requests come only after the next request.
        late: Vec<usize>,
        held_back: Vec<Vec<u8>>,
        /// How long an answer takes.
        takes: Duration,
        /// Cuts every answer to this length.
        cut_to: Option<usize>,
        /// Reports come in endlessly.
        flood: bool,
        pub(crate) requests: Vec<[u8; 7]>,
    }

    const MOUSE: u8 = 2;
    const KEYBOARD: u8 = 1;

    fn part(first: u8, rest: &[u8]) -> (u8, Value) {
        let mut value = [0; 16];
        value[0] = first;
        value[1..=rest.len()].copy_from_slice(rest);
        (first, value)
    }

    impl FakeReceiver {
        pub(crate) fn bolt(devices: &[(u8, u8, &str)]) -> Self {
            let mut parts = Vec::new();
            for &(slot, kind, name) in devices {
                // Kind, wireless ID (low byte first), serial number
                parts.push(part(0x50 + slot, &[kind, 0x34, 0xb0, 1, 2, 3, 4]));
                let mut held = vec![1, name.len() as u8];
                held.extend(name.bytes().take(13));
                parts.push(part(0x60 + slot, &held));
            }
            Self {
                parts,
                ..Self::default()
            }
        }

        pub(crate) fn unifying(devices: &[(u8, u8, &str)]) -> Self {
            let mut parts = Vec::new();
            for &(slot, kind, name) in devices {
                // Destination, report interval, wireless ID, two more, kind
                let pairing = [slot, 8, 0x40, 0x5e, 4, 2, kind];
                parts.push(part(0x20 + slot - 1, &pairing));
                let mut held = vec![name.len() as u8];
                held.extend(name.bytes().take(14));
                parts.push(part(0x40 + slot - 1, &held));
            }
            Self {
                parts,
                ..Self::default()
            }
        }
    }

    impl Link for FakeReceiver {
        fn send(&mut self, report: &[u8; 7]) -> bool {
            let number = self.requests.len();
            self.requests.push(*report);
            // Nothing but reads of the pairing register, ever
            assert_eq!(report[..4], [0x10, 0xff, 0x83, 0xb5], "{report:02x?}");
            self.waiting.extend(self.held_back.drain(..));
            self.waiting.extend(self.noise.iter().cloned());
            if self.silent_from.is_some_and(|n| self.requests.len() > n) {
                return true;
            }
            let error = |code| vec![0x10, 0xff, 0x8f, 0x83, 0xb5, code, 0];
            if let Some((_, count)) = self.refused_others.filter(|(at, _)| *at == number) {
                self.waiting.extend(vec![error(0x03); count]);
            }
            let mut answer = if self.busy > 0 {
                self.busy -= 1;
                error(ERROR_BUSY)
            } else if let Some((_, value)) = self.parts.iter().find(|(p, _)| *p == report[4]) {
                let mut report = vec![0x11, 0xff, 0x83, 0xb5];
                report.extend(value);
                report
            } else {
                error(0x03)
            };
            answer.truncate(self.cut_to.unwrap_or(answer.len()));
            if self.late.contains(&number) {
                self.held_back.push(answer);
            } else {
                self.waiting.push_back(answer);
            }
            true
        }

        fn receive(&mut self, wait: Duration) -> Option<Vec<u8>> {
            if wait < self.takes {
                return None;
            }
            let flood = || self.flood.then(|| vec![0x20, 1, 2, 0, 5, 0]);
            self.waiting.pop_front().or_else(flood)
        }
    }

    fn name_from(mut receiver: FakeReceiver, family: Family) -> Option<String> {
        let paired = paired_devices(&mut receiver, family)?;
        Some(name_behind(family, &paired))
    }

    #[test]
    fn receivers_are_known_by_product_id() {
        for (product, name) in [
            (0xc548, "Logi Bolt receiver"),
            (0xc52b, "Logitech Unifying receiver"),
            (0xc53f, "Logitech Lightspeed receiver"),
            (0xc534, "Logitech receiver"),
            (0xc5aa, "Logitech receiver"),
        ] {
            assert_eq!(Family::of(0x046d, product).map(Family::name), Some(name));
            assert_eq!(Family::of(0x1532, product), None);
        }
        // Mice with a cable, and mice behind a receiver as Linux shows them
        assert_eq!(Family::of(0x046d, 0xc08b), None);
        assert!(!is_wireless_id(0x046d, 0xc08b));
        assert!(is_wireless_id(0x046d, 0x4082) && is_wireless_id(0x046d, 0x1025));
        assert!(!is_wireless_id(0x1532, 0x4082));
        assert!(!Family::Cordless.can_be_asked());
        assert!(Family::Bolt.can_be_asked());
    }

    #[test]
    fn the_only_mouse_paired_is_the_mouse() {
        let bolt = || FakeReceiver::bolt(&[(1, MOUSE, "MX Master 3S")]);
        assert_eq!(
            name_from(bolt(), Family::Bolt).as_deref(),
            Some("MX Master 3S")
        );
        // Empty slots before it, a keyboard and a numeric pad next to it
        let bolt = FakeReceiver::bolt(&[
            (2, KEYBOARD, "MX Keys"),
            (4, MOUSE, "MX Master 3S"),
            (6, 3, "Pad"),
        ]);
        assert_eq!(
            name_from(bolt, Family::Bolt).as_deref(),
            Some("MX Master 3S")
        );
        let unifying =
            FakeReceiver::unifying(&[(1, KEYBOARD, "K780"), (3, MOUSE, "M720 Triathlon")]);
        assert_eq!(
            name_from(unifying, Family::Unifying).as_deref(),
            Some("M720 Triathlon")
        );
        for (kind, name) in [(2, "G305"), (8, "ERGO M575"), (9, "T650")] {
            let one = || FakeReceiver::unifying(&[(1, kind, name)]);
            assert_eq!(name_from(one(), Family::Lightspeed).as_deref(), Some(name));
            assert_eq!(name_from(one(), Family::Nano).as_deref(), Some(name));
        }
        // A receiver of an unknown family is asked both ways
        for receiver in [
            FakeReceiver::unifying(&[(1, MOUSE, "M185")]),
            FakeReceiver::bolt(&[(1, MOUSE, "M185")]),
        ] {
            assert_eq!(name_from(receiver, Family::Other).as_deref(), Some("M185"));
        }
    }

    #[test]
    fn which_of_several_mice_it_is_stays_open() {
        let bolt = |devices: &[(u8, u8, &str)]| {
            name_from(FakeReceiver::bolt(devices), Family::Bolt).unwrap()
        };
        assert_eq!(
            bolt(&[(1, MOUSE, "MX Master 3S"), (2, MOUSE, "M650")]),
            "MX Master 3S or M650"
        );
        // Two units of one model: the model is known, the unit is not
        assert_eq!(
            bolt(&[(1, MOUSE, "MX Master 3S"), (3, MOUSE, "MX Master 3S")]),
            "MX Master 3S, one of 2 paired"
        );
        assert_eq!(
            bolt(&[
                (1, MOUSE, "MX Master 3S"),
                (2, MOUSE, "M650"),
                (3, 8, "M575"),
                (4, MOUSE, "M750"),
                (5, KEYBOARD, "MX Keys"),
            ]),
            "MX Master 3S, M650 or 2 others"
        );
        // A presenter moves the pointer too, and so may an unknown device
        assert_eq!(
            bolt(&[(1, MOUSE, "M650"), (2, 4, "Spotlight")]),
            "M650 or Spotlight"
        );
        assert_eq!(bolt(&[(1, 0, "Thing")]), "Logi Bolt receiver with Thing");
        // One whose name cannot be read (cut short, not text)
        assert_eq!(
            bolt(&[(1, MOUSE, "M650"), (2, MOUSE, "\u{1}")]),
            "M650 or another"
        );
        assert_eq!(bolt(&[(2, MOUSE, "")]), "Logi Bolt receiver");
    }

    #[test]
    fn without_a_mouse_the_receiver_is_named() {
        assert_eq!(
            name_from(FakeReceiver::bolt(&[]), Family::Bolt).as_deref(),
            Some("Logi Bolt receiver")
        );
        let keyboard = FakeReceiver::unifying(&[(1, KEYBOARD, "K400 Plus")]);
        assert_eq!(
            name_from(keyboard, Family::Unifying).as_deref(),
            Some("Logitech Unifying receiver with K400 Plus")
        );
        // The charging mat of a Powerplay receiver is no mouse
        let mut powerplay = FakeReceiver::unifying(&[(1, MOUSE, "G502"), (7, 0, "Mat")]);
        for (first, value) in &mut powerplay.parts {
            if *first == 0x26 {
                value[3..5].copy_from_slice(&[0x40, 0x5f]);
            }
        }
        assert_eq!(
            name_from(powerplay, Family::Lightspeed).as_deref(),
            Some("G502")
        );
        // A slot that answers with nothing in it is empty
        let mut zeros = FakeReceiver::bolt(&[(1, MOUSE, "MX Master 3S")]);
        zeros.parts.push(part(0x52, &[]));
        assert_eq!(
            name_from(zeros, Family::Bolt).as_deref(),
            Some("MX Master 3S")
        );
    }

    #[test]
    fn a_touchpad_on_a_keyboard_moves_the_pointer_too() {
        let unifying = |devices: &[(u8, u8, &str)]| {
            name_from(FakeReceiver::unifying(devices), Family::Unifying).unwrap()
        };
        assert_eq!(
            unifying(&[(1, KEYBOARD, "K400 Plus"), (2, MOUSE, "M185")]),
            "K400 Plus or M185"
        );
        assert_eq!(
            unifying(&[(1, KEYBOARD, "K270"), (2, MOUSE, "M185")]),
            "M185"
        );
    }

    #[test]
    fn a_list_without_a_mouse_was_read_too_early() {
        let device = |kind, name: &str| Paired {
            kind,
            name: (!name.is_empty()).then(|| name.to_string()),
        };
        let keyboard = device(Kind::Other, "MX Keys");
        assert!(!names_a_mouse(&[]));
        assert!(!names_a_mouse(&[
            keyboard.clone(),
            device(Kind::Pointing, "")
        ]));
        assert!(names_a_mouse(&[keyboard, device(Kind::Pointing, "M650")]));
        assert!(names_a_mouse(&[device(Kind::Other, "K400 Plus")]));
    }

    #[test]
    fn long_names_are_marked_as_cut() {
        // Bolt has room for 13 characters: "MX Anywhere 3" is another mouse
        let bolt = FakeReceiver::bolt(&[(1, MOUSE, "MX Anywhere 3S")]);
        assert_eq!(
            name_from(bolt, Family::Bolt).as_deref(),
            Some("MX Anywhere 3...")
        );
        let bolt = FakeReceiver::bolt(&[(1, MOUSE, "MX Anywhere 3")]);
        assert_eq!(
            name_from(bolt, Family::Bolt).as_deref(),
            Some("MX Anywhere 3")
        );
        let unifying = FakeReceiver::unifying(&[(1, MOUSE, "M720 Triathlon")]);
        assert_eq!(
            name_from(unifying, Family::Unifying).as_deref(),
            Some("M720 Triathlon")
        );
        assert_eq!(text(5, b"M185\0\0\0").as_deref(), Some("M185"));
        assert_eq!(text(200, b"M185\0\0\0").as_deref(), Some("M185"));
        assert_eq!(text(4, &[0xff; 8]), None);
        assert_eq!(text(0, b"M185"), None);
    }

    #[test]
    fn what_others_say_and_ask_is_skipped() {
        let noisy = |noise: Vec<Vec<u8>>| {
            let mut bolt = FakeReceiver::bolt(&[
                (1, MOUSE, "MX Master 3S"),
                (2, KEYBOARD, "MX Keys"),
                (6, MOUSE, "M650"),
            ]);
            bolt.noise = noise;
            name_from(bolt, Family::Bolt)
        };
        let expected = Some("MX Master 3S or M650".to_string());
        // What another program was told about slot 1 and the receiver itself
        let mut slot_1 = vec![0x11, 0xff, 0x83, 0xb5, 0x51, 2, 0x34, 0xb0, 1, 2, 3, 4];
        slot_1.resize(20, 0);
        let mut itself = vec![0x11, 0xff, 0x83, 0xb5, 3];
        itself.resize(20, 6);
        let mut other_piece = vec![0x11, 0xff, 0x83, 0xb5, 0x61, 2];
        other_piece.resize(20, 0x41);
        for noise in [
            // The mouse connects, its battery level, a HID++ 2.0 answer
            vec![vec![0x10, 1, 0x41, 0x10, 0x42, 0x34, 0xb0]],
            vec![vec![0x11, 1, 0x08, 0x00], vec![0x11, 1, 0x0b, 0x1a, 55]],
            vec![slot_1, itself],
            // A further piece of a name
            vec![other_piece],
            // Another register, another program's error, a cut report, rubbish
            vec![
                vec![0x10, 0xff, 0x81, 0x02, 0, 2, 0],
                vec![0x10, 0xff, 0x8f, 0x81, 0x02, 3, 0],
                vec![0x11, 0xff, 0x83, 0xb5, 0x51],
                vec![],
                vec![0xff; 64],
            ],
        ] {
            assert_eq!(noisy(noise.clone()), expected, "{noise:02x?}");
        }
        // An error meant for another program's question about this register
        let mut bolt = FakeReceiver::bolt(&[(1, MOUSE, "M650"), (3, MOUSE, "M750")]);
        bolt.waiting
            .push_back(vec![0x10, 0xff, 0x8f, 0x83, 0xb5, 3, 0]);
        assert_eq!(
            name_from(bolt, Family::Bolt).as_deref(),
            Some("M650 or M750")
        );
    }

    #[test]
    fn a_refusal_of_what_another_program_asked_empties_no_slot() {
        let devices = [(1, MOUSE, "M650"), (3, MOUSE, "M750"), (6, KEYBOARD, "K")];
        let expected = Some("M650 or M750".to_string());
        // Reading the list twice takes 18 requests
        for number in 0..18 {
            for count in 1..=6 {
                let mut bolt = FakeReceiver::bolt(&devices);
                bolt.refused_others = Some((number, count));
                let name = name_from(bolt, Family::Bolt);
                assert_eq!(name, expected, "{count} before answer {number}");
            }
            // A slow receiver on top: ours comes when it is not awaited any
            // more. That reading is wrong, and the next ones find out
            let mut bolt = FakeReceiver::bolt(&devices);
            bolt.refused_others = Some((number, 1));
            bolt.late = vec![number];
            let name = name_from(bolt, Family::Bolt);
            assert_eq!(name, expected, "answer {number} late");
        }
        // No two readings alike: not known
        let mut bolt = FakeReceiver::bolt(&devices);
        bolt.noise = vec![vec![0x10, 0xff, 0x8f, 0x83, 0xb5, 3, 0]];
        bolt.late = vec![0, 17];
        assert_eq!(paired_devices(&mut bolt, Family::Bolt), None);
    }

    #[test]
    fn a_receiver_may_take_its_time() {
        let mut bolt = FakeReceiver::bolt(&[(1, MOUSE, "MX Master 3S")]);
        bolt.takes = Duration::from_millis(1500);
        assert_eq!(
            name_from(bolt, Family::Bolt).as_deref(),
            Some("MX Master 3S")
        );
    }

    #[test]
    fn an_unanswered_question_leaves_the_list_open() {
        let bolt = || FakeReceiver::bolt(&[(1, MOUSE, "MX Master 3S"), (2, MOUSE, "M650")]);
        // Silent from the start, before the second mouse was found (it would
        // be missed), or before the list was read a second time (8 requests
        // each)
        for asked in 0..16 {
            let mut receiver = bolt();
            receiver.silent_from = Some(asked);
            assert_eq!(name_from(receiver, Family::Bolt), None, "{asked}");
        }
        for length in 0..20 {
            let mut receiver = bolt();
            receiver.cut_to = Some(length);
            let name = name_from(receiver, Family::Bolt);
            assert_eq!(name, None, "cut to {length}");
        }
        // Slow at every question: there is an end to waiting for the list
        let now = Instant::now();
        assert_eq!(read_list(&mut bolt(), Family::Bolt, now), None);
        let mut flooded = bolt();
        (flooded.flood, flooded.silent_from) = (true, Some(0));
        assert_eq!(name_from(flooded, Family::Bolt), None);
        // Busy for a while is asked again, busy for good is not known
        let mut receiver = bolt();
        receiver.busy = 3;
        assert_eq!(
            name_from(receiver, Family::Bolt).as_deref(),
            Some("MX Master 3S or M650")
        );
        let mut receiver = bolt();
        receiver.busy = 1000;
        assert_eq!(name_from(receiver, Family::Bolt), None);
    }

    #[test]
    fn the_hidpp_part_of_a_receiver_is_found() {
        let collection = |path: &str, interface: &str, usage, lengths: (usize, usize)| Collection {
            path: path.to_string(),
            interface: interface.to_string(),
            usage,
            input_length: lengths.0,
            output_length: lengths.1,
        };
        let mut all = vec![
            collection("keyboard", "MI_00", (1, 6), (9, 2)),
            collection("mouse", "MI_01", (1, 2), (9, 0)),
            // Of the same kind, but it cannot carry the reports
            collection("odd", "MI_01", (0xff00, 1), (5, 5)),
            collection("long", "MI_02", (0xff00, 2), (20, 20)),
            collection("short", "MI_02", (0xff00, 1), (7, 7)),
            collection("other", "MI_02", (0xff00, 4), (32, 15)),
        ];
        let paths = |all: &[Collection]| {
            hidpp_collections(all).map(|(s, l)| (s.path.clone(), l.path.clone()))
        };
        assert_eq!(paths(&all), Some(("short".into(), "long".into())));
        // Halves of two interfaces do not belong together
        all[3].interface = "MI_03".to_string();
        assert_eq!(paths(&all), None);
        assert_eq!(paths(&[]), None);
    }

    #[test]
    fn requests_ask_for_the_documented_parts() {
        let mut bolt = FakeReceiver::bolt(&[(6, MOUSE, "M650")]);
        paired_devices(&mut bolt, Family::Bolt);
        let asked: Vec<[u8; 3]> = bolt.requests.iter().map(|r| [r[4], r[5], r[6]]).collect();
        assert_eq!(asked[0], [0x51, 0, 0]);
        assert_eq!(asked[asked.len() - 2..], [[0x56, 0, 0], [0x66, 1, 0]]);
        let mut unifying = FakeReceiver::unifying(&[(1, MOUSE, "M185")]);
        paired_devices(&mut unifying, Family::Unifying);
        let asked: Vec<u8> = unifying.requests.iter().map(|r| r[4]).collect();
        assert_eq!(asked[..3], [0x20, 0x40, 0x21]);
        assert_eq!(asked.last(), Some(&0x26));
    }
}
