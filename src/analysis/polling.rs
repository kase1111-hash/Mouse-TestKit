//! Polling rate statistics
//!
//! Tracks min/max/avg polling rate from a stream of Hz samples, and estimates
//! the polling rate from inter-report intervals.
//!
//! A mouse only sends a report when at least one count has accumulated, so
//! while the hand moves slowly (or turns around) it legitimately skips polls
//! and the gaps between reports say nothing about the polling rate. Only
//! intervals between two *saturated* reports moving the same way (see
//! [`is_saturated_pair`]) are known to be at the poll rate;
//! [`fast_intervals`] extracts them and [`read_rate`] turns them into a
//! reading.
//!
//! The median of those intervals is the poll period. (With a slow radio link
//! behind a USB receiver it is only near it: see [`without_frame_steps`].)
//! It hides polls that brought nothing (until half of them do), so a reading
//! also counts the reports that really arrive, and tells a mouse that makes
//! fewer reports than the computer asks for from one whose reports get lost
//! (see [`Shortfall`]).
//!
//! A Bluetooth mouse can deliver two or more reports at once, one connection
//! event apart (see [`batched_delivery`]); its rate and steadiness are then
//! judged per delivery, not per report.

/// Standard USB/wireless mouse report rates, used to label a measurement.
pub const NOMINAL_RATES_HZ: [u32; 8] = [125, 250, 500, 1000, 2000, 4000, 8000, 16000];

/// Intervals longer than this are treated as the user pausing, not as a poll.
pub const MAX_POLL_INTERVAL_MS: f64 = 100.0;

/// Fast-movement intervals needed in a window of reports before a rate is
/// published from it ([`window_hz`]). Their median is not moved by a few late
/// reports, and even at 125 Hz this is only 160 ms of fast movement.
pub const MIN_FAST_INTERVALS: usize = 20;

/// ... and how long (ms) they must last together. At 8 kHz twenty reports
/// take 2.5 ms, and a computer that reads them 0.3 ms late in between makes
/// any rate of them.
const MIN_WINDOW_MS: f64 = 100.0;

/// The slowest rate a USB mouse runs at is 125 Hz; this leaves room for
/// timing error. Below it a mouse is on a low-energy wireless link (Bluetooth,
/// or a receiver that works like it), where one report per 7.5-15 ms
/// connection interval (67-133 Hz) is normal, or is a USB mouse set to a low
/// rate. No USB rate is named for such a reading, nor for one
/// well above a USB rate, such as 133 Hz (see [`usb_nominal_rate`]).
pub const USB_MIN_POLLING_HZ: u32 = 110;

/// Fewer reports than a 60 Hz screen shows frames: the pointer moves in
/// visible steps whatever the connection. A healthy Bluetooth link (15 ms at
/// most, 67 Hz) stays above it.
pub const CHOPPY_POLLING_HZ: u32 = 60;

/// Counts a report must carry on its larger axis to prove the mouse had a
/// report ready at every poll.
///
/// The sensor keeps the fractional remainder of its motion and reports once a
/// whole count has built up. Below one count per poll that is always exactly
/// one count on the larger axis, with skipped polls before it. Two or more
/// counts in one report can only appear when the hand moves at least about one
/// count per poll (or counts piled up during a real delay), so an interval
/// between two such reports should equal the poll interval.
pub const MIN_SATURATED_COUNTS: i32 = 2;

/// Whether a motion report shows the hand moving fast enough that the mouse
/// reports at every poll (see [`MIN_SATURATED_COUNTS`]).
pub fn is_saturated_report(dx: i32, dy: i32) -> bool {
    dx.saturating_abs().max(dy.saturating_abs()) >= MIN_SATURATED_COUNTS
}

/// Whether the interval between two consecutive motion reports must be at the
/// poll rate: both are saturated and they point the same way (less than 90
/// degrees apart).
///
/// The direction check matters at reversals: a hand turning around inside
/// one poll period moves out and back, the counts cancel and the mouse
/// rightly sends nothing for that poll even though the reports on either
/// side are large. At 125-500 Hz this happens on almost every reversal.
pub fn is_saturated_pair(prev: (i32, i32), next: (i32, i32)) -> bool {
    let dot = prev.0 as i64 * next.0 as i64 + prev.1 as i64 * next.1 as i64;
    is_saturated_report(prev.0, prev.1) && is_saturated_report(next.0, next.1) && dot > 0
}

/// Intervals (ms) between consecutive motion reports that form a saturated
/// pair (see [`is_saturated_pair`]).
///
/// `reports` are `(time_ms, dx, dy)` in arrival order; reports without motion
/// are skipped. Intervals that are non-positive or longer than
/// [`MAX_POLL_INTERVAL_MS`] (the hand stopped or was lifted) are dropped.
pub fn saturated_intervals_ms(reports: &[(f64, i32, i32)]) -> Vec<f64> {
    fast_intervals(reports).0.iter().map(|i| i.ms).collect()
}

/// The interval between two consecutive reports of a saturated pair (see
/// [`is_saturated_pair`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FastInterval {
    pub ms: f64,
    /// Counts in the report that ended it.
    pub size: f64,
    /// Whether it began with the report that ended the interval before it in
    /// the list, so that the two reports can be compared.
    pub follows: bool,
}

/// The intervals of [`saturated_intervals_ms`] with the size of their
/// reports, and the intervals (ms) between all consecutive motion reports up
/// to [`MAX_POLL_INTERVAL_MS`], fast or not (see [`read_rate`]).
pub fn fast_intervals(reports: &[(f64, i32, i32)]) -> (Vec<FastInterval>, Vec<f64>) {
    let (mut fast, mut all) = (Vec::new(), Vec::new());
    let mut prev: Option<(f64, i32, i32)> = None;
    let mut follows = false;
    for &(t, dx, dy) in reports {
        if dx == 0 && dy == 0 {
            continue;
        }
        if let Some((prev_t, pdx, pdy)) = prev {
            let ms = t - prev_t;
            let timed = ms > 0.0 && ms <= MAX_POLL_INTERVAL_MS;
            let saturated = timed && is_saturated_pair((pdx, pdy), (dx, dy));
            if timed {
                all.push(ms);
            }
            if saturated {
                fast.push(FastInterval {
                    ms,
                    size: (dx as f64).hypot(dy as f64),
                    follows,
                });
            }
            follows = saturated;
        }
        prev = Some((t, dx, dy));
    }
    (fast, all)
}

/// Running statistics for polling rate measurements.
pub struct PollingStats {
    pub current_hz: u32,
    pub min_hz: u32,
    pub max_hz: u32,
    pub avg_hz: f64,
    pub samples: u32,
}

impl PollingStats {
    pub fn new() -> Self {
        Self {
            current_hz: 0,
            min_hz: u32::MAX,
            max_hz: 0,
            avg_hz: 0.0,
            samples: 0,
        }
    }

    pub fn update(&mut self, hz: u32) {
        if hz == 0 {
            return;
        }
        self.current_hz = hz;
        self.min_hz = self.min_hz.min(hz);
        self.max_hz = self.max_hz.max(hz);
        self.samples += 1;
        self.avg_hz = (self.avg_hz * (self.samples - 1) as f64 + hz as f64) / self.samples as f64;
    }
}

impl Default for PollingStats {
    fn default() -> Self {
        Self::new()
    }
}

/// Median of a slice (the slice is sorted in place). `None` for empty input.
pub fn median_in_place(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        Some((values[mid - 1] + values[mid]) / 2.0)
    } else {
        Some(values[mid])
    }
}

/// Estimate the polling rate in Hz from inter-report intervals (milliseconds).
///
/// Uses the median interval, which is robust against the mouse briefly
/// stopping (long gaps) and against an occasional missed report. Intervals
/// that are non-positive or longer than [`MAX_POLL_INTERVAL_MS`] are ignored.
/// Returns `None` when fewer than `min_samples` usable intervals remain.
pub fn estimate_hz(intervals_ms: &[f64], min_samples: usize) -> Option<u32> {
    let mut usable: Vec<f64> = intervals_ms
        .iter()
        .copied()
        .filter(|&i| i > 0.0 && i <= MAX_POLL_INTERVAL_MS)
        .collect();
    if usable.len() < min_samples.max(1) {
        return None;
    }
    let median = median_in_place(&mut usable)?;
    if median <= 0.0 {
        return None;
    }
    Some((1000.0 / median).round() as u32)
}

/// Reading of a window of motion reports `(time_ms, dx, dy)`, from its
/// fast-movement intervals only (see [`read_rate`]), or `None` when the hand
/// moved too slowly to show the rate, or fast for less than
/// [`MIN_WINDOW_MS`].
pub fn window_reading(reports: &[(f64, i32, i32)]) -> Option<Reading> {
    let (fast, all) = fast_intervals(reports);
    if fast.iter().map(|i| i.ms).sum::<f64>() < MIN_WINDOW_MS {
        return None;
    }
    read_rate(&fast, &all, MIN_FAST_INTERVALS)
}

/// The poll rate (Hz) of [`window_reading`].
pub fn window_hz(reports: &[(f64, i32, i32)]) -> Option<u32> {
    window_reading(reports).map(|r| r.poll_hz())
}

/// How often reports come during fast movement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    /// Typical interval (ms) between reports, or between deliveries when they
    /// arrive batched: the poll period.
    pub period_ms: f64,
    pub batching: Option<Batching>,
    /// Reports (or deliveries) a second that really arrived. `None` when the
    /// typical report holds fewer than [`MIN_DELIVERED_COUNTS`]: the hand
    /// may then have had nothing to report at some polls.
    pub delivered_hz: Option<f64>,
    /// Why some intervals are longer than others.
    pub shortfall: Shortfall,
    /// Every report arrives, but the computer hands them over in groups (see
    /// [`stamped_together`]): the period is the average, and single
    /// intervals say nothing about how steadily the mouse reports.
    pub in_groups: bool,
}

/// Fewest counts in the typical fast report from which the delivered rate is
/// taken. At one or two counts a poll a healthy mouse skips polls.
pub const MIN_DELIVERED_COUNTS: f64 = 3.0;

/// Said with a clean result when no reading had that many.
pub const LOSS_NOT_CHECKED: &str = "The reports held too few counts to tell whether some get lost on the way. To check that too, raise the mouse's DPI to 1600 or more for the test, or move faster.";

/// The delivered rate is given in place of the poll rate when the two are
/// further apart than this share of the poll rate. A few reports resent on
/// an ordinary wireless link stay well inside it.
const DELIVERED_DIFFERS: f64 = 0.1;

impl Reading {
    /// Poll rate (Hz): one report per median interval.
    pub fn poll_hz(&self) -> u32 {
        (1000.0 / self.period_ms).round() as u32
    }

    /// The delivered rate, when it is not about the same as the poll rate.
    pub fn delivered_apart(&self) -> Option<f64> {
        self.delivered_hz
            .filter(|&d| delivered_differs(1000.0 / self.period_ms, d, self.shortfall))
    }
}

/// Whether a delivered rate is worth telling apart from the poll rate, or
/// from the rate the shortfall shows the mouse is really asked at: with half
/// the reports lost the typical interval is two polls long.
pub fn delivered_differs(poll_hz: f64, delivered_hz: f64, shortfall: Shortfall) -> bool {
    let differs = |hz: f64| (delivered_hz - hz).abs() > DELIVERED_DIFFERS * hz;
    differs(poll_hz) || shortfall.port_hz().is_some_and(differs)
}

/// Why fewer reports arrive than the computer asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shortfall {
    /// The mouse makes its reports on its own, slower clock: some polls find
    /// none, and every report carries one of the mouse's periods whether it
    /// waited one poll or two. `port_hz` is the rate it is asked at, `None`
    /// when the time stamps are too uneven to show it. The user is told that
    /// this is no fault, so it is only named when nothing speaks against it.
    OwnPace { port_hz: Option<f64> },
    /// Reports are lost or held up: the one after a longer interval carries
    /// the movement of the polls that brought nothing. `port_hz` as above.
    Loss { port_hz: f64 },
    /// Neither shows clearly (or there is no shortfall).
    Unclear,
}

/// Reports that arrive at no more than this share of the poll rate, the rest
/// lost or late, are a fault even when the intervals look steady (a poll at
/// 8 kHz is well under the jitter of the clock).
const MAX_LOSSY_SHARE: f64 = 0.8;

impl Shortfall {
    /// The rate (Hz) the mouse is asked at, where the reports show it.
    pub fn port_hz(self) -> Option<f64> {
        match self {
            Shortfall::OwnPace { port_hz } => port_hz,
            Shortfall::Loss { port_hz } => Some(port_hz),
            Shortfall::Unclear => None,
        }
    }

    /// Whether so many reports are lost or held up, `delivered_hz` a second
    /// arriving, that it is a fault. Every test uses this rule.
    pub fn is_fault(self, delivered_hz: f64) -> bool {
        matches!(self, Shortfall::Loss { port_hz } if delivered_hz <= MAX_LOSSY_SHARE * port_hz)
    }
}

