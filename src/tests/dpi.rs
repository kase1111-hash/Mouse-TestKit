//! DPI Accuracy Test
//! Verifies mouse DPI matches advertised/configured value
//!
//! The user moves the mouse a measured distance along a ruler. Counting
//! starts and stops on a key press, so positioning the mouse on the start
//! mark is not counted, and the full 2-D displacement is used so a slightly
//! slanted (or vertical) move measures correctly. A longer distance shrinks
//! the effect of placing the mouse a millimetre off at either end. The
//! verdict and the parsing of typed numbers are the GUI's
//! ([`mouse_testkit::analysis::dpi`]).

use super::standard::{self, TestOutcome};
use crate::terminal;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use mouse_testkit::analysis::dpi::{
    clipping_note, deviation_pct, dpi_from_counts, net_counts, parse_distance, placement_error_pct,
    signed_pct, spoiled_by_clipping, summarize, DpiSummary, DpiVerdict, LengthUnit,
    MIN_SAMPLE_COUNTS, MM_PER_INCH,
};
use mouse_testkit::analysis::stutter::ClipCheck;
use std::io::{self, BufRead, Write};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::input::{self, MouseEvent};
#[cfg(target_os = "windows")]
use crate::input_windows::{self as input, MouseEvent};

/// (also used by the lift-off test's DPI question)
pub use mouse_testkit::analysis::dpi::parse_dpi;

