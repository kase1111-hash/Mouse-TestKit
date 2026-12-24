//! Acceleration analysis
//!
//! Mouse acceleration means the number of counts reported for a fixed
//! physical distance grows with the speed of the movement. The only way to
//! detect it without knowing the physical distance is to have the user repeat
//! the *same* physical stroke at different speeds and compare the counts each
//! stroke produced.
//!
//! Because every pass covers the same distance, the counts under test say
//! nothing about its speed: a sensor that lost most of a fast pass would make
//! it look slow. Passes are therefore sorted by their duration. Counts are
//! the straight-line distance from start to end, so an overshoot that is
//! brought back to the mark, or the staircase of one-count reports of a slow
//! slanted pass, adds nothing. Slow and fast passes are compared by medians,
//! and a difference only counts when it is larger than the differences
//! between passes made at the same speed.

use crate::analysis::polling::median_in_place;
use crate::analysis::strokes::Stroke;
use crate::analysis::stutter::Clipping;

/// Summary of one stroke: what it covered and how long it took.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrokeSample {
    /// Straight-line distance from its start to its end, in counts.
    pub counts: f64,
    /// Seconds from its first report to its last.
    pub secs: f64,
    /// Counts in its largest [`FASTEST_REPORTS`] consecutive reports: how
    /// fast it was at its fastest, whatever it lost elsewhere.
    pub fastest: f64,
    /// Counts travelled along the path, there and back included.
    pub path: f64,
}

impl StrokeSample {
    /// Whether it turned back on itself (see [`MIN_STRAIGHTNESS`]).
    pub fn turns_back(&self) -> bool {
        self.counts < MIN_STRAIGHTNESS * self.path
    }
}

/// What the comparison of slow and fast strokes shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccelVerdict {
    /// Inconclusive: the fast strokes were not clearly faster than the slow
    /// ones.
    SpeedsTooSimilar,
    /// Inconclusive: fast and slow strokes differ, but no more than strokes
    /// made at the same speed do.
    PassesDiffer,
    /// Fast and slow strokes produced the same counts.
    NoAcceleration,
    /// Fast strokes produced more counts: acceleration.
    Acceleration,
    /// Fast strokes produced fewer counts. That is almost always the sensor
    /// losing tracking at speed (or the pointer hitting the screen edge),
    /// not an acceleration setting.
    LosesCounts,
    /// Inconclusive: fast strokes produced fewer counts because the reports
    /// ran into the largest value they can hold, whatever the sensor does.
    ReportsFull(Clipping),
}

impl AccelVerdict {
    /// Short machine-friendly name, for exports.
    pub fn label(self) -> &'static str {
        match self {
            AccelVerdict::SpeedsTooSimilar
            | AccelVerdict::PassesDiffer
            | AccelVerdict::ReportsFull(_) => "inconclusive",
            AccelVerdict::NoAcceleration => "no acceleration",
            AccelVerdict::Acceleration => "acceleration",
            AccelVerdict::LosesCounts => "fast passes lose counts",
        }
    }

    /// Whether the passes allowed a judgement at all.
    pub fn is_conclusive(self) -> bool {
        matches!(
            self,
            AccelVerdict::NoAcceleration | AccelVerdict::Acceleration | AccelVerdict::LosesCounts
        )
    }
}

/// Result of comparing slow strokes against fast strokes.
#[derive(Debug, Clone, PartialEq)]
pub struct AccelAnalysis {
    pub verdict: AccelVerdict,
    /// Median fast-stroke counts divided by median slow-stroke counts.
    /// 1.0 = no acceleration.
    pub factor: f64,
    /// Median slow duration divided by median fast duration: how many times
    /// faster the fast strokes were over the same distance.
    pub speed_ratio: f64,
    pub slow_count: usize,
    pub fast_count: usize,
    pub slow_median_counts: f64,
    pub fast_median_counts: f64,
    pub slow_median_secs: f64,
    pub fast_median_secs: f64,
    /// Largest difference in counts between two strokes of the same speed
    /// group, in percent of the group's median: what the hand alone does.
    pub spread_percent: f64,
    /// 0-100, based on the number of strokes and the speed contrast only.
    pub confidence_percent: f32,
}

