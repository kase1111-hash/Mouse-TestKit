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
//!   counts them all with the same [`WheelCheck`].
//! - **Dead direction**: plenty of notches one way and none the other.
//!
//! Scrolling speed and rhythm are not judged: they describe the hand, not
//! the wheel. A notch that is lost without any report cannot be told apart
//! from the hand turning the wheel less, so it is not detected here.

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
            if last.reversed && self.wheel_stopped(t) {
                self.came_back += 1;
            } else if last.reversed {
                self.skips += 1;
            }
            if sign != last.sign {
                self.direction_changes += 1;
                reversed = !last.reversed && gap_ms < self.reversal_ms;
            }
        }
        self.recent.push_back(Notch { t, sign, reversed });
        // The report with a full set of notches after it can be judged
        if let Some(i) = self.recent.len().checked_sub(TURN_NOTCHES + 1) {
            self.lone += usize::from(self.is_lone(i));
        }
        while self.recent.len() > 2 * TURN_NOTCHES {
            self.recent.pop_front();
        }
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
        if self.recent.back().is_some_and(|last| last.reversed) {
            self.came_back += 1;
        }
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

    #[test]
    fn uses_the_auto_diagnostics_window() {
        let cfg = Config::default();
        let w = WheelCheck::new();
        assert_eq!(w.reversal_ms, cfg.scroll_reversal_ms);
        assert_eq!(w.min_each(), cfg.scroll_min_each);
        assert_eq!(w.target_each(), cfg.scroll_target_each);
    }
}