/// Distance used when the user just presses Enter: long enough that a 1 mm
/// placement error is 1%, short enough for any mousepad.
const DEFAULT_DISTANCE_MM: f64 = 100.0;
/// Allowed distance range in mm (1 cm to 1 m).
const MIN_DISTANCE_MM: f64 = 10.0;
const MAX_DISTANCE_MM: f64 = 1000.0;
pub fn run() -> TestOutcome {
    println!("\n=== DPI Accuracy Test ===");
    println!("This test measures your mouse's actual DPI against a ruler.");

    let expected_dpi = ask_dpi(&mut io::stdin().lock());
    let distance_mm = ask_distance(&mut io::stdin().lock());
    let distance_label = format_distance(distance_mm);

    // What was understood, before anything is measured with it
    if let Some(dpi) = expected_dpi {
        println!("\nExpected DPI: {}", dpi);
    }
    println!("Distance: {}", distance_label);
    println!(
        "Placing the mouse 1 mm off at each end changes the result by {:.1}%.",
        placement_error_pct(distance_mm)
    );
    if distance_mm < 100.0 {
        println!("Tip: a longer distance (10 cm or more) gives a more reliable result.");
    }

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

    let mut samples: Vec<DpiSample> = Vec::new();
    let mut counting = false;
    // Some of the sample being counted was lost: it will not be recorded
    let mut spoiled = false;
    let (mut total_x, mut total_y) = (0i64, 0i64);
    let mut clip = ClipCheck::new();
    let mut last_print = Instant::now();
    let mut gaps = 0usize;
    let mut device_lost = false;

    let _guard = terminal::TerminalGuard::new();

    let say = |msg: &str| {
        print!("\r\x1B[K{}\r\n", msg);
        io::stdout().flush().ok();
    };
    say("");
    say("Instructions:");
    say("  1. Line up one edge of the mouse with the START mark of your ruler");
    say("     and keep it still");
    say("  2. Press SPACE to start counting");
    say(&format!(
        "  3. Slide it exactly {} along the ruler in one movement, without lifting",
        distance_label
    ));
    say("     (any direction: horizontal, vertical or slanted). Move slowly, about");
    say("     1-2 seconds for 10 cm (4 in)");
    say("  4. Stop with the same edge on the END mark, hold still, press SPACE");
    say("  Repeat 3 or more times. 'r' cancels the current sample, 'q' finishes.");
    say("");

    loop {
        let Ok(batch) = input::read_events(&mut device, terminal::READ_WAIT) else {
            if counting {
                say("The mouse stopped responding - this sample was cancelled.");
            }
            device_lost = true;
            break;
        };
        gaps += usize::from(batch.lost_data);
        if batch.lost_data && counting && !spoiled {
            // Dropped reports took their counts with them. The user is still
            // sliding, so the SPACE that ends the slide discards the sample
            // (it must not start a new one on the end mark).
            spoiled = true;
            say("Some movement was lost (the computer fell behind reading the mouse), so this");
            say("sample will not be recorded. Finish it and press SPACE, then take it again.");
        }
        for (dx, dy) in moves(batch.events) {
            if counting {
                clip.feed(dx, dy);
                total_x += dx as i64;
                total_y += dy as i64;
            }
        }

        // The mouse is held still on a mark when SPACE is pressed, so motion
        // read just before the key belongs to the sample it ends.
        if let Some(key) = poll_key_press() {
            match key {
                KeyCode::Char('q') => break,
                KeyCode::Char('r') => {
                    counting = false;
                    spoiled = false;
                    say("Sample cancelled. Put the mouse on the start mark and press SPACE.");
                }
                KeyCode::Char(' ') if !counting => {
                    counting = true;
                    (total_x, total_y) = (0, 0);
                    clip = ClipCheck::new();
                    say(&format!(
                        "Counting... slide {} and press SPACE on the end mark.",
                        distance_label
                    ));
                }
                KeyCode::Char(' ') if spoiled => {
                    counting = false;
                    spoiled = false;
                    say("Sample not recorded. Put the mouse on the start mark and press SPACE.");
                }
                KeyCode::Char(' ') => {
                    counting = false;
                    let counts = net_counts(total_x, total_y);
                    let measured = dpi_from_counts(counts, distance_mm);
                    let clipping = clip.clipping();
                    if counts < MIN_SAMPLE_COUNTS {
                        say(&format!(
                            "Not recorded: the mouse ended {counts:.0} counts from where it started. Try again."
                        ));
                    } else if let (true, Some(clipping)) = (
                        spoiled_by_clipping(measured, expected_dpi, clipping),
                        clipping,
                    ) {
                        for line in terminal::wrapped(&clipping_note(measured, clipping)).lines() {
                            say(line);
                        }
                    } else {
                        samples.push(DpiSample {
                            counts,
                            measured_dpi: measured,
                        });
                        say(&format!(
                            "{} (X {:+}, Y {:+})",
                            samples[samples.len() - 1].describe(
                                samples.len(),
                                distance_mm,
                                expected_dpi
                            ),
                            total_x,
                            total_y
                        ));
                    }
                }
                _ => {}
            }
        }

        if last_print.elapsed() >= Duration::from_millis(100) {
            print!("\r\x1B[K");
            if counting {
                let net = net_counts(total_x, total_y);
                print!(
                    "Counting | X: {:+6} | Y: {:+6} | net {:.0} counts = {:.0} DPI at {}",
                    total_x,
                    total_y,
                    net,
                    dpi_from_counts(net, distance_mm),
                    distance_label
                );
            } else {
                print!(
                    "Ready - mouse on the start mark, then SPACE | Samples: {}",
                    samples.len()
                );
            }
            io::stdout().flush().ok();
            last_print = Instant::now();
        }
    }

    drop(_guard);

    println!("\n\n=== DPI Accuracy Test Complete ===\n");

    let measured: Vec<f64> = samples.iter().map(|s| s.measured_dpi).collect();
    let mut outcome = TestOutcome::Inconclusive;
    if let Some(summary) = summarize(&measured, expected_dpi, distance_mm) {
        for (i, sample) in samples.iter().enumerate() {
            println!("{}", sample.describe(i + 1, distance_mm, expected_dpi));
        }
        println!("\n{}", summary.headline());
        let clean;
        (outcome, clean) = verdict(&summary);
        let mut lines = vec![clean];
        if device_lost {
            (outcome, lines) = standard::verdict_after_device_lost(outcome, lines);
        }
        println!("\n{}", lines.join("\n"));
        if samples.len() < 3 && !summary.disagree {
            println!("Take 3 or more samples to rule out a slip of the hand.");
        }
    } else {
        println!("No samples recorded.");
    }

    terminal::print_lost_data_note(gaps);
    if device_lost {
        terminal::print_device_lost();
    }
    terminal::wait_for_enter();
    outcome
}

