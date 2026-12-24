//! Report rate, stutters, freezes and clipping over every kind of mouse:
//! a healthy one raises no alarm however the hand moves, a faulty link is
//! found or honestly left open, and the rate shown is the one that arrives.

#[path = "support/sim.rs"]
mod sim;

use mouse_testkit::analysis::diagnostics::{Config, Finding, Phase, Report, Severity, Verdict};
use mouse_testkit::analysis::polling::{window_reading, Shortfall};
use mouse_testkit::analysis::stutter::{StutterDetector, StutterRating};
use sim::*;
use std::f64::consts::TAU;

const STEP_SECS: f64 = 12.0;

/// One movement as Auto Diagnostics and the Stutter page judge it.
struct Judged {
    auto: Report,
    page: StutterDetector,
}

/// `motion` is timed from the start of the movement; the rest of the run is
/// that of a healthy mouse.
fn judge(mouse: &Mouse, dpi_known: bool, motion: &[Motion]) -> Judged {
    judge_page_for(mouse, dpi_known, motion, STEP_SECS)
}

/// The same for steady movement, of which a few seconds at 1-8 kHz tell the
/// Stutter page as much as the whole.
fn judge_steady(mouse: &Mouse, dpi_known: bool, motion: &[Motion]) -> Judged {
    let secs = match mouse.link.rate_hz() {
        hz if hz >= 4000.0 => 3.5,
        hz if hz >= 1000.0 => 6.0,
        _ => STEP_SECS,
    };
    judge_page_for(mouse, dpi_known, motion, secs)
}

/// 4 kHz and up: tens of thousands of reports a run.
fn is_fast(mouse: &Mouse) -> bool {
    mouse.link.rate_hz() >= 4000.0
}

fn judge_page_for(mouse: &Mouse, dpi_known: bool, motion: &[Motion], page_secs: f64) -> Judged {
    let healthy = Session::healthy(mouse, BRISK);
    let dpi = dpi_known.then_some(mouse.dpi);
    let cfg = Config {
        dpi,
        ..Config::default()
    };
    let mut rng = Rng(3);
    let auto = run_with(cfg, |phase, t0, secs| match phase {
        Phase::Movement => moves(
            motion
                .iter()
                .map(|m| Motion { t: t0 + m.t, ..*m })
                .collect(),
        ),
        _ => healthy.step(phase, t0, secs, &mut rng),
    });
    let mut page = StutterDetector::default();
    page.set_dpi(dpi);
    for m in motion.iter().take_while(|m| m.t < page_secs) {
        page.feed(m.t, m.dx, m.dy);
    }
    Judged { auto, page }
}

impl Judged {
    fn movement(&self) -> Vec<String> {
        self.auto
            .findings
            .iter()
            .filter(|f| f.phase == Phase::Movement)
            .map(|f| format!("{:?} {}: {}", f.severity, f.title, f.detail))
            .collect()
    }

    fn alarmed(&self) -> bool {
        self.auto
            .findings
            .iter()
            .any(|f| f.phase == Phase::Movement && f.severity != Severity::Info)
    }

    fn found(&self, title: &str) -> Option<&str> {
        self.auto
            .findings
            .iter()
            .find(|f| f.phase == Phase::Movement && f.title.contains(title))
            .map(|f| f.detail.as_str())
    }

    /// Neither front-end says or hints that the mouse is at fault.
    fn is_clean(&self) -> bool {
        let fault = |f: &Finding| f.phase == Phase::Movement && f.severity != Severity::Info;
        !self.auto.findings.iter().any(fault)
            && !matches!(
                self.page.rating(),
                StutterRating::Fair | StutterRating::Lossy | StutterRating::Poor
            )
    }

    fn told(&self) -> String {
        format!(
            "{} {:#?}, page {:?}, {} freezes, {} abrupt, {:.2}% lost, {} stutters, notes {:#?}",
            self.auto.verdict.label(),
            self.movement(),
            self.page.rating(),
            self.page.freezes(),
            self.page.abrupt_stops(),
            self.page.lost_percent(),
            self.page.recent_stutters().count(),
            self.page.notes()
        )
    }
}

fn mouse(name: &str) -> Mouse {
    fleet()
        .into_iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("no mouse named {}", name))
}

fn healthy(mouse: &Mouse, path: &dyn Fn(f64) -> (f64, f64), rng: &mut Rng) -> Vec<Motion> {
    reports(mouse, 0.0, STEP_SECS, path, &always_up, rng)
}

fn report_all(wrong: Vec<String>) {
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n\n")
    );
}

// ── Hands ──────────────────────────────────────────────────────────────

/// Side to side, `mm` each way in `secs`, `dwell` s at the ends.
fn side_to_side(mm: f64, secs: f64, dwell: f64) -> impl Fn(f64) -> (f64, f64) {
    move |t| {
        let cycle = secs + dwell;
        let n = (t / cycle).floor();
        let s = min_jerk((t - n * cycle) / secs) * mm;
        let back = n as i64 % 2 == 1;
        let x = if back { mm - s } else { s };
        (x, 4.0 * (TAU * 0.21 * t).sin())
    }
}

/// Circles of a hand that stops: `every` s of movement, a brake of `ramp` s
/// at constant deceleration, `rest` s still, and off again as fast.
fn stopping(hand: Hand, every: f64, ramp: f64, rest: f64) -> impl Fn(f64) -> (f64, f64) {
    let cycle = every + 2.0 * ramp + rest;
    let circle = hand.circles();
    move |t| {
        let (n, f) = ((t / cycle).floor(), t % cycle);
        let brake = (f - every).clamp(0.0, ramp);
        let start = (f - every - ramp - rest).clamp(0.0, ramp);
        let moved =
            f.min(every) + brake - brake * brake / (2.0 * ramp) + start * start / (2.0 * ramp);
        circle(0.5 + n * (every + ramp) + moved)
    }
}

/// Strokes that run into something: up to `v` m/s at 40 m/s2, `cruise` s of
/// that, stopped dead, `rest` s still, and back.
fn bumping(v: f64, cruise: f64, rest: f64) -> impl Fn(f64) -> (f64, f64) {
    let ramp = v / 40.0;
    let along =
        move |t: f64| 1000.0 * v * (t.min(ramp).powi(2) / (2.0 * ramp) + (t - ramp).max(0.0));
    let cycle = ramp + cruise + rest;
    move |t| {
        let n = (t / cycle).floor();
        let x = along((t - n * cycle).min(ramp + cruise));
        let back = n as i64 % 2 == 1;
        (if back { along(ramp + cruise) - x } else { x }, 0.0)
    }
}

/// Speed along the circle in m/s.
fn speed(hand: Hand) -> f64 {
    TAU * hand.radius_mm * hand.turns_per_s / 1000.0
}

