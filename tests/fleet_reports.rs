//! The report every kind of mouse gets: whatever the verdict, it must say
//! which mouse it is about, which steps gave no result and why, and it must
//! not blame a part when the whole device was silent.
//!
//! What the steps themselves find is tested elsewhere; here only what the
//! report makes of it counts.
#[path = "support/sim.rs"]
mod sim;

use mouse_testkit::analysis::diagnostics::{
    AutoTest, Config, Phase, Report, Severity, StepState, Verdict,
};
use mouse_testkit::device::{Connection, DeviceInfo};
use mouse_testkit::types::{MouseButton, MouseEvent};
use sim::*;

/// What must hold for every report, whatever was found.
fn assert_consistent(r: &Report, who: &str) {
    let lines = r.undecided_lines();
    let judged = r
        .phases
        .iter()
        .filter(|&&p| r.step_state(p) == StepState::Judged)
        .count();
    let context = format!("{who}: {:?} {lines:#?}", r.verdict);

    // Every step without a result is named once, with a reason
    let mut named: Vec<Phase> = r.undecided.iter().flat_map(|u| u.steps.clone()).collect();
    let missing: Vec<Phase> = r
        .phases
        .iter()
        .copied()
        .filter(|&p| r.step_state(p) != StepState::Judged)
        .collect();
    named.sort_by_key(|p| r.phases.iter().position(|q| q == p));
    assert_eq!(named, missing, "{context}");
    assert!(
        r.steps_line()
            .starts_with(&format!("{judged} of {} steps", r.phases.len())),
        "{context} {}",
        r.steps_line()
    );
    for line in &lines {
        assert!(line.starts_with("Not decided: "), "{context}");
        assert!(line.ends_with('.'), "{context}");
        assert!(line.chars().count() < 280, "too long: {line}");
    }

    // "Healthy" is said only when all of it was judged with precise timing,
    // and a run without a verdict always says what it lacks
    if r.verdict == Verdict::Healthy {
        assert!(lines.is_empty(), "{context}");
        assert_eq!(r.headline() == "Healthy", r.timing_reliable, "{context}");
    }
    if r.verdict == Verdict::Inconclusive {
        assert!(!lines.is_empty(), "{context}");
    }

    // The reasons come before the other notes
    let notes: Vec<bool> = r
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Info)
        .map(|f| f.undecided)
        .collect();
    assert!(notes.is_sorted_by(|a, b| a >= b), "{context}");
    for f in &r.findings {
        assert!(!f.detail.contains("-0.0"), "{who}: {}", f.detail);
        if f.undecided {
            assert_ne!(r.step_state(f.phase), StepState::Judged, "{context}");
        }
    }
    let shown: usize = r.finding_groups().iter().map(|(_, _, g)| g.len()).sum();
    assert_eq!(shown, r.findings.len(), "{context}");
    assert!(r.not_covered_line().contains("DPI accuracy"), "{context}");
}

fn has(r: &Report, title: &str) -> bool {
    r.findings.iter().any(|f| f.title == title)
}

/// The run of `session` with the events that `keep` refuses never arriving.
fn run_without(
    session: &Session,
    cfg: Config,
    keep: impl Fn(Phase, f64, &MouseEvent) -> bool,
) -> Report {
    let mut rng = Rng(session.seed);
    run_with(cfg, |phase, t0, secs| {
        let mut events = session.step(phase, t0, secs, &mut rng);
        events.retain(|(t, e)| keep(phase, t - t0, e));
        events
    })
}

fn is_move(e: &MouseEvent) -> bool {
    matches!(e, MouseEvent::Move { .. })
}

/// One mouse of each kind, for the tests that do not need all of them.
fn some_of_each() -> Vec<Mouse> {
    fleet().into_iter().step_by(4).collect()
}

