//! Lost clicks, looked for in the beat of the clicking: how often a mouse that
//! loses clicks is noticed, and how often a healthy one is accused.
//!
//! The hand is a **model**, not a recording: a beat of 150-600 ms that is 5-25%
//! uneven from click to click, wanders and speeds up or slows down, and now and
//! then hesitates for any length of time. Some people click in groups. The
//! rates below hold for this model; real hands will differ, and one that skips
//! whole beats looks exactly like a mouse that loses clicks. That is why a gap
//! is never more than a note or an open question.
//!
//! `cargo test --test click_rhythm -- --nocapture` prints the measured rates.
#[path = "support/sim.rs"]
mod sim;

use mouse_testkit::analysis::clicks::{ClickLog, Rhythm};
use mouse_testkit::analysis::diagnostics::{Config, Phase, Report, Severity, Verdict};
use mouse_testkit::types::{MouseButton, MouseEvent};
use sim::{run_with, Rng};
use MouseButton::{Left, Right};

type Events = Vec<(f64, MouseEvent)>;

// ── The person at the button ───────────────────────────────────────────

/// A kind of people; every run draws one of them.
#[derive(Debug, Clone, Copy)]
struct People {
    name: &'static str,
    period_ms: (f64, f64),
    /// How uneven the time from click to click is (of its logarithm).
    uneven: (f64, f64),
    /// Share of them who click in groups of 3-6 with a pause in between.
    in_groups: f64,
    /// Hesitations per click, drawn from 0 to this.
    hesitates: f64,
}

const STEADY: People = People {
    name: "steady (5-10% uneven)",
    period_ms: (150.0, 600.0),
    uneven: (0.05, 0.10),
    in_groups: 0.0,
    hesitates: 0.03,
};
const USUAL: People = People {
    name: "usual (10-15%)",
    uneven: (0.10, 0.15),
    ..STEADY
};
const UNEVEN: People = People {
    name: "uneven (15-25%)",
    uneven: (0.15, 0.25),
    ..STEADY
};
const QUICK: People = People {
    name: "quick (90-250 ms)",
    period_ms: (90.0, 250.0),
    uneven: (0.05, 0.15),
    ..STEADY
};
/// Everybody at once, whatever the instruction asks for.
const ANYBODY: People = People {
    name: "anybody (5-25%, 15% in groups)",
    uneven: (0.05, 0.25),
    in_groups: 0.15,
    ..STEADY
};
const IN_GROUPS: People = People {
    name: "always in groups",
    in_groups: 1.0,
    ..ANYBODY
};

/// One person: the times of a click and the next.
struct Hand {
    period: f64,
    uneven: f64,
    hold: f64,
    /// Speeding up or slowing down over the run, and wandering.
    trend: f64,
    wander: f64,
    hesitates: f64,
    /// Clicks in a group and the pause after it, in beats.
    group: Option<(f64, f64)>,
    // State
    speed: f64,
    left_in_group: f64,
}

impl Hand {
    fn new(people: People, rng: &mut Rng) -> Self {
        let (short, long) = people.period_ms;
        let period = short * (long / short).powf(rng.unit()) / 1000.0;
        let group = rng
            .chance(people.in_groups)
            .then(|| (rng.range(3.0, 6.5), rng.range(1.6, 6.0)));
        Hand {
            period,
            uneven: rng.range(people.uneven.0, people.uneven.1),
            hold: (0.35 * period).min(0.09),
            trend: rng.range(-0.25, 0.25),
            wander: rng.range(0.0, 0.03),
            hesitates: rng.range(0.0, people.hesitates),
            group,
            speed: 0.0,
            left_in_group: group.map_or(0.0, |(size, _)| size.round()),
        }
    }

