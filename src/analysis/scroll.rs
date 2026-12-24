//! Scroll wheel fault checks
//!
//! A wheel encoder reports one notch per detent, in the direction the wheel
//! turns. Two faults show up in that notch stream on their own:
//!
//! - **Skipping**: a worn or dirty encoder briefly reports a notch in the
//!   opposite direction while the wheel is turned one way, so the page jumps
//!   back. A finger cannot stop a wheel and turn it back within
//!   [`Config::scroll_reversal_ms`] (60 ms) of the previous notch, so a
//!   reversal that fast is counted as a skip, unless the wheel stops there:
//!   let go just past a detent, a healthy wheel springs back one notch, so
//!   those are kept apart (`WheelCheck::came_back`). When the wheel is
//!   turned slowly, a misread notch keeps the finger's pace instead, so a
//!   notch that comes alone, the wrong way, in the middle of a steady turn
//!   is counted too (`WheelCheck::lone`). A quick correction by the finger
//!   looks the same, so those alone only ask for a re-test. Auto Diagnostics
//!   counts them all with the same [`WheelCheck`]. A wheel that spins freely
//!   can be caught and thrown the other way faster than that, which is told
//!   from a skip by the wheel going on that way.
//! - **Dead direction**: plenty of notches one way and none the other.
//!
//! Scrolling speed and rhythm are not judged: they describe the hand, not
//! the wheel. A notch that is lost without any report cannot be told apart
//! from the hand turning the wheel less, so it is not detected here.
//!
//! One thing is measured but not judged: how long the wheel keeps turning
//! after a flick ([`WheelCheck::free_spin`]). With its ratchet off, the wheel
//! of many mice coasts for seconds. Its notches then come at a rate that only
//! ever falls, while a hand turns the wheel in strokes and pauses each time
//! the finger goes back. A ratchet that is on, a mouse without free spin and
//! a wheel that something holds fast all stop at once, so that is no fault.
//! A wheel that runs on further than one push of a finger takes it, but not
//! for long, is told apart from both ([`FreeSpin::RunsOn`]).

use super::diagnostics::Config;
use std::collections::VecDeque;

/// Repeated skips at or above this count mean the encoder is failing. One or
/// two can be a hand flicking the wheel back, so they only ask for a re-test.
/// Auto Diagnostics also needs this many before it reports skipping.
pub const SKIP_FAULT_COUNT: usize = 3;

/// Direction changes worth a remark: turning the wheel once each way makes
/// one, and a correction or two a few more.
const MANY_DIRECTION_CHANGES: usize = 6;

/// Said beside every notch count: a lost notch leaves no trace.
pub const LOST_NOTCHES: &str = "Lost notches cannot be seen here: if you had to turn the wheel clearly further than these numbers show, it is losing notches.";

/// No notch for this long after a quick reversal: the wheel had stopped.
/// Between the notches of one stroke of the finger it is well under this.
const STOPPED_MS: f64 = 150.0;

/// A quick finger starts the next stroke sooner than that. Then the wheel had
/// stopped if it took this many times as long as between any two of the last
/// notches of the stroke.
const PAUSE_FACTOR: f64 = 2.0;

/// Notches of one turn of the wheel are less than this apart: longer, and
/// the finger may have paused and turned the wheel back.
const SAME_TURN_MS: f64 = 300.0;

/// A lone wrong-way notch is judged by this many notches on each side...
const TURN_NOTCHES: usize = 4;
/// ... of which this many must go the other way (near the ends of a turn,
/// where there are fewer: all of them, and at least two).
const TURN_AGREE: usize = 3;

/// A wheel that turns freely keeps turning for at least this long (s) without
/// a new push: after a hard flick it usually goes on for several seconds. Two
/// fingers that take turns on a wheel with clicks can pass for one that goes
/// by itself, but not for much more than a second.
const FREE_SPIN_SECS: f64 = 2.0;

/// It makes this many notches in its first half second, or this many in all.
/// A finger gets ten or fifteen out of one stroke, and has to go back for
/// more; slowing down from stroke to stroke, a hand can hide the pauses for a
/// second or two, but not for so many notches.
const FAST_NOTCHES: f64 = 25.0;
const FAST_SECS: f64 = 0.5;
const MANY_NOTCHES: f64 = 75.0;

/// It slows down all the while: the last third of the time brings at most
/// this share of the notches of the first. Unless a finger stopped it early:
/// then it made more of them than any hand does at an even pace.
const FREE_SPIN_SLOWS: f64 = 0.7;
const MORE_THAN_A_HAND: f64 = 120.0;

/// A wheel that makes this many notches and slows down all the while runs on
/// by itself, for however long: one push of a finger takes a wheel with clicks
/// 25 notches at most. Over a slow link two quick strokes can run together and
/// give more, so a turn at an even pace needs this many...
const MORE_THAN_A_PUSH: f64 = 30.0;
const MORE_THAN_TWO_PUSHES: f64 = 45.0;

/// ... within this time (s). A turn of the wheel that made fewer and still
/// went on for longer is one flicked gently, or a hand that slows down.
const SOON_SECS: f64 = 1.0;

/// After more notches than this without a new push the wheel is most likely
/// going by itself: a usual stroke of the finger makes ten or fifteen.
const ONE_STROKE: usize = 16;

/// A flick begins with this many notches within this time (s). Turned slower
/// than that, no wheel is set spinning.
const FLICK_NOTCHES: f64 = 5.0;
const FLICK_SECS: f64 = 0.15;

/// While a wheel only slows down, the notches made between any two moments
/// never fall further than this behind an even pace: up to one, because they
/// come whole. A pause between two strokes leaves them further behind.
const MAX_BEHIND: f64 = 1.25;

/// Notches take longer and longer until the wheel stands still, the last one
/// at most 2.4 times as long as the one before. When one takes longer than
/// this many times that, or than [`LONGEST_NOTCH_MS`], the wheel had stopped...
const NEXT_NOTCH: f64 = 2.5;
const LONGEST_NOTCH_MS: f64 = 500.0;
/// ... and it was pushed when one takes less than this share of the longest
/// so far. (A wheel out of balance speeds up a little on its heavy side.)
const PUSHED: f64 = 0.5;
/// Reports leave in steps of up to 15 ms, or later over a busy link: that
/// adds to the time of one notch and takes from the next (ms).
const NOTCH_SLACK_MS: f64 = 15.0;

