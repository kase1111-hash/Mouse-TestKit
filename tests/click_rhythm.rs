//! Lost clicks, looked for in the beat of the clicking: how often a mouse that
//! loses clicks is noticed, and how often a healthy one is accused.
//!
//! The hand is a **model**, not a recording: a beat of 150-1000 ms that is 4-25%
//! uneven from click to click, wanders and speeds up or slows down, and now and
//! then hesitates. How long people hesitate matters most, so there are two
//! kinds: any time up to two seconds, and mostly short waits, of which more end
//! near a whole beat. Some people click in groups, some start slowly or slow
//! down at the end. The rates below hold for these models; real hands will
//! differ, and one that skips whole beats looks exactly like a mouse that loses
//! clicks. That is why a gap is never more than a note or an open question.
//!
//! `cargo test --test click_rhythm -- --nocapture` prints the measured rates.
#[path = "support/sim.rs"]
mod sim;

use mouse_testkit::analysis::clicks::{too_many_gaps, ClickLog, Rhythm, CLICKS_TO_FIND_LOSSES};
use mouse_testkit::analysis::diagnostics::{Config, Phase, Report, Severity, Verdict};
use mouse_testkit::types::{MouseButton, MouseEvent};
use sim::{run_with, Rng};
use MouseButton::{Left, Right};

type Events = Vec<(f64, MouseEvent)>;

// ── The person at the button ───────────────────────────────────────────

/// How long somebody hesitates (s).
#[derive(Debug, Clone, Copy)]
enum Waits {
    /// Any time from 0.15 to 2 s.
    AnyLength,
    /// Mostly short: 0.1 s and a time that falls off with this mean.
    Short(f64),
}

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
    waits: Waits,
    /// Share of them whose first 2-5 beats of a button are 1.5-2.5 times as
    /// long, and the same for the last 2-4.
    slow_ends: f64,
}

