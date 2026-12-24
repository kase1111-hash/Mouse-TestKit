//! DPI Accuracy, Acceleration and Angle Snapping on a fleet of simulated
//! mice: a healthy mouse is never blamed, whatever its rate, DPI, link and
//! report format and however the hand moves it, and each fault is found or
//! the run honestly called inconclusive.

#[path = "support/sim.rs"]
mod sim;

use mouse_testkit::analysis::acceleration::{
    analyze_strokes, select_passes, stroke_sample, AccelAnalysis, AccelVerdict, StrokeSample,
};
use mouse_testkit::analysis::angle_snap::{AngleSnapAnalysis, Lines, SnapVerdict};
use mouse_testkit::analysis::dpi::{
    dpi_from_counts, judge, net_counts, spoiled_by_clipping, summarize, DpiVerdict,
};
use mouse_testkit::analysis::strokes::{Stroke, StrokeSegmenter};
use mouse_testkit::analysis::stutter::{ClipCheck, Clipping};
use sim::{always_up, fleet, min_jerk, pass, reports, Motion, Mouse, Rng};
use std::collections::VecDeque;
use std::f64::consts::TAU;

/// Pause that ends a stroke, as in both programs.
const GAP_S: f64 = 0.25;

/// Feed `motion` as the programs do, a frame at a time up to `until`, and
/// advance time after each; returns the strokes it ended.
fn feed(segmenter: &mut StrokeSegmenter, motion: &[Motion], from: f64, until: f64) -> Vec<Stroke> {
    let mut out = Vec::new();
    let mut motion = motion.iter().peekable();
    for frame in 1..=((until - from) * 60.0).ceil() as usize {
        let now = (from + frame as f64 / 60.0).min(until);
        while let Some(m) = motion.next_if(|m| m.t <= now) {
            out.extend(segmenter.feed(m.t, m.dx, m.dy));
        }
        out.extend(segmenter.tick(now));
    }
    out
}

// ── Acceleration ───────────────────────────────────────────────────────

/// How a hand makes slow and then fast passes over one distance.
#[derive(Clone, Copy)]
struct Passes {
    mm: f64,
    /// Average speeds of the slow and the fast passes, in m/s...
    slow: f64,
    fast: f64,
    /// ... how many of each are made...
    each: usize,
    /// ... and whether they go there and back, or one way with the mouse
    /// lifted back in the pause.
    slow_turns: bool,
    fast_turns: bool,
    angle: f64,
    /// Fast passes go this far over the mark and are brought back...
    overshoot_mm: f64,
    /// ... after this long a rest, in s.
    correct_after: f64,
    /// This many slow passes, from the first, halt halfway...
    halting: usize,
    /// ... for so long, in s.
    halt: f64,
    /// Every pass is corrected by this much after a pause.
    settle_mm: f64,
    /// Rest between two passes, in s.
    pause: f64,
    /// Trembling of the hand all along, in mm.
    tremor_mm: f64,
    /// Standard deviation of the length of a pass (missing the mark), in %.
    sloppy_pct: f64,
}

const PASSES: Passes = Passes {
    mm: 200.0,
    slow: 0.1,
    fast: 0.6,
    each: 5,
    slow_turns: true,
    fast_turns: true,
    angle: 5.0,
    overshoot_mm: 0.0,
    correct_after: 0.0,
    halting: 0,
    halt: 0.0,
    settle_mm: 0.0,
    pause: 1.0,
    tremor_mm: 0.0,
    sloppy_pct: 0.0,
};