/// Reports this close together (ms) are one: faster than any wheel's pace can
/// be told from, or read late by the computer.
const SAME_REPORT_MS: f64 = 5.0;

/// Reports kept of one spin: half a minute of the fastest. Turned on evenly
/// for longer (by a motor), the time starts again.
const MAX_RUN: usize = 6000;

/// The wheel turning without a new push.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spin {
    /// From its first report to its last.
    pub secs: f64,
    /// All it made, with those of the first report.
    pub notches: usize,
}

impl Spin {
    /// The tenths of a second it lasted, in words.
    pub fn time(&self) -> String {
        if self.secs < 0.1 {
            "less than 0.1 s".to_string()
        } else {
            format!("{:.1} s", (self.secs * 10.0).floor() / 10.0)
        }
    }
}

/// What the flicks so far show about the wheel turning freely.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FreeSpin {
    /// The wheel was not turned fast enough to set it spinning.
    NoFlick,
    /// The longest it went on after a flick: a wheel without free spin, or
    /// with its ratchet on, or one that something holds fast.
    StopsSoon(Spin),
    /// It went on for a while, but a hand that slows down could have done it
    /// too.
    Unclear(Spin),
    /// It went on for more notches than one push of a finger gives, but not
    /// for as long as a wheel made to spin freely usually does.
    RunsOn(Spin),
    /// It went on by itself: the longest it did.
    TurnsFreely(Spin),
}

/// How the clicks of a wheel made to spin freely are switched off.
const CLICKS_OFF: &str = "with the button behind the wheel, or in the mouse's software (in Logi Options+: SmartShift off and free spin chosen, or SmartShift at a low threshold)";

/// How to find out whether a wheel made for it still spins freely.
fn how_to_spin() -> String {
    format!(
        "If your mouse has a wheel made to spin freely (such as the Logitech MX Master, MX Anywhere, G502 and M720), switch its clicks off first: {CLICKS_OFF}. Then flick the wheel once, hard, and let go. If it still stops at once and you feel clicks, they did not switch off. If you feel none, something is holding the wheel back, such as dirt or hair beside it."
    )
}

impl FreeSpin {
    /// The longest spin, if there was one.
    pub fn longest(&self) -> Option<Spin> {
        match *self {
            FreeSpin::NoFlick => None,
            FreeSpin::StopsSoon(spin)
            | FreeSpin::Unclear(spin)
            | FreeSpin::RunsOn(spin)
            | FreeSpin::TurnsFreely(spin) => Some(spin),
        }
    }

    /// The result in a few words. None of them is a fault.
    pub fn title(&self) -> String {
        match self {
            FreeSpin::NoFlick => "No hard flick yet".to_string(),
            FreeSpin::StopsSoon(_) => "No free spin seen".to_string(),
            FreeSpin::Unclear(_) => "Free spin not clear".to_string(),
            FreeSpin::RunsOn(spin) => format!("The wheel ran on for {}", spin.time()),
            FreeSpin::TurnsFreely(spin) => format!("The wheel turned freely for {}", spin.time()),
        }
    }

    /// What that means, and what to do to test it.
    pub fn text(&self) -> String {
        match self {
            FreeSpin::NoFlick => format!(
                "Turned slowly, a wheel does not show whether it can spin freely. {}",
                how_to_spin()
            ),
            FreeSpin::StopsSoon(spin) => format!(
                "The longest it kept turning after a flick was {} ({} notches). An ordinary wheel stops within a fraction of a second: that is normal. A wheel whose clicks are switched on looks the same here as one that can no longer spin freely. {}",
                spin.time(), spin.notches, how_to_spin()
            ),
            FreeSpin::Unclear(spin) => format!(
                "The wheel kept turning for {} ({} notches), but a finger that slows down can do that too. {}",
                spin.time(), spin.notches, how_to_spin()
            ),
            FreeSpin::RunsOn(spin) => format!(
                "After a flick it kept turning for {} ({} notches). That is further than one push of a finger usually takes a wheel with clicks (two fingers taking turns can do it), but a wheel made to spin freely usually goes on for several seconds after a hard flick. If yours is one, switch its clicks off: {CLICKS_OFF}. Then flick it once, hard, and let go. If it still stops this soon, something slows it down, such as dirt or hair beside it. Software that switches the clicks back on as the wheel slows down (SmartShift) ends a spin early too.",
                spin.time(), spin.notches
            ),
            FreeSpin::TurnsFreely(spin) => format!(
                "After a flick it kept turning for {} ({} notches) without a new push. How long it turns depends on the mouse and on how hard you flick it: this is the longest so far.",
                spin.time(), spin.notches
            ),
        }
    }
}

/// How far the wheel had turned at a report.
#[derive(Debug, Clone, Copy)]
struct Turned {
    /// Time (s) of the first and the last wheel report counted here (see
    /// [`SAME_REPORT_MS`]).
    from: f64,
    t: f64,
    /// Notches so far, counted from any point, before this report and with it.
    before: f64,
    notches: f64,
}

/// Time (ms) each notch took between two reports.
fn notch_ms(w: &[Turned]) -> f64 {
    (w[1].t - w[0].t) * 1000.0 / (w[1].notches - w[0].notches)
}

/// A report that went the wrong way while the wheel was going by itself.
#[derive(Debug, Clone, Copy)]
struct WrongWay {
    t: f64,
    notches: usize,
}

/// Follows the wheel from one push to the next and keeps the longest spin.
#[derive(Debug, Clone, Default)]
struct SpinWatch {
    /// The way the wheel turns.
    sign: i32,
    /// Its reports since the last push, all the same way.
    run: Vec<Turned>,
    /// The latest report, until another one shows that it is complete.
    latest: Option<Turned>,
    /// A report the other way, until the next one shows whether the encoder
    /// misread it or the wheel turned round.
    wrong_way: Option<WrongWay>,
    /// Reports the way of `sign` since the last one the other way.
    in_a_row: usize,
    /// The longest spin of each kind (see [`FreeSpin`]).
    free: Option<Spin>,
    runs_on: Option<Spin>,
    unclear: Option<Spin>,
    short: Option<Spin>,
}

