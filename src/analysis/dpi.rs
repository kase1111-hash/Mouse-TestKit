//! DPI accuracy rules shared by the GUI panel and the CLI test, and the
//! parsers of the numbers typed into both.
//!
//! A measurement is the straight-line distance in counts between two marks,
//! divided by the distance between them. How exactly a hand puts the mouse
//! on two marks limits what it can show, so every result carries that
//! placement error, and nothing smaller is held against the mouse.

use crate::analysis::polling::median_in_place;
use crate::analysis::stutter::Clipping;

pub const MM_PER_INCH: f64 = 25.4;
/// How far off the marks a careful hand places the mouse in total (start
/// plus end, about 1 mm each).
pub const PLACEMENT_ERROR_MM: f64 = 2.0;
/// Deviation (percent) up to which a DPI counts as accurate: real sensors
/// deviate by a few percent.
pub const ACCURATE_PCT: f64 = 5.0;
/// Deviation from which a DPI is far off rather than slightly.
const FAR_OFF_PCT: f64 = 10.0;
/// A measurement further off the DPI the user entered (percent) than this is
/// almost always the setup, not the sensor: a different DPI stage, a wrong
/// distance, or a missed mark.
const SETUP_ERROR_PCT: f64 = 25.0;
/// Below this many counts a sample is "no movement".
pub const MIN_SAMPLE_COUNTS: f64 = 10.0;
/// This many samples that agree rule out a slip of the hand.
pub const ENOUGH_SAMPLES: usize = 3;
/// Over a distance too short to judge, a reading off by more than this many
/// times the placement error is no longer put down to the hand.
const BEYOND_ANY_HAND: f64 = 3.0;

/// DPI settings mice commonly come with. Neighbours lie 10-25% apart, so a
/// mouse on the wrong stage looks like a badly calibrated one.
const COMMON_STAGES: [u32; 25] = [
    400, 500, 600, 800, 1000, 1200, 1600, 1800, 2000, 2400, 3000, 3200, 4000, 4800, 5000, 6000,
    6400, 8000, 10_000, 12_000, 16_000, 20_000, 26_000, 30_000, 32_000,
];
/// A reading this close (percent) to a stage fits it...
pub const STAGE_FIT_PCT: f64 = 4.0;
/// ... if it was taken over at least this distance; over a shorter one the
/// placement error alone reaches from one stage to the next.
const STAGE_MIN_DISTANCE_MM: f64 = 100.0;

/// Straight-line length of a displacement, in counts.
pub fn net_counts(dx: i64, dy: i64) -> f64 {
    (dx as f64).hypot(dy as f64)
}

/// Counts per inch for `counts` over `distance_mm`.
pub fn dpi_from_counts(counts: f64, distance_mm: f64) -> f64 {
    counts / (distance_mm / MM_PER_INCH)
}

/// Signed deviation of `measured` from `target`, in percent.
pub fn deviation_pct(measured: f64, target: f64) -> f64 {
    (measured / target - 1.0) * 100.0
}

/// What placing the mouse 1 mm off at each mark changes a result by, in
/// percent.
pub fn placement_error_pct(distance_mm: f64) -> f64 {
    PLACEMENT_ERROR_MM / distance_mm * 100.0
}

/// "+5.0%", "-3.2%", "0.0%"
pub fn signed_pct(percent: f64) -> String {
    if percent.abs() < 0.05 {
        "0.0%".to_string()
    } else {
        format!("{percent:+.1}%")
    }
}

/// What a measured DPI says about the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpiVerdict {
    /// Within [`ACCURATE_PCT`], over a distance that can show it.
    Accurate,
    /// The distance is so short that placing the mouse decides the result.
    TooShort,
    /// Just over the limit, by no more than placing the mouse explains.
    TooClose,
    /// The reading fits this other common DPI setting.
    OtherStage(u32),
    /// Too far off to be the sensor, or perhaps another DPI stage measured
    /// over too short a distance to tell.
    CheckSetup,
    SlightlyOff,
    FarOff,
    /// No majority of the samples agrees.
    SamplesDisagree,
    /// Nobody said what DPI the mouse is set to. A reading then proves
    /// nothing, not even one that fits the assumed DPI: a mouse set to 1000
    /// that counts 20% short reads 800.
    NotJudged,
}

