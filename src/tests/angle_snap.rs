//! Angle Snapping Detection
//! Detects if mouse has angle snapping/prediction enabled
//!
//! CLI front-end for `mouse_testkit::analysis::angle_snap`, the analysis the
//! GUI uses. Snapping firmware straightens near-horizontal and near-vertical
//! movement onto the axis; it leaves diagonals alone, so the user draws
//! slightly tilted near-axis lines. Motion (one move per hardware report) is
//! split into lines at pauses, and lines that run exactly along the axis for
//! most of their length - which a hand cannot draw - are the signature of
//! snapping.

use super::standard::{self, TestOutcome};
use crate::terminal;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use mouse_testkit::analysis::angle_snap::{
    AngleSnapAnalysis, Line, Lines, SnapVerdict, MIN_NEAR_AXIS_STROKES, MIN_STROKE_EVENTS,
    MIN_STROKE_LENGTH, PAUSE_ADVICE, SLIGHT_DEG, SPEED_ADVICE, TILT_ADVICE,
};
use mouse_testkit::analysis::strokes::{Stroke, StrokeSegmenter};
use std::io::{self, Write};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::input::{self, MouseEvent};
#[cfg(target_os = "windows")]
use crate::input_windows::{self as input, MouseEvent};

/// A pause longer than this ends one line (same as the GUI).
const STROKE_GAP_S: f64 = 0.25;

pub fn run() -> TestOutcome {
    println!("\n=== Angle Snapping Detection ===");
    println!("This test detects if your mouse has angle snapping (prediction) enabled.");
    println!("Snapping forces almost-horizontal or almost-vertical movement onto a");
    println!("perfectly straight axis line. A hand cannot draw a perfectly straight line,");
    println!("so slightly tilted freehand lines that run exactly along the axis with zero");
    println!("wobble are the signature of snapping.");
    println!("\nInstructions:");
    println!("  1. Draw freehand lines that are ALMOST horizontal or vertical:");
    println!("     {TILT_ADVICE}.");
    println!("     Snapping acts only within a few degrees, so steeper lines cannot show it");
    println!("  2. Make each line 5-10 cm long and {SPEED_ADVICE}. Do not");
    println!("     use a ruler or a pad edge: a line along one looks like snapping");
    println!("  3. Always {PAUSE_ADVICE}; draw 5 or more,");
    println!("     then press 'q'");
    println!("  {MIN_NEAR_AXIS_STROKES} usable lines give a verdict.\n");

    let mut device = match input::select_mouse() {
        Some(d) => d,
        None => {
            println!("\nNo mouse selected. Returning to menu...");
            terminal::wait_for_enter();
            return TestOutcome::NoDevice;
        }
    };

    if !terminal::grab_device(&mut device) {
        return TestOutcome::NoDevice;
    }

    let start = Instant::now();
    let secs = |t: Instant| t.saturating_duration_since(start).as_secs_f64();
    let mut recorder = LineRecorder::new();
    let mut line_no = 0usize;
    let mut last_print = Instant::now();
    let mut gaps = 0usize;
    let mut device_lost = false;

    let _guard = terminal::TerminalGuard::new();

    println!("Draw lines... Press 'r' to start over, 'q' to finish.\n");

    loop {
        // The wait happens on the mouse below
        if event::poll(Duration::ZERO).unwrap_or(false) {
            if let Ok(Event::Key(key)) = event::read() {
                if key.kind == KeyEventKind::Press {
                    match key.code {
                        KeyCode::Char('q') => break,
                        KeyCode::Char('r') => {
                            recorder.reset();
                            line_no = 0;
                            println!("\r\x1B[KReset. Draw new lines...");
                        }
                        _ => {}
                    }
                }
            }
        }

        let Ok(batch) = input::read_events(&mut device, terminal::READ_WAIT) else {
            device_lost = true;
            break;
        };
        gaps += usize::from(batch.lost_data);
        if batch.lost_data && recorder.drop_line() {
            // Dropped reports cut a piece out of the line
            println!("\r\x1B[KSome movement was lost (the computer fell behind) - that line was dropped.");
        }
        let mut finished = Vec::new();
        for timed in batch.events {
            if let MouseEvent::Move { dx, dy } = timed.event {
                finished.extend(recorder.feed(secs(timed.time), dx, dy));
            }
        }
        finished.extend(recorder.tick(secs(Instant::now())));
        for line in finished {
            line_no += 1;
            println!("\r\x1B[KLine {}: {}", line_no, describe(&line));
        }

        if last_print.elapsed() >= Duration::from_millis(100) {
            print!("\r\x1B[K");
            print!("{} | 'q' to finish", recorder.lines.progress());
            io::stdout().flush().ok();
            last_print = Instant::now();
        }
    }

    // A line cut off by the mouse disappearing is not judged
    if !device_lost {
        if let Some(line) = recorder.flush() {
            println!("\r\x1B[KLine {}: {}", line_no + 1, describe(&line));
        }
    }

    drop(_guard);

    println!("\n\n=== Angle Snapping Detection Complete ===\n");

    let result = recorder.analyze();
    println!("{}", terminal::wrapped(&result.summary()));

    let outcome = verdict_outcome(result.verdict);
    if device_lost && outcome == TestOutcome::NoIssues {
        println!("\n{}", standard::CUT_SHORT_VERDICT);
    } else {
        let mark = match outcome {
            TestOutcome::NoIssues => "✓",
            TestOutcome::IssueFound => "⚠",
            _ => "?",
        };
        println!("\n{mark} {}", result.title());
        for angle in &result.dominant_angles {
            println!(
                "  Snapped axis: {:.0}° ({})",
                angle,
                if *angle == 0.0 {
                    "horizontal"
                } else {
                    "vertical"
                }
            );
        }
        println!("{}", terminal::wrapped(&result.advice()));
    }
    let outcome = if device_lost {
        standard::after_device_lost(outcome)
    } else {
        outcome
    };

    terminal::print_lost_data_note(gaps);
    if device_lost {
        terminal::print_device_lost();
    }
    terminal::wait_for_enter();
    outcome
}

