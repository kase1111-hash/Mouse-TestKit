//! Double-Click Test
//! Detects faulty switches causing unintended double-clicks
//!
//! A worn switch "bounces": as the contact opens it closes again for a
//! moment, so one click arrives as two. The rules are those of Auto
//! Diagnostics and the GUI's Double-Click page (`analysis::clicks`), with
//! the device's own timestamps.

use super::standard::{self, TestOutcome};
use crate::terminal;
use crossterm::event::{self, Event, KeyCode, KeyEvent};
use mouse_testkit::analysis::clicks::{by_button, ClickLog, PressPair};
use mouse_testkit::analysis::diagnostics::{bounce_verdict, BounceVerdict, Config};
use std::io::{self, Write};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::input::{self, MouseEvent};
#[cfg(target_os = "windows")]
use crate::input_windows::{self as input, MouseEvent};

/// Clicks needed before "no bounce" means anything (as in Auto Diagnostics).
fn min_clicks() -> usize {
    Config::default().clicks_min_left
}

pub fn run() -> TestOutcome {
    let cfg = Config::default();
    println!("\n=== Double-Click Detection Test ===");
    println!("This test detects faulty switches causing unintended double-clicks.");
    println!("\nInstructions:");
    println!("  1. Click normally at your regular pace - about 20 clicks with each button");
    println!("     you want to check (left, right, wheel and side buttons)");
    println!("  2. The test will detect any unintended rapid clicks");
    println!("  3. Faulty switches often register multiple clicks from one press\n");
    println!(
        "A press within {:.0} ms of the previous press, or within {:.0} ms of the previous",
        cfg.bounce_threshold_ms, cfg.bounce_gap_ms
    );
    println!("release, of the same button is flagged when one of the two is much shorter");
    println!("than your usual click: one click was split in two. Very fast clicking can");
    println!("look the same, so do not hurry.\n");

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
    // times: a stale double-click would read as a 0 ms bounce.
    terminal::discard_queued(|wait| input::read_events(&mut device, wait));
    let start = Instant::now();
    let mut detector = BounceDetector::new(&cfg);
    let mut last_print = Instant::now();
    let mut gaps = 0usize;
    let mut device_lost = false;

    let _guard = terminal::TerminalGuard::new();

    println!("Click at normal pace... Press 'q' to finish.\n");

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
            device_lost = true;
            break;
        };
        if batch.lost_data {
            gaps += 1;
            detector.input_gap();
        }
        for timed in batch.events {
            let Some(t) = terminal::secs_after(start, timed.time) else {
                continue;
            };
            for dc in detector.feed(t, &timed.event) {
                println!("\r\x1B[K⚠ DOUBLE-CLICK: {}", describe(&dc));
            }
        }

        if last_print.elapsed() >= Duration::from_millis(500) {
            print!("\r\x1B[K");
            print!(
                "Clicks: {} | Accidental double-clicks: {} | ",
                clicks_text(&detector.log),
                detector.log.bounces()
            );
            print!("Press 'q' to finish");
            io::stdout().flush().ok();
            last_print = Instant::now();
        }
    }

    drop(_guard);

    println!("\n\n=== Double-Click Test Complete ===\n");

    let log = &detector.log;
    let double_clicks = detector.bounces();
    println!("Clicks: {}", clicks_text(log));
    println!("Accidental double-clicks: {}", double_clicks.len());
    if !double_clicks.is_empty() {
        println!("  {}", log.bounce_summary());
        println!("\nMost recent:");
        for (i, dc) in double_clicks.iter().rev().take(10).enumerate() {
            println!("  #{}: {}", i + 1, describe(dc));
        }
    }
    println!();

    let (mut outcome, mut lines) = verdict(log, min_clicks());
    if device_lost {
        (outcome, lines) = standard::verdict_after_device_lost(outcome, lines);
    }
    for line in lines {
        println!("{}", line);
    }

    // Show click interval histogram (same button only: alternating buttons
    // quickly is not suspicious).
    let intervals: Vec<f64> = log.pairs().iter().map(|p| p.interval_ms).collect();
    if !intervals.is_empty() {
        println!("\nInterval between presses of the same button:");
        let count = |lo: f64, hi: f64| intervals.iter().filter(|i| **i >= lo && **i < hi).count();
        println!(
            "  <{:.0}ms:     {} (bounce, or extremely fast clicking)",
            cfg.bounce_threshold_ms,
            count(0.0, cfg.bounce_threshold_ms)
        );
        println!(
            "  {:.0}-100ms:  {} (fast clicking)",
            cfg.bounce_threshold_ms,
            count(cfg.bounce_threshold_ms, 100.0)
        );
        println!("  100-200ms: {} (fast)", count(100.0, 200.0));
        println!("  >200ms:    {} (normal)", count(200.0, f64::INFINITY));
    }

    terminal::print_lost_data_note(gaps);
    if device_lost {
        terminal::print_device_lost();
    }
    terminal::wait_for_enter();
    outcome
}