impl DpiVerdict {
    /// One- to four-word rating for a table. `deviation`: signed percent.
    pub fn rating(self, deviation: f64) -> &'static str {
        match self {
            DpiVerdict::Accurate if deviation.abs() <= 2.0 => "Excellent",
            DpiVerdict::Accurate => "Good",
            DpiVerdict::TooShort => "Too short to judge",
            DpiVerdict::TooClose => "Too close to call",
            DpiVerdict::OtherStage(_) | DpiVerdict::CheckSetup => "Check setup",
            DpiVerdict::SlightlyOff => "Fair",
            DpiVerdict::FarOff => "Poor",
            DpiVerdict::SamplesDisagree => "Samples disagree",
            DpiVerdict::NotJudged => "Not judged",
        }
    }
}

/// The common DPI setting other than `target` that `measured` fits within
/// `tolerance` percent and better than `target`.
fn other_stage(measured: f64, target: f64, tolerance: f64) -> Option<u32> {
    let off = |stage: f64| (measured / stage).ln().abs();
    COMMON_STAGES
        .iter()
        .copied()
        .filter(|&s| deviation_pct(measured, f64::from(s)).abs() <= tolerance)
        .filter(|&s| off(f64::from(s)) < off(target))
        .min_by(|&a, &b| off(f64::from(a)).total_cmp(&off(f64::from(b))))
}

/// Judge one reading of a mouse set to `target` DPI.
pub fn judge(measured: f64, target: f64, distance_mm: f64) -> DpiVerdict {
    let deviation = deviation_pct(measured, target);
    let placement = placement_error_pct(distance_mm);
    // A short distance never says that the sensor is off
    if placement > ACCURATE_PCT {
        let by_hand = ACCURATE_PCT.hypot(BEYOND_ANY_HAND * placement);
        return if deviation.abs() <= by_hand {
            DpiVerdict::TooShort
        } else {
            DpiVerdict::CheckSetup
        };
    }
    if deviation.abs() <= ACCURATE_PCT {
        return DpiVerdict::Accurate;
    }
    // The sensor's tolerance and the hand's error are independent
    if deviation.abs() <= ACCURATE_PCT.hypot(placement) {
        return DpiVerdict::TooClose;
    }
    // (a hair of tolerance: 10 cm stored in inches)
    if distance_mm >= STAGE_MIN_DISTANCE_MM - 0.01 {
        if let Some(stage) = other_stage(measured, target, STAGE_FIT_PCT) {
            return DpiVerdict::OtherStage(stage);
        }
    } else if other_stage(measured, target, STAGE_FIT_PCT + placement).is_some() {
        return DpiVerdict::CheckSetup;
    }
    if deviation.abs() > SETUP_ERROR_PCT {
        DpiVerdict::CheckSetup
    } else if deviation.abs() < FAR_OFF_PCT {
        DpiVerdict::SlightlyOff
    } else {
        DpiVerdict::FarOff
    }
}

