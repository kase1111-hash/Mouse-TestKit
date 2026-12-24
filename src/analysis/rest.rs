//! Movement, clicks and scrolls of a mouse nobody touches
//!
//! The one judge behind the rest step of Auto Diagnostics, the GUI Jitter
//! page and the CLI Jitter test, so all three say the same about the same
//! recording. Movement is judged in this order:
//!
//! 0. **Jumps**: the cursor is thrown out of stillness and lies still again,
//!    more abruptly than a hand starts and stops a mouse (the lift-off
//!    test's rule). Two of them are a fault; one, or some whose reports are
//!    too few or uneven to be sure, leave it open.
//! 1. **Drift**: the cursor creeps steadily one way. It is looked for first,
//!    because a slow creep is only a few counts in a few reports, which would
//!    otherwise pass for noise or for the hand leaving late.
//! 2. **Noise**: the cursor never got further than a few counts (or a tenth
//!    of a millimetre) from where it was, however often the sensor flickered.
//! 3. **The hand or a bump**: movement that stops for good, or one burst.
//! 4. **Jitter**: everything else, by how far the cursor got.
//!
//! What counts is the *reach*, the furthest the cursor got from where it
//! started, and not the path length: a sensor that flickers by one count out
//! and back covers a long path and goes nowhere. The limits are distances, as
//! 20 counts are over a millimetre at 400 DPI and a fiftieth of one at 26000.

use crate::analysis::liftoff::{
    counts_to_mm, dpi_or_default, mm_to_counts, movements, BUNCH_GAP_S, BUNCH_SPREAD_S,
    CONFIRMED_JUMPS, DEFAULT_DPI, HAND_ACCEL, IDLE_THRESHOLD_MS, JUMP_WINDOW_MS, STILL_MM,
};
use crate::types::{MouseButton, MouseEvent};

/// The cursor staying this close to where it started is ordinary sensor
/// noise: 3 counts, as flicker on both axes reaches 2.8, or 0.1 mm at a DPI
/// where that is more.
pub const NOISE_COUNTS: f64 = 3.0;
pub const NOISE_MM: f64 = 0.1;
/// Trembling this far is a fault: 0.6 mm (19 counts at 800 DPI), and never
/// under 5 counts.
pub const FAULT_COUNTS: f64 = 5.0;
pub const FAULT_MM: f64 = 0.6;
/// No mouse on sale is set higher. Without its DPI a mouse is only blamed for
/// what would be too much even there.
pub const HIGHEST_DPI: f64 = 50_000.0;
/// Drift of this many units outside its busiest second is a fault.
pub const FAST_DRIFT: f64 = 20.0;
/// Trembling limit in pointer units (without raw input), about a pixel each.
const FAULT_POINTER_UNITS: f64 = 20.0;
/// Net movement (counts) one-way creep needs to be told from flicker.
const DRIFT_MIN: f64 = 3.0;
/// A soft mouse pad springs back by a few hundredths of a millimetre in the
/// seconds after the hand leaves, which a mouse at 10000 DPI and up reports.
/// Creep shorter than this is not called drift.
const SETTLING_MM: f64 = 0.03;
/// Presses within this long (s) of each other are one event: a double click,
/// or one click of a bouncing switch.
const SAME_CLICK_S: f64 = 0.5;
/// A press or notch this close (s) to movement of the hand is the hand's.
const HAND_NEAR_S: f64 = 0.5;
/// A jump throws the cursor at least this far. A knock on the desk shakes the
/// mouse as abruptly, but by less.
const JUMP_MM: f64 = 1.0;
/// Jumps have this much stillness (s) before and after them. A movement that
/// a stalling link cut into pieces has not: each piece would look abrupt.
const JUMP_APART_S: f64 = IDLE_THRESHOLD_MS as f64 / 1000.0;
/// The longest interval (s) between the reports of common mice: Bluetooth.
const LONGEST_INTERVAL_S: f64 = 0.015;
/// Reports of one movement come this far (s) apart, or further, only over a
/// slow link: Bluetooth's shortest interval is 7.5 ms.
const SLOW_GAP_S: f64 = 0.005;
/// Samples set aside before the Jitter tests stop asking for another
/// one and say what that means.
pub const MAX_SET_ASIDE: usize = 3;

/// What the recorded units are worth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scale {
    /// Sensor counts at the DPI the user gave.
    Dpi(f64),
    /// Sensor counts at an unknown DPI: [`DEFAULT_DPI`] is assumed.
    AssumedDpi,
    /// Pointer movement from the window system, after acceleration: no
    /// distance can be given.
    PointerUnits,
}

impl Scale {
    /// `raw`: sensor counts from raw input.
    pub fn new(raw: bool, dpi: Option<f64>) -> Self {
        match dpi_or_default(dpi) {
            _ if !raw => Scale::PointerUnits,
            (dpi, false) => Scale::Dpi(dpi),
            (_, true) => Scale::AssumedDpi,
        }
    }

    /// The DPI distances are worked out with, if any.
    fn dpi(self) -> Option<f64> {
        match self {
            Scale::Dpi(dpi) => Some(dpi),
            Scale::AssumedDpi => Some(DEFAULT_DPI),
            Scale::PointerUnits => None,
        }
    }

    pub fn mm(self, units: f64) -> Option<f64> {
        self.dpi().map(|dpi| counts_to_mm(units, dpi))
    }

    pub fn unit(self) -> &'static str {
        match self {
            Scale::PointerUnits => "pointer units",
            _ => "counts",
        }
    }

    /// "12 counts (0.38 mm)", with the assumed DPI named and no distance
    /// where there is none.
    pub fn amount(self, units: f64) -> String {
        let unit = match self.unit() {
            "counts" if (units - 1.0).abs() < 0.05 => "count",
            unit => unit,
        };
        let number = trimmed(units, 1);
        match (self, self.mm(units)) {
            (Scale::AssumedDpi, Some(mm)) => format!(
                "{} {} ({} mm at an assumed {:.0} DPI)",
                number,
                unit,
                mm_text(mm),
                DEFAULT_DPI
            ),
            (_, Some(mm)) => format!("{} {} ({} mm)", number, unit, mm_text(mm)),
            (_, None) => format!("{} {}", number, unit),
        }
    }

    /// Reach up to which movement is noise, and from which it is a fault.
    fn limits(self) -> (f64, f64) {
        match self.dpi() {
            Some(dpi) => (
                NOISE_COUNTS.max(mm_to_counts(NOISE_MM, dpi)),
                FAULT_COUNTS.max(mm_to_counts(FAULT_MM, dpi)),
            ),
            None => (NOISE_COUNTS, FAULT_POINTER_UNITS),
        }
    }
}

/// The DPI, rounded up, from which trembling by `reach` counts is within the
/// noise limit.
fn normal_from_dpi(reach: f64) -> f64 {
    let dpi = reach / mm_to_counts(NOISE_MM, 1.0);
    let step = if dpi < 10_000.0 { 100.0 } else { 1000.0 };
    (dpi / step).ceil() * step
}

/// `value` with up to `digits` decimals, without trailing zeros.
fn trimmed(value: f64, digits: usize) -> String {
    let s = format!("{:.*}", digits, value);
    match s.contains('.') {
        true => s.trim_end_matches('0').trim_end_matches('.').to_string(),
        false => s,
    }
}

/// Said when the user has not told that the device is a pointing stick or a
/// trackball: advice about lenses and surfaces does not fit those.
const POINTING_STICK: &str = "A pointing stick creeps for some seconds after use: leave it alone for 10 s and run again. On a trackball, clean the ball and its bearings.";
const TRACKBALL: &str = "On a trackball, clean the ball and its bearings.";

/// Said of a jump when the cursor did not lie still otherwise.
const MOVED_BESIDE: &str = "and moved otherwise too: your hand may still have been on the mouse";

/// What to do about a cursor that jumps.
fn against_jumps(cannot_lift: bool) -> &'static str {
    if cannot_lift {
        "on a trackball, clean the ball and the sensor window behind it; a pointing stick needs a few seconds after use to settle"
    } else {
        "clean the sensor lens and try another surface (not glass, glossy or patterned); on a trackball, clean the ball and the sensor window behind it"
    }
}

/// Millimetres with the decimals their size needs.
pub fn mm_text(mm: f64) -> String {
    match mm {
        m if m >= 1.0 => format!("{:.1}", m),
        m if m >= 0.1 => format!("{:.2}", m),
        m => format!("{:.3}", m),
    }
}

/// Input of a mouse at rest. Times are seconds since the recording began,
/// after the time allowed for the hand to leave.
#[derive(Debug, Clone, Default)]
pub struct RestRecording {
    moves: Vec<(f64, f64, f64)>,
    presses: Vec<(f64, MouseButton)>,
    scrolls: Vec<f64>,
    released: bool,
}

impl RestRecording {
    pub fn movement(&mut self, t: f64, dx: f64, dy: f64) {
        if dx != 0.0 || dy != 0.0 {
            self.moves.push((t, dx, dy));
        }
    }

    pub fn press(&mut self, t: f64, button: MouseButton) {
        self.presses.push((t, button));
    }

    /// A button came up. That is no phantom click, but a hand held it.
    pub fn release(&mut self) {
        self.released = true;
    }

    pub fn scroll(&mut self, t: f64) {
        self.scrolls.push(t);
    }

    pub fn event(&mut self, t: f64, event: &MouseEvent) {
        match *event {
            MouseEvent::Move { dx, dy } => self.movement(t, dx as f64, dy as f64),
            MouseEvent::ButtonPress(button) => self.press(t, button),
            MouseEvent::ButtonRelease(_) => self.release(),
            MouseEvent::Scroll { .. } => self.scroll(t),
        }
    }

    /// Movement reports so far.
    pub fn reports(&self) -> usize {
        self.moves.len()
    }
}

