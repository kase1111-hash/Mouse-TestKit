//! Auto Diagnostics (CLI)
//!
//! Guided one-minute check-up that looks for faults by itself. Drives the
//! shared `mouse_testkit::analysis::diagnostics::AutoTest` engine with raw
//! device events and prints the report at the end.
//!
//! Every event is fed with the time the device reported it (kernel timestamp
//! on Linux, raw-input thread time on Windows), not the time the queue was
//! drained: stamping a whole batch with one time would turn the loop period
//! into the "polling rate" and squash the gaps the timing checks look at.

use crate::terminal;
use crossterm::event::{self, Event, KeyCode, KeyEvent};
use mouse_testkit::analysis::diagnostics::{AutoTest, Config, Phase, Report, Severity, StepState};
use mouse_testkit::types::InputBatch;
use std::io::{self, Write};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::input;
#[cfg(target_os = "windows")]
use crate::input_windows as input;

/// Seconds from `epoch` to `t`; negative for events stamped before the run
/// started (already queued when the loop began).
fn secs_since(epoch: Instant, t: Instant) -> f64 {
    match t.checked_duration_since(epoch) {
        Some(d) => d.as_secs_f64(),
        None => -epoch.duration_since(t).as_secs_f64(),
    }
}

/// The steps an answer to "Leave out a step?" keeps, as (scroll, lift).
/// None when it is not an answer.
fn parse_left_out(answer: &str) -> Option<(bool, bool)> {
    let mut include = (true, true);
    for c in answer.trim().to_ascii_lowercase().chars() {
        match c {
            'w' => include.0 = false,
            'l' => include.1 = false,
            ' ' | ',' | '+' => {}
            _ => return None,
        }
    }
    Some(include)
}

/// Ask what the device does not have. Enter: an ordinary mouse.
fn ask_left_out() -> (bool, bool) {
    loop {
        print!("No scroll wheel: type w. Trackball or pointing stick, which cannot be lifted: type l. [Enter = neither]: ");
        io::stdout().flush().ok();
        let mut answer = String::new();
        if !matches!(io::stdin().read_line(&mut answer), Ok(n) if n > 0) {
            return (true, true);
        }
        match parse_left_out(&answer) {
            Some(include) => return include,
            None => println!("Type w, l, both, or just Enter."),
        }
    }
}