    /// How long this click is held and when the next one comes (s), in a run
    /// of `n`.
    fn click(&mut self, n: usize, rng: &mut Rng) -> (f64, f64) {
        let hold = self.hold * (0.15 * rng.normal()).exp();
        self.speed += self.trend / n as f64 + self.wander * rng.normal();
        let mut next = self.period * (self.speed + self.uneven * rng.normal()).exp();
        next = next.max(hold + 0.03);
        if rng.chance(self.hesitates) {
            next += rng.range(0.15, 2.0);
        }
        if let Some((size, pause)) = self.group {
            self.left_in_group -= 1.0;
            if self.left_in_group < 1.0 {
                next *= pause * (0.2 * rng.normal()).exp();
                self.left_in_group = (size + 0.7 * rng.normal()).round().max(2.0);
            }
        }
        (hold, next)
    }
}

// ── The mouse ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
struct Mouse {
    /// This share of the clicks never arrives.
    loses: f64,
    /// The link stalls this often per second, for 50 ms to 1.2 s; what was
    /// clicked meanwhile arrives at its end, all at once.
    stalls: f64,
    /// The program sees the display frame's time only.
    frames: bool,
}

/// `button` clicked until `n` clicks have arrived, from `t0` on.
fn clicks(
    mouse: Mouse,
    hand: &mut Hand,
    button: MouseButton,
    n: usize,
    t0: f64,
    rng: &mut Rng,
) -> Events {
    let mut events = Events::new();
    let mut t = t0;
    for _ in 0..10 * n {
        let (hold, next) = hand.click(n, rng);
        if !rng.chance(mouse.loses) {
            events.push((t, MouseEvent::ButtonPress(button)));
            events.push((t + hold, MouseEvent::ButtonRelease(button)));
        }
        if events.len() == 2 * n {
            break;
        }
        t += next;
    }
    over_the_link(mouse, events, rng)
}

fn over_the_link(mouse: Mouse, mut events: Events, rng: &mut Rng) -> Events {
    let end = events.last().map_or(0.0, |e| e.0);
    let mut from = events.first().map_or(0.0, |e| e.0);
    let mut stalls = Vec::new();
    while mouse.stalls > 0.0 && from < end {
        from += -rng.unit().max(1e-9).ln() / mouse.stalls;
        let to = from + rng.range(0.05, 1.2);
        stalls.push((from, to));
        from = to;
    }
    let mut last = f64::MIN;
    for (t, _) in &mut events {
        if let Some((_, to)) = stalls.iter().find(|(from, to)| (*from..*to).contains(t)) {
            *t = *to;
        }
        if mouse.frames {
            *t = (*t * 60.0).ceil() / 60.0;
        } else {
            *t = t.max(last + 0.001);
        }
        last = *t;
    }
    events
}

fn log_of(events: &Events, frames: bool) -> ClickLog {
    let mut log = ClickLog::new(&Config {
        timing_reliable: !frames,
        ..Config::default()
    });
    for (t, event) in events {
        match *event {
            MouseEvent::ButtonPress(b) => log.press(*t, b),
            MouseEvent::ButtonRelease(b) => {
                log.release(*t, b);
            }
            _ => {}
        }
    }
    log
}

// ── Rates ──────────────────────────────────────────────────────────────

/// Percentages of the runs.
#[derive(Debug, Clone, Copy)]
struct Rates {
    /// No gap, and the beat even enough to say so.
    clean: f64,
    one_gap: f64,
    more_gaps: f64,
    /// Not even enough (left button).
    cannot_tell: f64,
}

impl Rates {
    fn noticed(&self) -> f64 {
        self.one_gap + self.more_gaps
    }
}