/// Two intervals at least this far apart in length show whether the counts
/// follow the interval.
const UNEVEN_INTERVALS: f64 = 1.5;

/// A mouse with a clock of its own leaves two polls between reports, and a
/// computer that reads them late makes it seem a little longer. Longer than
/// this many polls, nothing came.
const LONGEST_CLOCK_POLLS: f64 = 3.5;

/// Fewest such pairs [`shortfall`] is judged on.
const MIN_UNEVEN_PAIRS: usize = 8;

/// No cause is looked for while the average interval is within this share of
/// the median one: next to nothing is missing.
const NO_SHORTFALL: f64 = 0.05;

/// No USB port asks more often than every 0.125 ms, and slightly uneven time
/// stamps leave an interval of one poll above this (ms). Shorter ones are
/// between reports that were handed over, or stamped, together.
const SHORTEST_POLL_MS: f64 = 0.1;

/// The typical interval is no longer than this many polls, however many
/// reports get lost: with five in six gone it is four.
const LONGEST_TYPICAL_POLLS: f64 = 6.0;

/// Counts after an interval grow with its length to at least this power when
/// a report was late or resent, whatever the speed of the hand.
const HELD_BACK_EXPONENT: f64 = 0.35;

/// The power by which the counts of neighbouring reports follow the lengths
/// of their intervals; `None` with too few uneven pairs to tell.
fn counts_follow_interval(intervals: &[FastInterval]) -> Option<f64> {
    let mut exponents: Vec<f64> = intervals
        .windows(2)
        .filter(|w| w[1].follows)
        .filter_map(|w| {
            let ratio = w[1].ms / w[0].ms;
            (ratio >= UNEVEN_INTERVALS || ratio <= 1.0 / UNEVEN_INTERVALS)
                .then(|| (w[1].size / w[0].size).ln() / ratio.ln())
        })
        .collect();
    if exponents.len() < MIN_UNEVEN_PAIRS {
        return None;
    }
    median_in_place(&mut exponents)
}

/// Reports in a row whose intervals are added up by [`missing_share`], and
/// how many to compare with.
const FEW_REPORTS: usize = 8;
const MANY_REPORTS: usize = 32;

/// Fewest sums over [`MANY_REPORTS`] to go by.
const MIN_SUMS: usize = 100;

/// Roughly the share of the reports that go missing at random, from how
/// much the time a number of reports take varies; `None` with too few
/// intervals to tell.
///
/// Every lost report adds a poll, so the variance of that time grows with
/// the number of reports: by `share * mean^2` for each. Stamped late, a
/// report makes one interval longer and the next one shorter, and a slower
/// clock is steady: many reports then vary no more than a few do, whatever
/// the single intervals look like. More than 1 is no random loss, but
/// reports held up a whole group at a time.
fn missing_share(intervals: &[FastInterval]) -> Option<f64> {
    let variance = |reports: usize| {
        let mut sums: Vec<f64> = intervals
            .chunk_by(|_, next| next.follows)
            .flat_map(|run| run.windows(reports).step_by(FEW_REPORTS))
            .map(|w| w.iter().map(|i| i.ms).sum())
            .collect();
        if sums.len() < MIN_SUMS {
            return None;
        }
        // The middle two thirds: a few late reports do not count
        sums.sort_by(f64::total_cmp);
        let at = |share: f64| sums[(share * sums.len() as f64) as usize];
        Some(((at(0.84) - at(0.16)) / 2.0).powi(2))
    };
    let mean = intervals.iter().map(|i| i.ms).sum::<f64>() / intervals.len().max(1) as f64;
    let added = variance(MANY_REPORTS)? - variance(FEW_REPORTS)?;
    Some(added / (MANY_REPORTS - FEW_REPORTS) as f64 / (mean * mean))
}

/// A smaller [`missing_share`] than this is no loss, only uneven stamps or
/// a clock of the mouse's own.
const MIN_MISSING: f64 = 0.05;

/// Each interval is a whole number of polls, unless more than this share of
/// them are further than a quarter of a poll away from one (half of them
/// are when the stamps say nothing).
const MAX_OFF_POLL: f64 = 0.2;

/// Between these shares, half or more of the reports are missing, so that
/// the rest arrive at the next lower USB rate.
const HALF_MISSING: std::ops::Range<f64> = 0.3..1.0;

/// The rate (Hz) a port is asked at that reads as `hz` while `delivered_hz`
/// reports a second arrive. Over 1 kHz a poll is so short that uneven stamps
/// blur it, but a USB port has only these rates, and no more reports arrive
/// than it asks for.
fn port_rate(hz: f64, delivered_hz: f64) -> f64 {
    let apart = |rate: f64| (hz / rate).ln().abs();
    if hz < 1000.0 * (1.0 + MAX_ABOVE_NOMINAL) {
        return hz;
    }
    [1000.0, 2000.0, 4000.0, 8000.0]
        .into_iter()
        .filter(|&rate| rate >= delivered_hz)
        .min_by(|&a, &b| apart(a).total_cmp(&apart(b)))
        .unwrap_or(hz)
}

/// The shortest interval (ms) between Bluetooth connection events.
const SHORTEST_CONNECTION_MS: f64 = 7.5;

/// Whether something can ask a mouse for reports at `hz`: a USB port, or a
/// Bluetooth connection.
fn can_be_asked_at(hz: f64) -> bool {
    let bluetooth = hz <= 1000.0 / SHORTEST_CONNECTION_MS * (1.0 + MAX_ABOVE_NOMINAL);
    bluetooth || usb_nominal_rate(hz).is_some()
}

/// Whether the median of `period_ms` is two polls long, because about half
/// the reports are missing at random. A good many intervals are then half as
/// long, and next to none lie in between, as they do with late time stamps.
/// A clock of the mouse's own at half the port's rate that wobbles across a
/// poll does the same, but only lost reports leave three polls in a row
/// empty, one time in eight.
fn median_is_two_polls(intervals: &[FastInterval], period_ms: f64) -> bool {
    let count = |from: f64, to: f64| {
        let within = |i: &&FastInterval| (from * period_ms..to * period_ms).contains(&i.ms);
        intervals.iter().filter(within).count()
    };
    let half = count(0.4, 0.6);
    half * 10 >= intervals.len()
        && count(0.6, 0.85) * 4 <= half
        && count(LONGEST_CLOCK_POLLS / 2.0, f64::MAX) * 20 >= intervals.len()
}

/// Tell a mouse at its own pace from a link that loses reports, from
/// intervals of fast movement (per delivery when batched, see
/// [`per_delivery`]) and their median.
///
/// Neighbouring reports are compared, so the speed of the hand cancels out:
/// the counts after a two-poll interval are twice those after a one-poll
/// interval when a report was late, and the same when the mouse simply had
/// none ready. As an exponent (counts ~ interval^x) that is 1 and 0. At
/// 8 kHz, with a few sensor frames to a poll, late reports still give 0.4
/// and up. A link that loses the movement too also gives 0, but it loses
/// reports at random, two in a row now and then; a clock never does. Nor
/// does a clock leave the long gaps of a link that drops out: those are few,
/// but take up much of the time.
fn shortfall(intervals: &[FastInterval], period_ms: f64) -> Shortfall {
    let n = intervals.len().max(1) as f64;
    let mean = intervals.iter().map(|i| i.ms).sum::<f64>() / n;
    if (mean / period_ms - 1.0).abs() < NO_SHORTFALL && !median_is_two_polls(intervals, period_ms) {
        return Shortfall::Unclear;
    }
    let Some(exponent) = counts_follow_interval(intervals) else {
        return Shortfall::Unclear;
    };
    // The middle of the intervals of one poll. When most polls bring nothing
    // the median is two polls long, and the shorter intervals still show
    // one. Otherwise the longer ones pull the median up, and are left out.
    // Far shorter ones are between reports that came together.
    let shortest = SHORTEST_POLL_MS.max(period_ms / LONGEST_TYPICAL_POLLS);
    let middle_below = |limit: f64, fewest: f64| {
        let mut ms: Vec<f64> = intervals
            .iter()
            .map(|i| i.ms)
            .filter(|ms| (shortest..limit).contains(ms))
            .collect();
        median_in_place(&mut ms).filter(|_| ms.len() as f64 >= fewest)
    };
    let short = middle_below(0.75 * period_ms, 0.1 * n);
    let one_poll = middle_below(1.5 * period_ms, 1.0).unwrap_or(period_ms);
    let fits = |ms: f64| usb_nominal_rate(1000.0 / ms).is_some();
    let poll = match short {
        // Unevenly stamped, the shorter ones are only the early half of one
        // poll: a rate that no USB port has gives way to one that some have,
        // unless they are so much shorter that the others are two polls long
        Some(short) if fits(short) || !fits(one_poll) || one_poll > 1.7 * short => short,
        _ => one_poll,
    };
    let poll = without_frame_steps(intervals, poll);
    // Lost at random, this share of the intervals would be over two polls
    let empty_polls = (1.0 - poll / mean).max(0.0);
    let at_random = empty_polls * empty_polls;
    let share = |f: &dyn Fn(f64) -> bool| intervals.iter().filter(|i| f(i.ms)).count() as f64 / n;
    let long = share(&|ms| ms > 2.5 * poll);
    // Reports handed over together were held up on the way
    let together = share(&|ms| ms < 0.4 * poll);
    let held_back = exponent > HELD_BACK_EXPONENT;
    // Stamped so late that single intervals are no longer a number of polls,
    // a steady clock looks like that too
    let off_poll = |ms: f64| (ms / poll - (ms / poll).round()).abs() > 0.25;
    let blurred = share(&off_poll) > MAX_OFF_POLL;
    // So does one at about half the port's rate that wobbles across a poll
    let half_rate = period_ms > 1.5 * poll;
    let missing = || missing_share(intervals).is_none_or(|share| share >= MIN_MISSING);
    if (held_back || long > 0.7 * at_random) && (!(blurred || half_rate) || missing()) {
        return Shortfall::Loss {
            port_hz: port_rate(1000.0 / poll, 1000.0 / mean),
        };
    }
    if held_back || long > 0.35 * at_random || together > MIN_TOGETHER {
        return Shortfall::Unclear;
    }
    // Without the long gaps, is there still a shortfall?
    let (ordinary, gaps): (Vec<f64>, Vec<f64>) = intervals
        .iter()
        .map(|i| i.ms)
        .partition(|&ms| ms <= LONGEST_CLOCK_POLLS * poll);
    let usual = ordinary.iter().sum::<f64>() / ordinary.len().max(1) as f64;
    if gaps.iter().sum::<f64>() > NO_SHORTFALL * mean * n
        || (usual / period_ms - 1.0).abs() < NO_SHORTFALL
    {
        return Shortfall::Unclear;
    }
    // Its intervals are k or k + 1 polls long: the difference is one poll
    let (mut upper, mut lower): (Vec<f64>, Vec<f64>) =
        ordinary.into_iter().partition(|&ms| ms > usual);
    let port_hz = match (median_in_place(&mut upper), median_in_place(&mut lower)) {
        (Some(upper), Some(lower)) => port_rate(1000.0 / (upper - lower), 1000.0 / mean),
        _ => return Shortfall::Unclear,
    };
    let off_port = |ms: f64| {
        let polls = ms * port_hz / 1000.0;
        (polls - polls.round()).abs() > 0.25
    };
    let possible = port_hz * mean >= 1000.0 && can_be_asked_at(port_hz);
    if possible && share(&off_port) <= MAX_OFF_POLL {
        return Shortfall::OwnPace {
            port_hz: Some(port_hz),
        };
    }
    // Read so late that the port's rate does not show, a steady clock still
    // does. Under that rate it matters what kind of mouse it is
    let healthy = 1000.0 / mean >= f64::from(USB_MIN_POLLING_HZ);
    match missing_share(intervals) {
        Some(share) if healthy && share < MIN_MISSING => Shortfall::OwnPace { port_hz: None },
        _ => Shortfall::Unclear,
    }
}

/// Intervals between deliveries (see [`event_intervals_ms`]), each with the
/// counts of the whole delivery that ended it.
pub fn per_delivery(intervals: &[FastInterval]) -> Vec<FastInterval> {
    let mut out: Vec<FastInterval> = Vec::new();
    let mut within = 0.0;
    let mut follows = false;
    for i in intervals {
        within += i.ms;
        follows &= i.follows;
        if i.ms > BATCH_GAP_MS {
            out.push(FastInterval {
                ms: within,
                size: i.size,
                follows,
            });
            within = 0.0;
            follows = true;
        } else if let Some(delivery) = out.last_mut() {
            delivery.size += i.size;
        }
    }
    out
}

/// The median fast interval is the poll period only if the other intervals
/// are not clearly shorter: a mouse cannot report faster than it is polled.
/// At about one count a poll the sensor's frames can fall so that reports
/// go 2 counts, nothing, 2 counts. Pairs of 2-count reports are then two
/// polls apart, while most intervals are one: an 8 kHz mouse would read
/// 4000 Hz.
const MIN_ALL_TO_FAST: f64 = 0.75;

