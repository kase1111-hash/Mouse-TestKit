//! Stutter Detection Test
//! Detects mouse movement stutter and irregularities
//!
//! Only intervals during fast, steady movement are judged (see
//! `mouse_testkit::analysis::stutter::StutterDetector`): slow movement,
//! reversals and pauses legitimately leave gaps between reports.

use super::standard::{after_device_lost, TestOutcome};
use crate::terminal;
use crossterm::event::{self, Event, KeyCode, KeyEvent};
use mouse_testkit::analysis::stutter::{
    StutterDetector, StutterRating, DEFAULT_STUTTER_MULTIPLIER, MIN_JUDGED_SECS, MIN_STUTTER_GAP_MS,
};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::input::{self, MouseEvent};
#[cfg(target_os = "windows")]
use crate::input_windows::{self as input, MouseEvent};

/// Judged intervals kept for the live graph.
const GRAPH_SAMPLES: usize = 60;

/// Returns what the test found, for the test suite's summary.
pub fn run() -> TestOutcome {
    println!("\n=== Stutter Detection Test ===");
    println!(
        "Move your mouse quickly and continuously in circles, on the surface: do not lift it."
    );
    println!("Only fast, steady movement is judged; slow movement, direction");
    println!("reversals and pauses are ignored because a mouse legitimately");
    println!("sends fewer reports then. At 4000-8000 Hz use 1600+ DPI or move faster.");
    println!("Press 'q' to quit.\n");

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

    let mut detector = StutterDetector::new(DEFAULT_STUTTER_MULTIPLIER);
    let mut recent: VecDeque<f64> = VecDeque::with_capacity(GRAPH_SAMPLES + 1);
    let epoch = Instant::now();
    let mut last_print = Instant::now();
    let mut gaps = 0usize;
    let mut device_lost = false;

    let _guard = terminal::TerminalGuard::new();

    println!("\nMonitoring... (press 'q' to quit)\n");

    loop {
        // The wait happens on the mouse below
        if event::poll(Duration::ZERO).unwrap_or(false) {
            if let Ok(Event::Key(KeyEvent {
                code: KeyCode::Char('q'),
                ..
            })) = event::read()
            {
                break;
            }
        }

        // One Move per hardware report, stamped when the device sent it
        let Ok(batch) = input::read_events(&mut device, terminal::READ_WAIT) else {
            device_lost = true;
            break;
        };
        if batch.lost_data {
            // The hole left by dropped reports is not a stutter of the mouse
            gaps += 1;
            detector.break_continuity();
        }
        for timed in batch.events {
            if let MouseEvent::Move { dx, dy } = timed.event {
                let t = timed.time.saturating_duration_since(epoch).as_secs_f64();
                if let Some(interval) = detector.feed(t, dx, dy) {
                    recent.push_back(interval);
                    if recent.len() > GRAPH_SAMPLES {
                        recent.pop_front();
                    }
                }
            }
        }

        if last_print.elapsed() >= Duration::from_millis(200) {
            // Raw mode: every line must end in "\r\n" (see raw_lines)
            let frame = format!(
                "=== Stutter Detection ===\n\n{}\nPress 'q' to quit\n",
                live_text(&detector, &recent)
            );
            print!("\x1B[2J\x1B[1;1H{}", terminal::raw_lines(&frame));

            use std::io::Write;
            std::io::stdout().flush().ok();
            last_print = Instant::now();
        }
    }

    drop(_guard);

    println!("\n\n=== Stutter Test Complete ===");
    print_summary(&detector);

    terminal::print_lost_data_note(gaps);
    let mut outcome = rating_outcome(detector.rating());
    if device_lost {
        terminal::print_device_lost();
        outcome = after_device_lost(outcome);
    }
    terminal::wait_for_enter();
    outcome
}

/// What a session's rating means to the test suite's summary.
fn rating_outcome(rating: StutterRating) -> TestOutcome {
    match rating {
        StutterRating::Inconclusive | StutterRating::Unexplained => TestOutcome::Inconclusive,
        StutterRating::Excellent | StutterRating::Good => TestOutcome::NoIssues,
        StutterRating::Fair | StutterRating::Lossy | StutterRating::RateChanged => {
            TestOutcome::PossibleIssue
        }
        StutterRating::Poor => TestOutcome::IssueFound,
    }
}

