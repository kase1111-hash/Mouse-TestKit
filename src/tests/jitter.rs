//! Jitter Test
//! Measures micro-movements when mouse is stationary
//!
//! As in the GUI panel, recording starts a moment after SPACE so the hand
//! and the key press do not count. Samples are judged by
//! `mouse_testkit::analysis::rest`, as in Auto Diagnostics and the GUI page:
//! one that shows a bump of the desk or the hand leaving late is not sensor
//! noise, is set aside with the reason and can be taken again.

use super::standard::{after_device_lost, TestOutcome};
use crate::terminal;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use mouse_testkit::analysis::diagnostics::Config;
use mouse_testkit::analysis::rest::{self, RestJudgement, RestKind, RestRecording, Scale};
use std::io::{self, Write};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::input::{self, MouseEvent};
#[cfg(target_os = "windows")]
use crate::input_windows::{self as input, MouseEvent};

const SAMPLE_DURATION_SECS: u64 = 5;

/// Seconds after SPACE before recording starts (Auto Diagnostics' settle
/// time): pressing the key and the hand leaving the desk do not count.
fn settle() -> Duration {
    Duration::from_secs_f64(Config::default().rest_settle_secs)
}

fn judge(recording: &RestRecording, dpi: Option<f64>) -> RestJudgement {
    rest::judge(
        recording,
        SAMPLE_DURATION_SECS as usize,
        Config::default().rest_spread_windows,
        Scale::new(true, dpi),
    )
}

/// What the rating of the samples means for the suite's summary.
fn outcome_of(kind: RestKind) -> TestOutcome {
    match kind.rank() {
        0 => TestOutcome::NoIssues,
        1 => TestOutcome::Inconclusive,
        2 => TestOutcome::PossibleIssue,
        _ => TestOutcome::IssueFound,
    }
}