/// The strokes of a run and the clipping seen in it. `gain`: counts the
/// sensor reports per count of movement, by speed (m/s).
fn accel_strokes(
    mouse: &Mouse,
    how: Passes,
    gain: impl Fn(f64) -> f64,
    seed: u64,
) -> (Vec<StrokeSample>, Option<Clipping>) {
    const STEP: f64 = 0.0005;
    let mut rng = Rng(seed);
    let mut segmenter = StrokeSegmenter::new(GAP_S);
    let mut clip = ClipCheck::new();
    let (mut t0, mut out) = (0.0, Vec::new());
    // On the end mark: the next pass goes back, unless the mouse is lifted
    let mut far = false;
    for i in 0..2 * how.each {
        let is_fast = i >= how.each;
        let turns = if is_fast {
            how.fast_turns
        } else {
            how.slow_turns
        };
        far &= turns;
        let speed = if is_fast { how.fast } else { how.slow };
        let overshoot = if is_fast { how.overshoot_mm } else { 0.0 };
        let mm = how.mm * (1.0 + how.sloppy_pct / 100.0 * rng.normal());
        let secs = how.mm / 1000.0 / speed;
        let angle = how.angle + if far { 180.0 } else { 0.0 };
        far = turns && !far;
        let (sin, cos) = angle.to_radians().sin_cos();
        let line = pass(mm + overshoot, angle, secs, 2.0);
        let halt = if i < how.halting { how.halt } else { 0.0 };
        let hand = |t: f64| {
            let (x, y) = if halt > 0.0 {
                let half = secs / 2.0;
                let second = min_jerk((t - half - halt) / half);
                let along = mm / 2.0 * (min_jerk(t / half) + second);
                (along * cos, along * sin)
            } else {
                line(t)
            };
            let back = overshoot * min_jerk((t - secs * 0.97 - how.correct_after) / 0.22)
                + how.settle_mm * min_jerk((t - secs - 0.6) / 0.15);
            let wave = |hz: f64| how.tremor_mm * (TAU * hz * (t + t0)).sin();
            (x - back * cos + wave(9.1), y - back * sin + wave(8.3))
        };
        // What the sensor makes of the movement
        let total = secs + halt + how.correct_after + how.pause;
        let steps = (total / STEP) as usize + 1;
        let mut last = hand(0.0);
        let mut seen = last;
        let mut table = Vec::with_capacity(steps);
        for k in 1..=steps {
            table.push(seen);
            let now = hand(k as f64 * STEP);
            let (dx, dy) = (now.0 - last.0, now.1 - last.1);
            let g = gain(dx.hypot(dy) / 1000.0 / STEP);
            seen = (seen.0 + dx * g, seen.1 + dy * g);
            last = now;
        }
        let at = |t: f64| {
            let k = (t / STEP).max(0.0);
            let (a, b) = (k as usize, k.fract());
            let p = table[a.min(steps - 1)];
            let q = table[(a + 1).min(steps - 1)];
            (p.0 + (q.0 - p.0) * b, p.1 + (q.1 - p.1) * b)
        };
        let motion = reports(mouse, t0, total, &at, &always_up, &mut rng);
        for m in &motion {
            clip.feed(m.dx, m.dy);
        }
        out.extend(feed(&mut segmenter, &motion, t0, t0 + total));
        t0 += total;
    }
    out.extend(segmenter.flush());
    (
        out.iter().filter_map(stroke_sample).collect(),
        clip.clipping(),
    )
}

fn accel_run(
    mouse: &Mouse,
    how: Passes,
    gain: impl Fn(f64) -> f64,
    seed: u64,
) -> (usize, AccelAnalysis) {
    let (strokes, clipping) = accel_strokes(mouse, how, gain, seed);
    let analysis = analyze_strokes(&strokes, clipping)
        .unwrap_or_else(|| panic!("{}: no verdict from {} strokes", mouse.name, strokes.len()));
    (select_passes(&strokes).passes.len(), analysis)
}

/// Every healthy mouse: all passes used, whatever else the hand did, and the
/// same counts from slow and fast ones.
fn assert_no_acceleration(what: &str, how: Passes) {
    for (seed, mouse) in fleet().iter().enumerate() {
        let (passes, a) = accel_run(mouse, how, |_| 1.0, seed as u64 + 1);
        let context = format!("{what}, {}: {a:?}", mouse.name);
        assert_eq!(passes, 2 * how.each, "{context}");
        assert_eq!(a.verdict, AccelVerdict::NoAcceleration, "{context}");
        assert!((a.factor - 1.0).abs() < 0.05, "{context}");
    }
}

