//! A simulated mouse, hand and computer
//!
//! Turns a hand movement in millimetres into the reports a program would
//! read from a given mouse, going through the same stages as the real thing:
//!
//! 1. the **hand** moves along a path (mm, seconds);
//! 2. the **sensor** samples the position at its own frame rate and turns it
//!    into counts at the mouse's DPI, keeping the fraction of a count;
//! 3. the **report format** limits how many counts fit in one report;
//! 4. the **link** (USB, 2.4 GHz receiver, Bluetooth, low-energy receiver)
//!    decides when a report can leave, and drops or delays some;
//! 5. the **computer** stamps the report, a little late and unevenly.
//!
//! Everything is seeded, so a run is repeatable. Nothing here knows about the
//! analysis code: the thresholds under test must not leak into the input.

#![allow(dead_code)]

use mouse_testkit::analysis::diagnostics::{AutoTest, Config, Phase, Report as AutoReport};
use mouse_testkit::types::{MouseButton, MouseEvent};
use std::f64::consts::TAU;

pub const MM_PER_INCH: f64 = 25.4;

/// Small seeded generator (splitmix64).
#[derive(Debug, Clone)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// 0..1
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    /// Normal distribution, mean 0 and standard deviation 1.
    pub fn normal(&mut self) -> f64 {
        let u = self.unit().max(1e-12);
        (-2.0 * u.ln()).sqrt() * (TAU * self.unit()).cos()
    }
}

/// How reports get from the mouse to the computer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Link {
    /// The host polls at a fixed rate and gets a report if one is ready.
    Usb { hz: f64 },
    /// A receiver polled at `hz`; a radio packet is lost with probability
    /// `miss` and its counts go out one slot later.
    Receiver { hz: f64, miss: f64 },
    /// The mouse makes a report `sample_hz` times a second; every
    /// `interval_ms` a connection event sends all that are waiting. An event
    /// is missed with probability `miss`.
    Bluetooth {
        interval_ms: f64,
        sample_hz: f64,
        miss: f64,
    },
    /// A receiver whose own radio link is a low-energy one: the mouse can
    /// send one report every `interval_ms`, and the computer, which asks the
    /// receiver every `asked_ms`, collects it the next time. In a slot missed
    /// with probability `miss` nothing comes; its counts go out in the next
    /// one.
    LowEnergyReceiver {
        interval_ms: f64,
        asked_ms: f64,
        miss: f64,
    },
}

impl Link {
    /// Rate the cursor can move at.
    pub fn rate_hz(self) -> f64 {
        match self {
            Link::Usb { hz } | Link::Receiver { hz, .. } => hz,
            Link::Bluetooth {
                interval_ms,
                sample_hz,
                ..
            } => (1000.0 / interval_ms).min(sample_hz),
            Link::LowEnergyReceiver { interval_ms, .. } => 1000.0 / interval_ms,
        }
    }
}

/// One model of mouse at one setting, on one computer.
#[derive(Debug, Clone)]
pub struct Mouse {
    pub name: &'static str,
    pub dpi: f64,
    pub link: Link,
    /// Largest count one report holds on an axis (127, 2047, 32767).
    pub limit: i32,
    /// Counts beyond the limit are kept for the next report, or lost.
    pub keeps_excess: bool,
    /// Sensor or firmware rate at which the position is updated (Hz).
    pub sensor_hz: f64,
    /// Standard deviation of the moments it does so around an even beat (us).
    pub wobble_us: f64,
    /// Standard deviation of the computer's time stamps (us). Stamps are
    /// only ever late, never early.
    pub stamp_noise_us: f64,
}

impl Mouse {
    pub fn usb(name: &'static str, dpi: f64, hz: f64) -> Self {
        Mouse {
            name,
            dpi,
            link: Link::Usb { hz },
            limit: 32767,
            keeps_excess: true,
            sensor_hz: 20_000.0,
            wobble_us: 0.0,
            stamp_noise_us: 15.0,
        }
    }

    pub fn receiver(name: &'static str, dpi: f64, hz: f64, miss: f64) -> Self {
        Mouse {
            link: Link::Receiver { hz, miss },
            ..Mouse::usb(name, dpi, hz)
        }
    }

