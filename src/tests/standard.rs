//! Industry Standard Tests
//! Runs all standard mouse testing protocols one after another.
//!
//! The summary only reports what each test actually found: every test returns
//! a [`TestOutcome`]. A test that was skipped, stopped or had no mouse is
//! never counted as completed.

use std::io::{self, Write};

#[cfg(target_os = "linux")]
use crate::input;
#[cfg(target_os = "windows")]
use crate::input_windows as input;

/// What a CLI test found, so the batch runner can summarise honestly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestOutcome {
    /// The user quit at the test's start prompt, so nothing was measured.
    NotRun,
    /// No mouse was selected, or another program has taken it, so nothing
    /// was measured.
    NoDevice,
    /// The test ran but gives no verdict, for whatever reason: too little
    /// data, samples that disagree, a DPI that is not known or a mouse that
    /// disconnected. The test's own text says which and what to do.
    Inconclusive,
    /// A measurement with no pass/fail meaning (e.g. reaction time).
    Measured,
    /// A measured report rate (Hz), which has no pass/fail meaning either:
    /// only the user knows what rate the mouse is sold with.
    MeasuredRate(u32),
    /// Enough data was collected and nothing wrong was found.
    NoIssues,
    /// Something was seen once; a re-test decides whether it is real.
    PossibleIssue,
    /// A problem was found.
    IssueFound,
}

/// Status of one test in the suite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestStatus {
    /// Skipped by the user, or the suite was stopped before it.
    NotRun,
    /// Ran and reported this outcome.
    Finished(TestOutcome),
}

impl TestStatus {
    fn label(self) -> String {
        match self {
            TestStatus::NotRun => "- Not run",
            TestStatus::Finished(outcome) => match outcome {
                TestOutcome::NotRun => "- Not run",
                TestOutcome::NoDevice => "✗ Not run (no mouse to test)",
                TestOutcome::Inconclusive => "? Inconclusive (no verdict)",
                TestOutcome::Measured => "Measured (no pass/fail)",
                TestOutcome::MeasuredRate(hz) => {
                    return format!("Measured {} Hz (compare with the mouse's setting)", hz)
                }
                TestOutcome::NoIssues => "✓ No problem found",
                TestOutcome::PossibleIssue => "⚠ Possible problem - re-test",
                TestOutcome::IssueFound => "⚠ Problem found - see above",
            },
        }
        .to_string()
    }
}

