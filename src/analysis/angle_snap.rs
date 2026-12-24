//! Angle snapping analysis
//!
//! Angle snapping ("prediction") firmware straightens near-horizontal or
//! near-vertical hand movements onto the axis. It acts only while the hand
//! moves within a few degrees of the axis, and a hand's line bends in and
//! out of that range, so whole lines rarely come out perfectly straight.
//!
//! The analysis therefore cuts each stroke (see
//! [`crate::analysis::strokes`]) into short stretches along its axis. A free
//! hand passes through every slight angle all the time; under snapping, a
//! stretch is either exactly on the axis or beyond the snap angle, with
//! hardly anything in between. Lines tilted 1-3 degrees show the difference
//! best; steeper ones are out of the firmware's reach and prove nothing.

use crate::analysis::strokes::path_in_steps;

/// Geometry of one stroke.
#[derive(Debug, Clone, PartialEq)]
pub struct StrokeShape {
    /// Path length in counts.
    pub length: f64,
    /// Direction of the net displacement in degrees, -180..180 (screen
    /// coordinates: positive y is down).
    pub angle_deg: f64,
    /// Angular distance to the nearest axis, 0..45 degrees.
    pub axis_deviation_deg: f64,
    /// Root-mean-square perpendicular distance of the path from its fitted line.
    pub rms_residual: f64,
    /// Largest perpendicular distance of any point from the fitted line.
    pub max_residual: f64,
    pub events: usize,
    /// Stretches without a single count across the axis...
    pub flat_stretches: usize,
    /// ... and stretches at more than 0 but under [`SLIGHT_DEG`] degrees to
    /// it. Steeper ones say nothing about snapping.
    pub slight_stretches: usize,
    /// It is several lines drawn without a pause between them.
    pub turns_back: bool,
}

impl StrokeShape {
    /// Stretches that snapping firmware would have acted on.
    pub fn judged_stretches(&self) -> usize {
        self.flat_stretches + self.slight_stretches
    }

    /// Whether the line ran close enough to an axis for long enough to show
    /// snapping.
    pub fn is_usable(&self) -> bool {
        self.judged_stretches() >= MIN_STRETCHES_PER_LINE
    }

    /// Whether most of a usable line lies exactly on the axis.
    pub fn is_straightened(&self) -> bool {
        self.is_usable()
            && self.flat_stretches as f64 >= SNAPPED_SHARE * self.judged_stretches() as f64
    }

    /// Whether it was a single line, but too steep for snapping to act on.
    fn is_too_tilted(&self) -> bool {
        !self.is_usable() && !self.turns_back && self.axis_deviation_deg > SLIGHT_DEG
    }

    /// Whether the line as a whole is within [`NEAR_AXIS_DEG`] of an axis.
    pub fn is_near_axis(&self) -> bool {
        self.axis_deviation_deg < NEAR_AXIS_DEG
    }

    /// The nearest axis: 0 = horizontal, 90 = vertical.
    pub fn nearest_axis(&self) -> f64 {
        let a = self.angle_deg.abs() % 180.0;
        if !(45.0..=135.0).contains(&a) {
            0.0
        } else {
            90.0
        }
    }
}

/// What a set of strokes shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapVerdict {
    /// The lines were straightened onto the axis.
    Snapping,
    /// The lines crossed the axis at slight angles, as a free hand does.
    NoneSeen,
    /// Inconclusive: more flat stretches than a hand usually draws, fewer
    /// than snapping leaves.
    Unclear,
    /// Inconclusive: the hand went from one line to the next without a pause.
    NoPauses,
    /// Inconclusive: the lines arrived in too few reports, as quick ones do
    /// over a slow connection.
    TooQuick,
    /// Inconclusive: the lines were too steep for snapping to act on.
    TooTilted,
    /// Inconclusive: too few or too short lines.
    TooFewLines,
}

