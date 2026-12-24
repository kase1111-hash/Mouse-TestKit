//! Acceleration Detection
//! Tests for unwanted acceleration in the mouse's sensor/firmware
//!
//! The raw counts read here come before the OS applies pointer acceleration,
//! so this test covers sensor/firmware acceleration only and says so.
//!
//! A pass is what the mouse reports between two key presses, one on the start
//! mark and one on the end mark: sliding the mouse back in between, however
//! slowly or often, is never part of it. The verdict is the GUI's
//! ([`mouse_testkit::analysis::acceleration`]).

use super::standard::{after_device_lost, TestOutcome, CUT_SHORT_VERDICT};
use crate::terminal;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind};
use mouse_testkit::analysis::acceleration::{
    compare_passes, distance_advice, stroke_sample, within_percent, AccelAnalysis, AccelVerdict,
    StrokeSample, MIN_PASS_SHARE, MIN_STROKES_PER_GROUP,
};
use mouse_testkit::analysis::strokes::{Stroke, StrokeSegmenter};
use mouse_testkit::analysis::stutter::ClipCheck;
use std::io::{self, Write};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::input::{self, MouseEvent};
#[cfg(target_os = "windows")]
use crate::input_windows::{self as input, MouseEvent};

/// A recorded pass needs at least this many counts to be a deliberate movement.
const MIN_PASS_COUNTS: f64 = 100.0;
/// A pause longer than this inside a pass is not part of its duration (same
/// as the GUI).
const STROKE_GAP_S: f64 = 0.25;