/// The live screen below the title.
fn live_text(detector: &StutterDetector, recent: &VecDeque<f64>) -> String {
    match (detector.median_interval_ms(), detector.threshold_ms()) {
        (Some(median), Some(threshold)) => {
            let samples: Vec<f64> = recent.iter().copied().collect();
            format!(
                "Typical interval: {:.3} ms (~{:.0} Hz) | Stutter threshold: {:.2} ms\nFast movement judged: {:.1} s ({} intervals) | Stutters: {} | Worst: {:.1} ms\n\n{}\n",
                median,
                1000.0 / median,
                threshold,
                detector.judged_secs(),
                detector.judged(),
                detector.stutter_count(),
                detector.worst_gap_ms(),
                render_stutter_graph(&samples, median, threshold)
            )
        }
        _ => format!(
            "Waiting for fast movement... ({} reports seen, {} fast intervals collected)\nMove the mouse quickly in circles. At 2000 Hz and up, a DPI of 1600 or more helps.\n",
            detector.reports(),
            detector.pending()
        ),
    }
}

fn print_summary(detector: &StutterDetector) {
    let rating = detector.rating();
    println!(
        "Fast movement judged: {:.1} s ({} intervals)",
        detector.judged_secs(),
        detector.judged()
    );
    if let Some(hz) = detector.polling_hz() {
        let apart = detector.delivered().apart_from(hz);
        match apart.filter(|_| detector.rate_change().is_none()) {
            Some(delivered) => println!(
                "Reports arriving during fast movement: ~{:.0} a second (most {:.2} ms apart)",
                delivered,
                1000.0 / hz
            ),
            None => println!(
                "Polling rate during fast movement: {}",
                match detector.rate_change().map(|change| change.rates()) {
                    Some([slow, fast]) => format!("{} to {} Hz", slow, fast),
                    None => format!("~{:.0} Hz", hz),
                }
            ),
        }
    }
    println!("Total stutter events: {}", detector.stutter_count());

    if detector.stutter_count() > 0 {
        let (minor, moderate, severe) = detector.severity_counts();
        println!("  Severe (8+ ms late):  {}", severe);
        println!("  Moderate (4-8 ms):    {}", moderate);
        println!("  Minor (under 4 ms):   {}", minor);
        println!("  Worst gap: {:.1} ms", detector.worst_gap_ms());
        if detector.freezes() > 0 {
            println!(
                "  Freezes (0.1-1 s while moving): {} ({} lost the movement)",
                detector.freezes(),
                detector.dropouts()
            );
        }
    }
    let (gaps, longest) = detector.gaps();
    if gaps > 0 {
        println!(
            "Gaps of 0.1-1 s, stops of your hand included: {}, longest {:.0} ms",
            gaps, longest
        );
    }
    println!("Time lost to late reports: {:.2}%", detector.lost_percent());
    for (note, _) in detector.notes() {
        println!("{}", note);
    }

    println!("\nRating: {} - {}", rating.label(), rating.message());
    if rating == StutterRating::Inconclusive {
        println!(
            "Need at least {:.0} s of fast movement to rate (got {:.1} s).",
            MIN_JUDGED_SECS,
            detector.judged_secs()
        );
    }
    println!(
        "(A stutter is a gap between reports during fast movement longer than {:.1}x the typical interval and longer than {:.1} ms. A freeze is a stutter of 0.1-1 s while moving: the held-back movement then arrives at once, or the reports go on at full speed with it lost; two or more rate the session at least Fair. Under 1000 Hz a freeze that loses the movement looks like a hard stop of the hand, and below full speed like a mouse lifted off the pad: when such stops repeat, the session is Inconclusive.)",
        DEFAULT_STUTTER_MULTIPLIER, MIN_STUTTER_GAP_MS
    );
}