/// The average interval (ms) of [`MANY_REPORTS`] reports in a row in the
/// typical stretch of `all_ms`: no shorter than a poll, however unevenly the
/// computer reads them.
fn sustained_ms(all_ms: &[f64]) -> Option<f64> {
    let reports = MANY_REPORTS.min(all_ms.len()).max(1);
    let mut sums: Vec<f64> = all_ms
        .windows(reports)
        .step_by(FEW_REPORTS)
        .map(|w| w.iter().sum())
        .collect();
    Some(median_in_place(&mut sums)? / reports as f64)
}

/// Whether reports arrive in clumps, too few so far to tell whether those
/// are the deliveries of a Bluetooth mouse: most of the time passes in a
/// handful of long intervals while the median is a gap inside a clump, which
/// is no poll period.
fn undecided_clumps(intervals_ms: &[f64]) -> bool {
    let long: Vec<f64> = intervals_ms
        .iter()
        .copied()
        .filter(|&ms| ms >= MIN_EVENT_PERIOD_MS)
        .collect();
    long.len() <= MIN_REGULAR_DELIVERIES
        && 2 * long.len() < intervals_ms.len()
        && 2.0 * long.iter().sum::<f64>() > intervals_ms.iter().sum::<f64>()
}

/// Whether most of the time passes in intervals longer than
/// [`BATCH_GAP_MS`]. A Bluetooth mouse spends its time between deliveries.
/// One polled at 1 kHz or more spends it in the short intervals, and its few
/// long ones are late reports, not deliveries.
fn waits_for_deliveries(intervals_ms: impl Iterator<Item = f64>) -> bool {
    let (mut waiting, mut all) = (0.0, 0.0);
    for ms in intervals_ms {
        all += ms;
        waiting += if ms > BATCH_GAP_MS { ms } else { 0.0 };
    }
    2.0 * waiting >= all
}

/// The intervals without the reports a Bluetooth mouse made during an
/// outage: they arrive back to back right after it, more than one delivery
/// can hold, and say nothing about how steadily reports arrive.
pub fn without_catch_up(intervals: &[FastInterval]) -> Vec<FastInterval> {
    if !waits_for_deliveries(intervals.iter().map(|i| i.ms)) {
        return intervals.to_vec();
    }
    let mut periods: Vec<f64> = per_delivery(intervals).iter().map(|i| i.ms).collect();
    let Some(period_ms) = median_in_place(&mut periods).filter(|&ms| ms >= MIN_EVENT_PERIOD_MS)
    else {
        return intervals.to_vec();
    };
    let mut out = Vec::new();
    for run in intervals.chunk_by(|_, next| next.follows) {
        let held = run.iter().take_while(|i| i.ms <= BATCH_GAP_MS).count();
        let span: f64 = run[..held].iter().map(|i| i.ms).sum();
        let from = if span > MAX_REGULAR_SPAN * period_ms {
            held
        } else {
            0
        };
        out.extend(run[from..].iter().enumerate().map(|(k, i)| FastInterval {
            follows: i.follows && k > 0,
            ..*i
        }));
    }
    out
}

/// Reports are stamped together when more than this share of the intervals
/// are far too short to be a poll.
const MIN_TOGETHER: f64 = 0.05;

/// Whether every report of a USB mouse arrives, but the computer hands them
/// over (or gets round to stamping them) in uneven groups. The typical
/// interval then falls inside a group, or between two, and only the average
/// is the poll period: it fits a USB rate, which the typical one does not,
/// or is the pace of a mouse with a clock of its own, when `full` reports
/// show that none is missing. The counts of each report are those of one
/// poll all the same; where they grow with the interval, reports are missing
/// instead. So they are when half of an 8 kHz mouse's arrive, 4000 a second,
/// unless the typical interval is no poll at all.
fn stamped_together(timed: &[FastInterval], period_ms: f64, mean_hz: f64, full: bool) -> bool {
    let limit = SHORTEST_POLL_MS.min(400.0 / mean_hz);
    let together = timed.iter().filter(|i| i.ms < limit).count();
    let half_missing = || missing_share(timed).is_some_and(|share| HALF_MISSING.contains(&share));
    let own_pace = || full && period_ms < SHORTEST_POLL_MS && none_missing(timed, false);
    (usb_nominal_rate(mean_hz).is_some() || own_pace())
        && together as f64 > MIN_TOGETHER * timed.len() as f64
        && counts_follow_interval(timed).is_none_or(|power| power <= HELD_BACK_EXPONENT)
        && (period_ms < SHORTEST_POLL_MS || !half_missing())
}

/// The period (ms) of reports whose typical interval is `typical_ms`.
///
/// A receiver is asked for reports in the frames of the USB clock, 1 ms
/// apart. One with a radio link that brings a report every 7.5 ms passes them
/// on after 7 or 8 ms, and the median is one of the two or, with uneven time
/// stamps, anything in between: 7.8 ms would read as a 125 Hz mouse. The
/// average of the intervals of one period is right whatever the steps, and
/// for a mouse on the USB clock it is the same as the median. Where periods
/// are short the steps are the periods themselves (see [`shortfall`]).
fn without_frame_steps(intervals: &[FastInterval], typical_ms: f64) -> f64 {
    if typical_ms < MIN_EVENT_PERIOD_MS {
        return typical_ms;
    }
    // Asked only every 4 ms, the same receiver passes them on after 4 or 8 ms
    let wide = LONG_STEP_MS.min(LONG_STEP_SHARE * typical_ms);
    let average = average_within(intervals, typical_ms, wide);
    if is_steady_clock(intervals, typical_ms, wide, average) {
        average
    } else {
        average_within(intervals, typical_ms, WITHIN_A_FRAME_MS)
    }
}

/// An interval this near the typical one (ms) is as long, but for a frame
/// more or less and a report that is stamped a little late. Two periods are
/// further apart, and so are the slots of a Bluetooth link.
const WITHIN_A_FRAME_MS: f64 = 2.5;

/// The same with steps of 4 ms, the longest in which a port asks that are not
/// the period itself, but less than this share of the typical interval. Two
/// rates can be this close: see [`is_steady_clock`].
const LONG_STEP_MS: f64 = 5.5;
const LONG_STEP_SHARE: f64 = 0.65;

/// Average of the intervals (ms) no further than `within` from `typical_ms`.
fn average_within(intervals: &[FastInterval], typical_ms: f64, within: f64) -> f64 {
    let (mut sum, mut n) = (0.0, 0.0);
    for i in intervals {
        if (i.ms - typical_ms).abs() <= within {
            sum += i.ms;
            n += 1.0;
        }
    }
    if n > 0.0 {
        sum / n
    } else {
        typical_ms
    }
}

/// Whether the intervals within `within` of `typical_ms` are one period of
/// `period_ms`, passed on in steps. A step makes one interval longer and a
/// next one shorter, so that a few in a row take as many periods, give or take
/// one step. A rate that goes up and down has several long ones in a row.
fn is_steady_clock(
    intervals: &[FastInterval],
    typical_ms: f64,
    within: f64,
    period_ms: f64,
) -> bool {
    let (mut off, mut n) = (0, 0);
    for w in intervals.windows(REPORTS_IN_A_ROW) {
        let in_a_row = w[1..].iter().all(|i| i.follows);
        if in_a_row && w.iter().all(|i| (i.ms - typical_ms).abs() <= within) {
            let took: f64 = w.iter().map(|i| i.ms).sum();
            off += usize::from((took - w.len() as f64 * period_ms).abs() > LONG_STEP_MS);
            n += 1;
        }
    }
    n >= MIN_ROWS && off * 10 <= n
}

/// Intervals in a row that are added up for it, and the fewest such sums.
const REPORTS_IN_A_ROW: usize = 4;
const MIN_ROWS: usize = 8;

/// Rate reading from fast-movement intervals (see [`fast_intervals`]) and
/// the intervals (ms) between all motion reports of the same stretch, both
/// in arrival order. `None` when there are fewer than `min_intervals`, or
/// they do not show the poll period (yet): the hand moved too slowly (see
/// [`MIN_ALL_TO_FAST`]), too few deliveries have been seen, or the time
/// stamps are too uneven to name a rate that a mouse can have.
pub fn read_rate(fast: &[FastInterval], all_ms: &[f64], min_intervals: usize) -> Option<Reading> {
    let fast = without_catch_up(fast);
    if fast.len() < min_intervals.max(1) {
        return None;
    }
    let ms: Vec<f64> = fast.iter().map(|i| i.ms).collect();
    let batching = batched_delivery(&ms);
    if batching.is_none() && undecided_clumps(&ms) {
        return None;
    }
    let (timed, mut all) = match batching {
        Some(_) => (per_delivery(&fast), event_intervals_ms(all_ms)),
        None => (fast, all_ms.to_vec()),
    };
    let median_ms = median_in_place(&mut timed.iter().map(|i| i.ms).collect::<Vec<_>>())
        .filter(|&ms| ms > 0.0)?;
    let period_ms = without_frame_steps(&timed, median_ms);
    if period_ms >= MIN_EVENT_PERIOD_MS {
        // Catch-ups again, here without the gaps they followed
        all = all
            .chunk_by(|a, b| (*a <= BATCH_GAP_MS) == (*b <= BATCH_GAP_MS))
            .filter(|c| {
                c[0] > BATCH_GAP_MS || c.iter().sum::<f64>() <= MAX_REGULAR_SPAN * period_ms
            })
            .flatten()
            .copied()
            .collect();
    }
    let typical = median_in_place(&mut timed.iter().map(|i| i.size).collect::<Vec<_>>())?;
    let mean_hz = timed.len() as f64 * 1000.0 / timed.iter().map(|i| i.ms).sum::<f64>();
    let full = typical >= MIN_DELIVERED_COUNTS;
    let delivered_hz = full.then_some(mean_hz);
    let sustained = sustained_ms(&all);
    let too_slow = median_in_place(&mut all).is_some_and(|all| all < MIN_ALL_TO_FAST * period_ms);
    let misread = too_slow
        || period_ms < SHORTEST_POLL_MS
        || usb_nominal_rate(mean_hz) != usb_nominal_rate(1000.0 / period_ms);
    if batching.is_none() && misread && stamped_together(&timed, period_ms, mean_hz, full) {
        // Too slow here as well, which the single intervals do not show
        if sustained.is_some_and(|all| all * mean_hz < MIN_ALL_TO_FAST * 1000.0) {
            return None;
        }
        return Some(Reading {
            period_ms: 1000.0 / mean_hz,
            batching,
            delivered_hz,
            shortfall: Shortfall::Unclear,
            // Of a Bluetooth mouse, the connection holds them up
            in_groups: 1000.0 / mean_hz < MIN_EVENT_PERIOD_MS,
        });
    }
    let shortfall = shortfall(&timed, period_ms);
    // Over 1 kHz a mouse can only be asked at a USB rate. With few counts in
    // a report nothing else tells what the rate is.
    let hz = 1000.0 / period_ms;
    let no_usb_rate = hz > 1000.0 * (1.0 + MAX_ABOVE_NOMINAL)
        && usb_nominal_rate(hz).is_none()
        && shortfall == Shortfall::Unclear;
    if too_slow
        || (batching.is_none()
            && (period_ms < SHORTEST_POLL_MS || no_usb_rate && delivered_hz.is_none()))
    {
        return None;
    }
    Some(Reading {
        period_ms,
        batching,
        delivered_hz,
        shortfall,
        in_groups: false,
    })
}

/// Whether next to no report is missing from intervals of fast movement
/// (see [`missing_share`]), however uneven they are: then the reports are
/// only passed on late, which is the computer's doing.
pub fn none_missing(intervals: &[FastInterval], batched: bool) -> bool {
    let share = if batched {
        missing_share(&per_delivery(intervals))
    } else {
        missing_share(intervals)
    };
    share.is_some_and(|share| share < MIN_MISSING)
}

/// The share of the readings that has to show the mouse's own pace before
/// a run is said to be at it.
const OWN_PACE_AGREES: f64 = 0.8;

/// The middle one of `values`: one of them, never the average of two.
fn middle(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

/// The readings of one run of a monitor that has to say how many reports
/// really arrive, and why fewer than asked for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeliveredStats {
    delivered_sum: f64,
    delivered: u32,
    causes: Vec<Shortfall>,
}

impl DeliveredStats {
    pub fn update(&mut self, reading: &Reading) {
        if let Some(hz) = reading.delivered_hz {
            self.delivered_sum += hz;
            self.delivered += 1;
            self.causes.push(reading.shortfall);
        }
    }

    /// Average of the delivered rates (Hz), if any reading had one.
    pub fn avg_hz(&self) -> Option<f64> {
        (self.delivered > 0).then_some(self.delivered_sum / self.delivered as f64)
    }

    /// ... when it is not about the same as a poll rate of `poll_hz` (see
    /// [`delivered_differs`]).
    pub fn apart_from(&self, poll_hz: f64) -> Option<f64> {
        self.avg_hz()
            .filter(|&d| delivered_differs(poll_hz, d, self.shortfall()))
    }