#[test]
fn no_acceleration_on_healthy_mice() {
    assert_no_acceleration("plain passes", PASSES);
    // Diagonal and slow: a report holds one count, on one axis or the other
    let diagonal = Passes {
        slow: 0.06,
        fast: 0.4,
        angle: 40.0,
        ..PASSES
    };
    assert_no_acceleration("diagonal passes", diagonal);
}

#[test]
fn corrections_at_the_mark_are_not_acceleration() {
    let overshoot = Passes {
        overshoot_mm: 20.0,
        ..PASSES
    };
    assert_no_acceleration("overshoot", overshoot);
    for settle_mm in [2.0, 6.0] {
        let settle = Passes {
            overshoot_mm: 5.0,
            settle_mm,
            pause: 1.3,
            ..PASSES
        };
        assert_no_acceleration("corrected after a pause", settle);
    }
}

#[test]
fn an_overshoot_corrected_after_a_moment_is_not_acceleration() {
    // The hand looks where it ended before it moves back to the mark
    for (overshoot_mm, correct_after) in [(20.0, 0.3), (40.0, 0.3), (40.0, 0.45)] {
        let how = Passes {
            overshoot_mm,
            correct_after,
            ..PASSES
        };
        assert_no_acceleration("looked, then corrected", how);
    }
}

#[test]
fn a_slow_pass_that_halts_is_one_pass() {
    // (three passes of each kind are the fewest allowed)
    for (each, halting) in [(5, 4), (3, 1), (3, 2)] {
        for halt in [0.3, 0.6, 0.9] {
            let how = Passes {
                each,
                halting,
                halt,
                ..PASSES
            };
            assert_no_acceleration("halted halfway", how);
        }
    }
}

#[test]
fn a_small_acceleration_is_left_open() {
    for (seed, mouse) in fleet().iter().enumerate() {
        for more in [0.1, 0.13, -0.1] {
            let gain = |v: f64| 1.0 + more * ((v - 0.1) / 0.5).clamp(0.0, 1.0);
            let (_, a) = accel_run(mouse, PASSES, gain, seed as u64 + 1);
            let context = format!("{} {more}: {a:?}", mouse.name);
            // Reports at their limit explain missing counts as well
            let full = more < 0.0 && matches!(a.verdict, AccelVerdict::ReportsFull(_));
            assert!(
                full || a.verdict == AccelVerdict::SmallDifference,
                "{context}"
            );
        }
    }
}

#[test]
fn a_trembling_hand_still_gets_a_verdict() {
    for tremor_mm in [0.02, 0.05, 0.1] {
        let how = Passes {
            tremor_mm,
            ..PASSES
        };
        assert_no_acceleration("trembling between passes", how);
    }
    let both = Passes {
        overshoot_mm: 5.0,
        settle_mm: 3.0,
        pause: 1.3,
        tremor_mm: 0.05,
        ..PASSES
    };
    assert_no_acceleration("trembling and correcting", both);
}

#[test]
fn very_slow_passes_stay_in_one_piece() {
    for (tremor_mm, pause) in [(0.0, 1.0), (0.05, 1.0)] {
        let how = Passes {
            mm: 100.0,
            slow: 0.02,
            fast: 0.4,
            tremor_mm,
            pause,
            ..PASSES
        };
        assert_no_acceleration("5 s for 10 cm", how);
    }
}