/// Returns what the test found, for the test suite's summary.
pub fn run() -> TestOutcome {
    println!("\n=== Acceleration Detection ===");
    println!("This test detects acceleration in the mouse's sensor or firmware.");
    println!("It reads raw counts, before the OS applies pointer acceleration, so OS");
    println!("acceleration (Windows 'Enhance pointer precision', libinput) is NOT covered.");
    println!("\nInstructions:");
    println!("  1. Make a START and an END mark on the mousepad (or use a hard stop at each),");
    println!("     {}", distance_advice(true));
    println!("  2. Put the mouse on the START mark and press SPACE");
    println!("  3. Move it to the END mark and press SPACE again: that is one pass");
    println!("  4. Make about 5 SLOW passes and 5 QUICK ones, in any order (at least");
    println!("     {MIN_STROKES_PER_GROUP} of each), all over the same distance");
    println!("Take the mouse back to the start mark any way you like before the first SPACE:");
    println!("only what happens between the two presses counts.\n");
    println!("With acceleration: fast movement = more counts");
    println!("Without acceleration: same distance = same counts\n");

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

    let started = Instant::now();
    let secs = |t: Instant| t.saturating_duration_since(started).as_secs_f64();
    // The pass being made, between its two key presses
    let mut pass: Option<PassRecorder> = None;
    let mut samples: Vec<StrokeSample> = Vec::new();
    let mut clip = ClipCheck::new();
    let mut last_print = Instant::now();
    // Some of the current pass was lost: it will not be recorded
    let mut spoiled = false;
    let mut outcome = TestOutcome::Inconclusive;
    let mut gaps = 0usize;
    let mut device_lost = false;

    let _guard = terminal::TerminalGuard::new();

    let say = |msg: &str| {
        print!("\r\x1B[K{}\r\n", msg);
        io::stdout().flush().ok();
    };
    say("SPACE on the start mark, SPACE on the end mark. 'r' cancels a pass, 'q' finishes.");
    say("");

    loop {
        // One Move per report, stamped when the device sent it, so the pass
        // duration is first to last movement (not from key to key).
        let Ok(batch) = input::read_events(&mut device, terminal::READ_WAIT) else {
            if pass.is_some() {
                say("The mouse stopped responding - this pass was cancelled.");
            }
            device_lost = true;
            break;
        };
        gaps += usize::from(batch.lost_data);
        if batch.lost_data && pass.is_some() && !spoiled {
            // Dropped reports took their counts with them. The user is still
            // moving, so the SPACE that ends the pass discards it (it must
            // not start a new one on the end mark).
            spoiled = true;
            say("Some movement was lost (the computer fell behind) - this pass will not be recorded.");
            say("Finish it and press SPACE, then repeat it.");
        }
        if let Some(pass) = pass.as_mut() {
            for timed in batch.events {
                if let MouseEvent::Move { dx, dy } = timed.event {
                    clip.feed(dx, dy);
                    pass.add(secs(timed.time), dx, dy);
                }
            }
        }

        // Keys after the read: motion read just before SPACE belongs to the
        // pass it ends, as does a gap found there (the wait is on the mouse)
        if event::poll(Duration::ZERO).unwrap_or(false) {
            if let Some(code) = event::read().ok().and_then(|e| pressed_key(&e)) {
                match (code, pass.take()) {
                    (KeyCode::Char('q'), _) => break,
                    (KeyCode::Char('r'), Some(_)) => {
                        spoiled = false;
                        say("Pass cancelled. Put the mouse on the start mark and press SPACE.");
                    }
                    (KeyCode::Char(' '), None) => {
                        pass = Some(PassRecorder::new());
                        say("Move to the end mark, then press SPACE.");
                    }
                    (KeyCode::Char(' '), Some(_)) if spoiled => {
                        spoiled = false;
                        say("Pass not recorded. Put the mouse on the start mark and press SPACE.");
                    }
                    (KeyCode::Char(' '), Some(finished)) => match finished.sample() {
                        Ok(sample) => {
                            samples.push(sample);
                            say(&format!(
                                "Pass {}: {:.0} counts in {:.2} s",
                                samples.len(),
                                sample.counts,
                                sample.secs
                            ));
                        }
                        Err(why) => say(&why.message()),
                    },
                    // Any other key changes nothing
                    (_, unchanged) => pass = unchanged,
                }
            }
        }

        if last_print.elapsed() >= Duration::from_millis(100) {
            print!("\r\x1B[K");
            match &pass {
                Some(pass) => print!(
                    "Moving | {:.0} counts from the start | SPACE on the end mark",
                    pass.net_counts()
                ),
                None => print!(
                    "Ready - mouse on the start mark, then SPACE | Passes: {} | 'q' to finish",
                    samples.len()
                ),
            }
            io::stdout().flush().ok();
            last_print = Instant::now();
        }
    }

    drop(_guard);

    println!("\n\n=== Acceleration Detection Complete ===\n");

    match compare_passes(&samples, clip.clipping()) {
        Some(result) => {
            outcome = verdict_outcome(result.verdict);
            print_result(&result, device_lost && outcome == TestOutcome::NoIssues);
        }
        None => println!(
            "? Inconclusive - {} pass(es) recorded. Make at least {} slow and {} fast passes\n  over the same distance.",
            samples.len(),
            MIN_STROKES_PER_GROUP,
            MIN_STROKES_PER_GROUP
        ),
    }

    terminal::print_lost_data_note(gaps);
    if device_lost {
        terminal::print_device_lost();
        outcome = after_device_lost(outcome);
    }
    terminal::wait_for_enter();
    outcome
}

/// `cut_short`: the mouse disconnected, so a clean result is not claimed.
fn print_result(result: &AccelAnalysis, cut_short: bool) {
    for (name, n, counts, secs) in [
        (
            "Slow",
            result.slow_count,
            result.slow_median_counts,
            result.slow_median_secs,
        ),
        (
            "Fast",
            result.fast_count,
            result.fast_median_counts,
            result.fast_median_secs,
        ),
    ] {
        println!("{name} passes: {n}, typically {counts:.0} counts in {secs:.2} s (medians)");
    }
    println!("Fast / slow counts:   {:.2}", result.factor);
    println!("Speed difference:     {:.1}x", result.speed_ratio);
    println!(
        "Passes of the same speed agree within {:.0}%",
        within_percent(result.spread_percent)
    );
    if cut_short {
        println!("\n{CUT_SHORT_VERDICT}");
        return;
    }
    let mark = match result.verdict {
        AccelVerdict::NoAcceleration => "✓",
        AccelVerdict::Acceleration | AccelVerdict::LosesCounts => "⚠",
        AccelVerdict::SpeedsTooSimilar
        | AccelVerdict::PassesDiffer
        | AccelVerdict::SmallDifference
        | AccelVerdict::ReportsFull(_) => "?",
    };
    println!("\n{mark} {}", result.title(true));
    println!("{}", terminal::wrapped(&result.advice(true)));
    println!("\nNote: OS pointer acceleration acts after these raw counts and is not");
    println!("covered by this result; check that setting separately.");
}