    pub fn bluetooth(name: &'static str, dpi: f64, interval_ms: f64, sample_hz: f64) -> Self {
        Mouse {
            link: Link::Bluetooth {
                interval_ms,
                sample_hz,
                miss: 0.005,
            },
            limit: 2047,
            stamp_noise_us: 150.0,
            ..Mouse::usb(name, dpi, 125.0)
        }
    }

    /// A receiver with a low-energy link (as an office mouse's can be), read
    /// on Windows in every USB frame, 1 ms apart. Like the other receivers'
    /// links, it misses one slot in 100.
    pub fn low_energy_receiver(name: &'static str, dpi: f64, interval_ms: f64) -> Self {
        Mouse {
            link: Link::LowEnergyReceiver {
                interval_ms,
                asked_ms: 1.0,
                miss: 0.01,
            },
            stamp_noise_us: 120.0,
            ..Mouse::usb(name, dpi, 125.0)
        }
    }

    pub fn limit(mut self, limit: i32, keeps_excess: bool) -> Self {
        self.limit = limit;
        self.keeps_excess = keeps_excess;
        self
    }

    pub fn sensor(mut self, hz: f64) -> Self {
        self.sensor_hz = hz;
        self
    }

    pub fn wobble_us(mut self, us: f64) -> Self {
        self.wobble_us = us;
        self
    }

    pub fn noise_us(mut self, us: f64) -> Self {
        self.stamp_noise_us = us;
        self
    }

    pub fn counts(&self, mm: f64) -> f64 {
        mm / MM_PER_INCH * self.dpi
    }
}

/// A motion report as the program reads it: time (s) and counts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    pub t: f64,
    pub dx: i32,
    pub dy: i32,
}

/// What the link does at a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Up,
    /// Nothing gets through; the counts are sent once it is back.
    Holds,
    /// Nothing gets through and the movement is gone.
    Loses,
}

pub fn always_up(_: f64) -> LinkState {
    LinkState::Up
}

/// The reports `mouse` delivers while the hand follows `path` (mm, from
/// time 0) for `secs`, stamped from `t0`.
pub fn reports(
    mouse: &Mouse,
    t0: f64,
    secs: f64,
    path: &dyn Fn(f64) -> (f64, f64),
    link: &dyn Fn(f64) -> LinkState,
    rng: &mut Rng,
) -> Vec<Motion> {
    let mut sensor = Sensor::new(mouse, path);
    let mut out: Vec<Motion> = Vec::new();
    // Phase of the host's clock against the start of the movement
    let phase = rng.unit();
    match mouse.link {
        Link::Usb { hz } | Link::Receiver { hz, .. } => {
            let miss = match mouse.link {
                Link::Receiver { miss, .. } => miss,
                _ => 0.0,
            };
            for k in 0..(secs * hz) as usize {
                let t = (k as f64 + phase) / hz;
                match link(t) {
                    LinkState::Holds => continue,
                    LinkState::Loses => {
                        sensor.discard(t);
                        continue;
                    }
                    LinkState::Up => {}
                }
                if miss > 0.0 && rng.chance(miss) {
                    continue;
                }
                if let Some((dx, dy)) = sensor.report(t) {
                    push(&mut out, mouse, t0 + t, dx, dy, rng);
                }
            }
        }
        Link::Bluetooth {
            interval_ms,
            sample_hz,
            miss,
        } => {
            let interval = interval_ms / 1000.0;
            let mut queue: Vec<(i32, i32)> = Vec::new();
            let mut next_sample = rng.unit() / sample_hz;
            for k in 0..(secs / interval) as usize {
                let t = (k as f64 + phase) * interval;
                while next_sample <= t {
                    match link(next_sample) {
                        LinkState::Loses => sensor.discard(next_sample),
                        _ => queue.extend(sensor.report(next_sample)),
                    }
                    next_sample += 1.0 / sample_hz;
                }
                if link(t) != LinkState::Up || rng.chance(miss) {
                    continue;
                }
                for (i, (dx, dy)) in queue.drain(..).enumerate() {
                    push(&mut out, mouse, t0 + t + i as f64 * 0.000_35, dx, dy, rng);
                }
            }
        }
        Link::LowEnergyReceiver {
            interval_ms,
            asked_ms,
            miss,
        } => {
            let (interval, asked) = (interval_ms / 1000.0, asked_ms / 1000.0);
            // Where the slots fall between the times it is asked
            let frames = rng.unit() * asked;
            for k in 0..(secs / interval) as usize {
                let t = (k as f64 + phase) * interval;
                match link(t) {
                    LinkState::Holds => continue,
                    LinkState::Loses => {
                        sensor.discard(t);
                        continue;
                    }
                    LinkState::Up => {}
                }
                if rng.chance(miss) {
                    continue;
                }
                if let Some((dx, dy)) = sensor.report(t) {
                    let frame = ((t + frames) / asked).ceil() * asked - frames;
                    push(&mut out, mouse, t0 + frame, dx, dy, rng);
                }
            }
        }
    }
    out
}