/// The sensor of a battery mouse after 0.25 s of rest: it looks at the desk
/// only every `every` s until it sees movement, so the first report of a new
/// movement holds what happened since the last look.
fn dozing(motion: Vec<Motion>, every: f64, rng: &mut Rng) -> Vec<Motion> {
    let mut out: Vec<Motion> = Vec::new();
    let (mut last, mut wakes) = (0.0, 0.0);
    let mut held = (0, 0);
    for m in motion {
        if m.t - last > 0.25 {
            wakes = m.t + rng.unit() * every;
        }
        last = m.t;
        held = (held.0 + m.dx, held.1 + m.dy);
        if m.t >= wakes {
            out.push(Motion {
                t: m.t,
                dx: held.0,
                dy: held.1,
            });
            held = (0, 0);
        }
    }
    out
}

// ── Links ──────────────────────────────────────────────────────────────

/// Down for `ms` every `every_s`, from 0.7 s.
fn outages(every_s: f64, ms: f64, how: LinkState) -> impl Fn(f64) -> LinkState {
    move |t| {
        if t > 0.7 && (t - 0.7) % every_s < ms / 1000.0 {
            how
        } else {
            LinkState::Up
        }
    }
}

/// An outage that ends with the report made when it began, still waiting in
/// the mouse, and the rest of the movement one poll later.
fn stale_first(motion: Vec<Motion>, period_s: f64, link: &dyn Fn(f64) -> LinkState) -> Vec<Motion> {
    let mut out: Vec<Motion> = Vec::new();
    let mut held: Vec<Motion> = Vec::new();
    let mut motion = motion.into_iter();
    while let Some(m) = motion.next() {
        if link(m.t) != LinkState::Up {
            held.push(m);
            continue;
        }
        if held.is_empty() {
            out.push(m);
            continue;
        }
        let first = held[0];
        out.push(Motion { t: m.t, ..first });
        let mut rest = Motion {
            t: m.t + period_s,
            ..m
        };
        for h in &held[1..] {
            rest.dx += h.dx;
            rest.dy += h.dy;
        }
        // The next poll's own report goes out with it
        if let Some(next) = motion.next() {
            rest.dx += next.dx;
            rest.dy += next.dy;
        }
        out.push(rest);
        held.clear();
    }
    out
}

/// Read by a busy computer: `late_us` after the report came on average, and
/// all that came in the meantime right behind each other.
fn read_late(motion: &[Motion], late_us: f64, rng: &mut Rng) -> Vec<Motion> {
    let mut free = f64::MIN;
    let read = |m: &Motion| {
        let late = -late_us * 1e-6 * rng.unit().max(1e-9).ln();
        let t = if m.t > free { m.t + late } else { free };
        free = t + 4e-6;
        Motion { t, ..*m }
    };
    motion.iter().map(read).collect()
}

/// Handed over by the computer once every `ms`.
fn handed_over(motion: &[Motion], ms: f64) -> Vec<Motion> {
    let mut free = f64::MIN;
    let hand_over = |m: &Motion| {
        let t = ((m.t * 1000.0 / ms).ceil() * ms / 1000.0).max(free);
        free = t + 4e-6;
        Motion { t, ..*m }
    };
    motion.iter().map(hand_over).collect()
}

// ── Healthy mice ───────────────────────────────────────────────────────

/// No alarm, and the rate shown is the one that arrives.
fn fleet_is_right_with(hand: Hand, seeds: [u64; 2]) {
    let mut wrong = Vec::new();
    for m in fleet() {
        for &seed in &seeds[..if m.link.rate_hz() > 500.0 { 1 } else { 2 }] {
            let mut rng = Rng(seed);
            let motion = healthy(&m, &hand.circles(), &mut rng);
            let j = judge_steady(&m, seed % 2 == 0, &motion);
            let clean = j.is_clean()
                && j.page.freezes() == 0
                && j.auto.movement_freezes().unwrap_or(0) == 0
                && j.page.abrupt_stops() == 0;
            let real = arriving(&m, &motion);
            let metrics = &j.auto.metrics;
            let auto = metrics.delivered_hz.or(metrics.polling_hz).map(f64::from);
            let page = j.page.delivered().avg_hz().or(j.page.polling_hz());
            let right = |hz: Option<f64>| match hz {
                Some(hz) => (hz / real - 1.0).abs() < 0.1,
                // Under two counts a poll there is nothing to time
                None => m.counts(speed(hand) * 1000.0) < 2.0 * m.link.rate_hz(),
            };
            if !clean || !right(auto) || !right(page) {
                wrong.push(format!(
                    "{} seed {}, {:.0} arrive: {}",
                    m.name,
                    seed,
                    real,
                    j.told()
                ));
            }
        }
    }
    report_all(wrong);
}

#[test]
fn healthy_mice_are_judged_right_in_gentle_circles() {
    fleet_is_right_with(GENTLE, [1, 2]);
}

#[test]
fn healthy_mice_are_judged_right_in_brisk_circles() {
    fleet_is_right_with(BRISK, [3, 4]);
}

#[test]
fn healthy_mice_are_judged_right_in_vigorous_circles() {
    fleet_is_right_with(VIGOROUS, [5, 6]);
}

#[test]
fn healthy_mice_are_clean_side_to_side() {
    let mut wrong = Vec::new();
    for (i, m) in fleet().into_iter().enumerate() {
        let (secs, dwell) = [(0.3, 0.0), (0.22, 0.12), (0.35, 0.3)][i % 3];
        let mut rng = Rng(20 + i as u64);
        let motion = healthy(&m, &side_to_side(140.0, secs, dwell), &mut rng);
        let j = judge_steady(&m, i % 2 == 0, &motion);
        if !j.is_clean() || j.page.freezes() > 0 {
            wrong.push(format!("{}: {}", m.name, j.told()));
        }
    }
    report_all(wrong);
}

/// A hand that stops as hard as hands can, on every kind of mouse: stops,
/// not freezes. Where the two look alike the run may say so, no more.
fn hard_stops_with(hand: Hand, dpi_known: bool) {
    let mut wrong = Vec::new();
    for (i, m) in fleet().into_iter().enumerate() {
        for (k, &accel) in [5.0, 12.0, 30.0].iter().enumerate() {
            if k == i % 3 || is_fast(&m) && k != (i + 1) % 3 {
                continue;
            }
            let ramp = (speed(hand) / accel).clamp(0.015, 0.08);
            let rest = [0.15, 0.4, 0.8][(i + k) % 3];
            let mut rng = Rng((40 + i * 3 + k) as u64);
            let motion = healthy(&m, &stopping(hand, 0.9, ramp, rest), &mut rng);
            let j = judge_steady(&m, dpi_known, &motion);
            let stops = j.auto.metrics.movement_gaps;
            if !j.is_clean() || stops < 4 {
                wrong.push(format!(
                    "{} {} m/s2, brake {:.0} ms, rest {} s: {}",
                    m.name,
                    accel,
                    ramp * 1000.0,
                    rest,
                    j.told()
                ));
            }
        }
    }
    report_all(wrong);
}

