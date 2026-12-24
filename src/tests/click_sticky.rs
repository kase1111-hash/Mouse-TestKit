//! Click Stickiness Test
//! Tests for stuck, late-releasing or bouncing buttons and looks for lost
//! clicks.
//!
//! Hold times come from the device's own timestamps. The rules are the Auto
//! Diagnostics ones (`analysis::clicks`), so the CLI, the GUI and the
//! check-up agree on what counts as sticky: a deliberate normal click is held
//! for roughly 80-150 ms, so only holds well beyond that and beyond the
//! button's other clicks count, and a single long hold is treated as the
//! hand, not the switch.
//!
//! This is also the terminal's place to click a button very often: gaps in a
//! steady beat are named as possible lost clicks, as on the GUI's Click
//! Response page (the terminal's own click response test waits for a cue
//! before each click, so there is no beat in it).

use super::standard::{self, TestOutcome};
use crate::terminal;
use crossterm::event::{self, Event, KeyCode, KeyEvent};
use mouse_testkit::analysis::clicks::{
    by_button, too_many_gaps, typical_ms, ClickLog, HoldKind, RhythmVerdict, CLICKS_TO_FIND_LOSSES,
    NOT_READABLE,
};
use mouse_testkit::analysis::diagnostics::Config;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::input::{self, MouseEvent};
#[cfg(target_os = "windows")]
use crate::input_windows::{self as input, MouseEvent};

pub fn run() -> TestOutcome {
    let cfg = Config::default();
    println!("\n=== Click Stickiness Test ===");
    println!("Click normally - short clicks, as when clicking a link - about 20 times");
    println!("with each button you want to check. The test measures how long each");
    println!(
        "click is held; now and then one over {:.0} ms, far longer than your others,",
        cfg.sticky_threshold_ms
    );
    println!("is a slow release.");
    println!("Keep a steady beat, one or two clicks a second, like a slow clock: a missing");
    println!(
        "beat shows a lost click. If you suspect one, click {} times without a pause and",
        CLICKS_TO_FIND_LOSSES
    );
    println!("count along: if the test counts fewer twice in a row, clicks are being lost.");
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

    // Clicks made while the device list waited are queued with their own
    // times: they are not part of the test.
    terminal::discard_queued(|wait| input::read_events(&mut device, wait));
    let start = Instant::now();
    let mut log = ClickLog::new(&cfg);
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

        let Ok(batch) = input::read_events(&mut device, terminal::READ_WAIT) else {
            // A button held when the mouse went away is no stuck switch
            device_lost = true;
            log.input_gap();
            break;
        };
        if batch.lost_data {
            gaps += 1;
            log.input_gap();
        }
        for timed in batch.events {
            let Some(t) = terminal::secs_after(start, timed.time) else {
                continue;
            };
            match timed.event {
                MouseEvent::ButtonPress(button) => log.press(t, button),
                MouseEvent::ButtonRelease(button) => {
                    let Some(hold_ms) = log.release(t, button) else {
                        continue;
                    };
                    if hold_ms > cfg.sticky_threshold_ms {
                        println!(
                            "\r\x1B[K{} button held for {:.0} ms",
                            button.label(),
                            hold_ms
                        );
                    } else if hold_ms < cfg.micro_press_ms {
                        println!(
                            "\r\x1B[K⚠ {} press lasted only {:.1} ms (too short for a finger)",
                            button.label(),
                            hold_ms
                        );
                    }
                }
                _ => {}
            }
        }

        if last_print.elapsed() >= Duration::from_millis(500) {
            print!("\r\x1B[K");
            let holds = all_holds(&log);
            if holds.is_empty() {
                print!("Waiting for clicks... (Press 'q' to quit)");
            } else {
                let long = holds.iter().filter(|&&h| h > cfg.sticky_threshold_ms);
                print!(
                    "Clicks: {} | Long (>{:.0} ms): {} | Typical hold: {:.0} ms | Max: {:.0} ms",
                    by_button(log.clicks_by_button()),
                    cfg.sticky_threshold_ms,
                    long.count(),
                    typical_ms(&holds).unwrap_or(0.0),
                    holds.iter().copied().fold(0.0, f64::max)
                );
            }

            use std::io::Write;
            std::io::stdout().flush().ok();
            last_print = Instant::now();
        }
    }

    drop(_guard);

    let now = Instant::now()
        .saturating_duration_since(start)
        .as_secs_f64();
    let (mut outcome, mut lines) = report(&log, now, &cfg);
    if device_lost {
        (outcome, lines) = standard::verdict_after_device_lost(outcome, lines);
    }

    println!("\n\n=== Click Stickiness Test Complete ===\n");

    if !all_holds(&log).is_empty() {
        println!("Hold times by button:");
        for button in log.buttons() {
            let holds = log.holds_ms(button);
            let Some(typical) = typical_ms(&holds) else {
                continue;
            };
            let long = holds.iter().filter(|&&h| h > cfg.sticky_threshold_ms);
            println!(
                "  {:<8} {} clicks, typically {:.0} ms, longest {:.0} ms, {} over {:.0} ms",
                format!("{}:", button.label()),
                holds.len(),
                typical,
                holds.iter().copied().fold(0.0, f64::max),
                long.count(),
                cfg.sticky_threshold_ms
            );
        }
        println!();
    }

    for line in &lines {
        println!("{}", line);
    }

    terminal::print_lost_data_note(gaps);
    if device_lost {
        terminal::print_device_lost();
    }
    terminal::wait_for_enter();
    outcome
}