    /// What most of the readings that show a cause agree on. That the pace
    /// is the mouse's own, and no fault, takes next to all of them.
    pub fn shortfall(&self) -> Shortfall {
        let (mut own, mut loss) = (Vec::new(), Vec::new());
        for cause in &self.causes {
            match *cause {
                Shortfall::OwnPace { port_hz } => own.push(port_hz),
                Shortfall::Loss { port_hz } => loss.push(port_hz),
                Shortfall::Unclear => {}
            }
        }
        let all = self.causes.len();
        if own.len() > loss.len() {
            if own.len() as f64 >= OWN_PACE_AGREES * all as f64 {
                let ports: Vec<f64> = own.iter().copied().flatten().collect();
                let agree = |hz: f64| {
                    let near = |port: &&f64| (**port / hz - 1.0).abs() < MAX_ABOVE_NOMINAL;
                    let near = ports.iter().filter(near).count() as f64;
                    near >= OWN_PACE_AGREES * own.len() as f64
                };
                let port_hz = middle(ports.clone()).filter(|&hz| agree(hz));
                return Shortfall::OwnPace { port_hz };
            }
            return Shortfall::Unclear;
        }
        if loss.len() * 2 < all {
            return Shortfall::Unclear;
        }
        middle(loss).map_or(Shortfall::Unclear, |port_hz| Shortfall::Loss { port_hz })
    }
}

/// What it means that `delivered_hz` reports a second arrive at a poll rate
/// of `poll_hz`, and what to do; `None` when the two are about the same.
/// `batched`: the rates are deliveries of a Bluetooth mouse.
pub fn delivered_note(
    poll_hz: f64,
    delivered_hz: f64,
    shortfall: Shortfall,
    batched: bool,
) -> Option<String> {
    if !delivered_differs(poll_hz, delivered_hz, shortfall) {
        return None;
    }
    let what = if batched { "deliveries" } else { "reports" };
    // The rate asked for, as people know it when it is a USB one
    let usb = |hz: f64| usb_nominal_rate(hz).filter(|_| !batched);
    let named = |hz: f64| usb(hz).unwrap_or(hz.round() as u32);
    // Under 110 a second is normal over Bluetooth, but not for a USB mouse
    let slow =
        |port: Option<u32>| f64::from(port.map_or(CHOPPY_POLLING_HZ, |_| USB_MIN_POLLING_HZ));
    Some(match shortfall {
        Shortfall::OwnPace { port_hz } => format!(
            "About {:.0} {} a second arrive, steadily{}. The mouse sets this pace itself{}",
            delivered_hz,
            what,
            port_hz.map_or(String::new(), |hz| format!(
                ", while the computer asks {} times a second",
                named(hz)
            )),
            if delivered_hz.round() < slow(port_hz.and_then(usb)) {
                ", and it is slow: charge the mouse and check the polling rate in its software."
            } else if port_hz.is_some_and(|hz| usb(hz).is_none()) {
                "; it is not a fault."
            } else {
                "; it is not a fault. If it is sold as faster, check the rate in its software."
            }
        ),
        Shortfall::Loss { port_hz } => format!(
            "Only about {:.0} of {} {} a second arrive; the movement of the others comes late or not at all. {}",
            delivered_hz,
            named(port_hz),
            what,
            loss_advice(port_hz, batched)
        ),
        Shortfall::Unclear => format!(
            "About {:.0} {} a second arrive, unevenly: most are {:.1} ms apart, which would make {}. Some mice skip reports by themselves; a weak wireless link or a busy USB port does it too. {}",
            delivered_hz,
            what,
            1000.0 / poll_hz,
            named(poll_hz),
            loss_advice(poll_hz, batched)
        ),
    })
}

/// The USB rate of the port, when fewer reports arrive and
/// [`delivered_note`] says so by that name: the mouse is then no Bluetooth
/// one, and its rate needs no other explanation.
pub fn usb_port_rate(shortfall: Shortfall, batched: bool) -> Option<u32> {
    shortfall
        .port_hz()
        .and_then(usb_nominal_rate)
        .filter(|_| !batched)
}

/// What to do about reports that do not arrive at a poll rate of `port_hz`.
pub fn loss_advice(port_hz: f64, batched: bool) -> &'static str {
    // Bluetooth, and a receiver like it, is slower than this. A faster rate
    // that fits no USB one is a USB rate read badly, with that many reports
    // missing
    let bluetooth = port_hz < 1000.0 / MIN_EVENT_PERIOD_MS && usb_nominal_rate(port_hz).is_none();
    if batched || bluetooth {
        "Move the mouse closer to the computer or its receiver and away from other wireless devices, charge it, and re-pair it if this stays."
    } else if port_hz >= 1500.0 {
        "Plug the mouse or its receiver straight into the computer (no hub), keep the receiver close to the mouse and close heavy programs. If it stays, choose a lower polling rate."
    } else {
        "Plug the mouse or its receiver straight into the computer (no hub), keep the receiver close to the mouse, charge the mouse and try another port."
    }
}

/// What to tell the user about a measured poll rate (Hz): that it changed,
/// why fewer reports arrive, why no USB rate fits, or what to do if the mouse
/// should be faster. `batched`: the rates are deliveries of a Bluetooth mouse.
pub fn rate_notes(
    poll_hz: f64,
    delivered: &DeliveredStats,
    batched: bool,
    change: Option<RateChange>,
) -> Vec<String> {
    // The average of two rates is neither
    if let Some(change) = change {
        return vec![change.text()];
    }
    let apart = delivered.apart_from(poll_hz);
    let arriving = apart.unwrap_or(poll_hz);
    let shortfall = delivered.shortfall();
    let mut notes: Vec<String> = apart
        .and_then(|hz| delivered_note(poll_hz, hz, shortfall, batched))
        .into_iter()
        .collect();
    // The note above may already name the USB rate of the port
    let port_named = apart.is_some() && usb_port_rate(shortfall, batched).is_some();
    if (arriving < USB_MIN_POLLING_HZ as f64 && !port_named) || (apart.is_none() && !batched) {
        let hint = || usb_nominal_rate(poll_hz).and_then(low_setting_hint);
        let rate = apart.map_or(poll_hz, |hz| rate_without_loss(hz, shortfall));
        notes.extend(no_usb_rate_note(rate).or_else(hint).map(str::to_string));
    }
    notes
}

/// The rate (Hz) to explain when `arriving_hz` reports a second arrive: the
/// one the mouse is asked at when reports get lost. What is left of them is
/// no pace that is normal for some mice.
pub fn rate_without_loss(arriving_hz: f64, shortfall: Shortfall) -> f64 {
    match shortfall {
        Shortfall::Loss { port_hz } => port_hz,
        _ => arriving_hz,
    }
}

/// Fast movement (ms) and fewest intervals in a stretch of [`RateWatch`]. The
/// rate has to hold for one or two of these to be seen.
const STRETCH_MS: f64 = 400.0;

/// The rate changed when two that held differ by this factor. USB rates are
/// a factor of two apart.
pub const RATE_CHANGED: f64 = 1.5;

/// A stretch at one rate has no more long gaps than this share.
const MAX_STUTTERS: f64 = 0.05;
/// In a stretch at one rate, the average interval, long gaps left out, is
/// within this share of the typical one...
const STEADY_MEAN: f64 = 0.1;

/// ... and this share of the intervals are within a quarter of it, or none
/// are missing (see [`none_missing`]). With half the reports lost at random
/// only a quarter are two polls long.
const STEADY_SHARE: f64 = 0.7;

/// The report rate was one for a while and clearly another for a while.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateChange {
    pub slow_hz: f64,
    pub fast_hz: f64,
}

impl RateChange {
    /// The two rates as people know them, the lower one first.
    pub fn rates(&self) -> [u32; 2] {
        [self.slow_hz, self.fast_hz].map(|hz| usb_nominal_rate(hz).unwrap_or(hz.round() as u32))
    }

    /// What every test says about it.
    pub fn text(&self) -> String {
        let [slow, fast] = self.rates();
        let how = if slow < CHOPPY_POLLING_HZ {
            "in visible steps"
        } else {
            "less smoothly"
        };
        format!(
            "The report rate changed between {} and {} Hz while you moved; at the lower rate the pointer moves {}. Usual causes are power saving, a low battery, a weak wireless link, or mouse software that switches the rate. Charge the mouse, keep its receiver close, turn off power saving and automatic switching in its software, and test again.",
            slow, fast, how
        )
    }
}

/// A stretch of fast movement that [`RateWatch`] has read: the interval (ms)
/// of its reports, if it was one all along.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stretch {
    pub period_ms: Option<f64>,
    pub intervals: usize,
}

/// Watches whether the report rate changes during a run, as when a mouse
/// saves power for a while. One typical interval for the whole run would hide
/// it, or call every report at the lower rate late.
///
/// Fast movement is read in stretches of [`STRETCH_MS`]. The rate changed
/// when two rates [`RATE_CHANGED`] apart each held for two of them. A slow or
/// turning hand and lost reports do not hold a lower rate: their intervals
/// are uneven, or their reports hold next to nothing.
#[derive(Debug, Clone, Default)]
pub struct RateWatch {
    /// The last motion report: (time in ms, dx, dy).
    last: Option<(f64, i32, i32)>,
    follows: bool,
    stretch: Vec<FastInterval>,
    stretch_ms: f64,
    /// The two longest and the two shortest periods (ms) that held.
    longest: Vec<f64>,
    shortest: Vec<f64>,
}

impl RateWatch {
    /// Feed one motion report. Reports must arrive in time order.
    pub fn report(&mut self, t_ms: f64, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        let next = (t_ms, dx, dy);
        let pair = self.last.replace(next).map(|last| [last, next]);
        let follows = std::mem::take(&mut self.follows);
        let fast = pair.and_then(|pair| fast_intervals(&pair).0.first().copied());
        if let Some(interval) = fast {
            self.follows = true;
            self.interval(FastInterval {
                follows,
                ..interval
            });
        }
    }

    /// Reports were lost before the next one: nothing is timed across.
    pub fn break_continuity(&mut self) {
        self.last = None;
        self.follows = false;
    }

    /// Feed one interval of fast movement, instead of the reports. Returns
    /// the stretch when it ends one.
    pub fn interval(&mut self, interval: FastInterval) -> Option<Stretch> {
        self.stretch.push(interval);
        self.stretch_ms += interval.ms;
        if self.stretch_ms < STRETCH_MS || self.stretch.len() < MIN_FAST_INTERVALS {
            return None;
        }
        let stretch = std::mem::take(&mut self.stretch);
        self.stretch_ms = 0.0;
        let held = held_period(&stretch);
        if let Some((period_ms, full)) = held {
            self.shortest.push(period_ms);
            self.shortest.sort_by(f64::total_cmp);
            self.shortest.truncate(2);
            // Reports of one or two counts leave out polls by themselves
            if full {
                self.longest.push(period_ms);
                self.longest.sort_by(|a, b| b.total_cmp(a));
                self.longest.truncate(2);
            }
        }
        Some(Stretch {
            period_ms: held.map(|(period_ms, _)| period_ms),
            intervals: stretch.len(),
        })
    }

    /// Whether the rate changed so far.
    pub fn change(&self) -> Option<RateChange> {
        let (&slow, &fast) = (self.longest.get(1)?, self.shortest.get(1)?);
        (slow >= RATE_CHANGED * fast).then_some(RateChange {
            slow_hz: 1000.0 / slow,
            fast_hz: 1000.0 / fast,
        })
    }
}

/// The interval (ms) at which the reports of a stretch came, if it was the
/// same all along, and whether they hold enough counts to be sure that none
/// was left out for want of movement.
fn held_period(stretch: &[FastInterval]) -> Option<(f64, bool)> {
    let reading = read_rate(stretch, &[], MIN_FAST_INTERVALS)?;
    let n = stretch.len() as f64;
    let period_ms = reading.period_ms;
    // A stutter does not make it another rate. Many long gaps are no
    // stutters: the reports come in groups
    let mut ms: Vec<f64> = stretch.iter().map(|i| i.ms).collect();
    ms.retain(|&ms| ms <= LONGEST_CLOCK_POLLS * period_ms);
    if (ms.len() as f64) < (1.0 - MAX_STUTTERS) * n {
        return None;
    }
    let mean = ms.iter().sum::<f64>() / ms.len() as f64;
    let near = |i: &&FastInterval| (i.ms - period_ms).abs() <= 0.25 * period_ms;
    let even = || stretch.iter().filter(near).count() as f64 >= STEADY_SHARE * n;
    let held = reading.batching.is_none()
        && (mean / period_ms - 1.0).abs() <= STEADY_MEAN
        && (even() || none_missing(stretch, false));
    held.then_some((period_ms, reading.delivered_hz.is_some()))
}

/// Reports that reach the computer this close together (ms) arrived in one
/// delivery. A Bluetooth mouse is served once per connection event; when it
/// has several reports ready it sends them all in that event, back to back,
/// and they arrive well within a millisecond or so of each other.
pub const BATCH_GAP_MS: f64 = 1.5;