/// Returns what the test found, for the test suite's summary.
pub fn run() -> TestOutcome {
    println!("\n=== Jitter Test ===");
    println!("This test measures sensor noise when the mouse is stationary.");
    println!("\nInstructions:");
    println!("  1. Place your mouse on a stable surface");
    println!("  2. DO NOT touch or move the mouse");
    println!(
        "  3. Press SPACE to start a {}s sample",
        SAMPLE_DURATION_SECS
    );
    println!("  4. The test will measure any phantom movements\n");

    let dpi = super::liftoff::ask_dpi("so movement can be judged in mm");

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

    // A healthy sensor at rest sends nothing, so "no jitter" needs proof
    // that this device is the mouse and is connected.
    if !terminal::confirm_device_moves(
        "\nMove the mouse a little to confirm it is the one being tested...",
        |wait| input::read_events(&mut device, wait),
    ) {
        println!("No movement came from the selected device: it may be the wrong one of");
        println!("several entries, in use by another program, or disconnected.");
        terminal::wait_for_enter();
        return TestOutcome::NoDevice;
    }
    println!("Now let go of the mouse and leave it still.");

    let mut samples: Vec<JitterSample> = Vec::new();
    let mut judged: Vec<RestJudgement> = Vec::new();
    let mut set_aside = 0usize;
    let mut set_aside_in_a_row = 0usize;
    let mut current_movements: Vec<(i32, i32)> = Vec::new();
    let mut recording = RestRecording::default();
    let mut sampling = false;
    let mut sample_start: Option<Instant> = None;
    let mut last_print = Instant::now();
    let mut device_lost = false;
    let mut gaps = 0usize;

    let _guard = terminal::TerminalGuard::new();

    println!("Press SPACE to start sampling (don't touch mouse!), 'q' to finish.\n");

    loop {
        // The wait happens on the mouse below
        if event::poll(Duration::ZERO).unwrap_or(false) {
            if let Ok(Event::Key(key)) = event::read() {
                match key.code {
                    _ if key.kind != KeyEventKind::Press => {}
                    KeyCode::Char('q') => break,
                    KeyCode::Char(' ') if !sampling => {
                        sampling = true;
                        // Recording starts once the hand has left
                        sample_start = Some(Instant::now() + settle());
                        current_movements.clear();
                        recording = RestRecording::default();
                        println!("\r\x1B[KSampling... DO NOT TOUCH THE MOUSE OR THE DESK!");
                    }
                    _ => {}
                }
            }
        }

        // One Move per hardware report (evdev's separate REL_X/REL_Y events
        // merged), so a diagonal twitch counts as one event, not two.
        let Ok(batch) = input::read_events(&mut device, terminal::READ_WAIT) else {
            // The sample in progress did not see its whole time
            device_lost = true;
            break;
        };
        if batch.lost_data && sampling {
            // Some of the movement is gone: the sample cannot be rated
            sampling = false;
            sample_start = None;
            current_movements.clear();
            gaps += 1;
            println!("\r\x1B[KSample set aside: some movement was lost (the computer fell behind reading the mouse). Press SPACE to take it again.");
        }
        for timed in batch.events {
            let Some(start) = sample_start.filter(|&s| sampling && timed.time >= s) else {
                continue;
            };
            let t = timed.time.duration_since(start).as_secs_f64();
            recording.event(t, &timed.event);
            if let MouseEvent::Move { dx, dy } = timed.event {
                current_movements.push((dx, dy));
            }
        }

        // Check if sample complete
        if sampling {
            if let Some(start) = sample_start {
                if start.elapsed() >= Duration::from_secs(SAMPLE_DURATION_SECS) {
                    let this = judge(&recording, dpi);
                    if let Some(reason) = this.set_aside() {
                        set_aside += 1;
                        set_aside_in_a_row += 1;
                        println!(
                            "\r\x1B[KSample set aside: {}. {}",
                            reason,
                            if set_aside_in_a_row < rest::MAX_SET_ASIDE {
                                "Press SPACE to take it again.".to_string()
                            } else {
                                rest::set_aside_statement(set_aside_in_a_row)
                            }
                        );
                    } else {
                        set_aside_in_a_row = 0;
                        samples.push(analyze_jitter(&current_movements));
                        println!("\r\x1B[KSample {}: {}", samples.len(), sample_line(&this));
                        judged.push(this);
                    }

                    sampling = false;
                    sample_start = None;
                    current_movements.clear();
                }
            }
        }

        if last_print.elapsed() >= Duration::from_millis(200) {
            print!("\r\x1B[K");
            let now = Instant::now();
            if sampling && sample_start.is_some_and(|s| now < s) {
                print!("Letting the hand leave - recording starts in a moment | ");
            } else if sampling {
                let elapsed = sample_start
                    .map(|s| now.saturating_duration_since(s).as_secs())
                    .unwrap_or(0);
                print!(
                    "Sampling: {}s / {}s | Events: {} | ",
                    elapsed,
                    SAMPLE_DURATION_SECS,
                    current_movements.len()
                );
            } else {
                print!("Samples: {} | Press SPACE to sample | ", samples.len());
            }
            io::stdout().flush().ok();
            last_print = Instant::now();
        }
    }

    drop(_guard);

    println!("\n\n=== Jitter Test Complete ===\n");
    if set_aside > 0 {
        println!(
            "{} sample(s) set aside: touched or bumped while recording.\n",
            set_aside
        );
        if set_aside_in_a_row >= rest::MAX_SET_ASIDE {
            println!("{}\n", rest::set_aside_statement(set_aside_in_a_row));
        }
    }

    // Not a single report in any sample: a still sensor, or a mouse that
    // stopped sending input (unplugged, link lost). Only the mouse can say.
    let silent = !samples.is_empty() && samples.iter().all(|s| s.event_count == 0);
    let mut outcome = TestOutcome::Inconclusive;
    if silent
        && (device_lost
            || !terminal::confirm_device_moves(
                "No movement at all was recorded. Move the mouse a little to confirm it is still connected...",
                |wait| input::read_events(&mut device, wait),
            ))
    {
        println!("The mouse stopped sending input, so the samples measured nothing.");
        println!("Check the connection and run the test again.");
    } else if let Some(overall) = rest::overall(&judged) {
        let avg_events: f64 =
            samples.iter().map(|s| s.event_count as f64).sum::<f64>() / samples.len() as f64;
        let avg_distance: f64 =
            samples.iter().map(|s| s.total_distance).sum::<f64>() / samples.len() as f64;
        let max_single: f64 = samples
            .iter()
            .map(|s| s.max_single_move)
            .fold(0.0, f64::max);

        println!("Samples taken: {}", samples.len());
        println!("Sample duration: {}s each\n", SAMPLE_DURATION_SECS);

        let furthest = judged.iter().map(|j| j.reach).fold(0.0, f64::max);
        println!("Results:");
        println!("  Average movement reports:  {:.1} per sample", avg_events);
        println!(
            "  Furthest from the start:   {}",
            overall.scale.amount(furthest)
        );
        println!("  Average path length:       {:.2} counts", avg_distance);
        println!("  Largest single report:     {:.1} counts", max_single);

        println!("\nSample details:");
        for (i, this) in judged.iter().enumerate() {
            println!("  #{}: {}", i + 1, sample_line(this));
        }

        outcome = outcome_of(overall.kind);
        let mark = if outcome == TestOutcome::NoIssues {
            "✓"
        } else {
            "⚠"
        };
        println!("\n{} {}", mark, overall.kind.rating().to_uppercase());
        println!("  {}", overall.movement_text(false));
    } else {
        println!("No sample to rate.");
    }

    terminal::print_lost_data_note(gaps);
    if device_lost {
        terminal::print_device_lost();
        outcome = after_device_lost(outcome);
    }
    terminal::wait_for_enter();
    outcome
}