/// `plan`: left and right clicks that have to arrive.
fn rates(people: People, mouse: Mouse, plan: (usize, usize), runs: usize) -> Rates {
    let mut rng = Rng(11);
    let mut count = [0usize; 4];
    for _ in 0..runs {
        let mut hand = Hand::new(people, &mut rng);
        let mut events = clicks(mouse, &mut hand, Left, plan.0, 1.0, &mut rng);
        if plan.1 > 0 {
            let t = events.last().unwrap().0 + 0.8;
            events.extend(clicks(mouse, &mut hand, Right, plan.1, t, &mut rng));
        }
        let log = log_of(&events, mouse.frames);
        let of: Vec<Rhythm> = [Left, Right].iter().map(|&b| log.rhythm(b)).collect();
        let gaps: usize = of.iter().map(|r| r.missing_after.len()).sum();
        count[match gaps {
            0 if of[0].is_decided() => 0,
            0 => 3,
            1 => 1,
            _ => 2,
        }] += 1;
    }
    let percent = |n: usize| n as f64 * 100.0 / runs as f64;
    let rates = Rates {
        clean: percent(count[0]),
        one_gap: percent(count[1]),
        more_gaps: percent(count[2]),
        cannot_tell: percent(count[3]),
    };
    println!(
        "{:<32}{:>3}+{:<3} loses {:>4.0}%  stalls {:<4}{:<7}: clean {:>5.1}  one gap {:>5.1}  more {:>5.1}  cannot tell {:>5.1}",
        people.name,
        plan.0,
        plan.1,
        mouse.loses * 100.0,
        mouse.stalls,
        if mouse.frames { " frames" } else { "" },
        rates.clean,
        rates.one_gap,
        rates.more_gaps,
        rates.cannot_tell
    );
    rates
}

const HEALTHY: Mouse = Mouse {
    loses: 0.0,
    stalls: 0.0,
    frames: false,
};
const LOSES_1_IN_20: Mouse = Mouse {
    loses: 0.05,
    ..HEALTHY
};
const LOSES_1_IN_10: Mouse = Mouse {
    loses: 0.1,
    ..HEALTHY
};
/// What the check-up asks for, and a run on the Click Response page.
const CHECK_UP: (usize, usize) = (20, 10);
const SIXTY: (usize, usize) = (60, 0);

#[test]
fn a_healthy_mouse_is_hardly_ever_accused() {
    for (people, one, more) in [
        (STEADY, 4.0, 0.3),
        (USUAL, 4.0, 0.3),
        (UNEVEN, 4.0, 1.0),
        (QUICK, 4.0, 0.3),
        (ANYBODY, 4.0, 1.0),
        (IN_GROUPS, 5.0, 3.0),
    ] {
        let r = rates(people, HEALTHY, CHECK_UP, 6000);
        assert!(r.one_gap <= one && r.more_gaps <= more, "{r:?}");
        let r = rates(people, HEALTHY, SIXTY, 4000);
        assert!(r.one_gap <= one && r.more_gaps <= 1.6, "{r:?}");
    }
    // Clicking steadily gives an answer
    assert!(rates(STEADY, HEALTHY, CHECK_UP, 4000).clean >= 90.0);
}

#[test]
fn clicks_in_no_beat_at_all_are_not_judged() {
    // Any time from 0.2 to 0.8 s between two clicks
    let mut rng = Rng(5);
    let mut accused = 0;
    const RUNS: usize = 10_000;
    for _ in 0..RUNS {
        let mut events = Events::new();
        let mut t = 1.0;
        for button in [[Left; 20].as_slice(), &[Right; 10]].concat() {
            events.push((t, MouseEvent::ButtonPress(button)));
            events.push((t + 0.1, MouseEvent::ButtonRelease(button)));
            t += rng.range(0.2, 0.8);
        }
        let log = log_of(&events, false);
        accused += usize::from([Left, Right].iter().any(|&b| {
            let rhythm = log.rhythm(b);
            !rhythm.missing_after.is_empty()
        }));
    }
    println!("no beat at all, 20+10: a gap or more in {accused} of {RUNS}");
    assert!(accused * 200 <= RUNS, "{accused}");
}