pub fn run() {
    println!("\n=== Auto Diagnostics ===");
    println!("A guided check-up that looks for faults on its own.\n");
    let dpi = super::liftoff::ask_dpi("so distances can be judged in mm");
    let (include_scroll, include_lift) = ask_left_out();
    let cfg = Config {
        dpi,
        include_scroll,
        include_lift,
        ..Config::default()
    };
    println!("\nIt takes about one minute and has these steps:\n");
    let preview = AutoTest::new(cfg.clone());
    for (i, phase) in preview.phases().iter().enumerate() {
        println!(
            "  {}. {} - {}",
            i + 1,
            phase.title(),
            cfg.instruction(*phase)
        );
    }
    println!("\nEach step ends by itself. Press 'q' at any time to stop early.\n");

    let Some(mut device) = select_live_mouse() else {
        return;
    };

    // Moved while the prompt waited: not part of the run
    terminal::discard_queued(|wait| input::read_events(&mut device, wait));
    let _guard = terminal::TerminalGuard::new();

    let epoch = Instant::now();
    let secs = |t: Instant| secs_since(epoch, t);

    let mut engine = AutoTest::new(Config {
        device: Some(device.info().clone()),
        ..cfg.clone()
    });
    engine.start(secs(Instant::now()));

    let mut last_phase: Option<Phase> = None;
    let mut last_print = Instant::now();
    let mut announced: usize = 0;
    let mut gaps = 0usize;
    let mut device_lost = false;

    loop {
        // The wait happens on the mouse below
        if event::poll(Duration::ZERO).unwrap_or(false) {
            if let Ok(Event::Key(KeyEvent {
                code: KeyCode::Char('q'),
                ..
            })) = event::read()
            {
                engine.abort();
                break;
            }
        }

        // One move per hardware report (X and Y merged), each with its own
        // device timestamp.
        match input::read_events(&mut device, terminal::READ_WAIT) {
            Ok(batch) => feed_batch(&mut engine, &batch, &secs, &mut gaps),
            Err(_) => {
                // The step in progress did not see everything: the engine
                // says so instead of judging it, and the run stops
                device_lost = true;
                engine.input_lost();
                engine.abort();
                break;
            }
        }

        engine.tick(secs(Instant::now()));

        if engine.is_finished() {
            break;
        }

        let phase = engine.current_phase();
        if phase != last_phase {
            if let Some(p) = phase {
                let index = engine.phases().iter().position(|x| *x == p).unwrap_or(0);
                // Raw mode: "\n" alone would not return to the line start
                print!(
                    "\r\x1B[K{}",
                    terminal::raw_lines(&format!(
                        "\n>>> Step {}/{}: {}\n    {}\n",
                        index + 1,
                        engine.phases().len(),
                        p.title(),
                        cfg.instruction(p)
                    ))
                );
            }
            last_phase = phase;
        }

        // Announce new findings as they appear
        let findings = engine.findings_so_far();
        while announced < findings.len() {
            let f = &findings[announced];
            if f.severity != Severity::Info {
                print!("\r\x1B[K    [{}] {}\r\n", f.severity.label(), f.title);
            }
            announced += 1;
        }

        if last_print.elapsed() >= Duration::from_millis(200) {
            if let Some(status) = engine.status() {
                print!("\r\x1B[K");
                print!(
                    "    [{}] {:>3.0}%  {}  ({:.0}s left)",
                    progress_bar(status.progress, 20),
                    status.progress * 100.0,
                    status.detail,
                    status.remaining_secs.ceil()
                );
                io::stdout().flush().ok();
            }
            last_print = Instant::now();
        }
    }

    drop(_guard);

    print!("\r\x1B[K");
    match engine.report() {
        Some(report) => print_report(report),
        None => println!("\nNo report produced."),
    }

    terminal::print_lost_data_note(gaps);
    if device_lost {
        terminal::print_device_lost();
    }
    terminal::wait_for_enter();
}

/// Let the user choose a mouse and check that it sends anything, so that one
/// entry too many in the list does not cost a minute of testing silence. The
/// user can go on without: finding a dead mouse is what this test is for.
/// `None` when the test must not run (the user was told why).
fn select_live_mouse() -> Option<input::MouseDevice> {
    loop {
        let Some(mut device) = input::select_mouse() else {
            println!("\nNo mouse selected. Returning to menu...");
            terminal::wait_for_enter();
            return None;
        };
        if !terminal::grab_device(&mut device) {
            return None;
        }
        if terminal::confirm_device_sends(
            "\nMove or click the mouse to confirm it is the one being tested...",
            |wait| input::read_events(&mut device, wait),
        ) {
            print!("Press Enter to start, then take your hand off the mouse: ");
            read_line()?;
            return Some(device);
        }
        println!("Nothing came from {}.", device.info().label());
        println!("It may be the wrong entry of the list, switched off or asleep.");
        print!("Press Enter to choose again, 'g' to go on anyway or 'q' to cancel: ");
        match read_line()?.as_str() {
            "g" => return Some(device),
            "q" => return None,
            _ => println!(),
        }
    }
}

/// A line of input in lower case; `None` when there is no more input.
fn read_line() -> Option<String> {
    io::stdout().flush().ok();
    let mut line = String::new();
    match io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_ascii_lowercase()),
    }
}

/// Feed one read of the mouse to the engine; a gap left by dropped reports
/// is passed on first (and counted) so nothing is judged across it.
fn feed_batch(
    engine: &mut AutoTest,
    batch: &InputBatch,
    secs: &impl Fn(Instant) -> f64,
    gaps: &mut usize,
) {
    if batch.lost_data {
        *gaps += 1;
        let resumed = batch.events.first().map_or_else(Instant::now, |e| e.time);
        engine.input_gap(secs(resumed));
    }
    for timed in &batch.events {
        engine.feed(secs(timed.time), &timed.event);
    }
}