/// A whole delivery (first to last report) spans at most this long (ms).
/// Two to four back-to-back Bluetooth packets take about 0.3-0.5 ms each.
/// A 1 kHz USB mouse cannot deliver several reports this close together,
/// since they come one poll (1 ms) apart.
const MAX_BATCH_SPAN_MS: f64 = 2.0;

/// Deliveries at least this far apart (ms) can be Bluetooth connection
/// events: the shortest connection interval Bluetooth LE allows is 7.5 ms
/// (classic Bluetooth mice use similar 10-15 ms intervals).
pub const MIN_EVENT_PERIOD_MS: f64 = 5.0;

/// Delivery is batched when at least this share of fast-movement intervals
/// fall inside a delivery (two reports in every event are half of them; a
/// mouse that makes reports a little faster than its connection events
/// sends two in one event of every few, a tenth or so)...
const MIN_BATCHED_SHARE: f64 = 0.05;

/// ... and at most half the deliveries of several reports come this many
/// delivery periods or more after the one before. A connection event comes
/// on schedule and carries the reports made since the last one. Reports
/// held up on the way (a USB mouse's report reaching the program almost a
/// poll late, with the next one right behind it) arrive together after a
/// gap: a catch-up, the instability batching must not excuse.
const CATCH_UP_PERIODS: f64 = 1.5;

/// ... and a delivery that comes on schedule carries at most this many
/// reports on average, or the deliveries are regular (see
/// [`REGULAR_SHARE`]). A Bluetooth mouse samples at about 125-250 Hz, so
/// even a 15 ms connection event holds no more than about four reports
/// (one after missed events also carries theirs, so it is left out). A USB
/// mouse whose reports stall now and then sends dozens at its poll rate
/// between the stalls.
const MAX_REPORTS_PER_EVENT: f64 = 4.0;

/// More reports per delivery (a Bluetooth mouse saving power on a 30 ms
/// interval, or a gaming one sampling at 500 Hz) are connection events when
/// at least this share of the deliveries come a whole number of delivery
/// periods after the one before, give or take [`REGULAR_WITHIN`] of a
/// period. Connection events come on a clock; a link that stalls does so at
/// uneven times.
const REGULAR_SHARE: f64 = 0.8;
const REGULAR_WITHIN: f64 = 0.15;

/// ... and each arrives within this share of the period, its reports back
/// to back...
const MAX_REGULAR_SPAN: f64 = 0.5;

/// ... and there are at least this many of them: two or three stalls can
/// look regular by chance.
const MIN_REGULAR_DELIVERIES: usize = 10;

/// Fewest fast-movement intervals batching is judged on.
const MIN_BATCH_INTERVALS: usize = 20;

/// Reports delivered several at a time, one delivery event apart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Batching {
    /// Median time (ms) from one delivery to the next.
    pub event_period_ms: f64,
    /// Average reports per delivery that came on schedule (one per
    /// connection event).
    pub reports_per_event: f64,
}

impl Batching {
    /// Deliveries per second.
    pub fn event_hz(&self) -> f64 {
        1000.0 / self.event_period_ms
    }
}

/// Intervals (ms) between deliveries: every interval longer than
/// [`BATCH_GAP_MS`] ends a delivery, and the near-zero intervals inside the
/// delivery before it are added to it, so each value runs from the first
/// report of one delivery to the first report of the next. `intervals_ms`
/// must be in arrival order.
pub fn event_intervals_ms(intervals_ms: &[f64]) -> Vec<f64> {
    let mut out = Vec::new();
    let mut within = 0.0;
    for &i in intervals_ms {
        within += i;
        if i > BATCH_GAP_MS {
            out.push(within);
            within = 0.0;
        }
    }
    out
}

/// Deliveries after the first (see [`event_intervals_ms`]): time (ms) from
/// the first report of the delivery before, reports in it, and time (ms)
/// from its first report to its last.
fn deliveries(intervals_ms: &[f64]) -> Vec<(f64, usize, f64)> {
    let mut out: Vec<(f64, usize, f64)> = Vec::new();
    let mut first_span = 0.0;
    for &i in intervals_ms {
        if i > BATCH_GAP_MS {
            let span = out.last().map_or(first_span, |d| d.2);
            out.push((span + i, 1, 0.0));
        } else if let Some(d) = out.last_mut() {
            d.1 += 1;
            d.2 += i;
        } else {
            first_span += i;
        }
    }
    out
}

/// Whether fast-movement intervals (ms, in arrival order) show reports
/// delivered several at a time, as a Bluetooth mouse does when it has more
/// than one report ready per connection event: near-zero intervals
/// ([`BATCH_GAP_MS`]) among intervals of the event period (at least
/// [`MIN_EVENT_PERIOD_MS`]), few reports per delivery, each delivery
/// arriving within [`MAX_BATCH_SPAN_MS`] (or deliveries as regular as a
/// clock, see [`REGULAR_SHARE`]), and the deliveries of several reports
/// coming on schedule, not after a gap ([`CATCH_UP_PERIODS`]).
///
/// Judged per report, such a mouse looks unsteady (up to half its intervals
/// near zero, the rest 7.5-15 ms) and its median interval can be
/// meaningless; per delivery it is as steady as the link. A USB mouse, even
/// at 4-8 kHz, sends one report per poll, never several within a fraction of
/// a poll and then nothing for 5 ms; reports of a 125 Hz mouse that reach
/// the program together came after a gap. Its instability is not excused as
/// batching.
pub fn batched_delivery(intervals_ms: &[f64]) -> Option<Batching> {
    if intervals_ms.len() < MIN_BATCH_INTERVALS {
        return None;
    }
    let within = intervals_ms.iter().filter(|&&i| i <= BATCH_GAP_MS).count();
    let between = intervals_ms.len() - within;
    if between == 0
        || (within as f64) < MIN_BATCHED_SHARE * intervals_ms.len() as f64
        || !waits_for_deliveries(intervals_ms.iter().copied())
    {
        return None;
    }
    let deliveries = deliveries(intervals_ms);
    let mut periods: Vec<f64> = deliveries.iter().map(|d| d.0).collect();
    let event_period_ms = median_in_place(&mut periods)?;
    // A delivery after missed connection events also carries their reports
    let on_schedule: Vec<usize> = deliveries
        .iter()
        .filter(|d| d.0 < CATCH_UP_PERIODS * event_period_ms)
        .map(|d| d.1)
        .collect();
    let reports_per_event = on_schedule.iter().sum::<usize>() as f64 / on_schedule.len() as f64;
    let batches: Vec<(f64, f64)> = deliveries
        .iter()
        .filter(|d| d.1 >= 2)
        .map(|d| (d.0, d.2))
        .collect();
    let mut spans: Vec<f64> = batches.iter().map(|b| b.1).collect();
    let span = median_in_place(&mut spans)?;
    if reports_per_event > MAX_REPORTS_PER_EVENT || span > MAX_BATCH_SPAN_MS {
        let regular = periods
            .iter()
            .filter(|&&ms| {
                let events = ms / event_period_ms;
                (events - events.round().max(1.0)).abs() <= REGULAR_WITHIN
            })
            .count();
        if periods.len() < MIN_REGULAR_DELIVERIES
            || (regular as f64) < REGULAR_SHARE * periods.len() as f64
            || span > MAX_REGULAR_SPAN * event_period_ms
        {
            return None;
        }
    }
    let catch_ups = batches
        .iter()
        .filter(|b| b.0 >= CATCH_UP_PERIODS * event_period_ms)
        .count();
    (event_period_ms >= MIN_EVENT_PERIOD_MS && 2 * catch_ups <= batches.len()).then_some(Batching {
        event_period_ms,
        reports_per_event,
    })
}

/// Polling rate (Hz) from fast-movement intervals (ms, in arrival order), as
/// [`estimate_hz`]; with batched delivery (see [`batched_delivery`]) the
/// rate of deliveries, which is how often the cursor can move.
pub fn rate_hz(intervals_ms: &[f64], min_samples: usize) -> Option<u32> {
    if intervals_ms.len() < min_samples.max(1) {
        return None;
    }
    match batched_delivery(intervals_ms) {
        Some(b) => Some(b.event_hz().round() as u32),
        None => estimate_hz(intervals_ms, min_samples),
    }
}

/// How far above a standard rate (as a share of it) a measurement may be
/// and still be named that rate. The host polls a USB mouse on its own
/// frame clock (1 ms, or 125 us at high speed), so a missed or late report
/// can lengthen an interval but none is shorter than the poll; the median
/// keeps timestamp noise to a percent or two.
const MAX_ABOVE_NOMINAL: f64 = 0.04;

/// ... and how far below. A link that loses a third of its reports at
/// 8 kHz still reads within 7% of it; the next real rates below a standard
/// one are PS/2 mice (200 Hz) and firmware with rates of its own.
const MAX_BELOW_NOMINAL: f64 = 0.08;

/// The same two for 125 Hz, where the reading is an average (see
/// [`without_frame_steps`]): over a second it is within 1% for a mouse on
/// the USB clock, or 2% on a computer that stamps reports a millisecond
/// late. Low-energy wireless links are close by on both sides: a connection
/// interval of 7.5 ms reads 133 Hz, 6.7% above, one of 8.75 ms 114 Hz, 8.6%
/// below, or a little more when it is read unevenly.
const MAX_ABOVE_125_HZ: f64 = 0.025;
const MAX_BELOW_125_HZ: f64 = 0.04;

/// The standard USB rate a measurement corresponds to, or `None` when none
/// does: below [`USB_MIN_POLLING_HZ`] (there "nominal 125 Hz" would read as
/// a USB mouse running slow, while the rate is normal for Bluetooth), and
/// when it is not close to the nearest one (see [`MAX_ABOVE_NOMINAL`],
/// [`MAX_BELOW_NOMINAL`] and [`MAX_ABOVE_125_HZ`]).
pub fn usb_nominal_rate(hz: f64) -> Option<u32> {
    let nominal = nominal_rate(hz);
    let close = match nominal {
        125 => -MAX_BELOW_125_HZ..=MAX_ABOVE_125_HZ,
        _ => -MAX_BELOW_NOMINAL..=MAX_ABOVE_NOMINAL,
    };
    close
        .contains(&(hz / nominal as f64 - 1.0))
        .then_some(nominal)
}

/// Whether a rate (Hz) from [`USB_MIN_POLLING_HZ`] up is the pace of a
/// low-energy wireless link: a report every 7.5 ms (133 Hz) or 8.75 ms (114
/// Hz), give or take what the time stamps add. The rates in between that a
/// USB mouse reads at are named first (see [`usb_nominal_rate`]).
fn is_low_energy_pace(hz: f64) -> bool {
    hz <= 1000.0 / SHORTEST_CONNECTION_MS * (1.0 + MAX_ABOVE_NOMINAL)
}

/// Why no standard USB rate is named for a measured rate; `None` when one
/// is. Deliveries of batched reports are never a USB rate: say that instead.
/// Only the pace is known, not what kind of link the mouse is on.
pub fn no_usb_rate_note(hz: f64) -> Option<&'static str> {
    if usb_nominal_rate(hz).is_some() {
        None
    } else if hz < USB_MIN_POLLING_HZ as f64 {
        Some("Under 110 Hz no USB rate fits. That is normal for a mouse on a low-energy wireless link (Bluetooth, or a receiver that works like it), which reports about 67-133 times a second, and a PS/2 mouse can run at 100 Hz. A wired mouse, or one with a gaming receiver, should report 125 Hz or more: check its polling rate setting.")
    } else if is_low_energy_pace(hz) {
        Some("No USB rate fits this reading. It is the pace of a low-energy wireless link: Bluetooth, or a receiver that works like it, brings a report every 7.5 ms (133 Hz) or 8.75 ms (114 Hz). That is normal for an office mouse, and no setting raises it. A gaming mouse can be faster on its cable or its own receiver.")
    } else if (190.0..=210.0).contains(&hz) {
        Some("No standard USB rate (125, 250, 500, 1000 Hz and up) fits this reading. A mouse on a PS/2 port can report 200 times a second, and some mice use rates of their own.")
    } else {
        Some("No standard USB rate (125, 250, 500, 1000 Hz and up) fits this reading. Some mice use rates of their own; if yours is sold with a higher one, check its software.")
    }
}

/// What to do with a USB rate under 1000 Hz. Only the user knows what the
/// mouse is sold with: 125 Hz is normal for an office mouse and a wrong
/// setting on a gaming one.
pub fn low_setting_hint(nominal_hz: u32) -> Option<&'static str> {
    (nominal_hz < 1000).then_some("If the mouse's box or software names a higher rate, raise the setting there and plug the mouse straight into the computer.")
}

