//! The click and wheel steps of Auto Diagnostics on every mouse of the
//! fleet, clicked and scrolled by all sorts of hands: a healthy mouse gets
//! no warning, a fault is found or left honestly open.
#[path = "support/sim.rs"]
mod sim;

use mouse_testkit::analysis::diagnostics::{Config, Finding, Phase, Report, Severity, Verdict};
use mouse_testkit::analysis::scroll::{FreeSpin, WheelCheck, WheelVerdict};
use mouse_testkit::types::{MouseButton, MouseEvent};
use sim::*;
use MouseButton::{Left, Middle, Right, Side};

type Events = Vec<(f64, MouseEvent)>;

// ── The person at the buttons ──────────────────────────────────────────

/// How somebody clicks: hold times spread around `hold_ms`, pauses between
/// the clicks anywhere in `gap_ms`.
#[derive(Debug, Clone, Copy)]
struct Clicker {
    name: &'static str,
    hold_ms: f64,
    /// Spread of the hold times (of their logarithm).
    spread: f64,
    gap_ms: (f64, f64),
}

const fn clicker(name: &'static str, hold_ms: f64, spread: f64, gap_ms: (f64, f64)) -> Clicker {
    Clicker {
        name,
        hold_ms,
        spread,
        gap_ms,
    }
}

const NORMAL: Clicker = clicker("normal", 85.0, 0.18, (130.0, 280.0));
const CLICKERS: [Clicker; 6] = [
    NORMAL,
    clicker("light and quick", 55.0, 0.2, (70.0, 140.0)),
    clicker("as fast as they can", 50.0, 0.15, (55.0, 90.0)),
    clicker("deliberate", 160.0, 0.2, (250.0, 500.0)),
    clicker("slow", 330.0, 0.15, (400.0, 900.0)),
    clicker("uneven", 110.0, 0.25, (100.0, 700.0)),
];

/// What the switches do.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Switch {
    Good,
    /// This share of clicks on the button closes the contact once more.
    Bounces(MouseButton, f64),
    /// The contact of the button opens for a moment in this share of clicks.
    LosesContact(MouseButton, f64),
    /// This share of the button's releases comes this much late.
    ReleasesLate(MouseButton, f64, f64),
    /// This share of the button's clicks never arrives.
    LosesClicks(MouseButton, f64),
}

/// Clicks of `who` in the given order, over the link of `mouse`.
fn clicks(
    mouse: &Mouse,
    who: Clicker,
    switch: Switch,
    plan: &[(MouseButton, usize)],
    t0: f64,
    rng: &mut Rng,
) -> Events {
    let mut out = Events::new();
    let mut t = t0 + 0.8;
    for &(button, n) in plan {
        for _ in 0..n {
            let hold = who.hold_ms * (who.spread * rng.normal()).exp() / 1000.0;
            let gap = rng.range(who.gap_ms.0, who.gap_ms.1) / 1000.0;
            let mut edges = vec![t, t + hold];
            match switch {
                Switch::LosesClicks(b, share) if b == button && rng.chance(share) => edges.clear(),
                Switch::Bounces(b, share) if b == button && rng.chance(share) => {
                    let again = t + hold + rng.range(0.003, 0.015);
                    edges.extend([again, again + rng.range(0.003, 0.015)]);
                }
                Switch::LosesContact(b, share) if b == button && rng.chance(share) => {
                    let open = t + hold * rng.range(0.6, 0.9);
                    edges.splice(1..1, [open, open + rng.range(0.003, 0.012)]);
                }
                Switch::ReleasesLate(b, share, ms) if b == button && rng.chance(share) => {
                    edges[1] += ms / 1000.0;
                }
                _ => {}
            }
            t = edges.last().copied().unwrap_or(t + hold) + gap;
            for (i, at) in edges.into_iter().enumerate() {
                out.push(if i % 2 == 0 {
                    (at, MouseEvent::ButtonPress(button))
                } else {
                    (at, MouseEvent::ButtonRelease(button))
                });
            }
        }
        // The finger moves on to the next button
        t += 0.6;
    }
    over_the_link(mouse, out, rng)
}