/// Strokes shorter than this (in counts) are noise, not a deliberate pass.
pub const MIN_STROKE_COUNTS: f64 = 50.0;
/// Minimum strokes in each speed group before a verdict is given.
pub const MIN_STROKES_PER_GROUP: usize = 3;
/// Fast strokes must be at least this many times faster than slow ones.
pub const MIN_SPEED_RATIO: f64 = 1.5;
/// Count ratios above 1 + this are reported as acceleration, below 1 - this
/// as lost counts.
pub const ACCEL_TOLERANCE: f64 = 0.15;
/// From this many strokes per group, one stroke may lie on the wrong side of
/// the other group: a single pass that went wrong must not hide a fault.
const ONE_EXCEPTION_FROM: usize = 5;
/// A stroke whose straight-line displacement is less than this fraction of
/// the path it travelled turned back on itself (by more than a quarter of
/// its length): two passes run together without the pause between them, or
/// a correction at the end. A hand's pass across the pad, curved and wobbly
/// as it is, stays well above it.
pub const MIN_STRAIGHTNESS: f64 = 0.6;
/// All passes cover the same distance, so a stroke with less than this share
/// of a full pass is no pass but a small movement between passes, such as
/// settling on the mark (see [`select_passes`] for the exception).
pub const MIN_PASS_SHARE: f64 = 0.25;
/// Strokes under this share of a full pass are a hand lying on the mouse:
/// not worth a mention.
const TREMBLE_SHARE: f64 = 0.01;
/// Reports in [`StrokeSample::fastest`].
const FASTEST_REPORTS: usize = 5;
/// A short stroke is quick when it was this much faster than the slowest
/// full pass: slower than any pass is a correction.
const QUICK_FACTOR: f64 = 1.2;

/// Length of the path in steps of at least `step` counts, so that neither
/// the staircase of one-count reports nor trembling lengthens it.
fn path_in_steps(deltas: &[(i32, i32)], step: f64) -> f64 {
    let (mut pos, mut last) = ((0i64, 0i64), (0i64, 0i64));
    let mut length = 0.0;
    let off = |a: (i64, i64), b: (i64, i64)| ((a.0 - b.0) as f64).hypot((a.1 - b.1) as f64);
    for &(dx, dy) in deltas {
        pos = (pos.0 + dx as i64, pos.1 + dy as i64);
        let moved = off(pos, last);
        if moved >= step {
            length += moved;
            last = pos;
        }
    }
    length + off(pos, last)
}

/// Measure a stroke, or `None` when it is too small to be a movement (under
/// [`MIN_STROKE_COUNTS`]).
pub fn stroke_sample(stroke: &Stroke) -> Option<StrokeSample> {
    let path = path_in_steps(&stroke.deltas, MIN_STROKE_COUNTS / 5.0);
    if path < MIN_STROKE_COUNTS {
        return None;
    }
    let (nx, ny) = stroke.net_displacement();
    let sizes: Vec<f64> = stroke
        .deltas
        .iter()
        .map(|&(dx, dy)| (dx as f64).hypot(dy as f64))
        .collect();
    let fastest = sizes
        .windows(FASTEST_REPORTS.min(sizes.len()))
        .map(|w| w.iter().sum::<f64>())
        .fold(0.0, f64::max);
    Some(StrokeSample {
        counts: nx.hypot(ny),
        // A stroke shorter than a millisecond counts as one, to avoid
        // dividing by zero
        secs: stroke.duration().max(0.001),
        fastest,
        path,
    })
}

/// The strokes of a run, sorted out.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Passes {
    /// The passes, in the order they were made.
    pub passes: Vec<StrokeSample>,
    /// Short movements between passes that were left out...
    pub short: usize,
    /// ... and how many of them were as quick as a pass.
    pub quick: usize,
    /// Movements that went there and back without a pause, left out.
    pub turned_back: usize,
}

/// Counts of a full pass: the largest stroke that at least two others come
/// near, so that one long stray movement does not make every pass look
/// short. The largest of all while there are too few to tell.
fn full_pass_counts(strokes: &[StrokeSample]) -> f64 {
    let mut counts: Vec<f64> = strokes.iter().map(|s| s.counts).collect();
    counts.sort_by(|a, b| b.total_cmp(a));
    counts
        .iter()
        .copied()
        .find(|&c| {
            let alike = counts.iter().filter(|&&o| (c / 2.0..=c * 2.0).contains(&o));
            alike.count() > 2
        })
        .or(counts.first().copied())
        .unwrap_or(0.0)
}