/// What a set of samples taken over the same distance adds up to.
#[derive(Debug, Clone, PartialEq)]
pub struct DpiSummary {
    pub samples: usize,
    /// Median of the samples (of two, their mean): one sample where the
    /// mouse was lifted or started off the mark must not decide the result.
    pub typical_dpi: f64,
    pub distance_mm: f64,
    /// See [`placement_error_pct`].
    pub placement_pct: f64,
    /// Difference between the highest and the lowest sample, in percent.
    pub spread_pct: f64,
    /// The samples differ by more than placing the mouse explains.
    pub disagree: bool,
    /// Not even a majority of them agrees, so that their median means nothing.
    pub no_majority: bool,
    /// The DPI set, the signed deviation (percent) from it and what that
    /// means; `None` when the user did not enter one.
    pub judged: Option<Judged>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Judged {
    pub target: f64,
    pub deviation_pct: f64,
    pub verdict: DpiVerdict,
}

/// Sum up the measured DPIs of samples taken over `distance_mm` with a mouse
/// set to `target`, or `None` without samples.
pub fn summarize(measured: &[f64], target: Option<f64>, distance_mm: f64) -> Option<DpiSummary> {
    let typical_dpi = median_in_place(&mut measured.to_vec())?;
    let highest = measured.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let lowest = measured.iter().copied().fold(f64::INFINITY, f64::min);
    let spread_pct = (highest - lowest) / typical_dpi.max(1.0) * 100.0;
    let placement_pct = placement_error_pct(distance_mm);
    // Each sample can be off by the placement error, in opposite directions
    let normal_spread = ACCURATE_PCT.max(2.0 * placement_pct);
    let disagree = spread_pct > normal_spread;
    // The median of all lies among the samples of a majority that agrees
    let no_majority = disagree && {
        let mut sorted = measured.to_vec();
        sorted.sort_by(f64::total_cmp);
        let majority = sorted.len() / 2 + 1;
        !sorted.windows(majority).any(|group| {
            (group[majority - 1] - group[0]) / typical_dpi.max(1.0) * 100.0 <= normal_spread
        })
    };
    let judged = target.map(|target| Judged {
        target,
        deviation_pct: deviation_pct(typical_dpi, target),
        verdict: if no_majority {
            DpiVerdict::SamplesDisagree
        } else {
            judge(typical_dpi, target, distance_mm)
        },
    });
    Some(DpiSummary {
        samples: measured.len(),
        typical_dpi,
        distance_mm,
        placement_pct,
        spread_pct,
        disagree,
        no_majority,
        judged,
    })
}

impl DpiSummary {
    /// The summary when nobody said that the mouse is set to the target:
    /// it reads as if there were none.
    pub fn if_assumed(mut self) -> Self {
        if let Some(judged) = &mut self.judged {
            judged.verdict = DpiVerdict::NotJudged;
        }
        self
    }

    /// Whether enough samples agree to rule out a slip of the hand.
    pub fn is_confirmed(&self) -> bool {
        self.samples >= ENOUGH_SAMPLES && !self.disagree
    }

    /// The result in one line, e.g. "Median of 3 samples: 812 DPI, +1.5% from
    /// 800 (±2.0% for placing the mouse by hand)".
    pub fn headline(&self) -> String {
        let what = match self.samples {
            1 => "1 sample".to_string(),
            2 => "Mean of 2 samples".to_string(),
            n => format!("Median of {n} samples"),
        };
        let deviation = match self.judged {
            Some(j) if j.verdict != DpiVerdict::NotJudged => {
                format!(", {} from {:.0}", signed_pct(j.deviation_pct), j.target)
            }
            _ => String::new(),
        };
        format!(
            "{}: {:.0} DPI{} (±{:.1}% for placing the mouse by hand)",
            what, self.typical_dpi, deviation, self.placement_pct
        )
    }

    /// What the result means and what to do about it.
    pub fn advice(&self) -> String {
        let mut text = match self.judged {
            Some(j) => self.judged_advice(j),
            None => self.unjudged_advice(),
        };
        if self.disagree {
            text += &format!(
                " The samples differ by {:.0}%, more than placing the mouse explains: at least one was probably lifted, moved too fast or started off the mark.",
                self.spread_pct
            );
            if self.no_majority {
                text += if self.samples < ENOUGH_SAMPLES {
                    " Take 3 or more samples, slowly and without lifting the mouse."
                } else {
                    " Take more, slowly and without lifting the mouse, until most of them agree."
                };
            }
        }
        text
    }

    fn unjudged_advice(&self) -> String {
        if self.no_majority {
            return "Not judged yet.".to_string();
        }
        let compare = format!(
            "This is not judged, as the DPI the mouse is set to was not entered: compare {:.0} with the one in the mouse's software or on its DPI button.",
            self.typical_dpi
        );
        if self.placement_pct > ACCURATE_PCT {
            format!("{compare} It is a rough value: {}", self.too_short())
        } else {
            format!(
                "{compare} Up to {ACCURATE_PCT:.0}% apart is normal. If it is more, enter that DPI and measure again."
            )
        }
    }

    /// Why a short distance proves little, and what to do.
    fn too_short(&self) -> String {
        format!(
            "over {} the result already changes by {:.1}% if the mouse is placed 1 mm off at each end. Measure over 10 cm (4 in) or more.",
            cm(self.distance_mm),
            self.placement_pct
        )
    }