const STEADY: People = People {
    name: "steady (5-10% uneven)",
    period_ms: (150.0, 600.0),
    uneven: (0.05, 0.10),
    in_groups: 0.0,
    hesitates: 0.03,
    waits: Waits::AnyLength,
    slow_ends: 0.0,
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
/// Like the instruction: one or two clicks a second, evenly.
const SLOW_CLOCK: People = People {
    name: "slow clock, short waits",
    period_ms: (500.0, 1000.0),
    uneven: (0.04, 0.08),
    waits: Waits::Short(0.3),
    ..STEADY
};
const SHORT_WAITS: People = People {
    name: "steady, short waits",
    waits: Waits::Short(0.3),
    ..STEADY
};
const USUAL_SHORT_WAITS: People = People {
    name: "usual, short waits",
    waits: Waits::Short(0.3),
    ..USUAL
};
const DISTRACTED: People = People {
    name: "distracted (waits twice as often)",
    hesitates: 0.06,
    waits: Waits::Short(0.4),
    ..STEADY
};
const SLOW_ENDS: People = People {
    name: "slow to start and to end",
    slow_ends: 1.0,
    ..STEADY
};
/// Everybody at once, whatever the instruction asks for.
const ANYBODY: People = People {
    name: "anybody (5-25%, 15% in groups)",
    uneven: (0.05, 0.25),
    in_groups: 0.15,
    slow_ends: 0.2,
    ..STEADY
};
const IN_GROUPS: People = People {
    name: "always in groups",
    in_groups: 1.0,
    ..ANYBODY
};

/// One person: the times of a click and the next.
struct Hand {
    people: People,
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
    /// Slower for so many beats, by this factor: at the start and the end.
    slow: [(usize, f64); 2],
}

impl Hand {
    fn new(people: People, rng: &mut Rng) -> Self {
        let (short, long) = people.period_ms;
        let period = short * (long / short).powf(rng.unit()) / 1000.0;
        let group = rng
            .chance(people.in_groups)
            .then(|| (rng.range(3.0, 6.5), rng.range(1.6, 6.0)));
        Hand {
            people,
            period,
            uneven: rng.range(people.uneven.0, people.uneven.1),
            hold: (0.35 * period).min(0.09),
            trend: rng.range(-0.25, 0.25),
            wander: rng.range(0.0, 0.03),
            hesitates: rng.range(0.0, people.hesitates),
            group,
            speed: 0.0,
            left_in_group: group.map_or(0.0, |(size, _)| size.round()),
            slow: [(0, 1.0); 2],
        }
    }

    /// Turns to the next button.
    fn begin(&mut self, rng: &mut Rng) {
        self.slow = [5.0, 4.0].map(|most| {
            if rng.chance(self.people.slow_ends) {
                (rng.range(2.0, most + 1.0) as usize, rng.range(1.5, 2.5))
            } else {
                (0, 1.0)
            }
        });
    }

    /// How long click `i` is held and when the next one comes (s), when
    /// `arrived` of `n` are on the counter.
    fn click(&mut self, i: usize, arrived: usize, n: usize, rng: &mut Rng) -> (f64, f64) {
        // Wide, so that some are as short as clicks that came late over a link
        let hold = self.hold * (0.35 * rng.normal()).exp();
        self.speed += self.trend / n as f64 + self.wander * rng.normal();
        let mut next = self.period * (self.speed + self.uneven * rng.normal()).exp();
        next = next.max(hold + 0.03);
        let [(first, slow_start), (last, slow_end)] = self.slow;
        if i < first {
            next *= slow_start;
        } else if arrived + last >= n {
            next *= slow_end;
        }
        if rng.chance(self.hesitates) {
            next += match self.people.waits {
                Waits::AnyLength => rng.range(0.15, 2.0),
                Waits::Short(mean) => 0.1 - mean * rng.unit().max(1e-9).ln(),
            };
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
    /// Only this button is worn.
    only: Option<MouseButton>,
    /// The link stalls this often per second, for 50 ms to 1.2 s; what was
    /// clicked meanwhile arrives at its end, all at once.
    stalls: f64,
    /// The program sees the display frame's time only.
    frames: bool,
}

/// `button` clicked until `n` clicks have arrived, from `t0` on. Counts the
/// lost ones between two that arrived in `lost`.
fn clicks(
    mouse: Mouse,
    hand: &mut Hand,
    button: MouseButton,
    n: usize,
    t0: f64,
    (rng, lost): (&mut Rng, &mut usize),
) -> Events {
    let loses = match mouse.only {
        Some(worn) if worn != button => 0.0,
        _ => mouse.loses,
    };
    let mut events = Events::new();
    let mut t = t0;
    hand.begin(rng);
    for i in 0..10 * n {
        let (hold, next) = hand.click(i, events.len() / 2 + 1, n, rng);
        if !rng.chance(loses) {
            events.push((t, MouseEvent::ButtonPress(button)));
            events.push((t + hold, MouseEvent::ButtonRelease(button)));
        } else if !events.is_empty() {
            *lost += 1;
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
    /// "None seen": every beat has its click, on every button.
    clean: f64,
    /// Gaps, not too many for a note...
    noted: f64,
    /// ... and more, which leave the step open.
    open: f64,
    /// No gap reported, and a button that cannot be judged.
    cannot_tell: f64,
    /// Of the runs that lost a click between two others: "None seen".
    missed: f64,
}

impl Rates {
    fn noticed(&self) -> f64 {
        self.noted + self.open
    }
}

/// `plan`: left and right clicks that have to arrive.
fn rates(people: People, mouse: Mouse, plan: (usize, usize), runs: usize) -> Rates {
    let mut rng = Rng(11);
    let mut count = [0usize; 5];
    let (mut lossy, mut missed) = (0, 0);
    for _ in 0..runs {
        let mut hand = Hand::new(people, &mut rng);
        let mut lost = 0;
        let mut events = clicks(mouse, &mut hand, Left, plan.0, 1.0, (&mut rng, &mut lost));
        if plan.1 > 0 {
            let t = events.last().unwrap().0 + 0.8;
            events.extend(clicks(
                mouse,
                &mut hand,
                Right,
                plan.1,
                t,
                (&mut rng, &mut lost),
            ));
        }
        let log = log_of(&events, mouse.frames);
        let of: Vec<Rhythm> = log.buttons().map(|b| log.rhythm(b)).collect();
        let gaps: usize = of.iter().map(|r| r.missing_after.len()).sum();
        let beats: usize = of.iter().map(|r| r.beats).sum();
        let result = if too_many_gaps(gaps, beats) {
            3
        } else if gaps > 0 {
            2
        } else if of.iter().any(|r| !r.is_decided()) {
            4
        } else {
            usize::from(of.iter().any(|r| !r.waits_after.is_empty()))
        };
        count[result] += 1;
        lossy += usize::from(lost > 0);
        missed += usize::from(lost > 0 && result == 0);
    }
    let percent = |n: usize| n as f64 * 100.0 / runs as f64;
    // "No clear sign" (longer gaps taken for the hand's, and named) is what is
    // left
    let [clean, waits, noted, open, cannot_tell] = count.map(percent);
    let rates = Rates {
        clean,
        noted,
        open,
        cannot_tell,
        missed: missed as f64 * 100.0 / lossy.max(1) as f64,
    };
    println!(
        "{:<34}{:>3}+{:<3}loses {:>2.0}%{}{}{}: none {:>5.1}  waits named {:>5.1}  noted {:>4.1}  open {:>5.1}  cannot tell {:>5.1}{}",
        people.name,
        plan.0,
        plan.1,
        mouse.loses * 100.0,
        mouse
            .only
            .map(|b| format!(" ({})", b.name()))
            .unwrap_or_default(),
        if mouse.stalls > 0.0 { " stalls" } else { "" },
        if mouse.frames { " frames" } else { "" },
        clean,
        waits,
        noted,
        open,
        cannot_tell,
        if lossy > 0 {
            format!("  none though one was lost {:.1}", rates.missed)
        } else {
            String::new()
        }
    );
    rates
}

const HEALTHY: Mouse = Mouse {
    loses: 0.0,
    only: None,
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
const SIXTY: (usize, usize) = (CLICKS_TO_FIND_LOSSES, 0);

#[test]
fn a_healthy_mouse_is_hardly_ever_accused() {
    // At most so many percent noted and left open in the check-up, and left
    // open after 60 clicks
    for (people, noted, open, open_at_sixty) in [
        (STEADY, 3.0, 0.4, 2.0),
        (USUAL, 3.0, 0.4, 2.0),
        (UNEVEN, 3.0, 0.6, 1.0),
        (QUICK, 2.0, 0.3, 0.8),
        (SLOW_CLOCK, 6.5, 0.8, 2.5),
        (SHORT_WAITS, 8.5, 1.0, 5.0),
        (USUAL_SHORT_WAITS, 7.5, 1.0, 5.0),
        (DISTRACTED, 13.0, 3.0, 11.0),
        (SLOW_ENDS, 3.5, 0.8, 2.5),
        (ANYBODY, 3.5, 2.0, 1.5),
        // Against the instruction, and it looks like a button that loses
        // every fourth or fifth click
        (IN_GROUPS, 4.0, 7.5, 2.5),
    ] {
        let r = rates(people, HEALTHY, CHECK_UP, 4000);
        assert!(r.noted <= noted && r.open <= open, "{r:?}");
        let r = rates(people, HEALTHY, SIXTY, 3000);
        assert!(r.open <= open_at_sixty, "{r:?}");
    }
    // Clicking steadily gives an answer, and more clicks accuse no more
    let r = rates(SLOW_CLOCK, HEALTHY, CHECK_UP, 4000);
    assert!(r.clean >= 75.0 && r.cannot_tell <= 4.0, "{r:?}");
    let r = rates(SHORT_WAITS, HEALTHY, (200, 0), 1000);
    assert!(r.open <= 3.0, "{r:?}");
}

#[test]
fn slow_clicks_at_the_start_or_the_end_are_not_lost_ones() {
    // Nothing else is wrong with this hand
    let people = People {
        uneven: (0.06, 0.06),
        hesitates: 0.0,
        ..SLOW_ENDS
    };
    for plan in [CHECK_UP, SIXTY] {
        let r = rates(people, HEALTHY, plan, 3000);
        assert!(r.noted <= 1.0 && r.open <= 0.2, "{r:?}");
    }
}

#[test]
fn clicks_in_no_beat_at_all_are_not_judged() {
    // Any time from 0.2 to 0.8 s between two clicks
    let mut rng = Rng(5);
    let (mut noted, mut open) = (0, 0);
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
        let gaps: usize = [Left, Right]
            .iter()
            .map(|&b| log.rhythm(b).missing_after.len())
            .sum();
        noted += usize::from(gaps == 1);
        open += usize::from(gaps > 1);
    }
    println!("no beat at all, 20+10: noted in {noted}, left open in {open} of {RUNS}");
    assert!(noted * 125 <= RUNS && open * 110 <= RUNS, "{noted} {open}");
}

#[test]
fn a_mouse_that_loses_clicks_is_noticed_in_most_runs() {
    for (people, mouse, plan, noticed) in [
        (STEADY, LOSES_1_IN_20, CHECK_UP, 52.0),
        (STEADY, LOSES_1_IN_10, CHECK_UP, 73.0),
        (STEADY, LOSES_1_IN_20, SIXTY, 72.0),
        (STEADY, LOSES_1_IN_10, SIXTY, 89.0),
        (SLOW_CLOCK, LOSES_1_IN_20, CHECK_UP, 60.0),
        (SLOW_CLOCK, LOSES_1_IN_10, CHECK_UP, 80.0),
        (SLOW_CLOCK, LOSES_1_IN_20, SIXTY, 85.0),
        (USUAL, LOSES_1_IN_20, CHECK_UP, 35.0),
        (USUAL, LOSES_1_IN_10, CHECK_UP, 45.0),
        (USUAL, LOSES_1_IN_20, SIXTY, 50.0),
        (USUAL, LOSES_1_IN_10, SIXTY, 61.0),
        (QUICK, LOSES_1_IN_10, SIXTY, 70.0),
    ] {
        let r = rates(people, mouse, plan, 2500);
        assert!(r.noticed() >= noticed, "{r:?}");
        // "None seen" is only said when that is so
        assert!(r.missed <= 0.2, "{r:?}");
        // ... and what it promises holds: a button that loses 1 click in 20
        // loses one of 60 in 95% of runs
        if plan == SIXTY {
            assert!(r.clean <= 5.5, "{r:?}");
        }
    }
}

#[test]
fn a_button_that_loses_many_is_not_let_off() {
    let worn = |only, loses| Mouse {
        only: Some(only),
        loses,
        ..HEALTHY
    };
    // The left button, and the right one with its ten clicks
    for (mouse, noticed) in [
        (worn(Left, 0.1), 60.0),
        (worn(Left, 0.2), 72.0),
        (worn(Left, 0.3), 68.0),
        (worn(Left, 0.4), 58.0),
        (worn(Right, 0.1), 32.0),
        (worn(Right, 0.2), 38.0),
        (worn(Right, 0.3), 34.0),
        (worn(Right, 0.4), 28.0),
    ] {
        let r = rates(STEADY, mouse, CHECK_UP, 2500);
        assert!(r.noticed() >= noticed && r.missed <= 0.2, "{r:?}");
    }
}

#[test]
fn a_stalling_link_does_not_look_like_lost_clicks() {
    // Every 5 s the link is gone for up to 1.2 s and delivers late
    let calm = People {
        hesitates: 0.0,
        ..STEADY
    };
    for (people, noted, open) in [(calm, 1.0, 0.3), (USUAL, 3.0, 0.5)] {
        let mouse = Mouse {
            stalls: 0.2,
            ..HEALTHY
        };
        let r = rates(people, mouse, CHECK_UP, 4000);
        assert!(r.noted <= noted && r.open <= open, "{r:?}");
        let r = rates(people, mouse, SIXTY, 2500);
        assert!(r.noted <= 4.0 && r.open <= 2.0, "{r:?}");
    }
}

#[test]
fn frame_times_are_good_enough() {
    let frames = |mouse: Mouse| Mouse {
        frames: true,
        ..mouse
    };
    for people in [STEADY, USUAL] {
        let r = rates(people, frames(HEALTHY), CHECK_UP, 4000);
        assert!(r.noted <= 3.0 && r.open <= 0.5, "{r:?}");
    }
    let r = rates(STEADY, frames(LOSES_1_IN_10), SIXTY, 2500);
    assert!(r.noticed() >= 85.0 && r.missed <= 0.2, "{r:?}");
}

// ── The whole check-up ─────────────────────────────────────────────────

fn check_up(people: People, mouse: Mouse, seed: u64) -> Report {
    let mut rng = Rng(seed);
    let mut hand = Hand::new(people, &mut rng);
    run_with(Config::default(), |phase, t0, _| match phase {
        Phase::Clicks => {
            let mut lost = 0;
            let mut events = clicks(mouse, &mut hand, Left, 20, t0 + 1.0, (&mut rng, &mut lost));
            let t = events.last().unwrap().0 + 0.8;
            events.extend(clicks(
                mouse,
                &mut hand,
                Right,
                10,
                t,
                (&mut rng, &mut lost),
            ));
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