/// Sort out which strokes of a run (in the order they were made) are passes.
///
/// Strokes under [`MIN_PASS_SHARE`] of a full pass are left out, except when
/// they were passes: quick ones on which the sensor lost most of its counts,
/// or slow ones under a strong pointer acceleration. Those follow each other,
/// while small corrections come one after each full pass and are slow.
pub fn select_passes(strokes: &[StrokeSample]) -> Passes {
    let straight: Vec<StrokeSample> = strokes
        .iter()
        .copied()
        .filter(|s| !s.turns_back())
        .collect();
    let full = full_pass_counts(&straight);
    let is_full = |s: &StrokeSample| s.counts >= MIN_PASS_SHARE * full;
    let slowest = straight
        .iter()
        .filter(|s| is_full(s))
        .map(|s| s.fastest)
        .fold(f64::INFINITY, f64::min);
    let typical_secs = median(straight.iter().filter(|s| is_full(s)).map(|s| s.secs));
    let is_quick = |s: &StrokeSample| s.fastest > QUICK_FACTOR * slowest;
    let worth_a_mention = |s: &StrokeSample| s.counts >= TREMBLE_SHARE * full;
    let is_candidate = |s: &StrokeSample| {
        !is_full(s) && worth_a_mention(s) && (is_quick(s) || s.secs >= typical_secs)
    };

    let (mut candidates, mut after_a_pass) = (0, 0);
    let mut last_was_full = false;
    for s in &straight {
        if is_candidate(s) {
            candidates += 1;
            after_a_pass += usize::from(last_was_full);
            last_was_full = false;
        } else if is_full(s) {
            last_was_full = true;
        }
    }
    let keep_candidates = after_a_pass * 2 < candidates;

    let mut out = Passes {
        turned_back: strokes
            .iter()
            .filter(|s| s.turns_back() && s.path >= 2.0 * MIN_PASS_SHARE * full)
            .count(),
        ..Passes::default()
    };
    for s in straight {
        if is_full(&s) || (keep_candidates && is_candidate(&s)) {
            out.passes.push(s);
        } else if worth_a_mention(&s) {
            out.short += 1;
            out.quick += usize::from(is_quick(&s));
        }
    }
    out
}

fn median(values: impl Iterator<Item = f64>) -> f64 {
    median_in_place(&mut values.collect::<Vec<_>>()).unwrap_or(0.0)
}

/// Whether the counts of two groups of strokes do not overlap, one exception
/// aside when both have [`ONE_EXCEPTION_FROM`] strokes.
fn groups_apart(low: &[f64], high: &[f64]) -> bool {
    let sorted = |v: &[f64]| {
        let mut v = v.to_vec();
        v.sort_by(f64::total_cmp);
        v
    };
    let (low, high) = (sorted(low), sorted(high));
    let apart = |skip_low: usize, skip_high: usize| match (
        low.iter().rev().nth(skip_low),
        high.get(skip_high),
    ) {
        (Some(top), Some(bottom)) => top < bottom,
        _ => false,
    };
    let exception = low.len().min(high.len()) >= ONE_EXCEPTION_FROM;
    apart(0, 0) || (exception && (apart(1, 0) || apart(0, 1)))
}

/// Index of the first fast pass among passes sorted by duration, longest
/// first: where the durations drop the most, with [`MIN_STROKES_PER_GROUP`]
/// or more on either side. People do not make exactly as many slow passes as
/// fast ones, and a fast pass among the slow ones would hide a difference.
fn first_fast(sorted: &[StrokeSample]) -> usize {
    let n = sorted.len();
    let middle = (n / 2) as i64;
    (MIN_STROKES_PER_GROUP..=n - MIN_STROKES_PER_GROUP)
        .max_by(|&a, &b| {
            let drop = |i: usize| sorted[i - 1].secs / sorted[i].secs;
            let off_middle = |i: usize| (i as i64 - middle).abs();
            drop(a)
                .total_cmp(&drop(b))
                .then(off_middle(b).cmp(&off_middle(a)))
        })
        .unwrap_or(n / 2)
}

/// Sort out the strokes of a run and compare its slow passes with its fast
/// ones. `clipping`: reports pinned at the mouse's largest possible value
/// during the run, if any. `None` when there are not enough passes to form
/// two groups.
pub fn analyze_strokes(
    strokes: &[StrokeSample],
    clipping: Option<Clipping>,
) -> Option<AccelAnalysis> {
    compare_passes(&select_passes(strokes).passes, clipping)
}

