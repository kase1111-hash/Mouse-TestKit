//! Stutter analysis
//!
//! A stutter is a motion report that arrives late while the mouse should have
//! been reporting at every poll. A mouse only sends a report once a whole
//! count has accumulated, so slow movement, direction reversals and pauses
//! legitimately produce gaps of 2-20 ms (or seconds). Those gaps are not
//! stutters and must not be judged; [`StutterDetector`] only judges intervals
//! between reports that both prove the hand was moving fast enough, in a
//! steady direction, for a report at every poll (see
//! [`crate::analysis::polling::is_saturated_pair`]) and that are not the
//! small reports of a hand slowing to a brief stop (see
//! [`MIN_RELATIVE_REPORT_SIZE`]), compares them against the median of such
//! intervals, and counts each interval exactly once. Gaps longer than a
//! poll are the hand stopping or a freeze, told apart by the reports around
//! them (see [`judge_gap`]). Reports pinned at the largest value the report
//! format holds are counted apart (see [`ClipCheck`]): that is movement lost
//! at high speed, not late reports.
//!
//! [`analyze_stutter`] is the older deviation-from-mean classifier for a plain
//! list of intervals. It knows nothing about pauses or slow movement and is
//! only meaningful for intervals that were already filtered that way.

use std::collections::VecDeque;

use crate::analysis::liftoff::HAND_ACCEL;
use crate::analysis::polling::{
    delivered_note, is_saturated_pair, median_in_place, read_rate, usb_nominal_rate, Batching,
    DeliveredStats, FastInterval, RateChange, RateWatch, Shortfall, Stretch, BATCH_GAP_MS,
    LOSS_NOT_CHECKED, MAX_POLL_INTERVAL_MS, MIN_EVENT_PERIOD_MS, MIN_SATURATED_COUNTS,
    RATE_CHANGED,
};

/// Default stutter threshold as a multiple of the median report interval.
/// A single missed poll doubles the interval; 2.5x needs at least two in a
/// row (the same multiplier the Auto Diagnostics movement check uses).
pub const DEFAULT_STUTTER_MULTIPLIER: f64 = 2.5;

/// An interval is never a stutter unless it is at least this long (ms).
///
/// At 2-8 kHz the median interval is 0.125-0.5 ms, so a pure multiple of it
/// would flag ordinary OS interrupt and thread-scheduling delays of a few
/// hundred microseconds. 2.5 ms is still only two missed reports in a row at
/// 1 kHz (about twenty at 8 kHz), so a real dropout is not missed.
pub const MIN_STUTTER_GAP_MS: f64 = 2.5;

/// Both reports around a judged interval must be at least this fraction of
/// the median report size of fast movement.
///
/// A hand that slows to a brief stop and carries on in the same direction
/// leaves a gap between two same-direction reports, and both can hold two or
/// more counts: at 125-500 Hz a poll is long enough for an ordinary
/// slow-down to still move two counts in its last poll, and at very high DPI
/// two counts are a tiny distance. Those reports at the end and start of the
/// stop are much smaller than the reports of steady movement. During a real
/// stutter the hand keeps moving: the report before the gap is ordinary and
/// the one after it is ordinary (counts lost, or a catch-up burst) or larger
/// (it carries the counts of the missed polls).
pub const MIN_RELATIVE_REPORT_SIZE: f64 = 0.25;

/// Longest gap (ms) judged as a freeze (see [`judge_gap`]). A longer one is
/// left as a pause: the cursor stopping for over a second is plain to see
/// without a test. Auto Diagnostics, where the user was told to keep
/// moving, judges longer ones too.
pub const MAX_FREEZE_MS: f64 = 1000.0;

/// ... and the longest gap (ms) Auto Diagnostics judges as one. There the
/// user was told to keep moving, so a stop of a second or two is not
/// expected, and a link that drops out for that long is a worse fault than
/// a short one. The Stutter test runs while the user does as they please.
pub const MAX_JUDGED_GAP_MS: f64 = 3000.0;

/// The report after a freeze that held the movement back carries at least
/// this many poll periods' worth of it...
pub const FREEZE_CARRY_REPORTS: f64 = 3.0;
/// ... or the first two do this many: a report that was waiting to be sent
/// when the link dropped out goes first, and the catch-up follows it.
const FREEZE_CARRY_TWO: f64 = 4.0;
/// ... or this many reports in a row sit at the largest value the format
/// can carry, the first already faster than the hand was cruising (this
/// many times): the held-back movement did not fit into one report.
const PINNED_CATCH_UP: usize = 3;
const PINNED_CATCH_UP_SPEED: f64 = 1.2;

/// Held-back movement is at least this share of what the hand covers in the
/// whole gap at its usual speed. A battery mouse whose sensor rests looks
/// at the surface only every 20-100 ms once it has lain still for a quarter
/// of a second, and then also sends a first report many polls large: less
/// than a third of the gap.
const MIN_CARRIED_SHARE: f64 = 0.4;

/// A hand needs at least this long (ms) to bring the mouse from its brisk
/// cruising speed to rest, or from rest back up to it. Muscle force builds
/// up over tens of milliseconds, and even the sharpest flicks change their
/// acceleration no faster than about 6000 m/s^3, which takes 4 ms to reach
/// a slow 5 cm/s from rest (and as long to lose it).
pub const MIN_HAND_RAMP_MS: f64 = 4.0;

/// When a hand's slow-down or speed-up spans at least this many polls
/// ([`MIN_HAND_RAMP_MS`] at 1 kHz and up), the reports next to a stop are
/// clearly smaller than the reports of steady movement. At 125-500 Hz a
/// hand can stop within a poll or two, so the reports either side of a stop
/// can be full-size: whether it did depends on the speed it had to lose.
const RAMP_POLLS: f64 = 3.0;

/// The speed next to a gap is taken over this long (ms), and at least two
/// reports: the counts of one report are rounded down and the remainder
/// goes into the next, so at a few counts a poll single reports vary by a
/// third.
const EDGE_MS: f64 = 3.0;

/// The mouse was still at cruising speed next to a gap when it moved at
/// least this share of its usual speed there...
pub const FULL_SPEED_SIZE: f64 = 0.75;

/// ... and the report right at the gap is no smaller than this share of the
/// median (a large report followed by a small one is a hand slowing down).
const MIN_EDGE_SIZE: f64 = 0.5;

/// More acceleration (m/s^2) than any hand gives a mouse, to stop it or to
/// set off: one that brakes as hard as it can comes to about one and a half
/// times [`HAND_ACCEL`].
const HARDEST_ACCEL: f64 = 2.0 * HAND_ACCEL;

/// ... and the share of the usual speed the mouse must still have next to a
/// gap for that to be asked at all. The last bit of an ordinary stop is
/// slower, and would look hard with a DPI given too low.
const CUT_OFF_SPEED: f64 = 0.3;

/// A battery mouse that lay still for this long (ms) can look at the surface
/// so rarely that its next report holds the start of the movement (see
/// [`MIN_CARRIED_SHARE`]).
const SENSOR_RESTS_AFTER_MS: f64 = 250.0;

/// Reports kept either side of a gap: up to this long (ms) and this many.
const GAP_WINDOW_MS: f64 = MAX_POLL_INTERVAL_MS;
const GAP_WINDOW_REPORTS: usize = 128;

/// A gap longer than a poll ([`MAX_POLL_INTERVAL_MS`]) with the motion
/// reports `(time_ms, dx, dy)` just before and after it.
#[derive(Debug, Clone, PartialEq)]
pub struct Gap {
    /// From the last report before it to the first after it (ms).
    pub ms: f64,
    /// Number of the report that ended it, from 0.
    pub index: usize,
    before: Vec<(f64, i32, i32)>,
    after: Vec<(f64, i32, i32)>,
}

impl Gap {
    /// Reports right after the gap that hold the most the format can carry.
    fn pinned_run(&self) -> &[(f64, i32, i32)] {
        let run = self.after.iter().take_while(|r| is_pinned(r.1, r.2));
        &self.after[..run.count()]
    }
}

/// Collects the reports around each gap longer than a poll and at most
/// `limit_ms`, for [`judge_gap`]. Feed it every motion report.
#[derive(Debug, Clone)]
pub struct GapTracker {
    limit_ms: f64,
    reports: usize,
    /// The latest reports, back to the last gap.
    recent: VecDeque<(f64, i32, i32)>,
    /// A gap waiting for the reports after it.
    open: Option<Gap>,
}

impl GapTracker {
    pub fn new(limit_ms: f64) -> Self {
        Self {
            limit_ms,
            reports: 0,
            recent: VecDeque::new(),
            open: None,
        }
    }

    /// Record a motion report (time in ms). Returns a gap once enough of
    /// the reports after it are known.
    pub fn feed(&mut self, t: f64, dx: i32, dy: i32) -> Option<Gap> {
        let index = self.reports;
        self.reports += 1;
        let interval = self.recent.back().map(|last| t - last.0);
        let mut done = None;
        if let Some(ms) = interval.filter(|&ms| ms > MAX_POLL_INTERVAL_MS) {
            done = self.open.take();
            let before = std::mem::take(&mut self.recent).into();
            self.open = (ms <= self.limit_ms).then(|| Gap {
                ms,
                index,
                before,
                after: Vec::new(),
            });
        }
        if let Some(gap) = &mut self.open {
            gap.after.push((t, dx, dy));
            let elapsed = t - gap.after[0].0;
            let catching_up = gap.pinned_run().len() == gap.after.len();
            if gap.after.len() >= GAP_WINDOW_REPORTS || (elapsed >= GAP_WINDOW_MS && !catching_up) {
                done = self.open.take();
            }
        }
        self.recent.push_back((t, dx, dy));
        while self.recent.len() > GAP_WINDOW_REPORTS
            || self.recent.front().is_some_and(|r| t - r.0 > GAP_WINDOW_MS)
        {
            self.recent.pop_front();
        }
        done
    }

    /// The gap still waiting for reports, when no more will come.
    pub fn finish(&mut self) -> Option<Gap> {
        self.open.take()
    }

    /// Reports were lost before the next one: the time to it is no gap.
    pub fn break_continuity(&mut self) {
        self.recent.clear();
    }
}

/// How the mouse reports while it moves fast, to compare the reports around
/// a gap with (see [`judge_gap`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    /// Median interval (ms) between reports, or deliveries when batched.
    period_ms: f64,
    /// Median size (counts) of a report.
    report_size: f64,
    /// Average interval (ms) per report.
    report_ms: f64,
    batched: bool,
    /// Reports that arrive back to back can be one delivery of a Bluetooth
    /// mouse, which makes one at a time while the link is up but sends all
    /// it has after an outage. A USB port gives one per poll.
    bursts: bool,
    /// Counts per inch, if known.
    dpi: Option<f64>,
}

impl Pace {
    /// From the intervals of fast movement and the size of the report that
    /// ended each, and the median interval between reports, or deliveries
    /// when they arrive batched.
    pub fn new(
        fast: impl Iterator<Item = FastInterval>,
        period_ms: f64,
        batched: bool,
        dpi: Option<f64>,
    ) -> Option<Self> {
        let (ms, mut sizes): (Vec<f64>, Vec<f64>) = fast.map(|i| (i.ms, i.size)).unzip();
        let report_ms = ms.iter().sum::<f64>() / ms.len().max(1) as f64;
        let report_size = median_in_place(&mut sizes)?;
        (period_ms > 0.0 && report_ms > 0.0).then_some(Self {
            period_ms,
            report_size,
            report_ms,
            batched,
            bursts: batched
                || (period_ms >= MIN_EVENT_PERIOD_MS
                    && usb_nominal_rate(1000.0 / period_ms).is_none()),
            dpi,
        })
    }

    /// Usual speed, in counts per ms.
    fn speed(&self) -> f64 {
        self.report_size / self.report_ms
    }

    /// Reports next to a gap the speed there is taken over.
    fn edge_reports(&self) -> usize {
        let polls = (EDGE_MS / self.period_ms).ceil().max(2.0);
        (polls * self.period_ms / self.report_ms).round().max(2.0) as usize
    }

    /// Whether the speed at which `edge`, the reports next to a gap,
    /// covered the surface was the hand's usual one. `nearest` is the report
    /// right at the gap.
    fn at_full_speed(&self, edge: &[(f64, i32, i32)], nearest: usize) -> bool {
        let (Some(first), Some(last)) = (edge.first(), edge.last()) else {
            return false;
        };
        let counts: f64 = edge.iter().map(size).sum();
        // Reports delivered together were made a sample period apart: how
        // much each holds shows the speed, not when they arrived
        let ms = if self.batched {
            edge.len() as f64 * self.report_ms
        } else {
            last.0 - first.0 + self.report_ms
        };
        edge.len() >= self.edge_reports()
            && counts >= FULL_SPEED_SIZE * self.speed() * ms
            && (self.edge_reports() > 4 || size(&edge[nearest]) >= MIN_EDGE_SIZE * self.report_size)
    }

    /// The movement of `edge`, the reports next to a gap, for
    /// [`Self::cut_off`]: seconds from its first report to its last, and
    /// metres per count. `None` when it does not show one movement at speed
    /// right up to the gap (`nearest` is the report there): a small report
    /// after faster ones is a mouse that stopped by itself, against an
    /// obstacle for example.
    fn edge_movement(&self, edge: &[(f64, i32, i32)], nearest: usize) -> Option<(f64, f64)> {
        let (first, last, dpi) = (edge.first()?, edge.last()?, self.dpi?);
        // Reports stamped closer than a poll were still made a poll apart
        let polls = (edge.len() - 1) as f64;
        let ms = (last.0 - first.0).max(polls * self.report_ms);
        let counts: f64 = edge.iter().map(size).sum();
        let moving = counts >= CUT_OFF_SPEED * self.speed() * (ms + self.report_ms)
            && size(&edge[nearest]) >= MIN_EDGE_SIZE * counts / edge.len() as f64;
        (!self.batched && edge.len() >= self.edge_reports() && moving)
            .then_some((ms / 1000.0, 0.0254 / dpi))
    }

    /// Whether the mouse moved too fast just `before` a gap of `gap_ms` and
    /// just `after` it for a hand that came to rest in between, known from
    /// the DPI. This needs no usual speed to compare with, which a hand that
    /// sweeps from side to side seldom has.
    ///
    /// At [`HARDEST_ACCEL`] a hand gets `a t^2 / 2` far in the time `t` it
    /// takes to stop or to set off. The movement ends (or began) up to a
    /// count away from what the report next to the gap shows.
    fn cut_off(&self, before: &[(f64, i32, i32)], gap_ms: f64, after: &[(f64, i32, i32)]) -> bool {
        let (Some((stop_secs, count)), Some((start_secs, _))) = (
            self.edge_movement(before, before.len().saturating_sub(1)),
            self.edge_movement(after, 0),
        ) else {
            return false;
        };
        let metres = |reports: &[(f64, i32, i32)]| reports.iter().map(size).sum::<f64>() * count;
        let unseen = std::f64::consts::SQRT_2 * count;
        let unseen_secs = (2.0 * unseen / HARDEST_ACCEL).sqrt();
        let reach = |secs: f64| HARDEST_ACCEL * secs * secs / 2.0;
        if metres(&before[1..]) <= reach(stop_secs + unseen_secs) {
            return false;
        }
        if gap_ms <= SENSOR_RESTS_AFTER_MS {
            // The first report came within a poll of the first count
            let secs = start_secs + self.period_ms / 1000.0 + unseen_secs;
            metres(after) - unseen > reach(secs)
        } else {
            // It may hold the start of the movement: that far to get up to
            // speed in
            let speed = (2.0 * HARDEST_ACCEL * (metres(&after[..1]) + unseen)).sqrt();
            metres(&after[1..]) - unseen > speed * start_secs + reach(start_secs)
        }
    }

