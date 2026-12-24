//! Stroke segmentation
//!
//! Splits a stream of relative motion reports into "strokes": runs of
//! continuous movement separated by pauses. Several tests (acceleration,
//! angle snapping, the automated diagnostics) reason about whole strokes
//! rather than individual reports, because a single report at 1000 Hz is
//! only one or two counts and carries almost no shape or speed information.

/// Length of a path in steps of at least `step` counts, so that neither the
/// staircase of one-count reports nor trembling lengthens it.
pub fn path_in_steps(deltas: &[(i32, i32)], step: f64) -> f64 {
    let (mut pos, mut last) = ((0i64, 0i64), (0i64, 0i64));
    let mut length = 0.0;
    for &(dx, dy) in deltas {
        pos = (pos.0 + dx as i64, pos.1 + dy as i64);
        let moved = distance(pos, last);
        if moved >= step {
            length += moved;
            last = pos;
        }
    }
    length + distance(pos, last)
}

/// A run of continuous movement.
#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    /// Per-report (dx, dy) counts in order of arrival.
    pub deltas: Vec<(i32, i32)>,
    /// Timestamp (seconds) of the first report.
    pub start: f64,
    /// Timestamp (seconds) of the last report.
    pub end: f64,
}

impl Stroke {
    /// Sum of per-report magnitudes (counts travelled along the path).
    pub fn path_length(&self) -> f64 {
        self.deltas
            .iter()
            .map(|&(dx, dy)| ((dx as f64).powi(2) + (dy as f64).powi(2)).sqrt())
            .sum()
    }

    /// Straight-line displacement from start to end, in counts.
    pub fn net_displacement(&self) -> (f64, f64) {
        let (sx, sy) = self
            .deltas
            .iter()
            .fold((0i64, 0i64), |(ax, ay), &(dx, dy)| {
                (ax + dx as i64, ay + dy as i64)
            });
        (sx as f64, sy as f64)
    }

    /// Duration in seconds between the first and last report.
    pub fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    /// Average speed in counts per second. A stroke shorter than one
    /// millisecond is treated as one millisecond long to avoid division by zero.
    pub fn velocity(&self) -> f64 {
        self.path_length() / self.duration().max(0.001)
    }

    pub fn events(&self) -> usize {
        self.deltas.len()
    }
}

/// A hand resting on the mouse trembles, and a sensitive sensor reports it,
/// so waiting for silence is not enough. The mouse also counts as at rest
/// when, for as long as the gap, it stays within this share of the distance
/// the stroke has covered (1 mm of a 20 cm pass)...
const REST_EXTENT_SHARE: f64 = 0.005;
/// ... and within this share of the way it covers in that time on average,
/// so that a slow pass is never taken for rest.
const REST_SPEED_SHARE: f64 = 0.05;
/// Trembling before a stroke is cut off its start only up to this share of
/// the stroke: a stop further on is part of the movement.
const LEAD_IN_SHARE: f64 = 0.03;

/// Groups motion reports into strokes separated by pauses longer than
/// `gap_s`: no report at all, or no more than the trembling of a resting
/// hand (see [`REST_EXTENT_SHARE`]).
#[derive(Debug)]
pub struct StrokeSegmenter {
    gap_s: f64,
    current: Option<Recording>,
}

/// The stroke in progress.
#[derive(Debug)]
struct Recording {
    stroke: Stroke,
    /// Time of each report.
    times: Vec<f64>,
    /// Counts from the start, now and at the farthest.
    pos: (i64, i64),
    extent: f64,
    /// When the mouse was last nearer to the start than to its farthest
    /// point: trembling before a stroke, however long, is not part of its
    /// time.
    set_off: f64,
    /// Where the mouse last was before it stayed within the rest radius:
    /// position, time, and the number of reports up to then.
    anchor: (i64, i64),
    anchor_t: f64,
    anchor_reports: usize,
    /// How far (counts) the mouse may get and still only settle after the
    /// stroke before this; zero for a movement that began after a silence.
    settling: f64,
}

fn distance(a: (i64, i64), b: (i64, i64)) -> f64 {
    ((a.0 - b.0) as f64).hypot((a.1 - b.1) as f64)
}

impl Recording {
    fn new(t: f64, dx: i32, dy: i32, gap_s: f64) -> Self {
        let mut r = Recording {
            stroke: Stroke {
                deltas: Vec::new(),
                start: t,
                end: t,
            },
            times: Vec::new(),
            pos: (0, 0),
            extent: 0.0,
            set_off: t,
            anchor: (0, 0),
            anchor_t: t,
            anchor_reports: 0,
            settling: 0.0,
        };
        r.push(t, dx, dy, gap_s);
        r
    }