fn push(out: &mut Vec<Motion>, mouse: &Mouse, t: f64, dx: i32, dy: i32, rng: &mut Rng) {
    let late = (mouse.stamp_noise_us * rng.normal()).abs() * 1e-6;
    // The kernel stamps to the microsecond, in order
    let mut t = ((t + late) * 1e6).round() / 1e6;
    if let Some(last) = out.last() {
        t = t.max(last.t + 1e-6);
    }
    out.push(Motion { t, dx, dy });
}

/// Position in counts, with what was already reported.
struct Sensor<'a> {
    mouse: &'a Mouse,
    path: &'a dyn Fn(f64) -> (f64, f64),
    sent: (i64, i64),
}

impl<'a> Sensor<'a> {
    fn new(mouse: &'a Mouse, path: &'a dyn Fn(f64) -> (f64, f64)) -> Self {
        let mut s = Sensor {
            mouse,
            path,
            sent: (0, 0),
        };
        s.sent = s.at(0.0);
        s
    }

    /// The time of the sensor's last frame before `t`.
    fn frame(&self, t: f64) -> f64 {
        let hz = self.mouse.sensor_hz;
        let beat = (t * hz).floor();
        if self.mouse.wobble_us == 0.0 {
            return beat / hz;
        }
        let at = |k: f64| {
            let off = Rng(k as i64 as u64).normal().clamp(-3.0, 3.0);
            k / hz + off * self.mouse.wobble_us * 1e-6
        };
        [beat + 1.0, beat, beat - 1.0]
            .map(at)
            .into_iter()
            .find(|&frame| frame <= t)
            .unwrap_or(at(beat - 2.0))
    }

    /// Whole counts at the sensor's last frame before `t`.
    fn at(&self, t: f64) -> (i64, i64) {
        let (x, y) = (self.path)(self.frame(t));
        // Off the count boundary, as a hand never starts exactly on one
        (
            (self.mouse.counts(x) + 0.37).floor() as i64,
            (self.mouse.counts(y) + 0.61).floor() as i64,
        )
    }

    fn report(&mut self, t: f64) -> Option<(i32, i32)> {
        let now = self.at(t);
        let limit = i64::from(self.mouse.limit);
        let full = (now.0 - self.sent.0, now.1 - self.sent.1);
        let dx = full.0.clamp(-limit, limit);
        let dy = full.1.clamp(-limit, limit);
        self.sent = if self.mouse.keeps_excess {
            (self.sent.0 + dx, self.sent.1 + dy)
        } else {
            now
        };
        (dx != 0 || dy != 0).then_some((dx as i32, dy as i32))
    }

    fn discard(&mut self, t: f64) {
        self.sent = self.at(t);
    }
}

// ── The hand ───────────────────────────────────────────────────────────

/// How somebody moves the mouse in circles.
#[derive(Debug, Clone, Copy)]
pub struct Hand {
    pub name: &'static str,
    pub radius_mm: f64,
    pub turns_per_s: f64,
}

/// 25 cm/s, 57 cm/s and 1.1 m/s along the circle.
pub const GENTLE: Hand = Hand {
    name: "gentle",
    radius_mm: 40.0,
    turns_per_s: 1.0,
};
pub const BRISK: Hand = Hand {
    name: "brisk",
    radius_mm: 60.0,
    turns_per_s: 1.5,
};
pub const VIGOROUS: Hand = Hand {
    name: "vigorous",
    radius_mm: 80.0,
    turns_per_s: 2.2,
};