fn all_holds(log: &ClickLog) -> Vec<f64> {
    log.buttons().flat_map(|b| log.holds_ms(b)).collect()
}

/// Judge everything recorded, with `now` the time the test ended: the
/// outcome and the lines to print, most important first.
fn report(log: &ClickLog, now: f64, cfg: &Config) -> (TestOutcome, Vec<String>) {
    let mut lines = Vec::new();
    let mut outcome = None;

    for (button, since) in log.held() {
        let held_ms = (now - since) * 1000.0;
        if held_ms > cfg.stuck_threshold_ms {
            outcome = Some(TestOutcome::IssueFound);
            lines.push(format!(
                "⚠ {} button was still pressed when the test ended ({:.1} s). If you were not holding it, the switch is not releasing.",
                button.label(),
                held_ms / 1000.0
            ));
        } else {
            lines.push(format!(
                "{} button was pressed when the test ended ({:.0} ms); that click was not judged.",
                button.label(),
                held_ms
            ));
        }
    }
    let buttons: Vec<_> = log.buttons().collect();
    for note in log.hold_notes(&buttons, cfg) {
        let mark = if note.kind.is_problem() { "⚠ " } else { "" };
        lines.push(format!("{}{}: {}", mark, note.kind.title(), note.text));
        let means = match note.kind {
            HoldKind::ShortBeside | HoldKind::Late => TestOutcome::IssueFound,
            // The link or the switch
            HoldKind::ShortAlone => TestOutcome::PossibleIssue,
            HoldKind::LongerThanOther => TestOutcome::Inconclusive,
            HoldKind::LongClicks | HoldKind::OneLong => continue,
        };
        // The notes come most serious first
        outcome.get_or_insert(means);
    }
    let (judged, few) = enough_clicks(log, cfg.clicks_min_left);
    let (too_many, beat_lines) = lost_clicks(log, cfg.clicks_min_left);
    // Whatever the beat says, the releases were judged
    let releases_fine = outcome.is_none() && !judged.is_empty();
    let outcome = outcome.unwrap_or(if judged.is_empty() || too_many {
        TestOutcome::Inconclusive
    } else {
        TestOutcome::NoIssues
    });
    if releases_fine {
        lines.push(format!("✓ No sticking or late releases: {}", judged));
    }
    if matches!(outcome, TestOutcome::NoIssues | TestOutcome::Inconclusive) {
        lines.extend(few);
    }
    lines.extend(beat_lines);
    (outcome, lines)
}