/// Nearest standard report rate for a measured value (e.g. 986 Hz -> 1000).
pub fn nominal_rate(hz: f64) -> u32 {
    NOMINAL_RATES_HZ
        .iter()
        .copied()
        .min_by(|a, b| {
            let da = (*a as f64 - hz).abs() / *a as f64;
            let db = (*b as f64 - hz).abs() / *b as f64;
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_polling_stats_new() {
        let stats = PollingStats::new();
        assert_eq!(stats.current_hz, 0);
        assert_eq!(stats.min_hz, u32::MAX);
        assert_eq!(stats.max_hz, 0);
        assert_eq!(stats.avg_hz, 0.0);
        assert_eq!(stats.samples, 0);
    }

    #[test]
    fn test_polling_stats_default() {
        let stats = PollingStats::default();
        assert_eq!(stats.current_hz, 0);
        assert_eq!(stats.min_hz, u32::MAX);
    }

    #[test]
    fn test_polling_stats_update_single() {
        let mut stats = PollingStats::new();
        stats.update(1000);

        assert_eq!(stats.current_hz, 1000);
        assert_eq!(stats.min_hz, 1000);
        assert_eq!(stats.max_hz, 1000);
        assert_eq!(stats.avg_hz, 1000.0);
        assert_eq!(stats.samples, 1);
    }

    #[test]
    fn test_polling_stats_update_multiple() {
        let mut stats = PollingStats::new();
        stats.update(500);
        stats.update(1000);
        stats.update(1500);

        assert_eq!(stats.current_hz, 1500);
        assert_eq!(stats.min_hz, 500);
        assert_eq!(stats.max_hz, 1500);
        assert_eq!(stats.samples, 3);
        assert!((stats.avg_hz - 1000.0).abs() < 0.001);
    }

    #[test]
    fn test_polling_stats_update_ignores_zero() {
        let mut stats = PollingStats::new();
        stats.update(1000);
        stats.update(0);

        assert_eq!(stats.current_hz, 1000);
        assert_eq!(stats.samples, 1);
        assert_eq!(stats.avg_hz, 1000.0);
    }

    #[test]
    fn test_polling_stats_min_max_tracking() {
        let mut stats = PollingStats::new();
        stats.update(800);
        stats.update(1200);
        stats.update(600);
        stats.update(1400);

        assert_eq!(stats.min_hz, 600);
        assert_eq!(stats.max_hz, 1400);
    }

    #[test]
    fn test_polling_stats_average_calculation() {
        let mut stats = PollingStats::new();
        stats.update(100);
        assert_eq!(stats.avg_hz, 100.0);
        stats.update(200);
        assert!((stats.avg_hz - 150.0).abs() < 0.001);
        stats.update(300);
        assert!((stats.avg_hz - 200.0).abs() < 0.001);
    }

    #[test]
    fn test_polling_stats_large_values() {
        let mut stats = PollingStats::new();
        stats.update(8000);
        assert_eq!(stats.current_hz, 8000);
        assert_eq!(stats.min_hz, 8000);
        assert_eq!(stats.max_hz, 8000);
    }

    #[test]
    fn test_polling_stats_consistent_samples() {
        let mut stats = PollingStats::new();
        for _ in 0..100 {
            stats.update(1000);
        }
        assert_eq!(stats.samples, 100);
        assert_eq!(stats.min_hz, 1000);
        assert_eq!(stats.max_hz, 1000);
        assert!((stats.avg_hz - 1000.0).abs() < 0.001);
    }

    #[test]
    fn test_median_odd_even_empty() {
        assert_eq!(median_in_place(&mut []), None);
        assert_eq!(median_in_place(&mut [3.0]), Some(3.0));
        assert_eq!(median_in_place(&mut [5.0, 1.0, 3.0]), Some(3.0));
        assert_eq!(median_in_place(&mut [4.0, 1.0, 3.0, 2.0]), Some(2.5));
    }

    #[test]
    fn test_estimate_hz_uniform_1000hz() {
        let intervals = vec![1.0; 50];
        assert_eq!(estimate_hz(&intervals, 10), Some(1000));
    }

    #[test]
    fn test_estimate_hz_ignores_pauses_and_garbage() {
        // 125 Hz mouse with two long pauses and a zero-length interval
        let mut intervals = vec![8.0; 30];
        intervals.push(500.0);
        intervals.push(1200.0);
        intervals.push(0.0);
        intervals.push(-1.0);
        assert_eq!(estimate_hz(&intervals, 10), Some(125));
    }

    #[test]
    fn test_estimate_hz_robust_to_single_missed_report() {
        let mut intervals = vec![2.0; 40];
        intervals.push(4.0); // one missed 500 Hz report
        assert_eq!(estimate_hz(&intervals, 10), Some(500));
    }

    #[test]
    fn test_estimate_hz_needs_min_samples() {
        assert_eq!(estimate_hz(&[1.0, 1.0, 1.0], 10), None);
        assert_eq!(estimate_hz(&[], 1), None);
        assert_eq!(estimate_hz(&[150.0, 200.0], 1), None);
    }

    #[test]
    fn test_saturated_report_threshold() {
        assert!(!is_saturated_report(1, 0));
        assert!(!is_saturated_report(-1, 1));
        assert!(is_saturated_report(0, -2));
        assert!(is_saturated_report(5, 1));
        assert!(is_saturated_report(i32::MIN, 0));
    }

    #[test]
    fn test_saturated_pair_needs_same_direction() {
        assert!(is_saturated_pair((5, 0), (4, 1)));
        assert!(is_saturated_pair((1, -5), (-1, -5))); // circle: X turns, Y carries on
        assert!(!is_saturated_pair((-5, 0), (4, 1))); // reversal inside one poll
        assert!(!is_saturated_pair((-3, -3), (3, -3))); // right-angle corner
        assert!(!is_saturated_pair((1, 0), (1, 0)));
        assert!(!is_saturated_pair((i32::MAX, 0), (1, 0)));
    }

    #[test]
    fn test_fast_reversal_at_125hz_is_not_a_poll_interval() {
        // Moving fast, the hand turns around within one 8 ms poll: the counts
        // cancel and that poll is skipped although both neighbours are large.
        let reports = vec![
            (0.0, -13, 0),
            (8.0, -9, 1),
            (16.0, -5, 0),
            (32.0, 4, 1),
            (40.0, 9, 0),
            (48.0, 13, 0),
        ];
        assert_eq!(saturated_intervals_ms(&reports), vec![8.0, 8.0, 8.0, 8.0]);
    }

    #[test]
    fn test_saturated_intervals_skip_slow_reversal_gaps() {
        // 1 kHz: fast pass, slow down (1-count reports with growing gaps),
        // turn around, speed up again. Only the fast intervals are kept.
        let mut reports = Vec::new();
        let mut t = 0.0;
        for _ in 0..20 {
            t += 1.0;
            reports.push((t, 3, 0));
        }
        for gap in [2.0, 4.0, 7.0, 12.0, 7.0, 4.0, 2.0] {
            t += gap;
            reports.push((t, -1, 0));
        }
        for _ in 0..20 {
            t += 1.0;
            reports.push((t, -3, 0));
        }
        let intervals = saturated_intervals_ms(&reports);
        assert_eq!(intervals.len(), 38);
        assert!(intervals.iter().all(|&i| (i - 1.0).abs() < 1e-9));
        assert_eq!(estimate_hz(&intervals, 10), Some(1000));
        // The naive estimate over every interval is dragged down
        let all: Vec<f64> = reports.windows(2).map(|w| w[1].0 - w[0].0).collect();
        let naive_mean = all.iter().sum::<f64>() / all.len() as f64;
        assert!(1000.0 / naive_mean < 800.0);
    }

    #[test]
    fn test_saturated_intervals_drop_pauses_and_zero_moves() {
        let reports = vec![
            (0.0, 3, 0),
            (1.0, 3, 0),
            (1.5, 0, 0), // no motion: ignored
            (2.0, 3, 0),
            (900.0, 3, 0), // hand stopped for most of a second
            (901.0, 3, 0),
            (901.0, 3, 0), // duplicate timestamp
        ];
        assert_eq!(saturated_intervals_ms(&reports), vec![1.0, 1.0, 1.0]);
        assert!(saturated_intervals_ms(&[]).is_empty());
    }

    #[test]
    fn test_usb_nominal_rate_is_not_named_for_bluetooth_rates() {
        assert_eq!(usb_nominal_rate(89.0), None);
        assert_eq!(usb_nominal_rate(109.9), None);
        // 8.75 ms connection interval
        assert_eq!(usb_nominal_rate(114.0), None);
        // ... read unevenly
        assert_eq!(usb_nominal_rate(116.0), None);
        assert_eq!(usb_nominal_rate(118.0), None);
        assert_eq!(usb_nominal_rate(122.0), Some(125));
        assert_eq!(usb_nominal_rate(986.0), Some(1000));
        // A USB rate is never measured well above itself: 133 Hz is a
        // Bluetooth mouse on a 7.5 ms connection interval
        assert_eq!(usb_nominal_rate(133.0), None);
        assert_eq!(usb_nominal_rate(150.0), None);
        assert_eq!(usb_nominal_rate(128.0), Some(125));
        assert_eq!(usb_nominal_rate(1030.0), Some(1000));
        assert_eq!(usb_nominal_rate(8150.0), Some(8000));
        assert_eq!(usb_nominal_rate(7700.0), Some(8000));
        // A third of the reports lost at 8 kHz still names 8 kHz; rates that
        // are no USB rate name none: PS/2 at 200 Hz, firmware at 3200 Hz
        assert_eq!(usb_nominal_rate(7463.0), Some(8000));
        assert_eq!(usb_nominal_rate(200.0), None);
        assert_eq!(usb_nominal_rate(3200.0), None);
    }

    #[test]
    fn test_a_low_energy_link_through_usb_frames_is_not_125_hz() {
        // A report ready every `period` ms leaves with the next USB frame,
        // stamped up to 0.3 ms late, and one slot in 30 stays empty
        let read = |period: f64, slots: usize| {
            let reports: Vec<(f64, i32, i32)> = (0..slots)
                .filter(|i| i % 30 != 7)
                .map(|i| (i as f64 * period).ceil() + (i * 7 % 11) as f64 * 0.03)
                .map(|ms| (ms, 40, 3))
                .collect();
            let (fast, all) = fast_intervals(&reports);
            1000.0 / read_rate(&fast, &all, 20).expect("a reading").period_ms
        };
        for slots in [40, 130, 1300] {
            let link = read(7.5, slots);
            assert!((link - 133.3).abs() < 2.0, "{slots}: {}", link);
            assert_eq!(usb_nominal_rate(link), None, "{slots}");
            let usb = read(8.0, slots);
            assert!((usb - 125.0).abs() < 1.5, "{slots}: {}", usb);
            assert_eq!(usb_nominal_rate(usb), Some(125), "{slots}");
        }
        // Of two rates that take turns the average is neither, however close
        let mut ms = 0.0;
        let reports: Vec<(f64, i32, i32)> = (0..1300)
            .map(|i| {
                ms += if i % 45 < 27 { 7.5 } else { 11.25 };
                (ms, 40, 3)
            })
            .collect();
        let (fast, all) = fast_intervals(&reports);
        let hz = 1000.0 / read_rate(&fast, &all, 20).expect("a reading").period_ms;
        assert!((hz - 133.3).abs() < 1.0, "{hz}");
        let note = no_usb_rate_note(read(7.5, 1300)).unwrap();
        assert!(note.contains("no setting raises it"), "{note}");
        assert!(note.contains("a receiver that works like it"), "{note}");
    }

    #[test]
    fn test_no_usb_rate_note_names_what_reports_at_that_rate() {
        for hz in [125.0, 1000.0, 7600.0] {
            assert_eq!(no_usb_rate_note(hz), None);
        }
        assert!(no_usb_rate_note(100.0).unwrap().contains("PS/2"));
        assert!(no_usb_rate_note(67.0).unwrap().contains("Bluetooth"));
        for bluetooth in [114.0, 133.0] {
            let note = no_usb_rate_note(bluetooth).unwrap();
            assert!(note.contains(&format!("{:.0} Hz", bluetooth)), "{}", note);
        }
        let ps2 = no_usb_rate_note(200.0).unwrap();
        assert!(
            ps2.contains("PS/2") && !ps2.contains("Bluetooth"),
            "{}",
            ps2
        );
        let own = no_usb_rate_note(600.0).unwrap();
        assert!(own.contains("rates of their own") && !own.contains("PS/2"));
    }

    #[test]
    fn test_low_setting_hint_is_for_rates_a_setting_can_raise() {
        assert!(low_setting_hint(125).is_some());
        assert!(low_setting_hint(500).is_some());
        assert_eq!(low_setting_hint(1000), None);
        assert_eq!(low_setting_hint(8000), None);
    }

    #[test]
    fn test_window_hz_ignores_slow_movement() {
        // 1 kHz mouse moved slowly: a 1-count report every 3-8 ms
        let slow: Vec<(f64, i32, i32)> = (0..200)
            .map(|i| (i as f64 * (3.0 + (i % 6) as f64), 1, 0))
            .collect();
        assert_eq!(window_hz(&slow), None);
        // ... and briskly: a report every poll
        let fast: Vec<(f64, i32, i32)> = (0..200).map(|i| (i as f64, 3, 1)).collect();
        assert_eq!(window_hz(&fast), Some(1000));
    }

    #[test]
    fn test_moderate_speed_at_8khz_reads_no_rate_instead_of_half() {
        // 0.8 counts a poll seen through a sensor that sums a few frames:
        // most polls bring one count, now and then 2 counts, nothing, 2
        // counts. Only those pairs are fast, and they are two polls apart.
        let mut window = Vec::new();
        let mut poll = 0;
        for i in 0..3000 {
            let (dx, polls) = if i % 10 < 3 { (2, 2) } else { (1, 1) };
            window.push((poll as f64 * 0.125, dx, 0));
            poll += polls;
        }
        assert_eq!(
            estimate_hz(&saturated_intervals_ms(&window), MIN_FAST_INTERVALS),
            Some(4000)
        );
        assert_eq!(window_hz(&window), None);
    }

    /// Reports of a hand sweeping back and forth over a mouse asked `hz`
    /// times a second. `sends(poll)` says whether that poll brings a
    /// report; with `summed` it carries the movement of the polls since the
    /// last one (reports lost on the way), without it always one report's
    /// worth (a mouse at its own pace).
    fn polled(hz: f64, summed: bool, mut sends: impl FnMut(usize) -> bool) -> Vec<(f64, i32, i32)> {
        let mut rng = Lcg(5);
        let mut held = 0.0;
        let mut out = Vec::new();
        for poll in 0..(2.0 * hz) as usize {
            let speed = 20.0 * (1.0 + 0.6 * (poll as f64 / hz * 9.0).sin());
            held = if summed { held + speed } else { speed };
            if sends(poll) {
                let t = poll as f64 * 1000.0 / hz + 0.01 * rng.unit();
                out.push((t, held.round() as i32, 0));
                held = 0.0;
            }
        }
        out
    }

    #[test]
    fn test_own_pace_is_told_from_lost_reports() {
        for port in [500.0, 1000.0, 4000.0] {
            // 60-85% of the polls find a report ready, evenly spread
            for share in [0.6, 0.7, 0.75, 0.85] {
                let own = |poll: usize| {
                    (poll as f64 * share).floor() != ((poll + 1) as f64 * share).floor()
                };
                let r = window_reading(&polled(port, false, own)).expect("rate");
                let delivered = r.delivered_apart().expect("apart from the poll rate");
                assert!((delivered / (port * share) - 1.0).abs() < 0.02, "{:?}", r);
                let Shortfall::OwnPace {
                    port_hz: Some(port_hz),
                } = r.shortfall
                else {
                    panic!("{} {}: {:?}", port, share, r);
                };
                assert!((port_hz / port - 1.0).abs() < 0.05, "{:?}", r);
                let note = delivered_note(r.poll_hz() as f64, delivered, r.shortfall, false);
                assert!(note.unwrap().contains("not a fault"));
            }
            // The same shares lost at random, each time made up for by the
            // next report
            for share in [0.4, 0.6, 0.75, 0.85] {
                let mut rng = Lcg(11);
                let r = window_reading(&polled(port, true, |_| rng.unit() < share)).expect("rate");
                let delivered = r.delivered_apart().expect("apart from the poll rate");
                assert!((delivered / (port * share) - 1.0).abs() < 0.08, "{:?}", r);
                let Shortfall::Loss { port_hz } = r.shortfall else {
                    panic!("{} {}: {:?}", port, share, r);
                };
                assert!((port_hz / port - 1.0).abs() < 0.05, "{:?}", r);
                let note = delivered_note(r.poll_hz() as f64, delivered, r.shortfall, false);
                assert!(note.unwrap().contains("Plug the mouse"));
            }
            // ... or lost with their movement: every report carries the same,
            // as at the mouse's own pace, but no clock skips at random
            for share in [0.6, 0.75, 0.85] {
                let mut rng = Lcg(11);
                let r = window_reading(&polled(port, false, |_| rng.unit() < share)).expect("rate");
                assert!(matches!(r.shortfall, Shortfall::Loss { .. }), "{:?}", r);
            }
        }
    }

    #[test]
    fn test_own_pace_is_seen_through_late_stamps() {
        // 440 reports a second on a 500 Hz port, read 0.25 ms late on
        // average: single intervals no longer show the port's rate
        let own = |poll: usize| (poll * 88) / 100 != ((poll + 1) * 88) / 100;
        for seed in 1..=8 {
            let mut rng = Lcg(seed);
            let mut reports = polled(500.0, false, own);
            for r in &mut reports {
                r.0 += -0.25 * (1.0 - rng.unit()).ln();
            }
            let r = window_reading(&reports).expect("rate");
            assert!(
                matches!(r.shortfall, Shortfall::OwnPace { .. }),
                "{} {:?}",
                seed,
                r
            );
        }
    }

    #[test]
    fn test_long_gaps_are_no_pace_of_the_mouse() {
        // 50 ms in every 250 without a report, the movement lost with them
        for port in [500.0, 1000.0, 4000.0] {
            let up = |poll: usize| (poll as f64 / port) % 0.25 >= 0.05;
            let r = window_reading(&polled(port, false, up)).expect("rate");
            assert_eq!(r.shortfall, Shortfall::Unclear, "{:?}", r);
        }
    }

    #[test]
    fn test_half_lost_at_random_is_a_loss() {
        // The median is two polls, and so is the average
        for port in [500.0, 1000.0] {
            let mut rng = Lcg(4);
            let r = window_reading(&polled(port, true, |_| rng.unit() < 0.48)).expect("rate");
            let Shortfall::Loss { port_hz } = r.shortfall else {
                panic!("{}: {:?}", port, r);
            };
            assert!((port_hz / port - 1.0).abs() < 0.05, "{:?}", r);
        }
        // Every second one missing looks like half the rate, which it is
        let r = window_reading(&polled(1000.0, true, |k| k % 2 == 0)).expect("rate");
        assert_eq!((r.poll_hz(), r.shortfall), (500, Shortfall::Unclear));
    }

    #[test]
    fn test_a_wobbling_clock_at_half_the_rate_loses_nothing() {
        // Each report is made just before a poll or just after it, and
        // waits for the next: intervals of one, two and three polls
        for port in [250.0, 1000.0, 2000.0, 8000.0] {
            let mut rng = Lcg(6);
            let mut late = false;
            let own = |poll: usize| {
                if poll.is_multiple_of(2) {
                    late = rng.unit() < 0.5;
                }
                (poll % 2 == 1) == late
            };
            let r = window_reading(&polled(port, false, own)).expect("rate");
            assert_eq!(f64::from(r.poll_hz()), port / 2.0, "{:?}", r);
            assert_eq!(r.shortfall, Shortfall::Unclear, "{}: {:?}", port, r);
        }
    }

    #[test]
    fn test_a_reading_takes_a_tenth_of_a_second_and_a_possible_rate() {
        let at = |us: &[u64]| {
            let mut t = 0;
            let stamp = |us: &u64| {
                t += us;
                (t as f64 / 1000.0, 5, 3)
            };
            us.iter().map(stamp).collect::<Vec<_>>()
        };
        // 8 kHz for 80 ms, then for longer
        assert_eq!(window_reading(&at(&[125; 640])), None);
        assert_eq!(window_hz(&at(&[125; 1000])), Some(8000));
        // Read in heaps, one report 4 us after the other, for a time that
        // fits no rate: neither 250000 Hz nor the average is one
        let heaps: Vec<u64> = (0..600).map(|i| if i % 4 == 0 { 850 } else { 4 }).collect();
        assert_eq!(window_reading(&at(&heaps)), None);
        // Now and then a long gap in a fast stream is no delivery
        let gaps: Vec<u64> = (0..3000)
            .map(|i| match i {
                900 | 1800 | 2700 => 2000,
                _ if i % 8 < 3 => 310,
                _ => 4,
            })
            .collect();
        let ms: Vec<f64> = gaps.iter().map(|&us| us as f64 / 1000.0).collect();
        assert_eq!(batched_delivery(&ms), None);
    }

    /// Reports 5 counts long, `hz` of them a second for so many seconds each.
    fn at_rates(rates: &[(f64, f64)]) -> Vec<(f64, i32, i32)> {
        let mut t = 0.0;
        let mut out = vec![(0.0, 5, 0)];
        for &(hz, secs) in rates {
            for _ in 0..(hz * secs).round() as usize {
                t += 1000.0 / hz;
                out.push((t, 5, 0));
            }
        }
        out
    }

    #[test]
    fn test_rate_watch() {
        let change = |reports: &[(f64, i32, i32)]| {
            let mut watch = RateWatch::default();
            for &(t, dx, dy) in reports {
                watch.report(t, dx, dy);
            }
            watch.change()
        };
        assert_eq!(change(&at_rates(&[(1000.0, 10.0)])), None);
        for (first, second) in [(1000.0, 125.0), (125.0, 1000.0), (4000.0, 2000.0)] {
            let c = change(&at_rates(&[(first, 1.5), (second, 1.5)])).expect("told");
            let slow = f64::min(first, second) as u32;
            let fast = f64::max(first, second) as u32;
            assert_eq!(c.rates(), [slow, fast]);
            assert!(c.text().contains(&format!("{} and {} Hz", slow, fast)));
            assert!(c.text().contains("less smoothly"));
        }
        // Slower than a screen shows frames
        let c = change(&at_rates(&[(1000.0, 3.0), (40.0, 3.0)])).expect("told");
        assert!(c.text().contains("in visible steps"), "{}", c.text());
        // Too short to be sure of, or too close
        assert_eq!(change(&at_rates(&[(1000.0, 4.0), (500.0, 0.6)])), None);
        assert_eq!(change(&at_rates(&[(133.0, 3.0), (100.0, 3.0)])), None);
        // A slow hand's reports of one or two counts leave out polls
        let mut slow = at_rates(&[(1000.0, 3.0), (500.0, 3.0)]);
        for r in &mut slow[3000..] {
            r.1 = 2;
        }
        assert_eq!(change(&slow), None);
        // Groups of eight reports, one connection event apart, are no rate
        let mut groups = at_rates(&[(1000.0, 3.0)]);
        for k in 0..1600 {
            let gap = if k % 8 == 0 { 16.0 } else { 2.0 };
            groups.push((groups[groups.len() - 1].0 + gap, 5, 0));
        }
        assert_eq!(change(&groups), None);
        // Nothing is timed across lost reports
        let mut watch = RateWatch::default();
        for k in 0..400 {
            watch.break_continuity();
            watch.report(k as f64 * 50.0, 5, 0);
            watch.report(k as f64 * 50.0 + 1.0, 5, 0);
        }
        assert_eq!(watch.shortest.len(), 1);
        assert!((watch.longest[0] - 1.0).abs() < 1e-6, "{:?}", watch.longest);
    }

    #[test]
    fn test_missing_share_sees_through_late_stamps() {
        for late_ms in [0.0, 0.06, 0.12] {
            let share_of = |sends: &mut dyn FnMut(usize) -> bool| {
                let mut rng = Lcg(3);
                let mut reports = polled(8000.0, false, sends);
                let mut last = 0.0;
                for r in &mut reports {
                    // Read in order, each a little late
                    last = f64::max(last, r.0 + late_ms * rng.unit());
                    r.0 = last;
                }
                missing_share(&fast_intervals(&reports).0).expect("enough reports")
            };
            // Seven in ten polls bring a report, evenly spread
            let own = share_of(&mut |k| (k * 7) / 10 != ((k + 1) * 7) / 10);
            assert!(own < MIN_MISSING, "{} ms: {}", late_ms, own);
            for lost in [0.2, 0.3, 0.5] {
                let mut rng = Lcg(11);
                let found = share_of(&mut |_| rng.unit() >= lost);
                assert!(
                    (found - lost).abs() < 0.12,
                    "{} ms: {} of {}",
                    late_ms,
                    found,
                    lost
                );
            }
        }
    }

    #[test]
    fn test_over_1_khz_only_rates_a_usb_port_has_are_named() {
        for (reads, delivered, port) in [
            (5942.0, 5600.0, 8000.0),
            (3175.0, 2800.0, 4000.0),
            (2448.0, 2014.0, 4000.0),
            // More reports than a port at the nearest rate would ask for
            (4100.0, 5000.0, 8000.0),
            (12000.0, 6000.0, 8000.0),
            // Bluetooth and slower ports as they read
            (133.3, 60.0, 133.3),
            (992.0, 750.0, 992.0),
        ] {
            assert_eq!(port_rate(reads, delivered), port, "{} Hz", reads);
        }
    }

    #[test]
    fn test_a_slow_pace_is_not_called_fine() {
        let note = |hz, port_hz, batched| {
            delivered_note(
                port_hz,
                hz,
                Shortfall::OwnPace {
                    port_hz: Some(port_hz),
                },
                batched,
            )
            .unwrap()
        };
        let slow = |text: String| {
            assert_ne!(text.contains("it is slow"), text.contains("not a fault"));
            text.contains("it is slow")
        };
        // A USB mouse should make 125 a second; over Bluetooth 67 are normal
        assert!(slow(note(56.0, 125.0, false)));
        assert!(slow(note(90.0, 125.0, false)));
        assert!(!slow(note(200.0, 250.0, false)));
        assert!(slow(note(50.0, 89.0, true)));
        assert!(!slow(note(80.0, 133.0, true)));
    }

    #[test]
    fn test_rate_notes() {
        let with = |hz, shortfall| {
            let mut s = DeliveredStats::default();
            s.update(&Reading {
                period_ms: 1.0,
                batching: None,
                delivered_hz: Some(hz),
                shortfall,
                in_groups: false,
            });
            s
        };
        let steady = |hz| with(hz, Shortfall::Unclear);
        assert!(rate_notes(1000.0, &steady(998.0), false, None).is_empty());
        assert!(rate_notes(1000.0, &DeliveredStats::default(), false, None).is_empty());
        // Slower than a gaming mouse: only the user knows what it should do
        let office = rate_notes(125.0, &steady(125.0), false, None);
        assert_eq!(office, [low_setting_hint(125).unwrap()]);
        // Deliveries of a Bluetooth mouse have no setting, but may be few
        assert!(rate_notes(133.0, &steady(133.0), true, None).is_empty());
        assert!(rate_notes(67.0, &steady(66.0), true, None)[0].starts_with("Under 110 Hz"));
        // 750 Hz firmware on a 1000 Hz port
        let own = with(
            750.0,
            Shortfall::OwnPace {
                port_hz: Some(1000.0),
            },
        );
        let notes = rate_notes(992.0, &own, false, None);
        assert!(notes.len() == 1 && notes[0].contains("750"), "{:?}", notes);
    }

    #[test]
    fn test_steady_mice_and_a_few_lost_reports_have_no_note() {
        for lost in [0.0, 0.02, 0.05] {
            let mut rng = Lcg(2);
            let r = window_reading(&polled(1000.0, true, |_| rng.unit() >= lost)).expect("rate");
            assert_eq!(r.poll_hz(), 1000);
            assert_eq!(r.delivered_apart(), None, "{:?}", r);
            let delivered = r.delivered_hz.expect("fast enough");
            assert_eq!(delivered_note(1000.0, delivered, r.shortfall, false), None);
        }
        // Two counts a report are too few to say a poll had something to send
        let slow: Vec<(f64, i32, i32)> = (0..300).map(|i| ((i + i / 2) as f64, 2, 0)).collect();
        assert_eq!(window_reading(&slow).unwrap().delivered_hz, None);
    }

    #[test]
    fn test_delivered_stats_name_the_cause_most_windows_show() {
        let reading = |delivered_hz, shortfall| Reading {
            period_ms: 1.0,
            batching: None,
            delivered_hz,
            shortfall,
            in_groups: false,
        };
        let mut s = DeliveredStats::default();
        assert_eq!(s.avg_hz(), None);
        assert_eq!(s.shortfall(), Shortfall::Unclear);
        s.update(&reading(None, Shortfall::Unclear)); // too slow: no say
        s.update(&reading(
            Some(740.0),
            Shortfall::OwnPace {
                port_hz: Some(1000.0),
            },
        ));
        s.update(&reading(
            Some(760.0),
            Shortfall::OwnPace {
                port_hz: Some(1000.0),
            },
        ));
        assert_eq!(s.avg_hz(), Some(750.0));
        assert_eq!(
            s.shortfall(),
            Shortfall::OwnPace {
                port_hz: Some(1000.0)
            }
        );
        // One that differs takes "not a fault" back
        let mut doubtful = s.clone();
        doubtful.update(&reading(Some(750.0), Shortfall::Unclear));
        assert_eq!(doubtful.shortfall(), Shortfall::Unclear);
        for _ in 0..3 {
            s.update(&reading(Some(750.0), Shortfall::Loss { port_hz: 1000.0 }));
        }
        assert_eq!(s.shortfall(), Shortfall::Loss { port_hz: 1000.0 });
        for _ in 0..6 {
            s.update(&reading(Some(750.0), Shortfall::Unclear));
        }
        assert_eq!(s.shortfall(), Shortfall::Unclear);
    }

    /// Small deterministic generator in [0, 1).
    struct Lcg(u64);
    impl Lcg {
        fn unit(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    /// Arrival times (ms) of a Bluetooth mouse sampling at `sample_hz`,
    /// served every `event_ms`: each connection event delivers the reports
    /// made since the last one, 0.3-0.6 ms apart. `skip(k)` drops the k-th
    /// event (its reports go out in the next one).
    fn bluetooth_arrivals(
        secs: f64,
        sample_hz: f64,
        event_ms: f64,
        skip: impl Fn(usize) -> bool,
    ) -> Vec<f64> {
        let mut rng = Lcg(7);
        let mut out = Vec::new();
        let mut sent = 0usize;
        for k in 1..(secs * 1000.0 / event_ms) as usize {
            let t = k as f64 * event_ms;
            let ready = (t * sample_hz / 1000.0).floor() as usize;
            if skip(k) {
                continue;
            }
            let mut at = t + 0.2 * rng.unit();
            for _ in sent..ready {
                out.push(at);
                at += 0.3 + 0.3 * rng.unit();
            }
            sent = ready;
        }
        out
    }

    fn intervals(times: &[f64]) -> Vec<f64> {
        times.windows(2).map(|w| w[1] - w[0]).collect()
    }

    #[test]
    fn test_bluetooth_batches_are_judged_per_delivery() {
        // 250 Hz sampling over 7.5, 11.25 and 15 ms connection intervals:
        // two to four reports per event
        for (event_ms, per_event) in [(7.5, 1.875), (11.25, 2.8125), (15.0, 3.75)] {
            let i = intervals(&bluetooth_arrivals(3.0, 250.0, event_ms, |_| false));
            let b = batched_delivery(&i).expect("batched");
            assert!((b.event_period_ms - event_ms).abs() < 0.3, "{:?}", b);
            assert!((b.reports_per_event - per_event).abs() < 0.2, "{:?}", b);
            // The median report interval is a gap inside a delivery or one
            // shortened by it, not the rate the cursor moves at
            let naive = estimate_hz(&i, 10).unwrap();
            let per_delivery = rate_hz(&i, 10).unwrap();
            assert!((per_delivery as f64 - 1000.0 / event_ms).abs() < 3.0);
            assert!(
                naive.abs_diff(per_delivery) > 5,
                "{} {}",
                naive,
                per_delivery
            );
            let window: Vec<(f64, i32, i32)> = bluetooth_arrivals(1.0, 250.0, event_ms, |_| false)
                .into_iter()
                .map(|t| (t, 6, 2))
                .collect();
            assert_eq!(window_hz(&window), Some(per_delivery));
        }
        // Sampling a little faster than the connection events: two reports
        // in one event of every four to eight. Per report, a tenth or more
        // of the intervals are near zero.
        for (sample_hz, event_ms) in [(100.0, 11.25), (150.0, 7.5), (80.0, 15.0)] {
            let i = intervals(&bluetooth_arrivals(3.0, sample_hz, event_ms, |_| false));
            let b = batched_delivery(&i).expect("batched");
            assert!((b.event_period_ms - event_ms).abs() < 0.3, "{:?}", b);
            assert!(b.reports_per_event < 1.3, "{:?}", b);
        }
        // 133 Hz sampling over a 7.5 ms interval: one report per event,
        // nothing to fold
        let i = intervals(&bluetooth_arrivals(3.0, 133.0, 7.5, |_| false));
        assert_eq!(batched_delivery(&i), None);
        assert_eq!(rate_hz(&i, 10), Some(133));
        // Events skipped by interference show up between deliveries
        let i = intervals(&bluetooth_arrivals(3.0, 250.0, 11.25, |k| k % 10 == 0));
        let events = event_intervals_ms(&i);
        assert!(events.iter().filter(|&&e| e > 20.0).count() >= 20);
        assert!(batched_delivery(&i).is_some());
        // Four reports per 15 ms event, with 5-10% of the events missed:
        // their reports arrive with the next event, which then holds seven
        // or eight. Per connection event it is still under four.
        for every in [20, 12, 10] {
            let i = intervals(&bluetooth_arrivals(10.0, 250.0, 15.0, |k| k % every == 0));
            let b = batched_delivery(&i).expect("batched");
            assert!((b.event_period_ms - 15.0).abs() < 0.3, "{} {:?}", every, b);
            assert!(
                (b.reports_per_event - 3.75).abs() < 0.2,
                "{} {:?}",
                every,
                b
            );
            assert_eq!(rate_hz(&i, 10), Some(67), "{}", every);
        }
        // Seven or eight reports an event: 250 Hz sampling on the 30 ms
        // interval of a mouse saving power, 500 Hz sampling on a 15 ms one
        for (sample_hz, event_ms) in [(250.0, 30.0), (500.0, 15.0)] {
            for every in [usize::MAX, 20] {
                let times = bluetooth_arrivals(1.2, sample_hz, event_ms, |k| k % every == 0);
                let b = batched_delivery(&intervals(&times)).expect("batched");
                assert!((b.event_period_ms - event_ms).abs() < 0.5, "{:?}", b);
                assert!((b.reports_per_event - 7.5).abs() < 0.5, "{:?}", b);
                // Until there are enough deliveries to tell, there is no
                // rate, not that of the reports inside one
                let start: Vec<(f64, i32, i32)> = times
                    .iter()
                    .filter(|&&t| t < 5.5 * event_ms)
                    .map(|&t| (t, 6, 2))
                    .collect();
                assert!(start.len() > MIN_FAST_INTERVALS);
                assert_eq!(window_reading(&start), None);
            }
        }
    }

    #[test]
    fn test_reports_held_back_by_an_outage_do_not_change_the_rate() {
        // One report per 7.5 ms event; every two seconds the link is down
        // for 1.4 s and then sends the 187 reports made meanwhile back to
        // back, more than arrive one at a time in between
        let mut reports = Vec::new();
        for s in 0..4 {
            let t0 = s as f64 * 2000.0;
            reports.extend((0..187).map(|i| (t0 + i as f64 * 0.35, 20, 5)));
            reports.extend((10..80).map(|i| (t0 + i as f64 * 7.5, 20, 5)));
        }
        let r = window_reading(&reports).unwrap();
        assert_eq!((r.poll_hz(), r.batching), (133, None));
        assert_eq!(r.delivered_apart(), None, "{:?}", r);
    }

    #[test]
    fn test_usb_mice_are_never_batched() {
        let mut rng = Lcg(3);
        for hz in [125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0] {
            let period = 1000.0 / hz;
            // Healthy, with host timestamp noise of up to 0.3 ms
            let noisy: Vec<f64> = (0..4000)
                .map(|k| k as f64 * period + 0.3 * rng.unit())
                .collect();
            assert_eq!(batched_delivery(&intervals(&noisy)), None, "{} Hz", hz);
            // Unsteady: every 5th report 0.3-0.9 polls late, the next on time
            let unsteady: Vec<f64> = (0..4000)
                .map(|k| {
                    let late = if k % 5 == 0 {
                        period * (0.3 + 0.6 * rng.unit())
                    } else {
                        0.0
                    };
                    k as f64 * period + late
                })
                .collect();
            let i = intervals(&unsteady);
            assert_eq!(batched_delivery(&i), None, "{} Hz", hz);
            assert_eq!(rate_hz(&i, 10), estimate_hz(&i, 10));
            // Stalling for 5-12 ms about every 30 reports
            let mut t = 0.0;
            let stalls: Vec<f64> = (0..4000)
                .map(|_| {
                    t += if rng.unit() < 1.0 / 30.0 {
                        5.0 + 7.0 * rng.unit()
                    } else {
                        period
                    };
                    t
                })
                .collect();
            assert_eq!(batched_delivery(&intervals(&stalls)), None, "{} Hz", hz);
        }
        // A 1 kHz mouse whose every third report reaches the program late,
        // together with the next (a busy Windows message loop): its
        // "deliveries" are 3 ms apart, far too often for Bluetooth
        let paired: Vec<f64> = (0..3000)
            .map(|k| k as f64 + if k % 3 == 1 { 0.95 } else { 0.0 })
            .collect();
        assert_eq!(batched_delivery(&intervals(&paired)), None);
        // A 125 Hz mouse, 5-45% of whose reports reach the program almost a
        // poll late, right before the next: those pairs come after a gap
        for share in [0.05, 0.1, 0.2, 0.3, 0.45] {
            let late: Vec<f64> = (0..3000)
                .map(|k| {
                    let late = if rng.unit() < share {
                        6.6 + 1.3 * rng.unit()
                    } else {
                        0.0
                    };
                    k as f64 * 8.0 + late
                })
                .collect();
            assert_eq!(batched_delivery(&intervals(&late)), None, "{}", share);
        }
    }

    #[test]
    fn test_nominal_rate_snaps_to_standard_values() {
        assert_eq!(nominal_rate(986.0), 1000);
        assert_eq!(nominal_rate(131.0), 125);
        assert_eq!(nominal_rate(470.0), 500);
        assert_eq!(nominal_rate(7900.0), 8000);
        assert_eq!(nominal_rate(240.0), 250);
    }
}