#[test]
fn missing_the_mark_is_not_acceleration() {
    // Without marks a hand's passes differ by a few percent - or by a lot
    let (mut runs, mut alarms) = (0, 0);
    for (seed, mouse) in fleet().iter().step_by(3).enumerate() {
        for (sloppy_pct, seeds) in [(4.0, 3), (12.0, 6)] {
            for k in 0..seeds {
                let how = Passes {
                    sloppy_pct,
                    ..PASSES
                };
                let (_, a) = accel_run(mouse, how, |_| 1.0, 100 * seed as u64 + k + 1);
                let alarm = matches!(
                    a.verdict,
                    AccelVerdict::Acceleration | AccelVerdict::LosesCounts
                );
                assert!(!alarm || sloppy_pct > 5.0, "{}: {:?}", mouse.name, a);
                runs += 1;
                alarms += usize::from(alarm);
            }
        }
    }
    assert!(alarms * 33 <= runs, "{alarms} alarms in {runs} runs");
}

#[test]
fn acceleration_is_found_at_every_rate_and_dpi() {
    for (dpi, hz) in [
        (400.0, 125.0),
        (800.0, 1000.0),
        (1600.0, 500.0),
        (3200.0, 8000.0),
        (26_000.0, 1000.0),
    ] {
        let mouse = Mouse::usb("accelerated", dpi, hz);
        for more in [0.25, 0.5, 1.0, 5.0] {
            for how in [
                PASSES,
                Passes {
                    overshoot_mm: 10.0,
                    settle_mm: 2.0,
                    pause: 1.3,
                    ..PASSES
                },
            ] {
                let gain = |v: f64| 1.0 + more * ((v - 0.1) / 0.5).clamp(0.0, 1.0);
                let (_, a) = accel_run(&mouse, how, gain, 7);
                let context = format!("{dpi} DPI, {hz} Hz, +{more}: {a:?}");
                assert_eq!(a.verdict, AccelVerdict::Acceleration, "{context}");
            }
        }
    }
}

#[test]
fn a_sensor_that_is_outrun_loses_counts() {
    // It reports nothing above its speed limit, so that a fast pass brings
    // few counts and looks slow if its speed is taken from them
    for (dpi, hz) in [(800.0, 125.0), (1000.0, 500.0), (3200.0, 1000.0)] {
        let mouse = Mouse::usb("old sensor", dpi, hz);
        for (limit, fast) in [(0.5, 0.4), (0.5, 0.6), (0.5, 0.8), (0.76, 0.6), (0.76, 0.8)] {
            for settle_mm in [0.0, 2.0] {
                let how = Passes {
                    fast,
                    settle_mm,
                    pause: 1.3,
                    ..PASSES
                };
                let gain = |v: f64| if v > limit { 0.0 } else { 1.0 };
                let (_, a) = accel_run(&mouse, how, gain, 3);
                let context = format!("{dpi} DPI, limit {limit}, {fast} m/s: {a:?}");
                assert_eq!(a.verdict, AccelVerdict::LosesCounts, "{context}");
            }
        }
    }
}

#[test]
fn passes_made_one_way_are_judged_like_there_and_back() {
    let ways = [(true, false), (false, true), (false, false)];
    for (seed, mouse) in fleet().iter().enumerate() {
        let (slow_turns, fast_turns) = ways[seed % 3];
        for each in [4, 5] {
            let how = Passes {
                each,
                slow_turns,
                fast_turns,
                pause: 1.3,
                ..PASSES
            };
            let judge = |gain: &dyn Fn(f64) -> f64| {
                let (passes, a) = accel_run(mouse, how, gain, seed as u64 + 1);
                assert_eq!(passes, 2 * each, "{}: {a:?}", mouse.name);
                a.verdict
            };
            let context = format!("{}, {each} each, {slow_turns} {fast_turns}", mouse.name);
            assert_eq!(judge(&|_| 1.0), AccelVerdict::NoAcceleration, "{context}");
            // A sensor that loses counts at speed, all but `keeps` of them
            for keeps in [0.3, 0.45] {
                let verdict = judge(&|v| if v > 0.5 { keeps } else { 1.0 });
                // (reports at their limit explain missing counts as well)
                let full = matches!(verdict, AccelVerdict::ReportsFull(_));
                assert!(
                    full || verdict == AccelVerdict::LosesCounts,
                    "{context}, keeps {keeps}: {verdict:?}"
                );
            }
            let doubled = judge(&|v| 1.0 + ((v - 0.15) / 0.6).clamp(0.0, 1.0));
            assert_eq!(doubled, AccelVerdict::Acceleration, "{context}");
        }
    }
}