/// Overall verdict: judged on the number of bounces, whatever the button. A
/// pass covers the buttons clicked at least `min_clicks` times.
fn verdict(log: &ClickLog, min_clicks: usize) -> (TestOutcome, Vec<String>) {
    match bounce_verdict(log.bounces()) {
        BounceVerdict::Failing => (
            TestOutcome::IssueFound,
            vec![
                format!(
                    "⚠ SWITCH BOUNCE (accidental double clicks): {}",
                    log.bounce_summary()
                ),
                "  That points to a worn switch: have it replaced, or replace the mouse."
                    .to_string(),
                "  If you clicked very fast, or with two fingers, that can look the same: run"
                    .to_string(),
                "  the test again at a normal pace.".to_string(),
            ],
        ),
        BounceVerdict::Possible => (
            TestOutcome::PossibleIssue,
            vec![
                format!("⚠ Possible switch bounce: {}", log.bounce_summary()),
                "  Run the test again at a normal pace: if it happens again the switch is"
                    .to_string(),
                "  starting to fail.".to_string(),
            ],
        ),
        BounceVerdict::None => {
            let (judged, few) = super::click_sticky::enough_clicks(log, min_clicks);
            let mut lines = Vec::new();
            let outcome = if judged.is_empty() {
                TestOutcome::Inconclusive
            } else {
                lines.push(format!("✓ No accidental double-clicks: {}", judged));
                lines.push("  An intermittent fault can need 50+ clicks to show up.".to_string());
                TestOutcome::NoIssues
            };
            lines.extend(few);
            lines.push(
                "  Lost clicks are not looked for here: the Click Stickiness Test does that."
                    .to_string(),
            );
            (outcome, lines)
        }
    }
}

/// "left 20, right 18", bounces not counted.
fn clicks_text(log: &ClickLog) -> String {
    let clicks = by_button(log.clicks_by_button());
    if clicks.is_empty() {
        "0".to_string()
    } else {
        clicks
    }
}

fn describe(dc: &PressPair) -> String {
    let mut parts = vec![dc.button.label()];
    if let Some(gap) = dc.release_gap_ms {
        parts.push(format!("{:.1} ms after release", gap));
    }
    parts.push(format!("{:.1} ms after previous press", dc.interval_ms));
    parts.join(" - ")
}

/// Reports each accidental double-click once, as soon as it is known: a
/// press right after another one may only prove to be a bounce when it ends.
struct BounceDetector {
    log: ClickLog,
    reported: Vec<PressPair>,
}

impl BounceDetector {
    fn new(cfg: &Config) -> Self {
        Self {
            log: ClickLog::new(cfg),
            reported: Vec::new(),
        }
    }

    /// Reports were dropped (the program fell behind).
    fn input_gap(&mut self) {
        self.log.input_gap();
    }

    fn bounces(&self) -> Vec<PressPair> {
        let mut pairs = self.log.pairs();
        pairs.retain(|p| p.bounce);
        pairs
    }