/// What the movement of an untouched mouse was.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RestKind {
    /// Nothing was reported.
    Still,
    /// Flicker that never left the noise limit.
    Noise,
    /// One-way creep at a known, high DPI, too short to tell from the mouse
    /// pad springing back.
    Settling,
    /// Movement from second `from` (0 the first) up to second `until` and
    /// none after it: how a hand that leaves late looks.
    LateHand { from: usize, until: usize },
    /// One burst, or movement in too few separate seconds: a bump.
    Burst,
    /// Steady one-way creep of `net` units over `secs` seconds.
    Drift { fast: bool, net: f64, secs: f64 },
    /// Trembling beyond the noise limit.
    Jitter { strong: bool },
    /// Trembling that is too much at a usual DPI setting and normal at a high
    /// one: the DPI was not given, so it cannot be told which.
    JitterUnlessHighDpi,
    /// One-way creep that dies away or follows a hand: at a very high DPI a
    /// mouse pad springing back looks like that, and the DPI was not given.
    DriftUnlessHighDpi { net: f64 },
    /// The cursor was thrown `count` times, up to `largest` units, more
    /// abruptly than a hand moves a mouse.
    Jumps { count: usize, largest: f64 },
    /// The same once only, or with too few or uneven reports, or at an
    /// unknown DPI: a knock, a hand on a link that stalls or, at a very high
    /// DPI, any quick hand can look like that.
    PossibleJumps { count: usize, largest: f64 },
}

impl RestKind {
    /// Movement put down to the hand or a bump: it says nothing about the
    /// sensor, so the Jitter tests set the sample aside.
    pub fn is_disturbance(self) -> bool {
        matches!(self, RestKind::LateHand { .. } | RestKind::Burst)
    }

    /// 0 for a sensor in order up to 3 for a fault, to pick the worst of
    /// several samples.
    pub fn rank(self) -> u8 {
        match self {
            RestKind::Still
            | RestKind::Noise
            | RestKind::Settling
            | RestKind::LateHand { .. }
            | RestKind::Burst => 0,
            RestKind::JitterUnlessHighDpi
            | RestKind::DriftUnlessHighDpi { .. }
            | RestKind::PossibleJumps { .. } => 1,
            RestKind::Drift { fast: false, .. } | RestKind::Jitter { strong: false } => 2,
            RestKind::Drift { fast: true, .. }
            | RestKind::Jitter { strong: true }
            | RestKind::Jumps { .. } => 3,
        }
    }

    /// Title of the Auto Diagnostics finding.
    pub fn title(self) -> &'static str {
        match self {
            RestKind::Still => "Sensor perfectly still at rest",
            RestKind::Noise => "Slight sensor noise at rest",
            RestKind::Settling => "Cursor crept a little at rest",
            RestKind::LateHand { from: 0, .. } => "Movement at the start of the rest step",
            RestKind::LateHand { .. } | RestKind::Burst => "Brief movement at rest",
            RestKind::Drift { fast: false, .. } => "Cursor drifts slowly at rest",
            RestKind::Jitter { strong: false } => "Sensor jitter at rest",
            RestKind::Drift { fast: true, .. } | RestKind::Jitter { strong: true } => {
                "Sensor moves on its own"
            }
            RestKind::JitterUnlessHighDpi => "Possible sensor jitter at rest",
            RestKind::DriftUnlessHighDpi { .. } => "Possible cursor drift at rest",
            RestKind::Jumps { .. } => "Cursor jumps by itself at rest",
            RestKind::PossibleJumps { count: 1, .. } => "Possible cursor jump at rest",
            RestKind::PossibleJumps { .. } => "Possible cursor jumps at rest",
        }
    }

    /// One or two words, as the Jitter tests rate a sample.
    pub fn rating(self) -> &'static str {
        match self {
            RestKind::Still => "Excellent",
            RestKind::Noise | RestKind::Settling => "Good",
            RestKind::LateHand { .. } | RestKind::Burst => "Disturbed",
            RestKind::Drift { fast: false, .. } => "Slow drift",
            RestKind::Drift { fast: true, .. } => "Drift",
            RestKind::Jitter { strong: false } => "Moderate",
            RestKind::Jitter { strong: true } => "High Jitter",
            RestKind::JitterUnlessHighDpi => "Possible jitter - DPI not set",
            RestKind::DriftUnlessHighDpi { .. } => "Possible drift - DPI not set",
            RestKind::Jumps { .. } => "Cursor jumps",
            RestKind::PossibleJumps { .. } => "Possible jumps",
        }
    }
}

/// Presses, or wheel notches, of a mouse that should not have been touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhantomInput {
    None,
    /// All of them while the hand was still moving the mouse (or within
    /// [`HAND_NEAR_S`] of it): nothing was learnt about the switch.
    ByHand,
    /// One moment with the mouse still: a user's click looks the same.
    Once,
    /// This many separate moments.
    Repeated(usize),
}

/// What a recording of a mouse at rest shows.
#[derive(Debug, Clone, PartialEq)]
pub struct RestJudgement {
    pub kind: RestKind,
    pub scale: Scale,
    /// Movement reports.
    pub reports: usize,
    /// Furthest the cursor got from where it started, in all...
    pub reach: f64,
    /// ... and in the movement the kind was judged on: without what was put
    /// down to the hand and without the busiest second.
    pub judged_reach: f64,
    /// Separate seconds with movement, in all...
    pub active_seconds: usize,
    /// ... and of the movement judged.
    pub moving_seconds: usize,
    /// Length of the recording (s).
    pub secs: usize,
    pub clicks: PhantomInput,
    pub scrolls: PhantomInput,
    /// Movements no hand makes, those a hand may have made, and how far the
    /// largest of them all got.
    jumps: usize,
    possible_jumps: usize,
    largest_jump: f64,
    /// Nothing but noise was left beside the jumps.
    only_jumps: bool,
    /// Said of several samples ([`overall`]): others of them moved, though
    /// this one did not...
    most_samples: bool,
    /// ... and some were worse than this one.
    worse_samples: bool,
    presses: usize,
    released: bool,
    notches: usize,
    buttons: Vec<MouseButton>,
}

type Vector = (f64, f64);

/// (furthest from the start, net movement) of `moves`.
fn reach_and_net<'a>(moves: impl Iterator<Item = &'a (f64, f64, f64)>) -> (f64, Vector) {
    let mut at = (0.0, 0.0);
    let mut reach = 0.0f64;
    for &(_, dx, dy) in moves {
        at.0 += dx;
        at.1 += dy;
        reach = reach.max(f64::hypot(at.0, at.1));
    }
    (reach, at)
}

/// Steady one-way movement.
struct Creep {
    net: f64,
    /// The part of `net` that fell outside the busiest second.
    outside_busiest: f64,
    secs: usize,
    /// The last two seconds moved clearly less than their share.
    slowing: bool,
}

/// The creep in `seconds` (the net movement in each), which got `reach` from
/// its start.
///
/// Compared with the reach, not the path length, which flicker inflates. The
/// cursor must advance in at least three separate seconds, no second may hold
/// half of the movement (a hand or a bump) or lead back, and the end must
/// still move: a pad springing back dies away, and so does a hand.
fn creep(seconds: &[Vector], reach: f64) -> Option<Creep> {
    let total = seconds
        .iter()
        .fold((0.0, 0.0), |a: Vector, s| (a.0 + s.0, a.1 + s.1));
    let net = f64::hypot(total.0, total.1);
    if seconds.len() < 3 || net < DRIFT_MIN || net < 0.7 * reach {
        return None;
    }
    let along: Vec<f64> = seconds
        .iter()
        .map(|s| (s.0 * total.0 + s.1 * total.1) / net)
        .collect();
    let advancing = along.iter().filter(|&&a| a >= 0.7).count();
    let steady = along.iter().all(|&a| a <= 0.5 * net && a >= -1.5);
    let last_two: f64 = along[along.len() - 2..].iter().sum();
    // With two counts a second or more, a whole second without any is a stop
    let mean = net / along.len() as f64;
    let goes_on = last_two >= 0.2 * net && (mean < 2.0 || along[along.len() - 1] >= 0.25 * mean);
    let busiest = along.iter().copied().fold(0.0, f64::max);
    (advancing >= 3 && steady && goes_on).then_some(Creep {
        net,
        outside_busiest: net - busiest,
        secs: along.len(),
        slowing: last_two < 0.8 * 2.0 * mean,
    })
}

fn drift(creep: Creep, scale: Scale) -> RestKind {
    let Creep {
        net,
        outside_busiest,
        ..
    } = creep;
    let fast_at = |dpi: f64| {
        net >= Scale::Dpi(dpi).limits().1
            || (outside_busiest >= FAST_DRIFT && counts_to_mm(net, dpi) >= NOISE_MM)
    };
    let fast = match scale {
        Scale::Dpi(dpi) if counts_to_mm(net, dpi) < SETTLING_MM => return RestKind::Settling,
        Scale::Dpi(dpi) => fast_at(dpi),
        // A pad springing back slows down; creep that goes on does not come
        // from there at any DPI
        Scale::AssumedDpi if creep.slowing => fast_at(HIGHEST_DPI),
        Scale::AssumedDpi | Scale::PointerUnits => outside_busiest >= FAST_DRIFT,
    };
    if scale == Scale::AssumedDpi && !fast && creep.slowing {
        return RestKind::DriftUnlessHighDpi { net };
    }
    RestKind::Drift {
        fast,
        net,
        secs: creep.secs as f64,
    }
}

/// Movements out of stillness and back to it that are too abrupt for a hand.
#[derive(Default)]
struct Jumps {
    /// Reports of those whose shape rules out a hand: (first, last)...
    sure: Vec<(usize, usize)>,
    /// ... and of those a hand can have made over a link that stalled.
    unsure: Vec<(usize, usize)>,
    /// Furthest any of them took the cursor (counts).
    largest: f64,
}

/// Whether a hand gives too little force to move the mouse `mm` from rest to
/// rest within the time of these `reports`: 4 d / t^2 at the least, from one
/// report interval before the first of them to the last.
fn too_quick(reports: &[(f64, i32, i32)], mm: f64) -> bool {
    let (first, last) = (reports[0].0, reports[reports.len() - 1].0);
    let gaps = reports.windows(2).map(|w| w[1].0 - w[0].0);
    let longest = gaps.fold(0.0, f64::max);
    // One report, or one bunch of them, does not tell the interval
    let interval = if longest < BUNCH_SPREAD_S {
        LONGEST_INTERVAL_S
    } else {
        longest
    };
    4.0 * mm / 1000.0 / (last - first + interval).powi(2) > HAND_ACCEL
}