    /// Whether no hand can go from [`FULL_SPEED_SIZE`] of the usual speed,
    /// averaged over the reports next to a gap, to a stop by the end of
    /// them (or the other way round): its force builds up too slowly to
    /// hide within so few polls, or the DPI is known and it would take more
    /// than [`HAND_ACCEL`].
    pub fn no_hand_stops_so_fast(&self) -> bool {
        if !self.batched && self.period_ms * RAMP_POLLS <= MIN_HAND_RAMP_MS {
            return true;
        }
        self.dpi.is_some_and(|dpi| {
            let metres_per_sec = FULL_SPEED_SIZE * self.speed() * 1000.0 / dpi * 0.0254;
            let secs = self.edge_reports() as f64 * self.report_ms / 1000.0;
            2.0 * metres_per_sec / secs > HAND_ACCEL
        })
    }
}

fn size(report: &(f64, i32, i32)) -> f64 {
    (report.1 as f64).hypot(report.2 as f64)
}

/// What the reports around a gap say about it (see [`judge_gap`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapKind {
    /// A freeze that held the movement back: it arrived all at once.
    CaughtUp,
    /// A freeze that lost the movement: the reports went on without it.
    Lost,
    /// One or the other, or a hand that stopped and set off abruptly.
    Abrupt,
    /// Too abrupt for a hand, but slower than its usual speed: a freeze, or
    /// the mouse lifted and set down again in a stroke that had not ended.
    CutOff,
    /// The hand slowed down or set off gently, as every hand does.
    Stop,
}

/// Judge a gap of over [`MAX_POLL_INTERVAL_MS`] in the reports: a freeze (a
/// wireless link, a hub or a cable dropping out, a sensor losing track of
/// the surface), or the hand stopping.
///
/// A mouse whose link drops out while it moves was at full speed in the
/// last report before the gap. Afterwards either the movement held back
/// arrives within a report or two (the cursor freezes, then jumps), as much
/// as the hand covers in such a gap, or, when the hand circles through it,
/// the chord of the arc missed. Or the reports go on at full speed with the
/// movement lost (in any direction).
///
/// A hand slows down before it stops and speeds up again after it. Whether
/// that shows depends on the poll period and the speed (see
/// [`Pace::no_hand_stops_so_fast`]); where it need not, a gap with full
/// speed on both sides is [`GapKind::Abrupt`]: a freeze or a hard stop. A
/// mouse lifted while moving fast and set down still moving loses the
/// movement in between and looks like [`GapKind::Lost`].
///
/// With the DPI, a gap that no hand can have made is found at any speed (see
/// [`Pace::cut_off`]). Below the usual one it is [`GapKind::CutOff`] unless
/// the movement was held back: whoever runs out of mouse pad lifts the mouse
/// while the stroke slows down.
///
/// Reports that stopped reaching the program while the computer was busy
/// (Raw Input is stamped when the program receives it) arrive back to back
/// once it catches up, each with its own movement. That is a stall of the
/// computer, not of the mouse.
pub fn judge_gap(gap: &Gap, pace: &Pace) -> GapKind {
    let n = pace.edge_reports();
    let before = &gap.before[gap.before.len().saturating_sub(n)..];
    let after = &gap.after[..n.min(gap.after.len())];
    let held_up = !pace.bursts
        && after[after.len() - 1].0 - after[0].0 < 0.5 * (n - 1) as f64 * pace.report_ms;
    let was_fast = pace.at_full_speed(before, before.len().saturating_sub(1));
    if !held_up && pace.cut_off(before, gap.ms, after) {
        let going = after[1..].iter().map(size).sum::<f64>() / (after.len() - 1) as f64;
        return if size(&after[0]) > FREEZE_CARRY_REPORTS * going {
            GapKind::CaughtUp
        } else if was_fast && pace.at_full_speed(after, 0) {
            GapKind::Lost
        } else {
            GapKind::CutOff
        };
    }
    if !was_fast {
        return GapKind::Stop;
    }
    let certain = pace.no_hand_stops_so_fast();

    // What arrives in the first poll period after the gap, and in the first
    // two: whole deliveries, or reports
    let start = gap.after[0].0;
    let delivery = |from: usize| {
        let mut end = from + 1;
        while pace.bursts
            && end < gap.after.len()
            && gap.after[end].0 - gap.after[end - 1].0 <= BATCH_GAP_MS
        {
            end += 1;
        }
        end.min(gap.after.len())
    };
    let first = delivery(0);
    let second = match gap.after.get(first) {
        Some(next) if next.0 - start < 2.5 * pace.period_ms => delivery(first),
        _ => first,
    };
    let counts = |to: usize| gap.after[..to].iter().map(size).sum::<f64>();
    let per_period = pace.speed() * pace.period_ms;
    let pinned = gap.pinned_run().len();
    let arrived = if pinned >= PINNED_CATCH_UP
        && size(&gap.after[0]) >= PINNED_CATCH_UP_SPEED * pace.report_size
    {
        Some(pinned)
    } else if counts(first) >= FREEZE_CARRY_REPORTS * per_period {
        Some(first)
    } else if counts(second) >= FREEZE_CARRY_TWO * per_period {
        Some(second)
    } else {
        None
    };
    if let Some(end) = arrived {
        // The chord of an arc between half a turn and a whole one points
        // back against the way the hand is moving by then
        let sum = |reports: &[(f64, i32, i32)]| {
            reports
                .iter()
                .fold((0.0, 0.0), |(x, y), r| (x + r.1 as f64, y + r.2 as f64))
        };
        let next = (end + n).min(gap.after.len());
        let (jump, going) = (sum(&gap.after[..end]), sum(&gap.after[end..next]));
        let backwards = jump.0 * going.0 + jump.1 * going.1 < 0.0;
        let enough = counts(end) >= MIN_CARRIED_SHARE * pace.speed() * gap.ms;
        return if certain || enough || backwards {
            GapKind::CaughtUp
        } else {
            GapKind::Abrupt
        };
    }
    match pace.at_full_speed(after, 0) && !held_up {
        true if certain => GapKind::Lost,
        true => GapKind::Abrupt,
        false => GapKind::Stop,
    }
}

/// Largest |dx| or |dy| a mouse report can carry with 8-bit, 9-bit (the
/// PS/2 port), 12-bit (used by many wireless receivers) and 16-bit motion
/// fields. A signed field also reaches one more on the negative side (-128,
/// -256, -2048, -32768).
pub const REPORT_LIMITS: [i32; 4] = [127, 255, 2047, 32767];

/// Whether an axis holds exactly the `limit` of a report format. Firmware
/// that clamps usually stops at `-limit` on the negative side.
fn at_limit(limit: i32, dx: i32, dy: i32) -> bool {
    [dx, dy]
        .iter()
        .any(|&v| v == limit || v == -limit || v == -limit - 1)
}

/// ... of any report format.
fn is_pinned(dx: i32, dy: i32) -> bool {
    REPORT_LIMITS.iter().any(|&limit| at_limit(limit, dx, dy))
}

/// Clipping is reported once at least this many fast reports...
const MIN_CLIPPED_REPORTS: usize = 10;
/// ... and this share of them sit exactly at a limit...
const MIN_CLIPPED_SHARE: f64 = 0.02;
/// ... at least this many times as often as at each of the
/// [`CLIP_BAND`] values just below it, with none beyond it. A mouse whose
/// reports run into the limit piles every faster report onto that one value;
/// a mouse that merely moves at about that speed spreads its reports over
/// the neighbouring values too, and sometimes past the limit.
const CLIP_PILE_UP: f64 = 4.0;
const CLIP_BAND: i64 = 8;

/// A mouse whose reports run full below this speed (cm/s) cuts everyday
/// movement short: its DPI is set too high for them. Above it, clipping is
/// only what a mouse with small reports (most office mice) does when it is
/// moved quickly.
const EVERYDAY_CM_PER_S: f64 = 30.0;

/// Fast reports pinned at a report format's limit (see [`ClipCheck`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clipping {
    /// The limit (counts) the reports were pinned at.
    pub limit: i32,
    /// Fast reports with an axis at the limit...
    pub pinned: usize,
    /// ... out of this many fast reports (see
    /// [`crate::analysis::polling::MIN_SATURATED_COUNTS`]).
    pub fast_reports: usize,
}

impl Clipping {
    /// What to do about it at a report rate of `hz`. A PS/2 port asks 100 or
    /// 200 times a second and no mouse software changes that.
    pub fn advice(&self, hz: Option<f64>) -> &'static str {
        let ps2 = |hz: f64| (hz - 100.0).abs() < 5.0 || (hz - 200.0).abs() < 10.0;
        if self.limit == 255 || hz.is_some_and(ps2) {
            "Lower the DPI: each report then holds fewer counts."
        } else {
            "Lower the DPI, or raise the polling rate if the mouse allows it (both make each report smaller)."
        }
    }

    /// Speed along one axis (cm/s) at which the reports are full, for a
    /// mouse set to `dpi` that sends `reports_per_s`.
    pub fn full_at_cm_per_s(&self, dpi: f64, reports_per_s: f64) -> f64 {
        f64::from(self.limit) * reports_per_s / dpi.max(1.0) * 2.54
    }

    /// Whether everyday movement is cut short. Without the DPI that is not
    /// known, and small reports alone are no fault.
    pub fn is_problem(&self, dpi: Option<f64>, reports_per_s: Option<f64>) -> bool {
        dpi.zip(reports_per_s)
            .is_some_and(|(dpi, hz)| self.full_at_cm_per_s(dpi, hz) < EVERYDAY_CM_PER_S)
    }

    /// What was seen, how fast that is and what to do.
    pub fn text(&self, dpi: Option<f64>, reports_per_s: Option<f64>) -> String {
        let speed = match (dpi, reports_per_s) {
            (Some(dpi), Some(hz)) => format!(
                " At {:.0} DPI and {:.0} reports a second that is reached at about {:.0} cm/s; quick hand movements are 50-100 cm/s.",
                dpi,
                hz,
                self.full_at_cm_per_s(dpi, hz)
            ),
            (None, Some(hz)) => format!(
                " With {:.0} reports a second that is reached at about {:.0} cm/s if the mouse is set to 800 DPI, and at half that speed at 1600 DPI; quick hand movements are 50-100 cm/s.",
                hz,
                self.full_at_cm_per_s(800.0, hz)
            ),
            (_, None) => String::new(),
        };
        format!(
            "{} of {} fast reports ({:.0}%) held exactly {} counts on one axis, the most one report of this mouse can carry. Movement faster than that is lost or sent late, so quick movements come up short or lag.{} This is a limit of the mouse's settings and report format, not a defect, and is not counted as stutter. {}",
            self.pinned,
            self.fast_reports,
            self.percent(),
            self.limit,
            speed,
            self.advice(reports_per_s)
        )
    }

    pub fn percent(&self) -> f64 {
        self.pinned as f64 / self.fast_reports.max(1) as f64 * 100.0
    }
}

/// Finds motion reports pinned at the largest value the mouse's report
/// format can carry ([`REPORT_LIMITS`]).
///
/// Moved faster than its reports can describe, a mouse sends the limit in
/// every report and loses the rest of the movement (or sends it later, so
/// the cursor lags behind): fast movements come up short. That is a fault
/// at high speed, not late reports. Feed it every motion report.
#[derive(Debug, Clone, Default)]
pub struct ClipCheck {
    fast_reports: usize,
    /// Largest and smallest dx or dy seen in any report.
    highest: i64,
    lowest: i64,
    /// Per limit: fast reports with an axis at the limit...
    at_limit: [usize; REPORT_LIMITS.len()],
    /// ... and fast reports whose larger axis lies just below it.
    below_limit: [usize; REPORT_LIMITS.len()],
}

impl ClipCheck {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, dx: i32, dy: i32) {
        let (x, y) = (i64::from(dx), i64::from(dy));
        self.highest = self.highest.max(x).max(y);
        self.lowest = self.lowest.min(x).min(y);
        let larger = x.abs().max(y.abs());
        if larger < i64::from(MIN_SATURATED_COUNTS) {
            return;
        }
        self.fast_reports += 1;
        for (k, &limit) in REPORT_LIMITS.iter().enumerate() {
            if at_limit(limit, dx, dy) {
                self.at_limit[k] += 1;
            } else if (i64::from(limit) - CLIP_BAND..i64::from(limit)).contains(&larger) {
                self.below_limit[k] += 1;
            }
        }
    }

    /// Take back the reports pinned at a limit right after a freeze: they
    /// carry the movement held back during it, not a hand moving too fast.
    pub fn forget_catch_up(&mut self, gap: &Gap) {
        for &(_, dx, dy) in gap.pinned_run() {
            self.fast_reports = self.fast_reports.saturating_sub(1);
            for (k, &limit) in REPORT_LIMITS.iter().enumerate() {
                if at_limit(limit, dx, dy) {
                    self.at_limit[k] = self.at_limit[k].saturating_sub(1);
                }
            }
        }
    }

    /// The format limit the fast reports were pinned at, if any.
    pub fn clipping(&self) -> Option<Clipping> {
        REPORT_LIMITS.iter().enumerate().find_map(|(k, &limit)| {
            let pinned = self.at_limit[k];
            let per_value_below = self.below_limit[k] as f64 / CLIP_BAND as f64;
            let fits = self.highest <= i64::from(limit) && self.lowest >= -i64::from(limit) - 1;
            (fits
                && pinned >= MIN_CLIPPED_REPORTS
                && pinned as f64 >= MIN_CLIPPED_SHARE * self.fast_reports as f64
                && pinned as f64 >= CLIP_PILE_UP * per_value_below)
                .then_some(Clipping {
                    limit,
                    pinned,
                    fast_reports: self.fast_reports,
                })
        })
    }
}

/// This many freezes in a session are a fault whatever the stutter rate: a
/// moment of radio interference can explain one, not a repeat.
pub const CONFIRMED_FREEZES: usize = 2;

/// Judged intervals collected before the median baseline is trusted.
/// Intervals seen before that are held back and judged once it exists.
pub const BASELINE_MIN_INTERVALS: usize = 50;

/// Seconds of judged fast movement needed before a rating is given. At 8 kHz
/// a few hundred intervals are only tens of milliseconds, far too short to
/// say anything about occasional stutters, so the minimum is in time.
pub const MIN_JUDGED_SECS: f64 = 3.0;

/// This many stutters are a clear fault even before [`MIN_JUDGED_SECS`] of
/// movement is collected: only fast, steady movement is judged, and there a
/// healthy mouse on a healthy PC reports at every poll.
const EARLY_VERDICT_STUTTERS: usize = 5;

/// The baseline median is taken over the most recent this-many intervals...
const BASELINE_WINDOW: usize = 1000;
/// ...and recomputed after this many new ones.
const BASELINE_REFRESH: usize = 100;
/// Detected events kept for display; totals are counted separately.
const MAX_KEPT_EVENTS: usize = 1000;
/// Late reports that wait to be told from a lower report rate: some seconds
/// of them at 125 Hz.
const MAX_UNSETTLED: usize = 500;

/// Lateness (ms beyond the median interval) from which a stutter is
/// Moderate: about one frame at 240 Hz.
pub const MODERATE_LATE_MS: f64 = 4.0;
/// Lateness from which a stutter is Severe: about one frame at 120 Hz, half
/// a frame at 60 Hz, which shows up as a visible hitch.
const SEVERE_LATE_MS: f64 = 8.0;