fn progress_bar(progress: f64, width: usize) -> String {
    let filled = ((progress.clamp(0.0, 1.0)) * width as f64).round() as usize;
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

fn print_report(report: &Report) {
    println!("\n\n╔══════════════════════════════════════════════════════════╗");
    println!("║                 AUTO DIAGNOSTICS REPORT                  ║");
    println!("╚══════════════════════════════════════════════════════════╝\n");
    print!("{}", report_text(report));
}

/// The report below its heading.
fn report_text(report: &Report) -> String {
    let mut out: Vec<String> = Vec::new();
    out.push(format!("Verdict: {}", report.headline().to_uppercase()));
    out.extend(report.left_out_line());
    out.extend(report.undecided_lines());
    out.extend(report.device_line());
    out.push(report.steps_line());
    let steps: Vec<String> = report
        .phases
        .iter()
        .map(|&p| format!("{} {}", step_mark(report.step_state(p)), p.title()))
        .collect();
    out.push(format!("  {}", steps.join("   ")));
    out.push(format!(
        "Critical: {}   Warnings: {}   Notes: {}\n",
        report.count(Severity::Critical),
        report.count(Severity::Warning),
        report.count(Severity::Info)
    ));

    for (heading, _, findings) in report.finding_groups() {
        out.push(heading.to_uppercase());
        out.push("─────────────────────────────────────────────".to_string());
        for f in findings {
            out.push(format!("  • {} [{}]", f.title, report.finding_steps(f)));
            out.push(format!("    {}", f.detail));
        }
        out.push(String::new());
    }

    out.push("Measurements".to_string());
    out.push("─────────────────────────────────────────────".to_string());
    out.extend(measurements(report));
    out.push(format!("\n{}", report.not_covered_line()));
    out.join("\n") + "\n"
}

fn step_mark(state: StepState) -> &'static str {
    match state {
        StepState::Judged => "✓",
        StepState::Undecided => "?",
        StepState::NotFinished => "-",
    }
}