/// Whether at least a tenth of the reports within movements came over a slow
/// link. One that sends all it held back in a bunch has other reports too.
/// Those no larger than noise do not count: they are as sparse on any link.
fn slow_link(reports: &[(f64, i32, i32)], dpi: f64) -> bool {
    let noise = Scale::Dpi(dpi).limits().0;
    let gaps: Vec<f64> = reports
        .windows(2)
        .filter(|w| f64::hypot(w[1].1 as f64, w[1].2 as f64) > noise)
        .map(|w| w[1].0 - w[0].0)
        .filter(|&gap| gap < BUNCH_GAP_S)
        .collect();
    let slow = gaps.iter().filter(|&&gap| gap > SLOW_GAP_S).count();
    slow > 0 && 10 * slow >= gaps.len()
}

/// The jumps in `secs` seconds of raw `moves` at `dpi`.
fn jumps(moves: &[(f64, f64, f64)], secs: usize, dpi: f64) -> Jumps {
    let mut found = Jumps::default();
    let reports: Vec<(f64, i32, i32)> = moves
        .iter()
        .map(|&(t, dx, dy)| (t, dx as i32, dy as i32))
        .collect();
    let reach = |first: usize, last: usize| reach_and_net(moves[first..=last].iter()).0;
    let parts = movements(&reports, dpi);
    // Bunches that a slow link sends after a stall have the times of the link:
    // a hand's whole movement can be one of them
    let slow = slow_link(&reports, dpi);
    let bunch = |first: usize, last: usize| {
        let mut pairs = reports[first..=last].windows(2);
        pairs.all(|w| w[1].0 - w[0].0 < BUNCH_SPREAD_S)
    };
    for group in parts.chunk_by(|a, b| reports[b.0].0 - reports[a.1].0 < JUMP_APART_S) {
        let (first, last) = (group[0].0, group[group.len() - 1].1);
        let (from, to) = (reports[first].0, reports[last].0);
        let size = reach(first, last);
        let mm = counts_to_mm(size, dpi);
        // Cut off by the recording: how it started or stopped was not seen
        let cut_off = from < JUMP_APART_S || to > secs as f64 - JUMP_APART_S;
        if cut_off || mm < JUMP_MM {
            continue;
        }
        // A resting mouse's stray counts beside a jump do not excuse it
        let large = |p: &&(usize, usize, bool)| counts_to_mm(reach(p.0, p.1), dpi) > STILL_MM;
        let beyond_hand =
            group.iter().any(|p| large(&p)) && group.iter().filter(large).all(|p| p.2);
        let timed = !(slow && bunch(first, last));
        if beyond_hand && timed && (to - from) * 1000.0 <= JUMP_WINDOW_MS {
            found.sure.push((first, last));
        } else if beyond_hand || too_quick(&reports[first..=last], mm) {
            found.unsure.push((first, last));
        } else {
            continue;
        }
        found.largest = found.largest.max(size);
    }
    found
}

/// Judge `secs` seconds of a mouse at rest. Movement in fewer than
/// `spread_seconds` separate seconds is a disturbance, not the sensor.
pub fn judge(
    recording: &RestRecording,
    secs: usize,
    spread_seconds: usize,
    scale: Scale,
) -> RestJudgement {
    let secs = secs.max(1);
    let second = |t: f64| (t.max(0.0) as usize).min(secs - 1);
    let jumps = match scale {
        Scale::Dpi(dpi) => jumps(&recording.moves, secs, dpi),
        // Too abrupt for a hand at that DPI, perhaps not at a higher one
        Scale::AssumedDpi => {
            let mut found = jumps(&recording.moves, secs, DEFAULT_DPI);
            found.unsure.append(&mut found.sure);
            found
        }
        Scale::PointerUnits => Jumps::default(),
    };
    let furthest = reach_and_net(recording.moves.iter()).0;
    let active_seconds = (0..secs)
        .filter(|&s| recording.moves.iter().any(|m| second(m.0) == s))
        .count();
    let outside = |jumps: &[(usize, usize)], moves: &[(f64, f64, f64)]| {
        let inside = |i: usize| jumps.iter().any(|j| (j.0..=j.1).contains(&i));
        let kept = (0..moves.len()).filter(|&i| !inside(i));
        kept.map(|i| moves[i]).collect::<Vec<_>>()
    };
    // No hand made the clear jumps, so the rest is judged without them. A
    // single one stays with others that are less clear: together they are one
    // fault, and it must not get weaker because one of them shows better.
    let sure = jumps.sure.len();
    let moves = if sure >= CONFIRMED_JUMPS || jumps.unsure.is_empty() {
        outside(&jumps.sure, &recording.moves)
    } else {
        recording.moves.clone()
    };
    let (reach, _) = reach_and_net(moves.iter());
    let (noise, fault) = scale.limits();

    // Each second on its own: reports, how far it got, where it ended
    let mut reports = vec![0usize; secs];
    for &(t, ..) in &moves {
        reports[second(t)] += 1;
    }
    let (far, nets): (Vec<f64>, Vec<Vector>) = (0..secs)
        .map(|s| reach_and_net(moves.iter().filter(|m| second(m.0) == s)))
        .unzip();
    let reach_in =
        |keep: &dyn Fn(usize) -> bool| reach_and_net(moves.iter().filter(|m| keep(second(m.0)))).0;
    let busiest_from = |from: usize| {
        (from..secs)
            .max_by(|&a, &b| far[a].total_cmp(&far[b]))
            .unwrap_or(from)
    };

    let mut judged_reach = reach;
    let mut moving_seconds = reports.iter().filter(|&&n| n > 0).count();
    // Seconds whose movement was put down to the hand or a bump
    let mut by_hand = vec![false; secs];

    let kind = if moves.is_empty() {
        RestKind::Still
    } else if let Some(creep) = creep(&nets, reach) {
        drift(creep, scale)
    } else if reach <= noise {
        RestKind::Noise
    } else {
        // Movement that runs from the start and then stops for good is the
        // hand still leaving the mouse, however long that took. A hand
        // resting on the mouse moves it only now and then, so it can also
        // leave after a still second: the busiest second is the hand lifting
        // off when it got at least as far as everything before it and only
        // noise follows it for at least a whole second. The busiest second of
        // a noisy sensor is no larger than its noise before it. A burst in
        // the last second is not excused: it may be the next step started
        // early.
        let lead = reports.iter().take_while(|&&n| n > 0).count();
        let lead = if lead < secs { lead } else { 0 };
        let burst = busiest_from(0);
        let lifts_off = burst + 1 < secs
            && far[burst] > noise
            && far[burst] >= reach_in(&|s| s < burst)
            && reach_in(&|s| s > burst) <= noise;
        let left = lead.max(if lifts_off { burst + 1 } else { 0 });
        // One burst cannot make a fault by itself, so the sensor is judged on
        // the movement outside the busiest second that is left.
        let bump = busiest_from(left);
        let kept = |s: usize| s >= left && s != bump;
        let kept_nets: Vec<Vector> = (0..secs).filter(|&s| kept(s)).map(|s| nets[s]).collect();
        judged_reach = reach_in(&kept);
        moving_seconds = reports[left.min(secs)..].iter().filter(|&&n| n > 0).count();
        by_hand[..left].fill(true);
        if moving_seconds == 0 {
            RestKind::LateHand {
                from: reports.iter().take_while(|&&n| n == 0).count(),
                until: left,
            }
        } else if reach_in(&|s| s >= left) <= noise {
            RestKind::Burst
        } else if moving_seconds < spread_seconds {
            by_hand.fill(true);
            RestKind::Burst
        } else if judged_reach <= noise && far[bump] > noise {
            by_hand[bump] = true;
            RestKind::Burst
        } else if let Some(creep) = creep(&kept_nets, judged_reach) {
            by_hand.fill(false);
            // After a hand the pad has only just begun to spring back
            let after_a_hand = left > 0 || bump + 1 < secs;
            let slowing = creep.slowing || after_a_hand;
            drift(Creep { slowing, ..creep }, scale)
        } else if judged_reach <= noise {
            RestKind::Noise
        } else {
            by_hand.fill(false);
            // Blamed at an unknown DPI only for what is too much at any
            let (normal, fault) = match scale {
                Scale::AssumedDpi => Scale::Dpi(HIGHEST_DPI).limits(),
                _ => (noise, fault),
            };
            if judged_reach <= normal {
                RestKind::JitterUnlessHighDpi
            } else {
                RestKind::Jitter {
                    strong: judged_reach >= fault,
                }
            }
        }
    };

    // A hand is told by its movement: a press in a second put down to it, or
    // close to its movement, says nothing about the switch.
    let hand_was_there = |t: f64| {
        kind.is_disturbance()
            && (matches!(kind, RestKind::LateHand { .. }) && by_hand[second(t)]
                || moves
                    .iter()
                    .any(|m| by_hand[second(m.0)] && (m.0 - t).abs() <= HAND_NEAR_S))
    };
    let phantom = |times: &[f64]| {
        let mut separate = 0;
        let mut last = f64::NEG_INFINITY;
        for &t in times.iter().filter(|&&t| !hand_was_there(t)) {
            if t - last > SAME_CLICK_S {
                separate += 1;
                last = t;
            }
        }
        match separate {
            0 if times.is_empty() => PhantomInput::None,
            0 => PhantomInput::ByHand,
            1 => PhantomInput::Once,
            n => PhantomInput::Repeated(n),
        }
    };
    let press_times: Vec<f64> = recording.presses.iter().map(|p| p.0).collect();
    let mut buttons: Vec<MouseButton> = Vec::new();
    for &(_, button) in &recording.presses {
        if !buttons.contains(&button) {
            buttons.push(button);
        }
    }
    let largest = jumps.largest;
    let count = sure + jumps.unsure.len();
    // Movement all through the recording that was nothing but jumps neither
    // crept nor trembled, even if each could be a hand's
    let all_jumps = [&jumps.sure[..], &jumps.unsure[..]].concat();
    let only_jumps = reach_and_net(outside(&all_jumps, &recording.moves).iter()).0 <= noise;
    let kind = match kind.rank() {
        _ if sure >= CONFIRMED_JUMPS => RestKind::Jumps {
            count: sure,
            largest,
        },
        0 if count > 0 => RestKind::PossibleJumps { count, largest },
        1 if count > 1 && only_jumps => RestKind::PossibleJumps { count, largest },
        2.. if count > 1 && only_jumps => RestKind::Jumps { count, largest },
        _ => kind,
    };
    RestJudgement {
        kind,
        scale,
        reports: recording.moves.len(),
        reach: furthest,
        judged_reach,
        active_seconds,
        moving_seconds,
        secs,
        clicks: phantom(&press_times),
        scrolls: phantom(&recording.scrolls),
        jumps: sure,
        possible_jumps: jumps.unsure.len(),
        largest_jump: largest,
        only_jumps,
        most_samples: false,
        worse_samples: false,
        presses: recording.presses.len(),
        released: recording.released,
        notches: recording.scrolls.len(),
        buttons,
    }
}