/// "Good - 12 report(s), up to 1 count (0.032 mm) from the start".
fn sample_line(judged: &RestJudgement) -> String {
    let mut line = format!(
        "{} - {} report(s), up to {} from the start",
        judged.kind.rating(),
        judged.reports,
        judged.scale.amount(judged.reach)
    );
    if let Some(speed) = judged.drift_speed() {
        line += &format!(", {}", speed);
    }
    line
}

fn analyze_jitter(movements: &[(i32, i32)]) -> JitterSample {
    if movements.is_empty() {
        return JitterSample {
            event_count: 0,
            total_distance: 0.0,
            avg_magnitude: 0.0,
            max_single_move: 0.0,
        };
    }

    let mut total_distance: f64 = 0.0;
    let mut max_single: f64 = 0.0;

    for (dx, dy) in movements {
        let magnitude = ((*dx as f64).powi(2) + (*dy as f64).powi(2)).sqrt();
        total_distance += magnitude;
        max_single = max_single.max(magnitude);
    }

    JitterSample {
        event_count: movements.len(),
        total_distance,
        avg_magnitude: total_distance / movements.len() as f64,
        max_single_move: max_single,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct JitterSample {
    pub event_count: usize,
    pub total_distance: f64,
    pub avg_magnitude: f64,
    pub max_single_move: f64,
}

/// Analyze jitter from movement data - exposed for testing
#[allow(dead_code)]
pub fn analyze_jitter_pub(movements: &[(i32, i32)]) -> JitterSample {
    analyze_jitter(movements)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn judged(moves: &[(f64, i32, i32)], dpi: Option<f64>) -> RestJudgement {
        let mut recording = RestRecording::default();
        for &(t, dx, dy) in moves {
            recording.event(t, &MouseEvent::Move { dx, dy });
        }
        judge(&recording, dpi)
    }

    #[test]
    fn one_burst_is_a_disturbance_not_jitter() {
        // The desk is bumped once: 25 reports, 40 counts, within a second
        let bump: Vec<(f64, i32, i32)> = (0..25).map(|i| (1.2 + 0.01 * i as f64, 1, 1)).collect();
        assert!(judged(&bump, None).set_aside().is_some());
        // A drifting sensor reports in most seconds of the sample
        let drift: Vec<(f64, i32, i32)> = (0..25).map(|i| (0.2 * i as f64, 1, 1)).collect();
        assert_eq!(judged(&drift, None).set_aside(), None);
        // A count or two of noise is not judged either way
        for quiet in [&[(0.5, 1, 0), (0.6, 1, 0)][..], &[]] {
            assert_eq!(judged(quiet, None).set_aside(), None);
        }
    }

    #[test]
    fn the_rating_decides_the_outcome() {
        let drift: Vec<(f64, i32, i32)> = (0..50).map(|i| (0.1 * i as f64, 1, 0)).collect();
        let slow: Vec<(f64, i32, i32)> = (0..10).map(|i| (0.5 * i as f64, 1, 0)).collect();
        let flicker: Vec<(f64, i32, i32)> = (0..50)
            .map(|i| (0.1 * i as f64, 1 - 2 * (i % 2), 0))
            .collect();
        // Out and back between places 8 counts apart
        let trembling: Vec<(f64, i32, i32)> = (0..40)
            .map(|i| {
                (
                    0.12 * i as f64,
                    [8, -16, 8, 0, 0][i % 5],
                    [0, 0, 0, 8, -8][i % 5],
                )
            })
            .collect();
        // Thrown by 5 mm in 10 ms at 1600 DPI, and still again
        let thrown = |times: &[f64]| -> Vec<(f64, i32, i32)> {
            let one = |&t: &f64| (0..10).map(move |i| (t + 0.001 * i as f64, 30, 9));
            times.iter().flat_map(one).collect()
        };
        let (often, once) = (thrown(&[0.5, 1.5, 2.5]), thrown(&[2.5]));
        for (moves, dpi, outcome) in [
            (&[][..], None, TestOutcome::NoIssues),
            (&flicker, None, TestOutcome::NoIssues),
            (&slow, Some(800.0), TestOutcome::PossibleIssue),
            (&drift, Some(800.0), TestOutcome::IssueFound),
            (&trembling, Some(800.0), TestOutcome::PossibleIssue),
            (&trembling, None, TestOutcome::Inconclusive),
            (&often, Some(1600.0), TestOutcome::IssueFound),
            (&often, None, TestOutcome::Inconclusive),
            (&once, Some(1600.0), TestOutcome::Inconclusive),
        ] {
            let judged = judged(moves, dpi);
            assert_eq!(judged.set_aside(), None);
            assert_eq!(outcome_of(judged.kind), outcome);
        }
        // Five samples of a 125 Hz mouse, two of them with a jump too quick
        // to show clearly: not "no issues", though three were still
        let quick = judged(&[(2.0, 150, 45), (2.008, 150, 45)], Some(1600.0));
        let still = judged(&[], Some(1600.0));
        let samples = [&still, &quick, &still, &quick, &still].map(Clone::clone);
        let overall = rest::overall(&samples).unwrap();
        assert_eq!(outcome_of(overall.kind), TestOutcome::Inconclusive);
        assert_eq!(overall.kind.rating(), "Possible jumps");
        let line = sample_line(&judged(&slow, Some(800.0)));
        assert_eq!(
            line,
            "Slow drift - 10 report(s), up to 10 counts (0.32 mm) from the start, about 120 counts a minute (0.064 mm/s)"
        );
    }

    #[test]
    fn test_analyze_jitter_empty_input() {
        let result = analyze_jitter(&[]);
        assert_eq!(result.event_count, 0);
        assert_eq!(result.total_distance, 0.0);
        assert_eq!(result.avg_magnitude, 0.0);
        assert_eq!(result.max_single_move, 0.0);
    }

    #[test]
    fn test_analyze_jitter_single_movement() {
        let movements = vec![(3, 4)]; // Pythagorean: sqrt(9+16) = 5.0
        let result = analyze_jitter(&movements);

        assert_eq!(result.event_count, 1);
        assert!((result.total_distance - 5.0).abs() < 0.001);
        assert!((result.avg_magnitude - 5.0).abs() < 0.001);
        assert!((result.max_single_move - 5.0).abs() < 0.001);
    }

    #[test]
    fn test_analyze_jitter_multiple_movements() {
        // (3,4) = 5.0, (0,1) = 1.0, (1,0) = 1.0
        let movements = vec![(3, 4), (0, 1), (1, 0)];
        let result = analyze_jitter(&movements);

        assert_eq!(result.event_count, 3);
        assert!((result.total_distance - 7.0).abs() < 0.001); // 5 + 1 + 1
        assert!((result.avg_magnitude - 7.0 / 3.0).abs() < 0.001);
        assert!((result.max_single_move - 5.0).abs() < 0.001);
    }

    #[test]
    fn test_analyze_jitter_zero_movement() {
        let movements = vec![(0, 0), (0, 0)];
        let result = analyze_jitter(&movements);

        assert_eq!(result.event_count, 2);
        assert_eq!(result.total_distance, 0.0);
        assert_eq!(result.avg_magnitude, 0.0);
        assert_eq!(result.max_single_move, 0.0);
    }

    #[test]
    fn test_analyze_jitter_negative_values() {
        // (-3,-4) = 5.0, magnitude should be positive
        let movements = vec![(-3, -4)];
        let result = analyze_jitter(&movements);

        assert!((result.total_distance - 5.0).abs() < 0.001);
        assert!((result.max_single_move - 5.0).abs() < 0.001);
    }

    #[test]
    fn test_analyze_jitter_large_movement() {
        let movements = vec![(100, 100), (1, 1)];
        let result = analyze_jitter(&movements);

        let large_magnitude = (100.0_f64.powi(2) + 100.0_f64.powi(2)).sqrt();
        assert!((result.max_single_move - large_magnitude).abs() < 0.001);
    }

    #[test]
    fn test_analyze_jitter_calculates_correct_average() {
        // Test that average is total_distance / event_count
        let movements = vec![(6, 8), (3, 4)]; // 10.0 + 5.0 = 15.0 total, avg = 7.5
        let result = analyze_jitter(&movements);

        assert_eq!(result.event_count, 2);
        assert!((result.total_distance - 15.0).abs() < 0.001);
        assert!((result.avg_magnitude - 7.5).abs() < 0.001);
    }
}