#[test]
fn gentle_hands_that_stop_hard_are_not_faults() {
    hard_stops_with(GENTLE, true);
}

#[test]
fn brisk_hands_that_stop_hard_are_not_faults() {
    hard_stops_with(BRISK, false);
}

/// Braked as hard as a hand can, flicked, and run into something: with the
/// DPI known, set up to twice too low, or not known at all.
#[test]
fn hands_that_brake_flick_and_bump_are_not_faults() {
    let mut wrong = Vec::new();
    for (i, hz) in [125.0, 500.0, 1000.0, 2000.0, 8000.0]
        .into_iter()
        .enumerate()
    {
        for (k, dpi) in [400.0, 1600.0, 26000.0].into_iter().enumerate() {
            let m = Mouse::usb("wired", dpi, hz);
            let mut rng = Rng((90 + i * 3 + k) as u64);
            let flick = |t| (side_to_side(60.0, 0.1, 0.2)(t).0, 0.0);
            let brake = stopping(VIGOROUS, 0.35, speed(VIGOROUS) / 50.0, 0.15);
            let hands: [(&str, Vec<Motion>); 3] = [
                ("brakes", healthy(&m, &brake, &mut rng)),
                ("flicks", healthy(&m, &flick, &mut rng)),
                ("bumps", healthy(&m, &bumping(1.2, 0.2, 0.15), &mut rng)),
            ];
            for (h, (hand, motion)) in hands.iter().enumerate() {
                let told = [Some(1.0), Some(0.5), None][(i + k + h) % 3];
                let set = Mouse {
                    dpi: dpi * told.unwrap_or(1.0),
                    ..m.clone()
                };
                let j = judge_steady(&set, told.is_some(), motion);
                let seen = j.auto.metrics.movement_gaps;
                if !j.is_clean() || j.page.freezes() > 0 || seen < 10 {
                    wrong.push(format!(
                        "{} Hz, {} DPI, told {:?}, {}, {} stops: {}",
                        hz,
                        dpi,
                        told,
                        hand,
                        seen,
                        j.told()
                    ));
                }
            }
        }
    }
    report_all(wrong);
}

/// A finger strikes a ball and stops it again within milliseconds, harder
/// than a hand could a mouse.
#[test]
fn a_trackball_struck_and_stopped_is_not_a_fault() {
    let mut wrong = Vec::new();
    for hz in [250.0, 1000.0, 4000.0] {
        let m = Mouse::usb("trackball", 800.0, hz);
        for seed in 0..4 {
            // 0.7 m/s after 3 ms, and still again after 4 ms
            let (up, roll, down, rest) = (0.003, 0.3, 0.004, 0.2);
            let cycle = up + roll + down + rest;
            let ball = move |t: f64| {
                let n = (t / cycle).floor();
                let f = t - n * cycle;
                let slowing = (f - up - roll).clamp(0.0, down);
                let rolled = |f: f64| {
                    f.min(up).powi(2) / (2.0 * up) + (f - up).clamp(0.0, roll + down)
                        - slowing * slowing / (2.0 * down)
                };
                let whole = up / 2.0 + roll + down / 2.0;
                (700.0 * (n * whole + rolled(f)), 0.0)
            };
            let motion = reports(&m, 0.0, STEP_SECS, &ball, &always_up, &mut Rng(seed));
            let cfg = Config {
                dpi: Some(m.dpi),
                include_lift: false,
                ..Config::default()
            };
            let auto = run_with(cfg, |phase, t0, _| match phase {
                Phase::Movement => moves(
                    motion
                        .iter()
                        .map(|m| Motion { t: t0 + m.t, ..*m })
                        .collect(),
                ),
                _ => Vec::new(),
            });
            let blamed = |f: &&Finding| {
                f.phase == Phase::Movement
                    && (f.severity != Severity::Info || f.title.contains("freeze"))
            };
            let misled = |f: &&Finding| f.detail.contains("lifted the mouse");
            let found = auto.findings.iter();
            for f in found.filter(|f| blamed(f) || misled(f)) {
                wrong.push(format!("{} Hz: {}: {}", hz, f.title, f.detail));
            }
            assert!(auto.metrics.movement_gaps > 10);
        }
    }
    report_all(wrong);
}

#[test]
fn a_sensor_that_dozes_between_movements_is_not_a_fault() {
    let mut wrong = Vec::new();
    let battery = [
        "receiver, 125 Hz, 12-bit",
        "receiver, 250 Hz",
        "receiver, 500 Hz",
        "wireless gaming, 1 kHz, 1600 DPI",
        "Bluetooth, 7.5 ms",
        "Bluetooth, 11.25 ms",
        "Bluetooth, 15 ms, two a time",
    ];
    for (i, name) in battery.into_iter().enumerate() {
        let m = mouse(name);
        for (k, every) in [0.02, 0.05, 0.1].into_iter().enumerate() {
            for (hand, ramp, rest) in [(GENTLE, 0.05, 0.6), (BRISK, 0.03, 0.8), (BRISK, 0.05, 1.6)]
            {
                let mut rng = Rng((80 + i * 3 + k) as u64);
                let motion = healthy(&m, &stopping(hand, 1.3, ramp, rest), &mut rng);
                let motion = dozing(motion, every, &mut rng);
                let j = judge(&m, (i + k) % 2 == 0, &motion);
                if !j.is_clean() {
                    wrong.push(format!(
                        "{} looks every {} s, {} hand, rest {}: {}",
                        name,
                        every,
                        hand.name,
                        rest,
                        j.told()
                    ));
                }
            }
        }
    }
    report_all(wrong);
}

#[test]
fn one_late_report_is_not_a_fault() {
    let mut wrong = Vec::new();
    for name in [
        "receiver, 125 Hz, 12-bit",
        "wired, 500 Hz",
        "wired gaming, 1 kHz, 1600 DPI",
        "wired gaming, 8 kHz, 3200 DPI",
    ] {
        let m = mouse(name);
        let late = |t: f64| match t {
            t if (3.0..3.012).contains(&t) => LinkState::Holds,
            _ => LinkState::Up,
        };
        let mut rng = Rng(7);
        let motion = reports(&m, 0.0, STEP_SECS, &BRISK.circles(), &late, &mut rng);
        let j = judge(&m, true, &motion);
        if !j.is_clean() || j.auto.verdict != Verdict::Healthy {
            wrong.push(format!("{}: {}", name, j.told()));
        }
    }
    report_all(wrong);
}