#[test]
fn healthy_mice_get_a_consistent_report_and_no_blame() {
    for (i, mouse) in fleet().iter().enumerate() {
        for (h, hand) in [GENTLE, BRISK, VIGOROUS].into_iter().enumerate() {
            let seed = (i * 3 + h) as u64 + 1;
            let session = Session {
                seed,
                ..Session::healthy(mouse, hand)
            };
            let r = session.run();
            let who = format!("{} / {} / {seed}", mouse.name, hand.name);
            assert_consistent(&r, &who);
            for title in ["No input received", "No movement received"] {
                assert!(!has(&r, title), "{who}: {title}");
            }
            // What was clicked is not listed as uncovered
            assert!(
                r.not_covered_line()
                    .ends_with("every button except left and right."),
                "{who}: {}",
                r.not_covered_line()
            );
        }
    }
}

#[test]
fn a_silent_device_is_not_a_mouse_with_dead_parts() {
    let mouse = &fleet()[0];
    let session = Session::healthy(mouse, BRISK);
    for timing_reliable in [true, false] {
        for (include_scroll, include_lift) in [(true, true), (false, true), (false, false)] {
            let cfg = Config {
                timing_reliable,
                include_scroll,
                include_lift,
                ..Config::default()
            };
            let r = run_without(&session, cfg, |_, _, _| false);
            let who = format!("silent, raw {timing_reliable}, wheel {include_scroll}");
            assert_consistent(&r, &who);
            assert_eq!(r.verdict, Verdict::Inconclusive, "{who}");
            assert_eq!(r.undecided_lines().len(), 1, "{who}");
            assert_eq!(r.untested, r.phases, "{who}");
            for f in r.findings.iter() {
                assert!(!f.detail.contains("may be dead"), "{who}: {}", f.detail);
            }
        }
    }
}

#[test]
fn a_device_heard_only_at_the_start_keeps_its_rest_result() {
    // The hand leaves the mouse after the start, then nothing more
    let r = run_with(Config::default(), |phase, t0, _| match phase {
        Phase::Rest => vec![(t0 + 0.2, MouseEvent::Move { dx: 5, dy: 1 })],
        _ => Vec::new(),
    });
    assert_consistent(&r, "heard at the start");
    assert_eq!(r.step_state(Phase::Rest), StepState::Judged);
    assert_eq!(r.undecided_lines().len(), 1);
    assert!(has(&r, "No input received"));
}

#[test]
fn a_dead_sensor_is_told_from_dead_parts() {
    for mouse in some_of_each() {
        let session = Session::healthy(&mouse, BRISK);
        let r = run_without(&session, Config::default(), |_, _, e| !is_move(e));
        assert_consistent(&r, mouse.name);
        assert_eq!(r.verdict, Verdict::Inconclusive, "{}", mouse.name);
        assert!(has(&r, "No movement received"), "{}", mouse.name);
        assert_eq!(r.untested, [Phase::Movement, Phase::Lift], "{}", mouse.name);
        // The buttons and the wheel were heard and keep their results
        assert_eq!(r.step_state(Phase::Clicks), StepState::Judged);
        assert_eq!(r.step_state(Phase::Scroll), StepState::Judged);
    }
}

#[test]
fn a_silent_part_is_named_under_the_verdict() {
    let cases = [
        (Fault::Dead(MouseButton::Right), Phase::Clicks, "right"),
        (Fault::Dead(MouseButton::Left), Phase::Clicks, "left"),
        (Fault::WheelDeadUp, Phase::Scroll, ""),
        (Fault::WheelDeadDown, Phase::Scroll, ""),
    ];
    for mouse in some_of_each() {
        for (fault, phase, named) in cases {
            let faults = [fault];
            let r = Session::with(&mouse, BRISK, &faults).run();
            let who = format!("{} {fault:?}", mouse.name);
            assert_consistent(&r, &who);
            assert_ne!(r.verdict, Verdict::Healthy, "{who}");
            if r.count(Severity::Warning) + r.count(Severity::Critical) > 0 {
                continue; // found, so it needs no line
            }
            let line = r
                .undecided_lines()
                .into_iter()
                .find(|l| l.contains(phase.title()));
            let line = line.unwrap_or_else(|| panic!("{who}: step not named"));
            assert!(line.contains(named), "{who}: {line}");
        }
    }
}