/// Verdict for a set of strokes.
#[derive(Debug, Clone, PartialEq)]
pub struct AngleSnapAnalysis {
    pub verdict: SnapVerdict,
    /// Strokes with enough reports to look at.
    pub total_strokes: usize,
    /// Lines that were too quick for that.
    pub too_quick: usize,
    /// Strokes that are several lines drawn without a pause.
    pub without_pause: usize,
    /// Strokes within [`NEAR_AXIS_DEG`] of horizontal or vertical.
    pub near_axis_strokes: usize,
    /// Strokes tilted little enough to be judged (see
    /// [`StrokeShape::is_usable`]).
    pub usable_strokes: usize,
    /// Near-axis strokes that were straightened onto the axis.
    pub snapped_strokes: usize,
    /// Fraction of near-axis strokes that were snapped (0..1).
    pub snap_strength: f64,
    /// Stretches of the usable strokes at under [`SLIGHT_DEG`] to the axis.
    pub judged_stretches: usize,
    /// Fraction of them without any sideways count (0..1): what the verdict
    /// rests on.
    pub flat_share: f64,
    /// Axes (0 = horizontal, 90 = vertical) on which snapping was seen.
    pub dominant_angles: Vec<f64>,
}

/// Strokes shorter than this (counts) are too short to judge straightness.
pub const MIN_STROKE_LENGTH: f64 = 100.0;
/// Strokes need at least this many reports to be judged.
pub const MIN_STROKE_EVENTS: usize = 10;
/// A stroke whose ends are less than this share of its path apart turned
/// back on the way: it is not one line.
const MIN_STRAIGHTNESS: f64 = 0.8;
/// A stroke under this share of the longest one was no attempt at a line.
const MIN_LINE_SHARE: f64 = 0.25;
/// Lines this close to an axis count as near it in the results.
pub const NEAR_AXIS_DEG: f64 = 15.0;
/// A stretch is this many counts long along the axis, or this fraction of
/// the line if that is longer. Shorter ones would be flat by rounding: at 60
/// counts, one count of sideways movement is one degree.
const MIN_STRETCH_COUNTS: f64 = 60.0;
const STRETCHES_PER_LINE: f64 = 40.0;
/// Stretches steeper than this may lie beyond the snap angle.
pub const SLIGHT_DEG: f64 = 3.0;
/// Flat or slight stretches a line needs to be judged.
pub const MIN_STRETCHES_PER_LINE: usize = 3;
/// Lines and stretches needed for a verdict.
pub const MIN_NEAR_AXIS_STROKES: usize = 3;
pub const MIN_STRETCHES: usize = 20;
/// Share of flat stretches from which the lines were snapped. On simulated
/// mice from 400 to 30000 DPI, freehand lines at 1-3 degrees reach 20%;
/// snapping within 5 degrees or more leaves 80% and more. A very steady hand
/// within 0.3 degrees of the axis can reach 70%, but not on every line.
pub const SNAPPED_SHARE: f64 = 0.7;
/// ... and the share of the usable lines that must each reach it.
const SNAPPED_LINES_SHARE: f64 = 0.75;
/// From here to [`SNAPPED_SHARE`] it could be either.
pub const UNCLEAR_SHARE: f64 = 0.6;
/// How to draw the lines, for the instructions of both programs.
pub const TILT_ADVICE: &str = "barely tilted, 1-3 degrees: about 2-5 mm over 10 cm";
/// Slow enough for a mouse or window with 60 reports a second.
pub const SPEED_ADVICE: &str = "take about a second for each line";
pub const PAUSE_ADVICE: &str = "stop for half a second after each line";

/// Cut a line into stretches along its axis; returns how many are flat and
/// how many slight (see [`StrokeShape`]).
fn count_stretches(deltas: &[(i32, i32)]) -> (usize, usize) {
    let (sx, sy) = deltas.iter().fold((0i64, 0i64), |(x, y), &(dx, dy)| {
        (x + dx as i64, y + dy as i64)
    });
    let horizontal = sx.abs() >= sy.abs();
    let need = (sx.abs().max(sy.abs()) as f64 / STRETCHES_PER_LINE).max(MIN_STRETCH_COUNTS);
    let slight = SLIGHT_DEG.to_radians().tan();
    let (mut flat, mut slightly) = (0, 0);
    let (mut along, mut across) = (0i64, 0i64);
    for &(dx, dy) in deltas {
        let (a, b) = if horizontal { (dx, dy) } else { (dy, dx) };
        along += a as i64;
        across += b as i64;
        if along.abs() as f64 >= need {
            if across == 0 {
                flat += 1;
            } else if (across.abs() as f64) < slight * along.abs() as f64 {
                slightly += 1;
            }
            (along, across) = (0, 0);
        }
    }
    (flat, slightly)
}