/// However late in the step it comes, a report that is late leaves the rest
/// of the movement to be judged.
#[test]
fn one_late_report_does_not_hide_the_movement() {
    let mut wrong = Vec::new();
    for hz in [1000.0, 4000.0] {
        let m = Mouse::receiver("wireless", 1600.0, hz, 0.0);
        for (at, ms) in [(5.0, 20.0), (8.5, 20.0), (9.5, 20.0), (9.5, 1.5)] {
            let link = |t: f64| match (at..at + ms / 1000.0).contains(&t) {
                true => LinkState::Holds,
                false => LinkState::Up,
            };
            let motion = reports(&m, 0.0, STEP_SECS, &BRISK.circles(), &link, &mut Rng(8));
            let j = judge_steady(&m, true, &motion);
            let judged = j.auto.metrics.move_intervals as f64;
            if !j.is_clean() || j.auto.verdict != Verdict::Healthy || judged < 9.5 * hz {
                wrong.push(format!(
                    "{} Hz, {} ms at {} s, {} judged: {}",
                    hz,
                    ms,
                    at,
                    judged,
                    j.told()
                ));
            }
        }
    }
    report_all(wrong);
}

// ── The rate that is shown ─────────────────────────────────────────────

/// Reports, or deliveries of a Bluetooth mouse, a second in the stream.
fn arriving(mouse: &Mouse, motion: &[Motion]) -> f64 {
    let bluetooth = matches!(mouse.link, Link::Bluetooth { .. });
    let apart = motion
        .windows(2)
        .filter(|w| !bluetooth || w[1].t - w[0].t > 0.0015);
    apart.count() as f64 / (motion.last().unwrap().t - motion[0].t)
}

#[test]
fn a_slower_clock_in_the_mouse_is_not_a_fault() {
    let mut wrong = Vec::new();
    for (port, own) in [
        (125.0, 100.0),
        (500.0, 400.0),
        (1000.0, 600.0),
        (1000.0, 750.0),
        (1000.0, 850.0),
        (2000.0, 1500.0),
        (4000.0, 3000.0),
    ] {
        let m = Mouse::usb("own pace", 3200.0, port).sensor(own);
        let mut rng = Rng(port as u64 + own as u64);
        let motion = healthy(&m, &BRISK.circles(), &mut rng);
        let j = judge(&m, true, &motion);
        let shown = j.auto.metrics.delivered_hz.unwrap_or(0);
        if !j.is_clean()
            || (f64::from(shown) / own - 1.0).abs() > 0.05
            || j.found("own pace").is_none()
            || j.auto.verdict != Verdict::Healthy
        {
            wrong.push(format!("{} on {}: {} {}", own, port, shown, j.told()));
        }
    }
    report_all(wrong);
}

/// Its reports are no less steady when a busy computer reads them late.
#[test]
fn a_slower_clock_read_late_loses_no_reports() {
    let mut wrong = Vec::new();
    for (port, ratio, late_us, noise_us) in [
        (8000.0, 0.7, 40.0, 15.0),
        (8000.0, 0.8, 200.0, 15.0),
        (4000.0, 0.7, 0.0, 80.0),
        (4000.0, 0.75, 0.0, 120.0),
        (4000.0, 0.7, 200.0, 15.0),
        (2000.0, 0.7, 0.0, 180.0),
    ] {
        let m = Mouse::usb("own pace", 3200.0, port).sensor(port * ratio);
        let m = m.noise_us(noise_us);
        let mut rng = Rng(5);
        let mut motion = healthy(&m, &BRISK.circles(), &mut rng);
        if late_us > 0.0 {
            motion = read_late(&motion, late_us, &mut rng);
        }
        let j = judge_steady(&m, true, &motion);
        let only = |text: &str| text.contains("Only about");
        if !j.is_clean()
            || j.auto.verdict != Verdict::Healthy
            || j.movement().iter().any(|text| only(text))
            || j.page.notes().iter().any(|(note, _)| only(note))
        {
            wrong.push(format!(
                "{} Hz x {}, {} us late, noise {}: {}",
                port,
                ratio,
                late_us,
                noise_us,
                j.told()
            ));
        }
    }
    report_all(wrong);
}

/// A pace below what any USB mouse should have is told as slow, with what to
/// do, never as "not a fault" next to a warning.
#[test]
fn a_very_slow_pace_is_not_called_fine() {
    for (m, slow) in [
        (Mouse::usb("USB", 1600.0, 125.0).sensor(56.0), true),
        (Mouse::usb("USB", 1600.0, 125.0).sensor(68.0), true),
        (Mouse::usb("USB", 1600.0, 250.0).sensor(200.0), false),
        (Mouse::bluetooth("Bluetooth", 1600.0, 7.5, 50.0), true),
        (Mouse::bluetooth("Bluetooth", 1600.0, 7.5, 80.0), false),
    ] {
        let j = judge(&m, true, &healthy(&m, &BRISK.circles(), &mut Rng(5)));
        let page = j.page.notes().into_iter().map(|(note, _)| note);
        let paces = page.chain(j.movement()).filter(|t| t.contains("this pace"));
        let paces: Vec<String> = paces.collect();
        assert_eq!(paces.len(), 2, "{}", j.told());
        for text in &paces {
            assert_eq!(text.contains("it is slow: charge"), slow, "{}", text);
            assert_eq!(text.contains("not a fault"), !slow, "{}", text);
        }
    }
}

#[test]
fn lost_reports_are_told_apart_from_a_slower_clock() {
    let mut wrong = Vec::new();
    for hz in [250.0, 1000.0, 4000.0, 8000.0] {
        for miss in [0.3, 0.45] {
            let m = Mouse::receiver("lossy", 6400.0, hz, miss);
            let mut rng = Rng(hz as u64);
            let motion = healthy(&m, &BRISK.circles(), &mut rng);
            let j = judge(&m, true, &motion);
            let shortfall = j.page.delivered().shortfall();
            if !j.alarmed()
                || j.found("own pace").is_some()
                || !matches!(shortfall, Shortfall::Loss { .. })
            {
                wrong.push(format!("{} Hz, {} lost: {}", hz, miss, j.told()));
            }
        }
    }
    report_all(wrong);
}

/// A clock a tenth slow, and a Bluetooth mouse whose reports and connection
/// events drift past each other, skip a poll now and then.
#[test]
fn a_poll_skipped_now_and_then_is_not_an_unsteady_rate() {
    let mut mice = Vec::new();
    for port in [125.0, 500.0, 1000.0] {
        for slower in [0.9, 0.905, 0.908] {
            let m = Mouse::usb("own clock", 1600.0, port).sensor(slower * port);
            mice.push((format!("{} Hz x {}", port, slower), m));
        }
    }
    for (interval_ms, sample_hz) in [(7.5, 125.0), (8.75, 107.0), (10.0, 90.9)] {
        for miss in [0.0, 0.005, 0.02] {
            let link = Link::Bluetooth {
                interval_ms,
                sample_hz,
                miss,
            };
            let m = Mouse::bluetooth("Bluetooth", 1000.0, interval_ms, sample_hz);
            mice.push((format!("{:?}", link), Mouse { link, ..m }));
        }
    }
    let mut wrong = Vec::new();
    for (name, m) in &mice {
        for seed in 0..3 {
            let motion = healthy(m, &BRISK.circles(), &mut Rng(seed * 101 + 7));
            let j = judge(m, true, &motion);
            if !j.is_clean() || j.auto.verdict != Verdict::Healthy {
                wrong.push(format!("{}: {}", name, j.told()));
            }
        }
    }
    report_all(wrong);

    // One report in eight lost is as unsteady, and is no clock
    let m = Mouse::receiver("lossy", 1600.0, 1000.0, 0.12);
    let j = judge(&m, true, &healthy(&m, &BRISK.circles(), &mut Rng(7)));
    assert!(
        j.found("Unstable polling interval").is_some(),
        "{}",
        j.told()
    );
}