/// One line per step; a step or check that did not run says so instead of
/// showing a 0.
fn measurements(report: &Report) -> Vec<String> {
    let m = &report.metrics;
    let or_not_tested = |v: Option<usize>| v.map_or("not tested".to_string(), |n| n.to_string());
    let line = |phase: Phase, name: &str, value: String| {
        let finished = report.phases_completed.contains(&phase);
        report.phases.contains(&phase).then(|| {
            let value = if finished {
                value
            } else {
                "not finished".to_string()
            };
            format!("  {name}: {value}")
        })
    };
    let rest = format!(
        "{} movement report(s), {:.1} {} in {} separate second(s), {} click(s), {} scroll event(s)",
        m.rest_move_events,
        m.rest_distance_counts,
        report.rest_unit(),
        m.rest_motion_seconds,
        m.rest_clicks,
        m.rest_scroll_events
    );
    let movement = match m.polling_hz {
        Some(hz) => format!(
            "{}{} Hz{}{}, {} fast intervals, {} stutter(s) ({:.2}%), worst gap {:.1} ms",
            m.rate_slow_hz
                .map(|slow| format!("changed between {} and ", slow))
                .unwrap_or_default(),
            hz,
            m.polling_nominal_hz
                .map(|n| format!(" (nominal {} Hz)", n))
                .unwrap_or_default(),
            m.delivered_hz
                .map(|n| format!(", {} arriving a second", n))
                .unwrap_or_default(),
            m.move_intervals,
            m.stutter_count,
            m.stutter_rate_percent,
            m.max_interval_ms
        ),
        None => format!(
            "{} fast intervals that show no polling rate{}",
            m.move_intervals,
            report
                .stutter_rate_percent()
                .map(|rate| format!(
                    ", {} stutter(s) ({:.2}%), worst gap {:.1} ms",
                    m.stutter_count, rate, m.max_interval_ms
                ))
                .unwrap_or_default()
        ),
    };
    let gaps = report.movement_freezes().map(|freezes| {
        format!(
            "{} freeze(s) and {} abrupt stop(s) of 0.1-3 s; {} gap(s) of 0.1-1 s in all, longest {:.0} ms; {} pause(s) over 1 s",
            freezes,
            m.movement_abrupt_stops,
            m.movement_gaps,
            m.longest_gap_ms,
            m.movement_pauses
        )
    });
    let clicks = format!(
        "left {}, right {}, other {}; possibly lost {}, bounces {}, micro-presses {}, long holds {}, stuck {}; hold avg {:.0} ms / max {:.0} ms",
        m.left_clicks,
        m.right_clicks,
        m.other_clicks,
        report
            .missing_clicks()
            .unwrap_or_else(|| "not tested".to_string()),
        or_not_tested(report.bounce_events()),
        or_not_tested(report.micro_presses()),
        m.sticky_releases,
        m.stuck_buttons,
        m.avg_hold_ms,
        m.max_hold_ms
    );
    let scroll = format!(
        "{} down, {} up, {} reversal(s), {} lone wrong-way",
        m.scroll_down,
        m.scroll_up,
        or_not_tested(report.scroll_reversals()),
        or_not_tested(report.scroll_lone_reversals())
    );
    let lift = match report.lift_jump_split() {
        Some((jumps, 0)) => format!(
            "{} jump(s), largest {:.0} counts",
            jumps, m.lift_max_jump_counts
        ),
        Some((jumps, possible)) => format!(
            "{} jump(s) + {} possible, largest {:.0} counts",
            jumps, possible, m.lift_max_jump_counts
        ),
        None => "not tested".to_string(),
    };
    [
        line(Phase::Rest, "Rest", rest),
        line(Phase::Movement, "Movement", movement),
        gaps.and_then(|gaps| line(Phase::Movement, "Movement gaps", gaps)),
        line(Phase::Clicks, "Clicks", clicks),
        line(Phase::Scroll, "Scroll", scroll),
        line(Phase::Lift, "Lift", lift),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mouse_testkit::analysis::diagnostics::Verdict;
    use mouse_testkit::types::{MouseEvent, TimedEvent};

    #[test]
    fn test_left_out_answers() {
        assert_eq!(parse_left_out("\n"), Some((true, true)));
        assert_eq!(parse_left_out(" W\n"), Some((false, true)));
        assert_eq!(parse_left_out("l"), Some((true, false)));
        assert_eq!(parse_left_out("w, l"), Some((false, false)));
        assert_eq!(parse_left_out("no"), None);
        assert_eq!(parse_left_out("1600"), None);
    }

    #[test]
    fn test_secs_since_handles_events_before_the_epoch() {
        let epoch = Instant::now();
        let later = epoch + Duration::from_micros(1_250);
        assert!((secs_since(epoch, later) - 0.00125).abs() < 1e-9);
        if let Some(earlier) = epoch.checked_sub(Duration::from_millis(5)) {
            assert!((secs_since(epoch, earlier) + 0.005).abs() < 1e-9);
        }
        assert_eq!(secs_since(epoch, epoch), 0.0);
    }

    /// Stutters the Movement step counts in 11 s of fast 1000 Hz movement
    /// with the reports of 30 ms missing at 1.5 s, read as two batches; the
    /// second is marked as following dropped reports when `marked`.
    fn movement_with_a_hole(marked: bool) -> (usize, usize) {
        let cfg = Config::default();
        let mut engine = AutoTest::new(cfg.clone());
        let epoch = Instant::now();
        let secs = |t: Instant| secs_since(epoch, t);
        engine.start(0.0);
        let rest_end = cfg.rest_settle_secs + cfg.rest_secs;
        engine.tick(rest_end);
        assert_eq!(engine.current_phase(), Some(Phase::Movement));

        let at = |ms: u64| epoch + Duration::from_secs_f64(rest_end) + Duration::from_millis(ms);
        let report = |ms: u64| TimedEvent {
            time: at(ms),
            event: MouseEvent::Move { dx: 4, dy: 1 },
        };
        let before = InputBatch {
            events: (1..1500).map(report).collect(),
            lost_data: false,
        };
        let after = InputBatch {
            events: (1530..11_000).map(report).collect(),
            lost_data: marked,
        };
        let mut gaps = 0;
        feed_batch(&mut engine, &before, &secs, &mut gaps);
        feed_batch(&mut engine, &after, &secs, &mut gaps);
        assert_ne!(engine.current_phase(), Some(Phase::Movement));
        engine.abort();
        let report = engine.report().expect("aborted runs report");
        (report.metrics.stutter_count, gaps)
    }

    #[test]
    fn test_reports_dropped_by_the_system_are_not_a_stutter() {
        assert_eq!(movement_with_a_hole(true), (0, 1));
        // The same hole sent by the mouse itself is still a stutter
        assert_eq!(movement_with_a_hole(false), (1, 0));
    }

    #[test]
    fn test_a_mouse_lost_mid_run_is_never_healthy() {
        // Unplugged during the rest step, which then saw nothing at all
        let mut engine = AutoTest::new(Config::default());
        engine.start(0.0);
        engine.tick(4.0);
        engine.input_lost();
        engine.abort();
        let report = engine.report().unwrap();
        assert_eq!(report.verdict, Verdict::Inconclusive);
        assert!(report
            .findings
            .iter()
            .any(|f| f.title == "Input lost during the step"));
    }

    #[test]
    fn test_printed_report_says_what_was_not_decided() {
        // Nothing arrives for the whole run
        let device = mouse_testkit::device::DeviceInfo::from_evdev(
            "Spare Receiver",
            mouse_testkit::device::Connection::Usb,
            0x046d,
            0xc52b,
        );
        let mut engine = AutoTest::new(Config {
            device: Some(device),
            ..Config::default()
        });
        engine.start(0.0);
        for tick in 0..1200 {
            engine.tick(f64::from(tick) * 0.1);
        }
        let text = report_text(engine.report().expect("finished"));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "Verdict: INCONCLUSIVE");
        assert!(lines[1].starts_with("Not decided: every step - nothing was received"));
        assert_eq!(lines[2], "Mouse: Spare Receiver (046D:C52B, USB receiver)");
        assert!(lines[3].starts_with("0 of 5 steps gave a result"));
        assert!(!text.contains('✓'), "{text}");
        // No single part is suspected, and an empty sum is no "-0.0 s"
        assert!(!text.contains("clicks were registered"), "{text}");
        assert!(!text.contains("-0.0"), "{text}");
        assert!(lines.last().unwrap().starts_with("Not covered: "));
    }

    #[test]
    fn test_printed_steps_and_numbers_of_a_stopped_run() {
        let mut engine = AutoTest::new(Config {
            include_scroll: false,
            ..Config::default()
        });
        engine.start(0.0);
        engine.tick(7.5);
        engine.abort();
        let text = report_text(engine.report().unwrap());
        assert!(
            text.contains("\nLeft out: Scroll wheel (you said"),
            "{text}"
        );
        assert!(text.contains("✓ Sensor at rest"), "{text}");
        assert!(text.contains("- Button clicks"), "{text}");
        // Steps that never ended have no numbers, one left out no line
        assert!(text.contains("  Clicks: not finished"), "{text}");
        assert!(text.contains("  Lift: not finished"), "{text}");
        assert!(!text.contains("  Scroll:"), "{text}");
    }

    #[test]
    fn test_progress_bar_widths() {
        assert_eq!(progress_bar(0.0, 4), "░░░░");
        assert_eq!(progress_bar(0.5, 4), "██░░");
        assert_eq!(progress_bar(1.0, 4), "████");
        assert_eq!(progress_bar(7.0, 4), "████");
    }
}