/// The key just pressed, if any (without waiting: the loop waits on the
/// mouse). Windows also reports key releases; those are skipped, or
/// releasing SPACE would stop the sample it just started.
fn poll_key_press() -> Option<KeyCode> {
    if !event::poll(Duration::ZERO).unwrap_or(false) {
        return None;
    }
    match event::read() {
        Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => Some(key.code),
        _ => None,
    }
}

/// Motion as (dx, dy) per report.
fn moves(events: Vec<input::TimedEvent>) -> Vec<(i32, i32)> {
    events
        .into_iter()
        .filter_map(|timed| match timed.event {
            MouseEvent::Move { dx, dy } => Some((dx, dy)),
            _ => None,
        })
        .collect()
}

/// Ask for the DPI the mouse is set to. `None` (Enter or closed input) only
/// measures it: a guessed value would turn every mouse set differently into
/// a fault.
fn ask_dpi(input: &mut impl BufRead) -> Option<f64> {
    loop {
        print!("\nEnter your mouse's configured DPI (e.g., 800, 1600) [Enter = just measure it]: ");
        io::stdout().flush().ok();
        let mut line = String::new();
        let read = input.read_line(&mut line).unwrap_or(0);
        if read == 0 || line.trim().is_empty() {
            println!("No DPI entered: the DPI will be measured, not judged.");
            return None;
        }
        match parse_dpi(&line) {
            Some(dpi) => return Some(dpi),
            None => println!("Could not read that DPI - type a number such as 1600."),
        }
    }
}

/// Ask for the distance (mm). Enter, or closed input, takes the default; an
/// answer that cannot be used is asked again, as measuring over another
/// distance than the user moves would make every mouse look wrong.
fn ask_distance(input: &mut impl BufRead) -> f64 {
    loop {
        print!("Distance you will move, e.g. 10cm, 100mm or 4in [Enter = 10cm]: ");
        io::stdout().flush().ok();
        let mut line = String::new();
        let read = input.read_line(&mut line).unwrap_or(0);
        if read == 0 || line.trim().is_empty() {
            return DEFAULT_DISTANCE_MM;
        }
        let distance = parse_distance(&line, LengthUnit::Centimetres)
            .filter(|d| (MIN_DISTANCE_MM..=MAX_DISTANCE_MM).contains(&d.mm));
        if let Some(distance) = distance {
            if distance.unit.is_none() {
                println!("No unit given - assuming cm.");
            }
            return distance.mm;
        }
        println!(
            "Could not use that distance - type one from {:.0} to {:.0} cm, such as 10cm, 12.5cm or 4in.",
            MIN_DISTANCE_MM / 10.0,
            MAX_DISTANCE_MM / 10.0
        );
    }
}

fn format_distance(mm: f64) -> String {
    format!("{:.1} cm ({:.2} in)", mm / 10.0, mm / MM_PER_INCH)
}

/// The outcome for the test suite's summary, and the verdict to print. A DPI
/// far off is a fault only once enough samples agree, and never while the
/// setup explains it better.
fn verdict(summary: &DpiSummary) -> (TestOutcome, String) {
    let contradictory = || {
        (
            TestOutcome::Inconclusive,
            "? Inconclusive - the samples contradict each other".to_string(),
        )
    };
    let (outcome, title) = match summary.judged.map(|j| j.verdict) {
        // Not even a measurement, whether the DPI was entered or not
        _ if summary.no_majority => contradictory(),
        Some(DpiVerdict::SamplesDisagree) => contradictory(),
        None | Some(DpiVerdict::NotJudged) => (TestOutcome::Measured, "DPI measured".to_string()),
        Some(DpiVerdict::Accurate) => (TestOutcome::NoIssues, "✓ DPI is accurate".to_string()),
        Some(DpiVerdict::TooShort) => (
            TestOutcome::Inconclusive,
            "? Inconclusive - the distance is too short to judge".to_string(),
        ),
        Some(DpiVerdict::TooClose) => (
            TestOutcome::Inconclusive,
            "? Inconclusive - too close to call".to_string(),
        ),
        Some(DpiVerdict::OtherStage(stage)) => (
            TestOutcome::Inconclusive,
            format!("? Check the DPI stage - this looks like {stage} DPI"),
        ),
        Some(DpiVerdict::CheckSetup) => (
            TestOutcome::Inconclusive,
            "? Check the setup and repeat".to_string(),
        ),
        Some(DpiVerdict::SlightlyOff) => (
            TestOutcome::PossibleIssue,
            "⚠ DPI is slightly off".to_string(),
        ),
        Some(DpiVerdict::FarOff) if summary.is_confirmed() => {
            (TestOutcome::IssueFound, "✗ DPI is far off".to_string())
        }
        Some(DpiVerdict::FarOff) => (TestOutcome::PossibleIssue, "⚠ DPI is far off".to_string()),
    };
    let text = format!("{title}\n{}", terminal::wrapped(&summary.advice()));
    (outcome, text)
}

