//! The rest and lift steps on every kind of mouse: a healthy one must never
//! be warned about, and each fault must be found or be called inconclusive.
//!
//! Each test simulates only the step it is about (the others see next to no
//! input), so many mice, hands and seeds fit into a few seconds.

#[path = "support/sim.rs"]
mod sim;

use mouse_testkit::analysis::diagnostics::{Config, Finding, Phase, Report, Severity, Verdict};
use mouse_testkit::types::{MouseButton, MouseEvent};
use sim::*;
use std::f64::consts::TAU;

type Events = Vec<(f64, MouseEvent)>;

const HANDS: [Hand; 3] = [GENTLE, BRISK, VIGOROUS];

/// Length (s) of the streams of [`at_rest`]; a step takes what it needs.
const REST_S: f64 = 12.0;

/// DPI settings people use, from office mice to the highest on offer.
const DPIS: [f64; 7] = [400.0, 800.0, 1600.0, 3200.0, 6400.0, 12_000.0, 26_000.0];

fn cfg(dpi: Option<f64>) -> Config {
    Config {
        dpi,
        ..Config::default()
    }
}

/// What a step beside the one tested sees: enough to show that this is the
/// mouse in use, or a perfectly still one would count as never connected.
fn sign_of_life(phase: Phase, t0: f64) -> Events {
    match phase {
        Phase::Movement => vec![(t0 + 0.1, MouseEvent::Move { dx: 5, dy: 0 })],
        _ => Vec::new(),
    }
}

/// `session` with only `phase` done: the result with its DPI given or not,
/// as the session says.
fn only(phase: Phase, session: &Session) -> Report {
    let mut rng = Rng(session.seed);
    let cfg = cfg(session.dpi_known.then_some(session.mouse.dpi));
    run_with(cfg, |now, t0, secs| {
        if now == phase {
            session.step(now, t0, secs, &mut rng)
        } else {
            sign_of_life(now, t0)
        }
    })
}

/// A run whose rest step sees `events`, timed from the start of the step.
fn rest_only(dpi: Option<f64>, events: &Events) -> Report {
    run_with(cfg(dpi), |phase, t0, _| match phase {
        Phase::Rest => events.iter().map(|(t, e)| (t0 + t, e.clone())).collect(),
        other => sign_of_life(other, t0),
    })
}

/// A run whose lift step sees `events`, timed from the start of the step.
fn lift_only(dpi: Option<f64>, events: &Events) -> Report {
    run_with(cfg(dpi), |phase, t0, _| match phase {
        Phase::Lift => events.iter().map(|(t, e)| (t0 + t, e.clone())).collect(),
        other => sign_of_life(other, t0),
    })
}

fn findings(report: &Report, phase: Phase) -> Vec<&Finding> {
    report
        .findings
        .iter()
        .filter(|f| f.phase == phase)
        .collect()
}

/// Severest finding of a step.
fn worst(report: &Report, phase: Phase) -> Severity {
    findings(report, phase)
        .iter()
        .map(|f| f.severity)
        .max()
        .expect("every step says something")
}

fn undecided(report: &Report, phase: Phase) -> bool {
    report.untested.contains(&phase)
}

/// How far a mouse at rest is from truly still, in mm over time.
#[derive(Clone, Copy, Default)]
struct AtRest {
    /// Sensor noise (um), correlated over about 2 ms.
    noise_um: f64,
    /// A vibrating desk: amplitude (um) and frequency (Hz).
    vibration: (f64, f64),
    /// The mouse pad springing back after the hand has left (um).
    pad_um: f64,
    /// The hand leaves this late (s) and shifts the mouse 1 mm.
    leaves: Option<f64>,
    /// Someone bumps the desk (s).
    bump: Option<f64>,
    /// The sensor's idea of the place hops about by this much (mm), 8 times
    /// a second.
    hops_mm: f64,
}