impl SpinWatch {
    /// Feed one wheel report of `notches` notches the way of `sign`.
    fn feed(&mut self, t: f64, sign: i32, notches: usize) {
        let soon = |since: f64| (t - since) * 1000.0 < STOPPED_MS;
        if let Some(held) = self.wrong_way.take() {
            if sign == self.sign && soon(held.t) {
                if self.was_misread(held, t, notches) {
                    self.turned(held.t, held.notches);
                }
                self.in_a_row = 0;
            } else {
                self.stop();
                self.sign = -self.sign;
                self.turned(held.t, held.notches);
            }
        }
        if sign != self.sign {
            // One by one, or the wheel is not turning but flickering
            let alone = self.in_a_row >= TURN_AGREE;
            if alone && self.latest.is_some_and(|last| soon(last.t)) && self.past_one_stroke() {
                self.wrong_way = Some(WrongWay { t, notches });
                return;
            }
            self.stop();
            self.sign = sign;
        }
        self.turned(t, notches);
    }

    /// The wheel turns on after a wrong-way report, `notches` more at `t`.
    /// Whether that report was one of its notches, misread, which leaves a
    /// hole of that size between the others, or one more that it never made.
    fn was_misread(&self, wrong: WrongWay, t: f64, notches: usize) -> bool {
        let from = self.run.iter().rev().take(TURN_AGREE).next_back();
        let (Some(from), Some(last)) = (from, self.latest) else {
            return false;
        };
        let pace = (last.notches - from.notches) / (last.t - from.t);
        pace * (t - last.t) - notches as f64 > 0.5 * wrong.notches as f64
    }

    /// The wheel turned on by `notches` notches.
    fn turned(&mut self, t: f64, notches: usize) {
        self.in_a_row += 1;
        let notches = notches as f64;
        let mut before = 0.0;
        if let Some(latest) = self.latest.as_mut() {
            if (t - latest.from) * 1000.0 < SAME_REPORT_MS {
                latest.t = t;
                latest.notches += notches;
                return;
            }
            before = latest.notches;
        }
        self.take_latest();
        self.latest = Some(Turned {
            from: t,
            t,
            before,
            notches: before + notches,
        });
    }

    /// The wheel turned round, or its reports were lost for a moment.
    fn stop(&mut self) {
        self.take_latest();
        self.run.clear();
        self.wrong_way = None;
        self.in_a_row = 0;
    }

    /// Add the latest report to the run, begin the run again if the wheel
    /// had stopped or was pushed, and note how long it is.
    fn take_latest(&mut self) {
        let Some(latest) = self.latest.take() else {
            return;
        };
        let usual = self.run.windows(2).rev().take(3).map(notch_ms);
        let usual = usual.reduce(f64::max);
        self.run.push(latest);
        if let [.., before, last] = self.run[..] {
            let took = notch_ms(&[before, last]);
            let slack = 2.0 * NOTCH_SLACK_MS;
            if took > LONGEST_NOTCH_MS
                || usual.is_some_and(|ms| took > NEXT_NOTCH * ms + slack)
                || self.run.len() > MAX_RUN
            {
                self.run.drain(..self.run.len() - 1);
            }
        }
        while let Some(start) = last_push(&self.run) {
            self.run.drain(..start);
        }
        let Some(spin) = self.spin() else {
            return;
        };
        let longest = if turns_freely(&self.run, spin) {
            &mut self.free
        } else if runs_on(&self.run, spin) {
            &mut self.runs_on
        } else if spin.secs >= SOON_SECS {
            &mut self.unclear
        } else {
            &mut self.short
        };
        if longest.is_none_or(|longest| spin.secs > longest.secs) {
            *longest = Some(spin);
        }
    }

    /// Whether the wheel has gone further since the last push than one stroke
    /// of the finger takes it.
    fn past_one_stroke(&self) -> bool {
        let mut all = self.clone();
        all.take_latest();
        all.spin().is_some_and(|spin| spin.notches > ONE_STROKE)
    }

    /// The run so far, if it began with a flick.
    fn spin(&self) -> Option<Spin> {
        let (first, last) = (self.run.first()?, self.run.last()?);
        let flick = made_by(&self.run, first.t + FLICK_SECS) - first.before >= FLICK_NOTCHES;
        flick.then_some(Spin {
            secs: last.t - first.t,
            notches: (last.notches - first.before) as usize,
        })
    }

    /// With the report that may not be complete yet. One the wrong way counts
    /// for nothing until the next one.
    fn result(&self) -> FreeSpin {
        let mut all = self.clone();
        all.take_latest();
        let free = all.free.map(FreeSpin::TurnsFreely);
        free.or(all.runs_on.map(FreeSpin::RunsOn))
            .or(all.unclear.map(FreeSpin::Unclear))
            .or(all.short.map(FreeSpin::StopsSoon))
            .unwrap_or(FreeSpin::NoFlick)
    }
}

/// Notches counted by the time `t`.
fn made_by(run: &[Turned], t: f64) -> f64 {
    let before = run.partition_point(|r| r.t <= t);
    run[..before].last().map_or(0.0, |r| r.notches)
}

/// Notches made in `run` between two moments, in s from its beginning.
fn made_between(run: &[Turned], from: f64, to: f64) -> f64 {
    made_by(run, run[0].t + to) - made_by(run, run[0].t + from)
}

/// Whether the wheel slowed down all through `run`, which is `spin` long.
fn slows_down(run: &[Turned], spin: Spin) -> bool {
    let third = spin.secs / 3.0;
    made_between(run, 2.0 * third, spin.secs) <= FREE_SPIN_SLOWS * made_between(run, 0.0, third)
}

/// Whether `run`, which is `spin` long, is more than a hand can do.
fn turns_freely(run: &[Turned], spin: Spin) -> bool {
    let notches = spin.notches as f64;
    spin.secs >= FREE_SPIN_SECS
        && (made_between(run, 0.0, FAST_SECS) >= FAST_NOTCHES || notches >= MANY_NOTCHES)
        && (slows_down(run, spin) || notches >= MORE_THAN_A_HAND)
}

/// Whether it is more than one push of a finger does.
fn runs_on(run: &[Turned], spin: Spin) -> bool {
    let soon = made_by(run, run[0].t + SOON_SECS) - run[0].before;
    soon >= MORE_THAN_TWO_PUSHES || (soon >= MORE_THAN_A_PUSH && slows_down(run, spin))
}