/// Every report arrives, but a busy computer stamps several at once.
#[test]
fn reports_stamped_together_are_not_lost() {
    let mut wrong = Vec::new();
    for hz in [2000.0, 4000.0, 8000.0] {
        let m = Mouse::usb("wired", 1600.0, hz);
        let mut rng = Rng(5);
        let motion = healthy(&m, &BRISK.circles(), &mut rng);
        let mut stamped = vec![
            ("read 200 us late", read_late(&motion, 200.0, &mut rng)),
            ("two at a time", handed_over(&motion, 2000.0 / hz)),
        ];
        if hz == 8000.0 {
            stamped.push(("four at a time", handed_over(&motion, 0.5)));
        }
        for (how, motion) in &stamped {
            let j = judge_steady(&m, true, motion);
            let rate = j.found("Polling rate measured").unwrap_or("");
            if !j.is_clean()
                || j.auto.metrics.polling_nominal_hz != Some(hz as u32)
                || !rate.contains("is running at")
                || j.found("do not arrive").is_some()
                || j.found("own pace").is_some()
                || j.page
                    .notes()
                    .iter()
                    .any(|(note, _)| note.contains("arrive"))
            {
                wrong.push(format!("{} Hz {}: {}", hz, how, j.told()));
            }
        }
    }
    report_all(wrong);
}

/// Handed over once a millisecond or so, every report still arrives: that is
/// told, and neither front-end calls the rate unsteady. The rate is the
/// average however late the stamps are.
#[test]
fn reports_handed_over_in_groups_are_no_fault() {
    let mut wrong = Vec::new();
    for (hz, ms) in [
        (500.0, 4.0),
        (1000.0, 2.0),
        (2000.0, 2.0),
        (4000.0, 1.0),
        (4000.0, 2.0),
        (8000.0, 1.0),
    ] {
        let m = Mouse::usb("wired", 1600.0, hz);
        let motion = healthy(&m, &BRISK.circles(), &mut Rng(5));
        let j = judge_steady(&m, true, &handed_over(&motion, ms));
        if j.auto.verdict != Verdict::Healthy
            || j.alarmed()
            || j.page.rating() != StutterRating::Excellent
            || j.auto.metrics.polling_nominal_hz != Some(hz as u32)
            || j.found("Reports arrive in groups").is_none()
            || j.found("Steady movement").is_none()
        {
            wrong.push(format!("{} Hz every {} ms: {}", hz, ms, j.told()));
        }
    }
    for hz in [4000.0, 8000.0] {
        let m = Mouse::usb("wired", 1600.0, hz);
        let mut rng = Rng(82);
        let motion = healthy(&m, &BRISK.circles(), &mut rng);
        let j = judge_steady(&m, true, &read_late(&motion, 1000.0, &mut rng));
        // Late enough to be stutters, which is what is said
        if j.auto.metrics.polling_nominal_hz != Some(hz as u32)
            || j.found("Frequent stutters").is_none()
            || j.found("Reports arrive in groups").is_some()
        {
            wrong.push(format!("{} Hz, 1 ms late: {}", hz, j.told()));
        }
    }
    report_all(wrong);
}

/// The port's rate is named right, whatever is lost and however late the
/// rest is read, and the advice is for a USB mouse.
#[test]
fn lost_reports_are_told_of_the_rate_of_the_port() {
    let mut wrong = Vec::new();
    for (hz, miss, late_us) in [
        (8000.0, 0.4, 0.0),
        (8000.0, 0.45, 0.0),
        (4000.0, 0.12, 60.0),
        (4000.0, 0.5, 0.0),
        (2000.0, 0.12, 130.0),
        (125.0, 0.2, 0.0),
    ] {
        let m = Mouse::receiver("lossy", 3200.0, hz, miss);
        let mut rng = Rng(6);
        let mut motion = healthy(&m, &BRISK.circles(), &mut rng);
        if late_us > 0.0 {
            motion = read_late(&motion, late_us, &mut rng);
        }
        let j = judge_steady(&m, true, &motion);
        let page = j.page.notes().into_iter().map(|(note, _)| note);
        let all: Vec<String> = page.chain(j.movement()).collect();
        let of_port = |text: &String| {
            let (_, rest) = text.split_once("Only about ")?;
            let of = rest.split_once(" of ")?.1.split(' ').next()?;
            Some((of.parse::<f64>().ok()? / hz - 1.0).abs() < 0.05)
        };
        let named: Vec<bool> = all.iter().filter_map(of_port).collect();
        let odd = [
            "re-pair",
            "No standard USB rate",
            "Under 110 Hz",
            "normal for a Bluetooth",
        ];
        // A loss of one in eight is worth a note, not a warning
        let blamed = j.found("being lost").is_some();
        if named.is_empty()
            || named.contains(&false)
            || all.iter().any(|text| odd.iter().any(|o| text.contains(o)))
            || (blamed && miss < 0.2)
        {
            wrong.push(format!(
                "{} Hz, {} lost, read {} us late: {}",
                hz,
                miss,
                late_us,
                j.told()
            ));
        }
    }
    report_all(wrong);
}

/// Stamps later than a poll is long blur the single intervals. A fifth or
/// more of the reports lost is a warning all the same, also when their
/// movement is gone and the rest come at a lower USB rate.
#[test]
fn lost_reports_are_found_however_late_the_rest_are_read() {
    let mut wrong = Vec::new();
    for (hz, lost, late_us, noise_us, gone) in [
        (8000.0, 0.25, 30.0, 15.0, false),
        (8000.0, 0.3, 60.0, 15.0, false),
        (8000.0, 0.45, 120.0, 15.0, false),
        (8000.0, 0.25, 0.0, 80.0, false),
        (8000.0, 0.35, 0.0, 80.0, true),
        (8000.0, 0.5, 60.0, 15.0, true),
        (8000.0, 0.5, 120.0, 15.0, true),
        (4000.0, 0.22, 120.0, 15.0, false),
        (4000.0, 0.5, 120.0, 15.0, true),
    ] {
        let miss = if gone { 0.0 } else { lost };
        let m = Mouse::receiver("lossy", 3200.0, hz, miss).noise_us(noise_us);
        let mut rng = Rng(6);
        let mut motion = healthy(&m, &BRISK.circles(), &mut rng);
        if gone {
            motion.retain(|_| !rng.chance(lost));
        }
        if late_us > 0.0 {
            motion = read_late(&motion, late_us, &mut rng);
        }
        let j = judge_steady(&m, true, &motion);
        let of_port = format!(" of {} reports", hz);
        let auto = j.found("being lost").unwrap_or_default();
        let page = j.page.notes().into_iter().map(|(note, _)| note);
        let page = page.collect::<Vec<_>>().join("\n");
        if !auto.contains(&of_port)
            || !page.contains(&of_port)
            || j.page.rating() != StutterRating::Lossy
            || j.found("Polling rate measured")
                .is_some_and(|rate| rate.contains("running at") || rate.contains("of their own"))
        {
            wrong.push(format!(
                "{} Hz, {} lost, gone {}, {} us late, noise {}: {}",
                hz,
                lost,
                gone,
                late_us,
                noise_us,
                j.told()
            ));
        }
    }
    report_all(wrong);
}