/// Stutters per second of judged movement above which the rating is Fair,
/// and Poor, counting those late enough to notice ([`MODERATE_LATE_MS`]).
/// One every few seconds is common on a healthy PC (background load,
/// wireless retransmits).
const FAIR_STUTTERS_PER_SEC: f64 = 0.5;
const POOR_STUTTERS_PER_SEC: f64 = 2.0;

/// Percent of the movement time spent waiting for late reports above which
/// the rating is Fair, and Poor: the limits of the Auto Diagnostics
/// movement check, which a wireless link that resends a few reports a
/// second stays well under.
pub const FAIR_LOST_PERCENT: f64 = 1.0;
pub const POOR_LOST_PERCENT: f64 = 5.0;

/// The abrupt stops to report when no freeze was confirmed: `None` unless
/// they (with a single freeze) repeat and are most of the `gaps` longer than
/// a poll. A link that drops out leaves nearly every gap abrupt; a hand
/// that stops hard only some of them. `cut_off` of the `abrupt` ones are no
/// hand's (see [`GapKind::CutOff`]): two are enough.
pub fn unexplained_stops(
    freezes: usize,
    abrupt: usize,
    cut_off: usize,
    gaps: usize,
) -> Option<usize> {
    let stops = freezes + abrupt;
    let repeated = |n: usize| n >= CONFIRMED_FREEZES;
    let matter = repeated(freezes + cut_off) || (repeated(stops) && 2 * stops > gaps);
    (!repeated(freezes) && abrupt > 0 && matter).then_some(stops)
}

/// The interval (ms) above which a judged interval is a stutter.
pub fn stutter_threshold_ms(median_ms: f64, multiplier: f64) -> f64 {
    (median_ms * multiplier).max(MIN_STUTTER_GAP_MS)
}

fn classify_lateness(late_ms: f64) -> StutterSeverity {
    if late_ms >= SEVERE_LATE_MS {
        StutterSeverity::Severe
    } else if late_ms >= MODERATE_LATE_MS {
        StutterSeverity::Moderate
    } else {
        StutterSeverity::Minor
    }
}

/// Overall verdict for a stutter session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StutterRating {
    /// Not enough fast, continuous movement was recorded to judge.
    Inconclusive,
    /// The movement stopped abruptly again and again: the hand or the
    /// connection (see [`unexplained_stops`]).
    Unexplained,
    Excellent,
    Good,
    Fair,
    /// As bad as Fair for another reason: few reports are late, but many
    /// never arrive (see [`Shortfall::is_fault`]).
    Lossy,
    /// As bad as Fair because the report rate dropped for a while (see
    /// [`RateWatch`]).
    RateChanged,
    Poor,
}

impl StutterRating {
    pub fn label(self) -> &'static str {
        match self {
            StutterRating::Inconclusive | StutterRating::Unexplained => "Inconclusive",
            StutterRating::Excellent => "Excellent",
            StutterRating::Good => "Good",
            StutterRating::Fair | StutterRating::Lossy | StutterRating::RateChanged => "Fair",
            StutterRating::Poor => "Poor",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            StutterRating::Inconclusive => {
                "Not enough fast movement yet. Keep moving the mouse quickly and continuously (circles work best)."
            }
            StutterRating::Unexplained => {
                "The movement stopped abruptly several times. If you did not stop or lift the mouse, the connection is dropping out; if you did, start again and keep it moving on the surface."
            }
            StutterRating::Excellent => "No late reports during fast movement",
            StutterRating::Good => {
                "Some reports came late or went missing, with little time lost - usually the PC or the wireless link, seldom noticeable"
            }
            StutterRating::Fair => {
                "Repeated late reports or freezes - may be visible as hitches. Try another USB port, or keep the wireless receiver close to the mouse"
            }
            StutterRating::Lossy => {
                "Hardly any report is late, but many get lost on the way. Plug the mouse or its receiver straight into the computer, keep the receiver close to the mouse, or choose a lower polling rate"
            }
            StutterRating::RateChanged => {
                "The report rate dropped for part of the time - charge the mouse, and turn off power saving and automatic rate switching in its software"
            }
            StutterRating::Poor => {
                "Frequent late reports - check the USB port/hub, wireless interference, drivers and system load"
            }
        }
    }
}

/// Said with a clean result at rates where one freeze in a run cannot be
/// told from the hand (see [`GapKind::Abrupt`]).
pub const LOST_LOOKS_LIKE_A_STOP: &str = "At this report rate a single dropout that loses the movement looks like a quick stop of the hand and would not show.";

/// The gaps of up to a second that were taken for the hand stopping, `n` of
/// them and the longest `longest_ms`: a link that drops out while the hand
/// slows down or turns looks the same.
pub fn stops_text(n: usize, longest_ms: f64) -> String {
    let (times, up_to) = match n {
        1 => ("Once".to_string(), ""),
        _ => (format!("{} times", n), "up to "),
    };
    format!(
        "{} the reports stopped for {}{:.0} ms as if your hand had stopped.",
        times, up_to, longest_ms
    )
}

/// ... and what to do about them.
pub const IF_NOT_STOPPED: &str = "If it did not stop, the connection dropped out: run the test again and keep the cursor moving in circles.";

/// Said when repeated abrupt stops leave a run open and the DPI, which often
/// settles it, is not known (see [`Pace::no_hand_stops_so_fast`]).
pub const DPI_TELLS_STOPS_APART: &str = "If you give the mouse's DPI (Auto Diagnostics asks for it before it starts), a hard stop of the hand and a dropout can often be told apart.";

/// Rate a session from the seconds of fast movement that were judged, the
/// stutters found in them, how many of those were late enough to notice and
/// the percent of the time lost to all of them. Freezes are left out of all
/// four (see [`StutterDetector::rating`]).
pub fn rate_stutters(
    judged_secs: f64,
    stutters: usize,
    noticeable: usize,
    lost_percent: f64,
) -> StutterRating {
    if judged_secs < MIN_JUDGED_SECS && noticeable < EARLY_VERDICT_STUTTERS {
        return StutterRating::Inconclusive;
    }
    // A short run is rated as if it were MIN_JUDGED_SECS long so a burst of
    // early stutters is not exaggerated into a huge per-second rate.
    let secs = judged_secs.max(MIN_JUDGED_SECS);
    let per_sec = noticeable as f64 / secs;
    let lost_percent = lost_percent * judged_secs / secs;
    if stutters == 0 {
        StutterRating::Excellent
    } else if per_sec >= POOR_STUTTERS_PER_SEC || lost_percent > POOR_LOST_PERCENT {
        StutterRating::Poor
    } else if per_sec >= FAIR_STUTTERS_PER_SEC || lost_percent > FAIR_LOST_PERCENT {
        StutterRating::Fair
    } else {
        StutterRating::Good
    }
}

/// Late reports added up.
#[derive(Debug, Clone, Copy, Default)]
pub struct LateReports {
    pub count: usize,
    minor: usize,
    moderate: usize,
    severe: usize,
    /// Time lost to them (ms).
    lost_ms: f64,
    /// Late enough to notice.
    noticeable: usize,
    /// The longest interval that ended in one (ms).
    pub worst_ms: f64,
}

impl LateReports {
    fn add(&mut self, event: &StutterEvent) {
        self.count += 1;
        match event.severity {
            StutterSeverity::Minor => self.minor += 1,
            StutterSeverity::Moderate => self.moderate += 1,
            StutterSeverity::Severe => self.severe += 1,
        }
        self.worst_ms = self.worst_ms.max(event.delta_ms);
        self.lost_ms += event.deviation_ms;
        self.noticeable += usize::from(event.deviation_ms >= MODERATE_LATE_MS);
    }

    fn plus(self, other: LateReports) -> LateReports {
        LateReports {
            count: self.count + other.count,
            minor: self.minor + other.minor,
            moderate: self.moderate + other.moderate,
            severe: self.severe + other.severe,
            lost_ms: self.lost_ms + other.lost_ms,
            noticeable: self.noticeable + other.noticeable,
            worst_ms: self.worst_ms.max(other.worst_ms),
        }
    }
}

/// Streaming stutter detector fed with one motion report at a time.
///
/// Each interval between two consecutive motion reports is considered once:
/// it is *judged* only when the two reports form a saturated pair (fast
/// motion in a steady direction) and neither is much smaller than the median
/// report of such movement (see [`MIN_RELATIVE_REPORT_SIZE`]). A judged
/// interval longer than [`stutter_threshold_ms`]`(median, multiplier)` is a
/// stutter. Only intervals up to [`MAX_POLL_INTERVAL_MS`] shape the median;
/// a longer interval is judged by the reports around it (see [`judge_gap`])
/// and counts only when it is a freeze: otherwise it is the hand stopping
/// or the mouse being lifted. Intervals over [`MAX_FREEZE_MS`] are not
/// judged. When reports arrive several at a time (see
/// [`crate::analysis::polling::batched_delivery`]) the median is the
/// interval between deliveries and the gaps inside a delivery are not
/// judged. While the hand moves too slowly to show the poll period (see
/// [`read_rate`]) there is no median and nothing is judged.
///
/// When the report rate changes (see [`RateWatch`]) the median follows, and
/// reports that were only late against the higher rate are not stutters:
/// the change is told instead.
#[derive(Debug, Clone)]
pub struct StutterDetector {
    multiplier: f64,
    /// Previous motion report: (time in seconds, dx, dy).
    last: Option<(f64, i32, i32)>,
    reports: usize,
    /// Most recent judged-candidate intervals for the baseline median, with
    /// the number of the report that ended each...
    recent: VecDeque<(usize, FastInterval)>,
    /// ... and all intervals of up to a poll in the same stretch.
    recent_all: VecDeque<(usize, f64)>,
    /// Whether the last interval was such a candidate.
    follows: bool,
    median_ms: Option<f64>,
    median_size: Option<f64>,
    pace: Option<Pace>,
    dpi: Option<f64>,
    /// False for a trackball or pointing stick.
    liftable: bool,
    since_refresh: usize,
    /// Intervals seen before the baseline existed: (report index, ms, size
    /// of the smaller of its two reports).
    pending: Vec<(usize, f64, f64)>,
    judged: usize,
    judged_sum_ms: f64,
    judged_min_ms: f64,
    judged_max_ms: f64,
    late: LateReports,
    /// Freezes, counted apart: they are judged by their number.
    frozen: LateReports,
    /// Late reports that wait for the next stretch of `rate` that has one:
    /// it may turn out to have dropped. Marked, they were seen by the one
    /// they came in.
    unsettled: Vec<(bool, StutterEvent)>,
    /// Those that were on time at the lower rate of their stretch. They are
    /// late reports after all when no rate change comes of it.
    at_slow_rate: LateReports,
    rate: RateWatch,
    /// Judged time without the freezes (ms).
    steady_sum_ms: f64,
    gaps: GapTracker,
    /// Gaps seen before the baseline existed.
    pending_gaps: Vec<Gap>,
    /// Gaps of over a poll and the longest (ms), whatever they were.
    gap_count: usize,
    /// Gaps taken for the hand stopping (see [`GapKind::Stop`]) and the
    /// longest (ms).
    stops: usize,
    longest_stop_ms: f64,
    /// Gaps over [`MAX_FREEZE_MS`] and up to [`MAX_JUDGED_GAP_MS`].
    long_gaps: usize,
    longest_gap_ms: f64,
    /// Freezes after which the movement was lost (see [`GapKind::Lost`]).
    dropouts: usize,
    /// Gaps that were a freeze or a hard stop (see [`GapKind::Abrupt`]) or
    /// lift, and how many were no stop (see [`GapKind::CutOff`]).
    abrupt_stops: usize,
    cut_off: usize,
    /// Reports arriving several at a time, as of the last baseline.
    batching: Option<Batching>,
    /// Reports that really arrived, stretch by stretch, and the fast
    /// movement (ms) and intervals since the last stretch was read.
    delivered: DeliveredStats,
    unread_ms: f64,
    unread: usize,
    clip: ClipCheck,
    events: VecDeque<StutterEvent>,
}

impl StutterDetector {
    pub fn new(multiplier: f64) -> Self {
        Self {
            multiplier,
            last: None,
            reports: 0,
            recent: VecDeque::with_capacity(BASELINE_WINDOW),
            recent_all: VecDeque::with_capacity(BASELINE_WINDOW),
            follows: false,
            median_ms: None,
            median_size: None,
            pace: None,
            dpi: None,
            liftable: true,
            since_refresh: 0,
            pending: Vec::new(),
            judged: 0,
            judged_sum_ms: 0.0,
            judged_min_ms: f64::MAX,
            judged_max_ms: 0.0,
            late: LateReports::default(),
            frozen: LateReports::default(),
            unsettled: Vec::new(),
            at_slow_rate: LateReports::default(),
            rate: RateWatch::default(),
            steady_sum_ms: 0.0,
            gaps: GapTracker::new(MAX_FREEZE_MS),
            pending_gaps: Vec::new(),
            gap_count: 0,
            stops: 0,
            longest_stop_ms: 0.0,
            long_gaps: 0,
            longest_gap_ms: 0.0,
            dropouts: 0,
            abrupt_stops: 0,
            cut_off: 0,
            batching: None,
            delivered: DeliveredStats::default(),
            unread_ms: 0.0,
            unread: 0,
            clip: ClipCheck::new(),
            events: VecDeque::new(),
        }
    }

    /// Change the threshold multiplier. Intervals already judged keep their verdict.
    pub fn set_multiplier(&mut self, multiplier: f64) {
        self.multiplier = multiplier;
    }

    /// The mouse's counts per inch, if known: with it a freeze can be told
    /// from a hard stop at low report rates too (see [`judge_gap`]).
    pub fn set_dpi(&mut self, dpi: Option<f64>) {
        self.dpi = dpi;
        self.update_pace();
    }

    /// Whether this is a mouse, and no trackball or pointing stick. What a
    /// hand can do to a mouse does not hold for those: a finger sets a ball
    /// off and stops it within a few milliseconds.
    pub fn set_liftable(&mut self, liftable: bool) {
        self.liftable = liftable;
        self.update_pace();
    }

    fn update_pace(&mut self) {
        let dpi = self.dpi.filter(|_| self.liftable);
        if let Some(pace) = &mut self.pace {
            pace.dpi = dpi;
        }
    }

    /// Feed one motion report: time in seconds (any fixed origin) and its
    /// counts. Reports must arrive in time order.
    ///
    /// Returns the interval (ms) since the previous report when it is judged,
    /// or held back to be judged once the baseline exists; `None` otherwise.
    /// A freeze (see [`judge_gap`]) is only known a few reports after the
    /// gap: the report that settles it returns the gap instead of its own
    /// interval.
    pub fn feed(&mut self, t: f64, dx: i32, dy: i32) -> Option<f64> {
        if dx == 0 && dy == 0 {
            return None;
        }
        self.clip.feed(dx, dy);
        let index = self.reports;
        self.reports += 1;
        let freeze = match self.gaps.feed(t * 1000.0, dx, dy) {
            Some(gap) => self.settle_gap(gap),
            None => None,
        };
        let interval = self.judge_interval(index, t, dx, dy);
        freeze.or(interval)
    }