/// Where the wheel was pushed in `run`, whose last report is new: the number
/// of the first report after it. `None` when it only slowed down.
fn last_push(run: &[Turned]) -> Option<usize> {
    let took = |i: usize| notch_ms(&run[i - 1..=i]);
    // The longest pause, and then faster again
    let slowest = (1..run.len()).max_by(|&a, &b| took(a).total_cmp(&took(b)))?;
    if took(run.len() - 1) < PUSHED * took(slowest) - NOTCH_SLACK_MS {
        return Some(slowest);
    }
    // The even paces that the notches are held against: between the reports
    // that no other pair leaves behind (the upper hull)
    let mut hull: Vec<usize> = Vec::new();
    for i in 0..run.len() {
        while let [.., a, b] = hull[..] {
            if behind(&run[a], &run[b], &run[i]) < 0.0 {
                break;
            }
            hull.pop();
        }
        hull.push(i);
    }
    hull.windows(2)
        .rev()
        .find(|w| {
            let between = &run[w[0]..w[1]];
            let far = |r: &Turned| behind(&run[w[0]], r, &run[w[1]]) > MAX_BEHIND;
            between.iter().any(far)
        })
        .map(|w| w[0] + 1)
}

/// How many notches `at` is behind an even pace from `from` to `to`.
fn behind(from: &Turned, at: &Turned, to: &Turned) -> f64 {
    let pace = (to.notches - from.notches) / (to.t - from.t);
    from.notches + pace * (at.t - from.t) - at.notches
}

/// What the notches seen so far say about the wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelVerdict {
    /// Not enough notches in both directions to judge yet.
    KeepScrolling,
    /// Many notches one way and none the other. `missing_up` is true when
    /// the up direction never registered.
    OneDirectionOnly { missing_up: bool },
    /// One or two notches reversed within the skip window, or lone notches
    /// the wrong way during a slower turn.
    PossibleSkip,
    /// At least [`SKIP_FAULT_COUNT`] notches reversed within the skip window.
    Skipping,
    /// At least [`SKIP_FAULT_COUNT`] notches came straight back as the wheel
    /// stopped: a healthy wheel let go just past a detent does that, and so
    /// does a worn encoder when the wheel is turned a notch at a time.
    ComesBackAtStops,
    /// Enough notches both ways and no skip counted.
    NoFaultFound,
}

/// One wheel report.
#[derive(Debug, Clone, Copy)]
struct Notch {
    t: f64,
    /// +1 up, -1 down.
    sign: i32,
    /// It reversed the direction within the skip window.
    reversed: bool,
    /// ... of a wheel that was going by itself.
    spinning: bool,
}

/// Whether the notches around the first one of `notches`, nearest first, show
/// the wheel being turned the other way: the nearest one and most of the
/// others before a pause (see [`TURN_NOTCHES`], [`TURN_AGREE`]).
fn turned_against<'a>(notches: impl Iterator<Item = &'a Notch> + Clone) -> bool {
    let me = notches.clone().next().map_or(0, |n| n.sign);
    let turn: Vec<bool> = notches
        .clone()
        .zip(notches.skip(1))
        .take_while(|(a, b)| (b.t - a.t).abs() * 1000.0 < SAME_TURN_MS)
        .take(TURN_NOTCHES)
        .map(|(_, b)| b.sign != me)
        .collect();
    let other_way = turn.iter().filter(|&&other| other).count();
    turn.first() == Some(&true)
        && (other_way >= TURN_AGREE
            || (turn.len() < TURN_NOTCHES && other_way == turn.len() && other_way >= 2))
}

/// Streaming scroll checker: feed it every wheel report in order.
#[derive(Debug, Clone)]
pub struct WheelCheck {
    reversal_ms: f64,
    min_each: usize,
    target_each: usize,
    /// Notches reported upward (positive delta).
    pub up: usize,
    /// Notches reported downward (negative delta).
    pub down: usize,
    /// Wheel reports counted as skips: reversed within the skip window.
    pub skips: usize,
    /// Wheel reports that came alone the wrong way while the wheel was being
    /// turned the other way, slower than the skip window.
    pub lone: usize,
    /// Reports that reversed within the skip window as the wheel stopped.
    pub came_back: usize,
    /// Reports that went the other way than the one before them.
    pub direction_changes: usize,
    /// The last reports, enough to judge the one [`TURN_NOTCHES`] back.
    recent: VecDeque<Notch>,
    spin: SpinWatch,
}

impl Default for WheelCheck {
    fn default() -> Self {
        Self::new()
    }
}

impl WheelCheck {
    /// Checker using the Auto Diagnostics thresholds: a 60 ms skip window
    /// and 5 notches each way before the wheel is judged.
    pub fn new() -> Self {
        Self::with_config(&Config::default())
    }

    pub fn with_config(cfg: &Config) -> Self {
        Self {
            reversal_ms: cfg.scroll_reversal_ms,
            min_each: cfg.scroll_min_each,
            target_each: cfg.scroll_target_each,
            up: 0,
            down: 0,
            skips: 0,
            lone: 0,
            came_back: 0,
            direction_changes: 0,
            recent: VecDeque::with_capacity(2 * TURN_NOTCHES + 2),
            spin: SpinWatch::default(),
        }
    }

    /// Notches needed in each direction before the wheel is judged.
    pub fn min_each(&self) -> usize {
        self.min_each
    }

    /// Notches to ask for in each direction; one that has registered none by
    /// then is worth a remark.
    pub fn target_each(&self) -> usize {
        self.target_each
    }

    /// Feed one wheel report at time `t` (seconds) moving `delta` notches
    /// (positive = up).
    ///
    /// A skip is a report in the opposite direction to the previous one,
    /// within the skip window. The report that follows a skip and goes back
    /// the way the wheel was turning is the hand, not a second skip. Whether
    /// the wheel stopped there is known at the next report, so that is when
    /// a skip is counted.
    pub fn feed(&mut self, t: f64, delta: i32) {
        if delta == 0 {
            return;
        }
        let sign = delta.signum();
        let notches = delta.unsigned_abs() as usize;
        if sign > 0 {
            self.up += notches;
        } else {
            self.down += notches;
        }
        let mut reversed = false;
        if let Some(last) = self.recent.back() {
            let gap_ms = (t - last.t) * 1000.0;
            if last.reversed {
                let stopped = self.wheel_stopped(t);
                // A finger that catches a spinning wheel stops it, or throws
                // it the other way, faster than it turns back one with clicks
                let caught = last.spinning && (stopped || sign == last.sign);
                if !caught && stopped {
                    self.came_back += 1;
                } else if !caught {
                    self.skips += 1;
                }
            }
            if sign != last.sign {
                self.direction_changes += 1;
                reversed = !last.reversed && gap_ms < self.reversal_ms;
            }
        }
        self.recent.push_back(Notch {
            t,
            sign,
            reversed,
            spinning: reversed && self.spin.past_one_stroke(),
        });
        // The report with a full set of notches after it can be judged
        if let Some(i) = self.recent.len().checked_sub(TURN_NOTCHES + 1) {
            self.lone += usize::from(self.is_lone(i));
        }
        while self.recent.len() > 2 * TURN_NOTCHES {
            self.recent.pop_front();
        }
        self.spin.feed(t, sign, notches);
    }