#[test]
fn full_reports_are_not_blamed_on_the_sensor() {
    // (paused long enough for a mouse that lags to catch up)
    let fast = Passes {
        fast: 0.5,
        pause: 2.0,
        ..PASSES
    };
    for (dpi, hz, limit) in [
        (1600.0, 125.0, 127),
        (2400.0, 125.0, 127),
        (12_000.0, 1000.0, 127),
        (26_000.0, 125.0, 2047),
    ] {
        let mouse = Mouse::usb("full reports", dpi, hz).limit(limit, false);
        let (_, a) = accel_run(&mouse, fast, |_| 1.0, 5);
        assert!(
            matches!(a.verdict, AccelVerdict::ReportsFull(c) if c.limit == limit),
            "{dpi} DPI: {a:?}"
        );
        // One that sends the rest with later reports loses nothing
        let mouse = Mouse::usb("late reports", dpi, hz).limit(limit, true);
        let (_, a) = accel_run(&mouse, fast, |_| 1.0, 5);
        assert_ne!(a.verdict, AccelVerdict::LosesCounts, "{dpi} DPI: {a:?}");
        assert!(a.factor > 0.95, "{dpi} DPI: {a:?}");
    }
}

// ── Angle snapping ─────────────────────────────────────────────────────

/// Snapping firmware: while the direction of the last 12 ms lies within
/// `deg` of an axis, no counts are reported across it.
fn snap(motion: &[Motion], deg: f64, warm_up_counts: f64) -> Vec<Motion> {
    let slope = deg.to_radians().tan();
    let mut window: VecDeque<Motion> = VecDeque::new();
    let (mut travelled, mut last) = (0.0, f64::NEG_INFINITY);
    let mut out = Vec::new();
    for m in motion {
        if m.t - last > 0.1 {
            window.clear();
            travelled = 0.0;
        }
        last = m.t;
        window.push_back(*m);
        while window.front().is_some_and(|f| m.t - f.t > 0.012) {
            window.pop_front();
        }
        travelled += f64::from(m.dx).hypot(f64::from(m.dy));
        let (x, y) = window.iter().fold((0.0, 0.0), |(x, y), m| {
            (x + f64::from(m.dx), y + f64::from(m.dy))
        });
        let mut m = *m;
        if travelled > warm_up_counts {
            if y.abs() < slope * x.abs() {
                m.dy = 0;
            } else if x.abs() < slope * y.abs() {
                m.dx = 0;
            }
        }
        if (m.dx, m.dy) != (0, 0) {
            out.push(m);
        }
    }
    out
}

/// Eight freehand lines of 5-10 cm, tilted by `tilt` degrees and bent by
/// `wander` mm, on a mouse that snaps within `snap_deg` degrees, if any.
fn draw_lines(
    mouse: &Mouse,
    tilt: (f64, f64),
    wander: (f64, f64),
    snap_deg: Option<f64>,
    seed: u64,
) -> AngleSnapAnalysis {
    draw_lines_at(mouse, (0.1, 0.25), 0.6, tilt, wander, snap_deg, seed)
}