    fn judged_advice(&self, j: Judged) -> String {
        // A sensor that is outrun, or reports that cannot hold the movement,
        // lose counts: they never read high
        let too_fast = if j.deviation_pct < 0.0 {
            " Moving faster than the sensor can follow also reads low."
        } else {
            ""
        };
        // Repeated samples tell a slip of the hand from the sensor
        let sensor = if self.is_confirmed() {
            format!(
                " Your {} samples agree: if the DPI stage and the distance are right, the sensor itself is off by that much.",
                self.samples
            )
        } else {
            " If 3 samples agree and the DPI stage and the distance are right, the sensor itself is off by that much.".to_string()
        };
        match j.verdict {
            DpiVerdict::Accurate => {
                format!("The DPI is accurate (within {ACCURATE_PCT:.0}% of the setting).")
            }
            DpiVerdict::TooShort => format!("Too short to judge: {}", self.too_short()),
            DpiVerdict::TooClose => format!(
                "Too close to call: just over the {ACCURATE_PCT:.0}% that counts as accurate, and placing the mouse 1 mm off at each end explains {:.1}%. Repeat over a longer distance.",
                self.placement_pct
            ),
            DpiVerdict::OtherStage(stage) => format!(
                "That fits another common DPI setting, {stage}: first check which DPI stage the mouse is on, then the distance, and repeat slowly.{too_fast}{sensor}"
            ),
            DpiVerdict::CheckSetup if self.distance_mm < STAGE_MIN_DISTANCE_MM - 0.01 => format!(
                "Check the setup: the mouse may be on another DPI stage than entered, or the distance or a mark may be wrong. Repeat slowly over 10 cm (4 in) or more to tell.{too_fast}"
            ),
            DpiVerdict::CheckSetup => format!(
                "Far more than a sensor deviates (a few percent). Check the setup: the mouse may be on another DPI stage than entered, or the distance or a mark may be wrong. Repeat slowly.{too_fast}"
            ),
            DpiVerdict::SlightlyOff | DpiVerdict::FarOff => format!(
                "{} off. Check the DPI stage, the distance and the marks, and repeat slowly.{too_fast}{sensor}",
                if j.verdict == DpiVerdict::FarOff { "Far" } else { "Slightly" }
            ),
            DpiVerdict::SamplesDisagree => "Not judged yet.".to_string(),
            DpiVerdict::NotJudged => self.unjudged_advice(),
        }
    }
}

/// Whether a sample came up short because the mouse's reports could not hold
/// the movement: some were pinned at their limit and counts are missing. (A
/// mouse that sends the rest later still measures right.) Without a target
/// nobody can tell, so the sample is not trusted.
pub fn spoiled_by_clipping(measured: f64, target: Option<f64>, clipping: Option<Clipping>) -> bool {
    clipping.is_some() && target.is_none_or(|t| deviation_pct(measured, t) < -ACCURATE_PCT)
}

/// Why such a sample is not recorded, and what to do.
pub fn clipping_note(measured: f64, clipping: Clipping) -> String {
    format!(
        "Not recorded ({:.0} DPI measured): the mouse sent its largest possible report ({} counts) {} times. At this DPI it cannot report movement this fast, so counts were lost. Move more slowly, lower the DPI or raise the polling rate.",
        measured, clipping.limit, clipping.pinned
    )
}

fn cm(mm: f64) -> String {
    format!("{:.1} cm", mm / 10.0)
}

// ── Numbers typed by the user ──────────────────────────────────────────

/// Digits with at most one decimal point or comma.
fn parse_decimal(text: &str) -> Option<f64> {
    let digits = |c: char| c.is_ascii_digit() || c == '.' || c == ',';
    if !text.chars().all(digits) {
        return None;
    }
    text.replace(',', ".").parse().ok()
}

/// Digits in groups of three, as in "1,600", "1.600", "12 800" or "1'600".
fn parse_grouped(text: &str) -> Option<f64> {
    let separator = text.chars().find(|c| !c.is_ascii_digit())?;
    if !(separator.is_whitespace() || ",.'’_".contains(separator)) {
        return None;
    }
    let groups: Vec<&str> = text.split(separator).collect();
    let digits = |g: &&str| g.chars().all(|c| c.is_ascii_digit());
    let (first, rest) = groups.split_first()?;
    let grouped = (1..=3).contains(&first.len())
        && !first.starts_with('0')
        && rest.iter().all(|g| g.len() == 3)
        && groups.iter().all(digits);
    if !grouped {
        return None;
    }
    groups.concat().parse().ok()
}

/// Parse a DPI value typed by the user, e.g. "1600", "1,600", "1 600",
/// "1.6k", "1,6k" or "1600 DPI" (CPI is accepted too). Accepts 50 to 100000.
pub fn parse_dpi(input: &str) -> Option<f64> {
    let s = input.trim().to_lowercase();
    let number = s
        .strip_suffix("dpi")
        .or_else(|| s.strip_suffix("cpi"))
        .unwrap_or(&s)
        .trim();
    // No mouse has 1.6 DPI: a separator before three digits groups them,
    // whichever it is, unless thousands are written as "k"
    let dpi = match number.strip_suffix('k') {
        Some(thousands) => parse_decimal(thousands.trim())? * 1000.0,
        None => parse_grouped(number).or_else(|| parse_decimal(number))?,
    };
    (50.0..=100_000.0).contains(&dpi).then_some(dpi)
}

/// Unit of a distance typed by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LengthUnit {
    Millimetres,
    Centimetres,
    Metres,
    Inches,
}