    /// Reports were lost before the next one: nothing is timed across them.
    pub fn input_gap(&mut self) {
        self.recent.clear();
        self.spin.stop();
    }

    /// How long the wheel turned on by itself after a flick. Not a fault
    /// however short: see [`FreeSpin::StopsSoon`].
    pub fn free_spin(&self) -> FreeSpin {
        self.spin.result()
    }

    /// Whether the wheel stood still between the last report, a quick
    /// reversal, and the one at `t`.
    fn wheel_stopped(&self, t: f64) -> bool {
        let times: Vec<f64> = self.recent.iter().rev().map(|n| n.t).collect();
        let since_reversal_ms = (t - times[0]) * 1000.0;
        if since_reversal_ms >= STOPPED_MS {
            return true;
        }
        // The pace of the stroke: the longest gap before the reversal
        let pace_ms = times[1..]
            .windows(2)
            .map(|w| (w[0] - w[1]) * 1000.0)
            .take_while(|&gap| gap < STOPPED_MS)
            .take(TURN_NOTCHES)
            .reduce(f64::max);
        since_reversal_ms >= self.reversal_ms
            && pace_ms.is_some_and(|pace| (t - times[1]) * 1000.0 >= PAUSE_FACTOR * pace)
    }

    /// The run is over: judge the last notches with the few that follow
    /// them. Feed nothing afterwards.
    pub fn finish(&mut self) {
        let judged = self.recent.len().saturating_sub(TURN_NOTCHES);
        for i in judged..self.recent.len() {
            self.lone += usize::from(self.is_lone(i));
        }
        let came_back = |last: &Notch| last.reversed && !last.spinning;
        self.came_back += usize::from(self.recent.back().is_some_and(came_back));
        self.recent.clear();
    }

    /// Whether report `i` of `recent` went the wrong way on its own while
    /// the wheel was being turned the other way.
    fn is_lone(&self, i: usize) -> bool {
        // Skips are counted by their speed
        if self.recent[i].reversed {
            return false;
        }
        let (before, after) = (self.recent.range(..=i).rev(), self.recent.range(i..));
        turned_against(before) && turned_against(after)
    }

    pub fn total(&self) -> usize {
        self.up + self.down
    }

    /// The notches that went the wrong way, in a sentence or two (empty
    /// without any).
    pub fn wrong_way_summary(&self) -> String {
        let mut parts = Vec::new();
        if self.skips > 0 {
            parts.push(format!(
                "{} notch(es) were reported in the opposite direction within {:.0} ms of the previous notch.",
                self.skips, self.reversal_ms
            ));
        }
        if self.lone > 0 {
            parts.push(format!(
                "{} notch(es) came alone, the wrong way, while the wheel was being turned the other way.",
                self.lone
            ));
        }
        parts.join(" ")
    }

    /// What went the other way without counting against the wheel, to add
    /// to a pass (empty when there is nothing to say).
    pub fn remarks(&self) -> String {
        let mut text = String::new();
        if self.came_back > 0 {
            text += &format!(
                " {} notch(es) came back as the wheel stopped, which a healthy wheel let go between two clicks does too.",
                self.came_back
            );
        }
        if self.direction_changes >= MANY_DIRECTION_CHANGES {
            text += &format!(
                " The direction changed {} times: if you did not turn the wheel to and fro, the encoder is misreading it.",
                self.direction_changes
            );
        }
        text
    }