impl Hand {
    /// Circles that breathe in size and speed, with an 8-10 Hz tremor.
    pub fn circles(self) -> impl Fn(f64) -> (f64, f64) {
        move |t| {
            let ramp = (t / 0.3).min(1.0);
            let angle = TAU * self.turns_per_s * (t + 0.05 * (TAU * 0.31 * t).sin());
            let r = self.radius_mm * ramp * (1.0 + 0.12 * (TAU * 0.23 * t).sin());
            (
                r * angle.cos() + 0.05 * (TAU * 9.1 * t).sin(),
                0.8 * r * angle.sin() + 0.05 * (TAU * 8.3 * t).cos(),
            )
        }
    }
}

/// Smooth start and stop (minimum jerk), 0 at `s <= 0` and 1 at `s >= 1`.
pub fn min_jerk(s: f64) -> f64 {
    let s = s.clamp(0.0, 1.0);
    s * s * s * (10.0 - 15.0 * s + 6.0 * s * s)
}

/// One straight pass of `mm` at `angle_deg` in `secs`, wandering sideways a
/// little as a freehand line does.
pub fn pass(mm: f64, angle_deg: f64, secs: f64, wander_mm: f64) -> impl Fn(f64) -> (f64, f64) {
    let (s, c) = angle_deg.to_radians().sin_cos();
    move |t| {
        let done = min_jerk(t / secs);
        let along = mm * done;
        let side = wander_mm * (std::f64::consts::PI * done).sin()
            + 0.25 * wander_mm * (3.3 * TAU * done).sin();
        (along * c - side * s, along * s + side * c)
    }
}

// ── A whole Auto Diagnostics run ───────────────────────────────────────

/// What is wrong with the mouse.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fault {
    /// The untouched sensor creeps (mm/s).
    Drift {
        mm_per_s: f64,
    },
    /// The untouched sensor flickers one count out and back, this often.
    Flicker {
        per_s: f64,
    },
    PhantomClicks,
    /// Every `every_s` the link is down for `ms`.
    Dropouts {
        every_s: f64,
        ms: f64,
        keeps_motion: bool,
    },
    /// This share of clicks bounce on release, on this button.
    Bounce {
        button: MouseButton,
        share: f64,
    },
    /// Clicks of this button never arrive.
    Dead(MouseButton),
    /// The 4th press of this button never ends.
    Stuck(MouseButton),
    /// Releases of this button arrive this much late.
    Sticky {
        button: MouseButton,
        ms: f64,
    },
    /// This share of notches is followed by one the wrong way.
    WheelSkips {
        share: f64,
    },
    WheelDeadUp,
    WheelDeadDown,
    /// Set-downs throw the cursor this far.
    LiftJumps {
        mm: f64,
    },
}

pub struct Session<'a> {
    pub mouse: &'a Mouse,
    pub hand: Hand,
    pub faults: &'a [Fault],
    /// Whether the program is told the DPI.
    pub dpi_known: bool,
    pub seed: u64,
}

impl<'a> Session<'a> {
    pub fn healthy(mouse: &'a Mouse, hand: Hand) -> Self {
        Session {
            mouse,
            hand,
            faults: &[],
            dpi_known: true,
            seed: 1,
        }
    }

    pub fn with(mouse: &'a Mouse, hand: Hand, faults: &'a [Fault]) -> Self {
        Session {
            faults,
            ..Session::healthy(mouse, hand)
        }
    }

    fn has(&self, fault: Fault) -> bool {
        self.faults.contains(&fault)
    }

    /// Everything the user does in the step, as timed events from `t0`.
    pub fn step(&self, phase: Phase, t0: f64, secs: f64, rng: &mut Rng) -> Vec<(f64, MouseEvent)> {
        match phase {
            Phase::Rest => self.rest(t0, secs, rng),
            Phase::Movement => self.movement(t0, secs, rng),
            Phase::Clicks => self.clicks(t0, rng),
            Phase::Scroll => self.scroll(t0, rng),
            Phase::Lift => self.lift(t0, rng),
        }
    }