/// The Stutter page is as worried about lost reports as Auto Diagnostics.
#[test]
fn both_front_ends_agree_on_lost_reports() {
    let mut wrong = Vec::new();
    for hz in [4000.0, 8000.0] {
        for (miss, right) in [
            (0.0, StutterRating::Excellent),
            (0.15, StutterRating::Good),
            (0.25, StutterRating::Lossy),
            (0.4, StutterRating::Lossy),
        ] {
            let m = Mouse::receiver("lossy", 3200.0, hz, miss);
            let motion = healthy(&m, &BRISK.circles(), &mut Rng(6));
            let j = judge_steady(&m, true, &motion);
            let rating = j.page.rating();
            let told = rating.message();
            let faulty = right == StutterRating::Lossy;
            if rating != right
                || j.alarmed() != faulty
                || (faulty && (rating.label() != "Fair" || !told.contains("get lost")))
                || (miss > 0.0 && told.contains("No late reports"))
                || (miss > 0.0 && j.found("eports").is_none())
            {
                wrong.push(format!("{} Hz, {} lost: {}", hz, miss, j.told()));
            }
        }
    }
    report_all(wrong);
}

/// Late enough to notice, though little time is lost: both say so.
#[test]
fn both_front_ends_agree_on_noticeable_stutters() {
    let mut wrong = Vec::new();
    for hz in [500.0, 1000.0, 8000.0] {
        let m = Mouse::receiver("wireless", 3200.0, hz, 0.0);
        // 6 ms late, about 0.6 % of the time
        let link = outages(1.0, 6.0, LinkState::Holds);
        let motion = reports(&m, 0.0, STEP_SECS, &BRISK.circles(), &link, &mut Rng(9));
        let j = judge(&m, true, &motion);
        if j.page.rating() != StutterRating::Fair || j.found("Occasional stutters").is_none() {
            wrong.push(format!("{} Hz: {}", hz, j.told()));
        }
    }
    report_all(wrong);
}

/// What was measured is said, not that every report came: a few lost ones
/// do not show in the intervals.
#[test]
fn steady_movement_claims_no_more_than_was_measured() {
    for (m, unit) in [
        (Mouse::receiver("wireless", 1600.0, 4000.0, 0.05), "reports"),
        (mouse("Bluetooth, 15 ms, two a time"), "deliveries"),
    ] {
        let j = judge(&m, true, &healthy(&m, &BRISK.circles(), &mut Rng(15)));
        let detail = j.found("Steady movement").unwrap_or_default();
        let longest = format!("the longest interval between {} was", unit);
        assert!(detail.contains(&longest), "{}", j.told());
        assert!(!detail.contains("every report"), "{}", detail);
    }
}

#[test]
fn both_front_ends_agree_on_stutters() {
    let mut wrong = Vec::new();
    for hz in [125.0, 500.0, 1000.0, 2000.0] {
        for miss in [0.05, 0.2, 0.3] {
            let m = Mouse::receiver("lossy", 3200.0, hz, miss);
            let motion = healthy(&m, &BRISK.circles(), &mut Rng(hz as u64));
            let j = judge(&m, true, &motion);
            let auto =
                j.found("Occasional stutters").is_some() || j.found("Frequent stutters").is_some();
            let right = match j.page.rating() {
                StutterRating::Fair | StutterRating::Poor => auto,
                StutterRating::Lossy => j.alarmed(),
                _ => !auto,
            };
            if !right {
                wrong.push(format!("{} Hz, {} lost: {}", hz, miss, j.told()));
            }
        }
    }
    report_all(wrong);
}

#[test]
fn bluetooth_is_timed_by_the_delivery() {
    let mut wrong = Vec::new();
    for interval in [7.5, 11.25, 15.0, 30.0] {
        for sample_hz in [125.0, 250.0, 500.0, 1000.0] {
            let m = Mouse::bluetooth("Bluetooth", 1600.0, interval, sample_hz);
            let mut rng = Rng((interval * 10.0 + sample_hz) as u64);
            let motion = healthy(&m, &BRISK.circles(), &mut rng);
            let j = judge(&m, true, &motion);
            let real = 1000.0 / interval;
            let shown = j.auto.metrics.delivered_hz.or(j.auto.metrics.polling_hz);
            let shown = shown.map_or(0.0, f64::from);
            // Slow intervals are pointed out, nothing more: no 'fault'
            let fault = j.auto.verdict == Verdict::Faulty || j.found("nstable").is_some();
            // Nor does the live display at any moment, from the last second
            let live = (1..40)
                .filter_map(|tick| {
                    let now = f64::from(tick) * 0.1;
                    let c: Vec<_> = motion
                        .iter()
                        .filter(|m| m.t > now - 1.0 && m.t <= now)
                        .map(|m| (m.t * 1000.0, m.dx, m.dy))
                        .collect();
                    window_reading(&c)
                })
                .find(|r| f64::from(r.poll_hz()) > 1.3 * real.max(sample_hz.min(real)));
            if fault || shown > 1.1 * real || shown < 0.8 * real.min(sample_hz) || live.is_some() {
                wrong.push(format!(
                    "{} ms, {}/s: {} {:?} {}",
                    interval,
                    sample_hz,
                    shown,
                    live,
                    j.told()
                ));
            }
        }
    }
    report_all(wrong);
}

#[test]
fn eight_khz_is_never_shown_as_a_slower_mouse() {
    let mut wrong = Vec::new();
    for dpi in [400.0, 800.0, 1200.0, 1600.0, 3200.0] {
        for hand in [GENTLE, BRISK, VIGOROUS] {
            let m = Mouse::usb("8 kHz", dpi, 8000.0);
            let mut rng = Rng(dpi as u64);
            let motion = reports(&m, 0.0, 4.0, &hand.circles(), &always_up, &mut rng);
            let slow = motion
                .chunks(2000)
                .filter_map(|c| {
                    let c: Vec<_> = c.iter().map(|m| (m.t * 1000.0, m.dx, m.dy)).collect();
                    window_reading(&c)
                })
                .find(|r| r.poll_hz() < 7000);
            let mut page = StutterDetector::default();
            for m in &motion {
                page.feed(m.t, m.dx, m.dy);
            }
            let page = page.polling_hz();
            if slow.is_some() || page.is_some_and(|hz| hz < 6500.0) {
                wrong.push(format!("{} DPI {}: {:?} {:?}", dpi, hand.name, slow, page));
            }
        }
    }
    report_all(wrong);
}