impl RestJudgement {
    /// "The left button was", "The left and right buttons were".
    fn buttons_were(&self) -> String {
        let names: Vec<&str> = self.buttons.iter().map(|b| b.name()).collect();
        match names.as_slice() {
            // "button 9" already says what it is
            [one] if one.starts_with("button") => format!("The mouse's {} was", one),
            [one] => format!("The {} button was", one),
            [first @ .., last] => {
                format!("The {} and {} buttons were", first.join(", "), last)
            }
            [] => "A button was".to_string(),
        }
    }

    /// Net speed of a drift in units per minute.
    pub fn drift_per_minute(&self) -> Option<f64> {
        match self.kind {
            RestKind::Drift { net, secs, .. } => Some(net / secs * 60.0),
            _ => None,
        }
    }

    /// Speed of a drift: "about 200 counts a minute (0.11 mm/s)".
    pub fn drift_speed(&self) -> Option<String> {
        let RestKind::Drift { net, secs, .. } = self.kind else {
            return None;
        };
        let per_minute = format!(
            "about {:.0} {} a minute",
            net / secs * 60.0,
            self.scale.unit()
        );
        Some(match self.scale.mm(net / secs) {
            Some(mm) => format!("{} ({} mm/s)", per_minute, mm_text(mm)),
            None => per_minute,
        })
    }

    /// What the movement was and what to do about it. `cannot_lift`: the
    /// user said the device is a trackball or pointing stick, which has no
    /// surface to change.
    pub fn movement_text(&self, cannot_lift: bool) -> String {
        let mut text = self.kind_text(cannot_lift);
        if self.worse_samples {
            text += " Some samples were worse: if nobody touched the mouse or the desk then, take a few more samples to see whether it comes back.";
        }
        text
    }

    fn kind_text(&self, cannot_lift: bool) -> String {
        let n = self.reports;
        let reach = self.scale.amount(self.reach);
        let judged = self.scale.amount(self.judged_reach);
        let touched = "If your hand was on the mouse, re-run without touching it.";
        match self.kind {
            RestKind::Still if self.most_samples => {
                "In most samples no movement was reported while the mouse was untouched.".to_string()
            }
            RestKind::Still => "No movement was reported while the mouse was untouched.".to_string(),
            RestKind::Noise => {
                let effect = if self.reach <= NOISE_COUNTS {
                    "The cursor may tremble by a pixel or two but does not wander."
                } else {
                    "At this DPI setting that can show as the cursor trembling on the spot; a lower DPI makes it smaller."
                };
                let quieter = if cannot_lift {
                    "It is not a fault."
                } else {
                    "Another surface can quiet it; it is not a fault."
                };
                format!(
                    "The sensor flickers: {} movement report(s) in {} s that never took the cursor further than {} from where it was. {} {}",
                    n, self.secs, reach, effect, quieter
                )
            }
            RestKind::Settling => format!(
                "The cursor crept {} one way in {} s. A soft mouse pad springing back after the hand leaves moves a mouse at a high DPI that far. If the cursor still creeps a minute later, the sensor is drifting.",
                reach, self.secs
            ),
            RestKind::LateHand { from: 0, until } => format!(
                "{} movement report(s), up to {} from the start, in the first {} second(s) after the time allowed for letting go, then none. That is how a hand leaving the mouse late looks; a drifting sensor keeps moving. If nobody touched the mouse then, re-run to check.",
                n, reach, until
            ),
            RestKind::LateHand { from, until } => format!(
                "{} movement report(s), up to {} from the start, between {} and {} s after the time allowed for letting go, none before and none after. A hand leaving the mouse late, or a knock at the mouse or desk, looks like that; a drifting sensor keeps moving. If nobody touched the mouse or desk then, re-run to check.",
                n, reach, from, until
            ),
            RestKind::Burst => format!(
                "{} movement report(s), up to {} from the start, in short bursts rather than the steady movement of a drifting or noisy sensor, as when the hand leaves late or the mouse or desk is nudged. Re-run without touching the mouse or desk if unsure.",
                n, reach
            ),
            RestKind::Drift { fast, net, secs } => {
                let speed = self.drift_speed().unwrap_or_default();
                let touched = if self.scale == Scale::AssumedDpi {
                    "If your hand was on the mouse, or the mouse is set far above 3200 DPI (where a mouse pad springing back can look like this), re-run without touching it and with the DPI entered."
                } else {
                    touched
                };
                let advice = if cannot_lift {
                    "A pointing stick does this for some seconds after use, while it finds its centre: leave it alone for 10 s and run again. On a trackball, clean the ball and its bearings.".to_string()
                } else if fast {
                    format!("The sensor is drifting or the surface is unsuitable (glass, glossy, or patterned): clean the sensor lens and try another surface. {} {}", touched, POINTING_STICK)
                } else {
                    format!("The sensor is drifting slowly: clean the sensor lens and try another surface. If it still creeps then, the sensor is faulty. {} {}", touched, POINTING_STICK)
                };
                format!(
                    "The cursor crept {} one way in {:.0} s while untouched, {}. {}",
                    self.scale.amount(net),
                    secs,
                    speed,
                    advice
                )
            }
            RestKind::Jitter { strong } => {
                let advice = if cannot_lift {
                    "Clean the ball and its bearings; a pointing stick needs a few seconds after use to settle. If it goes on, the sensor is noisy.".to_string()
                } else if strong {
                    format!("The sensor is noisy or the surface is unsuitable (glass, glossy, or patterned): clean the sensor lens and try another surface. {} {}", touched, TRACKBALL)
                } else {
                    format!("Try a different surface or clean the sensor lens; if it persists the sensor is noisy. {} {}", touched, TRACKBALL)
                };
                format!(
                    "The cursor trembled up to {} from where it was, in {} separate seconds while untouched. {}",
                    judged, self.moving_seconds, advice
                )
            }
            // Neither has a mouse pad that springs back
            RestKind::DriftUnlessHighDpi { net } if cannot_lift => format!(
                "The cursor crept {} one way in {} s while untouched. {}",
                self.scale.amount(net),
                self.secs,
                POINTING_STICK
            ),
            RestKind::DriftUnlessHighDpi { net } => format!(
                "The cursor crept {} one way in {} s while untouched. The mouse's DPI was not given, so it cannot be told what that is: up to about 3200 DPI it means a drifting sensor, at a much higher DPI a soft mouse pad springing back after the hand leaves does it. Enter the mouse's DPI and run again. {}",
                self.scale.amount(net),
                self.secs,
                POINTING_STICK
            ),
            RestKind::JitterUnlessHighDpi => format!(
                "The cursor trembled up to {} from where it was, in {} separate seconds while untouched. The mouse's DPI was not given, so it cannot be told whether that is too much: it is normal for a mouse set to {:.0} DPI or more, and at a lower setting it means a noisy sensor or {}. Enter the mouse's DPI and run again.",
                judged,
                self.moving_seconds,
                normal_from_dpi(self.judged_reach),
                if cannot_lift {
                    "a dirty ball"
                } else {
                    "an unsuitable surface"
                }
            ),
            RestKind::Jumps { count, largest } => format!(
                "The cursor jumped {} times by itself, up to {} at once{}: the sensor loses its place. Try this: {}. Then run again: if it still jumps, the sensor is faulty. If the mouse was touched or knocked meanwhile, re-run without touching it{}.",
                count,
                self.scale.amount(largest),
                if self.jumps >= CONFIRMED_JUMPS {
                    ". No hand starts and stops a mouse that abruptly"
                } else {
                    ", and lay still in between"
                },
                against_jumps(cannot_lift),
                if self.scale == Scale::AssumedDpi {
                    " and with the DPI entered"
                } else {
                    ""
                }
            ),
            RestKind::PossibleJumps { count, largest } => {
                let jumped = match count {
                    1 => format!("once, by {}", self.scale.amount(largest)),
                    n => format!("{} times, up to {} at once", n, self.scale.amount(largest)),
                };
                let (beside, that_is) = match count {
                    _ if self.only_jumps => ("while the mouse lay still", "That is"),
                    1 => (MOVED_BESIDE, "The jump is"),
                    _ => (MOVED_BESIDE, "The jumps are"),
                };
                let fix = against_jumps(cannot_lift);
                if self.scale == Scale::AssumedDpi {
                    return format!(
                        "The cursor jumped {}, {}. The mouse's DPI was not given, so it cannot be told what that is: at the assumed {:.0} DPI it is more abrupt than a hand and points to the sensor, at a higher DPI a quick nudge can look the same. Enter the mouse's DPI and run again without touching the mouse or the desk. If it jumps again: {}.",
                        jumped, beside, DEFAULT_DPI, fix
                    );
                }
                let why = if self.jumps == count {
                    "but a single one can be a knock"
                } else {
                    "but a nudge can look like that when the connection stalls for a moment"
                };
                format!(
                    "The cursor jumped {}, {}. {} more abrupt than a hand, {}. Run again without touching the mouse or the desk. If it jumps again: {}. If that does not help, the sensor is faulty.",
                    jumped, beside, that_is, why, fix
                )
            }
        }
    }