    /// The interval that motion report `index` ends, if it is up to a poll
    /// long and shows fast movement: see [`Self::feed`].
    fn judge_interval(&mut self, index: usize, t: f64, dx: i32, dy: i32) -> Option<f64> {
        let follows = std::mem::take(&mut self.follows);
        let (prev_t, pdx, pdy) = self.last.replace((t, dx, dy))?;
        let interval = (t - prev_t) * 1000.0;
        if interval > MAX_FREEZE_MS && interval <= MAX_JUDGED_GAP_MS {
            self.long_gaps += 1;
        }
        if interval <= 0.0 || interval > MAX_POLL_INTERVAL_MS {
            return None;
        }
        self.recent_all.push_back((index, interval));
        if !is_saturated_pair((pdx, pdy), (dx, dy)) {
            // Before there is fast movement, keep no more than a window
            if self.recent.is_empty() && self.recent_all.len() > BASELINE_WINDOW {
                self.recent_all.pop_front();
            }
            return None;
        }
        self.follows = true;
        let size = (dx as f64).hypot(dy as f64);
        let smaller = (pdx as f64).hypot(pdy as f64).min(size);
        let fast = FastInterval {
            ms: interval,
            size,
            follows,
        };
        self.recent.push_back((index, fast));
        if self.recent.len() > BASELINE_WINDOW {
            self.recent.pop_front();
        }
        self.forget_old();
        self.since_refresh += 1;
        self.unread += 1;
        self.unread_ms += interval;

        let judged = self.judge_or_hold(index, interval, smaller);
        if let Some(stretch) = self.rate.interval(fast) {
            self.settle(stretch);
        }
        judged.then_some(interval)
    }

    /// Judge an interval of fast movement, or hold it back until there is a
    /// baseline. Returns whether it counts.
    fn judge_or_hold(&mut self, index: usize, interval: f64, smaller: f64) -> bool {
        if self.median_ms.is_none() {
            self.pending.push((index, interval, smaller));
            // Tried again while the hand moves too slowly to show the poll
            // period; what has left the window by then cannot be judged
            if self.pending.len() >= BASELINE_MIN_INTERVALS
                && self.pending.len().is_multiple_of(BASELINE_MIN_INTERVALS)
            {
                self.refresh_baseline();
                if self.median_ms.is_some() {
                    for (i, ms, smaller) in std::mem::take(&mut self.pending) {
                        self.judge(i, ms, smaller);
                    }
                    for gap in std::mem::take(&mut self.pending_gaps) {
                        self.settle_gap(gap);
                    }
                } else if self.pending.len() >= BASELINE_WINDOW {
                    self.pending.drain(..BASELINE_WINDOW / 2);
                }
            }
            true
        } else {
            if self.since_refresh >= BASELINE_REFRESH {
                self.refresh_baseline();
            }
            self.judge(index, interval, smaller)
        }
    }

    /// A stretch of fast movement has ended: if its rate was another one,
    /// the baseline follows, and reports on time at a lower rate were not
    /// late (nor were those just before it, when it turned slow).
    fn settle(&mut self, stretch: Stretch) {
        let multiplier = self.multiplier;
        let on_time = |e: &StutterEvent| {
            stretch.period_ms.is_some_and(|period_ms| {
                e.delta_ms <= stutter_threshold_ms(period_ms, multiplier)
                    && period_ms >= RATE_CHANGED * (e.delta_ms - e.deviation_ms)
            })
        };
        let surplus = self.unsettled.len().saturating_sub(MAX_UNSETTLED);
        let has_rate = stretch.period_ms.is_some();
        for (k, (seen, event)) in std::mem::take(&mut self.unsettled).into_iter().enumerate() {
            if on_time(&event) {
                self.at_slow_rate.add(&event);
            } else if k < surplus || (seen && has_rate) {
                self.late.add(&event);
                self.keep(event);
            } else {
                self.unsettled.push((seen || has_rate, event));
            }
        }
        let (Some(period_ms), Some(median)) = (stretch.period_ms, self.median_ms) else {
            return;
        };
        if period_ms.max(median) >= RATE_CHANGED * period_ms.min(median) {
            let before = self.recent.len().saturating_sub(stretch.intervals);
            self.recent.drain(..before);
            self.forget_old();
            self.refresh_baseline();
        }
    }

    /// Keep all intervals only as far back as those of fast movement.
    fn forget_old(&mut self) {
        let Some(&(oldest, _)) = self.recent.front() else {
            return;
        };
        while self.recent_all.front().is_some_and(|&(i, _)| i < oldest) {
            self.recent_all.pop_front();
        }
    }

    /// Reports were lost before the next one (the reader fell behind and
    /// the system dropped them): the interval from the last report to the
    /// next is no gap of the mouse's, so it is not judged.
    pub fn break_continuity(&mut self) {
        self.last = None;
        self.follows = false;
        self.gaps.break_continuity();
    }

    fn refresh_baseline(&mut self) {
        self.since_refresh = 0;
        let fast: Vec<FastInterval> = self.recent.iter().map(|&(_, i)| i).collect();
        let all: Vec<f64> = self.recent_all.iter().map(|&(_, ms)| ms).collect();
        let Some(reading) = read_rate(&fast, &all, 1) else {
            // Too slow just now to show the poll period: keep the last one
            return;
        };
        self.batching = reading.batching;
        self.median_ms = Some(reading.period_ms);
        let batched = self.batching.is_some();
        let dpi = self.dpi.filter(|_| self.liftable);
        self.pace = Pace::new(fast.iter().copied(), reading.period_ms, batched, dpi);
        self.median_size = self.pace.map(|p| p.report_size);
        // Read the delivered rate over a second or so, each stretch once
        if self.unread_ms >= 1000.0 || self.unread >= BASELINE_WINDOW {
            let unread = &fast[fast.len().saturating_sub(self.unread)..];
            if let Some(reading) = read_rate(unread, &all, 1) {
                self.delivered.update(&reading);
            }
            (self.unread, self.unread_ms) = (0, 0.0);
        }
    }

    /// Judge a gap once the reports around it are known (see
    /// [`judge_gap`]), or keep it until the baseline exists. Returns its
    /// length (ms) when it was a freeze.
    fn settle_gap(&mut self, gap: Gap) -> Option<f64> {
        let (Some(median), Some(pace)) = (self.median_ms, self.pace) else {
            self.pending_gaps.push(gap);
            return None;
        };
        self.gap_count += 1;
        self.longest_gap_ms = self.longest_gap_ms.max(gap.ms);
        match judge_gap(&gap, &pace) {
            GapKind::CaughtUp => self.clip.forget_catch_up(&gap),
            GapKind::Lost => self.dropouts += 1,
            kind @ (GapKind::Abrupt | GapKind::CutOff) => {
                self.abrupt_stops += 1;
                self.cut_off += usize::from(kind == GapKind::CutOff);
                return None;
            }
            GapKind::Stop => {
                self.stops += 1;
                self.longest_stop_ms = self.longest_stop_ms.max(gap.ms);
                return None;
            }
        }
        // At a slow Bluetooth interval a short freeze can be under the
        // threshold, but it is a stutter all the same
        self.record(gap.ms, median);
        let event = StutterEvent::new(gap.index, gap.ms, median);
        self.frozen.add(&event);
        self.keep(event);
        Some(gap.ms)
    }

    /// Judge one interval whose smaller report holds `smaller` counts.
    /// Returns whether it was judged (it is skipped when that report is one
    /// of the small reports around a brief stop).
    fn judge(&mut self, index: usize, interval: f64, smaller: f64) -> bool {
        let (Some(median), Some(median_size)) = (self.median_ms, self.median_size) else {
            return false;
        };
        if smaller < MIN_RELATIVE_REPORT_SIZE * median_size {
            return false;
        }
        // Reports delivered together say nothing about the link's timing
        if self.batching.is_some() && interval <= BATCH_GAP_MS {
            return false;
        }
        self.steady_sum_ms += interval;
        if self.record(interval, median) {
            let event = StutterEvent::new(index, interval, median);
            self.unsettled.push((false, event));
        }
        true
    }

    /// Count one judged interval. Returns whether it is late.
    fn record(&mut self, interval: f64, median: f64) -> bool {
        self.judged += 1;
        self.judged_sum_ms += interval;
        self.judged_min_ms = self.judged_min_ms.min(interval);
        self.judged_max_ms = self.judged_max_ms.max(interval);
        interval > stutter_threshold_ms(median, self.multiplier)
    }

    fn keep(&mut self, event: StutterEvent) {
        self.events.push_back(event);
        if self.events.len() > MAX_KEPT_EVENTS {
            self.events.pop_front();
        }
    }

    /// The late reports so far, freezes left out. Those that were on time at
    /// a lower rate count while no rate change is told.
    pub fn late(&self) -> LateReports {
        let mut late = self.late;
        for (_, event) in &self.unsettled {
            late.add(event);
        }
        if self.rate_change().is_none() {
            late = late.plus(self.at_slow_rate);
        }
        late
    }

    /// Motion reports fed so far.
    pub fn reports(&self) -> usize {
        self.reports
    }

    /// Intervals compared against the baseline so far.
    pub fn judged(&self) -> usize {
        self.judged
    }

    /// Seconds of fast movement covered by the judged intervals.
    pub fn judged_secs(&self) -> f64 {
        self.judged_sum_ms / 1000.0
    }

    /// Saturated intervals collected but not judged yet (no baseline yet).
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Median interval (ms) of fast movement, once known.
    pub fn median_interval_ms(&self) -> Option<f64> {
        self.median_ms
    }

    /// Polling rate (Hz) implied by the median interval of fast movement
    /// (deliveries per second when reports arrive batched).
    pub fn polling_hz(&self) -> Option<f64> {
        self.median_ms.filter(|&m| m > 0.0).map(|m| 1000.0 / m)
    }

    /// Current stutter threshold (ms), once the baseline is known.
    pub fn threshold_ms(&self) -> Option<f64> {
        self.median_ms
            .map(|m| stutter_threshold_ms(m, self.multiplier))
    }

    /// Mean / shortest / longest judged interval (ms); `None` before any was judged.
    pub fn judged_mean_ms(&self) -> Option<f64> {
        (self.judged > 0).then_some(self.judged_sum_ms / self.judged as f64)
    }

    pub fn judged_min_ms(&self) -> Option<f64> {
        (self.judged > 0).then_some(self.judged_min_ms)
    }

    pub fn judged_max_ms(&self) -> Option<f64> {
        (self.judged > 0).then_some(self.judged_max_ms)
    }

    /// Total stutters detected.
    pub fn stutter_count(&self) -> usize {
        self.late().count + self.freezes()
    }

    /// Stutters as a percentage of judged intervals.
    pub fn stutter_rate_percent(&self) -> f64 {
        if self.judged == 0 {
            0.0
        } else {
            self.stutter_count() as f64 / self.judged as f64 * 100.0
        }
    }

    /// Freezes: stutters longer than [`MAX_POLL_INTERVAL_MS`] (see
    /// [`judge_gap`]).
    pub fn freezes(&self) -> usize {
        self.frozen.count
    }

    /// Freezes after which the movement was lost rather than caught up
    /// (see [`GapKind::Lost`]); included in [`Self::freezes`].
    pub fn dropouts(&self) -> usize {
        self.dropouts
    }

    /// Gaps of over a poll and up to [`MAX_FREEZE_MS`], whatever they were,
    /// and the longest (ms).
    pub fn gaps(&self) -> (usize, f64) {
        (self.gap_count, self.longest_gap_ms)
    }

    /// Stops too abrupt to call them the hand's or a freeze, when there are
    /// enough of them to matter (see [`unexplained_stops`]).
    pub fn unexplained_stops(&self) -> Option<usize> {
        unexplained_stops(
            self.freezes(),
            self.abrupt_stops,
            self.cut_off,
            self.gap_count,
        )
    }

    /// Abrupt stops (see [`GapKind::Abrupt`] and [`GapKind::CutOff`]).
    pub fn abrupt_stops(&self) -> usize {
        self.abrupt_stops
    }

    /// The rate reports really arrived at, and why it is not the poll rate.
    pub fn delivered(&self) -> &DeliveredStats {
        &self.delivered
    }

    /// Percent of the judged movement time spent waiting for late reports,
    /// freezes left out.
    pub fn lost_percent(&self) -> f64 {
        self.late().lost_ms / self.steady_sum_ms.max(f64::MIN_POSITIVE) * 100.0
    }

    /// Reports arriving several at a time, one delivery apart (see
    /// [`crate::analysis::polling::batched_delivery`]); the median interval
    /// and polling rate are then per delivery.
    pub fn batching(&self) -> Option<Batching> {
        self.batching
    }

    /// Fast reports pinned at the report format's limit (see [`ClipCheck`]).
    pub fn clipping(&self) -> Option<Clipping> {
        self.clip.clipping()
    }

    /// (minor, moderate, severe) stutter counts.
    pub fn severity_counts(&self) -> (usize, usize, usize) {
        let late = self.late().plus(self.frozen);
        (late.minor, late.moderate, late.severe)
    }

    /// Longest stuttering interval (ms), 0 when there was none.
    pub fn worst_gap_ms(&self) -> f64 {
        self.late().worst_ms.max(self.frozen.worst_ms)
    }

    /// The most recent detected stutters (at most a fixed number are kept).
    pub fn recent_stutters(&self) -> impl Iterator<Item = &StutterEvent> {
        let unsettled = self.unsettled.iter().map(|(_, event)| event);
        self.events.iter().chain(unsettled)
    }

    /// The report rate dropped for a while (see [`RateWatch`]).
    pub fn rate_change(&self) -> Option<RateChange> {
        self.rate.change()
    }

    /// What the counts and the rating do not say on their own, and whether
    /// each is something wrong.
    pub fn notes(&self) -> Vec<(String, bool)> {
        let mut notes = Vec::new();
        let rating = self.rating();
        if self.dropouts > 0 {
            notes.push((
                format!(
                    "{} of the freezes lost the movement: the reports stopped and went on at full speed, which no hand does. The connection dropped out or the sensor lost track of the surface (a mouse lifted while moving looks the same).",
                    self.dropouts
                ),
                true,
            ));
        }
        if self.freezes() > self.dropouts {
            notes.push((
                format!(
                    "{} of the freezes held the movement back: it arrived all at once afterwards. The connection dropped out: keep a wireless receiver close and away from USB 3 ports, charge the mouse, or try another USB port or cable.",
                    self.freezes() - self.dropouts
                ),
                true,
            ));
        }
        if rating == StutterRating::Unexplained && self.dpi.is_none() && self.liftable {
            notes.push((DPI_TELLS_STOPS_APART.to_string(), false));
        }
        let clean = matches!(rating, StutterRating::Excellent | StutterRating::Good);
        if clean && self.abrupt_stops > 0 {
            notes.push((
                format!(
                    "{} abrupt stop(s) of 0.1-1 s: your hand stopped hard or lifted the mouse, or the connection dropped out briefly. If you did neither, run the test again.",
                    self.abrupt_stops
                ),
                false,
            ));
        } else if clean && self.stops == 0 && self.pace.is_some_and(|p| !p.no_hand_stops_so_fast())
        {
            notes.push((LOST_LOOKS_LIKE_A_STOP.to_string(), false));
        }
        if clean && self.stops > 0 {
            notes.push((
                format!(
                    "{} {}",
                    stops_text(self.stops, self.longest_stop_ms),
                    IF_NOT_STOPPED
                ),
                false,
            ));
        }
        if clean && self.long_gaps > 0 {
            notes.push((
                format!(
                    "{} pause(s) of 1-3 s were taken as your hand stopping. If it did not stop, the connection dropped out: run Auto Diagnostics, which judges them.",
                    self.long_gaps
                ),
                false,
            ));
        }
        if let Some(b) = self.batching {
            notes.push((
                format!(
                    "Reports arrive in batches, {:.1} per delivery on average, one delivery every {:.1} ms, as a Bluetooth mouse sends the reports it has ready once per connection event. The cursor moves once per delivery, so the rate, the typical interval and the stutters are per delivery.",
                    b.reports_per_event, b.event_period_ms
                ),
                false,
            ));
        }
        if let Some(change) = self.rate_change() {
            notes.push((change.text(), true));
        } else if let Some(hz) = self.polling_hz() {
            let shortfall = self.delivered.shortfall();
            // "Not a fault" does not go with late reports or freezes
            let fits =
                !matches!(shortfall, Shortfall::OwnPace { .. }) || (clean && self.freezes() == 0);
            let apart = self.delivered.apart_from(hz).filter(|_| fits);
            let note = apart.and_then(|delivered| {
                delivered_note(hz, delivered, shortfall, self.batching.is_some())
            });
            notes.extend(note.map(|n| (n, matches!(shortfall, Shortfall::Loss { .. }))));
            if clean && self.delivered.avg_hz().is_none() {
                notes.push((LOSS_NOT_CHECKED.to_string(), false));
            }
        }
        if let Some(c) = self.clipping() {
            // Clipping is about reports, the rates are per delivery
            let per_delivery = self.batching.map_or(1.0, |b| b.reports_per_event);
            let rate = self.delivered.avg_hz().or(self.polling_hz());
            let rate = rate.map(|hz| hz * per_delivery);
            notes.push((
                format!("Clipped at high speed: {}", c.text(self.dpi, rate)),
                c.is_problem(self.dpi, rate),
            ));
        }
        notes
    }