/// What a 1 kHz mouse at rest sends for `REST_S` seconds, which covers the
/// rest step and the lift step.
fn at_rest(dpi: f64, s: AtRest, seed: u64) -> Events {
    let hz = 1000.0;
    let mut rng = Rng(seed);
    let keep = (-1.0f64 / (hz * 0.002)).exp();
    let fresh = (1.0 - keep * keep).sqrt();
    let (offset_x, offset_y) = (rng.unit(), rng.unit());
    let (way, start) = (rng.unit() * TAU, rng.unit() * TAU);
    let (mut noise, mut hop) = ((0.0, 0.0), (0.0, 0.0));
    let mut last = None;
    let mut out = Events::new();
    for k in 0..(REST_S * hz) as usize {
        let t = k as f64 / hz;
        noise.0 = keep * noise.0 + fresh * rng.normal();
        noise.1 = keep * noise.1 + fresh * rng.normal();
        if s.hops_mm > 0.0 && rng.chance(8.0 / hz) {
            hop = (s.hops_mm * rng.normal(), s.hops_mm * rng.normal());
        }
        let since_hand = (t - s.leaves.unwrap_or(0.0)).max(0.0);
        let pad = s.pad_um * 1e-3 * (1.0 - (-since_hand / 1.5).exp());
        let hand = s.leaves.map_or(0.0, |at| min_jerk((t - at + 0.15) / 0.15));
        let bump = s.bump.map_or(0.0, |at| 0.4 * min_jerk((t - at) / 0.03));
        let shake = s.vibration.0 * 1e-3 * (TAU * s.vibration.1 * t + start).sin();
        let x = pad * way.cos() + shake + s.noise_um * 1e-3 * noise.0 + hop.0 + hand + bump;
        let y = pad * way.sin() + s.noise_um * 1e-3 * noise.1 + hop.1 - 0.5 * hand;
        let counts = |mm: f64, offset: f64| (mm / MM_PER_INCH * dpi + offset).floor() as i32;
        let now = (counts(x, offset_x), counts(y, offset_y));
        if let Some((px, py)) = last.filter(|&l| l != now) {
            let (dx, dy) = (now.0 - px, now.1 - py);
            out.push((t, MouseEvent::Move { dx, dy }));
        }
        last = Some(now);
    }
    out
}

/// Healthy mice nobody has a reason to be warned about.
fn healthy_at_rest() -> Vec<(&'static str, AtRest)> {
    let still = AtRest::default();
    let noisy = |noise_um| AtRest { noise_um, ..still };
    vec![
        ("quiet sensor", noisy(0.2)),
        ("noisy sensor", noisy(1.0)),
        ("noisier sensor", noisy(2.0)),
        (
            "computer fan on the desk",
            AtRest {
                vibration: (5.0, 30.0),
                ..noisy(0.2)
            },
        ),
        (
            "shaky desk",
            AtRest {
                vibration: (20.0, 15.0),
                ..noisy(0.2)
            },
        ),
        (
            "soft pad",
            AtRest {
                pad_um: 25.0,
                ..noisy(0.2)
            },
        ),
        (
            "hand leaves late",
            AtRest {
                leaves: Some(2.6),
                ..noisy(0.5)
            },
        ),
        (
            "hand leaves very late",
            AtRest {
                leaves: Some(4.9),
                ..noisy(0.5)
            },
        ),
        (
            "desk bumped",
            AtRest {
                bump: Some(4.3),
                ..noisy(0.5)
            },
        ),
    ]
}

fn healthy_fleet_passes(phase: Phase) {
    for (i, mouse) in fleet().iter().enumerate() {
        for (h, hand) in HANDS.into_iter().enumerate() {
            for dpi_known in [true, false] {
                let session = Session {
                    dpi_known,
                    seed: 7919 * (h as u64 + 1) + i as u64,
                    ..Session::healthy(mouse, hand)
                };
                let r = only(phase, &session);
                assert_eq!(
                    worst(&r, phase),
                    Severity::Info,
                    "{} (DPI known: {}): {:?}",
                    mouse.name,
                    dpi_known,
                    findings(&r, phase)
                );
                if dpi_known || phase == Phase::Rest {
                    assert!(!undecided(&r, phase), "{}", mouse.name);
                }
            }
        }
    }
}

#[test]
fn healthy_fleet_lies_still_without_a_warning() {
    healthy_fleet_passes(Phase::Rest);
}

#[test]
fn healthy_fleet_is_lifted_without_a_warning() {
    healthy_fleet_passes(Phase::Lift);
}