/// Compare the slow passes against the fast ones. Every sample is taken for
/// a pass over the same distance. See [`analyze_strokes`].
pub fn compare_passes(
    passes: &[StrokeSample],
    clipping: Option<Clipping>,
) -> Option<AccelAnalysis> {
    if passes.len() < MIN_STROKES_PER_GROUP * 2 {
        return None;
    }
    let mut sorted = passes.to_vec();
    sorted.sort_by(|a, b| b.secs.total_cmp(&a.secs));
    let (slow, fast) = sorted.split_at(first_fast(&sorted));

    let counts = |group: &[StrokeSample]| group.iter().map(|s| s.counts).collect::<Vec<f64>>();
    let (slow_counts, fast_counts) = (counts(slow), counts(fast));
    // Medians throughout: robust to one wild stroke in either group.
    let slow_median_counts = median(slow_counts.iter().copied());
    let fast_median_counts = median(fast_counts.iter().copied());
    let slow_median_secs = median(slow.iter().map(|s| s.secs));
    let fast_median_secs = median(fast.iter().map(|s| s.secs));
    let speed_ratio = slow_median_secs / fast_median_secs.max(0.001);
    let factor = if slow_median_counts > 0.0 {
        fast_median_counts / slow_median_counts
    } else {
        1.0
    };
    let spread = |counts: &[f64], median: f64| {
        let top = counts.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let bottom = counts.iter().copied().fold(f64::INFINITY, f64::min);
        (top - bottom) / median.max(1.0) * 100.0
    };
    let spread_percent =
        spread(&slow_counts, slow_median_counts).max(spread(&fast_counts, fast_median_counts));

    let verdict = if speed_ratio < MIN_SPEED_RATIO {
        AccelVerdict::SpeedsTooSimilar
    } else if (factor - 1.0).abs() <= ACCEL_TOLERANCE {
        AccelVerdict::NoAcceleration
    } else if factor > 1.0 && groups_apart(&slow_counts, &fast_counts) {
        AccelVerdict::Acceleration
    } else if let (true, Some(clipping)) = (factor < 1.0, clipping) {
        AccelVerdict::ReportsFull(clipping)
    } else if factor < 1.0 && groups_apart(&fast_counts, &slow_counts) {
        AccelVerdict::LosesCounts
    } else {
        AccelVerdict::PassesDiffer
    };

    let group_confidence = (slow.len().min(fast.len()) as f32 / 6.0).min(1.0);
    let contrast_confidence = if speed_ratio >= MIN_SPEED_RATIO {
        (((speed_ratio - 1.0) / 2.0) as f32).clamp(0.5, 1.0)
    } else {
        0.25
    };

    Some(AccelAnalysis {
        verdict,
        factor,
        speed_ratio,
        slow_count: slow.len(),
        fast_count: fast.len(),
        slow_median_counts,
        fast_median_counts,
        slow_median_secs,
        fast_median_secs,
        spread_percent,
        confidence_percent: group_confidence * contrast_confidence * 100.0,
    })
}

/// A percentage for a "within N%" sentence: whole, rounded up, at least 1.
pub fn within_percent(percent: f64) -> f64 {
    // (0.04% is still "within 1%", and 2.0000001% is "within 2%")
    (percent - 1e-6).ceil().max(1.0)
}

impl AccelAnalysis {
    /// Headline of the result. `raw`: raw counts were measured, not the
    /// on-screen pointer.
    pub fn title(&self, raw: bool) -> String {
        match self.verdict {
            AccelVerdict::SpeedsTooSimilar => "Inconclusive - vary your speed more".to_string(),
            AccelVerdict::PassesDiffer => format!(
                "Inconclusive - your passes differ by up to {:.0}%",
                self.spread_percent
            ),
            AccelVerdict::NoAcceleration if raw => {
                "No Sensor/Firmware Acceleration Seen".to_string()
            }
            AccelVerdict::NoAcceleration => "No Pointer Acceleration Seen".to_string(),
            AccelVerdict::Acceleration if raw => {
                "Sensor/Firmware Acceleration DETECTED".to_string()
            }
            AccelVerdict::Acceleration => "Pointer Acceleration DETECTED".to_string(),
            AccelVerdict::LosesCounts => "Fast Passes LOSE Counts".to_string(),
            AccelVerdict::ReportsFull(_) => {
                "Inconclusive - the fast passes were too fast to report".to_string()
            }
        }
    }