struct DpiSample {
    counts: f64,
    measured_dpi: f64,
}

impl DpiSample {
    /// "Sample 2: 3150 counts over 10.0 cm (3.94 in) = 800 DPI, +1.2% (±2.0%)".
    fn describe(&self, number: usize, distance_mm: f64, expected_dpi: Option<f64>) -> String {
        let deviation = expected_dpi.map_or(String::new(), |expected| {
            format!(
                ", {} (±{:.1}%)",
                signed_pct(deviation_pct(self.measured_dpi, expected)),
                placement_error_pct(distance_mm)
            )
        });
        format!(
            "Sample {}: {:.0} counts over {} = {:.0} DPI{}",
            number,
            self.counts,
            format_distance(distance_mm),
            self.measured_dpi,
            deviation
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answer a question with the lines of `text`, then close the input.
    fn answer<T>(ask: impl FnOnce(&mut &[u8]) -> T, text: &str) -> T {
        ask(&mut text.as_bytes())
    }

    #[test]
    fn test_distance_is_asked_again_until_it_can_be_used() {
        for (text, mm) in [
            ("10cm\n", 100.0),
            ("12,5 cm\n", 125.0),
            ("4 inches\n", 101.6),
            ("15\n", 150.0),
            // Enter, and input that is closed at once
            ("\n", 100.0),
            ("", 100.0),
            // Out of range or not a distance: asked again, not taken as 10 cm
            ("5mm\n20cm\n", 200.0),
            ("10 furlongs\n5m\nabc\n6in\n", 152.4),
            // ... but not for ever
            ("what?\n", 100.0),
        ] {
            let got = answer(|input| ask_distance(input), text);
            assert!((got - mm).abs() < 1e-9, "{:?}: {}", text, got);
        }
    }

    #[test]
    fn test_dpi_question() {
        assert_eq!(answer(|i| ask_dpi(i), "1,600\n"), Some(1600.0));
        assert_eq!(answer(|i| ask_dpi(i), "fast\n800 dpi\n"), Some(800.0));
        assert_eq!(answer(|i| ask_dpi(i), "\n"), None);
        assert_eq!(answer(|i| ask_dpi(i), "fast\n"), None);
    }

    #[test]
    fn test_slanted_move_measures_full_distance() {
        // 800 DPI mouse moved 10 cm at about 10 degrees off horizontal:
        // X alone reads 1.5% low; the 2-D distance is exact.
        let counts = 800.0 * 100.0 / MM_PER_INCH;
        let angle = 10f64.to_radians();
        let (dx, dy) = (
            (counts * angle.cos()).round() as i64,
            (counts * angle.sin()).round() as i64,
        );
        let dpi = dpi_from_counts(net_counts(dx, dy), 100.0);
        assert!((dpi - 800.0).abs() < 1.0, "dpi {}", dpi);
        let x_only = dpi_from_counts(dx as f64, 100.0);
        assert!(x_only < 790.0);
    }

    #[test]
    fn test_vertical_move_is_measured() {
        let dpi = dpi_from_counts(net_counts(0, -1600), 2.0 * MM_PER_INCH);
        assert!((dpi - 800.0).abs() < 1e-9);
    }

    /// Outcome for samples of a mouse set to 800 DPI.
    fn outcome(measured: &[f64], distance_mm: f64) -> TestOutcome {
        verdict(&summarize(measured, Some(800.0), distance_mm).unwrap()).0
    }

    #[test]
    fn test_accurate_mouse_with_hand_error_passes() {
        // 1 mm short on a 10 cm move: 1% deviation.
        assert_eq!(outcome(&[792.0], 100.0), TestOutcome::NoIssues);
    }

    #[test]
    fn test_short_distance_deviation_is_not_judged() {
        // 6% off over one inch is within what 2 mm of placement error causes.
        assert_eq!(outcome(&[848.0], MM_PER_INCH), TestOutcome::Inconclusive);
        // Over 10 cm the same deviation is real.
        assert_eq!(outcome(&[848.0], 100.0), TestOutcome::PossibleIssue);
    }

    #[test]
    fn test_wrong_dpi_is_flagged() {
        // 12% high, close to no other DPI stage: a fault once 3 samples agree
        assert_eq!(outcome(&[896.0; 3], 100.0), TestOutcome::IssueFound);
        assert_eq!(outcome(&[896.0], 100.0), TestOutcome::PossibleIssue);
    }

    #[test]
    fn test_setup_mistakes_are_not_reported_as_a_fault() {
        // A mouse on another stage than entered: 1600 or 1000 for 800
        for measured in [1600.0, 1000.0, 400.0] {
            let summary = summarize(&[measured; 3], Some(800.0), 100.0).unwrap();
            let (outcome, message) = verdict(&summary);
            assert_eq!(outcome, TestOutcome::Inconclusive);
            assert!(message.contains("DPI stage"), "{}", message);
            assert!(message.contains(&format!("{measured:.0}")), "{}", message);
        }
        assert_eq!(
            outcome(&[1000.0; 3], MM_PER_INCH),
            TestOutcome::Inconclusive
        );
    }

    #[test]
    fn test_one_lifted_sample_does_not_fail_an_accurate_mouse() {
        // 800 DPI, 10 cm: two good samples and one where the mouse was
        // lifted near the end. The average (742) reads 7% low - "slightly
        // off" - but the median is within 2%.
        let dpis = [795.0, 640.0, 790.0];
        let avg = dpis.iter().sum::<f64>() / 3.0;
        assert_eq!(outcome(&[avg], 100.0), TestOutcome::PossibleIssue);
        assert_eq!(outcome(&dpis, 100.0), TestOutcome::NoIssues);
        let summary = summarize(&dpis, Some(800.0), 100.0).unwrap();
        assert!(verdict(&summary).1.contains("probably lifted"));
    }

    #[test]
    fn test_consistent_samples_do_not_disagree() {
        // 1 mm placement error either way over 10 cm: 2% spread is normal.
        let disagree = |dpis: &[f64], mm| summarize(dpis, None, mm).unwrap().disagree;
        assert!(!disagree(&[784.0, 792.0, 800.0], 100.0));
        // Over one inch, placement alone can spread samples by ~16%.
        assert!(!disagree(&[740.0, 800.0, 850.0], MM_PER_INCH));
        assert!(disagree(&[740.0, 800.0, 850.0], 100.0));
    }

    #[test]
    fn test_contradictory_samples_are_no_result() {
        for target in [Some(1000.0), None] {
            let summary = summarize(&[273.0, 715.0, 516.0], target, 100.0).unwrap();
            let (outcome, message) = verdict(&summary);
            assert_eq!(outcome, TestOutcome::Inconclusive);
            assert!(message.contains("contradict each other"), "{message}");
            assert!(!message.contains("DPI stage"), "{message}");
        }
    }

    #[test]
    fn test_no_dpi_entered_is_measured_only() {
        let summary = summarize(&[812.0], None, 100.0).unwrap();
        let (outcome, message) = verdict(&summary);
        assert_eq!(outcome, TestOutcome::Measured);
        assert!(message.contains("not judged"), "{}", message);
    }

    #[test]
    fn test_sample_lines_are_signed() {
        let s = DpiSample {
            counts: 3213.0,
            measured_dpi: 816.1,
        };
        assert_eq!(
            s.describe(2, 100.0, Some(800.0)),
            "Sample 2: 3213 counts over 10.0 cm (3.94 in) = 816 DPI, +2.0% (±2.0%)"
        );
        assert!(s.describe(1, 100.0, None).ends_with("= 816 DPI"));
    }
}