#[test]
fn too_slow_for_8_khz_says_what_to_do() {
    let m = mouse("wired gaming, 8 kHz, 800 DPI");
    let motion = healthy(&m, &GENTLE.circles(), &mut Rng(1));
    let j = judge(&m, true, &motion);
    assert_eq!(j.auto.verdict, Verdict::Inconclusive, "{}", j.told());
    let detail = j.found("Not enough fast movement").expect("told");
    assert!(detail.contains("1600"), "{}", detail);
}

// ── Freezes ────────────────────────────────────────────────────────────

const FREEZE_MICE: [&str; 9] = [
    "receiver, 125 Hz, 12-bit",
    "receiver, 250 Hz",
    "receiver, 500 Hz",
    "wireless gaming, 1 kHz, 800 DPI",
    "wireless gaming, 1 kHz, 1600 DPI",
    "wireless gaming, 4 kHz, 1600 DPI",
    "wireless gaming, 8 kHz, 3200 DPI",
    "Bluetooth, 7.5 ms",
    "Bluetooth, 15 ms, two a time",
];

/// Freezes are a warning, or (`may_be_open`) at least keep the run from
/// ending healthy.
fn freezes_are_found(ms: f64, every_s: f64, how: LinkState, dpi_known: bool, may_be_open: bool) {
    let mut wrong = Vec::new();
    for (i, name) in FREEZE_MICE.into_iter().enumerate() {
        let m = mouse(name);
        let link = outages(every_s, ms, how);
        let mut rng = Rng(60 + i as u64);
        let motion = reports(&m, 0.0, STEP_SECS, &BRISK.circles(), &link, &mut rng);
        let j = judge(&m, dpi_known, &motion);
        let open = may_be_open && j.auto.verdict == Verdict::Inconclusive;
        let auto = j.found("Movement froze").is_some() || open;
        let page = match j.page.rating() {
            StutterRating::Fair | StutterRating::Lossy | StutterRating::Poor => true,
            StutterRating::Unexplained => may_be_open,
            // The page only counts gaps up to 1 s
            _ => ms > 1000.0,
        };
        if !auto || !page {
            wrong.push(format!("{}: {}", name, j.told()));
        }
    }
    report_all(wrong);
}

#[test]
fn freezes_that_hold_the_movement_back_are_found() {
    freezes_are_found(250.0, 1.9, LinkState::Holds, true, false);
}

#[test]
fn freezes_that_hold_the_movement_back_are_found_without_the_dpi() {
    freezes_are_found(300.0, 2.3, LinkState::Holds, false, true);
}

#[test]
fn freezes_that_lose_the_movement_are_found_or_left_open() {
    freezes_are_found(250.0, 1.9, LinkState::Loses, true, true);
}

#[test]
fn freezes_that_lose_the_movement_never_end_healthy_without_the_dpi() {
    freezes_are_found(300.0, 2.3, LinkState::Loses, false, true);
}

#[test]
fn rare_freezes_are_found_within_the_step() {
    freezes_are_found(300.0, 4.3, LinkState::Holds, true, false);
}

#[test]
fn freezes_over_a_second_are_found() {
    freezes_are_found(1300.0, 3.1, LinkState::Loses, true, true);
}

/// A hand going side to side is seldom at its usual speed when the link
/// drops out. From 500 Hz on the DPI shows most of the time that no hand
/// stopped there: when that repeats, the run does not end healthy.
#[test]
fn freezes_are_found_side_to_side() {
    let mut wrong = Vec::new();
    for hz in [500.0, 1000.0, 8000.0] {
        let m = Mouse::receiver("wireless", 1600.0, hz, 0.0);
        let runs = (0..6).map(|seed| {
            let every = 1.63 + 0.05 * seed as f64;
            let link = outages(every, 250.0, LinkState::Loses);
            let hand = side_to_side(200.0, 0.45, 0.0);
            let motion = reports(&m, 0.0, STEP_SECS, &hand, &link, &mut Rng(seed));
            judge_steady(&m, true, &motion)
        });
        let runs: Vec<Judged> = runs.collect();
        let shown =
            |j: &Judged| j.auto.metrics.movement_freezes + j.auto.metrics.movement_abrupt_stops;
        let missed = runs.iter().any(|j| {
            j.auto.metrics.movement_dropouts + j.auto.metrics.movement_abrupt_stops >= 2
                && j.auto.verdict == Verdict::Healthy
        });
        if runs.iter().filter(|j| shown(j) > 0).count() < 4 || missed {
            let told: Vec<String> = runs.iter().map(Judged::told).collect();
            wrong.push(format!("{} Hz: {}", hz, told.join("\n")));
        }
    }
    report_all(wrong);
}

/// What cannot be told from a stop of the hand is said to be one or the
/// other, never "no freezes".
#[test]
fn dropouts_taken_for_stops_are_told() {
    let mut wrong = Vec::new();
    for (i, name) in FREEZE_MICE.into_iter().enumerate() {
        let m = mouse(name);
        for seed in 0..2 {
            let link = outages(1.7, 250.0, LinkState::Loses);
            let hand = side_to_side(200.0, 0.45, 0.0);
            let mut rng = Rng(i as u64 * 2 + seed);
            let motion = reports(&m, 0.0, STEP_SECS, &hand, &link, &mut rng);
            let j = judge_steady(&m, true, &motion);
            let auto = j.movement().join("\n");
            let page = j.page.notes().into_iter().map(|(note, _)| note);
            let page = page.collect::<Vec<_>>().join("\n");
            let ways_out = "If it did not stop, the connection dropped out";
            // An open step says what to do as well
            let open = j.auto.verdict == Verdict::Inconclusive;
            // At 4 kHz and up the page has seen too little so far
            let page_open = j.page.rating().label() == "Inconclusive";
            let auto_told = j.alarmed() || open || auto.contains(ways_out);
            let page_told = !j.is_clean() || page_open || page.contains(ways_out);
            if !auto_told || !page_told || auto.contains("No stutters or freezes") {
                wrong.push(format!("{}: {}", name, j.told()));
            }
        }
    }
    report_all(wrong);
}