    /// Title and text for presses during the rest, `None` without any.
    pub fn click_text(&self) -> Option<(&'static str, String)> {
        let who = self.buttons_were();
        Some(match self.clicks {
            PhantomInput::None => return None,
            // The movement may have been the sensor's, so no hand is claimed
            PhantomInput::ByHand if matches!(self.kind, RestKind::PossibleJumps { .. }) => (
                "Click during the rest step",
                format!(
                    "{} pressed before or just after the cursor last moved, so it may have been your hand and says nothing about the switch. Run again without touching the mouse to check for phantom clicks.",
                    who
                ),
            ),
            PhantomInput::ByHand => (
                "Click before the hand had left",
                format!(
                    "{} pressed while the hand was still moving the mouse, so this says nothing about the switch. Run again without touching the mouse to check for phantom clicks.",
                    who
                ),
            ),
            PhantomInput::Once => (
                "Click during the rest step",
                format!(
                    "{} pressed {} while the mouse should have been untouched. If you did not click, the switch is firing on its own. Run again without touching the mouse: if it happens again, it is the switch.",
                    who,
                    match self.presses {
                        1 => "once".to_string(),
                        n => format!("{} times in quick succession", n),
                    }
                ),
            ),
            PhantomInput::Repeated(moments) => (
                "Phantom clicks",
                format!(
                    "{} pressed at {} separate moments ({} press(es) in all) while the mouse was untouched: a switch firing on its own. If you clicked, re-run without touching the mouse.",
                    who, moments, self.presses
                ),
            ),
        })
    }

    /// Title and text for wheel notches during the rest, `None` without any.
    pub fn scroll_text(&self) -> Option<(&'static str, String)> {
        Some(match self.scrolls {
            PhantomInput::None => return None,
            PhantomInput::ByHand if matches!(self.kind, RestKind::PossibleJumps { .. }) => (
                "Scroll during the rest step",
                "The wheel turned before or just after the cursor last moved, so it may have been your hand and says nothing about the wheel. Run again without touching the mouse to check for phantom scrolling.".to_string(),
            ),
            PhantomInput::ByHand => (
                "Scroll before the hand had left",
                "The wheel turned while the hand was still moving the mouse, so this says nothing about the wheel. Run again without touching the mouse to check for phantom scrolling.".to_string(),
            ),
            PhantomInput::Once | PhantomInput::Repeated(_) => (
                "Phantom scroll events",
                format!(
                    "{} scroll notch(es) were reported while the mouse was untouched. The wheel encoder may be dirty or failing. If you touched the wheel, re-run without touching it.",
                    self.notches
                ),
            ),
        })
    }

    /// Why a Jitter test sets this sample aside, `None` for one it rates.
    pub fn set_aside(&self) -> Option<String> {
        let touched = if self.clicks != PhantomInput::None {
            Some(format!(
                "{} pressed",
                self.buttons_were().replacen('T', "t", 1)
            ))
        } else if self.released {
            Some("a mouse button was clicked or released".to_string())
        } else if self.scrolls != PhantomInput::None {
            Some("the wheel turned".to_string())
        } else {
            None
        };
        if let Some(touched) = touched {
            return Some(format!(
                "{} while recording, so the hand was probably on the mouse",
                touched
            ));
        }
        let how = match self.kind {
            RestKind::LateHand { from, until } if until - from > 1 => {
                "stopped before the sample ended, as when the hand leaves late; a noisy sensor goes on"
            }
            kind if kind.is_disturbance() => {
                "came in short bursts, as from a bump or the hand leaving late, not as steady sensor noise"
            }
            _ => return None,
        };
        Some(format!(
            "the movement ({} movement report(s), up to {}) {}",
            self.reports,
            self.scale.amount(self.reach),
            how
        ))
    }
}

/// What several samples of a mouse at rest show together: the [`typical`]
/// one, but jumps count wherever they were. A sensor that throws the cursor
/// now and then leaves most samples still.
pub fn overall(samples: &[RestJudgement]) -> Option<RestJudgement> {
    let typical = typical(samples)?;
    let sure: usize = samples.iter().map(|s| s.jumps).sum();
    // A trembling cursor hops about too: its sample is outvoted as any other
    let possible = |s: &RestJudgement| match s.kind {
        RestKind::Jumps { .. } | RestKind::PossibleJumps { .. } => s.possible_jumps,
        _ => 0,
    };
    let count = sure + samples.iter().map(possible).sum::<usize>();
    let size = |s: &RestJudgement| s.scale.mm(s.largest_jump).unwrap_or(0.0);
    let jumped = || samples.iter().filter(|s| s.jumps + possible(s) > 0);
    let worst = jumped().max_by(|a, b| size(a).total_cmp(&size(b)));
    let largest = worst.map_or(0.0, |w| w.largest_jump);
    let kind = match typical.kind {
        kind if kind.rank() == 3 => None,
        _ if sure >= CONFIRMED_JUMPS => Some(RestKind::Jumps {
            count: sure,
            largest,
        }),
        // Not clear in any sample, but more than one: a good rating would
        // deny them
        kind if count >= CONFIRMED_JUMPS
            && (kind.rank() == 0 || matches!(kind, RestKind::PossibleJumps { .. })) =>
        {
            Some(RestKind::PossibleJumps { count, largest })
        }
        _ => None,
    };
    if let Some((kind, worst)) = kind.zip(worst) {
        return Some(RestJudgement {
            kind,
            jumps: sure,
            possible_jumps: count - sure,
            only_jumps: jumped().all(|s| s.only_jumps),
            ..worst.clone()
        });
    }
    Some(RestJudgement {
        most_samples: samples.iter().any(|s| s.reports > 0),
        worse_samples: samples.iter().any(|s| s.kind.rank() > typical.kind.rank()),
        ..typical.clone()
    })
}

/// The sample that stands for several: at least half of the samples are no
/// worse, so one disturbed sample does not decide the rating and of two that
/// disagree the worse one counts.
fn typical(samples: &[RestJudgement]) -> Option<&RestJudgement> {
    let mut sorted: Vec<&RestJudgement> = samples.iter().collect();
    sorted.sort_by(|a, b| {
        (b.kind.rank().cmp(&a.kind.rank())).then(b.judged_reach.total_cmp(&a.judged_reach))
    });
    sorted.get(samples.len().saturating_sub(1) / 2).copied()
}