    /// How far (counts) the mouse may move and still be at rest.
    fn rest_radius(&self, gap_s: f64) -> f64 {
        let secs = (self.stroke.end - self.set_off).max(gap_s);
        self.extent * REST_EXTENT_SHARE.min(REST_SPEED_SHARE * gap_s / secs)
    }

    fn push(&mut self, t: f64, dx: i32, dy: i32, gap_s: f64) {
        self.stroke.deltas.push((dx, dy));
        self.stroke.end = t;
        self.times.push(t);
        self.pos = (self.pos.0 + dx as i64, self.pos.1 + dy as i64);
        let from_start = distance(self.pos, (0, 0));
        self.extent = self.extent.max(from_start);
        if from_start < self.extent / 2.0 {
            self.set_off = t;
        }
        if distance(self.pos, self.anchor) > self.rest_radius(gap_s) {
            self.anchor = self.pos;
            self.anchor_t = t;
            self.anchor_reports = self.stroke.deltas.len();
        }
    }

    /// End the stroke where the mouse came to rest. What it did since starts
    /// the next recording.
    fn split_at_rest(mut self, gap_s: f64) -> (Option<Stroke>, Option<Recording>) {
        let settling = self.settling.max(self.rest_radius(gap_s));
        let deltas = self.stroke.deltas.split_off(self.anchor_reports);
        let times = self.times.split_off(self.anchor_reports);
        self.stroke.end = self.anchor_t;
        let mut rest: Option<Recording> = None;
        for (&(dx, dy), &t) in deltas.iter().zip(&times) {
            match &mut rest {
                Some(r) => r.push(t, dx, dy, gap_s),
                None => rest = Some(Recording::new(t, dx, dy, gap_s)),
            }
        }
        if let Some(r) = &mut rest {
            r.settling = settling;
        }
        (self.finish(gap_s), rest)
    }

    /// The finished stroke, without the trembling of a hand that rested on
    /// the mouse before it set off. None if the mouse only settled after the
    /// stroke before: the last counts of a soft stop are no stroke.
    fn finish(mut self, gap_s: f64) -> Option<Stroke> {
        if self.extent <= self.settling {
            return None;
        }
        let radius = self.rest_radius(gap_s);
        let (mut pos, mut anchor) = ((0i64, 0i64), (0i64, 0i64));
        let mut anchor_t = self.stroke.start;
        let mut cut = 0;
        for (i, (&(dx, dy), &t)) in self.stroke.deltas.iter().zip(&self.times).enumerate() {
            pos = (pos.0 + dx as i64, pos.1 + dy as i64);
            if distance(pos, anchor) > radius {
                if t - anchor_t > gap_s {
                    cut = i;
                }
                anchor = pos;
                anchor_t = t;
            }
            if distance(pos, (0, 0)) > LEAD_IN_SHARE * self.extent {
                break;
            }
        }
        if cut > 0 {
            self.stroke.deltas.drain(..cut);
            self.stroke.start = self.times[cut];
        }
        Some(self.stroke)
    }
}

impl StrokeSegmenter {
    /// `gap_s` is the pause (in seconds) that ends a stroke.
    pub fn new(gap_s: f64) -> Self {
        Self {
            gap_s,
            current: None,
        }
    }

    /// Feed one motion report. Returns the previous stroke when the mouse
    /// has paused since: this report comes after a gap, or the mouse has
    /// only trembled for as long.
    pub fn feed(&mut self, t: f64, dx: i32, dy: i32) -> Option<Stroke> {
        if dx == 0 && dy == 0 {
            return None;
        }
        let gap_s = self.gap_s;
        let Some(mut cur) = self.current.take() else {
            self.current = Some(Recording::new(t, dx, dy, gap_s));
            return None;
        };
        if t - cur.stroke.end > gap_s {
            self.current = Some(Recording::new(t, dx, dy, gap_s));
            return cur.finish(gap_s);
        }
        cur.push(t, dx, dy, gap_s);
        self.current = Some(cur);
        self.end_at_rest(t)
    }

    /// Advance time without a report. Returns the current stroke if the
    /// mouse has been at rest for longer than the gap.
    pub fn tick(&mut self, now: f64) -> Option<Stroke> {
        if self
            .current
            .as_ref()
            .is_some_and(|cur| now - cur.stroke.end > self.gap_s)
        {
            return self.flush();
        }
        self.end_at_rest(now)
    }