/// What a verdict means to the test suite's summary. Acceleration can be a
/// setting the user chose, and an uneven hand can look like it, so it is
/// never more than a possible problem there.
fn verdict_outcome(verdict: AccelVerdict) -> TestOutcome {
    match verdict {
        AccelVerdict::NoAcceleration => TestOutcome::NoIssues,
        AccelVerdict::Acceleration | AccelVerdict::LosesCounts => TestOutcome::PossibleIssue,
        AccelVerdict::SpeedsTooSimilar
        | AccelVerdict::PassesDiffer
        | AccelVerdict::SmallDifference
        | AccelVerdict::ReportsFull(_) => TestOutcome::Inconclusive,
    }
}

/// The key of a key press. Windows also reports key releases, and a SPACE
/// release would end the pass the press started.
fn pressed_key(event: &Event) -> Option<KeyCode> {
    match event {
        Event::Key(KeyEvent {
            code,
            kind: KeyEventKind::Press,
            ..
        }) => Some(*code),
        _ => None,
    }
}

/// Movement between the two key presses of a pass.
struct PassRecorder {
    /// Where the mouse is, in counts from the start mark.
    pos: (i64, i64),
    segmenter: StrokeSegmenter,
    strokes: Vec<StrokeSample>,
}

/// Why a pass is not recorded.
#[derive(Debug, Clone, Copy, PartialEq)]
enum NotAPass {
    TooSmall { counts: f64 },
    TurnedBack,
}

impl NotAPass {
    fn message(self) -> String {
        match self {
            NotAPass::TooSmall { counts } => format!(
                "Not recorded: the mouse ended only {counts:.0} counts from where it started. Try again."
            ),
            NotAPass::TurnedBack => "Not recorded: the mouse went there and back. SPACE on the start mark, one way, SPACE.".to_string(),
        }
    }
}

impl PassRecorder {
    fn new() -> Self {
        Self {
            pos: (0, 0),
            segmenter: StrokeSegmenter::new(STROKE_GAP_S),
            strokes: Vec::new(),
        }
    }

    /// Add a motion report at `t` seconds.
    fn add(&mut self, t: f64, dx: i32, dy: i32) {
        self.pos.0 += i64::from(dx);
        self.pos.1 += i64::from(dy);
        let ended = self.segmenter.feed(t, dx, dy);
        self.record(ended);
    }

    fn record(&mut self, stroke: Option<Stroke>) {
        self.strokes.extend(stroke.as_ref().and_then(stroke_sample));
    }

    /// Straight-line distance from the start, in counts.
    fn net_counts(&self) -> f64 {
        (self.pos.0 as f64).hypot(self.pos.1 as f64)
    }

    /// The pass as a sample: all of its counts, and the time the mouse was
    /// under way. Resting on the marks and small corrections there do not
    /// make a fast pass slow.
    fn sample(mut self) -> Result<StrokeSample, NotAPass> {
        let last = self.segmenter.flush();
        self.record(last);
        let counts = self.net_counts();
        let longest = self.strokes.iter().map(|s| s.path).fold(0.0, f64::max);
        let path: f64 = self.strokes.iter().map(|s| s.path).sum();
        let whole = StrokeSample {
            counts,
            net: (self.pos.0 as f64, self.pos.1 as f64),
            start: self.strokes.first().map_or(0.0, |s| s.start),
            end: self.strokes.last().map_or(0.0, |s| s.end),
            secs: self
                .strokes
                .iter()
                .filter(|s| s.path >= MIN_PASS_SHARE * longest)
                .map(|s| s.secs)
                .sum::<f64>()
                .max(0.001),
            fastest: self.strokes.iter().map(|s| s.fastest).fold(0.0, f64::max),
            path,
        };
        if path >= MIN_PASS_COUNTS && whole.turns_back() {
            Err(NotAPass::TurnedBack)
        } else if counts < MIN_PASS_COUNTS {
            Err(NotAPass::TooSmall { counts })
        } else {
            Ok(whole)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    #[test]
    fn key_releases_are_not_commands() {
        let key = |kind| {
            Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char(' '),
                KeyModifiers::NONE,
                kind,
            ))
        };
        assert_eq!(
            pressed_key(&key(KeyEventKind::Press)),
            Some(KeyCode::Char(' '))
        );
        assert_eq!(pressed_key(&key(KeyEventKind::Release)), None);
        assert_eq!(pressed_key(&key(KeyEventKind::Repeat)), None);
    }