#[test]
fn a_run_stopped_anywhere_names_what_it_did_not_reach() {
    let mouse = &fleet()[7];
    let session = Session::healthy(mouse, BRISK);
    let all = AutoTest::new(Config::default()).phases().to_vec();
    for (index, &stop_in) in all.iter().enumerate() {
        for lost in [false, true] {
            let mut rng = Rng(1);
            let mut auto = AutoTest::new(Config::default());
            auto.start(0.0);
            let mut now = 0.0;
            while let Some(phase) = auto.current_phase() {
                if phase == stop_in {
                    break;
                }
                for (t, event) in session.step(phase, now, 12.0, &mut rng) {
                    if auto.current_phase() != Some(phase) {
                        break;
                    }
                    now = t;
                    auto.feed(t, &event);
                }
                while auto.current_phase() == Some(phase) {
                    now += 0.05;
                    auto.tick(now);
                }
            }
            if lost {
                auto.input_lost();
            }
            auto.abort();
            let r = auto.report().expect("a stopped run reports");
            let who = format!("stopped in {}, lost {lost}", stop_in.title());
            assert_consistent(r, &who);
            assert_ne!(r.verdict, Verdict::Healthy, "{who}");
            assert_ne!(r.step_state(stop_in), StepState::Judged, "{who}");
            for &later in &all[index + 1..] {
                assert_eq!(r.step_state(later), StepState::NotFinished, "{who}");
            }
            assert!(r.steps_line().ends_with("(stopped early)"), "{who}");
            assert_eq!(has(r, "Input lost during the step"), lost, "{who}");
        }
    }
}

#[test]
fn a_run_without_raw_input_never_reads_healthy() {
    for mouse in some_of_each() {
        for seed in 1..=3 {
            let session = Session {
                seed,
                ..Session::healthy(&mouse, BRISK)
            };
            let cfg = Config {
                timing_reliable: false,
                device: Some(DeviceInfo::system_pointer()),
                ..Config::default()
            };
            let r = run_without(&session, cfg, |_, _, _| true);
            assert_consistent(&r, mouse.name);
            assert_eq!(r.count(Severity::Warning), 0, "{}", mouse.name);
            assert_eq!(r.count(Severity::Critical), 0, "{}", mouse.name);
            assert_eq!(r.headline(), "No fault found (limited check)");
            assert!(has(&r, "Timing checks skipped"));
            assert!(r.device_line().unwrap().contains("System pointer"));
        }
    }
}

#[test]
fn the_mouse_changes_the_name_in_the_report_and_nothing_else() {
    let kinds = [
        (Connection::Usb, "USB"),
        (Connection::Bluetooth, "Bluetooth"),
        (Connection::Ps2, "PS/2"),
    ];
    let mice = fleet();
    for (mouse, (connection, shown)) in mice.iter().zip(kinds.into_iter().cycle()).step_by(5) {
        let session = Session::healthy(mouse, BRISK);
        let run = |device: Option<DeviceInfo>| {
            let cfg = Config {
                device,
                ..Config::default()
            };
            run_without(&session, cfg, |_, _, _| true)
        };
        let named = run(Some(DeviceInfo::from_evdev(
            mouse.name, connection, 0x046d, 0xc08b,
        )));
        let line = named.device_line().expect("named");
        assert!(line.contains(mouse.name) && line.contains(shown), "{line}");
        let mut anonymous = run(None);
        assert_eq!(anonymous.device_line(), None);
        anonymous.device = named.device.clone();
        assert_eq!(anonymous, named);
    }
}