#[test]
fn ordinary_noise_at_rest_is_not_a_fault_at_any_dpi() {
    for (what, still) in healthy_at_rest() {
        for dpi in DPIS {
            for seed in 1..=6 {
                let r = rest_only(Some(dpi), &at_rest(dpi, still, seed * 6151));
                assert_eq!(
                    worst(&r, Phase::Rest),
                    Severity::Info,
                    "{} at {} DPI: {:?}",
                    what,
                    dpi,
                    findings(&r, Phase::Rest)
                );
                assert!(!undecided(&r, Phase::Rest), "{} at {} DPI", what, dpi);
            }
        }
    }
}

#[test]
fn ordinary_noise_at_an_unknown_dpi_is_not_a_fault() {
    // Up to the DPI nearly everyone uses; above it the step may say that it
    // needs the DPI
    for (what, still) in healthy_at_rest() {
        for dpi in DPIS.into_iter().filter(|&d| d <= 3200.0) {
            for seed in 1..=6 {
                let r = rest_only(None, &at_rest(dpi, still, seed * 6151));
                assert_eq!(
                    worst(&r, Phase::Rest),
                    Severity::Info,
                    "{} at {} DPI: {:?}",
                    what,
                    dpi,
                    findings(&r, Phase::Rest)
                );
                if undecided(&r, Phase::Rest) {
                    assert!(findings(&r, Phase::Rest)[0].detail.contains("DPI"));
                }
            }
        }
    }
}

#[test]
fn flicker_on_the_spot_is_never_a_warning() {
    for (i, mouse) in fleet().iter().enumerate() {
        for per_s in [0.5, 1.0, 3.0, 10.0, 60.0] {
            for dpi_known in [true, false] {
                let faults = [Fault::Flicker { per_s }];
                let session = Session {
                    dpi_known,
                    seed: 31 + i as u64,
                    ..Session::with(mouse, BRISK, &faults)
                };
                let r = only(Phase::Rest, &session);
                assert_eq!(
                    worst(&r, Phase::Rest),
                    Severity::Info,
                    "{} at {} a second: {:?}",
                    mouse.name,
                    per_s,
                    findings(&r, Phase::Rest)
                );
                assert!(!undecided(&r, Phase::Rest));
            }
        }
    }
}

#[test]
fn drift_is_found_on_every_mouse_with_its_speed() {
    for (i, mouse) in fleet().iter().enumerate() {
        for mm_per_s in [0.02, 0.05, 0.1, 0.3, 1.0] {
            let speed = mm_per_s * 1.0f64.hypot(0.4);
            let counts_per_s = mouse.counts(speed);
            // Under a count a second there is nothing to see in 5 s
            if counts_per_s < 1.0 {
                continue;
            }
            for dpi_known in [true, false] {
                let faults = [Fault::Drift { mm_per_s }];
                let session = Session {
                    dpi_known,
                    seed: 5 + i as u64,
                    ..Session::with(mouse, BRISK, &faults)
                };
                let r = only(Phase::Rest, &session);
                let found = worst(&r, Phase::Rest) >= Severity::Warning;
                let context = format!(
                    "{} at {} mm/s (DPI known: {}): {:?}",
                    mouse.name,
                    mm_per_s,
                    dpi_known,
                    findings(&r, Phase::Rest)
                );
                assert!(
                    found || (!dpi_known && undecided(&r, Phase::Rest)),
                    "{}",
                    context
                );
                if mm_per_s >= 0.3 && counts_per_s * 5.0 >= 40.0 {
                    assert_eq!(worst(&r, Phase::Rest), Severity::Critical, "{}", context);
                }
                if let Some(per_minute) = r.metrics.rest_drift_per_minute {
                    let error = per_minute / 60.0 - counts_per_s;
                    assert!(error.abs() <= 0.5 + 0.1 * counts_per_s, "{}", context);
                }
            }
        }
    }
}

#[test]
fn a_sensor_that_wanders_is_found_or_the_dpi_is_asked_for() {
    for dpi in DPIS {
        for seed in 1..=8 {
            // About as far as half a millimetre
            let wandering = AtRest {
                hops_mm: 0.2,
                ..AtRest::default()
            };
            let events = at_rest(dpi, wandering, seed * 104_729);
            let r = rest_only(Some(dpi), &events);
            assert!(
                worst(&r, Phase::Rest) >= Severity::Warning,
                "{} DPI: {:?}",
                dpi,
                findings(&r, Phase::Rest)
            );
            let r = rest_only(None, &events);
            assert!(
                worst(&r, Phase::Rest) >= Severity::Warning || undecided(&r, Phase::Rest),
                "{} DPI, not given: {:?}",
                dpi,
                findings(&r, Phase::Rest)
            );
        }
    }
}