    /// End the stroke if the mouse has not left the rest radius for longer
    /// than the gap.
    fn end_at_rest(&mut self, now: f64) -> Option<Stroke> {
        let cur = self
            .current
            .take_if(|cur| now - cur.anchor_t > self.gap_s)?;
        let (stroke, rest) = cur.split_at_rest(self.gap_s);
        self.current = rest;
        stroke
    }

    /// The stroke currently being recorded, if any.
    pub fn in_progress(&self) -> Option<&Stroke> {
        self.current.as_ref().map(|cur| &cur.stroke)
    }

    /// Force-finish and return whatever stroke is in progress.
    pub fn flush(&mut self) -> Option<Stroke> {
        self.current.take()?.finish(self.gap_s)
    }

    pub fn reset(&mut self) {
        self.current = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stroke_geometry() {
        let s = Stroke {
            deltas: vec![(3, 4), (3, 4)],
            start: 1.0,
            end: 1.5,
        };
        assert!((s.path_length() - 10.0).abs() < 1e-9);
        assert_eq!(s.net_displacement(), (6.0, 8.0));
        assert!((s.duration() - 0.5).abs() < 1e-9);
        assert!((s.velocity() - 20.0).abs() < 1e-9);
        assert_eq!(s.events(), 2);
    }

    #[test]
    fn test_velocity_of_instant_stroke_is_finite() {
        let s = Stroke {
            deltas: vec![(5, 0)],
            start: 2.0,
            end: 2.0,
        };
        assert!(s.velocity().is_finite());
        assert!(s.velocity() > 0.0);
    }

    #[test]
    fn test_segmenter_splits_on_gap() {
        let mut seg = StrokeSegmenter::new(0.2);
        assert_eq!(seg.feed(0.000, 1, 0), None);
        assert_eq!(seg.feed(0.001, 1, 0), None);
        assert_eq!(seg.feed(0.002, 1, 1), None);
        // 0.5 s later -> new stroke, previous one returned
        let first = seg.feed(0.502, 2, 0).expect("first stroke should finish");
        assert_eq!(first.deltas, vec![(1, 0), (1, 0), (1, 1)]);
        assert_eq!(first.start, 0.0);
        assert_eq!(first.end, 0.002);
        assert_eq!(seg.in_progress().map(|s| s.deltas.len()), Some(1));
        let last = seg.flush().unwrap();
        assert_eq!(last.deltas, vec![(2, 0)]);
        assert!(seg.in_progress().is_none());
    }

    #[test]
    fn test_segmenter_tick_finishes_stroke_after_pause() {
        let mut seg = StrokeSegmenter::new(0.2);
        seg.feed(0.0, 1, 0);
        assert_eq!(seg.tick(0.1), None);
        let s = seg.tick(0.3).expect("stroke should end after gap");
        assert_eq!(s.deltas, vec![(1, 0)]);
        assert_eq!(seg.tick(0.4), None);
    }

    #[test]
    fn test_segmenter_ignores_zero_motion() {
        let mut seg = StrokeSegmenter::new(0.2);
        assert_eq!(seg.feed(0.0, 0, 0), None);
        assert!(seg.in_progress().is_none());
    }

    #[test]
    fn test_segmenter_reset() {
        let mut seg = StrokeSegmenter::new(0.2);
        seg.feed(0.0, 1, 0);
        seg.reset();
        assert!(seg.in_progress().is_none());
        assert_eq!(seg.flush(), None);
    }

    /// Feed movement given as a path in counts over `secs`, at `hz` reports
    /// per second, and advance time to its end; returns the strokes it ended.
    fn follow(
        seg: &mut StrokeSegmenter,
        t0: f64,
        secs: f64,
        hz: f64,
        path: impl Fn(f64) -> (f64, f64),
    ) -> Vec<Stroke> {
        let at = |t: f64| {
            let (x, y) = path(t);
            (x.round() as i32, y.round() as i32)
        };
        let mut last = at(0.0);
        let mut out = Vec::new();
        for i in 1..=(secs * hz) as usize {
            let t = i as f64 / hz;
            let now = at(t);
            let (dx, dy) = (now.0 - last.0, now.1 - last.1);
            if (dx, dy) != (0, 0) {
                out.extend(seg.feed(t0 + t, dx, dy));
            }
            out.extend(seg.tick(t0 + t));
            last = now;
        }
        out
    }

    /// A hand trembling by `counts` around a point.
    fn tremble(counts: f64, t: f64) -> (f64, f64) {
        (counts * (57.0 * t).sin(), counts * (52.0 * t).cos())
    }

    #[test]
    fn test_a_trembling_rest_ends_a_stroke() {
        // Passes of 200 mm at 0.4 m/s; between them the hand rests on the
        // mouse and trembles by 0.05 mm, which a 26000 DPI mouse reports
        // every few milliseconds: no gap anywhere
        for counts_per_mm in [1600.0 / 25.4, 26_000.0 / 25.4] {
            let mut seg = StrokeSegmenter::new(0.25);
            let mut strokes = Vec::new();
            for i in 0..3 {
                strokes.extend(follow(&mut seg, 1.5 * i as f64, 1.5, 1000.0, |t| {
                    let (x, y) = tremble(0.05 * counts_per_mm, t);
                    (x + 400.0 * t.min(0.5) * counts_per_mm, y)
                }));
            }
            strokes.extend(seg.flush());
            let passes: Vec<&Stroke> = strokes
                .iter()
                .filter(|s| s.net_displacement().0 > 100.0 * counts_per_mm)
                .collect();
            assert_eq!(passes.len(), 3);
            for s in passes {
                // The rest before and after is not part of the pass
                assert!((s.duration() - 0.5).abs() < 0.1, "{}", s.duration());
                let mm = s.net_displacement().0 / counts_per_mm;
                assert!((mm - 200.0).abs() < 2.0, "{mm}");
            }
        }
    }

    #[test]
    fn test_a_soft_stop_is_no_stroke_of_its_own() {
        // 90 mm in a second, slowing down smoothly: the last counts take
        // longer than the program waits after the mouse has all but stopped
        for dpi in [400.0, 1600.0, 26_000.0] {
            let counts = 90.0 / 25.4 * dpi;
            let mut seg = StrokeSegmenter::new(0.25);
            let mut strokes = Vec::new();
            for i in 0..3 {
                strokes.extend(follow(&mut seg, 1.6 * i as f64, 1.6, 1000.0, |t| {
                    let s = t.min(1.0);
                    let way = s * s * s * (10.0 - 15.0 * s + 6.0 * s * s);
                    (counts * way, 0.0)
                }));
            }
            strokes.extend(seg.flush());
            assert_eq!(strokes.len(), 3, "{dpi} DPI");
            for s in &strokes {
                let share = s.net_displacement().0 / counts;
                assert!((share - 1.0).abs() < 0.01, "{dpi} DPI: {share}");
            }
        }
    }

    #[test]
    fn test_a_long_trembling_wait_changes_nothing() {
        // A minute with the hand on the mouse, then two passes
        let counts_per_mm = 3200.0 / 25.4;
        let mut seg = StrokeSegmenter::new(0.25);
        let mut strokes = follow(&mut seg, 0.0, 63.0, 500.0, |t| {
            let (x, y) = tremble(0.05 * counts_per_mm, t);
            let way = (t - 60.0).clamp(0.0, 0.5) - (t - 61.5).clamp(0.0, 0.5);
            (x + 400.0 * way * counts_per_mm, y)
        });
        strokes.extend(seg.flush());
        let ways: Vec<f64> = strokes
            .iter()
            .map(|s| (s.net_displacement().0 / counts_per_mm / 10.0).round() * 10.0)
            .filter(|mm| *mm != 0.0)
            .collect();
        assert_eq!(ways, [200.0, -200.0]);
    }

    #[test]
    fn test_slow_movement_is_not_a_rest() {
        // 2 cm/s for 5 s, from one count every 3 ms to 20 per ms
        for dpi in [400.0, 800.0, 3200.0, 26_000.0] {
            for hz in [125.0, 1000.0, 8000.0] {
                let mut seg = StrokeSegmenter::new(0.25);
                let mut strokes =
                    follow(&mut seg, 0.0, 5.0, hz, |t| (20.0 * t / 25.4 * dpi, 0.3 * t));
                assert!(strokes.is_empty(), "{dpi} DPI, {hz} Hz");
                strokes.extend(seg.flush());
                assert_eq!(strokes.len(), 1);
                let counts = strokes[0].net_displacement().0;
                assert!((counts - 100.0 / 25.4 * dpi).abs() < 2.0, "{counts}");
            }
        }
    }

    #[test]
    fn test_turning_without_a_pause_is_not_a_rest() {
        // Back and forth, twice a second: slow at each turn, but only for a
        // moment
        let mut seg = StrokeSegmenter::new(0.25);
        let strokes = follow(&mut seg, 0.0, 4.0, 1000.0, |t| {
            (3000.0 * (std::f64::consts::TAU * 2.0 * t).cos(), 0.0)
        });
        assert!(strokes.is_empty());
        assert!(seg.flush().unwrap().path_length() > 80_000.0);
    }
}