/// What a verdict means to the test suite's summary.
fn verdict_outcome(verdict: SnapVerdict) -> TestOutcome {
    match verdict {
        SnapVerdict::Snapping => TestOutcome::IssueFound,
        SnapVerdict::NoneSeen => TestOutcome::NoIssues,
        SnapVerdict::Unclear
        | SnapVerdict::NoPauses
        | SnapVerdict::TooQuick
        | SnapVerdict::TooTilted
        | SnapVerdict::TooFewLines => TestOutcome::Inconclusive,
    }
}

fn describe(line: &Line) -> String {
    match line {
        Line::TooQuick { events } => format!(
            "too quick to judge ({events} reports, {MIN_STROKE_EVENTS} are needed) - {SPEED_ADVICE}"
        ),
        Line::TooShort { length } => {
            format!("too short to judge ({length:.0} counts, {MIN_STROKE_LENGTH:.0} are needed)")
        }
        Line::Drawn(shape) if shape.turns_back => {
            format!("more than one line without a pause - {PAUSE_ADVICE}")
        }
        Line::Drawn(shape) => {
            let axis = if shape.nearest_axis() == 0.0 {
                "horizontal"
            } else {
                "vertical"
            };
            let verdict = if shape.is_straightened() {
                "runs exactly along the axis".to_string()
            } else if shape.is_usable() {
                "natural wobble".to_string()
            } else if shape.axis_deviation_deg > SLIGHT_DEG {
                "too tilted - not used (snapping only acts close to an axis)".to_string()
            } else {
                "too short to judge - draw 5-10 cm".to_string()
            };
            format!(
                "{:.1}° from {}, wobble {:.2} counts rms - {}",
                shape.axis_deviation_deg, axis, shape.rms_residual, verdict
            )
        }
    }
}

/// Splits motion into lines and measures each with the shared analysis.
pub struct LineRecorder {
    segmenter: StrokeSegmenter,
    pub lines: Lines,
}

impl Default for LineRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl LineRecorder {
    pub fn new() -> Self {
        Self {
            segmenter: StrokeSegmenter::new(STROKE_GAP_S),
            lines: Lines::default(),
        }
    }

    fn record(&mut self, stroke: Stroke) -> Line {
        self.lines.add(&stroke.deltas)
    }

    /// Feed one motion report at `t` seconds; returns the line it ended.
    pub fn feed(&mut self, t: f64, dx: i32, dy: i32) -> Option<Line> {
        let stroke = self.segmenter.feed(t, dx, dy)?;
        Some(self.record(stroke))
    }

    /// Advance time; returns the current line once the pause ends it.
    pub fn tick(&mut self, now: f64) -> Option<Line> {
        let stroke = self.segmenter.tick(now)?;
        Some(self.record(stroke))
    }

    /// Finish the line in progress, if any.
    pub fn flush(&mut self) -> Option<Line> {
        let stroke = self.segmenter.flush()?;
        Some(self.record(stroke))
    }

    pub fn reset(&mut self) {
        self.segmenter.reset();
        self.lines.clear();
    }

    /// Drop the line in progress without judging it; returns whether there
    /// was one.
    pub fn drop_line(&mut self) -> bool {
        self.segmenter.flush().is_some()
    }

    pub fn analyze(&self) -> AngleSnapAnalysis {
        self.lines.analyze()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mouse_testkit::analysis::angle_snap::stroke_shape;

    /// Feed `lines` (each a list of per-report deltas) at 1000 Hz with a
    /// 0.5 s pause between them.
    fn draw(rec: &mut LineRecorder, lines: &[Vec<(i32, i32)>]) -> Vec<Line> {
        let mut out = Vec::new();
        let mut t = 0.0;
        for line in lines {
            for &(dx, dy) in line {
                out.extend(rec.feed(t, dx, dy));
                t += 0.001;
            }
            t += 0.5;
            out.extend(rec.tick(t));
        }
        out.extend(rec.flush());
        out
    }

    /// Deterministic hand wobble in -1..=1.
    fn wobble(seed: &mut u64) -> i32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        ((*seed % 3) as i32) - 1
    }