    pub fn verdict(&self) -> WheelVerdict {
        if self.skips >= SKIP_FAULT_COUNT {
            return WheelVerdict::Skipping;
        }
        if self.up == 0 && self.down >= self.target_each {
            return WheelVerdict::OneDirectionOnly { missing_up: true };
        }
        if self.down == 0 && self.up >= self.target_each {
            return WheelVerdict::OneDirectionOnly { missing_up: false };
        }
        if self.skips + self.lone > 0 {
            return WheelVerdict::PossibleSkip;
        }
        if self.came_back >= SKIP_FAULT_COUNT {
            return WheelVerdict::ComesBackAtStops;
        }
        if self.up < self.min_each || self.down < self.min_each {
            return WheelVerdict::KeepScrolling;
        }
        WheelVerdict::NoFaultFound
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed `(ms, delta)` reports.
    fn check(reports: &[(f64, i32)]) -> WheelCheck {
        let mut w = WheelCheck::new();
        for &(ms, delta) in reports {
            w.feed(ms / 1000.0, delta);
        }
        w
    }

    /// Steady scrolling: `n` notches `dir`, `gap` ms apart, from `start` ms.
    fn steady(start: f64, n: usize, dir: i32, gap: f64) -> Vec<(f64, i32)> {
        (1..=n).map(|i| (start + gap * i as f64, dir)).collect()
    }

    /// How people actually scroll: strokes of 3-6 quick notches (15-40 ms
    /// apart), a 150-400 ms pause to reposition the finger, the odd slow
    /// single notch, down first and then up after a pause.
    fn human_scrolling() -> Vec<(f64, i32)> {
        let mut out = Vec::new();
        let mut t = 0.0;
        for dir in [-1, 1] {
            for (stroke, &(notches, gap, pause)) in [
                (5, 25.0, 250.0),
                (3, 40.0, 400.0),
                (6, 15.0, 150.0),
                (1, 0.0, 600.0),
                (4, 30.0, 300.0),
            ]
            .iter()
            .enumerate()
            {
                for i in 0..notches {
                    t += if i == 0 && stroke > 0 { pause } else { gap };
                    out.push((t, dir));
                }
            }
            // Finger stops, then turns the wheel back the other way
            t += 180.0;
        }
        out
    }

    #[test]
    fn healthy_wheel_scrolled_by_a_person_has_no_fault() {
        let w = check(&human_scrolling());
        assert_eq!(w.down, 19);
        assert_eq!(w.up, 19);
        assert_eq!(w.skips, 0);
        assert_eq!(w.verdict(), WheelVerdict::NoFaultFound);
    }

    #[test]
    fn mixed_speeds_and_many_direction_changes_are_not_faults() {
        // Slow and fast scrolling, changing direction 6 times with normal
        // human reversal times (>= 120 ms): speed variation is not a fault.
        let mut reports = Vec::new();
        let mut t = 0.0;
        for (i, gap) in [200.0, 10.0, 120.0, 30.0, 300.0, 8.0].iter().enumerate() {
            let dir = if i % 2 == 0 { -1 } else { 1 };
            reports.extend(steady(t, 5, dir, *gap));
            t = reports.last().unwrap().0 + 120.0;
        }
        let w = check(&reports);
        assert_eq!(w.skips, 0);
        assert_eq!(w.verdict(), WheelVerdict::NoFaultFound);
    }

    #[test]
    fn worn_encoder_jumping_back_is_skipping() {
        // Scrolling down 30 ms per notch; every 6th report comes out as up
        let mut reports = Vec::new();
        for i in 1..=32 {
            let dir = if i % 6 == 0 { 1 } else { -1 };
            reports.push((i as f64 * 30.0, dir));
        }
        reports.extend(steady(1200.0, 12, 1, 30.0));
        let w = check(&reports);
        // Only the 5 wrong-way reports count, not the notch after each
        // one that goes back the way the wheel was turning
        assert_eq!(w.skips, 5);
        assert_eq!(w.verdict(), WheelVerdict::Skipping);
    }

    #[test]
    fn contact_bounce_reverse_notch_is_one_skip() {
        // Contact bounce: a reverse notch 2 ms after the real one
        let mut reports = steady(0.0, 10, -1, 40.0);
        reports.push((402.0, 1));
        reports.extend(steady(402.0, 10, -1, 40.0));
        reports.extend(steady(1500.0, 10, 1, 40.0));
        let w = check(&reports);
        assert_eq!(w.skips, 1);
        assert_eq!(w.verdict(), WheelVerdict::PossibleSkip);
    }

    #[test]
    fn one_quick_reversal_is_only_possible() {
        // A person flicking the wheel back once, just under the window,
        // then scrolling on the other way: at most one skip, never a fault.
        // Last down notch at 240 ms, first up notch 50 ms later.
        let mut reports = steady(0.0, 12, -1, 20.0);
        reports.extend(steady(270.0, 12, 1, 20.0));
        let w = check(&reports);
        assert_eq!(w.skips, 1);
        assert_eq!(w.verdict(), WheelVerdict::PossibleSkip);
    }

    #[test]
    fn wrong_notch_at_a_slow_pace_asks_for_a_retest() {
        // Turned by the eye on the counter, a notch every 180 ms, with some
        // notches read the wrong way round: they keep the finger's pace, too
        // slow for the skip window
        let run = |wrong: &[usize]| {
            let mut reports: Vec<(f64, i32)> = (1..=24)
                .map(|i| (i as f64 * 180.0, if wrong.contains(&i) { 1 } else { -1 }))
                .collect();
            reports.extend(steady(5000.0, 12, 1, 180.0));
            let mut w = check(&reports);
            w.finish();
            w
        };
        let w = run(&[8]);
        assert_eq!((w.skips, w.lone, w.direction_changes), (0, 1, 3));
        assert_eq!(w.verdict(), WheelVerdict::PossibleSkip);
        assert!(w.wrong_way_summary().starts_with("1 notch(es) came alone"));
        // However many: a finger could have done each of them
        let w = run(&[4, 9, 14, 20]);
        assert_eq!((w.skips, w.lone), (0, 4));
        assert_eq!(w.verdict(), WheelVerdict::PossibleSkip);
        // Third and second to last of a run: judged with what there is
        let w = run(&[3, 22]);
        assert_eq!(w.lone, 2);
    }

    #[test]
    fn hand_turning_the_wheel_to_and_fro_is_no_fault() {
        // One notch each way, two each way, and turning back after a pause
        let mut reports: Vec<(f64, i32)> = Vec::new();
        for i in 0..12 {
            reports.push((i as f64 * 200.0, if i % 2 == 0 { -1 } else { 1 }));
        }
        for i in 0..24 {
            let dir = if i / 2 % 2 == 0 { -1 } else { 1 };
            reports.push((3000.0 + i as f64 * 150.0, dir));
        }
        reports.extend(steady(8000.0, 6, -1, 100.0));
        reports.push((9000.0, 1)); // 400 ms after the last one
        reports.extend(steady(9300.0, 6, -1, 100.0));
        let mut w = check(&reports);
        w.finish();
        assert_eq!((w.skips, w.lone, w.came_back), (0, 0, 0));
        assert_eq!(w.verdict(), WheelVerdict::NoFaultFound);
        let remarks = w.remarks();
        assert!(remarks.contains("The direction changed 2"), "{}", remarks);
        assert_eq!(w.wrong_way_summary(), "");
    }

    #[test]
    fn wheel_springing_back_as_it_stops_is_not_a_skip() {
        // Let go just past a detent, the wheel falls back one notch 25 ms
        // after the last one, and the finger moves for the next stroke
        let strokes = |springs: usize| {
            let mut reports = Vec::new();
            let mut t = 0.0;
            for stroke in 0..8 {
                let dir = if stroke < 4 { -1 } else { 1 };
                reports.extend(steady(t, 5, dir, 40.0));
                t = reports.last().unwrap().0;
                if stroke < springs {
                    reports.push((t + 25.0, -dir));
                }
                t += 350.0;
            }
            let mut w = check(&reports);
            w.finish();
            w
        };
        let w = strokes(2);
        assert_eq!((w.skips, w.lone, w.came_back), (0, 0, 2));
        assert_eq!(w.verdict(), WheelVerdict::NoFaultFound);
        assert!(w.remarks().contains("2 notch(es) came back"));
        // A quick finger is back on the wheel 130 ms after its last notch
        let mut reports = steady(0.0, 7, -1, 25.0);
        reports.push((200.0, 1));
        reports.extend(steady(280.0, 7, -1, 25.0));
        let w = check(&reports);
        assert_eq!((w.skips, w.came_back), (0, 1));
        // Again and again: a worn encoder turned a notch at a time does it
        // too, so this is neither a fault nor a pass (the last stroke's is
        // only known at the end of the run)
        let w = strokes(8);
        assert_eq!((w.skips, w.lone, w.came_back), (0, 0, 8));
        assert_eq!(w.verdict(), WheelVerdict::ComesBackAtStops);
    }

    #[test]
    fn dead_direction_is_reported_once_the_other_has_enough_notches() {
        let w = check(&steady(0.0, 9, -1, 50.0));
        assert_eq!(w.verdict(), WheelVerdict::KeepScrolling);
        let w = check(&steady(0.0, 15, -1, 50.0));
        assert_eq!(
            w.verdict(),
            WheelVerdict::OneDirectionOnly { missing_up: true }
        );
        let w = check(&steady(0.0, 15, 1, 50.0));
        assert_eq!(
            w.verdict(),
            WheelVerdict::OneDirectionOnly { missing_up: false }
        );
    }

    #[test]
    fn too_little_scrolling_is_inconclusive() {
        let mut reports = steady(0.0, 12, -1, 50.0);
        reports.extend(steady(1000.0, 4, 1, 50.0));
        assert_eq!(check(&reports).verdict(), WheelVerdict::KeepScrolling);
        assert_eq!(check(&[]).verdict(), WheelVerdict::KeepScrolling);
    }

    #[test]
    fn multi_notch_reports_count_every_notch() {
        let w = check(&[(0.0, -3), (10.0, -2), (500.0, 4)]);
        assert_eq!(w.down, 5);
        assert_eq!(w.up, 4);
        assert_eq!(w.total(), 9);
        assert_eq!(w.skips, 0);
    }

    /// A wheel pushed at `start` ms that then goes by itself: `rate` notches
    /// a second at first, evenly slower until it stands still after `secs`.
    fn coast(start: f64, rate: f64, secs: f64, dir: i32) -> Vec<(f64, i32)> {
        let notches = (rate * secs / 2.0).floor();
        (0..notches as usize)
            .map(|i| 1.0 - (1.0 - i as f64 / notches).sqrt())
            .map(|share| (start + share * secs * 1000.0, dir))
            .collect()
    }

    /// The same notches in the reports of a mouse that sends one every
    /// `slot` ms.
    fn in_slots(notches: &[(f64, i32)], slot: f64) -> Vec<(f64, i32)> {
        let mut out: Vec<(f64, i32)> = Vec::new();
        for &(ms, delta) in notches {
            let ms = (ms / slot).ceil() * slot;
            match out.last_mut() {
                Some(last) if last.0 == ms => last.1 += delta,
                _ => out.push((ms, delta)),
            }
        }
        out
    }

    #[test]
    fn a_wheel_that_goes_by_itself_is_timed() {
        for slot in [1.0, 7.5, 8.0, 15.0, 30.0] {
            for (rate, secs) in [(60.0, 3.0), (150.0, 4.0), (400.0, 7.0)] {
                let mut reports = coast(0.0, rate, secs, -1);
                reports.extend(coast(9000.0, rate, secs, 1));
                let mut w = check(&in_slots(&reports, slot));
                let what = format!("{rate}/s for {secs} s, a report every {slot} ms");
                let FreeSpin::TurnsFreely(spin) = w.free_spin() else {
                    panic!("{what}: {:?}", w.free_spin());
                };
                // The last notch comes a little before the standstill
                assert!((0.8 * secs..=secs).contains(&spin.secs), "{what}: {spin:?}");
                w.finish();
                assert_eq!((w.skips, w.lone, w.came_back), (0, 0, 0), "{what}");
                assert_eq!(w.verdict(), WheelVerdict::NoFaultFound, "{what}");
            }
        }
        let mut w = check(&coast(0.0, 100.0, 3.0, -1));
        assert_eq!(w.free_spin().title(), "The wheel turned freely for 2.7 s");
        // The longest one is kept, and one that a finger stops counts too
        for (ms, delta) in coast(5000.0, 200.0, 6.0, -1) {
            if ms < 7000.0 {
                w.feed(ms / 1000.0, delta);
            }
        }
        assert_eq!(w.free_spin().title(), "The wheel turned freely for 2.7 s");
        let w = check(&coast(0.0, 200.0, 6.0, -1)[..350]);
        assert_eq!(w.free_spin().title(), "The wheel turned freely for 2.1 s");
    }

    #[test]
    fn a_hand_on_a_wheel_with_clicks_is_no_free_spin() {
        // Strokes of up to 15 quick notches, however short the pauses
        for (notches, gap) in [(5, 25.0), (8, 12.0), (15, 8.0)] {
            for pause in [80.0, 150.0, 300.0] {
                let mut reports = Vec::new();
                for _ in 0..20 {
                    let t = reports.last().map_or(0.0, |&(ms, _)| ms + pause - gap);
                    reports.extend(steady(t, notches, -1, gap));
                }
                let what = format!("{notches} notches {gap} ms apart, {pause} ms pauses");
                let spin = check(&reports).free_spin();
                let FreeSpin::StopsSoon(longest) = spin else {
                    panic!("{what}: {spin:?}");
                };
                assert!(longest.secs < 0.5, "{what}: {longest:?}");
                assert!(spin.text().contains("that is normal"), "{what}");
            }
        }
        // Never quick enough to set a wheel spinning
        let w = check(&steady(0.0, 40, -1, 120.0));
        assert_eq!(w.free_spin(), FreeSpin::NoFlick);
        assert_eq!(check(&[]).free_spin(), FreeSpin::NoFlick);
        // Slower and slower without a pause: a finger can do that too
        let mut ms = 0.0;
        let slowing: Vec<(f64, i32)> = (0..20)
            .map(|i| {
                ms += 25.0 + 4.0 * i as f64;
                (ms, -1)
            })
            .collect();
        let spin = check(&slowing).free_spin();
        assert!(matches!(spin, FreeSpin::Unclear(_)), "{:?}", spin);
    }

    #[test]
    fn a_wheel_that_soon_stops_by_itself_is_no_wheel_with_clicks() {
        // Its clicks are off, but something rubs against it: more notches
        // than a finger gives it, and yet it stands still within a second
        for slot in [1.0, 7.5, 15.0] {
            for (rate, secs) in [(110.0, 0.7), (130.0, 0.9), (110.0, 1.02), (130.0, 1.5)] {
                let spin = check(&in_slots(&coast(0.0, rate, secs, -1), slot)).free_spin();
                let what = format!("{rate}/s for {secs} s, a report every {slot} ms: {spin:?}");
                assert!(matches!(spin, FreeSpin::RunsOn(_)), "{what}");
                assert!(spin.title().starts_with("The wheel ran on for "), "{what}");
                let text = spin.text();
                assert!(text.contains("goes on for several seconds"), "{text}");
                assert!(text.contains("something slows it down"), "{text}");
                assert!(!text.contains("looks the same"), "{text}");
            }
        }
        // Cut short by its software, which switches the clicks back on
        let reports = coast(0.0, 150.0, 3.0, -1);
        let spin = check(&reports[..80]).free_spin();
        assert_eq!(spin.title(), "The wheel ran on for 0.5 s");
        // Two fingers that take turns on a wheel with clicks
        let (mut turned, mut reports) = (0.0, Vec::new());
        for ms in 0..1400 {
            let secs = ms as f64 / 1000.0;
            let speed = (62.0 - 25.0 * secs) * (1.0 + 0.3 * (secs * 28.0).sin());
            let before = f64::floor(turned);
            turned += speed / 1000.0;
            if f64::floor(turned) > before {
                reports.push((ms as f64, -1));
            }
        }
        let spin = check(&reports).free_spin();
        assert!(matches!(spin, FreeSpin::RunsOn(_)), "{:?}", spin);
        assert!(spin.longest().unwrap().secs > 1.2, "{:?}", spin);
        assert!(spin.text().contains("two fingers taking turns can do it"));
        // A gentle flick is timed to its end, not to where it became clear
        // that no finger did it
        let spin = check(&coast(0.0, 45.0, 2.4, -1)).free_spin();
        assert!(spin.longest().unwrap().secs > 2.0, "{:?}", spin);
    }

    #[test]
    fn the_time_and_the_notches_are_what_was_seen() {
        // All in one report, or in a few: with those of the first one
        for reports in [
            &[(0.0, -9)][..],
            &[(0.0, -3), (7.5, -4), (15.0, -2)],
            &steady(0.0, 9, -1, 10.0),
        ] {
            let spin = check(reports).free_spin();
            assert_eq!(spin.longest().map(|s| s.notches), Some(9), "{reports:?}");
            let text = spin.text();
            assert!(text.contains("less than 0.1 s (9 notches)"), "{text}");
        }
        // Never rounded up to a time that it did not reach
        let time = |secs| Spin { secs, notches: 9 }.time();
        assert_eq!(
            [0.0, 0.1, 0.97, 2.0].map(time)[1..],
            ["0.1 s", "0.9 s", "2.0 s"]
        );
    }

    #[test]
    fn a_misread_notch_does_not_end_a_spin() {
        let whole = check(&coast(0.0, 150.0, 5.0, -1)).free_spin().longest();
        let Spin { secs, notches } = whole.unwrap();
        // Some come out the wrong way round, or a contact bounces and one more
        // is reported
        for (slot, bounces) in [(1.0, false), (7.5, false), (1.0, true)] {
            let mut reports = Vec::new();
            for (i, (ms, delta)) in coast(0.0, 150.0, 5.0, -1).into_iter().enumerate() {
                let wrong = [70, 130, 200, 290].contains(&i);
                reports.push((ms, if wrong && !bounces { 1 } else { delta }));
                if wrong && bounces {
                    reports.push((ms + 1.5, 1));
                }
            }
            let w = check(&in_slots(&reports, slot));
            let spin = w.free_spin().longest().unwrap();
            let what = format!("bounces {bounces}, slot {slot}: {spin:?}, {whole:?}");
            assert!((spin.secs / secs - 1.0).abs() < 0.02, "{what}");
            // The misread one was a notch, the bounce was none
            assert_eq!(spin.notches, notches, "{what}");
            assert_eq!(w.skips, 4, "{what}");
        }
        // One that stands still between two notches and flickers has stopped
        let mut reports = coast(0.0, 150.0, 5.0, -1);
        let end = reports.last().unwrap().0;
        reports.extend((1..=200).map(|i| (end + 20.0 * i as f64, if i % 2 == 0 { -1 } else { 1 })));
        let flickers = check(&reports).free_spin().longest().unwrap().secs;
        assert!(flickers < secs + 0.1, "{flickers} {secs}");
    }

    #[test]
    fn a_spin_is_timed_from_the_last_push() {
        // Pushed on after 1 s: 1 s and 3 s, not 4 s
        let mut reports: Vec<_> = coast(0.0, 60.0, 3.0, -1);
        reports.retain(|r| r.0 < 1000.0);
        reports.extend(coast(1010.0, 200.0, 3.0, -1));
        let longest = check(&reports).free_spin().longest().unwrap();
        assert!((2.6..3.1).contains(&longest.secs), "{:?}", longest);
        // Reports lost on the way: nothing is timed across the hole
        let mut w = WheelCheck::new();
        for (i, (ms, delta)) in coast(0.0, 200.0, 3.0, -1).into_iter().enumerate() {
            if i == 100 {
                w.input_gap();
            }
            w.feed(ms / 1000.0, delta);
        }
        let longest = w.free_spin().longest().unwrap();
        assert!((2.0..2.4).contains(&longest.secs), "{:?}", longest);
    }

    #[test]
    fn a_finger_turning_a_spinning_wheel_round_is_no_skip() {
        // A light wheel, caught and thrown the other way within 40 ms
        let mut reports = Vec::new();
        for i in 0..6 {
            let dir = if i % 2 == 0 { -1 } else { 1 };
            let t = reports
                .last()
                .map_or(0.0, |&(ms, _): &(f64, i32)| ms + 40.0);
            reports.extend(coast(t, 150.0, 4.0, dir).into_iter().take(120));
        }
        // ... and stopped, which moves it back a notch
        let t = reports.last().unwrap().0;
        reports.push((t + 30.0, -1));
        let mut w = check(&reports);
        w.finish();
        assert_eq!((w.skips, w.lone, w.came_back), (0, 0, 0));
        assert_eq!(w.verdict(), WheelVerdict::NoFaultFound);
        // Single notches the wrong way are skips, however fast it spins
        let mut reports = coast(0.0, 150.0, 4.0, -1);
        for i in [40, 100, 160, 200] {
            reports[i].1 = 1;
        }
        reports.extend(coast(6000.0, 150.0, 4.0, 1));
        let w = check(&reports);
        assert_eq!(w.skips, 4);
        assert_eq!(w.verdict(), WheelVerdict::Skipping);
    }

    #[test]
    fn uses_the_auto_diagnostics_window() {
        let cfg = Config::default();
        let w = WheelCheck::new();
        assert_eq!(w.reversal_ms, cfg.scroll_reversal_ms);
        assert_eq!(w.min_each(), cfg.scroll_min_each);
        assert_eq!(w.target_each(), cfg.scroll_target_each);
    }
}