    /// What the result means and what to do about it.
    pub fn advice(&self, raw: bool) -> String {
        let off = (self.factor - 1.0) * 100.0;
        match self.verdict {
            AccelVerdict::SpeedsTooSimilar => format!(
                "The fast passes were only {:.1}x as fast as the slow ones; at least {:.1}x is needed. Make the slow passes slower and the fast passes faster.",
                self.speed_ratio, MIN_SPEED_RATIO
            ),
            AccelVerdict::PassesDiffer => format!(
                "The fast passes typically gave {:.0}% {} counts, but passes made at the same speed already differ by up to {:.0}%, so this may only be your hand. Move between two marks or against a hard stop, and repeat.",
                off.abs(),
                if off > 0.0 { "more" } else { "fewer" },
                self.spread_percent
            ),
            AccelVerdict::NoAcceleration => {
                let mut text = format!(
                    "Slow and fast passes gave the same counts within {:.0}%, up to the speed of your fast passes.",
                    within_percent(off.abs())
                );
                if self.spread_percent > ACCEL_TOLERANCE * 100.0 {
                    text += &format!(
                        " But passes made at the same speed differ by up to {:.0}%, so a small difference would not show: use two marks or a hard stop to be sure.",
                        self.spread_percent
                    );
                }
                text
            }
            AccelVerdict::Acceleration => format!(
                "The fast passes gave {:.0}% more counts for the same distance. If they did not end beyond the mark, turn off {}.",
                off,
                if raw {
                    "acceleration, \"enhanced\" or smoothing modes in the mouse's own software or on-board settings"
                } else {
                    "pointer acceleration / \"enhance pointer precision\" in your OS and mouse software"
                }
            ),
            AccelVerdict::LosesCounts if raw => format!(
                "The fast passes gave {:.0}% fewer counts. If they did not stop short of the mark, the sensor is losing tracking at speed: try another mousepad or surface, or you may be moving faster than the mouse is rated for.",
                -off
            ),
            AccelVerdict::LosesCounts => format!(
                "The fast passes gave {:.0}% fewer counts. The pointer may have hit the screen edge, or the sensor is losing tracking at speed.",
                -off
            ),
            AccelVerdict::ReportsFull(clipping) => format!(
                "The fast passes gave {:.0}% fewer counts, but the mouse sent its largest possible report ({} counts) {} times: at this DPI it cannot report movement this fast, whatever the sensor does. Lower the DPI, raise the polling rate or make the fast passes slower, and repeat.",
                -off, clipping.limit, clipping.pinned
            ),
        }
    }
}