    /// A freehand line about 1.5 degrees off horizontal with natural wobble.
    fn freehand(seed: u64) -> Vec<(i32, i32)> {
        let mut s = seed.max(1);
        (0..300)
            .map(|i| {
                let drift = if i % 20 == 0 { 1 } else { 0 };
                let dy = if i % 3 == 0 { wobble(&mut s) } else { 0 };
                (2, drift + dy)
            })
            .collect()
    }

    #[test]
    fn test_snapped_near_axis_lines_are_detected() {
        // With snapping on, every slightly tilted line arrives exactly on
        // the axis.
        let mut rec = LineRecorder::new();
        let lines = vec![
            vec![(2, 0); 200],
            vec![(-3, 0); 150],
            vec![(0, 2); 200],
            vec![(2, 0); 200],
        ];
        let results = draw(&mut rec, &lines);
        assert_eq!(results.len(), 4);
        let a = rec.analyze();
        assert_eq!(a.verdict, SnapVerdict::Snapping, "{:?}", a);
        assert_eq!(a.snapped_strokes, 4);
        assert_eq!(verdict_outcome(a.verdict), TestOutcome::IssueFound);
    }

    #[test]
    fn test_freehand_near_axis_lines_are_not_snapping() {
        let mut rec = LineRecorder::new();
        let lines: Vec<Vec<(i32, i32)>> = (1..=5).map(|s| freehand(s * 7919)).collect();
        draw(&mut rec, &lines);
        let a = rec.analyze();
        assert_eq!(a.verdict, SnapVerdict::NoneSeen, "{:?}", a);
        assert_eq!(a.near_axis_strokes, 5);
        assert_eq!(rec.lines.usable(), 5);
        assert_eq!(verdict_outcome(a.verdict), TestOutcome::NoIssues);
    }

    #[test]
    fn test_diagonal_lines_are_inconclusive_not_clean() {
        // The old test asked for diagonals and then reported "no snapping";
        // diagonals cannot show snapping at all.
        let mut rec = LineRecorder::new();
        let lines: Vec<Vec<(i32, i32)>> = (0..5).map(|_| vec![(2, 2); 100]).collect();
        draw(&mut rec, &lines);
        let a = rec.analyze();
        assert_eq!(a.verdict, SnapVerdict::TooTilted);
        assert_eq!(a.total_strokes, 5);
        assert_eq!(verdict_outcome(a.verdict), TestOutcome::Inconclusive);
    }

    #[test]
    fn test_short_lines_are_counted_but_not_judged() {
        let mut rec = LineRecorder::new();
        let results = draw(&mut rec, &[vec![(2, 0); 10], vec![(1, 0); 40]]);
        assert_eq!(results[0], Line::TooShort { length: 20.0 });
        assert!(describe(&results[1]).contains("too short"));
        assert_eq!(rec.lines.count(), 2);
        let a = rec.analyze();
        assert_eq!((a.verdict, a.total_strokes), (SnapVerdict::TooFewLines, 0));
    }

    #[test]
    fn test_pause_splits_lines_and_reset_clears() {
        let mut rec = LineRecorder::new();
        draw(&mut rec, &[vec![(2, 0); 100], vec![(0, 2); 100]]);
        assert_eq!(rec.lines.count(), 2);
        rec.reset();
        assert_eq!(rec.lines.count(), 0);
        assert!(rec.flush().is_none());
    }

    #[test]
    fn test_a_line_cut_by_dropped_reports_is_not_judged() {
        let mut rec = LineRecorder::new();
        draw(&mut rec, &[freehand(7)]);
        // Half a line, then reports are dropped
        for i in 0..80 {
            rec.feed(10.0 + i as f64 * 0.001, 2, 0);
        }
        assert!(rec.drop_line());
        assert!(!rec.drop_line(), "nothing left in progress");
        assert_eq!(rec.lines.count(), 1, "finished lines are kept");
        assert!(rec.flush().is_none());
    }

    #[test]
    fn test_describe_names_the_verdict() {
        let snapped = stroke_shape(&[(2, 0); 100]).unwrap();
        assert!(describe(&Line::Drawn(snapped)).contains("exactly along the axis"));
        let diagonal = stroke_shape(&[(2, 2); 100]).unwrap();
        assert!(describe(&Line::Drawn(diagonal)).contains("too tilted"));
        let short = stroke_shape(&[(2, 0); 60]).unwrap();
        assert!(describe(&Line::Drawn(short)).contains("too short"));
        let human = stroke_shape(&freehand(42)).unwrap();
        assert!(describe(&Line::Drawn(human)).contains("natural wobble"));
        // What to do differently, not only that it was no good
        let mut to_and_fro = freehand(42);
        to_and_fro.extend(freehand(43).iter().map(|&(x, y)| (-x, y)));
        let mut lines = Lines::default();
        assert!(describe(&lines.add(&to_and_fro)).contains("stop for half a second"));
        let quick = describe(&lines.add(&[(150, 4); 8]));
        assert!(quick.contains("take about a second"), "{quick}");
    }
}