impl LengthUnit {
    pub fn mm(self) -> f64 {
        match self {
            LengthUnit::Millimetres => 1.0,
            LengthUnit::Centimetres => 10.0,
            LengthUnit::Metres => 1000.0,
            LengthUnit::Inches => MM_PER_INCH,
        }
    }
}

/// A distance typed by the user.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Distance {
    pub mm: f64,
    /// The unit typed, or `None` for a bare number.
    pub unit: Option<LengthUnit>,
}

/// Parse "10cm", "12,5 cm", "100 mm", "4in", "4\"" or a bare number, which
/// is in `bare` units. A comma is a decimal comma: no distance here needs a
/// thousands separator. The caller checks the range.
pub fn parse_distance(input: &str, bare: LengthUnit) -> Option<Distance> {
    let s = input.trim().to_lowercase();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
        .unwrap_or(s.len());
    let (number, unit) = s.split_at(split);
    let value = parse_decimal(number)?;
    let unit = match unit.trim().trim_end_matches('.') {
        "" => None,
        "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => {
            Some(LengthUnit::Millimetres)
        }
        "cm" | "cms" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => {
            Some(LengthUnit::Centimetres)
        }
        "m" | "meter" | "meters" | "metre" | "metres" => Some(LengthUnit::Metres),
        "in" | "ins" | "inch" | "inches" | "\"" | "”" | "″" | "''" => Some(LengthUnit::Inches),
        _ => return None,
    };
    Some(Distance {
        mm: value * unit.unwrap_or(bare).mm(),
        unit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISTANCE: f64 = 100.0;

    #[test]
    fn a_different_dpi_stage_is_a_setup_error() {
        // Twice or half the entered DPI, and the neighbouring stages, on
        // either side of the 25% that no sensor deviates by
        for (measured, target, stage) in [
            (1600.0, 800.0, 1600),
            (400.0, 800.0, 400),
            (1000.0, 800.0, 1000),
            (1010.0, 800.0, 1000),
            (1200.0, 1000.0, 1200),
            (1000.0, 1200.0, 1000),
            (1605.0, 1800.0, 1600),
            (1790.0, 1600.0, 1800),
        ] {
            assert_eq!(
                judge(measured, target, DISTANCE),
                DpiVerdict::OtherStage(stage),
                "{measured} for {target}"
            );
            // Over 2 in the hand's error reaches the next stage: not named,
            // but no fault either
            let verdict = judge(measured, target, 50.8);
            assert_eq!(verdict, DpiVerdict::CheckSetup, "{measured} for {target}");
        }
        assert_eq!(judge(820.0, 800.0, DISTANCE), DpiVerdict::Accurate);
        // Far off, but near no stage
        assert_eq!(judge(1100.0, 800.0, DISTANCE), DpiVerdict::CheckSetup);
        assert_eq!(judge(1337.0, 26_000.0, DISTANCE), DpiVerdict::CheckSetup);
    }

    #[test]
    fn a_sensor_that_is_off_is_still_named() {
        assert_eq!(judge(900.0, 800.0, DISTANCE), DpiVerdict::FarOff);
        assert_eq!(judge(700.0, 800.0, DISTANCE), DpiVerdict::FarOff);
        assert_eq!(judge(856.0, 800.0, DISTANCE), DpiVerdict::SlightlyOff);
        let s = summarize(&[896.0, 900.0, 905.0], Some(800.0), DISTANCE).unwrap();
        assert!(s.is_confirmed());
        let text = s.advice();
        assert!(text.contains("Your 3 samples agree"), "{}", text);
        assert!(text.contains("the sensor itself is off"), "{}", text);
        // One sample may be a slip of the hand
        let s = summarize(&[900.0], Some(800.0), DISTANCE).unwrap();
        assert!(!s.is_confirmed());
        assert!(s.advice().contains("If 3 samples agree"));
        // Even on a stage of another DPI, three samples point at the sensor
        // if the stage is right - but the stage comes first
        let s = summarize(&[1000.0; 3], Some(800.0), DISTANCE).unwrap();
        let text = s.advice();
        let (stage, sensor) = (text.find("DPI stage"), text.find("sensor itself"));
        assert!(stage.unwrap() < sensor.unwrap(), "{}", text);
        assert!(text.contains("1000"));
    }

    #[test]
    fn a_reading_is_not_judged_by_an_assumed_dpi() {
        // Healthy mice on settings nobody entered, and one that is set to
        // 1000 and counts 20% short: it must not be called accurate
        for dpi in [400.0, 760.0, 800.0, 842.0, 900.0, 1100.0, 1200.0, 26_000.0] {
            for (samples, mm) in [
                (vec![dpi; 3], DISTANCE),
                (vec![dpi], 300.0),
                (vec![dpi; 3], 25.4),
                (vec![dpi * 1.1, dpi * 0.9], DISTANCE),
            ] {
                let s = summarize(&samples, Some(800.0), mm).unwrap().if_assumed();
                let j = s.judged.unwrap();
                assert_eq!(j.verdict, DpiVerdict::NotJudged, "{dpi} over {mm} mm");
                assert_eq!(j.verdict.rating(j.deviation_pct), "Not judged");
                // The same words as when no DPI was entered in the CLI
                let unknown = summarize(&samples, None, mm).unwrap();
                assert_eq!(s.headline(), unknown.headline());
                let text = s.advice();
                assert_eq!(text, unknown.advice());
                assert!(!text.contains("accurate"), "{text}");
                let compare = text.contains(&format!("compare {dpi:.0} with"));
                if s.disagree {
                    // An average of two that contradict each other is
                    // nothing to compare
                    assert!(!compare && text.contains("Take 3 or more"), "{text}");
                } else {
                    assert!(compare, "{text}");
                    let rough = text.contains("over 10 cm (4 in) or more");
                    assert_eq!(rough, mm < 40.0, "{text}");
                    assert_eq!(text.contains("Up to 5% apart"), !rough, "{text}");
                }
            }
        }
    }

    #[test]
    fn the_distance_limits_what_can_be_said() {
        // An exact mouse placed 1 mm off at each end is never called off
        for mm in [12.7, 25.4, 39.0, 41.0, 50.8, 100.0, 300.0] {
            for sign in [-1.0, 1.0] {
                let measured = 800.0 * (1.0 + sign * placement_error_pct(mm) / 100.0);
                let verdict = judge(measured, 800.0, mm);
                let expected = if mm < 40.0 {
                    DpiVerdict::TooShort
                } else {
                    DpiVerdict::Accurate
                };
                assert_eq!(verdict, expected, "{} mm {}", mm, measured);
            }
        }
        // Over 1 cm even an exact reading proves nothing
        assert_eq!(judge(800.0, 800.0, 10.0), DpiVerdict::TooShort);
        // Over an inch a hand 1.5 mm off at each mark is no fault of the
        // sensor, and further off it is the setup
        for measured in [712.0, 717.0, 887.0, 896.0, 950.0, 1000.0, 600.0, 400.0] {
            let verdict = judge(measured, 800.0, 25.4);
            let expected = if (measured - 800.0f64).abs() < 190.0 {
                DpiVerdict::TooShort
            } else {
                DpiVerdict::CheckSetup
            };
            assert_eq!(verdict, expected, "{measured}");
        }
        // Just over the limit
        assert_eq!(judge(842.0, 800.0, DISTANCE), DpiVerdict::TooClose);
        assert_eq!(judge(842.0, 800.0, 300.0), DpiVerdict::SlightlyOff);
        // 6% over an inch is within the hand's error, over 10 cm it is not
        assert_eq!(judge(848.0, 800.0, 25.4), DpiVerdict::TooShort);
        assert_eq!(judge(848.0, 800.0, DISTANCE), DpiVerdict::SlightlyOff);
    }

    #[test]
    fn the_summary_is_signed_and_uses_the_median() {
        // 5% high and 5% low: right on average, but the two contradict each
        // other
        let s = summarize(&[840.0, 760.0], Some(800.0), DISTANCE).unwrap();
        assert_eq!(s.typical_dpi, 800.0);
        assert_eq!(
            s.headline(),
            "Mean of 2 samples: 800 DPI, 0.0% from 800 (±2.0% for placing the mouse by hand)"
        );
        let j = s.judged.unwrap();
        assert_eq!(j.verdict, DpiVerdict::SamplesDisagree);
        assert!(s.advice().contains("Take 3 or more"), "{}", s.advice());
        // Two good samples and one where the mouse was lifted near the end:
        // the mean (742) would read 7% low, the median is right
        let s = summarize(&[795.0, 640.0, 790.0], Some(800.0), DISTANCE).unwrap();
        assert_eq!(s.typical_dpi, 790.0);
        assert_eq!(s.judged.unwrap().verdict, DpiVerdict::Accurate);
        assert!(s.disagree && !s.is_confirmed());
        assert!(s.headline().contains("790 DPI, -1.2% from 800"));
        assert!(s.advice().contains("differ by 20%"), "{}", s.advice());
        // Without a DPI to compare with nothing is judged
        let s = summarize(&[812.0], None, DISTANCE).unwrap();
        assert!(s.judged.is_none());
        assert!(s.advice().contains("not judged"));
        assert_eq!(summarize(&[], None, DISTANCE), None);
    }

    #[test]
    fn samples_without_a_majority_are_not_judged() {
        // A sensor that was outrun, a mouse lifted in two samples of three,
        // and in three of five: the median fits a common stage by chance
        for samples in [
            &[273.0, 715.0, 516.0][..],
            &[726.0, 1000.0, 875.0],
            &[775.0, 1012.0, 1000.0, 624.0, 714.0],
            &[700.0, 705.0, 1000.0, 1005.0],
        ] {
            let s = summarize(samples, Some(1000.0), DISTANCE).unwrap();
            let verdict = s.judged.unwrap().verdict;
            assert_eq!(verdict, DpiVerdict::SamplesDisagree, "{samples:?}");
            assert!(s.disagree && s.no_majority);
            let text = s.advice();
            assert!(text.contains("until most of them agree"), "{text}");
            assert!(text.contains("moved too fast"), "{text}");
            assert!(!text.contains("setting"), "{text}");
            // Nor is there anything to compare when the DPI was not given
            let text = summarize(samples, None, DISTANCE).unwrap().advice();
            assert!(!text.contains("compare"), "{text}");
        }
        // A majority that agrees is judged, whatever the others say
        for (samples, verdict) in [
            (&[1003.0, 640.0, 990.0][..], DpiVerdict::Accurate),
            (&[1003.0, 640.0, 990.0, 512.0, 1010.0], DpiVerdict::Accurate),
            (&[886.0, 640.0, 890.0, 882.0], DpiVerdict::FarOff),
        ] {
            let s = summarize(samples, Some(1000.0), DISTANCE).unwrap();
            assert_eq!(s.judged.unwrap().verdict, verdict, "{samples:?}");
            assert!(s.disagree && !s.no_majority);
        }
    }

    #[test]
    fn only_a_low_reading_can_come_from_moving_too_fast() {
        for (samples, mm) in [
            (&[600.0][..], 50.0),
            (&[600.0], DISTANCE),
            (&[700.0], DISTANCE),
            (&[879.0; 3], DISTANCE),
            (&[930.0; 3], DISTANCE),
        ] {
            let low = summarize(samples, Some(1000.0), mm).unwrap().advice();
            // A sentence of its own
            let cause = " Moving faster than the sensor can follow also reads low.";
            assert!(low.contains(&format!(".{cause}")), "{low}");
        }
        for measured in [1000.0, 1100.0, 890.0] {
            let high = summarize(&[measured], Some(800.0), DISTANCE).unwrap();
            assert!(!high.advice().contains("faster than"), "{}", high.advice());
        }
    }

    #[test]
    fn a_clipped_sample_is_only_dropped_when_counts_are_missing() {
        let full = Clipping {
            limit: 127,
            pinned: 26,
            fast_reports: 60,
        };
        let clipping = Some(full);
        assert!(spoiled_by_clipping(1333.0, Some(1600.0), clipping));
        // The mouse sent the rest with later reports: the count is right
        assert!(!spoiled_by_clipping(1590.0, Some(1600.0), clipping));
        assert!(!spoiled_by_clipping(1333.0, Some(1600.0), None));
        // Nothing to compare with: it may read low
        assert!(spoiled_by_clipping(1333.0, None, clipping));
        let note = clipping_note(1333.0, full);
        assert!(note.contains("127 counts) 26 times"), "{}", note);
        assert!(note.contains("Move more slowly"));
    }

    #[test]
    fn test_parse_dpi() {
        assert_eq!(parse_dpi("1600\n"), Some(1600.0));
        // Typing the unit, a thousands separator or "k" is natural.
        assert_eq!(parse_dpi("1600 DPI\n"), Some(1600.0));
        assert_eq!(parse_dpi("1,600"), Some(1600.0));
        assert_eq!(parse_dpi("1 600"), Some(1600.0));
        assert_eq!(parse_dpi("1.600"), Some(1600.0));
        assert_eq!(parse_dpi("1'600"), Some(1600.0));
        assert_eq!(parse_dpi("26\u{a0}000 dpi"), Some(26000.0));
        assert_eq!(parse_dpi("1.6k"), Some(1600.0));
        assert_eq!(parse_dpi("26K DPI"), Some(26000.0));
        // A decimal comma, as typed in much of Europe
        assert_eq!(parse_dpi("3,2k"), Some(3200.0));
        assert_eq!(parse_dpi("1,600k"), Some(1600.0));
        assert_eq!(parse_dpi("12,000"), Some(12000.0));
        assert_eq!(parse_dpi("3200dpi"), Some(3200.0));
        assert_eq!(parse_dpi("400 cpi"), Some(400.0));
        // Half-typed numbers are not numbers yet
        for text in [
            "1", "16", "1,", "1,6", "1,60", "1 ", "1 60", "26 0", "26 00", "1.", "k",
        ] {
            assert_eq!(parse_dpi(text), None, "{}", text);
        }
        for text in [
            "", "dpi", "0", "-800", "lots", "1600000", "nan", "1e3", "0,800",
        ] {
            assert_eq!(parse_dpi(text), None, "{}", text);
        }
    }

    #[test]
    fn test_parse_distance_units() {
        let d = |s| parse_distance(s, LengthUnit::Centimetres).map(|d| d.mm);
        assert_eq!(d("10cm"), Some(100.0));
        assert_eq!(d(" 10 cm \n"), Some(100.0));
        assert_eq!(d("150mm"), Some(150.0));
        assert_eq!(d("4in"), Some(101.6));
        assert_eq!(d("4 inches"), Some(101.6));
        assert_eq!(d("4\""), Some(101.6));
        assert_eq!(d("4 in."), Some(101.6));
        assert_eq!(d("12.5CM"), Some(125.0));
        assert_eq!(d("12,5 cm"), Some(125.0));
        assert_eq!(d("15 centimeters"), Some(150.0));
        assert_eq!(d("0.5m"), Some(500.0));
        for text in ["", "abc", "10 furlongs", "1 0cm", "-5cm", "cm"] {
            assert_eq!(d(text), None, "{}", text);
        }
    }

    #[test]
    fn test_parse_distance_bare_number() {
        let bare = |unit| parse_distance("4", unit).unwrap();
        assert_eq!(bare(LengthUnit::Centimetres).mm, 40.0);
        assert_eq!(bare(LengthUnit::Inches).mm, 101.6);
        assert_eq!(bare(LengthUnit::Inches).unit, None);
    }
}