/// The cursor thrown `mm` within `secs`, each time at one of `times`, on a
/// `mouse` that otherwise lies still.
fn thrown(mouse: &Mouse, mm: f64, secs: f64, times: &[f64], rng: &mut Rng) -> Events {
    let mut events = Events::new();
    for &at in times {
        let way = rng.unit() * TAU;
        let path = |t: f64| {
            let d = mm * (t / secs).clamp(0.0, 1.0);
            (d * way.cos(), d * way.sin())
        };
        events.extend(moves(reports(mouse, at, 0.3, &path, &always_up, rng)));
    }
    events
}

#[test]
fn a_sensor_throwing_the_cursor_at_rest_is_found_or_left_open() {
    let (mut runs, mut found, mut named) = (0, 0, 0);
    for (i, mouse) in fleet().iter().enumerate() {
        for seed in 1..=4 {
            let mut rng = Rng(seed * 1223 + i as u64);
            // Three times and still at the end, all through, or only once
            for times in [&[2.6, 3.7, 4.9][..], &[2.6, 3.3, 4.4, 5.5, 6.6], &[5.4]] {
                let events = thrown(mouse, 8.0, 0.01, times, &mut rng);
                let r = rest_only(Some(mouse.dpi), &events);
                let context = format!("{}: {:?}", mouse.name, findings(&r, Phase::Rest));
                let critical = worst(&r, Phase::Rest) == Severity::Critical;
                assert!(critical || undecided(&r, Phase::Rest), "{}", context);
                assert_ne!(r.verdict, Verdict::Healthy);
                let text = &findings(&r, Phase::Rest)[0].detail;
                assert!(!text.contains("hand leaving"), "{}", context);
                if times.len() > 1 {
                    runs += 1;
                    named += usize::from(text.contains("The cursor jumped"));
                    found += usize::from(critical);
                } else {
                    assert!(!critical, "{}", context);
                }
            }
        }
    }
    // Links that send few or uneven reports cannot show it for certain
    assert!(2 * found > runs, "{} of {}", found, runs);
    assert!(named * 100 >= runs * 95, "{} of {}", named, runs);
}

#[test]
fn a_hand_that_leaves_late_is_never_a_jumping_sensor() {
    let mut clean = 0;
    let mut runs = 0;
    for (i, mouse) in fleet().iter().enumerate() {
        for (mm, secs) in [(1.5, 0.08), (4.0, 0.15), (12.0, 0.25), (30.0, 0.4)] {
            for seed in 1..=4 {
                let mut rng = Rng(seed * 389 + i as u64);
                // Up to three moves of the hand, the last of them the end
                let mut events = Events::new();
                let mut at = 2.0 + rng.range(0.0, 1.0);
                for _ in 0..seed.min(3) {
                    let way = rng.unit() * TAU;
                    let path = |t: f64| {
                        let d = mm * min_jerk(t / secs);
                        (d * way.cos(), d * way.sin())
                    };
                    events.extend(moves(reports(
                        mouse,
                        at,
                        secs + 0.05,
                        &path,
                        &always_up,
                        &mut rng,
                    )));
                    at += secs + rng.range(0.1, 0.9);
                }
                let r = rest_only(Some(mouse.dpi), &events);
                let context = format!(
                    "{}, {} mm in {} s: {:?}",
                    mouse.name,
                    mm,
                    secs,
                    findings(&r, Phase::Rest)
                );
                assert_eq!(worst(&r, Phase::Rest), Severity::Info, "{}", context);
                runs += 1;
                clean += usize::from(!undecided(&r, Phase::Rest));
            }
        }
    }
    // A link's stall can hold a quick move back and send it all at once
    assert!(clean * 100 >= runs * 98, "{} of {}", clean, runs);
}