/// The same at a `speed` in m/s and with a `pause` in s after each line.
fn draw_lines_at(
    mouse: &Mouse,
    speed: (f64, f64),
    pause: f64,
    tilt: (f64, f64),
    wander: (f64, f64),
    snap_deg: Option<f64>,
    seed: u64,
) -> AngleSnapAnalysis {
    let mut rng = Rng(seed);
    let mut segmenter = StrokeSegmenter::new(GAP_S);
    let (mut t0, mut strokes) = (0.0, Vec::new());
    for i in 0..8 {
        let side = if rng.chance(0.5) { 1.0 } else { -1.0 };
        let angle = [0.0, 180.0, 90.0, 270.0][i % 4] + side * rng.range(tilt.0, tilt.1);
        let mm = rng.range(50.0, 100.0);
        let secs = mm / 1000.0 / rng.range(speed.0, speed.1);
        let line = pass(mm, angle, secs, rng.range(wander.0, wander.1));
        let mut motion = reports(mouse, t0, secs + pause, &line, &always_up, &mut rng);
        if let Some(deg) = snap_deg {
            motion = snap(&motion, deg, 20.0);
        }
        strokes.extend(feed(&mut segmenter, &motion, t0, t0 + secs + pause));
        t0 += secs + pause;
    }
    strokes.extend(segmenter.flush());
    let mut lines = Lines::default();
    for s in &strokes {
        lines.add(&s.deltas);
    }
    // However softly a line ends, its last counts are not another line
    let told = lines.progress();
    assert!(
        pause < GAP_S || lines.count() == 8,
        "{}: {told}",
        mouse.name
    );
    lines.analyze()
}

#[test]
fn freehand_lines_are_not_snapping_on_healthy_mice() {
    for mouse in fleet() {
        for seed in 0..5 {
            // As the instructions ask for
            let a = draw_lines(&mouse, (1.0, 3.0), (0.2, 1.0), None, seed);
            assert_eq!(a.verdict, SnapVerdict::NoneSeen, "{}: {a:?}", mouse.name);
            // Almost no tilt, and a hand steadier than most
            for (tilt, wander) in [((0.0, 0.5), (0.1, 0.4)), ((0.0, 0.3), (0.05, 0.2))] {
                let a = draw_lines(&mouse, tilt, wander, None, seed);
                assert!(!a.has_snapping(), "{}: {a:?}", mouse.name);
            }
        }
    }
}

#[test]
fn quick_lines_and_missing_pauses_are_named() {
    let mut mice = fleet();
    mice.push(Mouse::usb("no raw input, 60 fps window", 800.0, 60.0));
    let normal = ((1.0, 3.0), (0.2, 1.0));
    let (mut judged, mut quick) = (0, 0);
    for mouse in &mice {
        for seed in 0..5 {
            let draw =
                |speed, pause| draw_lines_at(mouse, speed, pause, normal.0, normal.1, None, seed);
            // About a second for each line, as the instructions ask for
            let a = draw((0.05, 0.1), 0.5);
            assert_eq!(a.verdict, SnapVerdict::NoneSeen, "{}: {a:?}", mouse.name);
            // A quarter of a second is enough on every link
            let a = draw((0.2, 0.4), 0.5);
            assert_eq!(a.verdict, SnapVerdict::NoneSeen, "{}: {a:?}", mouse.name);
            // A tenth is too quick for some, and that is what they are told
            let a = draw((0.6, 0.9), 0.5);
            judged += usize::from(a.verdict == SnapVerdict::NoneSeen);
            quick += usize::from(a.verdict == SnapVerdict::TooQuick);
            assert_ne!(a.verdict, SnapVerdict::TooTilted, "{}: {a:?}", mouse.name);
            // From one line to the next without a stop
            let a = draw((0.1, 0.25), 0.05);
            assert_eq!(a.verdict, SnapVerdict::NoPauses, "{}: {a:?}", mouse.name);
        }
    }
    let runs = mice.len() * 5;
    assert!(
        quick >= 10 && (judged + quick) * 100 >= runs * 95,
        "{judged} {quick} of {runs}"
    );
}

#[test]
fn snapping_is_found_on_barely_tilted_lines() {
    let (mut found, mut runs) = (0, 0);
    for (dpi, hz) in [
        (400.0, 125.0),
        (800.0, 1000.0),
        (1600.0, 1000.0),
        (3200.0, 500.0),
        (26_000.0, 1000.0),
        (6400.0, 8000.0),
    ] {
        let mouse = Mouse::usb("snapping", dpi, hz);
        for deg in [5.0, 10.0] {
            for seed in 0..10 {
                let a = draw_lines(&mouse, (1.0, 3.0), (0.2, 1.0), Some(deg), seed);
                runs += 1;
                found += usize::from(a.has_snapping());
                assert_ne!(
                    a.verdict,
                    SnapVerdict::NoneSeen,
                    "{dpi} DPI, snaps within {deg} degrees: {a:?}"
                );
            }
        }
    }
    assert!(found * 10 >= runs * 9, "{found} of {runs}");
}