/// Fit a line to the cumulative path of a stroke and measure its shape.
///
/// Returns `None` for strokes with fewer than [`MIN_STROKE_EVENTS`] reports
/// or shorter than [`MIN_STROKE_LENGTH`] counts.
pub fn stroke_shape(deltas: &[(i32, i32)]) -> Option<StrokeShape> {
    if deltas.len() < MIN_STROKE_EVENTS {
        return None;
    }
    // Cumulative positions, starting at the origin.
    let mut points: Vec<(f64, f64)> = Vec::with_capacity(deltas.len() + 1);
    let (mut x, mut y, mut length) = (0.0f64, 0.0f64, 0.0f64);
    points.push((x, y));
    for &(dx, dy) in deltas {
        x += dx as f64;
        y += dy as f64;
        length += ((dx as f64).powi(2) + (dy as f64).powi(2)).sqrt();
        points.push((x, y));
    }
    if length < MIN_STROKE_LENGTH {
        return None;
    }

    let angle_deg = y.atan2(x).to_degrees();
    let axis_deviation_deg = {
        let a = angle_deg.abs() % 90.0;
        a.min(90.0 - a)
    };

    // Principal direction of the point cloud (2x2 covariance eigenvector).
    let n = points.len() as f64;
    let (cx, cy) = points
        .iter()
        .fold((0.0, 0.0), |(ax, ay), &(px, py)| (ax + px, ay + py));
    let (cx, cy) = (cx / n, cy / n);
    let (mut sxx, mut syy, mut sxy) = (0.0f64, 0.0f64, 0.0f64);
    for &(px, py) in &points {
        let (ex, ey) = (px - cx, py - cy);
        sxx += ex * ex;
        syy += ey * ey;
        sxy += ex * ey;
    }
    // Direction of the largest eigenvector: angle = 0.5 * atan2(2*sxy, sxx - syy)
    let theta = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    let (ux, uy) = (theta.cos(), theta.sin());

    let mut sum_sq = 0.0f64;
    let mut max_residual = 0.0f64;
    for &(px, py) in &points {
        let (ex, ey) = (px - cx, py - cy);
        let perp = (ex * uy - ey * ux).abs();
        sum_sq += perp * perp;
        max_residual = max_residual.max(perp);
    }
    let rms_residual = (sum_sq / n).sqrt();
    let (flat_stretches, slight_stretches) = count_stretches(deltas);
    let path = path_in_steps(deltas, length / STRETCHES_PER_LINE);

    Some(StrokeShape {
        length,
        angle_deg,
        axis_deviation_deg,
        rms_residual,
        max_residual,
        events: deltas.len(),
        flat_stretches,
        slight_stretches,
        turns_back: x.hypot(y) < MIN_STRAIGHTNESS * path,
    })
}

/// What one finished stroke turned out to be.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Drawn(StrokeShape),
    /// Fewer than [`MIN_STROKE_EVENTS`] reports.
    TooQuick {
        events: usize,
    },
    /// Fewer than [`MIN_STROKE_LENGTH`] counts.
    TooShort {
        length: f64,
    },
}

/// The strokes of a run, sorted out.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Lines {
    shapes: Vec<StrokeShape>,
    /// Lengths of the strokes with too few reports.
    quick: Vec<f64>,
    short: usize,
}