fn render_stutter_graph(deltas: &[f64], median: f64, threshold: f64) -> String {
    let width = GRAPH_SAMPLES;
    let height = 10;

    if deltas.is_empty() {
        return String::from("No data yet...");
    }

    let max = deltas.iter().cloned().fold(threshold, f64::max);
    let min = 0.0;
    let range = max - min;

    let mut output = String::new();
    output.push_str(&format!(
        "Interval graph, fast movement only (last {} samples)\n",
        deltas.len()
    ));
    output.push_str(&format!("{:5.1}ms ┌", max));
    output.push_str(&"─".repeat(width));
    output.push_str("┐\n");

    for row in (0..height).rev() {
        let level = min + (range * row as f64 / height as f64);
        output.push_str("        │");

        for val in deltas {
            if *val >= level {
                let late = *val - median;
                if *val <= threshold {
                    output.push('░');
                } else if late >= 8.0 {
                    output.push('█');
                } else if late >= 4.0 {
                    output.push('▓');
                } else {
                    output.push('▒');
                }
            } else {
                output.push(' ');
            }
        }
        for _ in 0..(width.saturating_sub(deltas.len())) {
            output.push(' ');
        }
        output.push_str("│\n");
    }

    output.push_str(&format!("{:5.1}ms └", min));
    output.push_str(&"─".repeat(width));
    output.push_str("┘\n");
    output.push_str("      Legend: ░ Normal  ▒ Minor  ▓ Moderate  █ Severe\n");
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_screen_has_no_bare_line_feeds() {
        let mut d = StutterDetector::new(DEFAULT_STUTTER_MULTIPLIER);
        for i in 0..200 {
            d.feed(i as f64 / 1000.0, 3, 1);
        }
        let recent: VecDeque<f64> = std::iter::repeat_n(1.0, 30).collect();
        let screen = terminal::raw_lines(&live_text(&d, &recent));
        assert!(screen.contains("Typical interval"), "{}", screen);
        assert!(!screen.replace("\r\n", "").contains('\n'), "{}", screen);
    }

    /// `secs` of 1000 Hz reports of 4 counts from `t0`, with the reports
    /// from `hole.0` to `hole.1` (seconds) missing.
    fn feed_1khz(d: &mut StutterDetector, t0: f64, secs: f64, hole: Option<(f64, f64)>) -> f64 {
        let n = (secs * 1000.0) as usize;
        for i in 0..n {
            let t = t0 + i as f64 / 1000.0;
            if hole.is_some_and(|(from, to)| t >= from && t < to) {
                continue;
            }
            d.feed(t, 4, 1);
        }
        t0 + n as f64 / 1000.0
    }

    #[test]
    fn reports_dropped_by_the_system_are_not_a_stutter() {
        // The reader stalls for 30 ms during fast movement and the kernel
        // drops the queued reports: without the gap mark that is a severe
        // stutter of a healthy mouse.
        let mut d = StutterDetector::new(DEFAULT_STUTTER_MULTIPLIER);
        let t = feed_1khz(&mut d, 0.0, 2.0, None);
        d.break_continuity();
        feed_1khz(&mut d, t + 0.030, 2.0, None);
        assert_eq!(d.stutter_count(), 0);

        // The same hole in the mouse's own reports is still caught
        let mut d = StutterDetector::new(DEFAULT_STUTTER_MULTIPLIER);
        feed_1khz(&mut d, 0.0, 4.0, Some((2.0, 2.030)));
        assert_eq!(d.stutter_count(), 1);
    }

    #[test]
    fn graph_marks_only_intervals_over_the_threshold() {
        let rendered = render_stutter_graph(&[1.0, 1.0, 1.1, 6.0, 12.0], 1.0, 2.5);
        let graph = rendered.split("Legend").next().unwrap();
        assert!(graph.contains('░'), "{}", graph);
        assert!(graph.contains('▓'), "{}", graph);
        assert!(graph.contains('█'), "{}", graph);
        assert!(!graph.contains('▒'), "{}", graph);
        assert_eq!(render_stutter_graph(&[], 1.0, 2.5), "No data yet...");
    }
}
