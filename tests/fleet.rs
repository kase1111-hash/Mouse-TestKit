//! The whole check-up on every kind of mouse: a healthy one must come out
//! healthy whoever moves it, with the rate it really has, and each fault must
//! be named (or honestly left open) without blaming another part.
//!
//! The single steps are tried harder in the other `fleet_*` tests.

#[path = "support/sim.rs"]
mod sim;

use mouse_testkit::analysis::diagnostics::{Finding, Phase, Report, Severity, Verdict};
use mouse_testkit::types::MouseButton;
use sim::*;

/// Titles of the warnings and critical findings.
fn problems(r: &Report) -> Vec<&str> {
    r.findings
        .iter()
        .filter(|f| f.severity != Severity::Info)
        .map(|f| f.title.as_str())
        .collect()
}

fn told(r: &Report) -> String {
    let line = |f: &Finding| format!("  {:?} {}: {}\n", f.severity, f.title, f.detail);
    let findings: String = r.findings.iter().map(line).collect();
    format!("{}, open {:?}\n{}", r.verdict.label(), r.untested, findings)
}

fn report_all(wrong: Vec<String>) {
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Reports a second while the mouse moves: what its firmware makes, or what
/// the link takes.
fn real_rate(mouse: &Mouse) -> f64 {
    mouse.link.rate_hz().min(mouse.sensor_hz)
}

/// Too few counts for a report at every poll: such a session cannot tell the
/// rate, and has to say so.
fn too_slow(mouse: &Mouse, hand: Hand) -> bool {
    let mm_per_s = std::f64::consts::TAU * hand.radius_mm * hand.turns_per_s;
    mouse.counts(mm_per_s) < 1.5 * real_rate(mouse)
}

// ── Healthy mice ───────────────────────────────────────────────────────

fn healthy_with(hand: Hand) {
    let mut wrong = Vec::new();
    for (i, mouse) in fleet().iter().enumerate() {
        for dpi_known in [true, false] {
            let session = Session {
                dpi_known,
                seed: 104_729 + 31 * i as u64 + u64::from(dpi_known),
                ..Session::healthy(mouse, hand)
            };
            let r = session.run();
            let shown = r.metrics.delivered_hz.or(r.metrics.polling_hz);
            let right = if too_slow(mouse, hand) {
                r.verdict == Verdict::Inconclusive
                    && r.untested == [Phase::Movement]
                    && shown.is_none()
                    && r.undecided_lines().iter().any(|l| l.contains("oo slowly"))
            } else {
                let off = |hz: u32| (f64::from(hz) / real_rate(mouse) - 1.0).abs();
                r.verdict == Verdict::Healthy && shown.is_some_and(|hz| off(hz) < 0.05)
            };
            if !right {
                wrong.push(format!(
                    "{} (DPI known: {}), {:?} Hz shown, {:.0} real: {}",
                    mouse.name,
                    dpi_known,
                    shown,
                    real_rate(mouse),
                    told(&r)
                ));
            }
        }
    }
    report_all(wrong);
}

#[test]
fn healthy_mice_are_healthy_in_a_gentle_hand() {
    healthy_with(GENTLE);
}

#[test]
fn healthy_mice_are_healthy_in_a_brisk_hand() {
    healthy_with(BRISK);
}

#[test]
fn healthy_mice_are_healthy_in_a_vigorous_hand() {
    healthy_with(VIGOROUS);
}

// ── Faulty mice ────────────────────────────────────────────────────────

/// Every mouse with `fault`: one of `names` is reported, or the step
/// `may_stay_open` is left undecided, and nothing else is blamed.
fn is_found(fault: Fault, names: &[&str], may_stay_open: Option<Phase>) -> Vec<String> {
    // Thousands of motion reports a second make no difference to a button
    let any_rate = matches!(fault, Fault::Drift { .. } | Fault::Dropouts { .. });
    let mut wrong = Vec::new();
    for (i, mouse) in fleet().iter().enumerate() {
        if mouse.link.rate_hz() > 1000.0 && !any_rate {
            continue;
        }
        let faults = [fault];
        let session = Session {
            dpi_known: i % 2 == 0,
            seed: 15_485_863 + 17 * i as u64,
            ..Session::with(mouse, BRISK, &faults)
        };
        let r = session.run();
        let found = problems(&r);
        let open = may_stay_open.is_some_and(|phase| r.untested == [phase]);
        let named = !found.is_empty() || (open && r.verdict == Verdict::Inconclusive);
        if !named || found.iter().any(|f| !names.contains(f)) {
            wrong.push(format!("{} with {:?}: {}", mouse.name, fault, told(&r)));
        }
    }
    wrong
}

const STUTTERS: [&str; 2] = ["Frequent stutters", "Occasional stutters"];

#[test]
fn a_creeping_sensor_is_found() {
    report_all(is_found(
        Fault::Drift { mm_per_s: 1.0 },
        &["Sensor moves on its own"],
        None,
    ));
}

#[test]
fn short_dropouts_are_found() {
    let mut wrong = Vec::new();
    for keeps_motion in [true, false] {
        let fault = Fault::Dropouts {
            every_s: 0.5,
            ms: 30.0,
            keeps_motion,
        };
        wrong.extend(is_found(fault, &STUTTERS, None));
    }
    report_all(wrong);
}

#[test]
fn freezes_are_found() {
    let mut wrong = Vec::new();
    for keeps_motion in [true, false] {
        let fault = Fault::Dropouts {
            every_s: 1.5,
            ms: 250.0,
            keeps_motion,
        };
        // Movement lost in a freeze looks like a hand that stopped hard
        // where reports are far apart
        let may_stay_open = (!keeps_motion).then_some(Phase::Movement);
        wrong.extend(is_found(fault, &["Movement froze"], may_stay_open));
    }
    report_all(wrong);
}

#[test]
fn faulty_buttons_are_found() {
    let mut wrong = Vec::new();
    for button in [MouseButton::Left, MouseButton::Right] {
        wrong.extend(is_found(
            Fault::Bounce { button, share: 0.4 },
            &[
                "Switch bounce (accidental double clicks)",
                "Possible switch bounce",
            ],
            None,
        ));
        wrong.extend(is_found(Fault::Stuck(button), &["Button stuck down"], None));
        // Nobody can tell a dead button from one that was not clicked
        wrong.extend(is_found(Fault::Dead(button), &[], Some(Phase::Clicks)));
    }
    report_all(wrong);
}

#[test]
fn faulty_wheels_are_found() {
    let mut wrong = is_found(
        Fault::WheelSkips { share: 0.3 },
        &["Scroll wheel skipping", "Possible scroll wheel skip"],
        None,
    );
    for fault in [Fault::WheelDeadUp, Fault::WheelDeadDown] {
        wrong.extend(is_found(fault, &[], Some(Phase::Scroll)));
    }
    report_all(wrong);
}

#[test]
fn a_cursor_thrown_on_landing_is_found() {
    // Without the DPI the length of a jump is not known
    report_all(is_found(
        Fault::LiftJumps { mm: 5.0 },
        &["Cursor jumps on lift"],
        Some(Phase::Lift),
    ));
}

// ── Mice at their limits ───────────────────────────────────────────────

#[test]
fn a_flicker_of_one_count_at_rest_leaves_every_mouse_healthy() {
    let mut wrong = Vec::new();
    for mouse in fleet().iter().step_by(2) {
        let faults = [Fault::Flicker { per_s: 5.0 }];
        let r = Session::with(mouse, BRISK, &faults).run();
        if r.verdict != Verdict::Healthy {
            wrong.push(format!("{}: {}", mouse.name, told(&r)));
        }
    }
    report_all(wrong);
}

#[test]
fn a_slow_bluetooth_connection_is_the_only_thing_blamed() {
    let mouse = Mouse::bluetooth("Bluetooth saving power, 30 ms", 1000.0, 30.0, 125.0);
    for hand in [GENTLE, BRISK, VIGOROUS] {
        let r = Session::healthy(&mouse, hand).run();
        assert_eq!(problems(&r), ["Very low polling rate"], "{}", told(&r));
        assert_eq!(r.metrics.polling_hz, Some(33));
    }
}

#[test]
fn small_reports_are_blamed_only_when_they_cut_everyday_movement() {
    let clipped = "Movement clipped at high speed";
    for (dpi, blamed) in [
        (800.0, false),
        (1000.0, false),
        (3200.0, true),
        (6400.0, true),
    ] {
        let mouse = Mouse::usb("8-bit reports", dpi, 125.0).limit(127, true);
        let r = Session::healthy(&mouse, BRISK).run();
        assert!(
            r.findings.iter().any(|f| f.title == clipped),
            "{}",
            told(&r)
        );
        assert_eq!(problems(&r) == [clipped], blamed, "{}", told(&r));
        assert_eq!(r.verdict == Verdict::Healthy, !blamed, "{}", told(&r));
    }
}