impl Lines {
    /// Add a finished stroke, given by its reports.
    pub fn add(&mut self, deltas: &[(i32, i32)]) -> Line {
        let length = deltas
            .iter()
            .map(|&(dx, dy)| (dx as f64).hypot(dy as f64))
            .sum::<f64>();
        if let Some(shape) = stroke_shape(deltas) {
            self.shapes.push(shape.clone());
            Line::Drawn(shape)
        } else if length < MIN_STROKE_LENGTH {
            self.short += 1;
            Line::TooShort { length }
        } else {
            self.quick.push(length);
            Line::TooQuick {
                events: deltas.len(),
            }
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Strokes finished so far, judged or not.
    pub fn count(&self) -> usize {
        self.shapes.len() + self.quick.len() + self.short
    }

    /// Lines tilted little enough to show snapping.
    pub fn usable(&self) -> usize {
        self.shapes.iter().filter(|s| s.is_usable()).count()
    }

    /// One line about the run so far, with what was wrong with the strokes.
    pub fn progress(&self) -> String {
        let count = |what: fn(&StrokeShape) -> bool| self.shapes.iter().filter(|s| what(s)).count();
        let tilted = count(StrokeShape::is_too_tilted);
        let no_pause = count(|s| s.turns_back);
        let short = count(|s| !s.is_usable() && !s.turns_back) - tilted + self.short;
        let mut text = format!("Lines: {} | usable: {}", self.count(), self.usable());
        for (n, what) in [
            (tilted, "too tilted"),
            (self.quick.len(), "too quick"),
            (short, "too short"),
            (no_pause, "no pause"),
        ] {
            if n > 0 {
                text += &format!(" | {what}: {n}");
            }
        }
        text
    }

    /// Judge the lines.
    pub fn analyze(&self) -> AngleSnapAnalysis {
        let lengths = self.shapes.iter().map(|s| s.length);
        let longest = lengths
            .chain(self.quick.iter().copied())
            .fold(0.0, f64::max);
        let is_line = |length: f64| length >= MIN_LINE_SHARE * longest;
        let too_quick = self.quick.iter().filter(|&&l| is_line(l)).count();
        let lines = || self.shapes.iter().filter(|s| is_line(s.length));
        let half = |n: usize| n > 0 && n * 2 >= lines().count() + too_quick;
        let why_not = if half(lines().filter(|s| s.turns_back).count()) {
            SnapVerdict::NoPauses
        } else if half(too_quick) {
            SnapVerdict::TooQuick
        } else if half(lines().filter(|s| s.is_too_tilted()).count()) {
            SnapVerdict::TooTilted
        } else {
            SnapVerdict::TooFewLines
        };
        AngleSnapAnalysis {
            too_quick,
            ..analyze_shapes(&self.shapes, why_not)
        }
    }
}

/// Judge the shapes of the strokes. `why_not`: the verdict when they are too
/// few to tell.
fn analyze_shapes(shapes: &[StrokeShape], why_not: SnapVerdict) -> AngleSnapAnalysis {
    let near_axis = shapes.iter().filter(|s| s.is_near_axis()).count();
    let usable: Vec<&StrokeShape> = shapes.iter().filter(|s| s.is_usable()).collect();
    let snapped: Vec<&StrokeShape> = usable
        .iter()
        .copied()
        .filter(|s| s.is_straightened() && s.is_near_axis())
        .collect();
    let judged_stretches: usize = usable.iter().map(|s| s.judged_stretches()).sum();
    let flat: usize = usable.iter().map(|s| s.flat_stretches).sum();
    let flat_share = flat as f64 / judged_stretches.max(1) as f64;

    let verdict = if usable.len() >= MIN_NEAR_AXIS_STROKES && judged_stretches >= MIN_STRETCHES {
        // Firmware straightens every line; a very steady hand only some
        let most_lines = snapped.len() as f64 >= SNAPPED_LINES_SHARE * usable.len() as f64;
        if flat_share >= SNAPPED_SHARE && most_lines {
            SnapVerdict::Snapping
        } else if flat_share >= UNCLEAR_SHARE {
            SnapVerdict::Unclear
        } else {
            SnapVerdict::NoneSeen
        }
    } else {
        why_not
    };

    let mut dominant_angles: Vec<f64> = Vec::new();
    if verdict == SnapVerdict::Snapping {
        for s in &snapped {
            let axis = s.nearest_axis();
            if !dominant_angles.contains(&axis) {
                dominant_angles.push(axis);
            }
        }
        dominant_angles.sort_by(f64::total_cmp);
    }

    AngleSnapAnalysis {
        verdict,
        total_strokes: shapes.len(),
        too_quick: 0,
        without_pause: shapes.iter().filter(|s| s.turns_back).count(),
        near_axis_strokes: near_axis,
        usable_strokes: usable.len(),
        snapped_strokes: snapped.len(),
        snap_strength: snapped.len() as f64 / near_axis.max(1) as f64,
        judged_stretches,
        flat_share,
        dominant_angles,
    }
}

impl AngleSnapAnalysis {
    pub fn has_snapping(&self) -> bool {
        self.verdict == SnapVerdict::Snapping
    }

    /// Whether the lines allowed a judgement at all.
    pub fn is_conclusive(&self) -> bool {
        matches!(self.verdict, SnapVerdict::Snapping | SnapVerdict::NoneSeen)
    }

    /// Headline of the result.
    pub fn title(&self) -> &'static str {
        match self.verdict {
            SnapVerdict::Snapping => "Angle Snapping DETECTED",
            SnapVerdict::NoneSeen => "No hard angle snapping seen",
            SnapVerdict::Unclear => "Inconclusive - unusually straight lines",
            SnapVerdict::NoPauses => "Inconclusive - no pause between your lines",
            SnapVerdict::TooQuick => "Inconclusive - your lines were too quick",
            SnapVerdict::TooTilted => "Inconclusive - your lines were too tilted",
            SnapVerdict::TooFewLines => "Inconclusive - draw more or longer lines",
        }
    }

    /// The numbers behind the verdict.
    pub fn summary(&self) -> String {
        let mut text = format!(
            "Lines: {}, of which {} close enough to an axis to judge and {} straightened onto it.",
            self.total_strokes + self.too_quick,
            self.usable_strokes,
            self.snapped_strokes
        );
        if self.too_quick > 0 {
            text += &format!(" Too quick to judge: {}.", self.too_quick);
        }
        if self.without_pause > 0 {
            text += &format!(
                " Movements that went on to the next line without a pause: {}.",
                self.without_pause
            );
        }
        if self.judged_stretches > 0 {
            text += &format!(
                " {:.0}% of their nearly straight stretches had no sideways movement at all ({:.0}% or more, on nearly every line, means snapping).",
                self.flat_share * 100.0,
                SNAPPED_SHARE * 100.0
            );
        }
        text
    }

    /// What the result means and what to do about it.
    pub fn advice(&self) -> String {
        match self.verdict {
            SnapVerdict::Snapping => "If you drew freehand, turn off angle snapping / prediction in the mouse software. Lines along a ruler or a pad edge look the same: repeat freehand if you used one.".to_string(),
            SnapVerdict::NoneSeen => "Your lines kept their natural wobble. A correction that only softens the wobble, or acts within less than about 5 degrees of the axis, can go unnoticed here.".to_string(),
            SnapVerdict::Unclear => "A very steady hand and weak snapping look the same here. Repeat with longer freehand lines tilted 1-3 degrees, without a ruler or pad edge.".to_string(),
            SnapVerdict::NoPauses => format!(
                "Several lines became one movement, which cannot be judged. Draw 5 or more lines again and {PAUSE_ADVICE}."
            ),
            SnapVerdict::TooQuick => format!(
                "Fewer than {MIN_STROKE_EVENTS} reports arrived for a line, too few to judge it: this mouse or its connection sends only so many a second. Draw 5 or more lines of 5-10 cm again and {SPEED_ADVICE}."
            ),
            SnapVerdict::TooTilted => format!(
                "Snapping acts only within a few degrees of an axis, so steeper lines cannot show it. Draw them {TILT_ADVICE}."
            ),
            SnapVerdict::TooFewLines => format!(
                "Draw 5 or more freehand lines of 5-10 cm, {TILT_ADVICE}. Also {SPEED_ADVICE} and {PAUSE_ADVICE}."
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze_shapes(shapes: &[StrokeShape]) -> AngleSnapAnalysis {
        let lines = Lines {
            shapes: shapes.to_vec(),
            ..Lines::default()
        };
        lines.analyze()
    }

    /// Deterministic pseudo-random wobble in -1..=1 (no external crates).
    fn wobble(seed: &mut u64) -> i32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        ((*seed % 3) as i32) - 1
    }

    /// A freehand near-horizontal stroke: mostly (2,0) with occasional +-1 in y.
    fn human_stroke(seed: u64, events: usize) -> Vec<(i32, i32)> {
        let mut s = seed.max(1);
        (0..events)
            .map(|i| {
                let dy = if i % 4 == 0 { wobble(&mut s) } else { 0 };
                (2, dy)
            })
            .collect()
    }

    #[test]
    fn test_shape_rejects_short_strokes() {
        assert!(stroke_shape(&[(50, 0); 5]).is_none());
        assert!(stroke_shape(&[(1, 0); 30]).is_none()); // only 30 counts long
    }

    #[test]
    fn test_snapped_horizontal_stroke_is_perfectly_straight() {
        let deltas: Vec<(i32, i32)> = vec![(2, 0); 100];
        let shape = stroke_shape(&deltas).unwrap();
        assert!(shape.axis_deviation_deg < 1e-9);
        assert!(shape.rms_residual < 1e-9);
        assert!(shape.max_residual < 1e-9);
        assert!((shape.length - 200.0).abs() < 1e-9);
        assert_eq!((shape.flat_stretches, shape.slight_stretches), (3, 0));
        assert!(shape.is_straightened());
    }

    #[test]
    fn test_snapped_vertical_stroke() {
        let deltas: Vec<(i32, i32)> = vec![(0, -3); 60];
        let shape = stroke_shape(&deltas).unwrap();
        assert!((shape.angle_deg - -90.0).abs() < 1e-9);
        assert!(shape.axis_deviation_deg < 1e-9);
        assert!(shape.is_straightened());
        assert_eq!(shape.nearest_axis(), 90.0);
    }

    #[test]
    fn test_human_near_axis_stroke_is_not_snapped() {
        let shape = stroke_shape(&human_stroke(42, 150)).unwrap();
        assert!(shape.is_near_axis());
        assert!(shape.is_usable());
        assert!(shape.rms_residual > 0.3, "{}", shape.rms_residual);
        assert!(!shape.is_straightened(), "{:?}", shape);
    }

    #[test]
    fn test_diagonal_stroke_geometry() {
        let deltas: Vec<(i32, i32)> = vec![(2, 2); 60];
        let shape = stroke_shape(&deltas).unwrap();
        assert!((shape.angle_deg - 45.0).abs() < 1e-9);
        assert!((shape.axis_deviation_deg - 45.0).abs() < 1e-9);
        assert!(!shape.is_near_axis());
        assert!(!shape.is_usable());
    }

    #[test]
    fn test_residual_measures_perpendicular_wander() {
        // Straight in x, but y bulges out by 10 in the middle and returns.
        let mut deltas: Vec<(i32, i32)> = Vec::new();
        for i in 0..100 {
            let dy = if i < 25 || (50..75).contains(&i) {
                1
            } else {
                -1
            };
            deltas.push((2, dy));
        }
        let shape = stroke_shape(&deltas).unwrap();
        assert!(shape.max_residual > 5.0);
        assert!(shape.rms_residual > 1.0);
    }

    #[test]
    fn test_analyze_detects_snapping_on_axis_strokes() {
        let shapes: Vec<StrokeShape> = (0..4)
            .map(|_| stroke_shape(&vec![(2, 0); 200]).unwrap())
            .chain((0..2).map(|_| stroke_shape(&vec![(2, 2); 100]).unwrap()))
            .collect();
        let a = analyze_shapes(&shapes);
        assert!(a.has_snapping());
        assert_eq!(a.near_axis_strokes, 4);
        assert_eq!(a.snapped_strokes, 4);
        assert_eq!(a.dominant_angles, vec![0.0]);
        assert!((a.snap_strength - 1.0).abs() < 1e-9);
        assert!((a.flat_share - 1.0).abs() < 1e-9);
    }

    #[test]
    fn test_lines_snapped_for_part_of_their_length_are_detected() {
        // A hand's line bends past the snap angle now and then: exactly flat
        // for 400 counts, then steep for 100, and so on. It ends up tilted
        // and off its fitted line by many counts.
        let line: Vec<(i32, i32)> = (0..500)
            .map(|i| if i % 250 < 200 { (2, 0) } else { (4, 1) })
            .collect();
        let shape = stroke_shape(&line).unwrap();
        assert!(shape.axis_deviation_deg > 1.0 && shape.max_residual > 5.0);
        let a = analyze_shapes(&vec![shape; 4]);
        assert_eq!(a.verdict, SnapVerdict::Snapping, "{:?}", a);
        // Snapping is not claimed for certain: a ruler does the same
        assert!(a.advice().contains("ruler"));
    }

    #[test]
    fn test_steep_lines_prove_nothing() {
        // Lines at 7 degrees, as a mouse with a 5 degree snap reports them
        // too: not a clean result but a hint to tilt them less
        let line: Vec<(i32, i32)> = (0..400).map(|i| (2, i32::from(i % 4 == 0))).collect();
        let shape = stroke_shape(&line).unwrap();
        assert!(shape.is_near_axis() && !shape.is_usable());
        let a = analyze_shapes(&vec![shape; 6]);
        assert_eq!(a.verdict, SnapVerdict::TooTilted);
        assert!(!a.is_conclusive());
        assert!(a.advice().contains("1-3 degrees"), "{}", a.advice());
        assert!(!a.has_snapping());
    }

    #[test]
    fn test_unusually_straight_lines_are_not_judged() {
        // Two of three stretches flat: a very steady hand comes close
        let line: Vec<(i32, i32)> = (0..360).map(|i| (2, i32::from(i % 90 == 0))).collect();
        let a = analyze_shapes(&vec![stroke_shape(&line).unwrap(); 4]);
        assert!((a.flat_share - 2.0 / 3.0).abs() < 0.01, "{}", a.flat_share);
        assert_eq!(a.verdict, SnapVerdict::Unclear);
        assert!(!a.is_conclusive());

        // Nor when half of the lines came out flat and the others did not
        let flat = stroke_shape(&vec![(2, 0); 600]).unwrap();
        let shapes: Vec<StrokeShape> = (0..8)
            .map(|i| {
                if i % 2 == 0 {
                    flat.clone()
                } else {
                    stroke_shape(&line).unwrap()
                }
            })
            .collect();
        let a = analyze_shapes(&shapes);
        assert!(a.flat_share > SNAPPED_SHARE, "{}", a.flat_share);
        assert_eq!(a.verdict, SnapVerdict::Unclear);
    }

    #[test]
    fn test_analyze_human_strokes_no_snapping() {
        let shapes: Vec<StrokeShape> = (1..=6)
            .map(|seed| stroke_shape(&human_stroke(seed * 7919, 150)).unwrap())
            .collect();
        let a = analyze_shapes(&shapes);
        assert_eq!(
            a.verdict,
            SnapVerdict::NoneSeen,
            "six near-axis strokes should be conclusive"
        );
        assert_eq!(a.title(), "No hard angle snapping seen");
        assert_eq!(a.snapped_strokes, 0);
        assert!(a.dominant_angles.is_empty());
    }

    #[test]
    fn test_analyze_inconclusive_without_near_axis_strokes() {
        let shapes: Vec<StrokeShape> = (0..5)
            .map(|_| stroke_shape(&vec![(2, 2); 100]).unwrap())
            .collect();
        let a = analyze_shapes(&shapes);
        assert!(!a.is_conclusive());
        assert!(!a.has_snapping());
        assert_eq!(a.total_strokes, 5);
        assert_eq!(a.near_axis_strokes, 0);
    }

    #[test]
    fn test_the_reason_for_no_verdict_is_named() {
        let run = |strokes: &[Vec<(i32, i32)>]| {
            let mut lines = Lines::default();
            for s in strokes {
                lines.add(s);
            }
            let a = lines.analyze();
            assert!(!a.is_conclusive(), "{a:?}");
            (a, lines.progress())
        };
        // 1200 counts each, 1.5 degrees off the axis
        let quick = vec![(150, 4); 8];
        let there: Vec<(i32, i32)> = (0..600).map(|i| (2, i32::from(i % 38 == 0))).collect();
        let back: Vec<(i32, i32)> = there.iter().map(|&(x, y)| (-x, y)).collect();
        let steep = vec![(20, 3); 60];

        let (a, progress) = run(&vec![quick.clone(); 7]);
        assert_eq!(a.verdict, SnapVerdict::TooQuick);
        assert!(a.summary().starts_with("Lines: 7,"), "{}", a.summary());
        assert!(a.summary().contains("Too quick to judge: 7"));
        assert!(a.advice().contains("about a second"), "{}", a.advice());
        assert!(progress.contains("too quick: 7"), "{progress}");

        // One line drawn a little too steep does not make the others so
        let mut strokes = vec![quick.clone(); 5];
        strokes.push(steep.clone());
        assert_eq!(run(&strokes).0.verdict, SnapVerdict::TooQuick);

        // To and fro in one movement, also when it ends where it began
        for n in [2, 3, 6] {
            let stroke: Vec<(i32, i32)> = (0..n)
                .flat_map(|i| if i % 2 == 0 { &there } else { &back })
                .copied()
                .collect();
            let (a, progress) = run(&[stroke]);
            assert_eq!(a.verdict, SnapVerdict::NoPauses, "{n}: {a:?}");
            assert!(a.advice().contains("half a second"), "{}", a.advice());
            assert!(progress.contains("no pause: 1"), "{progress}");
        }
        // One line across and one down, run together, are not a tilted one
        let mut corner = there.clone();
        corner.extend(there.iter().map(|&(x, y)| (y, x)));
        assert_eq!(run(&[corner]).0.verdict, SnapVerdict::NoPauses);

        // Small movements between tilted lines change nothing
        let mut strokes = vec![steep; 5];
        strokes.extend(vec![vec![(30, 1); 5]; 8]);
        let (a, _) = run(&strokes);
        assert_eq!(a.verdict, SnapVerdict::TooTilted, "{a:?}");

        // A wobbly line that ends in a small hook is one line
        let mut hooked = human_stroke(42, 600);
        hooked.extend(vec![(-2, 0); 50]);
        assert!(!stroke_shape(&hooked).unwrap().turns_back);
    }

    #[test]
    fn test_a_line_of_few_reports_is_judged() {
        // A quarter of a second over Bluetooth at 60 reports a second
        let hand: Vec<(i32, i32)> = [3, 1, 5, 2, 4, 1, 6, 3, 2, 5, 1, 4, 3, 2]
            .map(|dy| (110, dy))
            .to_vec();
        let mut lines = Lines::default();
        for _ in 0..5 {
            assert!(matches!(lines.add(&hand), Line::Drawn(_)));
        }
        assert_eq!(lines.analyze().verdict, SnapVerdict::NoneSeen);
        let mut lines = Lines::default();
        for _ in 0..5 {
            lines.add(&[(110, 0); 14]);
        }
        assert_eq!(lines.analyze().verdict, SnapVerdict::Snapping);
    }

    #[test]
    fn test_analyze_reports_both_axes() {
        let shapes: Vec<StrokeShape> = (0..2)
            .map(|_| stroke_shape(&vec![(2, 0); 200]).unwrap())
            .chain((0..2).map(|_| stroke_shape(&vec![(0, 2); 200]).unwrap()))
            .collect();
        let a = analyze_shapes(&shapes);
        assert!(a.has_snapping());
        assert_eq!(a.dominant_angles, vec![0.0, 90.0]);
    }
}