    /// The rate reports arrive at when noticeably many of them get lost.
    fn loss(&self) -> Option<f64> {
        let lost = matches!(self.delivered.shortfall(), Shortfall::Loss { .. });
        self.polling_hz()
            .filter(|_| lost)
            .and_then(|hz| self.delivered.apart_from(hz))
    }

    /// ... and whether that is a fault (see [`Shortfall::is_fault`]).
    fn loses_many(&self) -> bool {
        self.loss()
            .is_some_and(|arriving| self.delivered.shortfall().is_fault(arriving))
    }

    /// What to say about lost reports, when they are what is wrong.
    pub fn lossy_note(&self) -> Option<String> {
        let hz = self.polling_hz()?;
        let arriving = self
            .loss()
            .filter(|_| self.rating() == StutterRating::Lossy)?;
        let cause = self.delivered.shortfall();
        delivered_note(hz, arriving, cause, self.batching.is_some())
    }

    /// What the late reports alone make of the session.
    pub fn late_rating(&self) -> StutterRating {
        let late = self.late();
        rate_stutters(
            self.steady_sum_ms / 1000.0,
            late.count,
            late.noticeable,
            self.lost_percent(),
        )
    }

    /// The session's rating. Repeated freezes are visible however long the
    /// session, so they make it at least Fair, and so do a report rate that
    /// drops for a while and lost reports from the share on at which Auto
    /// Diagnostics warns about them.
    pub fn rating(&self) -> StutterRating {
        let rating = self.late_rating();
        match rating {
            StutterRating::Fair | StutterRating::Poor => rating,
            _ if self.freezes() >= CONFIRMED_FREEZES => StutterRating::Fair,
            _ if self.rate_change().is_some() => StutterRating::RateChanged,
            StutterRating::Excellent | StutterRating::Good if self.loses_many() => {
                StutterRating::Lossy
            }
            _ if self.unexplained_stops().is_some() => StutterRating::Unexplained,
            StutterRating::Excellent if self.freezes() > 0 || self.loss().is_some() => {
                StutterRating::Good
            }
            _ => rating,
        }
    }
}

impl Default for StutterDetector {
    fn default() -> Self {
        Self::new(DEFAULT_STUTTER_MULTIPLIER)
    }
}

/// Analyze a slice of delta times (ms) and return detected stutter events.
///
/// A stutter is any delta that deviates from the mean by more than 2 ms.
/// Severity is classified as Minor (>2ms), Moderate (>4ms), or Severe (>8ms).
///
/// The mean is dragged up by any pause or slow-movement gap in the input, so
/// raw report intervals must not be passed here; use [`StutterDetector`].
pub fn analyze_stutter(deltas: &[f64]) -> Vec<StutterEvent> {
    if deltas.len() < 2 {
        return Vec::new();
    }
    let avg: f64 = deltas.iter().sum::<f64>() / deltas.len() as f64;
    let mut events = Vec::new();

    for (i, delta) in deltas.iter().enumerate() {
        let deviation = (*delta - avg).abs();
        let severity = if deviation > 8.0 {
            Some(StutterSeverity::Severe)
        } else if deviation > 4.0 {
            Some(StutterSeverity::Moderate)
        } else if deviation > 2.0 {
            Some(StutterSeverity::Minor)
        } else {
            None
        };

        if let Some(sev) = severity {
            events.push(StutterEvent {
                index: i,
                delta_ms: *delta,
                deviation_ms: deviation,
                severity: sev,
            });
        }
    }
    events
}

/// A single detected stutter event.
///
/// For [`StutterDetector`], `index` is the motion report that ended the
/// interval, `delta_ms` the interval and `deviation_ms` how much later than
/// the median interval it arrived.
#[derive(Clone, Debug, PartialEq)]
pub struct StutterEvent {
    #[allow(dead_code)]
    pub index: usize,
    #[allow(dead_code)]
    pub delta_ms: f64,
    #[allow(dead_code)]
    pub deviation_ms: f64,
    pub severity: StutterSeverity,
}

impl StutterEvent {
    /// The late report `index`, `interval` ms after the one before.
    fn new(index: usize, interval: f64, median: f64) -> Self {
        let late = interval - median;
        StutterEvent {
            index,
            delta_ms: interval,
            deviation_ms: late,
            severity: classify_lateness(late),
        }
    }
}

/// Severity classification for a stutter event.
#[derive(Clone, Debug, PartialEq)]
pub enum StutterSeverity {
    Minor,
    Moderate,
    Severe,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_analyze_stutter_empty_input() {
        let result = analyze_stutter(&[]);
        assert!(result.is_empty(), "Empty input should return empty result");
    }

    #[test]
    fn test_analyze_stutter_single_element() {
        let result = analyze_stutter(&[5.0]);
        assert!(
            result.is_empty(),
            "Single element should return empty result"
        );
    }

    #[test]
    fn test_analyze_stutter_uniform_deltas() {
        // Uniform deltas with no deviation should produce no stutter events
        let deltas = vec![2.0, 2.0, 2.0, 2.0, 2.0];
        let result = analyze_stutter(&deltas);
        assert!(
            result.is_empty(),
            "Uniform deltas should produce no stutter events"
        );
    }

    #[test]
    fn test_analyze_stutter_minor_deviation() {
        // Need deviation > 2.0 but <= 4.0 for Minor
        // deltas = [5.0, 5.0, 5.0, 5.0, 8.0], avg = 5.6
        // deviation of 8.0 from 5.6 = 2.4 (minor)
        let deltas = vec![5.0, 5.0, 5.0, 5.0, 8.0];
        let result = analyze_stutter(&deltas);
        let minor_count = result
            .iter()
            .filter(|e| e.severity == StutterSeverity::Minor)
            .count();
        assert!(
            minor_count > 0,
            "Should detect minor stutter for small deviations"
        );
    }

    #[test]
    fn test_analyze_stutter_moderate_deviation() {
        // Create a delta with 4-8ms deviation from average
        let deltas = vec![5.0, 5.0, 5.0, 5.0, 11.0]; // avg=6.2, deviation of 11-6.2=4.8
        let result = analyze_stutter(&deltas);
        let moderate_count = result
            .iter()
            .filter(|e| e.severity == StutterSeverity::Moderate)
            .count();
        assert!(
            moderate_count > 0,
            "Should detect moderate stutter for 4-8ms deviations"
        );
    }

    #[test]
    fn test_analyze_stutter_severe_deviation() {
        // Create a delta with >8ms deviation from average
        let deltas = vec![2.0, 2.0, 2.0, 2.0, 15.0]; // avg=4.6, deviation of 15-4.6=10.4
        let result = analyze_stutter(&deltas);
        let severe_count = result
            .iter()
            .filter(|e| e.severity == StutterSeverity::Severe)
            .count();
        assert!(
            severe_count > 0,
            "Should detect severe stutter for >8ms deviations"
        );
    }

    #[test]
    fn test_analyze_stutter_event_fields() {
        let deltas = vec![2.0, 2.0, 2.0, 20.0]; // Clear outlier
        let result = analyze_stutter(&deltas);

        assert!(
            !result.is_empty(),
            "Should detect at least one stutter event"
        );
        let event = &result[result.len() - 1]; // The outlier should be last
        assert_eq!(
            event.index, 3,
            "Event index should match the outlier position"
        );
        assert!(
            (event.delta_ms - 20.0).abs() < 0.001,
            "Delta should match input value"
        );
        assert!(event.deviation_ms > 8.0, "Deviation should be significant");
    }

    #[test]
    fn test_stutter_severity_thresholds() {
        // Test threshold boundaries
        // Minor: deviation > 2.0 and <= 4.0
        // Moderate: deviation > 4.0 and <= 8.0
        // Severe: deviation > 8.0

        // For minor: avg = (10*4 + 13) / 5 = 10.6, deviation of 13 = 2.4 (minor)
        let deltas_minor = vec![10.0, 10.0, 10.0, 10.0, 13.0];
        // For moderate: avg = (10*4 + 16) / 5 = 11.2, deviation of 16 = 4.8 (moderate)
        let deltas_moderate = vec![10.0, 10.0, 10.0, 10.0, 16.0];
        // For severe: avg = (10*4 + 22) / 5 = 12.4, deviation of 22 = 9.6 (severe)
        let deltas_severe = vec![10.0, 10.0, 10.0, 10.0, 22.0];

        let result_minor = analyze_stutter(&deltas_minor);
        let result_moderate = analyze_stutter(&deltas_moderate);
        let result_severe = analyze_stutter(&deltas_severe);

        assert!(
            result_minor
                .iter()
                .any(|e| e.severity == StutterSeverity::Minor),
            "Should detect minor stutter"
        );
        assert!(
            result_moderate
                .iter()
                .any(|e| e.severity == StutterSeverity::Moderate),
            "Should detect moderate stutter"
        );
        assert!(
            result_severe
                .iter()
                .any(|e| e.severity == StutterSeverity::Severe),
            "Should detect severe stutter"
        );
    }
}

#[cfg(test)]
mod detector_tests {
    use super::*;
    use crate::analysis::polling::is_saturated_report;
    use std::f64::consts::TAU;

    type Path = Box<dyn Fn(f64) -> (f64, f64)>;

    /// One stretch of hand movement: duration (s) and position (counts) over
    /// time since the stretch started.
    struct Seg {
        dur: f64,
        pos: Path,
    }

    fn seg(dur: f64, pos: impl Fn(f64) -> (f64, f64) + 'static) -> Seg {
        Seg {
            dur,
            pos: Box::new(pos),
        }
    }

    /// Back and forth along X with a slight hand drift on Y.
    fn back_and_forth(dur: f64, amplitude: f64, freq: f64) -> Seg {
        seg(dur, move |t| {
            (
                amplitude * (TAU * freq * t).sin(),
                0.05 * amplitude * (TAU * 0.37 * t).sin(),
            )
        })
    }

    fn circles(dur: f64, radius: f64, freq: f64) -> Seg {
        seg(dur, move |t| {
            (
                radius * (TAU * freq * t).cos(),
                radius * (TAU * freq * t).sin(),
            )
        })
    }

    /// Slow wandering with reversals: under one count per millisecond.
    fn slow_wander(dur: f64) -> Seg {
        seg(dur, |t| {
            (150.0 * (TAU * 0.5 * t).sin(), 60.0 * (TAU * 0.3 * t).sin())
        })
    }

    fn pause(dur: f64) -> Seg {
        seg(dur, |_| (0.0, 0.0))
    }

    /// Chain segments so each starts where the previous one ended.
    fn path(segs: Vec<Seg>) -> (f64, impl Fn(f64) -> (f64, f64)) {
        let mut plan = Vec::new();
        let (mut t0, mut base) = (0.0, (0.0, 0.0));
        for s in segs {
            let p0 = (s.pos)(0.0);
            let p1 = (s.pos)(s.dur);
            plan.push((t0, s.dur, base, p0, s.pos));
            base = (base.0 + p1.0 - p0.0, base.1 + p1.1 - p0.1);
            t0 += s.dur;
        }
        let total = t0;
        let f = move |t: f64| {
            let (start, dur, base, p0, pos) = plan
                .iter()
                .find(|(start, dur, ..)| t < start + dur)
                .unwrap_or_else(|| plan.last().unwrap());
            let p = pos((t - start).min(*dur));
            (base.0 + p.0 - p0.0, base.1 + p.1 - p0.1)
        };
        (total, f)
    }

    /// Small deterministic pseudo-random generator for timestamp noise.
    struct Lcg(u64);
    impl Lcg {
        fn unit(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
        }
    }

    /// Simulated mouse polled at `hz`. The sensor keeps the fractional part of
    /// the motion and reports only when a whole count has built up, like real
    /// hardware. `dropped(t)` marks polls the host misses (counts carry over
    /// to the next report); `noise_s` is +- host timestamp noise.
    fn simulate(
        hz: f64,
        segs: Vec<Seg>,
        dropped: impl Fn(f64) -> bool,
        noise_s: f64,
    ) -> Vec<(f64, i32, i32)> {
        let (total, pos) = path(segs);
        let mut rng = Lcg(42);
        let (mut rx, mut ry) = (0i64, 0i64);
        let mut out = Vec::new();
        let polls = (total * hz) as usize;
        for k in 1..polls {
            let t = k as f64 / hz;
            if dropped(t) {
                continue;
            }
            let (x, y) = pos(t);
            let dx = (x - rx as f64).trunc() as i64;
            let dy = (y - ry as f64).trunc() as i64;
            if dx != 0 || dy != 0 {
                rx += dx;
                ry += dy;
                out.push((t + noise_s * rng.unit(), dx as i32, dy as i32));
            }
        }
        out
    }

    fn run(reports: &[(f64, i32, i32)], multiplier: f64) -> StutterDetector {
        let mut d = StutterDetector::new(multiplier);
        for &(t, dx, dy) in reports {
            d.feed(t, dx, dy);
        }
        d
    }

    /// What an imperfect person does when told to "move in circles or back
    /// and forth": fast passes, a pause, slow wandering, reversals.
    fn everyday_session(scale: f64) -> Vec<Seg> {
        vec![
            back_and_forth(3.0, 800.0 * scale, 1.5),
            pause(2.0),
            slow_wander(3.0),
            circles(4.0, 600.0 * scale, 1.0),
            pause(1.5),
            back_and_forth(2.0, 500.0 * scale, 2.5),
        ]
    }

    fn no_drops(_: f64) -> bool {
        false
    }

    /// Steady movement: `hz` reports a second for so many seconds each,
    /// every `n`th of them `late_ms` late when `stall` is `(n, late_ms)`.
    fn at_rates(rates: &[(f64, f64)], stall: Option<(usize, f64)>) -> Vec<(f64, i32, i32)> {
        let mut t = 0.0;
        let mut out = vec![(0.0, 9, 4)];
        for &(hz, secs) in rates {
            for _ in 0..(hz * secs).round() as usize {
                t += 1.0 / hz;
                if let Some((_, late_ms)) = stall.filter(|&(n, _)| out.len().is_multiple_of(n)) {
                    t += late_ms / 1000.0;
                }
                out.push((t, 9, 4));
            }
        }
        out
    }