/// Events leave in the mouse's report slots, one change to a report (or all
/// the notches since the last one), and a wireless link now and then needs a
/// second try.
fn over_the_link(mouse: &Mouse, events: Events, rng: &mut Rng) -> Events {
    let period = 1.0 / mouse.link.rate_hz();
    let phase = rng.range(0.0, period);
    let miss = match mouse.link {
        Link::Receiver { miss, .. } | Link::LowEnergyReceiver { miss, .. } => miss,
        _ => 0.0,
    };
    let mut last_slot = f64::MIN;
    let mut out = Events::new();
    for (t, event) in events {
        let mut slot = ((t - phase) / period).ceil();
        if let (Some((_, MouseEvent::Scroll { delta })), MouseEvent::Scroll { delta: more }) =
            (out.last_mut(), &event)
        {
            if slot <= last_slot && delta.signum() == more.signum() {
                *delta += more;
                continue;
            }
        }
        slot = slot.max(last_slot + 1.0);
        if rng.chance(miss) {
            slot += 1.0;
        }
        last_slot = slot;
        out.push((phase + slot * period, event));
    }
    out
}

// ── The person at the wheel ────────────────────────────────────────────

/// How somebody turns the wheel: strokes of `stroke` notches `notch_ms`
/// apart, with `pause_ms` between two strokes.
#[derive(Debug, Clone, Copy)]
struct Turner {
    name: &'static str,
    stroke: usize,
    notch_ms: (f64, f64),
    pause_ms: (f64, f64),
}

const fn turner(
    name: &'static str,
    stroke: usize,
    notch_ms: (f64, f64),
    pause_ms: (f64, f64),
) -> Turner {
    Turner {
        name,
        stroke,
        notch_ms,
        pause_ms,
    }
}