    fn rest(&self, t0: f64, secs: f64, rng: &mut Rng) -> Vec<(f64, MouseEvent)> {
        let mut out = Vec::new();
        for fault in self.faults {
            match *fault {
                Fault::Drift { mm_per_s } => {
                    let path = move |t: f64| (mm_per_s * t, 0.4 * mm_per_s * t);
                    out.extend(moves(reports(self.mouse, t0, secs, &path, &always_up, rng)));
                }
                Fault::Flicker { per_s } => {
                    let mut t = t0;
                    let mut out_of_place = false;
                    loop {
                        t += rng.range(0.4, 1.6) / per_s;
                        if t >= t0 + secs {
                            break;
                        }
                        let dx = if out_of_place { -1 } else { 1 };
                        out_of_place = !out_of_place;
                        out.push((t, MouseEvent::Move { dx, dy: 0 }));
                    }
                }
                Fault::PhantomClicks => {
                    for at in [2.6, 4.4] {
                        out.push((t0 + at, MouseEvent::ButtonPress(MouseButton::Left)));
                        out.push((t0 + at + 0.02, MouseEvent::ButtonRelease(MouseButton::Left)));
                    }
                }
                _ => {}
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out
    }

    fn movement(&self, t0: f64, secs: f64, rng: &mut Rng) -> Vec<(f64, MouseEvent)> {
        let drops = self.faults.iter().find_map(|f| match *f {
            Fault::Dropouts {
                every_s,
                ms,
                keeps_motion,
            } => Some((every_s, ms / 1000.0, keeps_motion)),
            _ => None,
        });
        let link = move |t: f64| match drops {
            Some((every, len, keeps)) if t > 0.6 && (t - 0.6) % every < len => {
                if keeps {
                    LinkState::Holds
                } else {
                    LinkState::Loses
                }
            }
            _ => LinkState::Up,
        };
        moves(reports(
            self.mouse,
            t0,
            secs,
            &self.hand.circles(),
            &link,
            rng,
        ))
    }

    fn clicks(&self, t0: f64, rng: &mut Rng) -> Vec<(f64, MouseEvent)> {
        let mut out = Vec::new();
        let mut t = t0 + 0.8;
        for (button, n) in [(MouseButton::Left, 20), (MouseButton::Right, 10)] {
            for i in 0..n {
                let hold = rng.range(0.055, 0.12);
                let gap = rng.range(0.13, 0.28);
                if self.has(Fault::Dead(button)) {
                    t += hold + gap;
                    continue;
                }
                out.push((t, MouseEvent::ButtonPress(button)));
                if self.has(Fault::Stuck(button)) && i == 3 {
                    break;
                }
                let late = self.faults.iter().find_map(|f| match *f {
                    Fault::Sticky { button: b, ms } if b == button => Some(ms / 1000.0),
                    _ => None,
                });
                t += hold + late.unwrap_or(0.0);
                out.push((t, MouseEvent::ButtonRelease(button)));
                let bounces = self.faults.iter().any(|f| {
                    matches!(*f, Fault::Bounce { button: b, share }
                        if b == button && rng.chance(share))
                });
                if bounces {
                    let again = t + rng.range(0.004, 0.018);
                    out.push((again, MouseEvent::ButtonPress(button)));
                    t = again + rng.range(0.004, 0.02);
                    out.push((t, MouseEvent::ButtonRelease(button)));
                }
                t += gap;
            }
            t += 0.5;
        }
        out
    }

    fn scroll(&self, t0: f64, rng: &mut Rng) -> Vec<(f64, MouseEvent)> {
        let mut out = Vec::new();
        let mut t = t0 + 0.8;
        for (dir, dead) in [(-1, Fault::WheelDeadDown), (1, Fault::WheelDeadUp)] {
            for i in 0..12 {
                // A finger stroke turns 4 notches, then the finger goes back
                t += if i % 4 == 0 {
                    rng.range(0.25, 0.4)
                } else {
                    rng.range(0.03, 0.08)
                };
                if self.has(dead) {
                    continue;
                }
                out.push((t, MouseEvent::Scroll { delta: dir }));
                let skips = self
                    .faults
                    .iter()
                    .any(|f| matches!(*f, Fault::WheelSkips { share } if rng.chance(share)));
                if skips {
                    out.push((t + 0.008, MouseEvent::Scroll { delta: -dir }));
                }
            }
            t += 0.6;
        }
        out
    }

    fn lift(&self, t0: f64, rng: &mut Rng) -> Vec<(f64, MouseEvent)> {
        let jump = self.faults.iter().find_map(|f| match *f {
            Fault::LiftJumps { mm } => Some(mm),
            _ => None,
        });
        let mut out = Vec::new();
        for i in 0..3 {
            let start = t0 + 0.7 + i as f64 * 3.0;
            let angle = rng.range(0.0, 360.0);
            // Landing shifts the mouse a fraction of a millimetre; a sensor
            // that tracks in the air throws the cursor in a few ms instead
            let (mm, secs) = match jump {
                Some(mm) => (mm, 0.012),
                None => (rng.range(0.1, 0.35), 0.05),
            };
            let (s, c) = angle.to_radians().sin_cos();
            let shift = move |t: f64| {
                let done = if jump.is_some() {
                    (t / secs).clamp(0.0, 1.0)
                } else {
                    min_jerk(t / secs)
                };
                (mm * done * c, mm * done * s)
            };
            out.extend(moves(reports(
                self.mouse, start, 0.2, &shift, &always_up, rng,
            )));
            let circle = |t: f64| {
                let a = TAU * min_jerk(t / 0.7);
                (15.0 * a.cos(), 15.0 * a.sin())
            };
            out.extend(moves(reports(
                self.mouse,
                start + 1.2,
                0.8,
                &circle,
                &always_up,
                rng,
            )));
        }
        out
    }

    /// Run the whole check-up and return its report.
    pub fn run(&self) -> AutoReport {
        let mut rng = Rng(self.seed);
        let cfg = Config {
            dpi: self.dpi_known.then_some(self.mouse.dpi),
            ..Config::default()
        };
        run_with(cfg, |phase, t0, secs| self.step(phase, t0, secs, &mut rng))
    }
}

/// Drive the engine: `step` gives the events of each step as it begins,
/// from the time it began and its longest duration.
pub fn run_with(
    cfg: Config,
    mut step: impl FnMut(Phase, f64, f64) -> Vec<(f64, MouseEvent)>,
) -> AutoReport {
    let limit = |cfg: &Config, phase| match phase {
        Phase::Rest => cfg.rest_settle_secs + cfg.rest_secs,
        Phase::Movement => cfg.movement_secs,
        Phase::Clicks => cfg.clicks_secs,
        Phase::Scroll => cfg.scroll_secs,
        Phase::Lift => cfg.lift_secs,
    };
    let mut auto = AutoTest::new(cfg.clone());
    let mut now = 0.0;
    auto.start(now);
    while let Some(phase) = auto.current_phase() {
        let secs = limit(&cfg, phase);
        let events = step(phase, now, secs);
        for (t, event) in &events {
            // The program's loop ticks between reports
            while now + 0.016 < *t && auto.current_phase() == Some(phase) {
                now += 0.016;
                auto.tick(now);
            }
            if auto.current_phase() != Some(phase) {
                break;
            }
            now = now.max(*t);
            auto.feed(*t, event);
        }
        while auto.current_phase() == Some(phase) {
            now += 0.016;
            auto.tick(now);
        }
    }
    auto.report().expect("finished").clone()
}

pub fn moves(reports: Vec<Motion>) -> Vec<(f64, MouseEvent)> {
    reports
        .into_iter()
        .map(|m| (m.t, MouseEvent::Move { dx: m.dx, dy: m.dy }))
        .collect()
}

// ── The fleet ──────────────────────────────────────────────────────────

/// Healthy mice of every kind people own.
pub fn fleet() -> Vec<Mouse> {
    let mut fleet = vec![
        // Wired
        Mouse::usb("office USB, 125 Hz, 8-bit", 1000.0, 125.0).limit(127, true),
        Mouse::usb("old optical, 125 Hz, 400 DPI", 400.0, 125.0)
            .limit(127, true)
            .sensor(1500.0),
        Mouse::usb("PS/2 port, 100 Hz", 800.0, 100.0).limit(255, true),
        Mouse::usb("PS/2 port, 200 Hz", 800.0, 200.0).limit(255, true),
        Mouse::usb("wired, 250 Hz", 1200.0, 250.0),
        Mouse::usb("wired, 500 Hz", 1600.0, 500.0),
        Mouse::usb("wired gaming, 1 kHz, 400 DPI", 400.0, 1000.0),
        Mouse::usb("wired gaming, 1 kHz, 800 DPI", 800.0, 1000.0),
        Mouse::usb("wired gaming, 1 kHz, 1600 DPI", 1600.0, 1000.0),
        Mouse::usb("wired gaming, 1 kHz, 3200 DPI", 3200.0, 1000.0),
        Mouse::usb("wired gaming, 1 kHz, 26000 DPI", 26000.0, 1000.0),
        Mouse::usb("wired gaming, 2 kHz, 1600 DPI", 1600.0, 2000.0),
        Mouse::usb("wired gaming, 4 kHz, 1600 DPI", 1600.0, 4000.0),
        Mouse::usb("wired gaming, 8 kHz, 800 DPI", 800.0, 8000.0),
        Mouse::usb("wired gaming, 8 kHz, 1600 DPI", 1600.0, 8000.0),
        Mouse::usb("wired gaming, 8 kHz, 3200 DPI", 3200.0, 8000.0),
        Mouse::usb("wired gaming, 8 kHz, 30000 DPI", 30000.0, 8000.0),
        // Receivers: a packet in a hundred or so is resent
        Mouse::receiver("receiver, 125 Hz, 12-bit", 1000.0, 125.0, 0.01).limit(2047, true),
        Mouse::receiver("receiver, 250 Hz", 1600.0, 250.0, 0.01).limit(2047, true),
        Mouse::receiver("receiver, 500 Hz", 1600.0, 500.0, 0.01).limit(2047, true),
        Mouse::receiver("wireless gaming, 1 kHz, 800 DPI", 800.0, 1000.0, 0.01),
        Mouse::receiver("wireless gaming, 1 kHz, 1600 DPI", 1600.0, 1000.0, 0.01),
        Mouse::receiver("wireless gaming, 4 kHz, 1600 DPI", 1600.0, 4000.0, 0.01),
        Mouse::receiver("wireless gaming, 8 kHz, 3200 DPI", 3200.0, 8000.0, 0.01),
        // Bluetooth: Low Energy intervals from 7.5 to 15 ms, classic 11.25
        Mouse::bluetooth("Bluetooth, 7.5 ms", 1000.0, 7.5, 133.0),
        Mouse::bluetooth("Bluetooth, 11.25 ms", 1200.0, 11.25, 125.0),
        Mouse::bluetooth("Bluetooth, 15 ms, two a time", 1000.0, 15.0, 133.0),
        Mouse::bluetooth("Bluetooth, 15 ms, one a time", 1000.0, 15.0, 66.7),
        Mouse::bluetooth("Bluetooth, 11.25 ms, 4000 DPI", 4000.0, 11.25, 89.0),
        // Receivers with a low-energy link of their own
        Mouse::low_energy_receiver("low-energy receiver, 7.5 ms", 1000.0, 7.5),
        Mouse::low_energy_receiver("low-energy receiver, 11.25 ms", 1600.0, 11.25),
    ];
    // Computers that stamp less evenly: a busy USB hub, a virtual machine
    fleet.push(Mouse::usb("1 kHz behind a busy hub", 1600.0, 1000.0).noise_us(120.0));
    fleet.push(Mouse::usb("8 kHz on a busy computer", 1600.0, 8000.0).noise_us(80.0));
    // Sensors or firmware slower than the poll rate
    fleet.push(Mouse::usb("1 kHz port, 500 Hz firmware", 1600.0, 1000.0).sensor(500.0));
    fleet.push(Mouse::usb("1 kHz port, 750 Hz firmware", 1600.0, 1000.0).sensor(750.0));
    // ... whose timer drifts and wobbles across the polls
    fleet.push(
        Mouse::usb("2 kHz port, 1 kHz firmware, uneven", 1600.0, 2000.0)
            .sensor(999.7)
            .wobble_us(120.0),
    );
    fleet
}