/// A test and how to start it.
type SuiteTest = (&'static str, fn() -> TestOutcome);

const SUITE: [SuiteTest; 10] = [
    ("Polling Rate", super::polling::run),
    ("Stutter Detection", super::stutter::run),
    ("Click Reaction Time", super::click_response::run),
    ("Click Stickiness", super::click_sticky::run),
    ("Lift-Off Jump", super::liftoff::run),
    ("DPI Accuracy", super::dpi::run),
    ("Angle Snapping", super::angle_snap::run),
    ("Acceleration", super::acceleration::run),
    ("Double-Click", super::double_click::run),
    ("Jitter", super::jitter::run),
];

/// What the menu offers beside the suite: finishing it is not the whole
/// check. The numbers are the main menu's.
const NOT_IN_SUITE: &str = "Not part of this suite: Auto Diagnostics (menu 13), which is also the only test\nhere of the scroll wheel, and the USB Conflict Scanner (menu 3, Linux only).";

/// What the user chose at the prompt before a test.
enum NextStep {
    Run,
    Skip,
    Stop,
}

pub fn run_all() {
    println!("\n=== Industry Standard Mouse Test Suite ===\n");
    println!("This runs the tests below one after another.");
    println!("Each test can be exited by pressing 'q'; before each one you can skip it");
    println!("or stop the suite.\n");
    println!("Tests included:");
    for (i, (name, _)) in SUITE.iter().enumerate() {
        println!(" {:2}. {}", i + 1, name);
    }
    println!("\n{}\n", NOT_IN_SUITE);

    if !mouse_present() {
        println!("No test can run without one: see the message above, then try again.");
        println!("\nPress Enter to return to menu...");
        let mut input = String::new();
        io::stdin().read_line(&mut input).ok();
        return;
    }

    print!("Press Enter to begin, or 'q' to cancel: ");
    io::stdout().flush().ok();

    let mut input = String::new();
    match io::stdin().read_line(&mut input) {
        Ok(0) | Err(_) => return,
        Ok(_) => {}
    }
    if input.trim().eq_ignore_ascii_case("q") {
        println!("Test suite cancelled.");
        return;
    }

    let total = SUITE.len();
    let mut statuses = [TestStatus::NotRun; SUITE.len()];
    let mut stopped = false;

    for (i, (name, run)) in SUITE.iter().enumerate() {
        // The first test was just confirmed with Enter above.
        if i > 0 {
            match ask_next(i + 1, total, name) {
                NextStep::Run => {}
                NextStep::Skip => continue,
                NextStep::Stop => {
                    stopped = true;
                    break;
                }
            }
        }

        println!("\n══════════════════════════════════════════════════════════");
        println!("TEST {}/{}: {}", i + 1, total, name);
        println!("══════════════════════════════════════════════════════════");
        statuses[i] = reported_status(run());
    }

    println!("\n╔══════════════════════════════════════════════════════════╗");
    if stopped {
        println!("║              TEST SUITE STOPPED                          ║");
    } else {
        println!("║              TEST SUITE FINISHED                         ║");
    }
    println!("╚══════════════════════════════════════════════════════════╝\n");

    println!("Results Summary:");
    println!("─────────────────────────────────────────────");
    for ((name, _), status) in SUITE.iter().zip(statuses.iter()) {
        println!("  {:<20} {}", format!("{}:", name), status.label());
    }
    println!("─────────────────────────────────────────────");
    println!("\n{}", summary(&statuses));
    println!("{}", NOT_IN_SUITE);

    println!("\nPress Enter to return to menu...");
    input.clear();
    io::stdin().read_line(&mut input).ok();
}

/// Status of a test that reports what it found: one the user quit before
/// it started did not run.
fn reported_status(outcome: TestOutcome) -> TestStatus {
    match outcome {
        TestOutcome::NotRun => TestStatus::NotRun,
        outcome => TestStatus::Finished(outcome),
    }
}

/// What a test found once its mouse disconnected part way: problems seen
/// before stay (they came from real input), but a clean result cannot be
/// claimed for a test that was cut short.
pub fn after_device_lost(outcome: TestOutcome) -> TestOutcome {
    match outcome {
        TestOutcome::NoIssues => TestOutcome::Inconclusive,
        outcome => outcome,
    }
}

/// Printed in place of a clean verdict by a test whose mouse disconnected
/// part way (see [`after_device_lost`]).
pub const CUT_SHORT_VERDICT: &str = "? Inconclusive - the mouse disconnected before the test finished. Nothing\n  wrong was seen before that, but the test is not complete.";

/// [`after_device_lost`] for a verdict and the lines that state it: a
/// clean verdict's lines become [`CUT_SHORT_VERDICT`].
pub fn verdict_after_device_lost(
    outcome: TestOutcome,
    lines: Vec<String>,
) -> (TestOutcome, Vec<String>) {
    match outcome {
        TestOutcome::NoIssues => (
            TestOutcome::Inconclusive,
            vec![CUT_SHORT_VERDICT.to_string()],
        ),
        outcome => (outcome, lines),
    }
}

/// Whether any mouse device can be opened at all.
fn mouse_present() -> bool {
    !input::find_mouse_devices().is_empty()
}

/// Ask before the next test whether to run it, skip it or stop the suite.
fn ask_next(number: usize, total: usize, name: &str) -> NextStep {
    print!(
        "\nNext: test {}/{} - {}. Press Enter to start, 's' to skip, 'q' to stop the suite: ",
        number, total, name
    );
    io::stdout().flush().ok();
    let mut input = String::new();
    match io::stdin().read_line(&mut input) {
        // Closed or unreadable stdin: stop instead of running unattended.
        Ok(0) | Err(_) => NextStep::Stop,
        Ok(_) => match input.trim().to_ascii_lowercase().as_str() {
            "q" => NextStep::Stop,
            "s" => NextStep::Skip,
            _ => NextStep::Run,
        },
    }
}

/// One-paragraph summary of the suite. Never claims success for tests that
/// were not run, had no mouse, or gave no verdict.
pub fn summary(statuses: &[TestStatus]) -> String {
    let count = |f: &dyn Fn(&TestStatus) -> bool| statuses.iter().filter(|s| f(s)).count();
    let problems = count(&|s| *s == TestStatus::Finished(TestOutcome::IssueFound));
    let possible = count(&|s| *s == TestStatus::Finished(TestOutcome::PossibleIssue));
    let clean = count(&|s| *s == TestStatus::Finished(TestOutcome::NoIssues));
    let measured = count(&|s| {
        matches!(
            s,
            TestStatus::Finished(TestOutcome::Measured | TestOutcome::MeasuredRate(_))
        )
    });
    let inconclusive = count(&|s| *s == TestStatus::Finished(TestOutcome::Inconclusive));
    let not_run = count(&|s| {
        matches!(
            s,
            TestStatus::NotRun | TestStatus::Finished(TestOutcome::NoDevice | TestOutcome::NotRun)
        )
    });

    let mut lines = Vec::new();
    if problems + possible + clean + measured + inconclusive == 0 {
        lines.push("No test produced a result.".to_string());
    } else {
        if problems > 0 {
            lines.push(format!("⚠ Problems found in {} test(s).", problems));
        }
        if possible > 0 {
            lines.push(format!(
                "⚠ Possible problems in {} test(s); re-run them to confirm.",
                possible
            ));
        }
        if problems == 0 && possible == 0 && clean > 0 {
            lines.push(format!(
                "✓ No problems found by the {} test(s) that gave a verdict.",
                clean
            ));
        }
        if measured > 0 {
            lines.push(format!(
                "{} test(s) show a measurement above that has no pass or fail.",
                measured
            ));
        }
        if inconclusive > 0 {
            lines.push(format!(
                "{} test(s) were inconclusive; run them again on their own to see why and what to do.",
                inconclusive
            ));
        }
    }
    if not_run > 0 {
        lines.push(format!("{} test(s) did not run.", not_run));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_no_mouse_or_quit_is_not_reported_as_success() {
        let statuses = [
            TestStatus::Finished(TestOutcome::NoDevice),
            TestStatus::NotRun,
            TestStatus::NotRun,
        ];
        let s = summary(&statuses);
        assert!(s.contains("No test produced a result"), "{}", s);
        assert!(s.contains("3 test(s) did not run"), "{}", s);
        assert!(!s.contains('✓'), "{}", s);
        assert!(!s.to_lowercase().contains("success"), "{}", s);
    }

    #[test]
    fn test_without_a_mouse_did_not_run() {
        // Device selection cancelled
        let statuses = [
            reported_status(TestOutcome::NoDevice),
            reported_status(TestOutcome::MeasuredRate(998)),
        ];
        assert!(statuses[1].label().contains("998 Hz"));
        let s = summary(&statuses);
        assert!(s.contains("1 test(s) did not run"), "{}", s);
        assert!(s.contains("1 test(s) show a measurement"), "{}", s);
    }

    #[test]
    fn test_problem_outranks_clean_results() {
        let statuses = [
            TestStatus::Finished(TestOutcome::NoIssues),
            TestStatus::Finished(TestOutcome::IssueFound),
            TestStatus::Finished(TestOutcome::Measured),
        ];
        let s = summary(&statuses);
        assert!(s.contains("Problems found in 1 test(s)"), "{}", s);
        assert!(!s.contains("No problems found"), "{}", s);
        assert!(s.contains("1 test(s) show a measurement"), "{}", s);
    }

    #[test]
    fn test_clean_run_mentions_only_what_gave_a_verdict() {
        let statuses = [
            TestStatus::Finished(TestOutcome::NoIssues),
            TestStatus::Finished(TestOutcome::NoIssues),
            TestStatus::Finished(TestOutcome::Inconclusive),
            TestStatus::Finished(TestOutcome::Measured),
            TestStatus::NotRun,
        ];
        let s = summary(&statuses);
        assert!(s.contains("No problems found by the 2 test(s)"), "{}", s);
        assert!(s.contains("1 test(s) were inconclusive"), "{}", s);
        assert!(s.contains("1 test(s) did not run"), "{}", s);
    }

    #[test]
    fn test_quit_at_the_start_prompt_is_not_run() {
        // 'q' at the reaction test's "press any key to start" prompt
        let statuses = [
            reported_status(TestOutcome::NotRun),
            reported_status(TestOutcome::NoIssues),
        ];
        assert_eq!(statuses[0], TestStatus::NotRun);
        let s = summary(&statuses);
        assert!(s.contains("1 test(s) did not run"), "{}", s);
        assert!(!s.contains("inconclusive"), "{}", s);
    }

    #[test]
    fn test_a_disconnect_never_leaves_a_clean_verdict() {
        assert_eq!(
            after_device_lost(TestOutcome::NoIssues),
            TestOutcome::Inconclusive
        );
        // What was found before the mouse went away still stands
        for kept in [
            TestOutcome::IssueFound,
            TestOutcome::PossibleIssue,
            TestOutcome::Measured,
            TestOutcome::MeasuredRate(125),
            TestOutcome::Inconclusive,
        ] {
            assert_eq!(after_device_lost(kept), kept);
            let lines = vec!["⚠ found before".to_string()];
            assert_eq!(
                verdict_after_device_lost(kept, lines.clone()),
                (kept, lines)
            );
        }
        // No clean line is printed for a test that was cut short
        let (outcome, lines) =
            verdict_after_device_lost(TestOutcome::NoIssues, vec!["✓ No jumps".to_string()]);
        assert_eq!(outcome, TestOutcome::Inconclusive);
        assert!(lines.iter().all(|l| !l.contains('✓')), "{:?}", lines);
        assert!(lines[0].starts_with("? Inconclusive"));
    }

    #[test]
    fn test_status_labels_distinguish_not_run_from_finished() {
        assert_ne!(
            TestStatus::NotRun.label(),
            TestStatus::Finished(TestOutcome::NoIssues).label()
        );
        assert!(TestStatus::Finished(TestOutcome::NoDevice)
            .label()
            .contains("no mouse"));
        assert!(!TestStatus::Finished(TestOutcome::Measured)
            .label()
            .contains('✓'));
    }

    #[test]
    fn test_inconclusive_does_not_name_a_reason_it_does_not_know() {
        // Polling and Stutter redraw the screen: a verdict's text may be
        // gone from it by the end
        let status = TestStatus::Finished(TestOutcome::Inconclusive);
        for text in [status.label(), summary(&[status])] {
            assert!(text.to_lowercase().contains("inconclusive"), "{}", text);
            for wrong in ["data", "above"] {
                assert!(!text.contains(wrong), "{}", text);
            }
        }
        assert!(summary(&[status]).contains("run them again on their own"));
    }

    #[test]
    fn test_what_the_suite_leaves_out_is_named() {
        let names: Vec<&str> = SUITE.iter().map(|(name, _)| *name).collect();
        for left_out in ["Auto Diagnostics", "scroll wheel", "USB Conflict Scanner"] {
            assert!(NOT_IN_SUITE.contains(left_out));
            assert!(!names.contains(&left_out));
        }
    }
}