    /// A pass of `n` reports of (`dx`, `dy`), `ms` apart, from `t` seconds.
    fn steady(pass: &mut PassRecorder, t: f64, n: u64, ms: f64, dx: i32, dy: i32) -> f64 {
        for i in 0..n {
            pass.add(t + ms / 1000.0 * i as f64, dx, dy);
        }
        t + ms / 1000.0 * n as f64
    }

    #[test]
    fn pass_duration_is_first_to_last_movement() {
        let mut pass = PassRecorder::new();
        steady(&mut pass, 1.0, 100, 2.0, 3, 4);
        let s = pass.sample().unwrap();
        assert!((s.counts - 500.0).abs() < 1e-9);
        assert!((s.secs - 0.198).abs() < 1e-6);
        assert_eq!(
            PassRecorder::new().sample(),
            Err(NotAPass::TooSmall { counts: 0.0 })
        );
    }

    #[test]
    fn a_pass_is_its_whole_way_and_the_time_under_way() {
        // Off the mark by a hair, a rest, a fast pass 60 counts too far, a
        // pause, a slow correction back, and a rest before the key press
        let mut pass = PassRecorder::new();
        let t = steady(&mut pass, 0.0, 3, 5.0, 1, 0);
        let t = steady(&mut pass, t + 0.8, 200, 1.0, 4, 0);
        let t = steady(&mut pass, t + 0.4, 57, 5.0, -1, 0);
        steady(&mut pass, t + 0.5, 1, 1.0, 1, 0);
        let s = pass.sample().unwrap();
        assert!((s.counts - 747.0).abs() < 1e-9, "{}", s.counts);
        assert!((s.secs - 0.199).abs() < 1e-6, "{}", s.secs);

        // A pause halfway leaves two halves of one pass
        let mut pass = PassRecorder::new();
        let t = steady(&mut pass, 0.0, 100, 10.0, 4, 0);
        steady(&mut pass, t + 0.5, 100, 10.0, 4, 0);
        let s = pass.sample().unwrap();
        assert!((s.counts - 800.0).abs() < 1e-9);
        assert!((s.secs - 1.98).abs() < 1e-6, "{}", s.secs);
    }

    #[test]
    fn there_and_back_is_not_a_pass() {
        // SPACE forgotten on the end mark: back on the start mark
        let mut pass = PassRecorder::new();
        let t = steady(&mut pass, 0.0, 200, 1.0, 4, 0);
        steady(&mut pass, t + 0.3, 195, 1.0, -4, 0);
        let why = pass.sample().unwrap_err();
        assert_eq!(why, NotAPass::TurnedBack);
        assert!(why.message().contains("there and back"));
    }

    #[test]
    fn the_verdict_is_the_shared_one() {
        // 5 slow and 5 fast passes over the same distance, sorted by how
        // long they took, not by a mode the user has to switch
        let make = |fast_counts: i32| -> Vec<StrokeSample> {
            (0..10)
                .map(|i| {
                    let mut pass = PassRecorder::new();
                    if i % 2 == 0 {
                        steady(&mut pass, 0.0, 400, 5.0, 4, 0);
                    } else {
                        steady(&mut pass, 0.0, 100, 4.0, fast_counts / 100, 0);
                    }
                    pass.sample().unwrap()
                })
                .collect()
        };
        for (fast_counts, verdict, outcome) in [
            (1600, AccelVerdict::NoAcceleration, TestOutcome::NoIssues),
            (2400, AccelVerdict::Acceleration, TestOutcome::PossibleIssue),
            (
                1800,
                AccelVerdict::SmallDifference,
                TestOutcome::Inconclusive,
            ),
            (900, AccelVerdict::LosesCounts, TestOutcome::PossibleIssue),
        ] {
            let result = compare_passes(&make(fast_counts), None).unwrap();
            assert_eq!(result.verdict, verdict);
            assert_eq!(verdict_outcome(result.verdict), outcome);
        }
        assert!(compare_passes(&make(1600)[..5], None).is_none());
        assert_eq!(
            verdict_outcome(AccelVerdict::PassesDiffer),
            TestOutcome::Inconclusive
        );
    }
}