/// What the beat says about lost clicks: whether there are too many gaps for a
/// note, which leaves the test open (a hand skips a beat too), and a line for
/// each button clicked at least `min` times.
fn lost_clicks(log: &ClickLog, min: usize) -> (bool, Vec<String>) {
    let (mut gaps, mut beats) = (0, 0);
    let mut lines = Vec::new();
    for (button, clicks) in log.clicks_by_button() {
        let rhythm = log.rhythm(button);
        gaps += rhythm.missing_after.len();
        beats += rhythm.beats;
        if clicks < min && rhythm.verdict != RhythmVerdict::MaybeMissing {
            continue;
        }
        let mark = match rhythm.verdict {
            RhythmVerdict::NoneMissing if rhythm.waits_after.is_empty() => " ",
            _ => "?",
        };
        lines.push(format!(
            "{} Lost clicks, {}: {}. {}",
            mark,
            button.name(),
            rhythm.summary(),
            rhythm.explanation()
        ));
    }
    (too_many_gaps(gaps, beats), lines)
}

/// The buttons clicked at least `min` times ("left 20, right 18"), which a
/// pass covers, and what to say about the others: a dead button registers
/// nothing at all.
pub fn enough_clicks(log: &ClickLog, min: usize) -> (String, Vec<String>) {
    let clicks = log.clicks_by_button();
    let (judged, few): (Vec<_>, Vec<_>) = clicks.iter().partition(|(_, n)| *n >= min);
    let mut lines = Vec::new();
    let few = by_button(few);
    if clicks.is_empty() {
        lines.push(format!(
            "No clicks recorded. If you clicked, the switch may be dead, or it is {}.",
            NOT_READABLE
        ));
    } else if !few.is_empty() {
        lines.push(format!(
            "  Too few clicks to judge: {}. Click each button you want to check at least {} times (20 is better).",
            few, min
        ));
    }
    if let [(only, _)] = clicks.as_slice() {
        lines.push(format!(
            "  Only {} clicks registered. If you also clicked another button, its switch may be dead, or it is {}.",
            only.name(),
            NOT_READABLE
        ));
    }
    (by_button(judged), lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mouse_testkit::types::MouseButton;

    /// Feed clicks of `button` with the given hold times, one every 600 ms
    /// from `t` (s).
    fn clicks(log: &mut ClickLog, button: MouseButton, mut t: f64, holds_ms: &[f64]) -> f64 {
        for hold in holds_ms {
            log.press(t, button);
            log.release(t + hold / 1000.0, button);
            t += 0.6;
        }
        t
    }

    fn left(holds_ms: &[f64]) -> (TestOutcome, String) {
        let mut log = ClickLog::new(&Config::default());
        let end = clicks(&mut log, MouseButton::Left, 0.0, holds_ms);
        judge(&log, end)
    }

    fn judge(log: &ClickLog, now: f64) -> (TestOutcome, String) {
        let (outcome, lines) = report(log, now, &Config::default());
        (outcome, lines.join("\n"))
    }

    #[test]
    fn test_verdict_names_the_buttons_that_registered() {
        // Left clicked 20 times; the right switch is dead and sends nothing
        let mut log = ClickLog::new(&Config::default());
        let end = clicks(&mut log, MouseButton::Left, 0.0, &[90.0; 20]);
        let (outcome, text) = judge(&log, end);
        assert_eq!(outcome, TestOutcome::NoIssues);
        assert!(text.contains("releases: left 20"), "{}", text);
        assert!(text.contains("Only left clicks registered"), "{}", text);

        // Both buttons registered: no note
        let end = clicks(&mut log, MouseButton::Right, end, &[90.0; 10]);
        let (_, text) = judge(&log, end);
        assert!(text.contains("left 20, right 10"), "{}", text);
        assert!(!text.contains("Only"), "{}", text);

        // A button clicked three times is not passed
        let end = clicks(&mut log, MouseButton::Other(7), end, &[90.0; 3]);
        let (outcome, text) = judge(&log, end);
        assert_eq!(outcome, TestOutcome::NoIssues);
        assert!(
            text.contains("Too few clicks to judge: back 3."),
            "{}",
            text
        );
    }

    #[test]
    fn test_normal_deliberate_clicks_are_not_sticky() {
        // Normal clicks are held ~80-150 ms; the old 100 ms limit flagged them.
        let (outcome, text) = left(&[
            85.0, 110.0, 140.0, 95.0, 150.0, 120.0, 105.0, 130.0, 90.0, 115.0,
        ]);
        assert_eq!(outcome, TestOutcome::NoIssues, "{}", text);
        assert!(!text.contains("held longer"), "{}", text);
    }

    #[test]
    fn test_one_long_hold_is_not_a_fault() {
        let mut holds = [105.0; 12];
        holds[4] = 400.0;
        let (outcome, text) = left(&holds);
        assert_eq!(outcome, TestOutcome::NoIssues);
        assert!(text.contains("usually the hand"), "{}", text);
    }

    #[test]
    fn test_repeated_late_releases_are_flagged() {
        let (outcome, text) = left(&[100.0, 380.0, 120.0, 420.0, 110.0, 390.0]);
        assert_eq!(outcome, TestOutcome::IssueFound);
        assert!(text.contains("left 3 of 6"), "{}", text);
    }

    #[test]
    fn test_an_uneven_hand_is_not_a_late_switch() {
        // 80 to 420 ms with every length in between, as Auto Diagnostics
        // and the Click Stickiness page judge it
        let holds: Vec<f64> = (0..23)
            .map(|i| 80.0 * 5.25f64.powf((i * 7 % 23) as f64 / 22.0))
            .collect();
        let (outcome, text) = left(&holds);
        assert_eq!(outcome, TestOutcome::NoIssues, "{}", text);
        assert!(text.contains("most likely how you click"), "{}", text);
    }

    #[test]
    fn test_evenly_long_holds_are_the_hand() {
        let holds: Vec<f64> = (0..20).map(|i| 230.0 + (i * 31 % 100) as f64).collect();
        let (outcome, text) = left(&holds);
        assert_eq!(outcome, TestOutcome::NoIssues, "{}", text);
        assert!(text.contains("most likely how you click"), "{}", text);

        // One button always long, the other never: not known which it is
        let mut log = ClickLog::new(&Config::default());
        let end = clicks(&mut log, MouseButton::Left, 0.0, &[90.0; 20]);
        let end = clicks(&mut log, MouseButton::Right, end, &[380.0; 20]);
        let (outcome, text) = judge(&log, end);
        assert_eq!(outcome, TestOutcome::Inconclusive, "{}", text);
        assert!(!text.contains('✓'), "{}", text);
    }

    #[test]
    fn test_gaps_in_the_beat_are_possible_lost_clicks() {
        // A click every 600 ms; those in `lost` never arrive
        let run = |n: usize, lost: &[usize]| {
            let mut log = ClickLog::new(&Config::default());
            for i in (0..n).filter(|i| !lost.contains(i)) {
                clicks(&mut log, MouseButton::Left, 0.6 * i as f64, &[90.0]);
            }
            judge(&log, 0.6 * n as f64)
        };
        let (outcome, text) = run(60, &[]);
        assert_eq!(outcome, TestOutcome::NoIssues, "{}", text);
        assert!(text.contains("Lost clicks, left: None seen"), "{}", text);
        assert!(text.contains("in 95% of runs"), "{}", text);
        // One is a note
        let (outcome, text) = run(60, &[14]);
        assert_eq!(outcome, TestOutcome::NoIssues, "{}", text);
        assert!(text.contains("? Lost clicks, left: 1 click may be missing, after click 14"));
        // Two may still be the hand; the releases are fine all the same
        let (outcome, text) = run(60, &[14, 32]);
        assert_eq!(outcome, TestOutcome::Inconclusive, "{}", text);
        assert!(text.contains("2 clicks may be missing, after click 14 and 31"));
        assert!(text.contains("count along"), "{}", text);
        assert!(text.contains("✓ No sticking or late releases: left 58"));
        // As few in twice as many are no more than a hand's
        let (outcome, text) = run(120, &[14, 32]);
        assert_eq!(outcome, TestOutcome::NoIssues, "{}", text);
        assert!(text.contains("? Lost clicks, left: 2 clicks may be missing"));
        // A gap taken for the hand's is no clean result
        let (outcome, text) = run(60, &[14, 15]);
        assert_eq!(outcome, TestOutcome::NoIssues, "{}", text);
        assert!(text.contains("? Lost clicks, left: No clear sign (longer gap after click 14)"));
    }

    #[test]
    fn test_button_still_held_at_exit_is_reported_stuck() {
        // A press that never releases used to vanish from the report.
        let mut log = ClickLog::new(&Config::default());
        let t = clicks(&mut log, MouseButton::Left, 0.0, &[100.0; 12]);
        log.press(t, MouseButton::Right);
        let (outcome, text) = judge(&log, t + 5.0);
        assert_eq!(outcome, TestOutcome::IssueFound);
        assert!(text.starts_with("⚠ Right button was still pressed"));
        // Pressed just before quitting: not stuck
        let (outcome, text) = judge(&log, t + 0.2);
        assert_eq!(outcome, TestOutcome::NoIssues);
        assert!(text.contains("not judged"), "{}", text);
    }

    #[test]
    fn test_presses_too_short_for_a_finger() {
        // Alone: a stalled link or a contact that barely touches
        let (outcome, text) = left(&[100.0, 1.0, 120.0, 105.0, 95.0]);
        assert_eq!(outcome, TestOutcome::PossibleIssue);
        assert!(text.contains("wireless link"), "{}", text);
        // Right beside a click: contact bounce
        let mut log = ClickLog::new(&Config::default());
        let end = clicks(&mut log, MouseButton::Left, 0.0, &[100.0; 5]);
        clicks(&mut log, MouseButton::Left, end - 0.490, &[1.0]);
        let (outcome, text) = judge(&log, end);
        assert_eq!(outcome, TestOutcome::IssueFound);
        assert!(text.contains("contact bounce"), "{}", text);
    }

    #[test]
    fn test_too_few_clicks_is_inconclusive() {
        let (outcome, text) = left(&[100.0, 120.0]);
        assert_eq!(outcome, TestOutcome::Inconclusive);
        assert!(text.contains("left 2. Click each"), "{}", text);
        let (outcome, text) = left(&[]);
        assert_eq!(outcome, TestOutcome::Inconclusive);
        assert!(text.contains("No clicks recorded"), "{}", text);
    }

    #[test]
    fn test_input_lost_mid_click_is_not_judged() {
        // Left pressed, then reports are dropped (its release among them):
        // the late resynchronised release is not a slow release, and a
        // button held when the mouse disconnects is not a stuck switch
        let mut log = ClickLog::new(&Config::default());
        let t = clicks(&mut log, MouseButton::Left, 0.0, &[100.0; 12]);
        log.press(t, MouseButton::Left);
        log.input_gap();
        assert!(log.release(t + 0.6, MouseButton::Left).is_none());
        log.press(t + 1.0, MouseButton::Right);
        log.input_gap();
        let (outcome, text) = judge(&log, t + 5.0);
        assert_eq!(outcome, TestOutcome::NoIssues, "{}", text);
        assert!(!text.contains("held"), "{}", text);
    }
}