/// What [`MAX_SET_ASIDE`] samples set aside in a row mean. A sensor that
/// jumps now and then looks like a hand or a shaking desk every time, so the
/// samples cannot settle it, but asking for yet another one does not either.
pub fn set_aside_statement(samples: usize) -> String {
    format!(
        "{} samples in a row were disturbed. If your hand was off the mouse each time and nothing shook the desk, the mouse sends input on its own now and then: try another surface and another USB port, and run Auto Diagnostics, which also looks for phantom clicks.",
        samples
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const KNOWN: Scale = Scale::Dpi(800.0);

    fn recording(moves: &[(f64, i32, i32)]) -> RestRecording {
        let mut r = RestRecording::default();
        for &(t, dx, dy) in moves {
            r.movement(t, dx as f64, dy as f64);
        }
        r
    }

    fn kind(moves: &[(f64, i32, i32)], scale: Scale) -> RestKind {
        judge(&recording(moves), 5, 3, scale).kind
    }

    /// One count out and back, `per_s` reports a second.
    fn flicker(per_s: f64) -> Vec<(f64, i32, i32)> {
        (0..(5.0 * per_s) as usize)
            .map(|i| ((i as f64 + 0.5) / per_s, 1 - 2 * (i as i32 % 2), 0))
            .collect()
    }

    /// Whole counts of a cursor creeping `per_s` counts a second to the right.
    fn drift_of(per_s: f64) -> Vec<(f64, i32, i32)> {
        (0..(5.0 * per_s) as usize)
            .map(|i| ((i as f64 + 0.5) / per_s, 1, 0))
            .collect()
    }

    /// A cursor hopping between places up to `size` counts from its own.
    fn hops(size: i32) -> Vec<(f64, i32, i32)> {
        let places = [0, 1, -1, 0, 1, 0, -1, 1, 0, -1];
        let mut at = (0, 0);
        (0..40)
            .map(|i| {
                let to = (places[i % 10] * size, places[(i * 3 + 1) % 10] * size / 2);
                let step = (0.06 + 0.12 * i as f64, to.0 - at.0, to.1 - at.1);
                at = to;
                step
            })
            .collect()
    }

    #[test]
    fn flicker_that_goes_nowhere_is_noise_however_often() {
        for scale in [KNOWN, Scale::Dpi(26_000.0), Scale::AssumedDpi] {
            for per_s in [1.0, 2.0, 5.0, 10.0, 80.0] {
                let j = judge(&recording(&flicker(per_s)), 5, 3, scale);
                assert_eq!(j.kind, RestKind::Noise, "{} a second", per_s);
                assert_eq!(j.reach, 1.0);
            }
        }
        let text = judge(&recording(&flicker(5.0)), 5, 3, KNOWN).movement_text(false);
        assert!(text.contains("1 count (0.032 mm)"), "{}", text);
        assert!(text.contains("tremble"), "{}", text);
        // On both axes at once
        let both: Vec<_> = (0..60)
            .map(|i| (0.08 * i as f64, 1 - 2 * (i % 2), 1 - 2 * ((i / 2) % 2)))
            .collect();
        assert_eq!(kind(&both, Scale::AssumedDpi), RestKind::Noise);
        assert_eq!(kind(&[], KNOWN), RestKind::Still);
    }

    #[test]
    fn slow_creep_is_drift_not_the_hand_or_noise() {
        // 4 counts in 5 s: 48 pixels a minute at one pixel a count
        let j = judge(&recording(&drift_of(0.8)), 5, 3, Scale::Dpi(400.0));
        assert!(
            matches!(j.kind, RestKind::Drift { fast: false, .. }),
            "{:?}",
            j
        );
        assert_eq!(
            j.drift_speed().unwrap(),
            "about 48 counts a minute (0.051 mm/s)"
        );
        // The last second empty by chance: not the hand leaving late
        let sparse = [(0.4, 1, 0), (1.9, 1, 0), (3.2, 1, 0)];
        assert!(matches!(
            kind(&sparse, KNOWN),
            RestKind::Drift { fast: false, .. }
        ));
        // Flicker on top does not hide it
        let mut noisy: Vec<_> = drift_of(1.6).into_iter().chain(flicker(20.0)).collect();
        noisy.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(matches!(
            kind(&noisy, KNOWN),
            RestKind::Drift { fast: false, .. }
        ));
        // Nor does a bump in the middle
        let mut bumped = drift_of(2.0);
        bumped.extend((0..10).map(|i| (2.6 + 0.01 * i as f64, 4, 3)));
        bumped.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(matches!(
            kind(&bumped, KNOWN),
            RestKind::Drift { fast: false, .. }
        ));
    }

    #[test]
    fn fast_drift_is_a_fault_at_every_dpi() {
        for scale in [
            Scale::Dpi(400.0),
            KNOWN,
            Scale::Dpi(26_000.0),
            Scale::AssumedDpi,
            Scale::PointerUnits,
        ] {
            assert!(
                matches!(
                    kind(&drift_of(40.0), scale),
                    RestKind::Drift { fast: true, .. }
                ),
                "{:?}",
                scale
            );
        }
        // Without raw input no distance is claimed
        let j = judge(&recording(&drift_of(40.0)), 5, 3, Scale::PointerUnits);
        let text = j.movement_text(false);
        assert!(text.contains("200 pointer units one way"), "{}", text);
        assert!(!text.contains("mm"), "{}", text);
    }

    #[test]
    fn a_pad_springing_back_is_not_drift() {
        // 12000 DPI: 0.017 mm over the 5 s, slowing down
        let mut moves = Vec::new();
        let at = |t: f64| (15e-3 * ((t + 2.5) / 0.5).ln() / 25.4 * 12_000.0) as i32;
        let mut last = at(0.0);
        for i in 1..5000 {
            let t = i as f64 / 1000.0;
            if at(t) != last {
                moves.push((t, at(t) - last, 0));
                last = at(t);
            }
        }
        let j = judge(&recording(&moves), 5, 3, Scale::Dpi(12_000.0));
        assert_eq!(j.kind, RestKind::Settling, "{:?}", j);
        assert_eq!(j.kind.rank(), 0);

        // 0.03 mm at 45000 DPI: many counts, but no fault without the DPI
        let mut moves = Vec::new();
        let mut last = 0;
        for i in 1..5000 {
            let t = i as f64 / 1000.0;
            let at = (0.03 * (1.0 - (-t / 2.0).exp()) / 25.4 * 45_000.0) as i32;
            if at != last {
                moves.push((t, at - last, 0));
                last = at;
            }
        }
        assert!(last > 45, "{last}");
        let j = judge(&recording(&moves), 5, 3, Scale::AssumedDpi);
        assert!(
            matches!(j.kind, RestKind::DriftUnlessHighDpi { .. }),
            "{:?}",
            j
        );
        assert!(j.movement_text(false).contains("Enter the mouse's DPI"));
    }

    #[test]
    fn trembling_is_judged_by_distance_not_counts() {
        // Within 8 counts: 0.25 mm at 800 DPI, 0.008 mm at 26000
        let moves = hops(8);
        assert_eq!(kind(&moves, KNOWN), RestKind::Jitter { strong: false });
        assert_eq!(kind(&moves, Scale::Dpi(26_000.0)), RestKind::Noise);
        // Unknown DPI: neither a warning nor a pass, and the DPI is asked for
        let j = judge(&recording(&moves), 5, 3, Scale::AssumedDpi);
        assert_eq!(j.kind, RestKind::JitterUnlessHighDpi);
        assert!(j.movement_text(false).contains("Enter the mouse's DPI"));
        // 30 counts are a millimetre at 800 DPI, and ordinary noise from
        // 8000 DPI
        assert_eq!(kind(&hops(30), KNOWN), RestKind::Jitter { strong: true });
        let j = judge(&recording(&hops(30)), 5, 3, Scale::AssumedDpi);
        assert_eq!(j.kind, RestKind::JitterUnlessHighDpi);
        let text = j.movement_text(false);
        let from = normal_from_dpi(j.judged_reach);
        assert!((8000.0..9000.0).contains(&from), "{from}");
        assert!(text.contains(&format!("set to {from:.0} DPI or more")));
        assert_eq!(kind(&hops(30), Scale::Dpi(from)), RestKind::Noise);
        assert_eq!(
            kind(&hops(30), Scale::Dpi(from - 200.0)),
            RestKind::Jitter { strong: false }
        );
        // What is too much at any DPI needs none to be named
        for (size, strong) in [(300, false), (1500, true)] {
            for scale in [Scale::AssumedDpi, Scale::Dpi(HIGHEST_DPI)] {
                assert_eq!(kind(&hops(size), scale), RestKind::Jitter { strong });
            }
        }
        assert_eq!(
            kind(&hops(8), Scale::PointerUnits),
            RestKind::Jitter { strong: false }
        );
    }

    #[test]
    fn a_bump_or_a_late_hand_is_not_the_sensor() {
        // The desk is bumped once
        let bump: Vec<_> = (0..25).map(|i| (1.2 + 0.01 * i as f64, 1, 1)).collect();
        let k = kind(&bump, KNOWN);
        assert!(k.is_disturbance(), "{:?}", k);
        // ... also on a sensor that flickers all the time
        let mut flickering = flicker(30.0);
        flickering.extend(&bump);
        flickering.sort_by(|a, b| a.0.total_cmp(&b.0));
        for scale in [KNOWN, Scale::AssumedDpi] {
            let k = kind(&flickering, scale);
            assert!(k.is_disturbance(), "{:?}", k);
        }
        // The hand stays on the mouse for 2.4 s, pushing it one way
        let late: Vec<_> = (0..40).map(|i| (0.06 * i as f64, 2, -1)).collect();
        assert_eq!(kind(&late, KNOWN), RestKind::LateHand { from: 0, until: 3 });
        // ... and for 3.9 s: a drift does not stop for a whole second
        let late: Vec<_> = (0..40).map(|i| (0.1 * i as f64, 1, 0)).collect();
        assert_eq!(kind(&late, KNOWN), RestKind::LateHand { from: 0, until: 4 });
    }

    /// Reports of a mouse of `hz` and `dpi` that goes `mm` sideways in `ms`,
    /// at an even speed or speeding up and slowing down as a hand does.
    fn thrown(at: f64, mm: f64, ms: f64, hz: f64, dpi: f64, by_hand: bool) -> Vec<(f64, i32, i32)> {
        let place = |k: usize| {
            let s = (k as f64 * 1000.0 / hz / ms).min(1.0);
            let done = if by_hand {
                s * s * s * (10.0 - 15.0 * s + 6.0 * s * s)
            } else {
                s
            };
            (mm * done / 25.4 * dpi).round() as i32
        };
        (1..=(ms * hz / 1000.0).ceil() as usize)
            .map(|k| (at + k as f64 / hz, place(k) - place(k - 1), 0))
            .filter(|r| r.1 != 0)
            .collect()
    }

    /// The same thing at each of `times`, one after the other.
    fn at_times(times: &[f64], one: impl Fn(f64) -> Vec<(f64, i32, i32)>) -> Vec<(f64, i32, i32)> {
        times.iter().flat_map(|&t| one(t)).collect()
    }

    #[test]
    fn a_cursor_that_jumps_by_itself_is_not_the_hand() {
        // 5 mm in 10 ms: hundreds of m/s^2. Quiet afterwards or not, it was
        // no hand leaving late, and it did not creep or tremble
        let scale = Scale::Dpi(1600.0);
        let throws =
            |times: &[f64]| at_times(times, |t| thrown(t, 5.0, 10.0, 1000.0, 1600.0, false));
        for times in [
            &[0.5, 1.5, 2.5][..],
            &[0.5, 1.5, 2.5, 3.5, 4.5],
            &[1.3, 1.6],
        ] {
            let j = judge(&recording(&throws(times)), 5, 3, scale);
            let count = times.len();
            assert_eq!(
                j.kind,
                RestKind::Jumps {
                    count,
                    largest: 315.0
                }
            );
            assert_eq!(j.kind.rank(), 3);
            assert_eq!((j.set_aside(), j.reports), (None, 10 * count));
            let text = j.movement_text(false);
            for part in ["times by itself", "315 counts (5.0 mm)", "lens", "surface"] {
                assert!(text.contains(part), "{}: {}", part, text);
            }
            let text = j.movement_text(true);
            assert!(
                text.contains("ball") && !text.contains("surface"),
                "{}",
                text
            );
        }

        // Once: left open, with what to do
        let j = judge(&recording(&throws(&[3.5])), 5, 3, scale);
        assert_eq!(
            j.kind,
            RestKind::PossibleJumps {
                count: 1,
                largest: 315.0
            }
        );
        assert_eq!((j.kind.rank(), j.set_aside()), (1, None));
        let text = j.movement_text(false);
        assert!(
            text.starts_with("The cursor jumped once, by 315 counts (5.0 mm)"),
            "{}",
            text
        );
        assert!(text.contains("Run again without touching"), "{}", text);
        // A sensor that also creeps is drifting, whatever else it did once
        let mut creeping = drift_of(4.0);
        creeping.extend(throws(&[2.55]));
        creeping.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(matches!(kind(&creeping, scale), RestKind::Drift { .. }));

        // The DPI not given: never a fault, and the DPI is asked for
        let j = judge(
            &recording(&throws(&[0.5, 1.5, 2.5])),
            5,
            3,
            Scale::AssumedDpi,
        );
        assert_eq!(
            j.kind,
            RestKind::PossibleJumps {
                count: 3,
                largest: 315.0
            }
        );
        assert!(j.movement_text(false).contains("Enter the mouse's DPI"));
        // Pointer movement has no distance to judge a hand by
        assert!(kind(&throws(&[0.5, 1.5]), Scale::PointerUnits).is_disturbance());
    }

    #[test]
    fn a_quick_hand_or_a_knock_is_no_jump() {
        for hz in [125.0, 1000.0, 8000.0] {
            for (mm, ms) in [(3.0, 40.0), (8.0, 60.0), (15.0, 90.0), (1.0, 150.0)] {
                let nudges = at_times(&[0.5, 1.5, 2.5], |t| thrown(t, mm, ms, hz, 1600.0, true));
                let k = kind(&nudges, Scale::Dpi(1600.0));
                assert!(
                    k.is_disturbance(),
                    "{} mm in {} ms at {} Hz: {:?}",
                    mm,
                    ms,
                    hz,
                    k
                );
            }
            // The desk is knocked: abrupt, but only a fraction of a millimetre
            let knocks = at_times(&[1.0, 2.2], |t| thrown(t, 0.6, 4.0, hz, 1600.0, false));
            let k = kind(&knocks, Scale::Dpi(1600.0));
            assert!(k.is_disturbance(), "{} Hz: {:?}", hz, k);
        }
        // A hand sweeps on while the link stalls for 40 ms every 100 ms: each
        // piece starts and stops at full speed, but none out of stillness
        let sweep: Vec<_> = (0..1500)
            .filter(|k| k % 100 >= 40)
            .map(|k| (0.3 + 0.001 * k as f64, 8, 0))
            .collect();
        let k = kind(&sweep, Scale::Dpi(1600.0));
        assert!(k.is_disturbance(), "{:?}", k);
    }

    #[test]
    fn jumps_in_too_few_reports_are_left_open() {
        // 5 mm in one or two reports of a 125 Hz mouse: a sensor, or a hand
        // whose movement a stalled link sent at once
        for times in [&[0.5, 1.5, 2.5][..], &[3.4]] {
            let moves = at_times(times, |t| thrown(t, 5.0, 10.0, 125.0, 1000.0, false));
            let j = judge(&recording(&moves), 5, 3, Scale::Dpi(1000.0));
            let count = times.len();
            assert_eq!(
                j.kind,
                RestKind::PossibleJumps {
                    count,
                    largest: 197.0
                }
            );
            let text = j.movement_text(false);
            assert!(text.contains("connection stalls"), "{}", text);
        }
        // How it started or stopped was not seen: nothing is said about it
        for t in [0.03, 4.97] {
            let moves = thrown(t, 5.0, 10.0, 1000.0, 1600.0, false);
            let k = kind(&moves, Scale::Dpi(1600.0));
            assert!(k.is_disturbance(), "{:?}", k);
        }
    }

    #[test]
    fn jumps_all_through_the_recording_are_called_jumps() {
        // One a second, in one or two reports each: too few to rule out a
        // hand one by one, but nobody moves an untouched mouse all the time.
        // It crept nowhere, although the jumps add up one way
        let moves = at_times(&[0.5, 1.5, 2.5, 3.5, 4.5], |t| {
            thrown(t, 5.0, 10.0, 125.0, 1000.0, false)
        });
        for scale in [Scale::Dpi(1000.0), Scale::AssumedDpi] {
            let j = judge(&recording(&moves), 5, 3, scale);
            let (count, largest) = (5, 197.0);
            assert_eq!(j.kind, RestKind::Jumps { count, largest }, "{:?}", scale);
            let text = j.movement_text(false);
            assert!(text.contains("lay still in between"), "{}", text);
            assert!(!text.contains("No hand"), "{}", text);
            let asked = text.contains("with the DPI entered");
            assert_eq!(asked, scale == Scale::AssumedDpi, "{}", text);
        }
        // With a creep in between it drifts
        let mut moves = moves;
        moves.extend((0..46).map(|i| (0.1 * i as f64 + 0.25, 1, 0)));
        moves.sort_by(|a, b| a.0.total_cmp(&b.0));
        let k = kind(&moves, Scale::Dpi(1000.0));
        assert!(matches!(k, RestKind::Drift { .. }), "{:?}", k);
    }

    #[test]
    fn one_clear_jump_does_not_weaken_the_others() {
        // The same three throws; in the last two cases one of them came in
        // enough reports to show that no hand made it
        let unsure = |t: f64| vec![(t, 320, 0)];
        let sure = |t: f64| thrown(t, 5.0, 10.0, 1000.0, 1600.0, false);
        for moves in [
            [unsure(0.7), unsure(2.5), unsure(4.5)],
            [unsure(0.7), sure(2.5), unsure(4.5)],
            [sure(0.7), unsure(2.5), unsure(4.5)],
        ] {
            let j = judge(&recording(&moves.concat()), 5, 3, Scale::Dpi(1600.0));
            let (count, largest) = (3, 320.0);
            assert_eq!(j.kind, RestKind::Jumps { count, largest });
        }
    }

    #[test]
    fn a_bunch_from_a_slow_link_is_no_clear_jump() {
        // Bluetooth, 15 ms: a hand moves the mouse twice, quickly, while the
        // link stalls, and each move arrives as one evenly spaced bunch
        let bunch =
            |t: f64| -> Vec<_> { (0..8).map(|i| (t + 0.00035 * i as f64, 25, 0)).collect() };
        let bunches = [bunch(1.3), bunch(2.3)].concat();
        let hand: Vec<_> = (0..12).map(|i| (0.3 + 0.015 * i as f64, 9, 4)).collect();
        let moves = [hand, bunches.clone()].concat();
        let j = judge(&recording(&moves), 5, 3, Scale::Dpi(1000.0));
        let (count, largest) = (2, 200.0);
        assert_eq!(j.kind, RestKind::PossibleJumps { count, largest });
        // Without any sign of a slow link they are what they look like, also
        // with a sensor that flickers in between
        let flickering = |size: i32| -> Vec<_> {
            let flicker = (0..40).map(|i| (2.6 + 0.05 * i as f64, size - 2 * size * (i % 2), 0));
            bunches.iter().copied().chain(flicker).collect()
        };
        for moves in [bunches.clone(), flickering(1), flickering(3)] {
            let j = judge(&recording(&moves), 5, 3, Scale::Dpi(1000.0));
            assert_eq!(j.kind, RestKind::Jumps { count, largest });
        }
    }

    #[test]
    fn a_jump_beside_a_hand_is_not_said_to_come_out_of_stillness() {
        // The hand moves the mouse for 2.4 s; the last bit of it is held back
        let hand: Vec<_> = (0..240).map(|i| (0.01 * i as f64, 8, 0)).collect();
        let press = |moves: &[(f64, i32, i32)], t: f64| {
            let mut r = recording(moves);
            r.press(t, MouseButton::Left);
            r.scroll(t);
            r
        };
        for (scale, jumps) in [
            (Scale::Dpi(1600.0), &[2.6][..]),
            (Scale::Dpi(1600.0), &[2.6, 2.8]),
            (Scale::AssumedDpi, &[2.6]),
        ] {
            let held: Vec<_> = jumps.iter().map(|&t| (t, 320, 0)).collect();
            let j = judge(
                &press(&[hand.clone(), held.clone()].concat(), 2.7),
                5,
                3,
                scale,
            );
            let count = jumps.len();
            assert!(
                matches!(j.kind, RestKind::PossibleJumps { count: n, .. } if n == count),
                "{:?}",
                j
            );
            let text = j.movement_text(false);
            assert!(!text.contains("lay still"), "{}", text);
            assert!(text.contains("hand may still have been on"), "{}", text);
            assert!(text.contains("un again without touching"), "{}", text);
            // Nothing but the jump: no hand is claimed, by the press neither
            let j = judge(&press(&held, 2.7), 5, 3, scale);
            let text = j.movement_text(false);
            assert!(text.contains("while the mouse lay still"), "{}", text);
            assert!(!text.contains("your hand"), "{}", text);
            assert_eq!(
                (j.clicks, j.scrolls),
                (PhantomInput::ByHand, PhantomInput::ByHand)
            );
            for (title, text) in [j.click_text().unwrap(), j.scroll_text().unwrap()] {
                assert!(!title.contains("hand"), "{}", title);
                assert!(!text.contains("hand was still moving"), "{}", text);
                assert!(text.contains("may have been your hand"), "{}", text);
            }
        }
    }

    #[test]
    fn a_click_beside_a_jump_is_not_put_down_to_a_hand() {
        let mut r = recording(&thrown(2.0, 5.0, 10.0, 1000.0, 1600.0, false));
        r.press(2.2, MouseButton::Left);
        r.press(3.9, MouseButton::Left);
        let j = judge(&r, 5, 3, Scale::Dpi(1600.0));
        assert_eq!(j.clicks, PhantomInput::Repeated(2));
    }

    #[test]
    fn the_start_is_named_only_when_the_movement_was_there() {
        let nudge = |t: f64| {
            judge(
                &recording(&thrown(t, 2.0, 150.0, 1000.0, 800.0, true)),
                5,
                3,
                KNOWN,
            )
        };
        let j = nudge(0.2);
        assert_eq!(j.kind, RestKind::LateHand { from: 0, until: 1 });
        assert_eq!(j.kind.title(), "Movement at the start of the rest step");
        assert!(j.movement_text(false).contains("in the first 1 second(s)"));
        // After three still seconds
        let j = nudge(3.3);
        assert_eq!(j.kind, RestKind::LateHand { from: 3, until: 4 });
        assert_eq!(j.kind.title(), "Brief movement at rest");
        let text = j.movement_text(false);
        assert!(
            text.contains("between 3 and 4 s") && !text.contains("first"),
            "{}",
            text
        );
    }

    #[test]
    fn a_pointing_stick_or_trackball_is_thought_of() {
        // The Jitter tests cannot be told what the device is
        for per_s in [1.6, 40.0] {
            let j = judge(&recording(&drift_of(per_s)), 5, 3, KNOWN);
            assert!(matches!(j.kind, RestKind::Drift { .. }));
            let text = j.movement_text(false);
            assert!(
                text.contains("pointing stick") && text.contains("trackball"),
                "{}",
                text
            );
        }
        for size in [8, 30] {
            let j = judge(&recording(&hops(size)), 5, 3, KNOWN);
            assert!(matches!(j.kind, RestKind::Jitter { .. }));
            let text = j.movement_text(false);
            assert!(text.contains("On a trackball, clean the ball"), "{}", text);
        }
        // A dirty ball throws the cursor, too
        let jumping = |times: &[f64], scale: Scale| {
            let throw = |t| thrown(t, 5.0, 10.0, 1000.0, 1600.0, false);
            judge(&recording(&at_times(times, throw)), 5, 3, scale)
        };
        for j in [
            jumping(&[1.5, 2.5], Scale::Dpi(1600.0)),
            jumping(&[1.5], Scale::Dpi(1600.0)),
            jumping(&[1.5, 2.5], Scale::AssumedDpi),
        ] {
            assert!(matches!(
                j.kind,
                RestKind::Jumps { .. } | RestKind::PossibleJumps { .. }
            ));
            let text = j.movement_text(false);
            assert!(
                text.contains("sensor lens") && text.contains("on a trackball, clean the ball"),
                "{}",
                text
            );
            // A pointing stick has neither ball nor window
            let text = j.movement_text(true);
            assert!(
                text.contains("on a trackball, clean the ball") && text.contains("pointing stick"),
                "{}",
                text
            );
            assert!(!text.contains("lens"), "{}", text);
        }
        // Said to be one: it has no mouse pad and no surface to blame
        let dying_away: Vec<_> = [0.3, 0.7, 1.2, 1.6, 2.1, 2.4, 2.8, 3.5, 4.5]
            .into_iter()
            .map(|t| (t, 1, 0))
            .collect();
        let j = judge(&recording(&dying_away), 5, 3, Scale::AssumedDpi);
        assert!(
            matches!(j.kind, RestKind::DriftUnlessHighDpi { .. }),
            "{:?}",
            j
        );
        assert!(j.movement_text(false).contains("mouse pad"));
        assert!(!j.movement_text(true).contains("mouse pad"));
        assert!(j.movement_text(true).contains("pointing stick"));
        let j = judge(&recording(&hops(8)), 5, 3, Scale::AssumedDpi);
        assert_eq!(j.kind, RestKind::JitterUnlessHighDpi);
        assert!(!j.movement_text(true).contains("surface"));
    }

    #[test]
    fn a_press_of_a_moving_hand_is_not_a_phantom() {
        // The hand moves the mouse until 1.1 s and clicks at 0.8 s
        let mut r = recording(
            &(0..110)
                .map(|i| (0.01 * i as f64, 3, 1))
                .collect::<Vec<_>>(),
        );
        r.press(0.8, MouseButton::Left);
        let j = judge(&r, 5, 3, KNOWN);
        assert!(j.kind.is_disturbance());
        assert_eq!(j.clicks, PhantomInput::ByHand);
        assert_eq!(j.scrolls, PhantomInput::None);
        // Another one long after the hand has left is not excused
        r.press(4.0, MouseButton::Left);
        assert_eq!(judge(&r, 5, 3, KNOWN).clicks, PhantomInput::Once);
        // A wheel brushed on the way off
        let mut r = recording(&[(1.2, 30, 8), (1.21, 25, 4)]);
        r.scroll(1.5);
        assert_eq!(judge(&r, 5, 3, KNOWN).scrolls, PhantomInput::ByHand);
    }

    #[test]
    fn separate_presses_are_counted_not_a_double_click() {
        let presses = |times: &[f64]| {
            let mut r = RestRecording::default();
            for &t in times {
                r.press(t, MouseButton::Right);
            }
            judge(&r, 5, 3, KNOWN)
        };
        assert_eq!(presses(&[1.0]).clicks, PhantomInput::Once);
        let double = presses(&[1.0, 1.18]);
        assert_eq!(double.clicks, PhantomInput::Once);
        let (_, text) = double.click_text().unwrap();
        assert!(
            text.contains("The right button was pressed 2 times"),
            "{}",
            text
        );
        assert_eq!(presses(&[0.6, 2.4]).clicks, PhantomInput::Repeated(2));
        // A switch chattering all the time is not one long click
        let chatter: Vec<f64> = (0..100).map(|i| 0.05 * i as f64).collect();
        assert!(matches!(
            presses(&chatter).clicks,
            PhantomInput::Repeated(n) if n >= 5
        ));
        // A drifting sensor is no hand: it excuses nothing
        let mut r = recording(&drift_of(10.0));
        r.press(1.0, MouseButton::Left);
        r.press(3.0, MouseButton::Left);
        assert_eq!(judge(&r, 5, 3, KNOWN).clicks, PhantomInput::Repeated(2));
    }

    #[test]
    fn one_odd_sample_does_not_decide_the_rating() {
        let judged = |moves: &[(f64, i32, i32)]| judge(&recording(moves), 5, 3, KNOWN);
        let (still, strong) = (judged(&[]), judged(&hops(30)));
        assert_eq!(typical(&[]), None);
        assert_eq!(typical(std::slice::from_ref(&strong)), Some(&strong));
        let two = [still.clone(), strong.clone()];
        assert_eq!(typical(&two), Some(&strong));
        let three = [still.clone(), strong, still.clone()];
        assert_eq!(typical(&three), Some(&still));
        // ... and the text does not claim more than the samples show
        let j = overall(&three).unwrap();
        assert_eq!(j.kind, RestKind::Still);
        let text = j.movement_text(false);
        assert!(text.starts_with("In most samples no movement"), "{}", text);
        assert!(text.contains("take a few more"), "{}", text);
        let j = overall(&[still.clone(), still.clone()]).unwrap();
        assert_eq!(j, still);
        let j = overall(&[still.clone(), judged(&flicker(5.0)), still]).unwrap();
        let text = j.movement_text(false);
        assert!(text.starts_with("In most samples no movement"), "{}", text);
        assert!(!text.contains("take a few more"), "{}", text);
    }

    #[test]
    fn jumps_count_over_all_samples() {
        // A sensor that jumps now and then leaves most samples still
        let sample = |times: &[f64], mm: f64| {
            let moves = at_times(times, |t| thrown(t, mm, 10.0, 1000.0, 1600.0, false));
            judge(&recording(&moves), 5, 3, Scale::Dpi(1600.0))
        };
        let (still, one, larger) = (sample(&[], 0.0), sample(&[1.0], 4.0), sample(&[2.0], 6.0));
        let two = sample(&[1.0, 3.0], 4.0);
        let kind_of = |samples: &[&RestJudgement]| {
            let samples: Vec<RestJudgement> = samples.iter().map(|&s| s.clone()).collect();
            overall(&samples).unwrap().kind
        };
        let jumped = |count, largest| RestKind::Jumps { count, largest };
        assert_eq!(kind_of(&[&two, &still, &still, &still]), jumped(2, 252.0));
        assert_eq!(
            kind_of(&[&one, &still, &larger, &still, &still]),
            jumped(2, 378.0)
        );
        // One alone does not come back when the test is repeated
        assert_eq!(kind_of(&[&one, &still]).rank(), 1);
        assert_eq!(kind_of(&[&one, &still, &still]), RestKind::Still);

        // A slow mouse never shows them clearly: more than one is no good
        // rating either, whether in one sample or in several
        let slow = |times: &[f64], mm: f64| {
            let moves = at_times(times, |t| thrown(t, mm, 10.0, 125.0, 1600.0, false));
            judge(&recording(&moves), 5, 3, Scale::Dpi(1600.0))
        };
        let (one_slow, two_slow) = (slow(&[2.0], 6.0), slow(&[1.0, 3.0], 5.0));
        let possible = |count, largest| RestKind::PossibleJumps { count, largest };
        assert_eq!(one_slow.kind, possible(1, 378.0));
        for (samples, kind) in [
            (
                vec![&two_slow, &still, &two_slow, &still, &still],
                possible(4, 315.0),
            ),
            (vec![&still, &two_slow, &still], possible(2, 315.0)),
            (
                vec![&one_slow, &still, &still, &two_slow, &still],
                possible(3, 378.0),
            ),
            (
                vec![&one, &one_slow, &still, &still, &still],
                possible(2, 378.0),
            ),
            (vec![&one_slow, &one_slow, &one_slow], possible(3, 378.0)),
            (vec![&one_slow, &still, &still], RestKind::Still),
        ] {
            assert_eq!(kind_of(&samples), kind);
        }
    }

    #[test]
    fn a_disturbed_sample_is_set_aside_with_the_reason() {
        let bump: Vec<_> = (0..25).map(|i| (1.2 + 0.01 * i as f64, 1, 1)).collect();
        let why = judge(&recording(&bump), 5, 3, KNOWN).set_aside().unwrap();
        assert!(why.contains("short bursts"), "{}", why);
        // The hand on the mouse for 3.9 s is no short burst
        let late: Vec<_> = (0..40).map(|i| (0.1 * i as f64, 1, 0)).collect();
        let why = judge(&recording(&late), 5, 3, KNOWN).set_aside().unwrap();
        assert!(why.contains("stopped before the sample ended"), "{}", why);
        let mut r = recording(&[]);
        r.press(1.0, MouseButton::Left);
        let why = judge(&r, 5, 3, KNOWN).set_aside().unwrap();
        assert!(why.contains("left button was pressed"), "{}", why);
        for moves in [vec![], flicker(5.0), drift_of(2.0), hops(8)] {
            assert_eq!(judge(&recording(&moves), 5, 3, KNOWN).set_aside(), None);
        }
    }

    #[test]
    fn amounts_name_what_they_are_worth() {
        assert_eq!(
            Scale::new(true, Some(400.0)).amount(6.3),
            "6.3 counts (0.40 mm)"
        );
        assert_eq!(
            Scale::new(true, None).amount(8.0),
            "8 counts (0.25 mm at an assumed 800 DPI)"
        );
        assert_eq!(
            Scale::new(false, Some(400.0)).amount(12.0),
            "12 pointer units"
        );
    }
}