#[test]
fn a_mouse_that_loses_clicks_is_noticed_in_most_runs() {
    for people in [STEADY, USUAL, ANYBODY] {
        rates(people, LOSES_1_IN_20, CHECK_UP, 4000);
        rates(people, LOSES_1_IN_10, CHECK_UP, 4000);
        rates(people, LOSES_1_IN_20, SIXTY, 4000);
        rates(people, LOSES_1_IN_10, SIXTY, 4000);
    }
    for (people, mouse, plan, noticed) in [
        (STEADY, LOSES_1_IN_20, CHECK_UP, 50.0),
        (STEADY, LOSES_1_IN_10, CHECK_UP, 68.0),
        (STEADY, LOSES_1_IN_20, SIXTY, 70.0),
        (STEADY, LOSES_1_IN_10, SIXTY, 85.0),
        (USUAL, LOSES_1_IN_20, SIXTY, 50.0),
        (USUAL, LOSES_1_IN_10, SIXTY, 60.0),
        (QUICK, LOSES_1_IN_10, SIXTY, 70.0),
    ] {
        let r = rates(people, mouse, plan, 4000);
        assert!(r.noticed() >= noticed, "{r:?}");
    }
    // A button that loses very many is not passed either
    for loses in [0.25, 0.4] {
        let r = rates(STEADY, Mouse { loses, ..HEALTHY }, CHECK_UP, 4000);
        assert!(r.clean <= 3.0, "{r:?}");
    }
}

#[test]
fn a_stalling_link_does_not_look_like_lost_clicks() {
    // Every 5 s the link is gone for up to 1.2 s and delivers late
    let calm = People {
        hesitates: 0.0,
        ..STEADY
    };
    for people in [calm, USUAL] {
        let mouse = Mouse {
            stalls: 0.2,
            ..HEALTHY
        };
        let r = rates(people, mouse, CHECK_UP, 6000);
        assert!(r.one_gap <= 4.0 && r.more_gaps <= 0.5, "{r:?}");
        let r = rates(people, mouse, SIXTY, 4000);
        assert!(r.one_gap <= 4.0 && r.more_gaps <= 1.6, "{r:?}");
    }
}

#[test]
fn frame_times_are_good_enough() {
    let frames = |mouse: Mouse| Mouse {
        frames: true,
        ..mouse
    };
    for people in [STEADY, USUAL] {
        let r = rates(people, frames(HEALTHY), CHECK_UP, 6000);
        assert!(r.one_gap <= 4.0 && r.more_gaps <= 0.5, "{r:?}");
    }
    let r = rates(STEADY, frames(LOSES_1_IN_10), SIXTY, 4000);
    assert!(r.noticed() >= 80.0, "{r:?}");
}

// ── The whole check-up ─────────────────────────────────────────────────

fn check_up(people: People, mouse: Mouse, seed: u64) -> Report {
    let mut rng = Rng(seed);
    let mut hand = Hand::new(people, &mut rng);
    run_with(Config::default(), |phase, t0, _| match phase {
        Phase::Clicks => {
            let mut events = clicks(mouse, &mut hand, Left, 20, t0 + 1.0, &mut rng);
            let t = events.last().unwrap().0 + 0.8;
            events.extend(clicks(mouse, &mut hand, Right, 10, t, &mut rng));
            events
        }
        _ => Events::new(),
    })
}

#[test]
fn the_check_up_notes_one_gap_and_leaves_more_open() {
    let (mut noted, mut open) = (0, 0);
    for seed in 0..150 {
        let r = check_up(STEADY, LOSES_1_IN_10, seed);
        let gaps: usize = r
            .metrics
            .buttons
            .iter()
            .map(|b| b.rhythm.missing_after.len())
            .sum();
        let of_clicks = || r.findings.iter().filter(|f| f.phase == Phase::Clicks);
        // Never more than a question: the hand may have done it
        assert!(of_clicks().all(|f| f.severity == Severity::Info));
        assert_ne!(r.verdict, Verdict::Attention);
        let finding = |title: &str| of_clicks().find(|f| f.title == title);
        match gaps {
            0 => {
                assert!(finding("A click may be missing").is_none());
                assert!(finding("Possible lost clicks").is_none());
            }
            1 => {
                noted += 1;
                let f = finding("A click may be missing").unwrap();
                assert!(!f.undecided && !r.untested.contains(&Phase::Clicks));
            }
            _ => {
                open += 1;
                let f = finding("Possible lost clicks").unwrap();
                assert!(f.undecided && r.untested.contains(&Phase::Clicks));
                assert!(r
                    .undecided_lines()
                    .iter()
                    .any(|line| line.contains("clicks seem to be missing: after ")));
            }
        }
    }
    assert!(noted >= 20 && open >= 45, "{noted} noted, {open} open");
}