    #[test]
    fn a_lower_rate_for_a_while_is_told_instead_of_late_reports() {
        for (first, second) in [(1000.0, 125.0), (1000.0, 250.0), (125.0, 1000.0)] {
            let rates = [(first, 4.0), (second, 3.0), (first, 4.0)];
            let d = run(&at_rates(&rates, None), DEFAULT_STUTTER_MULTIPLIER);
            assert_eq!(d.stutter_count(), 0, "{} {}", first, second);
            assert_eq!(d.lost_percent(), 0.0);
            assert_eq!(d.rating(), StutterRating::RateChanged);
            let change = d.rate_change().expect("told");
            let mut rates = [first as u32, second as u32];
            rates.sort_unstable();
            assert_eq!(change.rates(), rates);
            assert!(d.notes().contains(&(change.text(), true)));
            // Judged by the rate it runs at now
            let median = d.median_interval_ms().unwrap();
            assert!((median - 1000.0 / first).abs() < 0.01, "{}", median);
        }
        // Reports later than either rate are late all the same
        let rates = [(1000.0, 4.0), (125.0, 4.0), (1000.0, 4.0)];
        let d = run(
            &at_rates(&rates, Some((200, 45.0))),
            DEFAULT_STUTTER_MULTIPLIER,
        );
        assert!((35..=45).contains(&d.stutter_count()), "{:?}", d.late());
        assert!(d.rate_change().is_some());
        assert_eq!(d.rating(), StutterRating::Poor);
    }

    #[test]
    fn a_dip_too_short_to_tell_a_rate_from_is_late_reports() {
        let rates = [(1000.0, 4.0), (125.0, 0.6), (1000.0, 4.0)];
        let d = run(&at_rates(&rates, None), DEFAULT_STUTTER_MULTIPLIER);
        assert_eq!(d.rate_change(), None);
        assert!(d.stutter_count() >= 50, "{}", d.stutter_count());
        assert_eq!(d.rating(), StutterRating::Poor);
    }

    #[test]
    fn healthy_1khz_everyday_session_has_no_stutters() {
        // 800 DPI-like amplitudes, +-50 us host timestamp noise
        let reports = simulate(1000.0, everyday_session(1.0), no_drops, 50e-6);
        for multiplier in [1.5, 2.0, DEFAULT_STUTTER_MULTIPLIER] {
            let d = run(&reports, multiplier);
            assert_eq!(d.stutter_count(), 0, "multiplier {}", multiplier);
            assert!(d.judged_secs() >= MIN_JUDGED_SECS, "{}", d.judged_secs());
            assert_eq!(d.rating(), StutterRating::Excellent);
            let hz = d.polling_hz().unwrap();
            assert!((hz - 1000.0).abs() < 20.0, "{}", hz);
        }
        // The slow wandering and reversals really did produce long gaps
        let longest = reports
            .windows(2)
            .map(|w| (w[1].0 - w[0].0) * 1000.0)
            .filter(|&ms| ms <= MAX_POLL_INTERVAL_MS)
            .fold(0.0, f64::max);
        assert!(longest > 10.0, "{}", longest);
    }

    #[test]
    fn healthy_8khz_everyday_session_has_no_stutters() {
        // 3200 DPI-like amplitudes; +-20 us noise and every 50th report
        // handled 0.3 ms late by the host with the next one catching up.
        let mut reports = simulate(8000.0, everyday_session(4.0), no_drops, 20e-6);
        for (i, r) in reports.iter_mut().enumerate() {
            if i % 50 == 0 {
                r.0 += 0.0003;
            }
        }
        let d = run(&reports, 2.0);
        assert_eq!(d.stutter_count(), 0);
        assert!(d.judged_secs() >= MIN_JUDGED_SECS, "{}", d.judged_secs());
        assert_eq!(d.rating(), StutterRating::Excellent);
        let hz = d.polling_hz().unwrap();
        assert!((hz - 8000.0).abs() < 200.0, "{}", hz);
    }

    #[test]
    fn healthy_125hz_with_noisy_timestamps_has_no_stutters() {
        let reports = simulate(125.0, everyday_session(1.0), no_drops, 0.5e-3);
        let d = run(&reports, 2.0);
        assert_eq!(d.stutter_count(), 0);
        assert!((d.polling_hz().unwrap() - 125.0).abs() < 3.0);
    }

    /// Smooth slow-down / speed-up time around each stop (s).
    const STOP_GO_RAMP: f64 = 0.03;
    const STOP_GO_CRUISE: f64 = 0.3;

    /// Length of the i-th stop: 30-100 ms, varied so the stops fall at
    /// different points of the poll cycle.
    fn stop_go_rest(i: usize) -> f64 {
        0.03 + 0.0037 * i as f64
    }

    /// Steady movement along X at `v` counts/s where the hand smoothly slows
    /// to a brief stop and carries on the same way, 20 times.
    fn stop_and_go(v: f64) -> Vec<Seg> {
        let ramp = STOP_GO_RAMP;
        let mut segs = Vec::new();
        for i in 0..20 {
            segs.push(seg(STOP_GO_CRUISE, move |t| (v * t, 0.0)));
            segs.push(seg(ramp, move |w| {
                let wave = ramp / TAU * (TAU / 2.0 * w / ramp).sin();
                (v * (w / 2.0 + wave), 0.0)
            }));
            segs.push(pause(stop_go_rest(i)));
            segs.push(seg(ramp, move |w| {
                let wave = ramp / TAU * (TAU / 2.0 * w / ramp).sin();
                (v * (w / 2.0 - wave), 0.0)
            }));
        }
        segs
    }

    #[test]
    fn brief_stops_in_the_same_direction_are_not_stutters() {
        // Start of each steady stretch, to place dropouts inside them
        let starts: Vec<f64> = (0..20)
            .scan(0.0, |t, i| {
                let start = *t;
                *t += STOP_GO_CRUISE + 2.0 * STOP_GO_RAMP + stop_go_rest(i);
                Some(start)
            })
            .collect();
        // A hand at about 0.5 m/s with the mouse at 1600, 6400 and 26000 DPI
        for (hz, v) in [(125.0, 30_000.0), (250.0, 120_000.0), (500.0, 500_000.0)] {
            let reports = simulate(hz, stop_and_go(v), no_drops, 30e-6);
            // The scenario really has same-direction pairs of 2+ count
            // reports around a stop, longer than the threshold: what was
            // reported as stutters before reports were compared by size.
            let threshold = stutter_threshold_ms(1000.0 / hz, 2.0);
            let stop_gaps = reports
                .windows(2)
                .filter(|w| {
                    is_saturated_pair((w[0].1, w[0].2), (w[1].1, w[1].2))
                        && (w[1].0 - w[0].0) * 1000.0 > threshold
                })
                .count();
            assert!(stop_gaps >= 5, "{} Hz: {}", hz, stop_gaps);

            let d = run(&reports, 2.0);
            assert_eq!(d.stutter_count(), 0, "{} Hz", hz);
            assert!(d.judged_secs() >= MIN_JUDGED_SECS, "{}", d.judged_secs());
            assert_eq!(d.rating(), StutterRating::Excellent);

            // A 20 ms dropout in the middle of every steady stretch is
            // still caught, once each.
            let drop = |t: f64| starts.iter().any(|&s| (s + 0.15..s + 0.17).contains(&t));
            let d = run(&simulate(hz, stop_and_go(v), drop, 30e-6), 2.0);
            assert_eq!(d.stutter_count(), 20, "{} Hz", hz);
        }
    }

    /// Like [`stop_and_go`], with stops of `rest(i)` seconds.
    fn stop_and_go_with(v: f64, rest: impl Fn(usize) -> f64) -> Vec<Seg> {
        stop_and_go_ramp(v, STOP_GO_RAMP, rest)
    }

    /// Like [`stop_and_go_with`], slowing down and speeding up over `ramp`
    /// seconds.
    fn stop_and_go_ramp(v: f64, ramp: f64, rest: impl Fn(usize) -> f64) -> Vec<Seg> {
        let mut segs = Vec::new();
        for i in 0..20 {
            segs.push(seg(STOP_GO_CRUISE, move |t| (v * t, 0.0)));
            segs.push(seg(ramp, move |w| {
                let wave = ramp / TAU * (TAU / 2.0 * w / ramp).sin();
                (v * (w / 2.0 + wave), 0.0)
            }));
            segs.push(pause(rest(i)));
            segs.push(seg(ramp, move |w| {
                let wave = ramp / TAU * (TAU / 2.0 * w / ramp).sin();
                (v * (w / 2.0 - wave), 0.0)
            }));
        }
        segs
    }

    #[test]
    fn longer_stops_in_the_same_direction_are_not_freezes() {
        // Stops of 0.12-0.88 s, each slowing down first and starting from
        // rest. A hand at about 0.5 m/s with the mouse at 26000 DPI: the
        // reports either side of each stop still carry 2+ counts.
        let rest = |i: usize| 0.12 + 0.04 * i as f64;
        for hz in [125.0, 250.0, 500.0] {
            let v = 500_000.0;
            let reports = simulate(hz, stop_and_go_with(v, rest), no_drops, 30e-6);
            // The stops really leave same-direction pairs of 2+ count reports
            // further apart than a poll
            let long_gaps = reports
                .windows(2)
                .filter(|w| {
                    is_saturated_pair((w[0].1, w[0].2), (w[1].1, w[1].2))
                        && (w[1].0 - w[0].0) * 1000.0 > MAX_POLL_INTERVAL_MS
                })
                .count();
            assert!(long_gaps >= 5, "{} Hz: {}", hz, long_gaps);
            let d = run(&reports, 2.0);
            assert_eq!(d.freezes(), 0, "{} Hz", hz);
            assert_eq!(d.stutter_count(), 0, "{} Hz", hz);
            assert_eq!(d.rating(), StutterRating::Excellent, "{} Hz", hz);
        }
    }

    #[test]
    fn freezes_while_moving_are_detected() {
        // A wireless link that drops out for 150-400 ms every 2 s while the
        // hand keeps circling; the counts carry over to the next report.
        let drop = |t: f64| {
            let k = (t / 2.0).floor();
            let start = k * 2.0 + 1.0;
            t > 0.5 && (start..start + 0.15 + 0.05 * (k % 6.0)).contains(&t)
        };
        for (hz, radius) in [(125.0, 400.0), (1000.0, 600.0)] {
            let reports = simulate(hz, vec![circles(12.0, radius, 1.0)], drop, 30e-6);
            let d = run(&reports, 2.0);
            assert_eq!(d.freezes(), 6, "{} Hz", hz);
            assert_eq!(d.stutter_count(), 6, "{} Hz", hz);
            assert!(d.worst_gap_ms() > 300.0, "{}", d.worst_gap_ms());
            assert_eq!(d.rating(), StutterRating::Fair, "{} Hz", hz);
        }
        // One freeze (a moment of interference) is not a fault
        let one = |t: f64| (5.0..5.3).contains(&t);
        let d = run(
            &simulate(1000.0, vec![circles(12.0, 600.0, 1.0)], one, 30e-6),
            2.0,
        );
        assert_eq!(d.freezes(), 1);
        assert_eq!(d.rating(), StutterRating::Good);
    }

    /// A gap longer than a poll between two reports of two or more counts.
    fn fast_gap(prev: (i32, i32), next: (i32, i32), interval_ms: f64) -> bool {
        interval_ms > MAX_POLL_INTERVAL_MS
            && is_saturated_report(prev.0, prev.1)
            && is_saturated_report(next.0, next.1)
    }

    #[test]
    fn freezes_that_turn_while_circling_are_detected() {
        // Circling twice a second through 300-700 ms dropouts: the cursor
        // turns half a circle or more in the gap, so the held-back movement
        // (the chord of that arc) points away from the report before it.
        // Half of them last over a whole turn: the chord is then as small as
        // what a resting sensor adds up, and at 125 Hz a hand can stop that
        // abruptly, so those are not called freezes for certain.
        let drop = |t: f64| {
            let k = (t / 2.0).floor();
            let start = k * 2.0 + 1.0;
            t > 0.5 && (start..start + 0.3 + 0.08 * (k % 6.0)).contains(&t)
        };
        for (hz, radius) in [(125.0, 400.0), (1000.0, 300.0)] {
            let reports = simulate(hz, vec![circles(12.0, radius, 2.0)], drop, 30e-6);
            let d = run(&reports, 2.0);
            let certain = if hz < 1000.0 { 3 } else { 6 };
            assert_eq!(d.freezes(), certain, "{} Hz", hz);
            assert_eq!(d.freezes() + d.abrupt_stops, 6, "{} Hz", hz);
            // The movement was held back, not lost
            assert_eq!(d.dropouts(), 0, "{} Hz", hz);
        }
        // At 125-250 Hz a hand can stop within a poll or two. One that
        // stops for 150-650 ms and sets off at 135 degrees to its last
        // heading sends an ordinary report first, not a catch-up: no freeze
        for hz in [125.0, 250.0] {
            let mut segs = Vec::new();
            for i in 0..12 {
                let heading = 0.375 * TAU * i as f64;
                segs.push(seg(0.8, move |t| {
                    (5000.0 * t * heading.cos(), 5000.0 * t * heading.sin())
                }));
                segs.push(pause(0.15 + 0.1 * (i % 6) as f64));
            }
            let reports = simulate(hz, segs, |_| false, 30e-6);
            let turned = reports
                .windows(2)
                .filter(|w| {
                    let ms = (w[1].0 - w[0].0) * 1000.0;
                    fast_gap((w[0].1, w[0].2), (w[1].1, w[1].2), ms)
                        && !is_saturated_pair((w[0].1, w[0].2), (w[1].1, w[1].2))
                })
                .count();
            assert!(turned >= 3, "{} Hz: {}", hz, turned);
            assert_eq!(run(&reports, 2.0).freezes(), 0, "{} Hz", hz);
        }
    }

    /// Like [`simulate`], but polls for which `lost(t)` is true are lost
    /// with their movement: the mouse discards what it could not send.
    fn simulate_losing(
        hz: f64,
        segs: Vec<Seg>,
        lost: impl Fn(f64) -> bool,
        noise_s: f64,
    ) -> Vec<(f64, i32, i32)> {
        let (total, pos) = path(segs);
        let mut rng = Lcg(42);
        let (mut rx, mut ry) = (0i64, 0i64);
        let mut out = Vec::new();
        for k in 1..(total * hz) as usize {
            let t = k as f64 / hz;
            let (x, y) = pos(t);
            let dx = (x - rx as f64).trunc() as i64;
            let dy = (y - ry as f64).trunc() as i64;
            rx += dx;
            ry += dy;
            if !lost(t) && (dx != 0 || dy != 0) {
                out.push((t + noise_s * rng.unit(), dx as i32, dy as i32));
            }
        }
        out
    }

    /// A link that drops out for 150-400 ms every 2 s.
    fn every_two_seconds(t: f64) -> bool {
        let k = (t / 2.0).floor();
        let start = k * 2.0 + 1.0;
        t > 0.5 && (start..start + 0.15 + 0.05 * (k % 6.0)).contains(&t)
    }