const STEADY: Turner = turner("steady", 5, (40.0, 90.0), (210.0, 380.0));
const SLOW: Turner = turner("slow", 6, (130.0, 230.0), (240.0, 290.0));
const TURNERS: [Turner; 5] = [
    STEADY,
    SLOW,
    turner("quick", 7, (12.0, 35.0), (150.0, 300.0)),
    turner("notch by notch", 1, (300.0, 300.0), (300.0, 600.0)),
    turner("free-spinning wheel", 40, (4.0, 12.0), (400.0, 600.0)),
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Encoder {
    Good,
    /// Let go between two clicks, the wheel falls back this often.
    SpringsBack(f64),
    /// This share of notches is reported the wrong way round.
    Misreads(f64),
    /// This share of notches is followed at once by one the wrong way.
    Skips(f64),
    /// This share of notches is not reported.
    Loses(f64),
    /// Nothing comes when it turns up.
    DeadUp,
}

/// `each` notches down, then `each` up.
fn scroll(
    mouse: &Mouse,
    who: Turner,
    encoder: Encoder,
    each: usize,
    t0: f64,
    rng: &mut Rng,
) -> Events {
    let mut out = Events::new();
    let mut t = t0 + 0.7;
    for dir in [-1, 1] {
        for i in 0..each {
            let ends_stroke = (i + 1) % who.stroke == 0 || i + 1 == each;
            let mut push = |t: f64, delta: i32| out.push((t, MouseEvent::Scroll { delta }));
            match encoder {
                Encoder::Misreads(share) if rng.chance(share) => push(t, -dir),
                Encoder::Loses(share) if rng.chance(share) => {}
                Encoder::DeadUp if dir > 0 => {}
                _ => push(t, dir),
            }
            match encoder {
                Encoder::SpringsBack(share) if ends_stroke && rng.chance(share) => {
                    push(t + rng.range(0.015, 0.05), -dir)
                }
                Encoder::Skips(share) if rng.chance(share) => {
                    push(t + rng.range(0.002, 0.009), -dir)
                }
                _ => {}
            }
            let wait = if ends_stroke {
                who.pause_ms
            } else {
                who.notch_ms
            };
            t += rng.range(wait.0, wait.1) / 1000.0;
        }
        t += 0.5;
    }
    over_the_link(mouse, out, rng)
}

/// Flicks of a wheel with its clicks switched off, first down, then up. Each
/// one goes on for `secs` by itself, braked by rubbing and by the air, unless
/// a finger throws it the other way after `caught` s. Returns the notches and
/// how long the wheel turned without a push.
fn flicks(mouse: &Mouse, secs: f64, caught: f64, t0: f64, rng: &mut Rng) -> (Events, f64) {
    let mut out = Events::new();
    let mut t = t0 + 0.7;
    let mut longest = 0.0_f64;
    for flick in 0..6 {
        let dir = if flick % 2 == 0 { -1 } else { 1 };
        // Notches a second when it is let go, after `push` s of the finger
        let (rate, push) = (rng.range(70.0, 300.0), rng.range(0.03, 0.08));
        let air = rng.range(0.1, 1.0);
        let rubbing = rate * air / ((secs * air).exp() - 1.0);
        let (start, step) = (t, 0.0002);
        let (mut speed, mut turned, mut last) = (0.0, rng.unit(), t);
        while t < start + caught.min(secs + push) {
            speed += step
                * if t < start + push {
                    rate / push
                } else {
                    -rubbing - air * speed
                };
            let before = f64::floor(turned);
            turned += speed.max(0.0) * step;
            if f64::floor(turned) > before {
                out.push((t, MouseEvent::Scroll { delta: dir }));
                last = t;
            }
            t += step;
        }
        longest = longest.max(last - start);
        t += if caught < secs {
            rng.range(0.005, 0.04)
        } else {
            0.4
        };
    }
    (over_the_link(mouse, out, rng), longest)
}

/// The wheel check of the Scroll Wheel page over `events`.
fn page(events: &Events) -> WheelCheck {
    let mut wheel = WheelCheck::new();
    for (t, event) in events {
        if let MouseEvent::Scroll { delta } = event {
            wheel.feed(*t, *delta);
        }
    }
    wheel.finish();
    wheel
}

// ── Runs ───────────────────────────────────────────────────────────────

const ASKED: [(MouseButton, usize); 2] = [(Left, 22), (Right, 11)];

fn config(mouse: &Mouse) -> Config {
    Config {
        dpi: Some(mouse.dpi),
        ..Config::default()
    }
}

/// Every mouse gets its own clicks and strokes.
fn rng_for(mouse: &Mouse, seed: u64) -> Rng {
    let name = mouse
        .name
        .bytes()
        .fold(seed, |h, b| h.wrapping_mul(31).wrapping_add(b.into()));
    Rng(name)
}

/// A run in which only the click step gets input.
fn click_run(
    mouse: &Mouse,
    who: Clicker,
    switch: Switch,
    plan: &[(MouseButton, usize)],
    seed: u64,
) -> Report {
    let mut rng = rng_for(mouse, seed);
    run_with(config(mouse), |phase, t0, _| match phase {
        Phase::Clicks => clicks(mouse, who, switch, plan, t0, &mut rng),
        _ => Events::new(),
    })
}

/// A run in which only the scroll step gets input.
fn scroll_run(mouse: &Mouse, who: Turner, encoder: Encoder, each: usize, seed: u64) -> Report {
    let mut rng = rng_for(mouse, seed);
    run_with(config(mouse), |phase, t0, _| match phase {
        Phase::Scroll => scroll(mouse, who, encoder, each, t0, &mut rng),
        _ => Events::new(),
    })
}

fn of(r: &Report, phase: Phase) -> Vec<&Finding> {
    r.findings.iter().filter(|f| f.phase == phase).collect()
}

fn problems(r: &Report, phase: Phase) -> Vec<String> {
    of(r, phase)
        .into_iter()
        .filter(|f| f.severity != Severity::Info)
        .map(|f| format!("{}: {}", f.title, f.detail))
        .collect()
}

fn text_of(r: &Report, phase: Phase, title: &str) -> String {
    let all = of(r, phase);
    all.iter()
        .find(|f| f.title == title)
        .unwrap_or_else(|| panic!("no \"{title}\" in {all:?}"))
        .detail
        .clone()
}

fn healthy_clicks(who: Clicker) {
    for mouse in fleet() {
        for seed in 1..=6 {
            let r = click_run(&mouse, who, Switch::Good, &ASKED, seed);
            let what = format!("{}, {}, seed {}", mouse.name, who.name, seed);
            assert_eq!(problems(&r, Phase::Clicks), [""; 0], "{what}");
            assert!(!r.untested.contains(&Phase::Clicks), "{what}");
            assert!(r.metrics.left_clicks >= 20, "{what}");
            assert!(r.metrics.right_clicks >= 10, "{what}");
        }
    }
}

// ── Healthy mice ───────────────────────────────────────────────────────

#[test]
fn healthy_switches_normal_and_light_hands() {
    healthy_clicks(CLICKERS[0]);
    healthy_clicks(CLICKERS[1]);
}

#[test]
fn healthy_switches_clicked_very_fast() {
    healthy_clicks(CLICKERS[2]);
}

#[test]
fn healthy_switches_deliberate_and_uneven_hands() {
    healthy_clicks(CLICKERS[3]);
    healthy_clicks(CLICKERS[5]);
}

#[test]
fn healthy_switches_slow_hand() {
    healthy_clicks(CLICKERS[4]);
}

#[test]
fn healthy_switches_very_uneven_hands() {
    // Hold times all over the place, but with no step between two groups:
    // some reach 2.5 times the quick ones without any switch sticking. In a
    // few clicks a gap can look like a step, now and then.
    for (who, percent) in [
        (clicker("unsteady", 110.0, 0.35, (200.0, 600.0)), 2),
        (clicker("slow, unsteady", 180.0, 0.35, (200.0, 600.0)), 4),
        (clicker("erratic", 150.0, 0.45, (200.0, 600.0)), 12),
    ] {
        let (mut runs, mut warned) = (0, 0);
        for mouse in fleet() {
            for seed in 1..=10 {
                let r = click_run(&mouse, who, Switch::Good, &ASKED, seed);
                assert_ne!(r.verdict, Verdict::Faulty);
                runs += 1;
                warned += usize::from(!problems(&r, Phase::Clicks).is_empty());
            }
        }
        assert!(
            warned * 100 <= runs * percent,
            "{}: {warned} of {runs}",
            who.name
        );
    }
}

#[test]
fn healthy_wheels_give_no_warning() {
    for mouse in fleet() {
        for who in TURNERS {
            for seed in 1..=4 {
                let r = scroll_run(&mouse, who, Encoder::Good, 12, seed);
                let what = format!("{}, {}, seed {}", mouse.name, who.name, seed);
                assert_eq!(problems(&r, Phase::Scroll), [""; 0], "{what}");
                assert!(!r.untested.contains(&Phase::Scroll), "{what}");
            }
        }
    }
}

#[test]
fn a_wheel_that_spins_freely_is_timed_and_gets_no_warning() {
    let mut seed = 0;
    for mouse in fleet() {
        for (secs, caught) in [(1.6, 9.0), (3.0, 9.0), (6.0, 9.0), (6.0, 1.5)] {
            seed += 1;
            let mut rng = rng_for(&mouse, seed);
            let what = format!("{}, {secs} s, caught after {caught} s", mouse.name);
            let (events, longest) = flicks(&mouse, secs, caught, 0.0, &mut rng);
            let wheel = page(&events);
            assert_eq!(wheel.verdict(), WheelVerdict::NoFaultFound, "{what}");
            assert_eq!((wheel.skips, wheel.lone), (0, 0), "{what}");
            // Under two seconds it may be brisk hands: only that is claimed
            let (kind, spin) = match wheel.free_spin() {
                FreeSpin::TurnsFreely(spin) => ("free", spin),
                FreeSpin::RunsOn(spin) => ("runs on", spin),
                other => panic!("{what}: {other:?}"),
            };
            let long = secs.min(caught) > 2.0;
            assert_eq!(kind, if long { "free" } else { "runs on" }, "{what}");
            let share = spin.secs / longest;
            assert!((0.8..1.06).contains(&share), "{what}: {spin:?} {longest}");

            // The same in the check-up
            let mut rng = rng_for(&mouse, seed);
            let r = run_with(config(&mouse), |phase, t0, _| match phase {
                Phase::Scroll => flicks(&mouse, secs, caught, t0, &mut rng).0,
                _ => Events::new(),
            });
            assert_eq!(problems(&r, Phase::Scroll), [""; 0], "{what}");
            assert!(!r.untested.contains(&Phase::Scroll), "{what}");
            assert!(r.not_covered_line().contains("free spinning of the wheel"));
        }
    }
}

#[test]
fn a_wheel_turned_by_hand_is_not_called_free() {
    for mouse in fleet() {
        for who in TURNERS {
            // The one flicked for a third of a second and stopped, too
            for seed in 1..=10 {
                let mut rng = rng_for(&mouse, seed);
                let wheel = page(&scroll(&mouse, who, Encoder::Good, 60, 0.0, &mut rng));
                let spin = wheel.free_spin();
                let what = format!("{}, {}, seed {seed}: {spin:?}", mouse.name, who.name);
                assert!(!matches!(spin, FreeSpin::TurnsFreely(_)), "{what}");
                assert!(spin.longest().is_none_or(|s| s.secs < 1.0), "{what}");
            }
        }
    }
}

/// Two fingers that take turns on a wheel with clicks: the next one pushes
/// before the last one lets go, a little slower each time, so that the wheel
/// never stands still between two strokes.
fn two_fingers(mouse: &Mouse, rng: &mut Rng) -> Events {
    let mut out = Events::new();
    let mut t = 0.7;
    for dir in [-1, 1, -1, 1] {
        // Middle and half length of each stroke (s), and its fastest pace
        let (mut strokes, mut end, mut tired) = (Vec::new(), 0.0, 1.0);
        for _ in 0..5 + (rng.unit() * 6.0) as usize {
            let half = rng.range(0.09, 0.14);
            strokes.push((end + half, half, tired * rng.range(6.0, 12.0) / half));
            end += 2.0 * half - rng.range(0.08, 0.10);
            tired *= 0.92;
        }
        let (mut turned, step) = (rng.unit(), 0.0005);
        for i in 0..((end + 0.2) / step) as usize {
            let now = i as f64 * step;
            let pushes = strokes.iter().map(|&(middle, half, pace)| {
                let off = ((now - middle) / half).abs().min(1.0);
                pace * (1.0 - off * off).powi(2)
            });
            let before = f64::floor(turned);
            turned += pushes.sum::<f64>() * step;
            if f64::floor(turned) > before {
                out.push((t + now, MouseEvent::Scroll { delta: dir }));
            }
        }
        t += end + rng.range(0.4, 0.7);
    }
    over_the_link(mouse, out, rng)
}

#[test]
fn two_fingers_taking_turns_are_not_called_free_spin() {
    let mut further = 0;
    for mouse in fleet() {
        for seed in 1..=40 {
            let spin = page(&two_fingers(&mouse, &mut rng_for(&mouse, seed))).free_spin();
            let what = format!("{}, seed {seed}: {spin:?}", mouse.name);
            assert!(!matches!(spin, FreeSpin::TurnsFreely(_)), "{what}");
            if let FreeSpin::RunsOn(_) = spin {
                further += 1;
                assert!(spin.text().contains("two fingers"), "{}", spin.text());
            }
        }
    }
    // It is told, or it would not have to say who else can do it
    assert!(further > 100, "{further}");
}

/// One notch in sixty comes out the wrong way round. That is told as skipping,
/// and the wheel, which turned on all the same, is timed to the end.
#[test]
fn an_encoder_that_misreads_does_not_shorten_the_spin() {
    for mouse in fleet() {
        let (mut shares, runs) = (0.0, 8);
        for seed in 1..=runs {
            let mut rng = rng_for(&mouse, seed);
            let (mut events, longest) = flicks(&mouse, 5.0, 9.0, 0.0, &mut rng);
            for (_, event) in &mut events {
                if let MouseEvent::Scroll { delta } = event {
                    if delta.abs() == 1 && rng.chance(1.0 / 60.0) {
                        *delta = -*delta;
                    }
                }
            }
            let wheel = page(&events);
            let spin = wheel.free_spin();
            let what = format!("{}, seed {seed}: {spin:?}", mouse.name);
            assert!(matches!(spin, FreeSpin::TurnsFreely(_)), "{what}");
            assert_eq!(wheel.verdict(), WheelVerdict::Skipping, "{what}");
            shares += spin.longest().unwrap().secs / longest;
        }
        let share = shares / runs as f64;
        assert!(share > 0.8, "{}: {share:.2} of the time", mouse.name);
    }
}

#[test]
fn a_healthy_wheel_springing_back_is_never_called_skipping() {
    for mouse in fleet() {
        for who in TURNERS {
            for seed in 1..=4 {
                let r = scroll_run(&mouse, who, Encoder::SpringsBack(0.5), 12, seed);
                assert_eq!(
                    problems(&r, Phase::Scroll),
                    [""; 0],
                    "{}, {}, seed {}",
                    mouse.name,
                    who.name,
                    seed
                );
            }
        }
    }
}

#[test]
fn whole_sessions_of_healthy_mice_stay_clean() {
    // Every step, with the movement the sim's own hands make
    for mouse in fleet() {
        let r = Session::healthy(&mouse, BRISK).run();
        for phase in [Phase::Clicks, Phase::Scroll] {
            assert_eq!(problems(&r, phase), [""; 0], "{}", mouse.name);
            assert!(!r.untested.contains(&phase), "{}", mouse.name);
        }
    }
}

// ── Switches with a fault ──────────────────────────────────────────────

#[test]
fn a_bouncing_switch_is_found_on_either_button() {
    let (mut runs, mut faulty) = (0, 0);
    for mouse in fleet() {
        for (button, other) in [(Left, Right), (Right, Left)] {
            for seed in 1..=3 {
                for fault in [
                    Switch::Bounces(button, 0.6),
                    Switch::LosesContact(button, 0.6),
                ] {
                    let r = click_run(&mouse, NORMAL, fault, &ASKED, seed);
                    let what = format!("{}, {:?}, seed {}", mouse.name, fault, seed);
                    let said = problems(&r, Phase::Clicks);
                    assert!(!said.is_empty(), "{what}");
                    let text = &said[0];
                    assert!(text.to_lowercase().contains("switch bounce"), "{text}");
                    runs += 1;
                    faulty += usize::from(r.verdict == Verdict::Faulty);
                    let count = |b: MouseButton| {
                        r.metrics
                            .buttons
                            .iter()
                            .find(|m| m.button == b.name())
                            .map(|m| (m.clicks, m.bounces))
                            .unwrap()
                    };
                    assert_eq!(count(other).1, 0, "{what}");
                    assert!(text.contains(&format!("{} ", button.name())), "{text}");
                    assert!(!text.contains(&format!(": {} ", other.name())), "{text}");
                    // The extra presses are not clicks: what was asked for
                    // is what was counted
                    // (a very long click cut in half may pass for two)
                    assert!((20..=23).contains(&r.metrics.left_clicks), "{what}");
                    assert!((10..=12).contains(&r.metrics.right_clicks), "{what}");
                }
            }
        }
    }
    // Ten clicks of the right button now and then hold too few bounces for
    // more than a warning
    assert!(faulty * 100 >= runs * 95, "{faulty} of {runs}");
}

#[test]
fn a_switch_releasing_late_is_found_on_either_button() {
    for mouse in fleet() {
        for button in [Left, Right] {
            let plan = [(Left, 22), (Right, 22)];
            let mut found = 0;
            for seed in 1..=5 {
                let fault = Switch::ReleasesLate(button, 0.35, 300.0);
                let r = click_run(&mouse, NORMAL, fault, &plan, seed);
                let said = problems(&r, Phase::Clicks);
                for text in &said {
                    assert!(text.contains(button.name()), "{}: {text}", mouse.name);
                }
                found += usize::from(!said.is_empty());
            }
            // A right button that did it once in its ten clicks is not
            // told from one long click
            assert!(found >= 4, "{} {:?}: {found} of 5", mouse.name, button);
        }
    }
}

#[test]
fn a_switch_releasing_late_by_varying_times_is_found() {
    // The last ones leave holds of every length and no step between them
    let uneven = CLICKERS[5];
    let sticky = [
        (NORMAL, (150.0, 300.0), 0.35),
        (NORMAL, (200.0, 500.0), 0.35),
        (uneven, (50.0, 1000.0), 0.35),
        (uneven, (50.0, 1000.0), 0.5),
    ];
    let mut runs = 0;
    let mut found = [0; 4];
    for mouse in fleet() {
        for seed in 1..=6 {
            runs += 1;
            for ((who, ms, share), found) in sticky.into_iter().zip(&mut found) {
                let mut rng = rng_for(&mouse, seed);
                let plan = [(Left, 22), (Right, 11)];
                let mut events = clicks(&mouse, who, Switch::Good, &plan, 0.0, &mut rng);
                // Everything after a late release comes that much later
                let mut late = 0.0;
                for (t, event) in &mut events {
                    if matches!(event, MouseEvent::ButtonRelease(Left)) && rng.chance(share) {
                        late += rng.range(ms.0, ms.1) / 1000.0;
                    }
                    *t += late;
                }
                let r = run_with(config(&mouse), |phase, t0, _| match phase {
                    Phase::Clicks => events.iter().map(|(t, e)| (t0 + t, e.clone())).collect(),
                    _ => Events::new(),
                });
                *found += usize::from(!problems(&r, Phase::Clicks).is_empty());
            }
        }
    }
    assert!(
        found.iter().all(|n| n * 100 >= runs * 95),
        "{found:?} of {runs}"
    );
}

#[test]
fn a_button_that_loses_clicks_says_what_was_asked_for() {
    let mouse = Mouse::usb("wired", 1600.0, 1000.0);
    for seed in 1..=10 {
        let fault = Switch::LosesClicks(Left, 0.4);
        let plan = [(Left, 22), (Right, 11)];
        let r = click_run(&mouse, NORMAL, fault, &plan, seed);
        let left = r.metrics.left_clicks;
        assert!(left < 20);
        assert_eq!(problems(&r, Phase::Clicks), [""; 0]);
        if left >= 10 {
            let text = text_of(&r, Phase::Clicks, "Clicks recorded");
            let said = format!("asked for 20 left clicks and {left} were registered");
            assert!(text.contains(&said), "{text}");
        } else {
            assert!(r.untested.contains(&Phase::Clicks));
        }
    }
}

#[test]
fn a_dead_button_leaves_the_verdict_open() {
    for mouse in fleet() {
        for (button, title) in [
            (Left, "No left clicks registered"),
            (Right, "No right clicks registered"),
        ] {
            let fault = Switch::LosesClicks(button, 1.0);
            let r = click_run(&mouse, NORMAL, fault, &ASKED, 1);
            assert!(r.untested.contains(&Phase::Clicks), "{}", mouse.name);
            let text = text_of(&r, Phase::Clicks, title);
            assert!(text.contains("it may be dead"), "{text}");
            assert_eq!(r.verdict, Verdict::Inconclusive);
        }
    }
}

#[test]
fn the_other_buttons_are_judged_too() {
    let plan = [
        (Left, 20),
        (Middle, 8),
        (Side, 8),
        (MouseButton::Other(7), 8),
    ];
    let plan: Vec<_> = plan.into_iter().chain([(Right, 11)]).collect();
    let mouse = Mouse::usb("wired", 1600.0, 1000.0);
    for seed in 1..=5 {
        let r = click_run(&mouse, NORMAL, Switch::Good, &plan, seed);
        assert_eq!(problems(&r, Phase::Clicks), [""; 0]);
        assert_eq!(r.metrics.other_clicks, 24);
        for button in [Middle, Side, MouseButton::Other(7)] {
            let fault = Switch::Bounces(button, 0.7);
            let r = click_run(&mouse, NORMAL, fault, &plan, seed);
            let said = problems(&r, Phase::Clicks);
            assert_eq!(said.len(), 1, "{button:?}, seed {seed}: {said:?}");
            assert!(said[0].contains(button.name()), "{said:?}");
        }
    }
}

// ── Wheels with a fault ────────────────────────────────────────────────

#[test]
fn a_skipping_wheel_is_found() {
    for mouse in fleet() {
        for seed in 1..=4 {
            let r = scroll_run(&mouse, STEADY, Encoder::Skips(0.4), 14, seed);
            let said = problems(&r, Phase::Scroll);
            assert_eq!(said.len(), 1, "{}, seed {}", mouse.name, seed);

            // Turned a click at a time it looks like a wheel springing back
            let r = scroll_run(&mouse, SLOW, Encoder::Skips(0.5), 14, seed);
            assert!(
                !problems(&r, Phase::Scroll).is_empty() || r.untested.contains(&Phase::Scroll),
                "{}, slow, seed {}: {:?}",
                mouse.name,
                seed,
                of(&r, Phase::Scroll)
            );
        }
    }
}

#[test]
fn a_wheel_misreading_notches_at_a_slow_pace_is_not_passed_over() {
    // One wrong notch in six, 130-230 ms apart: never within 60 ms
    let (mut runs, mut found, mut silent) = (0, 0, 0);
    for mouse in fleet() {
        for seed in 1..=6 {
            let r = scroll_run(&mouse, SLOW, Encoder::Misreads(0.17), 18, seed);
            let said = problems(&r, Phase::Scroll);
            // A finger could have done it: a re-test, not a fault
            assert_ne!(r.verdict, Verdict::Faulty, "{said:?}");
            runs += 1;
            if !said.is_empty() {
                assert!(said[0].starts_with("Possible scroll wheel skip"));
                assert!(said[0].contains("came alone, the wrong way"), "{said:?}");
                found += 1;
            } else if r.metrics.scroll_direction_changes >= 6 {
                // Misread too close together to stand alone: still told
                let text = text_of(&r, Phase::Scroll, "Scroll wheel recorded");
                assert!(text.contains("The direction changed"), "{text}");
            } else {
                silent += 1;
            }
        }
    }
    assert!(found * 3 >= runs * 2, "{found} of {runs}");
    assert!(silent * 10 <= runs, "{silent} of {runs}");
}

#[test]
fn lost_notches_and_a_dead_direction_are_said() {
    for mouse in fleet() {
        for seed in 1..=3 {
            let r = scroll_run(&mouse, STEADY, Encoder::Loses(0.45), 12, seed);
            assert_eq!(problems(&r, Phase::Scroll), [""; 0]);
            let (up, down) = (r.metrics.scroll_up, r.metrics.scroll_down);
            if up.min(down) < 5 {
                assert!(r.untested.contains(&Phase::Scroll));
            } else if up.min(down) < 10 {
                let text = text_of(&r, Phase::Scroll, "Scroll wheel recorded");
                assert!(text.contains("it is losing notches"), "{text}");
            }
        }
        let r = scroll_run(&mouse, STEADY, Encoder::DeadUp, 12, 1);
        assert!(r.untested.contains(&Phase::Scroll));
        let text = text_of(&r, Phase::Scroll, "Wheel only registered one direction");
        assert!(text.contains("none up"), "{text}");
    }
}