#[test]
fn steep_lines_are_never_a_clean_result() {
    for (snap_deg, mice) in [(None, fleet()), (Some(5.0), fleet())] {
        for mouse in &mice {
            let a = draw_lines(mouse, (8.0, 12.0), (0.2, 0.8), snap_deg, 1);
            assert_eq!(a.verdict, SnapVerdict::TooTilted, "{}: {a:?}", mouse.name);
        }
    }
}

// ── DPI ────────────────────────────────────────────────────────────────

/// Measured DPI (and any clipping) for one movement of `mm`, up to 1 mm off
/// at each mark, of a mouse whose sensor counts `gain` times its setting.
fn measure(mouse: &Mouse, mm: f64, secs: f64, gain: f64, rng: &mut Rng) -> (f64, Option<Clipping>) {
    let real_mm = mm + rng.range(-1.0, 1.0) + rng.range(-1.0, 1.0);
    let line = pass(real_mm * gain, rng.range(-15.0, 15.0), secs, 2.0);
    let mut clip = ClipCheck::new();
    let (mut x, mut y) = (0i64, 0i64);
    // The hand rests on the end mark: a mouse that lags can catch up
    for m in reports(mouse, 0.0, secs + 1.5, &line, &always_up, rng) {
        clip.feed(m.dx, m.dy);
        x += i64::from(m.dx);
        y += i64::from(m.dy);
    }
    (dpi_from_counts(net_counts(x, y), mm), clip.clipping())
}

#[test]
fn an_exact_dpi_is_never_called_off() {
    for (seed, mouse) in fleet().iter().enumerate() {
        let mut rng = Rng(seed as u64 + 1);
        for mm in [12.7, 25.4, 50.8, 100.0, 101.6, 200.0, 400.0] {
            let secs = mm / 1000.0 / 0.08;
            let mut samples = Vec::new();
            for _ in 0..3 {
                let (dpi, clipping) = measure(mouse, mm, secs, 1.0, &mut rng);
                assert!(!spoiled_by_clipping(dpi, Some(mouse.dpi), clipping));
                samples.push(dpi);
                // One sample alone
                let verdict = judge(dpi, mouse.dpi, mm);
                let expected = if mm < 40.0 {
                    DpiVerdict::TooShort
                } else {
                    DpiVerdict::Accurate
                };
                assert_eq!(verdict, expected, "{}, {mm} mm: {dpi:.0}", mouse.name);
            }
            let s = summarize(&samples, Some(mouse.dpi), mm).unwrap();
            assert!(!s.disagree, "{}, {mm} mm: {s:?}", mouse.name);
        }
    }
}

#[test]
fn an_inch_never_shows_a_wrong_dpi() {
    // Placed 1.5 mm off at each mark (standard deviation), once or three
    // times: too short to judge, or the setup, but never the sensor
    let (mut runs, mut setup) = (0, 0);
    for (seed, mouse) in fleet().iter().enumerate() {
        let mut rng = Rng(50 + seed as u64);
        for mm in [12.7, 25.4, 38.0] {
            let samples: Vec<f64> = (0..3)
                .map(|_| {
                    let off = 1.5 * (rng.normal() + rng.normal());
                    measure(mouse, mm, 1.0, 1.0 + off / mm, &mut rng).0
                })
                .collect();
            for samples in [&samples[..1], &samples] {
                let s = summarize(samples, Some(mouse.dpi), mm).unwrap();
                let verdict = s.judged.unwrap().verdict;
                let open = [
                    DpiVerdict::TooShort,
                    DpiVerdict::CheckSetup,
                    DpiVerdict::SamplesDisagree,
                ];
                assert!(open.contains(&verdict), "{}, {mm} mm: {s:?}", mouse.name);
                runs += 1;
                setup += usize::from(verdict == DpiVerdict::CheckSetup);
            }
        }
    }
    assert!(setup * 20 <= runs, "{setup} of {runs}");
}