/// Whoever runs out of mouse pad lifts the mouse while the stroke slows down
/// and sets it down already moving. That looks like a dropout, so the run is
/// left open at most, naming both, and nothing claims full speed.
#[test]
fn a_mouse_lifted_at_the_edge_of_the_pad_is_not_a_fault() {
    let mut wrong = Vec::new();
    for hz in [125.0, 500.0, 1000.0, 8000.0] {
        // The mouse is off the pad for `cut` s at either end of each stroke
        for (mm, secs, air, cut) in [
            (200.0, 0.4, 0.3, 0.07),
            (150.0, 0.3, 0.25, 0.05),
            (250.0, 0.35, 0.3, 0.06),
        ] {
            let cycle = secs + air;
            let hand = |t: f64| {
                let f = t % cycle;
                let x = if f < secs {
                    min_jerk(f / secs)
                } else {
                    1.0 - min_jerk((f - secs) / air)
                };
                (mm * x, 0.0)
            };
            let link = |t: f64| match t % cycle {
                f if f > secs - cut || f < cut => LinkState::Loses,
                _ => LinkState::Up,
            };
            let m = Mouse::usb("wired", 1600.0, hz);
            let motion = reports(&m, 0.0, STEP_SECS, &hand, &link, &mut Rng(5));
            let j = judge_steady(&m, true, &motion);
            let all = j.movement().join("\n");
            let named = all.contains("your hand stopped short or lifted the mouse")
                || all.contains("as if your hand had stopped");
            if !j.is_clean()
                || j.auto.verdict == Verdict::Faulty
                || all.contains("full speed")
                || !named
            {
                wrong.push(format!("{} Hz, {} mm: {}", hz, mm, j.told()));
            }
        }
    }
    report_all(wrong);
}

#[test]
fn movement_held_back_for_a_poll_after_a_stale_report_is_a_freeze() {
    let mut wrong = Vec::new();
    for name in &FREEZE_MICE[..7] {
        let m = mouse(name);
        let link = outages(1.9, 250.0, LinkState::Holds);
        let motion = healthy(&m, &BRISK.circles(), &mut Rng(11));
        let motion = stale_first(motion, 1.0 / m.link.rate_hz(), &link);
        let j = judge(&m, true, &motion);
        if j.found("Movement froze").is_none() || j.page.freezes() < 2 {
            wrong.push(format!("{}: {}", name, j.told()));
        }
    }
    report_all(wrong);
}

/// At a slow Bluetooth interval a freeze can be shorter than the threshold
/// for a late report. It is counted, listed and rated all the same.
#[test]
fn a_short_freeze_is_a_stutter_whatever_the_threshold() {
    let (mut wrong, mut frozen) = (Vec::new(), 0);
    for (interval, multiplier) in [(30.0, 4.0), (37.5, 4.0), (37.5, 3.0)] {
        let m = Mouse::bluetooth("power saving", 1000.0, interval, 125.0);
        for (seed, ms) in [60.0, 75.0, 90.0, 100.0].into_iter().enumerate() {
            let link = outages(5.0, ms, LinkState::Holds);
            let mut rng = Rng(seed as u64);
            let motion = reports(&m, 0.0, 40.0, &BRISK.circles(), &link, &mut rng);
            let mut page = StutterDetector::new(multiplier);
            page.set_dpi(Some(m.dpi));
            for r in &motion {
                page.feed(r.t, r.dx, r.dy);
            }
            frozen += page.freezes();
            if page.freezes() > page.stutter_count()
                || (page.freezes() >= 2 && page.rating() != StutterRating::Fair)
            {
                wrong.push(format!(
                    "{} ms x {}, {} ms: {} freezes, {} stutters, {:?}",
                    interval,
                    multiplier,
                    ms,
                    page.freezes(),
                    page.stutter_count(),
                    page.rating()
                ));
            }
        }
    }
    report_all(wrong);
    assert!(frozen > 10, "{}", frozen);
}

/// Stops that may be dropouts leave the step open, but its stutters were
/// timed: they are a number, not "not tested".
#[test]
fn stutters_are_shown_when_a_stop_leaves_the_step_open() {
    let m = mouse("receiver, 125 Hz, 12-bit");
    let link = outages(2.3, 300.0, LinkState::Loses);
    let motion = reports(&m, 0.0, STEP_SECS, &BRISK.circles(), &link, &mut Rng(60));
    let j = judge(&m, false, &motion);
    assert_eq!(j.auto.verdict, Verdict::Inconclusive, "{}", j.told());
    assert_eq!(j.auto.stutter_rate_percent(), Some(0.0), "{}", j.told());

    // Without a rate there is nothing to be late against
    let few = &motion[..15];
    let j = judge(&m, false, few);
    assert_eq!(j.auto.metrics.polling_hz, None, "{}", j.told());
    assert_eq!(j.auto.stutter_rate_percent(), None);
}

// ── Clipping ───────────────────────────────────────────────────────────

/// The speed at which reports are full follows from the reports a second,
/// of which a Bluetooth mouse sends several per delivery.
#[test]
fn the_speed_of_clipping_counts_every_report() {
    let m = Mouse::bluetooth("Bluetooth, 8-bit", 3200.0, 15.0, 133.0).limit(127, false);
    let motion = healthy(&m, &VIGOROUS.circles(), &mut Rng(14));
    let j = judge(&m, true, &motion);
    let sent = motion.len() as f64 / STEP_SECS;
    let page = j.page.notes().into_iter().map(|(note, _)| note);
    for text in page.chain(j.movement()).filter(|t| t.contains("DPI and ")) {
        let told = text.split_once("DPI and ").unwrap().1;
        let told: f64 = told.split(' ').next().unwrap().parse().unwrap();
        assert!((told / sent - 1.0).abs() < 0.1, "{} sent: {}", sent, text);
    }
    assert!(j.page.clipping().is_some() && j.found("lipped").is_some());
}

#[test]
fn clipping_is_seen_at_every_report_size() {
    let mut wrong = Vec::new();
    for (name, hz, limit, dpi) in [
        ("8-bit", 125.0, 127, 3200.0),
        ("PS/2", 100.0, 255, 3200.0),
        ("PS/2, 200 Hz", 200.0, 255, 6400.0),
        ("12-bit", 125.0, 2047, 26000.0),
    ] {
        let m = Mouse::usb(name, dpi, hz).limit(limit, false);
        let motion = healthy(&m, &VIGOROUS.circles(), &mut Rng(12));
        let j = judge(&m, true, &motion);
        let page = j.page.clipping();
        let advice = j.found("lipped").unwrap_or("");
        // No setting changes how often a PS/2 port asks
        let right = advice.contains("ower the DPI") && (limit != 255 || !advice.contains("raise"));
        if !right || page.map(|c| c.limit) != Some(limit) {
            wrong.push(format!("{}: {:?} {}", name, page, j.told()));
        }
    }
    report_all(wrong);
}

#[test]
fn movement_that_fits_its_reports_is_not_clipped() {
    let mut wrong = Vec::new();
    for m in fleet() {
        let motion = reports(&m, 0.0, 2.0, &BRISK.circles(), &always_up, &mut Rng(13));
        let fits = motion
            .iter()
            .all(|r| r.dx.abs() < m.limit && r.dy.abs() < m.limit);
        let mut page = StutterDetector::default();
        for r in &motion {
            page.feed(r.t, r.dx, r.dy);
        }
        if fits && page.clipping().is_some() {
            wrong.push(format!("{}: {:?}", m.name, page.clipping()));
        }
    }
    report_all(wrong);
}