    /// Feed one event at `t` seconds. Returns the double-clicks it reveals.
    fn feed(&mut self, t: f64, event: &MouseEvent) -> Vec<PressPair> {
        match *event {
            MouseEvent::ButtonPress(button) => self.log.press(t, button),
            MouseEvent::ButtonRelease(button) => {
                self.log.release(t, button);
            }
            _ => return Vec::new(),
        }
        let mut new = self.bounces();
        new.retain(|b| !self.reported.contains(b));
        self.reported.extend(&new);
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mouse_testkit::types::MouseButton;

    /// A click pressed at `t_ms`: the number of double-clicks it reveals.
    fn click(d: &mut BounceDetector, t_ms: f64, hold_ms: f64, b: MouseButton) -> usize {
        d.feed(t_ms / 1000.0, &MouseEvent::ButtonPress(b)).len()
            + d.feed((t_ms + hold_ms) / 1000.0, &MouseEvent::ButtonRelease(b))
                .len()
    }

    fn detector() -> BounceDetector {
        BounceDetector::new(&Config::default())
    }

    #[test]
    fn test_bounce_on_release_is_detected() {
        // 80 ms hold, release, phantom press 8 ms later: 88 ms press-to-press
        // passed the old press-only check as "fast clicking".
        let mut d = detector();
        assert_eq!(click(&mut d, 0.0, 80.0, MouseButton::Left), 0);
        assert_eq!(click(&mut d, 88.0, 3.0, MouseButton::Left), 1);
        let ev = &d.bounces()[0];
        assert!((ev.release_gap_ms.unwrap() - 8.0).abs() < 1e-6);
        assert!((ev.interval_ms - 88.0).abs() < 1e-6);
        // Reported once
        assert_eq!(click(&mut d, 500.0, 80.0, MouseButton::Left), 0);
        assert!(describe(ev).starts_with("Left - 8.0 ms after release"));
    }

    #[test]
    fn test_two_presses_close_together_are_detected() {
        let mut d = detector();
        // Release lost or merged; second press 20 ms after the first.
        d.feed(0.0, &MouseEvent::ButtonPress(MouseButton::Left));
        assert_eq!(click(&mut d, 20.0, 80.0, MouseButton::Left), 1);
    }

    #[test]
    fn test_fast_human_double_click_is_not_flagged() {
        // A quick deliberate double-click: 60 ms hold, 60 ms gap.
        let mut d = detector();
        click(&mut d, 0.0, 60.0, MouseButton::Left);
        click(&mut d, 120.0, 55.0, MouseButton::Left);
        // Very fast clicking: 40 ms hold, 35 ms gap.
        click(&mut d, 210.0, 40.0, MouseButton::Left);
        click(&mut d, 285.0, 40.0, MouseButton::Left);
        assert!(d.bounces().is_empty());
    }

    #[test]
    fn test_nothing_is_compared_across_dropped_reports() {
        // A press, then reports are dropped with its release among them.
        // The release is restored with the time of the drop, and the next
        // real press comes 10 ms after that: the real release was earlier,
        // so this is no bounce
        let mut d = detector();
        d.feed(0.0, &MouseEvent::ButtonPress(MouseButton::Left));
        d.input_gap();
        d.feed(0.14, &MouseEvent::ButtonRelease(MouseButton::Left));
        assert_eq!(click(&mut d, 150.0, 80.0, MouseButton::Left), 0);
        // ...but a bounce after the gap is still caught
        assert_eq!(click(&mut d, 238.0, 4.0, MouseButton::Left), 1);
    }

    #[test]
    fn test_different_buttons_are_not_compared() {
        let mut d = detector();
        click(&mut d, 0.0, 5.0, MouseButton::Left);
        click(&mut d, 10.0, 80.0, MouseButton::Right);
        // Two buttons past the fifth are two buttons
        click(&mut d, 500.0, 5.0, MouseButton::Other(6));
        click(&mut d, 510.0, 80.0, MouseButton::Other(7));
        assert!(d.bounces().is_empty());
        assert_eq!(
            by_button(d.log.clicks_by_button()),
            "left 1, right 1, forward 1, back 1"
        );
    }

    #[test]
    fn test_normal_session_verdict_is_healthy() {
        let mut d = detector();
        let mut t = 0.0;
        for i in 0..25 {
            // Irregular human pace: 250-450 ms between clicks, 70-130 ms holds.
            click(&mut d, t, 70.0 + (i * 37 % 60) as f64, MouseButton::Left);
            t += 250.0 + (i * 53 % 200) as f64;
        }
        let (outcome, lines) = verdict(&d.log, min_clicks());
        assert_eq!(outcome, TestOutcome::NoIssues);
        assert!(lines[0].contains("left 25"), "{:?}", lines);
        assert!(lines.iter().any(|l| l.contains("Only left clicks")));

        // A few right clicks are listed, but not passed
        for i in 0..3 {
            click(&mut d, t + 400.0 * i as f64, 90.0, MouseButton::Right);
        }
        let (outcome, lines) = verdict(&d.log, min_clicks());
        assert_eq!(outcome, TestOutcome::NoIssues);
        assert!(!lines[0].contains("right"), "{:?}", lines);
        assert!(lines
            .iter()
            .any(|l| l.contains("Too few clicks to judge: right 3")));
    }

    #[test]
    fn test_verdict_levels() {
        // `n` clicks of the right button, of which `bounces` are split
        let run = |n: usize, bounces: usize| {
            let mut d = detector();
            for i in 0..n {
                let t = 400.0 * i as f64;
                click(&mut d, t, 90.0, MouseButton::Right);
                if i < bounces {
                    click(&mut d, t + 97.0, 4.0, MouseButton::Right);
                }
            }
            verdict(&d.log, 10)
        };
        let (outcome, lines) = run(40, 3);
        assert_eq!(outcome, TestOutcome::IssueFound);
        assert!(
            lines[0].contains("right 3 (8% of 40 clicks)"),
            "{}",
            lines[0]
        );
        assert_eq!(run(40, 1).0, TestOutcome::PossibleIssue);
        assert_eq!(run(40, 2).0, TestOutcome::PossibleIssue);
        assert_eq!(run(40, 0).0, TestOutcome::NoIssues);
        assert_eq!(run(2, 0).0, TestOutcome::Inconclusive);
        assert_eq!(run(0, 0).0, TestOutcome::Inconclusive);
    }
}