#[test]
fn another_dpi_stage_is_named_and_not_called_a_fault() {
    for (stage, entered) in [
        (800.0, 1600.0),
        (1600.0, 800.0),
        (1000.0, 800.0),
        (1200.0, 1000.0),
        (1000.0, 1200.0),
        (1600.0, 1800.0),
        (26_000.0, 1600.0),
        (6400.0, 5000.0),
    ] {
        let mouse = Mouse::usb("another stage", stage, 1000.0);
        let mut rng = Rng(stage as u64);
        for mm in [100.0, 200.0] {
            for _ in 0..10 {
                let (dpi, _) = measure(&mouse, mm, 1.5, 1.0, &mut rng);
                let verdict = judge(dpi, entered, mm);
                assert_eq!(
                    verdict,
                    DpiVerdict::OtherStage(stage as u32),
                    "{entered} entered, {dpi:.0} measured"
                );
            }
        }
        // Over 2 in the stage cannot be told, but a fault is not claimed
        for _ in 0..10 {
            let (dpi, _) = measure(&mouse, 50.8, 1.0, 1.0, &mut rng);
            let verdict = judge(dpi, entered, 50.8);
            assert!(
                !matches!(verdict, DpiVerdict::FarOff | DpiVerdict::Accurate),
                "{entered} entered, {dpi:.0} measured: {verdict:?}"
            );
        }
    }
}

#[test]
fn a_sensor_that_counts_wrong_is_found() {
    for mouse in fleet() {
        for off in [-0.12, 0.12] {
            let mut rng = Rng(9);
            let samples: Vec<f64> = (0..3)
                .map(|_| measure(&mouse, 200.0, 2.5, 1.0 + off, &mut rng).0)
                .collect();
            let s = summarize(&samples, Some(mouse.dpi), 200.0).unwrap();
            let j = s.judged.unwrap();
            let context = format!("{}: {s:?}", mouse.name);
            assert!((j.deviation_pct - 100.0 * off).abs() < 2.0, "{context}");
            assert!(s.is_confirmed(), "{context}");
            // Where another stage is that near, the stage is named first and
            // the sensor second
            assert!(
                matches!(j.verdict, DpiVerdict::FarOff | DpiVerdict::OtherStage(_)),
                "{context}"
            );
            assert!(s.advice().contains("sensor itself is off"), "{context}");
        }
    }
}

#[test]
fn a_movement_too_fast_for_the_reports_is_not_rated() {
    for (dpi, limit) in [(1600.0, 127), (3200.0, 127), (26_000.0, 2047)] {
        for keeps_excess in [false, true] {
            let mouse = Mouse::usb("small reports", dpi, 125.0).limit(limit, keeps_excess);
            let mut rng = Rng(4);
            // 10 cm in a quarter of a second
            let (measured, clipping) = measure(&mouse, 100.0, 0.25, 1.0, &mut rng);
            let spoiled = spoiled_by_clipping(measured, Some(dpi), clipping);
            assert_eq!(
                spoiled, !keeps_excess,
                "{dpi} DPI, {limit} counts: {measured:.0}, {clipping:?}"
            );
            if keeps_excess {
                assert_eq!(judge(measured, dpi, 100.0), DpiVerdict::Accurate);
            }
            // Moved as the instructions say
            let (measured, clipping) = measure(&mouse, 100.0, 1.8, 1.0, &mut rng);
            assert!(!spoiled_by_clipping(measured, Some(dpi), clipping));
            assert_eq!(judge(measured, dpi, 100.0), DpiVerdict::Accurate);
        }
    }
}