#[test]
fn a_hand_on_a_stalling_link_is_no_jumping_sensor() {
    // Quick little moves that a stall can swallow whole: Bluetooth sends each
    // as one bunch, as abrupt as a sensor losing its place
    let (mut runs, mut blamed) = (0, 0);
    for (i, mouse) in fleet().iter().enumerate() {
        let bluetooth = matches!(mouse.link, Link::Bluetooth { .. });
        for (every, stall) in [(0.7, 0.15), (1.0, 0.2), (1.0, 0.3)] {
            for seed in 1..=if bluetooth { 300 } else { 10 } {
                let mut rng = Rng(seed * 7001 + i as u64);
                let shift = rng.unit() * every;
                let mut events = Events::new();
                let mut at = 2.0 + rng.unit();
                for _ in 0..2 + seed % 3 {
                    let (mm, way) = (rng.range(1.0, 6.0), rng.unit() * TAU);
                    let secs = rng.range(0.06, 0.12);
                    let path = |t: f64| {
                        let d = mm * min_jerk(t / secs);
                        (d * way.cos(), d * way.sin())
                    };
                    let link = |t: f64| match (at + t + shift) % every < stall {
                        true => LinkState::Holds,
                        false => LinkState::Up,
                    };
                    events.extend(moves(reports(mouse, at, 0.5, &path, &link, &mut rng)));
                    at += secs + rng.range(0.15, 0.9);
                }
                events.sort_by(|a, b| a.0.total_cmp(&b.0));
                let r = rest_only(Some(mouse.dpi), &events);
                let title = &findings(&r, Phase::Rest)[0].title;
                let named = title == "Cursor jumps by itself at rest";
                assert!(bluetooth || !named, "{}, seed {}", mouse.name, seed);
                runs += 1;
                blamed += usize::from(named);
            }
        }
    }
    // A recording that holds next to nothing but such bunches shows no slow
    // link
    assert!(blamed * 1000 <= runs, "{} of {}", blamed, runs);
}

#[test]
fn phantom_clicks_are_told_from_a_late_hand() {
    let press = |t: f64| (t, MouseEvent::ButtonPress(MouseButton::Left));
    let release = |t: f64| (t, MouseEvent::ButtonRelease(MouseButton::Left));
    for (i, mouse) in fleet().iter().enumerate() {
        // A switch firing on its own while the mouse lies still
        let faults = [Fault::PhantomClicks];
        let session = Session {
            seed: 3 + i as u64,
            ..Session::with(mouse, BRISK, &faults)
        };
        let r = only(Phase::Rest, &session);
        assert_eq!(worst(&r, Phase::Rest), Severity::Critical, "{}", mouse.name);

        // A hand still on the mouse 1.2 s into the recording, clicking once
        let wander = |t: f64| (6.0 * min_jerk(t / 3.2), 2.0 * (3.0 * t).sin());
        let mut rng = Rng(77 + i as u64);
        let mut events = moves(reports(mouse, 0.0, 3.2, &wander, &always_up, &mut rng));
        events.extend([press(2.7), release(2.78)]);
        events.sort_by(|a, b| a.0.total_cmp(&b.0));
        let r = rest_only(Some(mouse.dpi), &events);
        assert_eq!(
            worst(&r, Phase::Rest),
            Severity::Info,
            "{}: {:?}",
            mouse.name,
            findings(&r, Phase::Rest)
        );
        assert!(undecided(&r, Phase::Rest), "{}", mouse.name);
    }
    // One click on a still mouse may be the user: a re-run settles it
    let r = rest_only(None, &vec![press(4.0), release(4.08)]);
    assert_eq!(worst(&r, Phase::Rest), Severity::Warning);
}

#[test]
fn lift_jumps_are_found_or_left_open() {
    let (mut runs, mut found) = (0, 0);
    for (i, mouse) in fleet().iter().enumerate() {
        for mm in [3.0, 5.0, 9.0] {
            for dpi_known in [true, false] {
                for seed in 1..=2 {
                    let faults = [Fault::LiftJumps { mm }];
                    let session = Session {
                        dpi_known,
                        seed: seed * 211 + i as u64,
                        ..Session::with(mouse, BRISK, &faults)
                    };
                    let r = only(Phase::Lift, &session);
                    let lift = findings(&r, Phase::Lift);
                    // At an unknown low DPI a jump can be under the limit of
                    // the assumed one: the result must say so
                    let caveat = !dpi_known
                        && mouse.dpi < 800.0
                        && lift[0].detail.contains("larger jumps than that");
                    assert!(
                        worst(&r, Phase::Lift) >= Severity::Warning
                            || undecided(&r, Phase::Lift)
                            || caveat,
                        "{} {} mm (DPI known: {}): {:?}",
                        mouse.name,
                        mm,
                        dpi_known,
                        lift
                    );
                    if dpi_known {
                        runs += 1;
                        found += usize::from(worst(&r, Phase::Lift) >= Severity::Warning);
                    } else {
                        assert_eq!(worst(&r, Phase::Lift), Severity::Info, "{}", mouse.name);
                    }
                }
            }
        }
    }
    // Slow and bunched links cannot show a jump clearly; most mice can
    assert!(2 * found > runs, "{} of {}", found, runs);
}