    #[test]
    fn dropouts_that_lose_the_movement_are_freezes() {
        // Brisk circles while the link (or the sensor's tracking) drops out
        // and the mouse discards the movement: nothing is caught up, but
        // the reports stop and resume at full speed
        // About 4 counts a poll
        for (hz, radius) in [(1000.0, 600.0), (2000.0, 1200.0), (8000.0, 4800.0)] {
            let reports = simulate_losing(
                hz,
                vec![circles(12.0, radius, 1.0)],
                every_two_seconds,
                20e-6,
            );
            let d = run(&reports, DEFAULT_STUTTER_MULTIPLIER);
            assert_eq!(d.freezes(), 6, "{} Hz", hz);
            assert_eq!(d.dropouts(), 6, "{} Hz", hz);
            assert_eq!(d.rating(), StutterRating::Fair, "{} Hz", hz);
        }
        // One is not a fault
        let one = |t: f64| (5.0..5.3).contains(&t);
        let d = run(
            &simulate_losing(1000.0, vec![circles(12.0, 600.0, 1.0)], one, 30e-6),
            2.0,
        );
        assert_eq!((d.freezes(), d.dropouts()), (1, 1));
        assert_eq!(d.rating(), StutterRating::Good);
    }

    #[test]
    fn stops_that_slow_down_and_speed_up_are_not_dropouts() {
        // 0.12-0.88 s stops from about 0.3-0.5 m/s at 400-26000 DPI, slowing
        // down and speeding up over 4-30 ms, at 1-8 kHz: the reports either
        // side of each stop shrink, as a hand's always do
        let rest = |i: usize| 0.12 + 0.04 * i as f64;
        let mut candidates = 0;
        for hz in [1000.0, 2000.0, 4000.0, 8000.0] {
            // 3 and 20 counts a poll, and 0.5 m/s at 26000 DPI
            for v in [3.0 * hz, 20.0 * hz, 500_000.0] {
                for ramp in [0.004, 0.008, 0.03] {
                    let reports = simulate(hz, stop_and_go_ramp(v, ramp, rest), no_drops, 20e-6);
                    // Stops with reports of 2+ counts either side
                    candidates += reports
                        .windows(2)
                        .filter(|w| {
                            fast_gap(
                                (w[0].1, w[0].2),
                                (w[1].1, w[1].2),
                                (w[1].0 - w[0].0) * 1000.0,
                            )
                        })
                        .count();
                    let d = run(&reports, DEFAULT_STUTTER_MULTIPLIER);
                    assert_eq!(d.freezes(), 0, "{} Hz, {} counts/s, {} s", hz, v, ramp);
                    assert_eq!(d.stutter_count(), 0, "{} Hz {} {}", hz, v, ramp);
                }
            }
        }
        // (mostly at 26000 DPI; with fewer counts the slowing hand sends
        // 1-count reports, which end the judging at once)
        assert!(candidates >= 50, "{}", candidates);
        // At 125-500 Hz a hand can stop within a poll or two, so a stop and a
        // dropout that loses the movement look alike: neither is judged
        for hz in [125.0, 250.0, 500.0] {
            let reports = simulate(hz, stop_and_go_ramp(1500.0, 0.008, rest), no_drops, 30e-6);
            assert_eq!(run(&reports, 2.0).freezes(), 0, "{} Hz", hz);
            let lost = simulate_losing(
                hz,
                vec![circles(12.0, 400.0, 1.0)],
                every_two_seconds,
                30e-6,
            );
            assert_eq!(run(&lost, 2.0).freezes(), 0, "{} Hz", hz);
        }
    }

    #[test]
    fn pauses_over_a_second_are_mentioned_not_judged() {
        let mut d = StutterDetector::default();
        for k in (0..12_000).filter(|k| k % 3000 < 1800) {
            d.feed(k as f64 / 1000.0, 6, 2);
        }
        assert_eq!((d.freezes(), d.gaps().0), (0, 0));
        assert_eq!(d.rating(), StutterRating::Excellent);
        let notes = d.notes();
        assert_eq!(notes.len(), 1, "{:?}", notes);
        assert!(notes[0].0.starts_with("3 pause(s) of 1-3 s"), "{:?}", notes);
    }

    #[test]
    fn dropouts_before_the_baseline_exists_are_still_judged() {
        // The link drops the movement 30 ms into the session, before 50
        // fast intervals exist, and again later
        let lost = |t: f64| (0.03..0.23).contains(&t) || (5.0..5.25).contains(&t);
        let reports = simulate_losing(1000.0, vec![circles(8.0, 600.0, 1.0)], lost, 20e-6);
        let d = run(&reports, DEFAULT_STUTTER_MULTIPLIER);
        assert_eq!((d.freezes(), d.dropouts()), (2, 2));
        // Each is reported once, a little after its gap
        let mut d = StutterDetector::new(DEFAULT_STUTTER_MULTIPLIER);
        let gaps: Vec<f64> = reports
            .iter()
            .filter_map(|&(t, dx, dy)| d.feed(t, dx, dy))
            .filter(|&ms| ms > MAX_POLL_INTERVAL_MS)
            .collect();
        assert_eq!(gaps.len(), 2, "{:?}", gaps);
        assert!((gaps[0] - 200.0).abs() < 2.0, "{:?}", gaps);
        assert!((gaps[1] - 250.0).abs() < 2.0, "{:?}", gaps);
        // At 125 Hz the gap and the reports after it are over long before
        // there is a baseline to judge them by
        let held = |t: f64| (0.1..0.3).contains(&t) || (5.0..5.25).contains(&t);
        let reports = simulate(125.0, vec![circles(8.0, 600.0, 1.0)], held, 20e-6);
        assert_eq!(run(&reports, DEFAULT_STUTTER_MULTIPLIER).freezes(), 2);
    }

    #[test]
    fn a_held_back_freeze_is_not_counted_again_as_a_dropout() {
        // Fast circles at 1 kHz whose catch-up report is followed by full
        // reports: both rules match, it is one freeze
        let drop = |t: f64| (3.0..3.2).contains(&t) || (7.0..7.3).contains(&t);
        let reports = simulate(1000.0, vec![circles(10.0, 600.0, 1.0)], drop, 20e-6);
        let d = run(&reports, DEFAULT_STUTTER_MULTIPLIER);
        assert_eq!((d.freezes(), d.dropouts()), (2, 0));
        assert_eq!(d.stutter_count(), 2);
    }

    #[test]
    fn a_busy_computer_handing_over_held_up_reports_is_not_a_dropout() {
        // Brisk circles at 1 and 8 kHz. Every 2 s the program does not get
        // the reports for 150-400 ms (Raw Input is stamped on receipt), then
        // takes them all at once, 5 us apart: nothing was lost
        for (hz, radius) in [(1000.0, 600.0), (8000.0, 4800.0)] {
            let reports = simulate(hz, vec![circles(12.0, radius, 1.0)], no_drops, 20e-6);
            let mut held = 0.0;
            let mut last: f64 = 0.0;
            let delivered: Vec<(f64, i32, i32)> = reports
                .iter()
                .map(|&(t, dx, dy)| {
                    if every_two_seconds(t) {
                        let k = (t / 2.0).floor();
                        held = k * 2.0 + 1.0 + 0.15 + 0.05 * (k % 6.0);
                    }
                    last = if t < held { held } else { t }.max(last + 5e-6);
                    (last, dx, dy)
                })
                .collect();
            let d = run(&delivered, DEFAULT_STUTTER_MULTIPLIER);
            assert_eq!((d.freezes(), d.dropouts()), (0, 0), "{} Hz", hz);
            assert_eq!(d.rating(), StutterRating::Excellent, "{} Hz", hz);
        }
    }

    /// Reports of a Bluetooth mouse sampling every `sample_ms` and served
    /// every `event_ms`: each connection event delivers the reports made
    /// since the last one, 0.4 ms apart. Events where `skip(k)` is true are
    /// missed and their reports go out with the next.
    fn bluetooth(
        segs: Vec<Seg>,
        sample_ms: f64,
        event_ms: f64,
        skip: impl Fn(usize) -> bool,
    ) -> Vec<(f64, i32, i32)> {
        let made = simulate(1000.0 / sample_ms, segs, no_drops, 0.0);
        let mut out = Vec::new();
        let mut next = 0;
        let mut k = 1;
        while next < made.len() {
            let event = k as f64 * event_ms / 1000.0;
            if !skip(k) {
                let mut at = event;
                while next < made.len() && made[next].0 <= event {
                    out.push((at, made[next].1, made[next].2));
                    at += 0.0004;
                    next += 1;
                }
            }
            k += 1;
        }
        out
    }

    /// Reports `(ms, dx, dy)` at `hz`, `counts` each, with nothing at all
    /// between `from` and `to` (ms); what arrives in place of the first
    /// reports after the gap is given in `after`.
    fn with_gap(hz: f64, counts: i32, from: f64, to: f64, after: &[i32]) -> Vec<(f64, i32, i32)> {
        let period = 1000.0 / hz;
        let mut resumed = after.iter();
        (0..)
            .map(|k| k as f64 * period)
            .take_while(|&t| t < 2.0 * to)
            .filter(|&t| t <= from || t >= to)
            .map(|t| {
                let dx = if t >= to {
                    *resumed.next().unwrap_or(&counts)
                } else {
                    counts
                };
                (t, dx, 0)
            })
            .collect()
    }

    fn kind(reports: &[(f64, i32, i32)], dpi: Option<f64>) -> GapKind {
        let (fast, all) = crate::analysis::polling::fast_intervals(reports);
        let reading = read_rate(&fast, &all, 1).unwrap();
        let batched = reading.batching.is_some();
        let pace = Pace::new(fast.into_iter(), reading.period_ms, batched, dpi).unwrap();
        let mut tracker = GapTracker::new(MAX_FREEZE_MS);
        let mut gaps: Vec<Gap> = reports
            .iter()
            .filter_map(|&(t, dx, dy)| tracker.feed(t, dx, dy))
            .collect();
        gaps.extend(tracker.finish());
        assert_eq!(gaps.len(), 1);
        judge_gap(&gaps[0], &pace)
    }

    #[test]
    fn held_back_movement_may_come_a_report_late() {
        for hz in [125.0, 500.0, 1000.0, 4000.0] {
            let counts = 20;
            let missed = (300.0 * hz / 1000.0) as i32 * counts;
            // All at once, and after the report made when the link dropped
            for after in [vec![missed], vec![counts, missed]] {
                let reports = with_gap(hz, counts, 1000.0, 1300.0, &after);
                assert_eq!(kind(&reports, None), GapKind::CaughtUp, "{} Hz", hz);
            }
        }
    }

    #[test]
    fn what_a_dozing_sensor_missed_is_not_held_back_movement() {
        // The hand stops, the sensor looks at the desk only every 50 ms
        // meanwhile, and its first report holds up to that much movement
        for hz in [125.0, 1000.0] {
            let per_ms = 20.0 * hz / 1000.0;
            let mut reports = with_gap(hz, 20, 1000.0, 1600.0, &[(per_ms * 50.0) as i32]);
            // The hand slowed down first
            let stop = reports.iter().rposition(|r| r.0 <= 1000.0).unwrap();
            for (k, r) in reports[..=stop].iter_mut().rev().enumerate() {
                r.1 = r.1.min(3 + 3 * k as i32);
            }
            assert_eq!(kind(&reports, Some(1600.0)), GapKind::Stop, "{} Hz", hz);
        }
    }

    #[test]
    fn lost_movement_is_certain_only_where_a_hand_would_show() {
        let counts = |hz: f64, metres_per_sec: f64, dpi: f64| {
            (metres_per_sec / 0.0254 * dpi / hz).round() as i32
        };
        // 1 m/s to nothing within a poll or two
        for (hz, dpi, expected) in [
            (1000.0, None, GapKind::Lost),
            (250.0, None, GapKind::Abrupt),
            (250.0, Some(1600.0), GapKind::Lost),
            (125.0, None, GapKind::Abrupt),
            (125.0, Some(1600.0), GapKind::Lost),
        ] {
            let reports = with_gap(hz, counts(hz, 1.0, 1600.0), 1000.0, 1300.0, &[]);
            assert_eq!(kind(&reports, dpi), expected, "{} Hz {:?}", hz, dpi);
        }
        // A slow hand can stop that short
        let reports = with_gap(125.0, counts(125.0, 0.25, 1600.0), 1000.0, 1300.0, &[]);
        assert_eq!(kind(&reports, Some(1600.0)), GapKind::Abrupt);
    }

    #[test]
    fn a_gap_too_abrupt_for_a_hand_below_full_speed_is_left_open() {
        for hz in [500.0, 1000.0, 8000.0] {
            // 1.2 m/s, slowing down to half of it within 50 ms of the gap
            // and speeding up again as gently
            let full = 1.2 / 0.0254 * 3200.0 / hz;
            let slowed = |after_first: Option<i32>| {
                let mut reports = with_gap(hz, full.round() as i32, 1000.0, 1200.0, &[]);
                for r in &mut reports {
                    let away = f64::max(1000.0 - r.0, r.0 - 1200.0);
                    r.1 = (full * (0.5 + 0.5 * (away / 50.0).min(1.0))).round() as i32;
                }
                if let Some(held_back) = after_first {
                    reports.iter_mut().find(|r| r.0 >= 1200.0).unwrap().1 = held_back;
                }
                reports
            };
            // The mouse lifted at the edge of the pad, or a dropout
            assert_eq!(kind(&slowed(None), Some(3200.0)), GapKind::CutOff);
            // Movement held back is no lift
            let missed = (0.2 * hz * full) as i32;
            assert_eq!(kind(&slowed(Some(missed)), Some(3200.0)), GapKind::CaughtUp);
            // Without the DPI a hand could have done that
            assert_eq!(kind(&slowed(None), None), GapKind::Stop);
        }
    }

    #[test]
    fn two_stops_no_hand_can_make_are_enough_to_ask_again() {
        // (freezes, abrupt stops, cut off, gaps)
        assert_eq!(unexplained_stops(0, 2, 2, 40), Some(2));
        assert_eq!(unexplained_stops(1, 1, 1, 40), Some(2));
        // A hand's own hard stops only when most gaps are such
        assert_eq!(unexplained_stops(0, 2, 0, 40), None);
        assert_eq!(unexplained_stops(0, 2, 1, 40), None);
        assert_eq!(unexplained_stops(0, 2, 0, 3), Some(2));
        // One is only told, and confirmed freezes speak for themselves
        assert_eq!(unexplained_stops(0, 1, 1, 1), None);
        assert_eq!(unexplained_stops(2, 1, 1, 3), None);
    }

    #[test]
    fn repeated_abrupt_stops_leave_the_session_open() {
        // A 125 Hz mouse, DPI unknown, stopping dead for 0.3 s every second
        let mut d = StutterDetector::default();
        let feed = |d: &mut StutterDetector| {
            for k in (0..1500).filter(|k| k % 125 < 88) {
                d.feed(k as f64 * 0.008, 300, 40);
            }
        };
        feed(&mut d);
        assert_eq!(d.freezes(), 0);
        assert_eq!(d.rating(), StutterRating::Unexplained);
        assert!(d.unexplained_stops().is_some());
        assert_eq!(d.notes()[0].0, DPI_TELLS_STOPS_APART);
        assert!(d.gaps().0 >= 10 && (d.gaps().1 - 304.0).abs() < 1.0);
        // At 800 DPI that is 1.2 m/s: no hand stops it within a report
        let mut d = StutterDetector::default();
        d.set_dpi(Some(800.0));
        feed(&mut d);
        assert!(d.freezes() >= 10);
        assert_ne!(d.rating(), StutterRating::Unexplained);
        assert_ne!(d.rating(), StutterRating::Good);
        assert_ne!(d.rating(), StutterRating::Excellent);
        assert!(d
            .notes()
            .iter()
            .any(|(n, wrong)| *wrong && n.contains("lost")));
    }