impl Passes {
    /// What was left out of the comparison and why, or `None`.
    pub fn left_out_note(&self) -> Option<String> {
        let were = |n: usize, what: &str| {
            if n == 1 {
                format!("1 {what} was")
            } else {
                format!("{n} {what}s were")
            }
        };
        let mut notes = Vec::new();
        if self.short > 0 {
            notes.push(format!(
                "{} left out: under {:.0}% of a full pass, usually a small correction after a pass.",
                were(self.short, "short movement"),
                MIN_PASS_SHARE * 100.0
            ));
        }
        if self.quick >= MIN_STROKES_PER_GROUP {
            notes.push(format!(
                "{} of them were as quick as a pass: if they covered the full distance, the sensor lost most of their counts.",
                self.quick
            ));
        }
        if self.turned_back > 0 {
            notes.push(format!(
                "{} left out for going there and back without a pause - pause after each pass.",
                were(self.turned_back, "movement")
            ));
        }
        (!notes.is_empty()).then(|| notes.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Passes over one distance as (counts, speed): the duration follows
    /// from the speed over the 800 counts a linear mouse would report.
    fn strokes(pairs: &[(f64, f64)]) -> Vec<StrokeSample> {
        pairs
            .iter()
            .map(|&(counts, velocity)| pass(counts, 800.0 / velocity, velocity))
            .collect()
    }

    fn pass(counts: f64, secs: f64, fastest: f64) -> StrokeSample {
        StrokeSample {
            counts,
            secs,
            fastest,
            path: counts * 1.05,
        }
    }

    fn verdict(samples: &[StrokeSample]) -> AccelVerdict {
        analyze_strokes(samples, None).unwrap().verdict
    }

    #[test]
    fn test_not_enough_strokes() {
        let s = strokes(&[(800.0, 500.0), (810.0, 2000.0), (790.0, 600.0)]);
        assert!(analyze_strokes(&s, None).is_none());
    }

    #[test]
    fn test_tiny_strokes_are_ignored() {
        let mut s = strokes(&[(800.0, 500.0), (810.0, 2000.0), (790.0, 600.0)]);
        s.extend(strokes(&[(5.0, 100.0), (9.0, 300.0), (3.0, 50.0)]));
        assert!(analyze_strokes(&s, None).is_none());
        // Under 1% of a pass it is only a hand resting on the mouse
        assert_eq!(select_passes(&s).passes.len(), 3);
        assert_eq!(select_passes(&s).short, 1);
    }

    #[test]
    fn test_no_acceleration_same_counts_at_all_speeds() {
        let s = strokes(&[
            (800.0, 400.0),
            (790.0, 450.0),
            (805.0, 500.0),
            (798.0, 1800.0),
            (812.0, 2000.0),
            (795.0, 2200.0),
        ]);
        let a = analyze_strokes(&s, None).unwrap();
        assert_eq!(a.verdict, AccelVerdict::NoAcceleration);
        assert!((a.factor - 1.0).abs() < 0.05);
        assert_eq!(a.slow_count, 3);
        assert_eq!(a.fast_count, 3);
        assert!(a.speed_ratio > 3.0);
        // The text names what was measured, not "at any speed"
        let text = a.advice(true);
        assert!(text.contains("same counts within 1%"), "{}", text);
        assert!(text.contains("up to the speed of your fast passes"));
    }

    #[test]
    fn test_positive_acceleration_detected() {
        let s = strokes(&[
            (800.0, 400.0),
            (790.0, 450.0),
            (805.0, 500.0),
            (1200.0, 1800.0),
            (1250.0, 2000.0),
            (1180.0, 2200.0),
        ]);
        let a = analyze_strokes(&s, None).unwrap();
        assert_eq!(a.verdict, AccelVerdict::Acceleration);
        assert!(a.factor > 1.4);
    }

    #[test]
    fn test_negative_acceleration_detected() {
        let s = strokes(&[
            (800.0, 400.0),
            (790.0, 450.0),
            (805.0, 500.0),
            (600.0, 1800.0),
            (620.0, 2000.0),
            (590.0, 2200.0),
        ]);
        let a = analyze_strokes(&s, None).unwrap();
        // Lost counts, not acceleration
        assert_eq!(a.verdict, AccelVerdict::LosesCounts);
        assert!(a.factor < 0.85);
        assert!(a.advice(true).contains("losing tracking"));
        // Reports at the format's limit explain it better than the sensor
        let clipping = Clipping {
            limit: 127,
            pinned: 40,
            fast_reports: 90,
        };
        let a = analyze_strokes(&s, Some(clipping)).unwrap();
        assert_eq!(a.verdict, AccelVerdict::ReportsFull(clipping));
        assert_eq!(a.verdict.label(), "inconclusive");
        let text = a.advice(true);
        assert!(text.contains("largest possible report (127 counts) 40 times"));
        assert!(!text.contains("mousepad"), "{}", text);
    }

    #[test]
    fn test_a_pass_that_lost_most_counts_is_still_a_fast_one() {
        // The sensor reports nothing above its speed limit: fast passes of
        // 0.3 s deliver a tenth of the 800 counts, at 270 counts/s on average
        // - slower than the slow passes, if speed were taken from the counts.
        let mut s: Vec<StrokeSample> = (0..5).map(|_| pass(800.0, 2.0, 8.0)).collect();
        s.extend((0..5).map(|i| pass(80.0 + 5.0 * i as f64, 0.3, 25.0)));
        let a = analyze_strokes(&s, None).unwrap();
        assert_eq!(a.verdict, AccelVerdict::LosesCounts);
        assert!(a.factor < 0.15, "{}", a.factor);
        assert!(a.speed_ratio > 6.0);
        // The same with a slow correction after every pass
        let settled: Vec<StrokeSample> =
            s.iter().flat_map(|&p| [p, pass(20.0, 0.15, 6.0)]).collect();
        assert_eq!(verdict(&settled), AccelVerdict::LosesCounts);
        assert_eq!(select_passes(&settled).short, 10);
    }

    #[test]
    fn test_corrections_after_passes_are_left_out() {
        // Settling on the mark after every pass: 20 strokes, 10 passes
        let settle = |secs: f64, fastest: f64| {
            let mut s = Vec::new();
            for i in 0..10 {
                let (t, v) = if i < 5 { (2.0, 12.0) } else { (0.4, 60.0) };
                s.push(pass(12_600.0, t, v));
                s.push(pass(120.0 + 10.0 * i as f64, secs, fastest));
            }
            s
        };
        let s = settle(0.15, 8.0);
        let a = analyze_strokes(&s, None).unwrap();
        assert_eq!(a.verdict, AccelVerdict::NoAcceleration);
        assert_eq!((a.slow_count, a.fast_count), (5, 5));
        // ... of which only those over 1% of a pass are worth a word
        let picked = select_passes(&s);
        assert_eq!((picked.passes.len(), picked.short), (10, 9));
        assert!(picked.left_out_note().unwrap().contains("9 short"));
        // Quick or slow, one after each full pass is a correction
        for s in [settle(0.1, 18.0), settle(3.0, 5.0)] {
            let a = analyze_strokes(&s, None).unwrap();
            assert_eq!(a.verdict, AccelVerdict::NoAcceleration, "{:?}", a);
        }
        // Even when no pass was fast enough for a verdict
        let same_speed: Vec<StrokeSample> = (0..6)
            .flat_map(|_| [pass(12_600.0, 2.0, 12.0), pass(300.0, 0.1, 18.0)])
            .collect();
        assert_eq!(verdict(&same_speed), AccelVerdict::SpeedsTooSimilar);
        let note = select_passes(&same_speed).left_out_note().unwrap();
        assert!(note.contains("6 of them were as quick as a pass"), "{note}");
    }

    #[test]
    fn test_strong_pointer_acceleration_does_not_hide_the_slow_passes() {
        // Slow passes at a fifth of the counts are passes, not corrections
        let mut s: Vec<StrokeSample> = (0..5).map(|_| pass(400.0, 2.0, 3.0)).collect();
        s.extend((0..5).map(|_| pass(2_000.0, 0.4, 60.0)));
        let a = analyze_strokes(&s, None).unwrap();
        assert_eq!(a.verdict, AccelVerdict::Acceleration);
        assert!((a.factor - 5.0).abs() < 1e-9);
    }

    #[test]
    fn test_a_difference_within_the_passes_own_scatter_is_inconclusive() {
        // The same speed gives 700-1000 counts: the hand misses the mark by
        // more than fast and slow passes differ
        let s = strokes(&[
            (700.0, 400.0),
            (760.0, 420.0),
            (800.0, 440.0),
            (850.0, 460.0),
            (1000.0, 480.0),
            (780.0, 2000.0),
            (900.0, 2100.0),
            (960.0, 2200.0),
            (1000.0, 2300.0),
            (1040.0, 2400.0),
        ]);
        let a = analyze_strokes(&s, None).unwrap();
        assert!(a.factor > 1.15);
        assert_eq!(a.verdict, AccelVerdict::PassesDiffer);
        assert_eq!(a.verdict.label(), "inconclusive");
        assert!(a.title(true).contains("differ by up to 38%"));
        assert!(a.advice(true).contains("20% more counts"));

        // Even passes, one of which went wrong: the fault still shows
        let mut s: Vec<StrokeSample> = (0..5).map(|_| pass(800.0, 2.0, 8.0)).collect();
        s.extend([1040.0, 1050.0, 1060.0, 1045.0, 790.0].map(|c| pass(c, 0.4, 40.0)));
        assert_eq!(verdict(&s), AccelVerdict::Acceleration);
        // ... but not from three passes each
        assert_eq!(verdict(&s[2..]), AccelVerdict::PassesDiffer);
    }

    #[test]
    fn test_uneven_numbers_of_slow_and_fast_passes() {
        // 4 slow and 9 fast passes: halves would put fast ones in the slow
        // group and call the difference scatter
        let mut s: Vec<StrokeSample> = (0..4).map(|_| pass(800.0, 2.0, 8.0)).collect();
        s.extend((0..9).map(|i| pass(1040.0 + i as f64, 0.4 + 0.01 * i as f64, 40.0)));
        let a = analyze_strokes(&s, None).unwrap();
        assert_eq!((a.slow_count, a.fast_count), (4, 9));
        assert_eq!(a.verdict, AccelVerdict::Acceleration);
    }

    #[test]
    fn test_stray_strokes_do_not_decide_the_verdict() {
        // A linear mouse: 5 slow and 5 fast passes of about 19000 counts,
        // plus a slow 3000-count move to the Stop button.
        let mut s: Vec<StrokeSample> = [
            (19_000.0, 9_000.0),
            (19_100.0, 10_000.0),
            (18_900.0, 11_000.0),
            (19_050.0, 12_000.0),
            (18_950.0, 13_000.0),
            (19_000.0, 60_000.0),
            (19_100.0, 70_000.0),
            (18_900.0, 80_000.0),
            (19_050.0, 90_000.0),
            (18_950.0, 100_000.0),
        ]
        .iter()
        .map(|&(counts, velocity)| pass(counts, counts / velocity, velocity / 200.0))
        .collect();
        s.push(pass(3_000.0, 0.75, 20.0));
        let a = analyze_strokes(&s, None).unwrap();
        assert_eq!(a.verdict, AccelVerdict::NoAcceleration, "{}", a.factor);
        assert!((a.factor - 1.0).abs() < 0.02);
        // A long stray movement does not make every pass look short
        s.push(pass(90_000.0, 1.0, 400.0));
        let a = analyze_strokes(&s, None).unwrap();
        assert_eq!(a.verdict, AccelVerdict::NoAcceleration, "{}", a.factor);
        assert_eq!(a.slow_count + a.fast_count, 11);

        // Two fast passes run together (out and back as one stroke)
        let mut s = strokes(&[(800.0, 400.0); 10]);
        s.extend(strokes(&[(800.0, 2_000.0); 6]));
        s.extend(strokes(&[(1_600.0, 1_900.0); 2]));
        let a = analyze_strokes(&s, None).unwrap();
        assert_eq!(a.verdict, AccelVerdict::NoAcceleration, "{}", a.factor);
        assert!(a.advice(true).contains("differ by up to 100%"));
    }

    fn stroke(deltas: Vec<(i32, i32)>) -> Stroke {
        Stroke {
            deltas,
            start: 0.0,
            end: 0.5,
        }
    }

    #[test]
    fn test_strokes_that_turn_back_are_not_passes() {
        // Out and back without a pause: twice the counts of one pass
        let mut out_and_back = vec![(8, 0); 100];
        out_and_back.extend(vec![(-8, 0); 100]);
        let out_and_back = stroke_sample(&stroke(out_and_back)).unwrap();
        assert!(out_and_back.turns_back());
        // A curved, wobbly pass with a small correction at the end is one
        let mut pass: Vec<(i32, i32)> = (0..200).map(|i| (3, [1, 0, -1, 0][i % 4])).collect();
        pass.extend((0..100).map(|i| (1, if i < 50 { 1 } else { 2 })));
        pass.extend(vec![(-1, 0); 30]);
        let sample = stroke_sample(&stroke(pass)).unwrap();
        assert!(!sample.turns_back());
        assert_eq!(stroke_sample(&stroke(vec![(1, 0); 20])), None);
        // Only the movement that is as long as a pass is worth a word
        let mut wiggle = out_and_back;
        wiggle.path = 60.0;
        let picked = select_passes(&[sample, out_and_back, wiggle]);
        assert_eq!((picked.passes.len(), picked.turned_back), (1, 1));
    }

    #[test]
    fn test_counts_are_the_way_from_start_to_end() {
        // 1000 counts, 100 too far, and back to the mark
        let mut deltas = vec![(5, 0); 220];
        deltas.extend(vec![(-5, 0); 20]);
        let s = stroke_sample(&stroke(deltas)).unwrap();
        assert_eq!(s.counts, 1000.0);
        // A slow slanted pass at 8000 Hz reports one count at a time: the
        // staircase is 41% longer than the way, and no turning back
        let deltas: Vec<(i32, i32)> = (0..2000)
            .map(|i| if i % 2 == 0 { (1, 0) } else { (0, 1) })
            .collect();
        let s = stroke_sample(&stroke(deltas)).unwrap();
        assert!((s.counts - 1000.0 * 2f64.sqrt()).abs() < 1.0);
        assert!(s.path < 1.05 * s.counts, "{}", s.path);
    }

    #[test]
    fn test_inconclusive_when_speeds_too_similar() {
        // All strokes at nearly the same speed: cannot judge, must not claim acceleration
        let s = strokes(&[
            (800.0, 1000.0),
            (900.0, 1010.0),
            (700.0, 1020.0),
            (1000.0, 1030.0),
            (850.0, 1040.0),
            (950.0, 1050.0),
        ]);
        let a = analyze_strokes(&s, None).unwrap();
        assert_eq!(a.verdict, AccelVerdict::SpeedsTooSimilar);
        assert!(!a.verdict.is_conclusive());
        assert!(a.confidence_percent < 50.0);
        assert!(a.advice(true).contains("at least 1.5x"));
    }

    #[test]
    fn test_confidence_grows_with_strokes() {
        let few = strokes(&[
            (800.0, 400.0),
            (800.0, 450.0),
            (800.0, 500.0),
            (800.0, 1800.0),
            (800.0, 2000.0),
            (800.0, 2200.0),
        ]);
        let mut many = few.clone();
        many.extend(few.clone());
        many.extend(few.clone());
        let a_few = analyze_strokes(&few, None).unwrap();
        let a_many = analyze_strokes(&many, None).unwrap();
        assert!(a_many.confidence_percent > a_few.confidence_percent);
        assert!(a_many.confidence_percent <= 100.0);
    }
}