#[test]
fn hand_nudges_are_never_a_warning_on_any_link() {
    let mut mice = fleet();
    // Bluetooth mice that save power with a longer connection interval
    for interval_ms in [22.5, 30.0, 48.75] {
        for sample_hz in [125.0, 500.0] {
            mice.push(Mouse::bluetooth(
                "slow Bluetooth",
                1600.0,
                interval_ms,
                sample_hz,
            ));
        }
    }
    for (i, mouse) in mice.iter().enumerate() {
        for (mm, secs) in [(3.0, 0.06), (5.0, 0.08), (8.0, 0.12)] {
            for seed in 1..=4 {
                let mut rng = Rng(seed * 499 + i as u64);
                let nudge = |t: f64| (mm * min_jerk(t / secs), 0.0);
                let mut events = Events::new();
                for k in 0..4 {
                    let at = 0.8 + 2.0 * k as f64;
                    events.extend(moves(reports(mouse, at, 0.4, &nudge, &always_up, &mut rng)));
                }
                let r = lift_only(Some(mouse.dpi), &events);
                assert_eq!(
                    worst(&r, Phase::Lift),
                    Severity::Info,
                    "{} {} mm in {} s: {:?}",
                    mouse.name,
                    mm,
                    secs,
                    findings(&r, Phase::Lift)
                );
            }
        }
    }
}

#[test]
fn a_flickering_sensor_does_not_block_the_lift_step() {
    // Noise in nearly every report: a long path that goes nowhere
    let noisy = AtRest {
        noise_um: 2.0,
        ..AtRest::default()
    };
    for dpi in DPIS {
        for dpi_known in [true, false] {
            let r = lift_only(dpi_known.then_some(dpi), &{
                let mut events = at_rest(dpi, noisy, 97);
                // Set down with a small shift, twice
                let shift = (0.3 / MM_PER_INCH * dpi / 10.0).ceil() as i32;
                for at in [2.0, 4.0] {
                    for ms in 0..10 {
                        let t = at + 0.000_5 + ms as f64 / 1000.0;
                        events.push((t, MouseEvent::Move { dx: shift, dy: 0 }));
                    }
                }
                events.sort_by(|a, b| a.0.total_cmp(&b.0));
                events
            });
            let lift = findings(&r, Phase::Lift);
            assert_eq!(worst(&r, Phase::Lift), Severity::Info, "{} DPI", dpi);
            if lift[0].title == "Lift-off not tested" {
                // Far above the assumed DPI the noise looks like movement
                assert!(!dpi_known && dpi > 12_000.0, "{} DPI: {:?}", dpi, lift);
                assert!(lift[0].detail.contains("enter its DPI"), "{:?}", lift);
            }
            if dpi_known {
                assert!(!undecided(&r, Phase::Lift), "{} DPI: {:?}", dpi, lift);
            }
        }
    }
}

#[test]
fn a_device_without_a_wheel_or_that_cannot_be_lifted_can_be_healthy() {
    for name in ["wired, 500 Hz", "Bluetooth, 7.5 ms"] {
        let fleet = fleet();
        let mouse = fleet.iter().find(|m| m.name == name).expect("in the fleet");
        let session = Session::healthy(mouse, BRISK);
        let mut rng = Rng(11);
        let cfg = Config {
            include_scroll: false,
            include_lift: false,
            ..cfg(Some(mouse.dpi))
        };
        let r = run_with(cfg, |phase, t0, secs| {
            session.step(phase, t0, secs, &mut rng)
        });
        assert_eq!(r.verdict, Verdict::Healthy, "{}: {:?}", name, r.findings);
        assert_eq!(r.left_out, [Phase::Scroll, Phase::Lift]);
        assert!(r.untested.is_empty());
    }
}