    #[test]
    fn bluetooth_batches_are_not_stutters() {
        // 250 Hz sampling over 7.5-15 ms connection intervals: two to four
        // reports per event, judged per delivery
        for event_ms in [7.5, 11.25, 15.0] {
            let reports = bluetooth(everyday_session(1.0), 4.0, event_ms, |_| false);
            let d = run(&reports, DEFAULT_STUTTER_MULTIPLIER);
            assert!(d.batching().is_some(), "{} ms", event_ms);
            assert_eq!(d.stutter_count(), 0, "{} ms", event_ms);
            assert_eq!(d.rating(), StutterRating::Excellent, "{} ms", event_ms);
            let hz = d.polling_hz().unwrap();
            assert!(
                (hz - 1000.0 / event_ms).abs() < 2.0,
                "{} ms: {} Hz",
                event_ms,
                hz
            );
        }
        // Missing three connection events in a row, every half second, is
        // still a stutter on Bluetooth
        let reports = bluetooth(vec![circles(8.0, 600.0, 1.0)], 4.0, 11.25, |k| k % 45 < 3);
        let d = run(&reports, DEFAULT_STUTTER_MULTIPLIER);
        assert!(d.batching().is_some());
        assert!(d.stutter_count() >= 12, "{}", d.stutter_count());
    }

    /// `reports` with every axis clamped to +-`limit`, as firmware with
    /// that report format does when the mouse moves faster.
    fn clamped(reports: &[(f64, i32, i32)], limit: i32) -> Vec<(f64, i32, i32)> {
        reports
            .iter()
            .map(|&(t, dx, dy)| (t, dx.clamp(-limit, limit), dy.clamp(-limit, limit)))
            .collect()
    }

    fn clip_check(reports: &[(f64, i32, i32)]) -> Option<Clipping> {
        let mut c = ClipCheck::new();
        for &(_, dx, dy) in reports {
            c.feed(dx, dy);
        }
        c.clipping()
    }

    #[test]
    fn reports_pinned_at_the_format_limit_are_clipping() {
        // Brisk circles at 125 Hz and 1600 DPI peak at about 200 counts a
        // poll: an 8-bit mouse sends 127 instead
        let fast = simulate(125.0, vec![circles(8.0, 4000.0, 1.0)], no_drops, 30e-6);
        let c = clip_check(&clamped(&fast, 127)).expect("clipped");
        assert_eq!(c.limit, 127);
        assert!(c.percent() > 20.0, "{:?}", c);
        // ... the same movement from a 16-bit mouse is not
        assert_eq!(clip_check(&fast), None);
        // ... and the stutter rating does not count it
        let d = run(&clamped(&fast, 127), DEFAULT_STUTTER_MULTIPLIER);
        assert_eq!(d.clipping().map(|c| c.limit), Some(127));
        assert_eq!(d.stutter_count(), 0);
        // 12-bit fields at 26000 DPI
        let faster = simulate(125.0, vec![circles(8.0, 60_000.0, 1.0)], no_drops, 30e-6);
        assert_eq!(
            clip_check(&clamped(&faster, 2047)).map(|c| c.limit),
            Some(2047)
        );
        assert_eq!(clip_check(&faster), None);
    }

    #[test]
    fn clipping_advice_fits_the_port() {
        let clip = |limit| Clipping {
            pinned: 50,
            fast_reports: 100,
            limit,
        };
        assert!(clip(127).advice(Some(125.0)).contains("polling rate"));
        assert!(clip(127).advice(None).contains("polling rate"));
        // A PS/2 port: nine-bit reports, 100 or 200 a second
        assert!(!clip(255).advice(None).contains("polling rate"));
        assert!(!clip(127).advice(Some(199.0)).contains("polling rate"));
    }

    #[test]
    fn a_catch_up_too_large_for_one_report_is_not_clipping() {
        // Reports of up to 127 counts; the movement of a 0.4 s freeze needs
        // a dozen of them
        let mut d = StutterDetector::default();
        for cycle in 0..5 {
            for k in 0..1000 {
                let dx = match k {
                    0..=399 => continue,
                    400..=412 if cycle > 0 => 127,
                    _ => 4,
                };
                d.feed(cycle as f64 + k as f64 / 1000.0, dx, 1);
            }
        }
        assert_eq!(d.clipping(), None);
        assert_eq!(d.freezes(), 4);
    }

    #[test]
    fn moving_at_about_the_limit_is_not_clipping() {
        // Circles whose fastest reports are 120-127 counts on an axis, on a
        // mouse with 16-bit reports; and everyday movement
        for radius in [2420.0, 2480.0, 2526.0] {
            let reports = simulate(125.0, vec![circles(12.0, radius, 1.0)], no_drops, 30e-6);
            let largest = reports
                .iter()
                .map(|r| r.1.abs().max(r.2.abs()))
                .max()
                .unwrap();
            assert!((120..=127).contains(&largest), "{}: {}", radius, largest);
            assert_eq!(clip_check(&reports), None, "{}", radius);
        }
        for hz in [125.0, 1000.0, 8000.0] {
            let reports = simulate(hz, everyday_session(4.0), no_drops, 20e-6);
            assert_eq!(clip_check(&reports), None, "{} Hz", hz);
        }
    }

    #[test]
    fn abrupt_stops_of_a_slow_hand_are_not_freezes() {
        // A slow hand at 125-250 Hz stops within a poll or two (friction
        // stops a slowly pushed mouse in milliseconds) and starts again the
        // same way: the reports either side of each 0.12-0.88 s stop are
        // still a good part of the median report, but nothing is held back.
        let rest = |i: usize| 0.12 + 0.04 * i as f64;
        for hz in [125.0, 250.0] {
            for v in [300.0, 650.0, 1500.0] {
                for ramp in [0.008, 0.012, 0.016] {
                    let reports = simulate(hz, stop_and_go_ramp(v, ramp, rest), no_drops, 30e-6);
                    let d = run(&reports, 2.0);
                    assert_eq!(d.freezes(), 0, "{} Hz, {} counts/s, {} s", hz, v, ramp);
                    assert_eq!(d.stutter_count(), 0, "{} Hz, {} counts/s", hz, v);
                }
            }
        }
    }

    #[test]
    fn lifting_the_mouse_while_moving_is_no_catch_up_freeze() {
        // Circling, the mouse is lifted for 150-400 ms every 2 s and set
        // down still moving: the sensor counts nothing in the air, so
        // nothing is held back. At 1 kHz the reports stop and resume at full
        // speed, which a link dropping out also does and a hand stopping
        // never does: it is counted as a dropout (the finding names a lift
        // as a cause). At 125-500 Hz a stop can look the same, and it is
        // not judged.
        for (hz, dropouts) in [(125.0, 0), (250.0, 0), (500.0, 0), (1000.0, 6)] {
            let (_, pos) = path(vec![circles(12.0, 600.0, 1.0)]);
            let mut reports = Vec::new();
            let (mut rx, mut ry) = (0i64, 0i64);
            for k in 1..(12.0 * hz) as usize {
                let t = k as f64 / hz;
                let (x, y) = pos(t);
                let dx = (x - rx as f64).trunc() as i64;
                let dy = (y - ry as f64).trunc() as i64;
                rx += dx;
                ry += dy;
                if !every_two_seconds(t) && (dx != 0 || dy != 0) {
                    reports.push((t, dx as i32, dy as i32));
                }
            }
            let d = run(&reports, 2.0);
            assert_eq!(d.freezes(), dropouts, "{} Hz", hz);
            assert_eq!(d.dropouts(), dropouts, "{} Hz", hz);
        }
    }

    #[test]
    fn slow_movement_only_is_inconclusive_not_a_fault() {
        let reports = simulate(1000.0, vec![slow_wander(10.0)], no_drops, 50e-6);
        assert!(reports.len() > 500);
        let d = run(&reports, 2.0);
        assert_eq!(d.stutter_count(), 0);
        assert_eq!(d.judged(), 0);
        assert_eq!(d.rating(), StutterRating::Inconclusive);
    }

    #[test]
    fn dropouts_during_fast_movement_are_detected_at_1khz() {
        // 5 ms of missed polls every 250 ms while moving in circles: 4 visible
        // hitches per second.
        let drop = |t: f64| t > 0.1 && (t % 0.25) < 0.005;
        let reports = simulate(1000.0, vec![circles(6.0, 600.0, 1.0)], drop, 50e-6);
        let d = run(&reports, 2.0);
        assert_eq!(d.stutter_count(), 23);
        assert_eq!(d.rating(), StutterRating::Poor);
        let (minor, moderate, severe) = d.severity_counts();
        assert_eq!((minor, moderate, severe), (0, 23, 0));
        // 5-6 missed polls (float rounding of the drop window) plus noise
        assert!(
            (6.0..7.2).contains(&d.worst_gap_ms()),
            "{}",
            d.worst_gap_ms()
        );
    }

    #[test]
    fn dropouts_during_fast_movement_are_detected_at_8khz() {
        // 3 ms dropouts every 500 ms on an 8 kHz mouse at 3200 DPI, brisk
        // circles (about 4 counts per report)
        let drop = |t: f64| t > 0.1 && (t % 0.5) < 0.003;
        let reports = simulate(8000.0, vec![circles(5.0, 2400.0, 2.0)], drop, 20e-6);
        let d = run(&reports, 2.0);
        assert_eq!(d.stutter_count(), 9);
        assert_eq!(d.severity_counts(), (9, 0, 0));
        // None is long enough to notice, and together they cost 0.5% of the
        // time: found, but no reason to look for a fault
        assert!((0.3..0.8).contains(&d.lost_percent()));
        assert_eq!(d.rating(), StutterRating::Good);
    }

    #[test]
    fn a_slow_start_at_8khz_reaches_a_baseline_once_it_is_faster() {
        // Pairs of 2-count reports with an empty poll between, among single
        // counts, would read 4000 Hz
        let mut d = StutterDetector::default();
        let mut poll = 0;
        for i in 0..8000 {
            let (dx, polls) = if i % 10 < 3 { (2, 2) } else { (1, 1) };
            d.feed(poll as f64 * 0.000125, dx, 0);
            poll += polls;
        }
        assert_eq!(d.polling_hz(), None);
        for _ in 0..28_000 {
            d.feed(poll as f64 * 0.000125, 5, 0);
            poll += 1;
        }
        assert!((d.polling_hz().unwrap() - 8000.0).abs() < 50.0);
        assert!(d.recent_stutters().next().is_none());
        assert_eq!(d.rating(), StutterRating::Excellent);
    }

    #[test]
    fn severe_dropouts_are_classified_severe() {
        let drop = |t: f64| t > 0.1 && (t % 1.0) < 0.012;
        let reports = simulate(1000.0, vec![circles(4.0, 600.0, 1.0)], drop, 0.0);
        let d = run(&reports, 2.0);
        assert_eq!(d.stutter_count(), 3);
        assert_eq!(d.severity_counts(), (0, 0, 3));
    }

    #[test]
    fn each_interval_is_judged_once_however_it_is_fed() {
        let drop = |t: f64| t > 0.1 && (t % 0.25) < 0.005;
        let reports = simulate(1000.0, vec![circles(3.0, 600.0, 1.0)], drop, 0.0);
        let all = run(&reports, 2.0);
        // Feed in GUI-frame-sized chunks and query the totals in between
        let mut chunked = StutterDetector::new(2.0);
        for frame in reports.chunks(16) {
            for &(t, dx, dy) in frame {
                chunked.feed(t, dx, dy);
            }
            let _ = (chunked.stutter_count(), chunked.rating());
        }
        assert_eq!(all.stutter_count(), 11);
        assert_eq!(chunked.stutter_count(), all.stutter_count());
        assert_eq!(chunked.judged(), all.judged());
        assert_eq!(all.recent_stutters().count(), 11);
    }

    #[test]
    fn idle_gaps_do_not_poison_the_baseline() {
        let reports = simulate(
            1000.0,
            vec![
                circles(1.0, 600.0, 1.0),
                pause(2.0),
                circles(1.0, 600.0, 1.0),
                pause(5.0),
                circles(1.0, 600.0, 1.0),
            ],
            no_drops,
            0.0,
        );
        let d = run(&reports, 2.0);
        assert_eq!(d.stutter_count(), 0);
        assert!((d.median_interval_ms().unwrap() - 1.0).abs() < 1e-6);
        assert!(d.judged_max_ms().unwrap() < 1.5);
    }

    #[test]
    fn stutters_before_the_baseline_exists_are_still_judged() {
        // Dropout 20 ms into the session, long before 50 fast intervals exist
        let drop = |t: f64| (0.02..0.026).contains(&t);
        let reports = simulate(1000.0, vec![circles(1.0, 600.0, 1.0)], drop, 0.0);
        let mut d = StutterDetector::new(2.0);
        for &(t, dx, dy) in reports.iter().take(30) {
            d.feed(t, dx, dy);
        }
        assert_eq!(d.judged(), 0);
        assert!(d.pending() > 0);
        assert!(d.threshold_ms().is_none());
        for &(t, dx, dy) in reports.iter().skip(30) {
            d.feed(t, dx, dy);
        }
        assert_eq!(d.stutter_count(), 1);
        assert_eq!(d.pending(), 0);
    }

    #[test]
    fn threshold_has_an_absolute_floor_at_high_rates() {
        assert_eq!(stutter_threshold_ms(0.125, 2.0), MIN_STUTTER_GAP_MS);
        assert_eq!(stutter_threshold_ms(1.0, 2.0), MIN_STUTTER_GAP_MS);
        assert_eq!(stutter_threshold_ms(1.0, 3.0), 3.0);
        assert_eq!(stutter_threshold_ms(8.0, 2.0), 16.0);
    }

    #[test]
    fn rating_needs_enough_fast_movement() {
        // 5 ms late reports, as many as given
        let late = |secs: f64, n: usize| rate_stutters(secs, n, n, n as f64 * 0.5 / secs);
        assert_eq!(late(0.1, 0), StutterRating::Inconclusive);
        assert_eq!(late(2.9, 4), StutterRating::Inconclusive);
        assert_eq!(late(1.0, 5), StutterRating::Fair);
        assert_eq!(late(2.0, 7), StutterRating::Poor);
        assert_eq!(late(10.0, 0), StutterRating::Excellent);
        assert_eq!(late(10.0, 1), StutterRating::Good);
        assert_eq!(late(10.0, 10), StutterRating::Fair);
        assert_eq!(late(10.0, 40), StutterRating::Poor);
    }

    #[test]
    fn rating_goes_by_the_time_lost_when_no_report_is_late_enough_to_notice() {
        // A wireless link resending a few reports a second: each comes two
        // polls late, a fraction of a percent of the time
        assert_eq!(rate_stutters(10.0, 40, 0, 0.8), StutterRating::Good);
        assert_eq!(rate_stutters(10.0, 100, 0, 2.0), StutterRating::Fair);
        assert_eq!(rate_stutters(10.0, 400, 0, 8.0), StutterRating::Poor);
        // One long hitch in a short run is not a tenth of a longer one
        assert_eq!(rate_stutters(0.5, 5, 5, 5.0), StutterRating::Fair);
    }

    #[test]
    fn zero_motion_and_out_of_order_reports_are_ignored() {
        let mut d = StutterDetector::new(2.0);
        assert_eq!(d.feed(0.0, 0, 0), None);
        assert_eq!(d.feed(0.001, 3, 0), None);
        assert_eq!(d.feed(0.0005, 3, 0), None);
        assert_eq!(d.reports(), 2);
        assert_eq!(d.judged_mean_ms(), None);
    }
}
