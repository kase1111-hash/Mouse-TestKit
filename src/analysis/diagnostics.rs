//! Automated diagnostics engine
//!
//! Runs a short, guided sequence of phases and looks for faults on its own:
//!
//! 1. **Rest** - the mouse must not be touched. Any movement, click or scroll
//!    is a phantom event (sensor jitter, drift, a failing switch).
//! 2. **Movement** - continuous motion. Measures the report rate and looks
//!    for stutters (late reports), unstable rates and freezes (dropouts).
//!    Only intervals between reports sent while the mouse moves fast enough,
//!    in a steady direction, to have counts on every poll are timed, with the
//!    rules of the Stutter test (`analysis::stutter`): a slowly moving,
//!    turning or stopping mouse skips polls that carry no motion, which is
//!    normal and says nothing about the link.
//! 3. **Clicks** - clicking in a steady beat. Looks for switch bounce
//!    (accidental double clicks), extremely short presses, sticky releases,
//!    buttons that never release, and gaps in the beat that a lost click
//!    would leave, with the rules of the click tests (`analysis::clicks`).
//! 4. **Scroll** - scrolling both ways. Looks for encoder skipping (a notch
//!    reported in the wrong direction) and a wheel that only works one way
//!    (`analysis::scroll`).
//! 5. **Lift** - lifting and replacing the mouse. Looks for cursor jumps on
//!    lift and set-down with the rules of the Lift-Off Jump test
//!    (`analysis::liftoff`), using `Config::dpi` to measure them in mm.
//!
//! The engine is pure: it is driven by `feed(time, event)` and `tick(time)`
//! with timestamps in seconds, so it can be exercised with synthetic input
//! streams in unit tests and reused by both the GUI and the CLI.
//!
//! A **Healthy** verdict needs every step to have collected enough data. A
//! button or wheel direction that registered nothing makes the run
//! Inconclusive, because a dead part and a skipped instruction look the same.
//! Without raw input (`Config::timing_reliable == false`) only the checks
//! that need neither precise report timing nor raw sensor counts are run.

use serde::Serialize;

use crate::analysis::clicks::{
    by_button, typical_ms, waits_sentence, ClickLog, HoldKind, Rhythm, CLICKS_TO_FIND_LOSSES,
    COUNT_ALONG, STEADY_BEAT,
};
use crate::analysis::liftoff::{
    self, counts_to_mm, mm_to_counts, LiftDetector, LiftState, LiftTally, LiftVerdict,
    JUMP_THRESHOLD_MM, JUMP_WINDOW_MS,
};
use crate::analysis::polling::{
    delivered_note, event_intervals_ms, is_saturated_pair, loss_advice, low_setting_hint,
    median_in_place, no_usb_rate_note, none_missing, rate_without_loss, read_rate,
    usb_nominal_rate, usb_port_rate, without_catch_up, FastInterval, RateChange, Shortfall,
    CHOPPY_POLLING_HZ, LOSS_NOT_CHECKED, MAX_POLL_INTERVAL_MS, MIN_EVENT_PERIOD_MS,
    MIN_FAST_INTERVALS, USB_MIN_POLLING_HZ,
};
use crate::analysis::rest::{self, PhantomInput, RestRecording, Scale};
use crate::analysis::scroll::{WheelCheck, LOST_NOTCHES, SKIP_FAULT_COUNT};
use crate::analysis::stutter::{
    judge_gap, rate_stutters, stops_text, unexplained_stops, ClipCheck, Clipping, Gap, GapKind,
    GapTracker, Pace, StutterDetector, StutterRating, CONFIRMED_FREEZES, DPI_TELLS_STOPS_APART,
    FAIR_LOST_PERCENT, IF_NOT_STOPPED, LOST_LOOKS_LIKE_A_STOP, MAX_FREEZE_MS, MAX_JUDGED_GAP_MS,
    MIN_RELATIVE_REPORT_SIZE, MIN_STUTTER_GAP_MS, MODERATE_LATE_MS, POOR_LOST_PERCENT,
};
use crate::device::DeviceInfo;
use crate::types::{MouseButton, MouseEvent};

/// The guided phases, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Phase {
    Rest,
    Movement,
    Clicks,
    Scroll,
    Lift,
}

impl Phase {
    pub fn title(self) -> &'static str {
        match self {
            Phase::Rest => "Sensor at rest",
            Phase::Movement => "Continuous movement",
            Phase::Clicks => "Button clicks",
            Phase::Scroll => "Scroll wheel",
            Phase::Lift => "Lift-off",
        }
    }

    pub fn instruction(self) -> &'static str {
        match self {
            Phase::Rest => "Take your hand off the mouse and do not touch it or the desk.",
            Phase::Movement => {
                "Move the mouse in brisk, wide circles. Keep it on the surface and moving until this step ends: do not lift it or stop."
            }
            Phase::Clicks => {
                "Click the left button about 20 times, then the right one about 10 times, in a steady beat like a slow clock, one or two a second: a missing beat shows a lost click."
            }
            Phase::Scroll => {
                "Scroll the wheel down about 10 notches, then up about 10 notches. If you have to turn it clearly further than the counter shows, notches are being lost."
            }
            Phase::Lift => {
                "Lift the mouse straight up about 1 cm and set it straight back down without sliding it. Keep it still for a second, then move it in a small circle and stop. Repeat 3 times."
            }
        }
    }

    /// The finer points of the instruction, if there are any.
    pub fn details(self) -> Option<&'static str> {
        (self == Phase::Clicks).then_some("Do not hold the buttons. Left and right mean the buttons themselves, even if you swapped them in the system settings. Other buttons can be checked too: click each a few times before the right one.")
    }
}

/// How serious a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Info => "INFO",
            Severity::Warning => "WARNING",
            Severity::Critical => "CRITICAL",
        }
    }
}

/// One thing the diagnostics noticed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub phase: Phase,
    pub title: String,
    pub detail: String,
    /// Explains why its step could not be judged.
    pub undecided: bool,
}

/// Overall outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Verdict {
    /// No warnings or critical findings.
    Healthy,
    /// At least one warning.
    Attention,
    /// At least one critical finding.
    Faulty,
    /// Not enough data was collected to judge the core phases.
    Inconclusive,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Healthy => "Healthy",
            Verdict::Attention => "Needs attention",
            Verdict::Faulty => "Fault detected",
            Verdict::Inconclusive => "Inconclusive",
        }
    }
}

/// What one button did in the click step.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ButtonMetrics {
    /// "left", "right", "middle", ... (see `types::MouseButton::name`).
    pub button: String,
    /// Clicks, one that bounced counted once.
    pub clicks: usize,
    /// Extra presses made by switch bounce...
    pub bounces: usize,
    /// ... and the share of the clicks they came from.
    pub bounced_clicks_percent: f64,
    /// Presses shorter than `Config::micro_press_ms`.
    pub micro_presses: usize,
    /// Clicks held longer than `Config::sticky_threshold_ms`.
    pub long_holds: usize,
    /// The median and the longest hold.
    pub typical_hold_ms: f64,
    pub max_hold_ms: f64,
    /// The time from each click to the next (ms, rounded to 0.1): the first is
    /// from click 1 to click 2. `null` where input was lost in between.
    pub click_intervals_ms: Vec<Option<f64>>,
    /// What those say about lost clicks.
    pub rhythm: Rhythm,
}

/// Raw numbers behind the findings.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Metrics {
    // Rest
    pub rest_move_events: usize,
    pub rest_distance_counts: f64,
    pub rest_clicks: usize,
    pub rest_scroll_events: usize,
    /// Separate one-second windows of the rest phase that saw movement.
    pub rest_motion_seconds: usize,
    /// Furthest the cursor got from where it was (`rest_distance_counts` is
    /// the length of its path, which flicker on the spot inflates)...
    pub rest_reach_counts: f64,
    /// ... and in mm, when the DPI is known.
    pub rest_reach_mm: Option<f64>,
    /// Net speed (counts a minute) of a cursor creeping steadily one way,
    /// None when it did not.
    pub rest_drift_per_minute: Option<f64>,
    // Movement
    /// Report intervals used for the timing checks: those between reports
    /// sent while the mouse moved fast enough to report on every poll.
    pub move_intervals: usize,
    /// The rate of the typical interval, or the higher one when the rate
    /// changed.
    pub polling_hz: Option<u32>,
    /// The standard USB rate (125, 250, 500, 1000 ... Hz) nearest
    /// `polling_hz`. None when none is near: the pace of a low-energy
    /// wireless link (Bluetooth or a receiver that works like it: 133 Hz,
    /// 114 Hz and less), or below 110 Hz a USB mouse running slow. None too
    /// when reports arrive batched (`batched_delivery`): the rate is then
    /// deliveries.
    pub polling_nominal_hz: Option<u32>,
    /// Reports (deliveries when batched) that really arrived per second of
    /// fast movement; `polling_hz` is the typical spacing and hides the
    /// polls that brought nothing. None when the reports held too few
    /// counts to tell (see `polling::MIN_DELIVERED_COUNTS`).
    pub delivered_hz: Option<u32>,
    /// The two rates when the report rate changed during the step (see
    /// `polling::RateWatch`).
    pub rate_slow_hz: Option<u32>,
    pub rate_fast_hz: Option<u32>,
    /// `delivered_hz` is lower than the rate the mouse is asked at because
    /// it makes its reports on its own, slower clock, not because any are
    /// lost (see `polling::Shortfall`). Only set when nothing else is wrong.
    pub own_pace: bool,
    /// Reports arrived several at a time, one Bluetooth connection event
    /// apart (see `polling::batched_delivery`): the rate, stutter and
    /// stability numbers are per delivery.
    pub batched_delivery: bool,
    pub stutter_count: usize,
    pub stutter_rate_percent: f64,
    /// Intervals off the typical one. Not measured (0) without one typical
    /// interval: when `polling_hz` is None, or `rate_slow_hz` is set.
    pub unstable_interval_percent: f64,
    pub max_interval_ms: f64,
    /// Gaps of 0.1-3 s while the mouse kept moving, after which the
    /// held-back movement arrived at once, or the reports went on at full
    /// speed with the movement lost (see `analysis::stutter::judge_gap`)...
    pub movement_freezes: usize,
    /// ... of which this many lost the movement.
    pub movement_dropouts: usize,
    /// Gaps of 0.1-3 s that were a freeze, or a hard stop of the hand or a
    /// lift of the mouse: the reports do not show which.
    pub movement_abrupt_stops: usize,
    /// All gaps of 0.1-1 s, the hand's own stops included, and the longest
    /// of them (ms). Longer ones are `movement_pauses`.
    pub movement_gaps: usize,
    pub longest_gap_ms: f64,
    /// Fast reports pinned at the largest value the mouse's report format
    /// holds (see `analysis::stutter::ClipCheck`), 0 when not clipping...
    pub clipped_reports: usize,
    /// ... and that value (counts).
    pub clip_limit_counts: Option<i32>,
    pub movement_pauses: usize,
    // Clicks
    /// Clicks per button, one that bounced counted once.
    pub left_clicks: usize,
    pub right_clicks: usize,
    pub other_clicks: usize,
    pub bounce_events: usize,
    pub micro_presses: usize,
    pub sticky_releases: usize,
    pub stuck_buttons: usize,
    pub avg_hold_ms: f64,
    pub max_hold_ms: f64,
    pub min_press_interval_ms: Option<f64>,
    /// The same per button, for every button that was pressed.
    pub buttons: Vec<ButtonMetrics>,
    // Scroll
    pub scroll_up: usize,
    pub scroll_down: usize,
    /// Notches reversed within `Config::scroll_reversal_ms`...
    pub scroll_reversals: usize,
    /// ... those that did so as the wheel stopped, which a healthy wheel
    /// can do (not counted in `scroll_reversals`)...
    pub scroll_came_back: usize,
    /// ... and slower ones that came alone, the wrong way, during a turn.
    pub scroll_lone_reversals: usize,
    /// How often the direction changed, for whatever reason.
    pub scroll_direction_changes: usize,
    // Lift
    /// Movements after a pause that carried the cursor further than the
    /// jump limit: jumps and possible jumps (smooth hand nudges are left
    /// out, see `analysis::liftoff::Shape`).
    pub lift_jumps: usize,
    /// How many of `lift_jumps` could also have been the hand.
    pub lift_possible_jumps: usize,
    pub lift_max_jump_counts: f64,
    /// Largest jump converted with `lift_dpi`.
    pub lift_max_jump_mm: f64,
    /// DPI the lift distances were measured with...
    pub lift_dpi: f64,
    /// ... and whether it was assumed because `Config::dpi` was not given.
    pub lift_dpi_assumed: bool,
}

/// What a run found out about one of its steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Judged,
    /// It ran, but gave no result (see [`Report::undecided`]).
    Undecided,
    /// The run was stopped before it ended.
    NotFinished,
}

/// Steps that gave no result for one and the same reason.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UndecidedSteps {
    pub steps: Vec<Phase>,
    pub reason: String,
}

/// Final report.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub verdict: Verdict,
    /// Worst first, and among the notes those that say why a step could not
    /// be judged first.
    pub findings: Vec<Finding>,
    pub metrics: Metrics,
    /// The mouse the run measured (`Config::device`).
    pub device: Option<DeviceInfo>,
    /// The steps of this run, in order.
    pub phases: Vec<Phase>,
    pub phases_completed: Vec<Phase>,
    /// Steps that ran but had too little data to judge (or found a part
    /// that registered nothing).
    pub untested: Vec<Phase>,
    /// Every step without a result, stopped ones included, and why.
    pub undecided: Vec<UndecidedSteps>,
    /// Steps left out because the user said they do not apply to this device
    /// (`Config::include_scroll`, `Config::include_lift`): a trackball cannot
    /// be lifted, some devices have no wheel. They do not rule out a Healthy
    /// verdict, but whoever shows it must name them.
    pub left_out: Vec<Phase>,
    pub aborted: bool,
    /// False when timestamps came from a frame-rate-limited source, in which
    /// case the timing-based checks were skipped.
    pub timing_reliable: bool,
    pub duration_secs: f64,
}

impl Report {
    pub fn count(&self, severity: Severity) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == severity)
            .count()
    }

    fn step_ran(&self, phase: Phase) -> bool {
        self.phases_completed.contains(&phase)
    }

    fn step_judged(&self, phase: Phase) -> bool {
        self.step_ran(phase) && !self.untested.contains(&phase)
    }

    pub fn step_state(&self, phase: Phase) -> StepState {
        if self.untested.contains(&phase) {
            StepState::Undecided
        } else if self.step_ran(phase) {
            StepState::Judged
        } else {
            StepState::NotFinished
        }
    }

    // What to print around the findings. The GUI, the CLI and the exports
    // all take these lines from here, so they cannot disagree.

    /// Nothing was found, but the timing checks could not be made.
    pub fn is_limited(&self) -> bool {
        self.verdict == Verdict::Healthy && !self.timing_reliable
    }

    /// The verdict in words. "Healthy" is only said when every check ran.
    pub fn headline(&self) -> &'static str {
        if self.is_limited() {
            "No fault found (limited check)"
        } else {
            self.verdict.label()
        }
    }

    /// `Mouse: G502 HERO Gaming Mouse (046D:C08B, USB)`.
    pub fn device_line(&self) -> Option<String> {
        self.device
            .as_ref()
            .map(|device| format!("Mouse: {}", device.label()))
    }

    /// `3 of 5 steps gave a result in 61 s`.
    pub fn steps_line(&self) -> String {
        let judged = self.phases.iter().filter(|&&p| self.step_judged(p));
        format!(
            "{} of {} steps gave a result in {:.0} s{}",
            judged.count(),
            self.phases.len(),
            self.duration_secs,
            if self.aborted { " (stopped early)" } else { "" }
        )
    }

    /// The steps the user left out, with the reason they gave.
    pub fn left_out_line(&self) -> Option<String> {
        let steps: Vec<String> = self
            .left_out
            .iter()
            .map(|&phase| {
                let reason = match phase {
                    Phase::Scroll => " (you said this device has none)",
                    Phase::Lift => " (you said this device cannot be lifted)",
                    _ => "",
                };
                format!("{}{}", phase.title(), reason)
            })
            .collect();
        (!steps.is_empty()).then(|| format!("Left out: {}", steps.join(", ")))
    }

    /// One line for every step without a result (or several with the same
    /// reason): `Not decided: Button clicks - no right clicks ...`.
    pub fn undecided_lines(&self) -> Vec<String> {
        self.undecided
            .iter()
            .map(|u| format!("Not decided: {} - {}", self.step_names(&u.steps), u.reason))
            .collect()
    }

    /// The steps a finding is about, to print beside its title: its own, and
    /// undecided ones that have no finding because this one explains them.
    pub fn finding_steps(&self, finding: &Finding) -> String {
        let explained_here = |step: &&Phase| {
            **step == finding.phase
                || !self
                    .findings
                    .iter()
                    .any(|f| f.undecided && f.phase == **step)
        };
        let group = self
            .undecided
            .iter()
            .find(|u| finding.undecided && u.steps.contains(&finding.phase));
        match group {
            Some(u) => {
                let steps: Vec<Phase> = u.steps.iter().filter(explained_here).copied().collect();
                self.step_names(&steps)
            }
            None => finding.phase.title().to_string(),
        }
    }

    fn step_names(&self, steps: &[Phase]) -> String {
        if steps.len() > 1 && steps.len() == self.phases.len() {
            return "every step".to_string();
        }
        let titles: Vec<&str> = steps.iter().map(|p| p.title()).collect();
        titles.join(", ")
    }

    /// The findings in the groups they are shown in, worst first; empty
    /// groups are left out.
    pub fn finding_groups(&self) -> Vec<(&'static str, Severity, Vec<&Finding>)> {
        [
            ("Faults", Severity::Critical, false),
            ("Warnings", Severity::Warning, false),
            ("Not decided", Severity::Info, true),
            ("Notes", Severity::Info, false),
        ]
        .into_iter()
        .map(|(heading, severity, undecided)| {
            let group: Vec<&Finding> = self
                .findings
                .iter()
                .filter(|f| {
                    f.severity == severity
                        && (severity != Severity::Info || f.undecided == undecided)
                })
                .collect();
            (heading, severity, group)
        })
        .filter(|(_, _, group)| !group.is_empty())
        .collect()
    }

    /// What no run of this check-up says anything about.
    pub fn not_covered_line(&self) -> String {
        let m = &self.metrics;
        let clicked: Vec<&str> = [("left", m.left_clicks), ("right", m.right_clicks)]
            .into_iter()
            .filter(|&(_, clicks)| clicks > 0)
            .map(|(name, _)| name)
            .collect();
        // Which other buttons a mouse has is not known, so none is named
        let buttons = if m.other_clicks > 0 {
            "any button you did not click".to_string()
        } else if clicked.is_empty() {
            "every button".to_string()
        } else {
            format!("every button except {}", clicked.join(" and "))
        };
        // A step without a result says so itself; this one gave one
        let unknown = self.beat_unknown();
        let lost_clicks = match unknown.as_slice() {
            [] => String::new(),
            [first, rest @ ..] => {
                let which = if rest.is_empty() && clicked.len() > 1 {
                    format!(" of the {} button", first.button)
                } else {
                    String::new()
                };
                format!(" lost clicks{} ({}),", which, first.rhythm.why_unknown())
            }
        };
        // Said of the wheel that was turned, not of a mouse without one. The
        // page that times it needs device timestamps, as every check here
        let wheel = match (self.step_ran(Phase::Scroll), self.timing_reliable) {
            (true, true) => " free spinning of the wheel (the app's Scroll Wheel page times it),",
            (true, false) => " free spinning of the wheel,",
            (false, _) => "",
        };
        format!(
            "Not covered: DPI accuracy, angle snapping and acceleration (each has its own test), click latency,{}{} and {}.",
            lost_clicks, wheel, buttons
        )
    }

    /// The buttons that were asked for and clicked, but not steadily enough to
    /// say whether clicks were lost.
    fn beat_unknown(&self) -> Vec<&ButtonMetrics> {
        self.metrics
            .buttons
            .iter()
            .filter(|b| ["left", "right"].contains(&b.button.as_str()))
            .filter(|b| b.clicks > 0 && !b.rhythm.is_decided())
            .collect()
    }

    // The headline numbers, `None` where the check was not run or had too
    // little data: a 0 there would read as a measured pass.

    /// Stutters as a percentage of the timed movement intervals. They are
    /// timed whenever the rate is, even if a stop in the movement leaves the
    /// step undecided, and those found without a rate are a number too.
    pub fn stutter_rate_percent(&self) -> Option<f64> {
        let m = &self.metrics;
        (m.polling_hz.is_some() || m.stutter_count > 0).then_some(m.stutter_rate_percent)
    }

    /// Intervals off the typical one, as a percentage. With two rates in the
    /// step no interval is typical.
    pub fn unstable_interval_percent(&self) -> Option<f64> {
        let m = &self.metrics;
        (m.polling_hz.is_some() && m.rate_slow_hz.is_none()).then_some(m.unstable_interval_percent)
    }

    /// Switch bounces, judged only on device timestamps.
    pub fn bounce_events(&self) -> Option<usize> {
        let clicks =
            self.metrics.left_clicks + self.metrics.right_clicks + self.metrics.other_clicks;
        (self.timing_reliable && self.step_ran(Phase::Clicks) && clicks > 0)
            .then_some(self.metrics.bounce_events)
    }

    /// Movement freezes, when the movement step ran (they are judged even
    /// when too little fast movement was timed for the other checks).
    pub fn movement_freezes(&self) -> Option<usize> {
        self.step_ran(Phase::Movement)
            .then_some(self.metrics.movement_freezes)
    }

    /// Presses shorter than `Config::micro_press_ms`, judged only on device
    /// timestamps.
    pub fn micro_presses(&self) -> Option<usize> {
        self.bounce_events().map(|_| self.metrics.micro_presses)
    }

    /// How many clicks seem to be missing from the beat, with the buttons for
    /// which that cannot be told: "1", "0 (right: cannot tell)", "cannot tell".
    /// `None` without clicks.
    pub fn missing_clicks(&self) -> Option<String> {
        let buttons = &self.metrics.buttons;
        if !buttons.iter().any(|b| b.clicks > 0) {
            return None;
        }
        let missing: usize = buttons.iter().map(|b| b.rhythm.missing_clicks).sum();
        let unknown: Vec<&str> = self
            .beat_unknown()
            .iter()
            .map(|b| b.button.as_str())
            .collect();
        Some(if unknown.is_empty() {
            missing.to_string()
        } else if missing == 0 && !buttons.iter().any(|b| b.rhythm.is_decided()) {
            "cannot tell".to_string()
        } else {
            format!("{} ({}: cannot tell)", missing, unknown.join(", "))
        })
    }

    /// Scroll notches reversed within the skip window, judged only on device
    /// timestamps.
    pub fn scroll_reversals(&self) -> Option<usize> {
        let notches = self.metrics.scroll_up + self.metrics.scroll_down;
        (self.timing_reliable && self.step_ran(Phase::Scroll) && notches > 0)
            .then_some(self.metrics.scroll_reversals)
    }

    /// Notches that came alone, the wrong way, during a turn, judged only
    /// when [`Self::scroll_reversals`] are.
    pub fn scroll_lone_reversals(&self) -> Option<usize> {
        self.scroll_reversals()
            .map(|_| self.metrics.scroll_lone_reversals)
    }

    /// Cursor jumps on lift, when the lift step had something to judge.
    /// Jumps found at an assumed DPI leave the step inconclusive, but they
    /// were still seen (in counts), so they are a number, not "not tested".
    pub fn lift_jumps(&self) -> Option<usize> {
        (self.step_judged(Phase::Lift)
            || (self.step_ran(Phase::Lift) && self.metrics.lift_jumps > 0))
            .then_some(self.metrics.lift_jumps)
    }

    /// [`Self::lift_jumps`] split into jumps no hand could make and
    /// possible jumps (`(jumps, possible)`), so a possible jump is not read
    /// as a confirmed one.
    pub fn lift_jump_split(&self) -> Option<(usize, usize)> {
        self.lift_jumps().map(|n| {
            let possible = self.metrics.lift_possible_jumps.min(n);
            (n - possible, possible)
        })
    }

    /// Unit of `Metrics::rest_distance_counts`: raw sensor counts, or
    /// pointer units without raw input.
    pub fn rest_unit(&self) -> &'static str {
        if self.timing_reliable {
            "counts"
        } else {
            "pointer units"
        }
    }
}

/// Tunable thresholds and durations.
#[derive(Debug, Clone)]
pub struct Config {
    /// Whether event timestamps are precise enough for timing checks. When
    /// false (frame-rate-limited window-system input with accelerated pointer
    /// deltas) the movement and lift-off steps are left out, and switch
    /// bounce, very short presses and scroll skips are not judged.
    pub timing_reliable: bool,
    /// Seconds ignored at the start of the rest phase so the click that
    /// started the run and the hand leaving the mouse do not count.
    pub rest_settle_secs: f64,
    pub rest_secs: f64,
    pub movement_secs: f64,
    /// The movement phase ends early once this many fast-movement intervals
    /// (between reports of a saturated pair, see
    /// `polling::is_saturated_pair`) are recorded...
    pub movement_target_intervals: usize,
    /// ... and once this many seconds of fast movement are recorded: a link
    /// that drops out every few seconds shows only then, and one late report
    /// does not weigh more than it should.
    pub movement_target_secs: f64,
    /// Below this many fast-movement intervals the movement phase is
    /// inconclusive...
    pub movement_min_intervals: usize,
    /// ... and below this many seconds of fast movement.
    pub movement_min_secs: f64,
    pub clicks_secs: f64,
    /// The click step goes on past `clicks_secs` until no button was pressed
    /// for this long...
    pub clicks_idle_secs: f64,
    /// ... but no longer than this.
    pub clicks_max_secs: f64,
    /// Seconds without a press or release before the step ends on its
    /// targets: the last click can still bounce.
    pub clicks_settle_secs: f64,
    pub clicks_target_left: usize,
    pub clicks_target_right: usize,
    /// Fewer clicks than these say nothing about a switch.
    pub clicks_min_left: usize,
    pub clicks_min_right: usize,
    pub scroll_secs: f64,
    pub scroll_target_each: usize,
    /// Fewer notches than this in a direction say nothing about it.
    pub scroll_min_each: usize,
    pub lift_secs: f64,
    /// Two presses of the same button closer than this are switch bounce.
    pub bounce_threshold_ms: f64,
    /// A press that follows the previous release of the same button within
    /// this gap is switch bounce (the contact re-closing as it opens). Both
    /// only when one of the two presses is much shorter than a usual click
    /// (see `analysis::clicks`).
    pub bounce_gap_ms: f64,
    /// A press shorter than this cannot be a human click.
    pub micro_press_ms: f64,
    /// A press held longer than this, when told to click normally, is long,
    /// and sticky when it is out of line with the button's other clicks.
    pub sticky_threshold_ms: f64,
    /// A button still down for this long at the end of the phase is stuck.
    pub stuck_threshold_ms: f64,
    /// An interval longer than this multiple of the poll period (the median
    /// fast-movement interval) is a stutter...
    pub stutter_multiplier: f64,
    /// ... and never shorter than this (ms). At 2-8 kHz the host's own
    /// timestamping (USB interrupt moderation, batched delivery) moves reports
    /// by a few hundred microseconds, and a gap this short is well under one
    /// display frame (4 ms at 240 Hz), so it is not a visible hitch.
    pub min_stutter_gap_ms: f64,
    /// Intervals this far from the poll period (fraction) count as unstable...
    pub unstable_fraction: f64,
    /// ... but deviations under this many ms are host timestamp jitter and
    /// never count as unstable (only matters at 2 kHz and above).
    pub timing_jitter_ms: f64,
    /// Rest movement only counts as jitter or drift when it appears in at
    /// least this many separate one-second windows. Bumping the mouse or desk
    /// is one burst well under a second long; a drifting or noisy sensor
    /// keeps reporting. The hand leaving late is not counted: movement that
    /// runs from the start of the step and then stops, or everything up to
    /// the largest burst when that burst is at least as large as all the
    /// movement before it and only noise follows it for a second or more.
    /// Severity is judged on the movement outside the largest burst.
    pub rest_spread_windows: usize,
    /// A direction change within this many ms of the previous notch is a skip.
    pub scroll_reversal_ms: f64,
    /// Whether to run the scroll phase at all: false for a device without a
    /// wheel.
    pub include_scroll: bool,
    /// Whether to run the lift-off phase at all: false for a device that
    /// cannot be lifted (trackball, pointing stick). Lift-off jumps are judged
    /// with the rules in `analysis::liftoff`.
    pub include_lift: bool,
    /// The mouse's DPI, used to turn lift-off motion into mm. `None` when
    /// unknown: `liftoff::DEFAULT_DPI` (800) is assumed, the findings say
    /// so, and jumps found then make the step inconclusive rather than a
    /// warning, since at a higher DPI they may be ordinary set-down shifts.
    pub dpi: Option<f64>,
    /// The mouse under test, copied to the report so a result can be told
    /// from another mouse's. It changes nothing in how the run is judged.
    pub device: Option<DeviceInfo>,
}

impl Config {
    /// What to do in `phase`, for this device: a trackball or pointing stick
    /// (`include_lift` off) is not moved about to move the cursor.
    pub fn instruction(&self, phase: Phase) -> String {
        let mut text = self.short_instruction(phase).to_string();
        if let Some(details) = phase.details() {
            text = text + " " + details;
        }
        text
    }

    /// The same without the finer points (`Phase::details`).
    pub fn short_instruction(&self, phase: Phase) -> &'static str {
        match phase {
            Phase::Rest if !self.include_lift => {
                "Take your hand off the device and do not touch it or the desk."
            }
            Phase::Movement if !self.include_lift => {
                "Keep the cursor moving in brisk, wide circles: roll the ball or push the stick. Keep it moving until this step ends."
            }
            _ => phase.instruction(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            timing_reliable: true,
            // Pressing Start and taking the hand away takes about 1-2 s.
            rest_settle_secs: 2.0,
            rest_secs: 5.0,
            movement_secs: 12.0,
            movement_target_intervals: 3000,
            movement_target_secs: 10.0,
            movement_min_intervals: 200,
            movement_min_secs: 1.0,
            clicks_secs: 20.0,
            clicks_idle_secs: 4.0,
            // 30 clicks and three on each of four other buttons, one a second
            // or a little slower
            clicks_max_secs: 60.0,
            clicks_settle_secs: 0.1,
            clicks_target_left: 20,
            clicks_target_right: 10,
            clicks_min_left: 10,
            clicks_min_right: 2,
            scroll_secs: 12.0,
            scroll_target_each: 10,
            scroll_min_each: 5,
            lift_secs: 10.0,
            bounce_threshold_ms: 50.0,
            bounce_gap_ms: 25.0,
            micro_press_ms: 3.0,
            sticky_threshold_ms: 250.0,
            stuck_threshold_ms: 1000.0,
            stutter_multiplier: 2.5,
            min_stutter_gap_ms: MIN_STUTTER_GAP_MS,
            unstable_fraction: 0.5,
            timing_jitter_ms: 0.5,
            rest_spread_windows: 3,
            scroll_reversal_ms: 60.0,
            include_scroll: true,
            include_lift: true,
            dpi: None,
            device: None,
        }
    }
}

/// Live status of the current phase, for progress display.
#[derive(Debug, Clone, PartialEq)]
pub struct PhaseStatus {
    pub phase: Phase,
    pub index: usize,
    pub total: usize,
    pub elapsed_secs: f64,
    pub remaining_secs: f64,
    /// 0..1, the larger of time progress and data-collection progress.
    pub progress: f64,
    /// Short live summary such as "812 reports, ~1000 Hz".
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Idle,
    Running { index: usize, phase_start: f64 },
    Finished,
}

/// Severity, title and detail for a measured report rate below what a USB
/// mouse uses, or None when the rate is normal for any mouse. `usb`: the
/// mouse is known to be on a USB port.
fn low_polling_finding(hz: u32, usb: bool) -> Option<(Severity, &'static str, String)> {
    if hz < CHOPPY_POLLING_HZ {
        Some((
            Severity::Warning,
            "Very low polling rate",
            format!(
                "{} Hz is fewer reports than a 60 Hz screen shows frames, so the pointer moves in visible steps. {}A USB mouse should report 125 Hz or more: {}check the polling rate in its software and try another USB port.",
                hz,
                if usb {
                    ""
                } else {
                    "A mouse on Bluetooth, or on a receiver that works like it, normally reports at 67-133 Hz: this slow, it is likely in a power-saving mode (charge it) or was given a slow connection (re-pair it). "
                },
                if usb { "charge it if it has a battery, " } else { "" }
            ),
        ))
    } else if hz < USB_MIN_POLLING_HZ && !usb {
        Some((
            Severity::Info,
            "Low polling rate",
            format!(
                "{} Hz is normal for a mouse on a low-energy wireless link (Bluetooth, or a receiver that works like it), which reports about 67-133 times a second, and for one on a PS/2 port (100 Hz). A wired mouse, or one with a gaming receiver, should report 125 Hz or more: if this is one, check the polling rate in its software and try another USB port.",
                hz
            ),
        ))
    } else {
        None
    }
}

/// A DPI at which a mouse moved briskly fills every report at 8 kHz.
const HIGH_RATE_DPI: f64 = 1600.0;

/// An interval of fast movement in the movement step.
#[derive(Debug)]
struct TimedInterval {
    interval: FastInterval,
    /// Counts in the smaller of its two reports, to leave out the small
    /// reports around a brief stop.
    smaller: f64,
    /// Intervals of up to a poll seen before it, fast or not.
    all_before: usize,
}

/// The report rate is unsteady when more than this percentage of the
/// intervals are off the typical one...
const MAX_UNSTABLE_PERCENT: f64 = 10.0;
/// ... or this, over Bluetooth or a receiver like it, while hardly any
/// report is missing. A mouse that makes 125 reports a second skips one event
/// in fifteen of a 7.5 ms connection, and an ordinary link misses a few more.
const MAX_UNSTABLE_PERCENT_LOW_ENERGY: f64 = 20.0;

const DROPOUT_ADVICE: &str = "The connection is dropping out: move a wireless receiver closer and away from USB 3 ports and cables, charge the mouse, re-pair a Bluetooth mouse, or try another USB port, hub or cable.";

/// `text` to go on a sentence with.
fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// "Once" or "3 times".
fn times(n: usize) -> String {
    if n == 1 {
        "Once".to_string()
    } else {
        format!("{} times", n)
    }
}

fn longest(gaps: &[f64]) -> f64 {
    gaps.iter().copied().fold(0.0, f64::max)
}

/// "250 ms" or "200-1200 ms".
fn ms_range(gaps: &[f64]) -> String {
    let longest = longest(gaps).round();
    let shortest = gaps.iter().copied().fold(f64::MAX, f64::min).round();
    if shortest < longest {
        format!("{:.0}-{:.0} ms", shortest, longest)
    } else {
        format!("{:.0} ms", longest)
    }
}

/// What the gaps of the movement step were (lengths in ms).
#[derive(Default)]
struct JudgedGaps {
    caught_up: Vec<f64>,
    lost: Vec<f64>,
    abrupt: Vec<f64>,
    /// How many of the abrupt ones no hand can have made without lifting the
    /// mouse (see `GapKind::CutOff`).
    cut_off: usize,
    /// Those of up to a second that were taken for the hand stopping.
    stops: Vec<f64>,
    /// Whether at this rate a freeze that loses the movement can be told
    /// from a hard stop.
    certain: bool,
}

/// What the intervals of the fast movement showed.
struct Timed {
    /// Late reports (or deliveries, see `unit`)...
    stutters: usize,
    /// ... of this many intervals.
    intervals: usize,
    unit: &'static str,
    /// The longest interval (ms).
    worst: f64,
    lost_percent: f64,
    /// Whether the late reports are a fault (see [`rate_stutters`]).
    has_stutters: bool,
}

impl Timed {
    fn new(
        rating: StutterRating,
        stutters: usize,
        intervals: usize,
        unit: &'static str,
        worst: f64,
        lost_percent: f64,
    ) -> Self {
        Timed {
            stutters,
            intervals,
            unit,
            worst,
            lost_percent,
            // The Stutter test needs a few seconds of movement; the time lost
            // counts from the first
            has_stutters: lost_percent > FAIR_LOST_PERCENT
                || matches!(rating, StutterRating::Fair | StutterRating::Poor),
        }
    }
}

/// Switch bounces in one run at which the switch is failing. A healthy
/// switch does not split clicks (see `analysis::clicks`), but one or two can
/// be a fluke or a very fast finger, so they ask for a re-test, as scroll
/// skips do (`scroll::SKIP_FAULT_COUNT`). Every test that counts bounces
/// (Auto Diagnostics, the GUI and CLI Double-Click tests) uses this rule.
pub const CONFIRMED_BOUNCES: usize = 3;

/// What a number of switch bounces in one run means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BounceVerdict {
    None,
    /// One or two: re-run, a repeat means the switch is starting to fail.
    Possible,
    /// [`CONFIRMED_BOUNCES`] or more: a failing switch.
    Failing,
}

pub fn bounce_verdict(bounces: usize) -> BounceVerdict {
    match bounces {
        0 => BounceVerdict::None,
        n if n < CONFIRMED_BOUNCES => BounceVerdict::Possible,
        _ => BounceVerdict::Failing,
    }
}

/// Title of the finding [`AutoTest::input_lost`] adds once per step.
const INPUT_LOST_TITLE: &str = "Input lost during the step";
/// ... and what the line under the verdict says of it.
const INPUT_LOST_REASON: &str = "input from the mouse stopped (it was unplugged, its link dropped out, or another input was chosen).";

/// Where a button is clicked often enough to catch a rare fault.
const WHERE_TO_CLICK_MORE: &str =
    "on the Click Response page (in the command-line program: Click Stickiness Test)";

/// How to get the checks that need raw input.
pub fn raw_input_advice(os: &str) -> &'static str {
    match os {
        "linux" | "windows" => "To run what needs raw input, set Measure on the Dashboard to Auto or to your mouse and click with it: the input source must read RAW INPUT. If it does not, the Dashboard says why.",
        _ => "This system gives programs no more precise input, so what needs raw input can only be run on Linux or Windows.",
    }
}

/// The part of a finding that fits on one line under the verdict: whole
/// sentences from its start, or its title when even the first is too long.
fn short_reason(f: &Finding) -> String {
    const MAX_CHARS: usize = 170;
    let mut end = 0;
    let mut chars = f.detail.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next_is_space = chars.peek().is_none_or(|&(_, next)| next == ' ');
        if c == '.' && next_is_space {
            if f.detail[..=at].chars().count() > MAX_CHARS {
                break;
            }
            end = at + 1;
        }
    }
    if end == 0 {
        format!("{} (see below).", uncapitalised(&f.title))
    } else {
        uncapitalised(&f.detail[..end])
    }
}

/// `text` to go on after a dash. Names and abbreviations keep their capital.
fn uncapitalised(text: &str) -> String {
    let mut chars = text.chars();
    match (chars.next(), chars.clone().next()) {
        (Some(first), Some(second)) if !second.is_uppercase() => {
            first.to_lowercase().chain(chars).collect()
        }
        _ => text.to_string(),
    }
}

/// The diagnostics state machine.
#[derive(Debug)]
pub struct AutoTest {
    cfg: Config,
    phases: Vec<Phase>,
    state: State,
    now: f64,
    started_at: f64,
    findings: Vec<Finding>,
    metrics: Metrics,
    phases_completed: Vec<Phase>,
    report: Option<Report>,
    /// Phases whose data was too thin to judge (or that found a part which
    /// registered nothing); any entry rules out a Healthy verdict. Push the
    /// phase just before the finding that says why: `push` then marks it.
    untested: Vec<Phase>,
    /// How many entries of `untested` have such a finding.
    explained: usize,
    /// Events seen in the rest step (settling time included), and after it.
    rest_events: usize,
    active_events: usize,
    /// Movement seen in any step.
    motion_seen: bool,
    // Rest
    rest: RestRecording,
    // Movement
    /// Time and counts of the previous motion report.
    last_move: Option<(f64, i32, i32)>,
    /// Intervals (up to a poll) between consecutive reports that form a
    /// saturated pair, and all intervals up to a poll (ms).
    fast: Vec<TimedInterval>,
    /// Whether the last report ended one of them.
    last_was_fast: bool,
    all_ms: Vec<f64>,
    /// Gaps longer than a poll, judged once the usual speed is known: a
    /// stop, a lift or a freeze (see `stutter::judge_gap`).
    gap_tracker: GapTracker,
    gaps: Vec<Gap>,
    /// Reports pinned at the report format's limit.
    clip: ClipCheck,
    /// Running sum of the `fast` intervals, checked on every report.
    fast_total_ms: f64,
    movement_pauses: usize,
    /// The Stutter test's detector: it reads the movement stretch by
    /// stretch, which shows a report rate that changes, and lost reports in
    /// the faster stretches of a slow hand.
    detector: StutterDetector,
    // Clicks
    /// The click tests' record of every button, so all judge alike.
    clicks: ClickLog,
    // Scroll
    /// The Scroll Wheel test's checker, so both count skips alike.
    wheel: WheelCheck,
    // Lift
    /// Created when the lift step first sees input or time pass.
    lift: Option<LiftDetector>,
    lift_tally: LiftTally,
}

impl AutoTest {
    pub fn new(cfg: Config) -> Self {
        let mut phases = vec![Phase::Rest];
        if cfg.timing_reliable {
            phases.push(Phase::Movement);
        }
        phases.push(Phase::Clicks);
        if cfg.include_scroll {
            phases.push(Phase::Scroll);
        }
        // Lift-off sums raw sensor counts over the first 100 ms of motion and
        // converts them to mm with the DPI; per-frame, OS-accelerated pointer
        // deltas cannot be judged that way.
        if cfg.include_lift && cfg.timing_reliable {
            phases.push(Phase::Lift);
        }
        let wheel = WheelCheck::with_config(&cfg);
        let clicks = ClickLog::new(&cfg);
        let mut detector = StutterDetector::new(cfg.stutter_multiplier);
        detector.set_dpi(cfg.dpi);
        detector.set_liftable(cfg.include_lift);
        Self {
            cfg,
            phases,
            state: State::Idle,
            now: 0.0,
            started_at: 0.0,
            findings: Vec::new(),
            metrics: Metrics::default(),
            phases_completed: Vec::new(),
            report: None,
            untested: Vec::new(),
            explained: 0,
            rest_events: 0,
            active_events: 0,
            motion_seen: false,
            rest: RestRecording::default(),
            last_move: None,
            fast: Vec::new(),
            last_was_fast: false,
            all_ms: Vec::new(),
            gap_tracker: GapTracker::new(MAX_JUDGED_GAP_MS),
            gaps: Vec::new(),
            clip: ClipCheck::new(),
            fast_total_ms: 0.0,
            movement_pauses: 0,
            detector,
            clicks,
            wheel,
            lift: None,
            lift_tally: LiftTally::default(),
        }
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The phases this run will go through.
    pub fn phases(&self) -> &[Phase] {
        &self.phases
    }

    /// Begin the run at time `now` (seconds).
    pub fn start(&mut self, now: f64) {
        *self = AutoTest::new(self.cfg.clone());
        self.now = now;
        self.started_at = now;
        self.state = State::Running {
            index: 0,
            phase_start: now,
        };
    }

    /// Stop early. A report is still produced for the phases that finished.
    pub fn abort(&mut self) {
        if let State::Running { index, .. } = self.state {
            let _ = index;
            self.finish(true);
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Running { .. })
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.state, State::Finished)
    }

    pub fn current_phase(&self) -> Option<Phase> {
        match self.state {
            State::Running { index, .. } => self.phases.get(index).copied(),
            _ => None,
        }
    }

    pub fn report(&self) -> Option<&Report> {
        self.report.as_ref()
    }

    /// The mouse as the report names it, or will: its real name can become
    /// known while the run is under way or after it (see `mouse_name`).
    pub fn device_mut(&mut self) -> Option<&mut DeviceInfo> {
        match &mut self.report {
            Some(report) => report.device.as_mut(),
            None => self.cfg.device.as_mut(),
        }
    }

    pub fn findings_so_far(&self) -> &[Finding] {
        &self.findings
    }

    /// Whether a step that has ended gave no result.
    pub fn step_undecided(&self, phase: Phase) -> bool {
        self.untested.contains(&phase)
    }

    /// Feed one input event that happened at time `t` (seconds).
    pub fn feed(&mut self, t: f64, event: &MouseEvent) {
        self.now = self.now.max(t);
        // The click step waits a moment after its last click: an event after
        // that belongs to the next step.
        if let State::Running { index, phase_start } = self.state {
            if self.phases[index] == Phase::Clicks {
                self.advance_if_done(index, phase_start);
            }
        }
        let (index, phase_start) = match self.state {
            State::Running { index, phase_start } => (index, phase_start),
            _ => return,
        };
        let phase = self.phases[index];
        let elapsed = t - phase_start;
        self.motion_seen |= matches!(*event, MouseEvent::Move { dx, dy } if dx != 0 || dy != 0);
        if phase == Phase::Rest {
            self.rest_events += 1;
        } else {
            self.active_events += 1;
        }
        match phase {
            Phase::Rest => self.feed_rest(elapsed, event),
            Phase::Movement => self.feed_movement(t, event),
            Phase::Clicks => self.feed_clicks(t, event),
            Phase::Scroll => self.feed_scroll(t, event),
            Phase::Lift => self.feed_lift(phase_start, t, event),
        }
        self.advance_if_done(index, phase_start);
    }

    /// The run's input stopped arriving: the mouse was unplugged, its cable,
    /// receiver or Bluetooth link dropped out, or another input was chosen.
    /// Call it for every moment the input is missing. The current step did
    /// not see everything the mouse did (a step that saw nothing would
    /// otherwise read as a still sensor or a clean lift), so it is not judged
    /// complete and the run cannot be Healthy.
    pub fn input_lost(&mut self) {
        let Some(phase) = self.current_phase() else {
            return;
        };
        // A release that came meanwhile is lost: a button that was down is no
        // stuck switch, and the first movement afterwards is no jump
        self.input_gap(self.now);
        if self
            .findings
            .iter()
            .any(|f| f.phase == phase && f.title == INPUT_LOST_TITLE)
        {
            return;
        }
        self.untested.push(phase);
        self.push(
            Severity::Info,
            phase,
            INPUT_LOST_TITLE,
            format!(
                "Input from the mouse stopped during the {} step: it was unplugged, its cable, receiver or Bluetooth link dropped out, or another input was chosen. The step did not see everything, so it is not judged. If you did none of these, the connection is failing: try another port or cable, or move the receiver closer.",
                phase.title().to_lowercase()
            ),
        );
    }

    /// Reports were lost just before the next event fed: the reader fell
    /// behind and the system dropped them (the mouse stayed connected; see
    /// `types::InputBatch::lost_data`). Nothing is judged across the gap:
    /// the next motion report starts a new interval, presses waiting for
    /// their release and the last press and release times are forgotten (a
    /// release restored after the gap carries the time of the drop, not its
    /// own), and a lift step in progress watches again from `t`, the time
    /// of the first event after the gap.
    pub fn input_gap(&mut self, t: f64) {
        self.last_move = None;
        self.gap_tracker.break_continuity();
        self.detector.break_continuity();
        self.clicks.input_gap();
        self.wheel.input_gap();
        if self.lift.is_some() {
            let (dpi, _) = self.lift_dpi();
            self.lift = Some(LiftDetector::new(dpi).watching_from(t));
        }
    }

    /// Advance time without an event. Call regularly (each frame / loop).
    pub fn tick(&mut self, now: f64) {
        self.now = self.now.max(now);
        if let State::Running { index, phase_start } = self.state {
            if self.phases[index] == Phase::Lift {
                self.tick_lift(phase_start, self.now);
            }
            self.advance_if_done(index, phase_start);
        }
    }

    /// Progress of the current phase, or `None` when not running.
    pub fn status(&self) -> Option<PhaseStatus> {
        let (index, phase_start) = match self.state {
            State::Running { index, phase_start } => (index, phase_start),
            _ => return None,
        };
        let phase = self.phases[index];
        let elapsed = (self.now - phase_start).max(0.0);
        let limit = self.phase_time_limit(phase);
        let time_progress = (elapsed / limit).min(1.0);
        let (data_progress, detail) = self.phase_data_progress(phase);
        Some(PhaseStatus {
            phase,
            index,
            total: self.phases.len(),
            elapsed_secs: elapsed,
            remaining_secs: (limit - elapsed).max(0.0),
            progress: time_progress.max(data_progress).min(1.0),
            detail,
        })
    }

    // ── phase bookkeeping ──────────────────────────────────────────────

    fn phase_time_limit(&self, phase: Phase) -> f64 {
        match phase {
            Phase::Rest => self.cfg.rest_settle_secs + self.cfg.rest_secs,
            Phase::Movement => self.cfg.movement_secs,
            Phase::Clicks => self.clicks_time_limit(),
            Phase::Scroll => self.cfg.scroll_secs,
            Phase::Lift => self.cfg.lift_secs,
        }
    }

    /// Somebody still clicking is still following the instruction, so the
    /// click step waits for them.
    fn clicks_time_limit(&self) -> f64 {
        let shortest = self.cfg.clicks_secs;
        match (self.state, self.clicks.last_press()) {
            (State::Running { phase_start, .. }, Some((t, _))) => (t - phase_start
                + self.cfg.clicks_idle_secs)
                .clamp(shortest, self.cfg.clicks_max_secs.max(shortest)),
            _ => shortest,
        }
    }

    fn phase_data_progress(&self, phase: Phase) -> (f64, String) {
        match phase {
            Phase::Rest => (
                0.0,
                if self.metrics.rest_move_events == 0 && self.metrics.rest_clicks == 0 {
                    "No input so far - good".to_string()
                } else {
                    format!(
                        "{} movement report(s), {} click(s) while at rest",
                        self.metrics.rest_move_events, self.metrics.rest_clicks
                    )
                },
            ),
            Phase::Movement => {
                let n = self.fast.len();
                let progress = (n as f64 / self.cfg.movement_target_intervals as f64)
                    .min(self.fast_secs() / self.cfg.movement_target_secs);
                // The latest few seconds are enough to show, at any rate
                let recent = &self.fast[n.saturating_sub(2000)..];
                let all = recent.first().map_or(0, |f| f.all_before);
                let intervals: Vec<FastInterval> = recent.iter().map(|f| f.interval).collect();
                let reading = read_rate(&intervals, &self.all_ms[all..], MIN_FAST_INTERVALS);
                let hz = reading
                    .map(|r| match r.delivered_apart() {
                        Some(delivered) => format!("~{:.0} reports/s", delivered),
                        None => format!("~{} Hz", r.poll_hz()),
                    })
                    .unwrap_or_else(|| "measuring...".to_string());
                // Most reports too slow to time: tell the user while they can
                // still do something about it.
                let seen = self.all_ms.len();
                let too_slow = seen >= 50 && n * 2 < seen;
                let hint = if too_slow || (reading.is_none() && n >= MIN_FAST_INTERVALS) {
                    let mut latest = self.all_ms[seen.saturating_sub(200)..].to_vec();
                    if median_in_place(&mut latest).is_some_and(|ms| ms < 0.4) {
                        " - move faster, or raise the DPI to 1600 or more"
                    } else {
                        " - move faster"
                    }
                } else {
                    ""
                };
                (progress, format!("{} fast reports, {}{}", n, hz, hint))
            }
            Phase::Clicks => {
                let l = self.clicks.clicks(MouseButton::Left);
                let r = self.clicks.clicks(MouseButton::Right);
                let p = (l as f64 / self.cfg.clicks_target_left as f64)
                    .min(r as f64 / self.cfg.clicks_target_right as f64);
                (
                    p,
                    format!(
                        "Left {}/{}, right {}/{}{}",
                        l,
                        self.cfg.clicks_target_left,
                        r,
                        self.cfg.clicks_target_right,
                        self.other_clicks_detail()
                    ),
                )
            }
            Phase::Scroll => {
                let u = self.metrics.scroll_up;
                let d = self.metrics.scroll_down;
                let p = (u as f64 / self.cfg.scroll_target_each as f64)
                    .min(d as f64 / self.cfg.scroll_target_each as f64);
                (
                    p,
                    format!(
                        "Down {}/{}, up {}/{}",
                        d, self.cfg.scroll_target_each, u, self.cfg.scroll_target_each
                    ),
                )
            }
            Phase::Lift => (
                0.0,
                format!("{} jump(s) detected", self.lift_tally.jump_sized_count()),
            ),
        }
    }

    fn phase_criteria_met(&self, phase: Phase) -> bool {
        match phase {
            Phase::Rest | Phase::Lift => false,
            Phase::Movement => {
                self.fast.len() >= self.cfg.movement_target_intervals
                    && self.fast_secs() >= self.cfg.movement_target_secs
            }
            Phase::Clicks => {
                // Without precise times bounce is not judged: no need to wait
                let settled = !self.cfg.timing_reliable
                    || self
                        .clicks
                        .last_edge()
                        .is_none_or(|t| self.now - t >= self.cfg.clicks_settle_secs);
                settled
                    && self.clicks.clicks(MouseButton::Left) >= self.cfg.clicks_target_left
                    && self.clicks.clicks(MouseButton::Right) >= self.cfg.clicks_target_right
            }
            Phase::Scroll => {
                self.metrics.scroll_up >= self.cfg.scroll_target_each
                    && self.metrics.scroll_down >= self.cfg.scroll_target_each
            }
        }
    }

    fn advance_if_done(&mut self, index: usize, phase_start: f64) {
        let phase = self.phases[index];
        let elapsed = self.now - phase_start;
        let timed_out = elapsed >= self.phase_time_limit(phase);
        if !timed_out && !self.phase_criteria_met(phase) {
            return;
        }
        self.finalize_phase(phase);
        self.phases_completed.push(phase);
        let next = index + 1;
        if next >= self.phases.len() {
            self.finish(false);
        } else {
            self.state = State::Running {
                index: next,
                phase_start: self.now,
            };
        }
    }

    fn finish(&mut self, aborted: bool) {
        let covered = self.settle_undecided(aborted);
        let has_critical = self
            .findings
            .iter()
            .any(|f| f.severity == Severity::Critical);
        let has_warning = self
            .findings
            .iter()
            .any(|f| f.severity == Severity::Warning);
        // Healthy means every step ran and had something to judge; a skipped
        // step or a part that registered nothing leaves the run Inconclusive.
        let all_done = self
            .phases
            .iter()
            .all(|p| self.phases_completed.contains(p));
        let enough_data = all_done && self.untested.is_empty();
        let verdict = if has_critical {
            Verdict::Faulty
        } else if has_warning {
            Verdict::Attention
        } else if !enough_data {
            Verdict::Inconclusive
        } else {
            Verdict::Healthy
        };
        let undecided = self.undecided_steps(&covered);
        let mut findings = self.findings.clone();
        if !self.cfg.timing_reliable {
            // First among the notes: it limits what all the others mean
            findings.insert(
                0,
                Finding {
                    severity: Severity::Info,
                    phase: Phase::Movement,
                    title: "Timing checks skipped".to_string(),
                    detail: format!(
                        "Raw input is not available, so only checks that need neither precise report timing nor raw sensor counts were run (phantom input at rest, buttons and wheel directions registering, stuck or sticky buttons). Polling rate, stutters, switch bounce, very short presses, scroll-wheel skips and lift-off jumps were NOT tested. {}",
                        raw_input_advice(std::env::consts::OS)
                    ),
                    undecided: false,
                },
            );
        }
        findings.sort_by_key(|f| (std::cmp::Reverse(f.severity), !f.undecided));
        self.report = Some(Report {
            verdict,
            findings,
            metrics: self.metrics.clone(),
            device: self.cfg.device.clone(),
            phases: self.phases.clone(),
            phases_completed: self.phases_completed.clone(),
            untested: {
                let mut untested = self.untested.clone();
                untested.dedup();
                untested
            },
            undecided,
            left_out: [
                (Phase::Scroll, self.cfg.include_scroll),
                (Phase::Lift, self.cfg.include_lift),
            ]
            .into_iter()
            .filter(|&(_, included)| !included)
            .map(|(phase, _)| phase)
            .collect(),
            aborted,
            timing_reliable: self.cfg.timing_reliable,
            duration_secs: self.now - self.started_at,
        });
        self.state = State::Finished;
    }

    /// Now that the whole run is known, drop what the single steps could
    /// only guess at: a step that saw no click says the button may be dead,
    /// but not when the mouse was gone or never sent anything at all.
    /// Returns the steps that one finding (on the first of them) now speaks
    /// for, if any.
    fn settle_undecided(&mut self, aborted: bool) -> Vec<Phase> {
        let lost: Vec<Phase> = self
            .findings
            .iter()
            .filter(|f| f.title == INPUT_LOST_TITLE)
            .map(|f| f.phase)
            .collect();
        // "Perfectly still" is no result of a mouse that was not there
        let unseen_at_rest = lost.contains(&Phase::Rest) && self.metrics.rest_move_events == 0;
        self.findings.retain(|f| {
            f.title == INPUT_LOST_TITLE
                || f.severity != Severity::Info
                || !(f.undecided && lost.contains(&f.phase)
                    || unseen_at_rest && f.phase == Phase::Rest)
        });
        if aborted || !lost.is_empty() {
            return Vec::new();
        }
        let steps = |cover: &dyn Fn(Phase) -> bool| -> Vec<Phase> {
            self.phases.iter().copied().filter(|&p| cover(p)).collect()
        };
        let (covered, title, detail) = if self.active_events == 0 {
            // A device that never sent anything was not seen to be still
            // either; one that did in the rest step was.
            let silent = self.rest_events == 0;
            let detail = if !self.cfg.timing_reliable {
                "Nothing was received during the steps: either nothing was done, or it was done outside this window, where clicks and scrolls are not seen. Run it again with the pointer over this window."
            } else if silent {
                "Nothing was received from this device: either it is not the mouse you used, another program has taken it, or nothing was done during the steps. If you did use a mouse, choose its entry and run the check again."
            } else {
                "Nothing was received from this device after the first step: either it is not the mouse you used, its connection was lost, or nothing was done. Run the check again and use the mouse as each step asks."
            };
            (
                steps(&|p| silent || p != Phase::Rest),
                "No input received",
                detail,
            )
        } else if !self.motion_seen && self.phases_completed.contains(&Phase::Movement) {
            (
                steps(&|p| matches!(p, Phase::Movement | Phase::Lift)),
                "No movement received",
                "Clicks or scrolling arrived, but no movement at all: if you did move it, its sensor may be dead, or it is a virtual machine, remote desktop or tablet pointer. If the pointer follows it outside this test, the sensor works: test the mouse on the computer it is plugged into.",
            )
        } else {
            return Vec::new();
        };
        self.findings
            .retain(|f| f.severity != Severity::Info || !covered.contains(&f.phase));
        self.untested.retain(|p| !covered.contains(p));
        self.explained = self.untested.len();
        self.untested.push(covered[0]);
        self.push(Severity::Info, covered[0], title, detail.to_string());
        self.untested.extend(&covered[1..]);
        let order = |p: &Phase| self.phases.iter().position(|q| q == p);
        self.untested.sort_by_key(order);
        covered
    }

    /// The steps without a result and why, in order. `covered` are the steps
    /// the finding on the first of them speaks for.
    fn undecided_steps(&self, covered: &[Phase]) -> Vec<UndecidedSteps> {
        let mut out: Vec<UndecidedSteps> = Vec::new();
        for &phase in &self.phases {
            if covered.iter().skip(1).any(|&p| p == phase) {
                continue;
            }
            let of_step = || self.findings.iter().filter(|f| f.phase == phase);
            let reasons: Vec<&Finding> = of_step().filter(|f| f.undecided).collect();
            let reason =
                match reasons[..] {
                    [one] if one.title == INPUT_LOST_TITLE => INPUT_LOST_REASON.to_string(),
                    [one] => short_reason(one),
                    [_, _, ..] => {
                        let titles: Vec<String> =
                            reasons.iter().map(|f| uncapitalised(&f.title)).collect();
                        format!("{} (see below).", titles.join("; "))
                    }
                    [] if self.untested.contains(&phase) => {
                        match of_step().max_by_key(|f| f.severity) {
                        Some(f) if f.severity > Severity::Info => {
                            "a problem was found, but the rest of the step could not be checked (see below).".to_string()
                        }
                        Some(f) => format!("{} (see below).", uncapitalised(&f.title)),
                        None => "too little was recorded.".to_string(),
                    }
                    }
                    [] if self.phases_completed.contains(&phase) => continue,
                    [] => "not finished, the run was stopped.".to_string(),
                };
            match out.last_mut() {
                Some(last) if last.reason == reason => last.steps.push(phase),
                _ => out.push(UndecidedSteps {
                    steps: if covered.first() == Some(&phase) {
                        covered.to_vec()
                    } else {
                        vec![phase]
                    },
                    reason,
                }),
            }
        }
        out
    }

    /// Seconds of fast movement timed so far.
    fn fast_secs(&self) -> f64 {
        self.fast_total_ms / 1000.0
    }

    fn push(&mut self, severity: Severity, phase: Phase, title: &str, detail: String) {
        // The first note after a step was entered in `untested` says why
        let undecided = severity == Severity::Info
            && self.untested.len() > self.explained
            && self.untested.last() == Some(&phase);
        if undecided {
            self.explained = self.untested.len();
        }
        self.findings.push(Finding {
            severity,
            phase,
            title: title.to_string(),
            detail,
            undecided,
        });
    }

    // ── Rest ───────────────────────────────────────────────────────────

    fn feed_rest(&mut self, elapsed: f64, event: &MouseEvent) {
        let t = elapsed - self.cfg.rest_settle_secs;
        if t < 0.0 {
            return;
        }
        self.rest.event(t, event);
        match event {
            MouseEvent::Move { dx, dy } => {
                if *dx != 0 || *dy != 0 {
                    self.metrics.rest_move_events += 1;
                    self.metrics.rest_distance_counts += (*dx as f64).hypot(*dy as f64);
                }
            }
            MouseEvent::ButtonPress(_) => self.metrics.rest_clicks += 1,
            MouseEvent::ButtonRelease(_) => {}
            MouseEvent::Scroll { .. } => self.metrics.rest_scroll_events += 1,
        }
    }

    /// The step is judged by `rest::judge`, as the Jitter tests are.
    fn finalize_rest(&mut self) {
        let scale = Scale::new(self.cfg.timing_reliable, self.cfg.dpi);
        let judged = rest::judge(
            &self.rest,
            self.cfg.rest_secs.ceil() as usize,
            self.cfg.rest_spread_windows,
            scale,
        );
        self.metrics.rest_motion_seconds = judged.active_seconds;
        self.metrics.rest_reach_counts = judged.reach;
        self.metrics.rest_reach_mm = match scale {
            Scale::Dpi(_) => scale.mm(judged.reach),
            _ => None,
        };
        self.metrics.rest_drift_per_minute = judged.drift_per_minute();
        let severity = match judged.kind.rank() {
            3 => Severity::Critical,
            2 => Severity::Warning,
            1 => {
                self.untested.push(Phase::Rest);
                Severity::Info
            }
            _ => Severity::Info,
        };
        self.push(
            severity,
            Phase::Rest,
            judged.kind.title(),
            judged.movement_text(!self.cfg.include_lift),
        );
        if let Some((title, text)) = judged.click_text() {
            let severity = match judged.clicks {
                PhantomInput::Repeated(_) => Severity::Critical,
                PhantomInput::Once => Severity::Warning,
                PhantomInput::ByHand | PhantomInput::None => {
                    self.untested.push(Phase::Rest);
                    Severity::Info
                }
            };
            self.push(severity, Phase::Rest, title, text);
        }
        if let Some((title, text)) = judged.scroll_text() {
            let severity = if judged.scrolls == PhantomInput::ByHand {
                self.untested.push(Phase::Rest);
                Severity::Info
            } else {
                Severity::Warning
            };
            self.push(severity, Phase::Rest, title, text);
        }
    }

    // ── Movement ───────────────────────────────────────────────────────

    fn feed_movement(&mut self, t: f64, event: &MouseEvent) {
        if let MouseEvent::Move { dx, dy } = *event {
            if dx == 0 && dy == 0 {
                return;
            }
            self.clip.feed(dx, dy);
            self.detector.feed(t, dx, dy);
            self.gaps.extend(self.gap_tracker.feed(t * 1000.0, dx, dy));
            let follows = std::mem::take(&mut self.last_was_fast);
            if let Some((last_t, ldx, ldy)) = self.last_move {
                let interval_ms = (t - last_t) * 1000.0;
                if interval_ms > MAX_FREEZE_MS {
                    self.movement_pauses += 1;
                } else if interval_ms > MAX_POLL_INTERVAL_MS {
                    self.metrics.movement_gaps += 1;
                    self.metrics.longest_gap_ms = self.metrics.longest_gap_ms.max(interval_ms);
                } else if interval_ms > 0.0 {
                    // Only fast movement in a steady direction is certain to
                    // report on every poll (a reversal inside one poll
                    // cancels its counts), as in the Stutter test.
                    if is_saturated_pair((ldx, ldy), (dx, dy)) {
                        let size = (dx as f64).hypot(dy as f64);
                        let all_before = self.all_ms.len();
                        self.last_was_fast = true;
                        self.fast.push(TimedInterval {
                            interval: FastInterval {
                                ms: interval_ms,
                                size,
                                follows,
                            },
                            smaller: size.min((ldx as f64).hypot(ldy as f64)),
                            all_before,
                        });
                        self.fast_total_ms += interval_ms;
                    }
                    self.all_ms.push(interval_ms);
                }
            }
            self.last_move = Some((t, dx, dy));
        }
    }

    /// Fast-movement intervals to judge: those whose smaller report is not
    /// one of the small reports of a hand slowing to a stop (see
    /// `stutter::MIN_RELATIVE_REPORT_SIZE`).
    fn judged_intervals(&self) -> Vec<FastInterval> {
        let mut sizes: Vec<f64> = self.fast.iter().map(|f| f.interval.size).collect();
        let Some(median_size) = median_in_place(&mut sizes) else {
            return Vec::new();
        };
        let mut left_out = false;
        let judged: Vec<FastInterval> = self
            .fast
            .iter()
            .filter_map(|f| {
                let keep = f.smaller >= MIN_RELATIVE_REPORT_SIZE * median_size;
                let follows = f.interval.follows && !left_out;
                left_out = !keep;
                keep.then_some(FastInterval {
                    follows,
                    ..f.interval
                })
            })
            .collect();
        without_catch_up(&judged)
    }

    /// Judge the gaps longer than a poll (see `stutter::judge_gap`), and
    /// take the catch-up after a freeze out of the clipping check.
    fn judge_gaps(&mut self, usable: &[FastInterval]) -> JudgedGaps {
        self.gaps.extend(self.gap_tracker.finish());
        let mut judged = JudgedGaps::default();
        // The poll period, however slow the hand was: a link that keeps
        // dropping out may be why little was timed
        let reading = read_rate(usable, &[], 1);
        // What a hand can do to a mouse does not hold for a ball or a stick:
        // a finger sets a ball off and stops it within a few milliseconds
        let dpi = self.cfg.dpi.filter(|_| self.cfg.include_lift);
        let Some(pace) = reading.and_then(|r| {
            let batched = r.batching.is_some();
            Pace::new(usable.iter().copied(), r.period_ms, batched, dpi)
        }) else {
            return judged;
        };
        judged.certain = pace.no_hand_stops_so_fast();
        for gap in &self.gaps {
            match judge_gap(gap, &pace) {
                GapKind::CaughtUp => {
                    self.clip.forget_catch_up(gap);
                    judged.caught_up.push(gap.ms);
                }
                GapKind::Lost => judged.lost.push(gap.ms),
                kind @ (GapKind::Abrupt | GapKind::CutOff) => {
                    judged.abrupt.push(gap.ms);
                    judged.cut_off += usize::from(kind == GapKind::CutOff);
                }
                GapKind::Stop if gap.ms <= MAX_FREEZE_MS => judged.stops.push(gap.ms),
                GapKind::Stop => {}
            }
        }
        judged
    }

    fn finalize_movement(&mut self) {
        let usable = self.judged_intervals();
        // An empty sum is -0.0, which would be printed as such
        let usable_secs = usable.iter().map(|i| i.ms).sum::<f64>() / 1000.0 + 0.0;
        let gaps = self.judge_gaps(&usable);
        let frozen: Vec<f64> = gaps.caught_up.iter().chain(&gaps.lost).copied().collect();
        // A silence that lasts until the step ends has no report after it
        let input_lost = self
            .findings
            .iter()
            .any(|f| f.phase == Phase::Movement && f.title == INPUT_LOST_TITLE);
        let silent = |(t, ..): (f64, i32, i32)| (self.now - t) * 1000.0 > MAX_FREEZE_MS;
        if !input_lost && self.last_move.is_some_and(silent) {
            self.movement_pauses += 1;
        }
        self.metrics.move_intervals = usable.len();
        self.metrics.movement_pauses = self.movement_pauses;
        self.metrics.movement_freezes = frozen.len();
        self.metrics.movement_dropouts = gaps.lost.len();
        self.metrics.movement_abrupt_stops = gaps.abrupt.len();
        self.metrics.max_interval_ms = frozen.iter().copied().fold(0.0, f64::max);
        // A freeze is judged whether or not enough movement was timed: the
        // link dropping out may be why there was too little.
        self.push_movement_freezes(&gaps);
        let all_gaps = self
            .gaps
            .iter()
            .filter(|g| g.ms <= MAX_JUDGED_GAP_MS)
            .count();
        let unexplained =
            unexplained_stops(frozen.len(), gaps.abrupt.len(), gaps.cut_off, all_gaps);
        if let Some(stops) = unexplained {
            self.push_unexplained_stops(stops, &gaps);
        }
        // Gaps over a second that no finding above covers
        let mut covered = frozen.clone();
        if unexplained.is_some() {
            covered.extend(&gaps.abrupt);
        }
        let pauses = self
            .movement_pauses
            .saturating_sub(covered.iter().filter(|&&ms| ms > MAX_FREEZE_MS).count());

        let reading = read_rate(&usable, &self.all_ms, 1);
        // So is clipping: it only shows in fast movement.
        if let Some(c) = self.clip.clipping() {
            let rate = (usable_secs > 0.0).then_some(usable.len() as f64 / usable_secs);
            self.push_clipping(c, rate);
        }
        if let Some(change) = self.detector.rate_change() {
            self.push_rate_change(change);
            self.push_movement_pauses(pauses);
            return;
        }
        let Some(reading) = reading.filter(|_| {
            usable.len() >= self.cfg.movement_min_intervals
                && usable_secs >= self.cfg.movement_min_secs
        }) else {
            // What the Stutter test finds in the faster stretches holds all
            // the same
            let lossy = self.detector.lossy_note();
            let stutters = matches!(
                self.detector.late_rating(),
                StutterRating::Fair | StutterRating::Poor
            );
            let fault = lossy.is_some() || stutters;
            if let Some(note) = lossy {
                self.push(
                    Severity::Warning,
                    Phase::Movement,
                    "Reports are being lost",
                    note,
                );
            }
            if stutters {
                self.push_detected_stutters();
            }
            self.untested.push(Phase::Movement);
            self.push_undecided_rate(usable.len(), usable_secs, reading.is_none(), fault);
            self.push_movement_pauses(pauses);
            return;
        };

        // A Bluetooth mouse can deliver several reports at once, one
        // connection event apart: the cursor moves once per delivery, so
        // rate and steadiness are judged per delivery.
        let batching = reading.batching;
        let ms: Vec<f64> = usable.iter().map(|i| i.ms).collect();
        let timed = match batching {
            Some(_) => event_intervals_ms(&ms),
            None => ms,
        };
        let timed_secs = timed.iter().sum::<f64>() / 1000.0;
        let unit = if batching.is_some() {
            "deliveries"
        } else {
            "reports"
        };
        // Saturated reports come once per poll, so their typical interval is
        // the poll period itself (or that of the radio link behind the port).
        let period = reading.period_ms;
        let hz = reading.poll_hz();
        // Deliveries 5+ ms apart are connection events, not a USB rate
        let nominal = usb_nominal_rate(hz as f64).filter(|_| batching.is_none());
        let low_energy = period >= MIN_EVENT_PERIOD_MS && nominal.is_none();
        // How many reports arrive, and why not all. When the typical report
        // of the step holds too few counts, its faster stretches still tell.
        let faster = self.detector.delivered();
        let (delivered_hz, shortfall, apart) = match reading.delivered_hz {
            Some(delivered) => (
                Some(delivered),
                reading.shortfall,
                reading.delivered_apart(),
            ),
            None => (
                faster.avg_hz(),
                faster.shortfall(),
                faster.apart_from(hz as f64),
            ),
        };
        // The reports that are missing show the USB rate the mouse is asked
        // at: then it is no Bluetooth mouse, and has no odd rate of its own
        let port_known = usb_port_rate(shortfall, batching.is_some()).is_some();
        let own_pace = matches!(shortfall, Shortfall::OwnPace { .. });
        self.metrics.polling_hz = Some(hz);
        self.metrics.polling_nominal_hz = nominal;
        self.metrics.delivered_hz = delivered_hz.map(|hz| hz.round() as u32);
        self.metrics.batched_delivery = batching.is_some();
        let worst = timed.iter().copied().fold(0.0, f64::max);
        self.metrics.max_interval_ms = self.metrics.max_interval_ms.max(worst);

        let stutter_gap = (period * self.cfg.stutter_multiplier).max(self.cfg.min_stutter_gap_ms);
        let unstable_dev = (period * self.cfg.unstable_fraction).max(self.cfg.timing_jitter_ms);
        let late: Vec<f64> = timed.iter().copied().filter(|&i| i > stutter_gap).collect();
        let stutters = late.len();
        let noticeable = late
            .iter()
            .filter(|&&i| i - period >= MODERATE_LATE_MS)
            .count();
        let unstable = timed
            .iter()
            .filter(|&&i| (i - period).abs() > unstable_dev)
            .count();
        self.metrics.stutter_count = stutters;
        self.metrics.stutter_rate_percent = stutters as f64 / timed.len().max(1) as f64 * 100.0;
        self.metrics.unstable_interval_percent =
            unstable as f64 / timed.len().max(1) as f64 * 100.0;
        // Severity is judged on the share of movement time spent waiting for
        // late reports, which means the same at 125 Hz and at 8 kHz (a count
        // of late reports would need 64x more hitches at 8 kHz to register).
        let lost_percent = late.iter().map(|i| i - period).sum::<f64>()
            / (timed_secs * 1000.0).max(f64::MIN_POSITIVE)
            * 100.0;

        self.push(
            Severity::Info,
            Phase::Movement,
            "Polling rate measured",
            format!(
                "{}Typical {} {:.3} ms = {} Hz, from {} reports sent in {:.0} s of fast movement.{}",
                apart.map_or(String::new(), |delivered| format!(
                    "About {:.0} {} a second arrive. ",
                    delivered, unit
                )),
                match batching {
                    Some(_) => "interval between deliveries",
                    None => "report interval",
                },
                period,
                hz,
                usable.len(),
                usable_secs,
                match nominal.filter(|_| apart.is_none()) {
                    Some(n) => format!(
                        " The mouse is running at {} Hz.{}",
                        n,
                        low_setting_hint(n).map_or(String::new(), |hint| format!(" {}", hint))
                    ),
                    // Rates under the lowest USB one have a finding of
                    // their own
                    None => no_usb_rate_note(hz as f64)
                        .filter(|_| batching.is_none() && !own_pace && !port_known)
                        .filter(|_| hz >= USB_MIN_POLLING_HZ)
                        .map_or(String::new(), |note| format!(" {}", note)),
                }
            ),
        );
        if let Some(b) = batching {
            self.push(
                Severity::Info,
                Phase::Movement,
                "Reports arrive in batches",
                format!(
                    "{:.1} reports arrive together per delivery on average, one delivery every {:.1} ms, as a Bluetooth mouse sends the reports it has ready once per connection event. The cursor moves once per delivery, so the rate and steadiness here are judged per delivery ({} Hz), not per report.",
                    b.reports_per_event, b.event_period_ms, hz
                ),
            );
        }
        let arriving = apart.map_or(hz, |delivered| delivered.round() as u32);
        // In visible steps whatever the reason; otherwise the losses have a
        // finding of their own
        let judged = match apart {
            Some(delivered) if arriving >= CHOPPY_POLLING_HZ => {
                rate_without_loss(delivered, shortfall).round() as u32
            }
            _ => arriving,
        };
        if let Some((severity, title, detail)) = low_polling_finding(judged, port_known) {
            self.push(severity, Phase::Movement, title, detail);
        }
        // Stutters and an unsteady rate, below, say what they cost
        let limit = if low_energy && apart.is_none() && delivered_hz.is_some() {
            MAX_UNSTABLE_PERCENT_LOW_ENERGY
        } else {
            MAX_UNSTABLE_PERCENT
        };
        let uneven = self.metrics.unstable_interval_percent > limit && !own_pace;
        // Reports that get lost are named as such, not as an unsteady rate
        let lossy = apart.is_some_and(|delivered| shortfall.is_fault(delivered));
        // None are missing and hardly one is late enough to notice: then the
        // computer reads them unevenly
        let mean_hz = timed.len() as f64 / timed_secs;
        let off = |&&i: &&f64| (i - period).abs() > MODERATE_LATE_MS;
        let read_late = nominal.is_some_and(|n| usb_nominal_rate(mean_hz) == Some(n))
            && timed.iter().filter(off).count() * 100 <= timed.len()
            && none_missing(&usable, false);
        let is_unstable = uneven && !reading.in_groups && !lossy && !read_late;
        // The Stutter test rates by the same rule
        let rating = rate_stutters(timed_secs, stutters, noticeable, lost_percent);
        let seen = Timed::new(rating, stutters, timed.len(), unit, worst, lost_percent);
        let has_stutters = seen.has_stutters;
        let steady = !has_stutters && frozen.is_empty() && unexplained.is_none();
        // "Not a fault" is only said when nothing speaks against it
        let told_apart = !matches!(
            self.detector.delivered().shortfall(),
            Shortfall::Loss { .. }
        );
        self.metrics.own_pace = own_pace && apart.is_some() && steady && told_apart;
        if let Some(note) = apart.and_then(|delivered| {
            delivered_note(hz as f64, delivered, shortfall, batching.is_some())
        }) {
            if own_pace {
                if self.metrics.own_pace {
                    self.push(
                        Severity::Info,
                        Phase::Movement,
                        "The mouse reports at its own pace",
                        note,
                    );
                }
            } else if lossy {
                self.push(
                    Severity::Warning,
                    Phase::Movement,
                    "Reports are being lost",
                    note,
                );
            } else if !is_unstable {
                self.push(
                    Severity::Info,
                    Phase::Movement,
                    "Some reports do not arrive",
                    note,
                );
            }
        }
        let normal = format!(
            "arrived more than {:.1} ms after the previous one (normal {:.2} ms, worst gap {:.1} ms)",
            stutter_gap, period, worst
        );
        self.push_stutters(&seen, &normal);
        if is_unstable && lost_percent <= POOR_LOST_PERCENT {
            self.push(
                Severity::Warning,
                Phase::Movement,
                "Unstable polling interval",
                format!(
                    "{:.1}% of the intervals between {} while moving fast were more than {:.2} ms away from the typical {:.3} ms: the report rate is not steady. {} A mouse whose own clock runs at another rate than its port looks similar and is harmless: if the pointer moves smoothly, compare with another polling rate setting.",
                    self.metrics.unstable_interval_percent,
                    unit,
                    unstable_dev,
                    period,
                    loss_advice(hz as f64, batching.is_some())
                ),
            );
        }
        if uneven && (reading.in_groups || read_late) && !lossy && !has_stutters {
            let (title, how) = if reading.in_groups {
                ("Reports arrive in groups", "several at a time")
            } else {
                ("Reports arrive unevenly", "unevenly")
            };
            self.push(
                Severity::Info,
                Phase::Movement,
                title,
                format!(
                    "The computer hands the reports over {}, up to {:.1} ms apart. Next to none are missing, so the mouse is fine: the rate above is the average. If the pointer feels uneven, close heavy programs and try another USB port.",
                    how, worst
                ),
            );
        }
        if steady && !is_unstable && !lossy {
            self.push_steady(&seen, &gaps, pauses, delivered_hz.is_some());
        }
        self.push_movement_pauses(pauses);
    }

    /// Late reports that are a fault. `normal` says how late they came.
    fn push_stutters(&mut self, seen: &Timed, normal: &str) {
        if seen.lost_percent > POOR_LOST_PERCENT {
            self.push(
                Severity::Critical,
                Phase::Movement,
                "Frequent stutters",
                format!(
                    "{} of {} {} {}, costing {:.1}% of the movement time. Expect visible hitching. Check the USB port/hub, wireless interference, and CPU load.",
                    seen.stutters, seen.intervals, seen.unit, normal, seen.lost_percent
                ),
            );
        } else if seen.has_stutters {
            self.push(
                Severity::Warning,
                Phase::Movement,
                "Occasional stutters",
                format!(
                    "{} of {} {} arrived late (worst gap {:.1} ms), costing {:.1}% of the movement time. Usually a busy USB hub, wireless interference, or background load: plug the mouse or its receiver straight into the computer, keep the receiver close, close heavy programs and test again.",
                    seen.stutters, seen.intervals, seen.unit, seen.worst, seen.lost_percent
                ),
            );
        }
    }

    /// The report rate changed during the step. One typical interval would
    /// be wrong for all of it, so its late reports are those the Stutter test
    /// counts, which follows the rate.
    fn push_rate_change(&mut self, change: RateChange) {
        let [slow, fast] = change.rates();
        // All of the fast movement: a stretch at 1 kHz beside a slow one
        // would be left out as a catch-up
        let (reports, secs) = (self.fast.len(), self.fast_secs());
        self.metrics.move_intervals = reports;
        self.metrics.polling_hz = Some(fast);
        self.metrics.polling_nominal_hz = usb_nominal_rate(fast as f64);
        self.metrics.rate_slow_hz = Some(slow);
        self.metrics.rate_fast_hz = Some(fast);
        self.metrics.delivered_hz = Some((reports as f64 / secs).round() as u32);
        self.push(
            Severity::Info,
            Phase::Movement,
            "Polling rate measured",
            format!(
                "Between {} and {} Hz, from {} reports sent in {:.0} s of fast movement.",
                slow, fast, reports, secs
            ),
        );
        self.push(
            Severity::Warning,
            Phase::Movement,
            "The report rate changed",
            change.text(),
        );
        self.push_detected_stutters();
    }

    /// The late reports the Stutter test counts, where the step as a whole
    /// shows no one rate to count them by.
    fn push_detected_stutters(&mut self) {
        let late = self.detector.late();
        let intervals = self.detector.judged() - self.detector.freezes();
        self.metrics.stutter_count = late.count;
        self.metrics.stutter_rate_percent = late.count as f64 / intervals.max(1) as f64 * 100.0;
        self.metrics.max_interval_ms = self.metrics.max_interval_ms.max(late.worst_ms);
        let seen = Timed::new(
            self.detector.late_rating(),
            late.count,
            intervals,
            match self.detector.batching() {
                Some(_) => "deliveries",
                None => "reports",
            },
            late.worst_ms,
            self.detector.lost_percent(),
        );
        let normal = format!("arrived late (worst gap {:.1} ms)", late.worst_ms);
        self.push_stutters(&seen, &normal);
    }

    /// The report rate is left open: too little of the movement was fast
    /// enough to time, or (`no_rate`) what there was does not show the poll
    /// period. `fault`: late or lost reports were found all the same.
    fn push_undecided_rate(&mut self, usable: usize, usable_secs: f64, no_rate: bool, fault: bool) {
        let dpi_advice = match self.cfg.dpi {
            Some(dpi) if dpi >= HIGH_RATE_DPI => "",
            Some(_) => " If that is not enough, raise the mouse's DPI to 1600 or more for this test and give the new value before the run; set both back afterwards.",
            None => " If that is not enough, raise the mouse's DPI to 1600 or more for this test and set it back afterwards.",
        };
        let no_rate = no_rate
            && usable >= self.cfg.movement_min_intervals
            && usable_secs >= self.cfg.movement_min_secs;
        let title = if no_rate {
            "Polling rate not clear"
        } else {
            "Not enough fast movement recorded"
        };
        let seen = if self.all_ms.is_empty() {
            "No continuous movement was recorded in this step.".to_string()
        } else if no_rate {
            format!(
                "The reports of {:.1} s of fast movement held too few counts, or came too unevenly, to show the polling rate.",
                usable_secs
            )
        } else {
            format!(
                "The mouse moved too slowly or too briefly to time its reports: {:.1} s of fast movement ({} of {} reports) was recorded, at least {:.0} s and {} reports are needed. A slowly moving mouse skips polls that carry no motion, so its gaps say nothing about polling.",
                usable_secs,
                usable,
                self.all_ms.len(),
                self.cfg.movement_min_secs,
                self.cfg.movement_min_intervals
            )
        };
        self.push(
            Severity::Info,
            Phase::Movement,
            title,
            format!(
                "{} {} in brisk, wide circles for the whole step.{}",
                seen,
                if fault {
                    "To measure the rate too, move"
                } else {
                    "Polling rate and stutter checks are inconclusive; move"
                },
                dpi_advice
            ),
        );
    }

    fn push_clipping(&mut self, c: Clipping, reports_per_s: Option<f64>) {
        self.metrics.clipped_reports = c.pinned;
        self.metrics.clip_limit_counts = Some(c.limit);
        let severity = if c.is_problem(self.cfg.dpi, reports_per_s) {
            Severity::Warning
        } else {
            Severity::Info
        };
        self.push(
            severity,
            Phase::Movement,
            "Movement clipped at high speed",
            c.text(self.cfg.dpi, reports_per_s),
        );
    }

    /// The step found nothing wrong: say what that covers. `pauses` are the
    /// gaps over a second, which have a finding of their own; `loss_checked`:
    /// the reports held enough counts to miss lost ones.
    fn push_steady(&mut self, seen: &Timed, gaps: &JudgedGaps, pauses: usize, loss_checked: bool) {
        let secs = self.fast_secs();
        let stopped = pauses > 0 || !gaps.stops.is_empty() || !gaps.abrupt.is_empty();
        let title = match (seen.stutters, stopped) {
            (0, false) => "Steady movement",
            (0, true) => "No late reports",
            _ => "Few late reports",
        };
        let mut detail = if seen.stutters == 0 {
            format!(
                "{} in {:.0} s of fast movement: the longest interval between {} was {:.1} ms.",
                // Whether a stop was a freeze is what the rest is about
                if stopped {
                    title
                } else {
                    "No stutters or freezes"
                },
                secs,
                seen.unit,
                seen.worst
            )
        } else {
            format!(
                "{} of {} {} arrived late in {:.0} s of fast movement (worst gap {:.1} ms), costing {:.2}% of the time. That little is normal now and then. If you see hitches, test again.",
                seen.stutters, seen.intervals, seen.unit, secs, seen.worst, seen.lost_percent
            )
        };
        if !gaps.stops.is_empty() {
            detail.push_str(&format!(
                " {} {}",
                stops_text(gaps.stops.len(), longest(&gaps.stops)),
                IF_NOT_STOPPED
            ));
        }
        if !gaps.abrupt.is_empty() {
            detail.push_str(&format!(
                " {} the movement stopped abruptly for up to {:.0} ms: {}, or the connection dropped out briefly. If {}, run the test again.",
                times(gaps.abrupt.len()),
                longest(&gaps.abrupt),
                if self.cfg.include_lift {
                    "your hand stopped hard or lifted the mouse"
                } else {
                    "you stopped hard"
                },
                if self.cfg.include_lift {
                    "you did neither"
                } else {
                    "you did not"
                }
            ));
        } else if gaps.stops.is_empty() && !gaps.certain {
            detail.push(' ');
            detail.push_str(LOST_LOOKS_LIKE_A_STOP);
        }
        if !loss_checked {
            detail.push(' ');
            detail.push_str(LOSS_NOT_CHECKED);
        }
        self.push(Severity::Info, Phase::Movement, title, detail);
    }

    /// Report freezes: `caught_up` ones after which the held-back movement
    /// arrived at once, and `lost` ones after which the reports went on at
    /// full speed without it (gap lengths, ms).
    fn push_movement_freezes(&mut self, gaps: &JudgedGaps) {
        let (caught_up, lost) = (&gaps.caught_up, &gaps.lost);
        let all: Vec<f64> = caught_up.iter().chain(lost).copied().collect();
        const JUMPED: &str =
            "the held-back movement arrived all at once: the cursor froze, then jumped";
        const LOST: &str = "the reports went on at full speed with the movement in between lost: the cursor stopped, then carried on from where it stopped. No hand stops and sets off again that abruptly";
        // A link that delays reports holds the movement back; one that drops
        // them, or a sensor that loses track of the surface, loses it, and
        // so does a mouse lifted while moving.
        let causes = if lost.is_empty() {
            DROPOUT_ADVICE.to_string()
        } else if !self.cfg.include_lift {
            format!(
                "{} The sensor losing track of the ball does it too: clean the ball and the sensor window.",
                DROPOUT_ADVICE
            )
        } else {
            format!("If you lifted the mouse while it moved, run again without lifting it: that looks the same. If not, {} The sensor losing track of the surface does it too: try another mouse pad or clean the sensor window.", lower_first(DROPOUT_ADVICE))
        };
        if all.len() >= CONFIRMED_FREEZES {
            let what = match (caught_up.len(), lost.len()) {
                (_, 0) => format!(", and then {}.", JUMPED),
                (0, _) => format!(", and then {}.", LOST),
                (c, l) => format!(". {}, {}. {}, {}.", times(c), JUMPED, times(l), LOST),
            };
            self.push(
                Severity::Warning,
                Phase::Movement,
                "Movement froze",
                format!(
                    "{} times the reports stopped for {} while the mouse kept moving{} {}",
                    all.len(),
                    ms_range(&all),
                    what,
                    causes
                ),
            );
        } else if all.len() == 1 {
            let mut detail = if lost.is_empty() {
                format!(
                    "Once, the reports stopped for {:.0} ms while the mouse kept moving, and then the held-back movement arrived all at once: the connection dropped out briefly. A single dropout can be a moment of radio interference; re-run to check whether it repeats.",
                    all[0]
                )
            } else {
                format!(
                    "Once, the reports stopped for {:.0} ms while the mouse was moving at full speed, and then {}: the connection dropped out or the sensor lost track of the surface briefly (a mouse lifted while moving looks the same). A single dropout can be a moment of interference; re-run to check whether it repeats.",
                    all[0], LOST
                )
            };
            if !gaps.stops.is_empty() {
                detail.push_str(&format!(
                    " {} {}",
                    stops_text(gaps.stops.len(), longest(&gaps.stops)),
                    IF_NOT_STOPPED
                ));
            }
            self.push(
                Severity::Info,
                Phase::Movement,
                "One freeze during movement",
                detail,
            );
        }
    }

    /// Repeated abrupt stops that may be the hand's or the connection's: the
    /// step cannot be judged.
    fn push_unexplained_stops(&mut self, stops: usize, gaps: &JudgedGaps) {
        self.untested.push(Phase::Movement);
        let all: Vec<f64> = [&gaps.caught_up, &gaps.lost, &gaps.abrupt]
            .into_iter()
            .flatten()
            .copied()
            .collect();
        self.push(
            Severity::Info,
            Phase::Movement,
            &format!("Movement stopped {} times", stops),
            format!(
                "{} times the reports stopped for {} and then went on just as abruptly. Either the connection is dropping out, or {}: the two look the same here. Run again and {}.{} If it happens again, {}",
                stops,
                ms_range(&all),
                if self.cfg.include_lift {
                    "your hand stopped short or lifted the mouse"
                } else {
                    "you stopped short"
                },
                if self.cfg.include_lift {
                    "keep the mouse moving on the surface"
                } else {
                    "do not stop until the step ends"
                },
                // It tells nothing about a ball or a stick (see judge_gaps)
                if self.cfg.dpi.is_none() && self.cfg.include_lift {
                    format!(" {}", DPI_TELLS_STOPS_APART)
                } else {
                    String::new()
                },
                lower_first(DROPOUT_ADVICE)
            ),
        );
    }

    fn push_movement_pauses(&mut self, pauses: usize) {
        if pauses == 0 {
            return;
        }
        self.push(
            Severity::Info,
            Phase::Movement,
            "Pauses during movement",
            format!(
                "{} gap(s) longer than {:.0} s were seen while you were asked to keep moving. If you did not stop, {}",
                pauses,
                MAX_FREEZE_MS / 1000.0,
                lower_first(DROPOUT_ADVICE)
            ),
        );
    }

    // ── Clicks ─────────────────────────────────────────────────────────

    fn feed_clicks(&mut self, t: f64, event: &MouseEvent) {
        match *event {
            MouseEvent::ButtonPress(b) => self.clicks.press(t, b),
            // A release with no matching press (e.g. the click that started
            // the run) is ignored.
            MouseEvent::ButtonRelease(b) => {
                self.clicks.release(t, b);
            }
            _ => {}
        }
    }

    /// ", middle 3, side 2" for the buttons nobody was asked for.
    fn other_clicks_detail(&self) -> String {
        let mut clicks = self.clicks.clicks_by_button();
        clicks.retain(|(b, _)| !matches!(b, MouseButton::Left | MouseButton::Right));
        let others = by_button(clicks);
        if others.is_empty() {
            others
        } else {
            format!(", {}", others)
        }
    }

    /// Fill in the click numbers, in total and per button.
    fn measure_clicks(&mut self) {
        let mut all_holds = Vec::new();
        for button in self.clicks.buttons() {
            let counts = self.clicks.counts(button);
            let holds = self.clicks.holds_ms(button);
            let (beside, alone) = self.clicks.short_presses(button, self.cfg.micro_press_ms);
            self.metrics.buttons.push(ButtonMetrics {
                button: button.name().to_string(),
                clicks: counts.clicks,
                bounces: counts.bounces,
                bounced_clicks_percent: counts.bounced_percent(),
                micro_presses: beside + alone,
                long_holds: holds
                    .iter()
                    .filter(|&&ms| ms > self.cfg.sticky_threshold_ms)
                    .count(),
                typical_hold_ms: typical_ms(&holds).unwrap_or(0.0),
                max_hold_ms: holds.iter().copied().fold(0.0, f64::max),
                click_intervals_ms: self.clicks.intervals_ms(button),
                rhythm: self.clicks.rhythm(button),
            });
            all_holds.extend(holds);
        }
        let m = &mut self.metrics;
        m.left_clicks = self.clicks.clicks(MouseButton::Left);
        m.right_clicks = self.clicks.clicks(MouseButton::Right);
        m.other_clicks =
            m.buttons.iter().map(|b| b.clicks).sum::<usize>() - m.left_clicks - m.right_clicks;
        m.bounce_events = m.buttons.iter().map(|b| b.bounces).sum();
        m.micro_presses = m.buttons.iter().map(|b| b.micro_presses).sum();
        m.sticky_releases = m.buttons.iter().map(|b| b.long_holds).sum();
        if self.cfg.timing_reliable {
            m.min_press_interval_ms = self
                .clicks
                .pairs()
                .iter()
                .map(|p| p.interval_ms)
                .reduce(f64::min);
        }
        if !all_holds.is_empty() {
            m.avg_hold_ms = all_holds.iter().sum::<f64>() / all_holds.len() as f64;
            m.max_hold_ms = all_holds.iter().copied().fold(0.0, f64::max);
        }
    }

    fn finalize_clicks(&mut self) {
        self.measure_clicks();
        let stuck: Vec<MouseButton> = self
            .clicks
            .held()
            .into_iter()
            .filter(|&(_, since)| (self.now - since) * 1000.0 > self.cfg.stuck_threshold_ms)
            .map(|(button, _)| button)
            .collect();
        self.metrics.stuck_buttons = stuck.len();

        // A button that never came back up is a fault however few clicks
        // happened: once it sticks, further clicks cannot register.
        for button in &stuck {
            self.push(
                Severity::Critical,
                Phase::Clicks,
                "Button stuck down",
                format!(
                    "The {} button was still reported as pressed at the end of the step. If you were not holding it, the switch is not releasing.",
                    button.name()
                ),
            );
        }
        self.judge_click_counts(&stuck);
        self.judge_bounces();
        self.judge_holds();
        self.judge_lost_clicks();
    }

    /// Whether enough clicks arrived to say anything, and what that covers.
    fn judge_click_counts(&mut self, stuck: &[MouseButton]) {
        let left = self.metrics.left_clicks;
        let right = self.metrics.right_clicks;
        let (asked_left, asked_right) = (self.cfg.clicks_target_left, self.cfg.clicks_target_right);
        // Left-handed users may have swapped the buttons
        let swapped = if left < asked_left && right > asked_right {
            " Many right clicks arrived instead: if you swapped the buttons in the system settings, click the one on the left side of the mouse."
        } else {
            ""
        };

        // The button that was still being clicked when the longest time was up
        let cut_off = self
            .clicks
            .last_press()
            .filter(|(t, _)| self.now - t < self.cfg.clicks_idle_secs)
            .map(|(_, button)| button);

        if left >= self.cfg.clicks_min_left {
            let mut detail = format!(
                "Left {}, right {}{}. Average hold {:.0} ms, longest {:.0} ms.",
                left,
                right,
                self.other_clicks_detail(),
                self.metrics.avg_hold_ms,
                self.metrics.max_hold_ms
            );
            let mut enough = true;
            for (button, asked, got) in [
                (MouseButton::Left, asked_left, left),
                (MouseButton::Right, asked_right, right),
            ] {
                let judged = got >= self.cfg.clicks_min_right && !stuck.contains(&button);
                if got < asked && judged && cut_off == Some(button) {
                    detail += &format!(
                        " The step's time was up before you got to {} {} clicks.",
                        asked,
                        button.name()
                    );
                } else if got < asked && judged {
                    enough = false;
                    detail += &format!(
                        " You were asked for {} {} clicks and {} were registered: if you clicked about {} times, clicks are being lost.",
                        asked, button.name(), got, asked
                    );
                }
            }
            detail += &self.rhythm_note(enough);
            detail += swapped;
            let clicked = |wanted: fn(MouseButton) -> bool| self.clicks.buttons().any(wanted);
            let mut unchecked = Vec::new();
            if !clicked(|b| b == MouseButton::Middle) {
                unchecked.push("the wheel button");
            }
            if !clicked(|b| {
                matches!(
                    b,
                    MouseButton::Side | MouseButton::Extra | MouseButton::Other(_)
                )
            }) {
                unchecked.push("side buttons");
            }
            // Tilt is not a button and is not read
            let unchecked = match unchecked.as_slice() {
                [] => "wheel tilt".to_string(),
                some => format!("{} and wheel tilt", some.join(", ")),
            };
            detail += &format!(" Not checked: {} (if the mouse has them).", unchecked);
            self.push(Severity::Info, Phase::Clicks, "Clicks recorded", detail);
        } else {
            self.untested.push(Phase::Clicks);
            // A stuck left button explains the low count by itself.
            if !stuck.contains(&MouseButton::Left) {
                let (title, detail) = if left == 0 {
                    (
                        "No left clicks registered",
                        "No left-button clicks were registered. If you clicked the left button, it may be dead, or set to a key or macro in the mouse's software; if you did not, the switch checks were not run.".to_string(),
                    )
                } else {
                    (
                        "Not enough clicks recorded",
                        format!(
                            "Only {} left click(s) were registered (need at least {}). If you clicked more often than that, the button is missing clicks; otherwise the switch checks are inconclusive.",
                            left, self.cfg.clicks_min_left
                        ),
                    )
                };
                self.push(Severity::Info, Phase::Clicks, title, detail + swapped);
            } else {
                self.explained = self.untested.len();
            }
        }

        if right >= self.cfg.clicks_min_right || stuck.contains(&MouseButton::Right) {
            return;
        }
        self.untested.push(Phase::Clicks);
        let (title, detail) = if right > 0 {
            (
                "Not enough right clicks recorded",
                format!(
                    "Only {} right click(s) were registered (you were asked for {}). If you clicked more often than that, the right button is missing clicks; if you did not, it was not tested.",
                    right, asked_right
                ),
            )
        } else if cut_off == Some(MouseButton::Left) {
            (
                "No right clicks registered",
                "The step ended before you reached the right button, so it was not tested. Run the test again and go on to the right button once the left count is full.".to_string(),
            )
        } else {
            (
                "No right clicks registered",
                "No right-button clicks were registered. If you clicked the right button, it may be dead, or set to a key or macro in the mouse's software; if you did not, it was not tested.".to_string(),
            )
        };
        self.push(Severity::Info, Phase::Clicks, title, detail);
    }

    /// What the beat says about lost clicks beside the gaps that are findings
    /// of their own ([`Self::judge_lost_clicks`]), each sentence after a space.
    /// `enough`: as many clicks arrived as were asked for, so nothing was said
    /// about those yet.
    fn rhythm_note(&self, enough: bool) -> String {
        let all: Vec<(MouseButton, Rhythm)> = self
            .clicks
            .buttons()
            .map(|b| (b, self.clicks.rhythm(b)))
            .collect();
        let missing = all.iter().any(|(_, r)| !r.missing_after.is_empty());
        let waits: Vec<&(MouseButton, Rhythm)> = all
            .iter()
            .filter(|(_, r)| r.is_decided() && !r.waits_after.is_empty())
            .collect();
        let unknown: Vec<String> = [MouseButton::Left, MouseButton::Right]
            .map(|b| (b, self.clicks.rhythm(b)))
            .iter()
            .filter(|(_, r)| !r.is_decided())
            .map(|(b, r)| format!("the {} button ({})", b.name(), r.why_unknown()))
            .collect();
        let click_more = format!(
            "click {} times {}",
            CLICKS_TO_FIND_LOSSES, WHERE_TO_CLICK_MORE
        );
        let mut text = String::new();
        if !missing && unknown.is_empty() {
            text += &match (waits.is_empty(), enough) {
                (true, true) => format!(
                    " No click seems lost: every beat has its click. So few clicks can miss a button that loses only 1 in 20: if you suspect one, {}.",
                    click_more
                ),
                (true, false) => {
                    " No beat is missing between those that arrived.".to_string()
                }
                (false, _) => " No clear sign of a lost click.".to_string(),
            };
        }
        if !waits.is_empty() {
            let places: Vec<String> = waits
                .iter()
                .map(|(b, r)| format!("{} click {}", b.name(), r.wait_places()))
                .collect();
            let n = waits.iter().map(|(_, r)| r.waits_after.len()).sum();
            text += &format!(" {}", waits_sentence(&places.join(", "), n));
            if !missing {
                text += &format!(" In that case, {}.", click_more);
            }
        }
        if !unknown.is_empty() {
            text += &format!(
                " Whether clicks were lost cannot be told for {}. {}.",
                unknown.join(" and "),
                STEADY_BEAT
            );
            if enough {
                text += &format!(" {}", COUNT_ALONG);
            }
        }
        text
    }

    /// Gaps in the beat, as a click that never arrived leaves. The hand skips
    /// a beat too, so this is never a warning: one gap is noted, two or more
    /// leave the step open (see `ClickLog::rhythm`).
    fn judge_lost_clicks(&mut self) {
        let found: Vec<(MouseButton, Rhythm)> = self
            .clicks
            .buttons()
            .map(|b| (b, self.clicks.rhythm(b)))
            .filter(|(_, r)| !r.missing_after.is_empty())
            .collect();
        if found.is_empty() {
            return;
        }
        let gaps: usize = found.iter().map(|(_, r)| r.missing_after.len()).sum();
        let clicks: usize = found.iter().map(|(_, r)| r.missing_clicks).sum();
        let places: Vec<String> = found
            .iter()
            .map(|(b, r)| format!("{} click {}", b.name(), r.missing_places()))
            .collect();
        let places = places.join(", ");
        let count = format!(
            "click {} times {} and count along: if the counter shows fewer twice in a row, clicks are being lost",
            CLICKS_TO_FIND_LOSSES, WHERE_TO_CLICK_MORE
        );
        if gaps > 1 {
            let length = found
                .iter()
                .map(|(_, r)| r.beats_in_gaps())
                .max_by_key(|text| text.len())
                .unwrap_or("two");
            let groups: String = found
                .iter()
                .filter_map(|(b, r)| r.group_size.map(|n| (b, n)))
                .map(|(b, n)| {
                    format!(
                        ", and so does pausing after every {} {} clicks or so",
                        n,
                        b.name()
                    )
                })
                .collect();
            let detail = format!(
                "{} clicks seem to be missing: after {}. Each gap there is {} of your beats long, as if a click in between never arrived. A hand that skips a beat leaves the same gap{}. To be sure, {}. Charge the mouse and bring its receiver close first: a wireless link can lose clicks just as a worn switch does.",
                clicks, places, length, groups, count
            );
            self.untested.push(Phase::Clicks);
            self.push(
                Severity::Info,
                Phase::Clicks,
                "Possible lost clicks",
                detail,
            );
        } else {
            // Only when that is true of both buttons
            let steady = [MouseButton::Left, MouseButton::Right]
                .iter()
                .map(|&b| self.clicks.rhythm(b))
                .all(|r| r.is_decided() && r.waits_after.is_empty());
            let detail = format!(
                "There is one gap in {}, after {}: it is as long as if a click there never arrived. A hand skips a beat now and then, so one gap means little. Run the test again: if it comes back, {}.",
                if steady {
                    "your otherwise steady clicking"
                } else {
                    "the beat"
                },
                places,
                count
            );
            self.push(
                Severity::Info,
                Phase::Clicks,
                "A click may be missing",
                detail,
            );
        }
    }

    fn judge_bounces(&mut self) {
        let limits = format!(
            "Each split a click in two: it came within {:.0} ms of the button's last release or {:.0} ms of its last press, and one of the two parts was much shorter than your usual click.",
            self.cfg.bounce_gap_ms, self.cfg.bounce_threshold_ms
        );
        // A link that stops for a moment delivers the clicks made meanwhile
        // all at once.
        let link = if self.metrics.movement_freezes > 0 {
            " The movement step saw the connection stall, and clicks held back by a stall arrive bunched together too: repeat the test close to the receiver, or by cable, before blaming the switch."
        } else {
            ""
        };
        // Bounce evidence counts even in a short run, and severity follows
        // the number of bounces, not their share (see `bounce_verdict`).
        let bounces = self.metrics.bounce_events;
        let which = self.clicks.bounce_summary();
        match bounce_verdict(bounces) {
            BounceVerdict::Failing => self.push(
                Severity::Critical,
                Phase::Clicks,
                "Switch bounce (accidental double clicks)",
                format!(
                    "{} extra press(es): {}. {} This is the classic sign of a worn microswitch. Very fast clicking, or two fingers on one button, can look the same: if you did that, run the test again at a normal pace.{}",
                    bounces, which, limits, link
                ),
            ),
            BounceVerdict::Possible => self.push(
                Severity::Warning,
                Phase::Clicks,
                "Possible switch bounce",
                format!(
                    "{} extra press(es): {}. {} Run the test again, clicking at a normal pace: if it happens again the switch is starting to fail.{}",
                    bounces, which, limits, link
                ),
            ),
            BounceVerdict::None => {}
        }
    }

    fn judge_holds(&mut self) {
        let buttons: Vec<MouseButton> = self.clicks.buttons().collect();
        for note in self.clicks.hold_notes(&buttons, &self.cfg) {
            if note.kind == HoldKind::LongerThanOther {
                self.untested.push(Phase::Clicks);
            }
            let severity = if note.kind.is_problem() {
                Severity::Warning
            } else {
                Severity::Info
            };
            self.push(severity, Phase::Clicks, note.kind.title(), note.text);
        }
    }

    // ── Scroll ─────────────────────────────────────────────────────────

    fn feed_scroll(&mut self, t: f64, event: &MouseEvent) {
        if let MouseEvent::Scroll { delta } = *event {
            self.wheel.feed(t, delta);
            self.measure_scroll();
        }
    }

    fn measure_scroll(&mut self) {
        self.metrics.scroll_up = self.wheel.up;
        self.metrics.scroll_down = self.wheel.down;
        self.metrics.scroll_direction_changes = self.wheel.direction_changes;
        // A skip is a wrong-way notch within tens of ms, which frame-
        // quantised timestamps cannot resolve.
        if self.cfg.timing_reliable {
            self.metrics.scroll_reversals = self.wheel.skips;
            self.metrics.scroll_lone_reversals = self.wheel.lone;
            self.metrics.scroll_came_back = self.wheel.came_back;
        }
    }

    fn finalize_scroll(&mut self) {
        self.wheel.finish();
        self.measure_scroll();
        let up = self.metrics.scroll_up;
        let down = self.metrics.scroll_down;
        let total = up + down;
        let min_each = self.cfg.scroll_min_each;
        if total < min_each {
            self.untested.push(Phase::Scroll);
            self.push(
                Severity::Info,
                Phase::Scroll,
                "Not enough scrolling recorded",
                if total == 0 {
                    "No scroll notches were registered. If you turned the wheel, it may be dead; if you did not, the wheel was not tested. If there is no wheel, leave this step out before the run.".to_string()
                } else {
                    format!(
                        "Only {} notch(es) were registered (need {} each way). If you scrolled more than that, the wheel is missing notches; otherwise the wheel checks are inconclusive.",
                        total, min_each
                    )
                },
            );
            return;
        }
        let asked = self.cfg.scroll_target_each;
        let skips = self.metrics.scroll_reversals;
        let lone = self.metrics.scroll_lone_reversals;
        let came_back = self.metrics.scroll_came_back;
        let mut detail = format!("{} notches down, {} notches up.", down, up);
        if up.min(down) >= min_each && up.min(down) < asked {
            detail += &format!(
                " You were asked for about {} each way: if you turned the wheel that far, it is losing notches.",
                asked
            );
        } else {
            detail += &format!(" {}", LOST_NOTCHES);
        }
        if self.cfg.timing_reliable && skips + lone == 0 && came_back < SKIP_FAULT_COUNT {
            detail += &self.wheel.remarks();
        }
        self.push(
            Severity::Info,
            Phase::Scroll,
            "Scroll wheel recorded",
            detail,
        );
        if up == 0 || down == 0 {
            // Without raw input up and down are the window system's, which
            // natural scrolling (the macOS default) swaps: naming the missing
            // direction could point at the one that works.
            let detail = if self.cfg.timing_reliable {
                let (seen, missing) = if up == 0 {
                    ("down", "up")
                } else {
                    ("up", "down")
                };
                format!(
                    "{} notches {} and none {}. If you also scrolled {}, that direction of the wheel may be dead; if you did not, it was not tested.",
                    total, seen, missing, missing
                )
            } else {
                format!(
                    "{} notches registered one way and none the other. If you also turned the wheel the other way, that direction may be dead; if you did not, it was not tested. Up and down are not named because the system's scroll-direction setting may have swapped them.",
                    total
                )
            };
            self.untested.push(Phase::Scroll);
            self.push(
                Severity::Info,
                Phase::Scroll,
                "Wheel only registered one direction",
                detail,
            );
        } else if up.min(down) < min_each {
            // A lost notch and one never turned look the same
            let (few, way) = match (self.cfg.timing_reliable, up < down) {
                (true, true) => (up, "up"),
                (true, false) => (down, "down"),
                (false, _) => (up.min(down), "one way"),
            };
            self.untested.push(Phase::Scroll);
            self.push(
                Severity::Info,
                Phase::Scroll,
                "Few notches in one direction",
                format!(
                    "Only {} notch(es) {} were registered, against {} the other way; you were asked for about {} each way. If you turned the wheel that far, it is losing notches in that direction; if you did not, run the test again.",
                    few, way, up.max(down), asked
                ),
            );
        }
        // Like switch bounce, judged on the count. Three are needed because a
        // finger can flick the wheel back once or twice.
        let wrong_way = self.wheel.wrong_way_summary();
        if skips >= SKIP_FAULT_COUNT {
            self.push(
                Severity::Critical,
                Phase::Scroll,
                "Scroll wheel skipping",
                format!(
                    "{} The encoder is worn or dirty and the page will jump back while scrolling.",
                    wrong_way
                ),
            );
        } else if skips + lone > 0 {
            self.push(
                Severity::Warning,
                Phase::Scroll,
                "Possible scroll wheel skip",
                format!(
                    "{} A finger turning the wheel back for a moment can look the same. Run the test again, turning steadily one way and then the other; a repeat indicates a worn or dirty encoder.",
                    wrong_way
                ),
            );
        } else if came_back >= SKIP_FAULT_COUNT {
            // Turned a notch at a time, a worn encoder and a healthy wheel
            // let go just past a click cannot be told apart.
            self.untested.push(Phase::Scroll);
            self.push(
                Severity::Info,
                Phase::Scroll,
                "Notches that came back",
                format!(
                    "{} times the wheel reported a notch back just as it stopped. A healthy wheel let go between two clicks springs back like that, but a worn encoder looks the same when the wheel is turned a click at a time. Run the test again and turn the wheel in longer strokes to tell them apart.",
                    came_back
                ),
            );
        }
    }

    // ── Lift ───────────────────────────────────────────────────────────

    /// DPI for lift-off distances, and whether it was assumed.
    fn lift_dpi(&self) -> (f64, bool) {
        liftoff::dpi_or_default(self.cfg.dpi)
    }

    /// The step's detector. It starts watching when the step does, without
    /// assuming the mouse was still then (the user may still be moving it).
    fn lift_detector(&mut self, phase_start: f64) -> &mut LiftDetector {
        let (dpi, _) = self.lift_dpi();
        self.lift
            .get_or_insert_with(|| LiftDetector::new(dpi).watching_from(phase_start))
    }

    fn record_lift_burst(&mut self, burst: Option<liftoff::Burst>) {
        if let Some(burst) = burst {
            let (dpi, _) = self.lift_dpi();
            self.lift_tally.record(&burst, dpi);
        }
    }

    fn feed_lift(&mut self, phase_start: f64, t: f64, event: &MouseEvent) {
        if let MouseEvent::Move { dx, dy } = *event {
            let burst = self.lift_detector(phase_start).feed(t, dx, dy);
            self.record_lift_burst(burst);
        }
    }

    fn tick_lift(&mut self, phase_start: f64, now: f64) {
        let burst = self.lift_detector(phase_start).tick(now);
        self.record_lift_burst(burst);
    }

    fn finalize_lift(&mut self) {
        let now = self.now;
        let burst = self.lift.as_mut().and_then(|d| d.tick(now));
        self.record_lift_burst(burst);
        // Motion still under way when the step ends may be the start of a
        // slide, so it is not judged; it still shows the user paused and
        // then moved the mouse.
        let unfinished = self.lift.as_ref().is_some_and(LiftDetector::in_burst);
        let resumes = self.lift_tally.bursts() + usize::from(unfinished);
        let n = self.lift_tally.jump_sized_count();
        let possible = self.lift_tally.possible.len();
        let max_counts = self.lift_tally.max_jump_counts();
        let (dpi, assumed) = self.lift_dpi();
        let max_mm = counts_to_mm(max_counts, dpi);
        self.metrics.lift_jumps = n;
        self.metrics.lift_possible_jumps = possible;
        self.metrics.lift_max_jump_counts = max_counts;
        self.metrics.lift_max_jump_mm = max_mm;
        self.metrics.lift_dpi = dpi;
        self.metrics.lift_dpi_assumed = assumed;
        let threshold = format!(
            "{:.1} mm within {:.0} ms ({:.0} counts at {:.0} DPI{})",
            JUMP_THRESHOLD_MM,
            JUMP_WINDOW_MS,
            mm_to_counts(JUMP_THRESHOLD_MM, dpi),
            dpi,
            if assumed { ", assumed" } else { "" }
        );
        let dpi_note = if assumed {
            format!(
                " The mouse's DPI was not given, so {:.0} DPI is assumed; if it is set differently, the distances are off by the same factor.",
                liftoff::DEFAULT_DPI
            )
        } else {
            String::new()
        };
        // Smooth hand movements are not lifts; say how many were left out.
        let mut nudges = match self.lift_tally.nudges {
            0 => String::new(),
            k => format!(
                " {} movement(s) that sped up and slowed down smoothly, as the hand moves the mouse, were not judged.",
                k
            ),
        };
        // A sensor that never stops tracking in the air moves the cursor just
        // as the circles of this step do: only the user can tell.
        if self.lift_tally.hand_movements() > 0 {
            nudges += " If the cursor also moved while the mouse was in the air, the lift-off distance is too high.";
        }
        // Without a way to count lifts, one movement after a pause is the
        // least sign that the step was done at all.
        match self.lift_tally.verdict(resumes, 1) {
            LiftVerdict::TooFewLifts => {
                // Without a pause followed by movement there was no lift or
                // set-down to check, so "no jumps" would claim something
                // never measured.
                let never_still = self
                    .lift
                    .as_ref()
                    .is_some_and(|d| d.state() == LiftState::Settling);
                self.untested.push(Phase::Lift);
                self.push(
                    Severity::Info,
                    Phase::Lift,
                    "Lift-off not tested",
                    if never_still {
                        let lay_still = if self.cfg.dpi.is_some() {
                            "its sensor moves the cursor on its own: see the Sensor at rest step."
                        } else {
                            "enter its DPI and run again: at a DPI far above the assumed 800, ordinary sensor noise looks like movement."
                        };
                        format!(
                            "The mouse was never still for 0.1 s in this step, so no lift or set-down could be told from other movement. Set it down and leave it still for a second before and after each lift. If it did lie still, {}",
                            lay_still
                        )
                    } else {
                        "No movement after a pause was recorded, so cursor jumps on lift or set-down could not be checked. Lift the mouse, set it down, keep it still for a moment and then move it during this step. A trackball or pointing stick cannot be lifted: say so before the run and the step is left out.".to_string()
                    },
                );
            }
            LiftVerdict::Clean | LiftVerdict::MovedInLifts => {
                // Sliding the mouse is no lift; say when nothing that looked
                // like a lift or set-down was seen at all.
                let seen = match self.lift_tally.quiet {
                    0 => "no small lift or set-down movement was seen, so either every lift was perfectly clean or the mouse was not lifted (the Lift-Off Jump test counts lifts for a definite result)".to_string(),
                    // Clean lifts leave no trace: a count of the traces must
                    // not read as the number of lifts
                    quiet => format!(
                        "{} stayed below that. A clean lift moves nothing, so this is not the number of lifts (the Lift-Off Jump test counts them)",
                        if quiet == 1 {
                            "the one small lift or set-down movement seen".to_string()
                        } else {
                            format!("the {quiet} small lift or set-down movements seen")
                        }
                    ),
                };
                // What a wrong guess of the DPI would hide
                let dpi_note = if assumed {
                    format!(
                        " The mouse's DPI was not given, so {:.0} DPI is assumed; if it is set lower, larger jumps than that could have passed.",
                        dpi
                    )
                } else {
                    String::new()
                };
                self.push(
                    Severity::Info,
                    Phase::Lift,
                    "No cursor jumps on lift",
                    format!(
                        "No movement after a pause carried the cursor more than {} and then stopped; {}. Sliding movements are not judged.{}{}",
                        threshold, seen, nudges, dpi_note
                    ),
                );
            }
            LiftVerdict::OneJump => self.push(
                Severity::Info,
                Phase::Lift,
                "One cursor jump after a pause",
                format!(
                    "One movement after a pause carried the cursor {:.1} mm and then stopped; the jump limit is {}. One jump is often the hand shifting the mouse on set-down; several indicate a high lift-off distance.{}{}",
                    max_mm, threshold, nudges, dpi_note
                ),
            ),
            // Movements a hand could also have made - typically the mouse
            // landing while it still moved sideways - are no proof of a
            // fault, nor of none: the step cannot tell.
            LiftVerdict::PossibleJumps => {
                self.untested.push(Phase::Lift);
                self.push(
                    Severity::Info,
                    Phase::Lift,
                    "Possible cursor jumps on lift",
                    format!(
                        "{} movements after a pause carried the cursor more than {} and then stopped (largest {:.1} mm), but the hand could have made them: {}. Set the mouse straight down without sliding it and repeat, or run the Lift-Off Jump test: if they come back, the lift-off distance is likely too high.{}{}",
                        n,
                        threshold,
                        max_mm,
                        self.lift_tally.why_possible(),
                        nudges,
                        dpi_note
                    ),
                );
            }
            // Without the DPI the counts are no distance: the 63 counts that
            // are 2 mm at the assumed 800 DPI are 0.5 mm at 3200 DPI, which
            // an ordinary set-down can shift the mouse. Such jumps leave the
            // step inconclusive instead of raising a warning.
            LiftVerdict::Jumps if assumed => {
                self.untested.push(Phase::Lift);
                self.push(
                    Severity::Info,
                    Phase::Lift,
                    "Possible cursor jumps on lift",
                    format!(
                        "{} movements after a pause carried the cursor more than {} and then stopped (largest {:.1} mm). The mouse's DPI was not given: if it is set to {:.0} DPI or lower, the sensor keeps tracking while lifted (lower the lift-off distance or use a plainer surface); at a higher DPI the same counts are a shorter distance and may be ordinary set-down shifts. Enter the mouse's DPI and run again to tell them apart.{}",
                        n, threshold, max_mm, dpi, nudges
                    ),
                );
            }
            LiftVerdict::Jumps => self.push(
                Severity::Warning,
                Phase::Lift,
                "Cursor jumps on lift",
                format!(
                    "{} movements after a pause carried the cursor more than {} and then stopped (largest {:.1} mm); {} of them started and stopped (or turned back) more abruptly than a hand moves the mouse. The sensor keeps tracking while lifted; lower the lift-off distance or use a plainer surface.{}{}",
                    n,
                    threshold,
                    max_mm,
                    self.lift_tally.jumps.len(),
                    nudges,
                    dpi_note
                ),
            ),
        }
    }

    fn finalize_phase(&mut self, phase: Phase) {
        match phase {
            Phase::Rest => self.finalize_rest(),
            Phase::Movement => self.finalize_movement(),
            Phase::Clicks => self.finalize_clicks(),
            Phase::Scroll => self.finalize_scroll(),
            Phase::Lift => self.finalize_lift(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::default()
    }

    /// Runs a well-behaved 1000 Hz mouse through every phase.
    struct Sim {
        t: f64,
        at: AutoTest,
    }

    impl Sim {
        fn new(cfg: Config) -> Self {
            let mut at = AutoTest::new(cfg);
            at.start(0.0);
            Sim { t: 0.0, at }
        }

        fn idle(&mut self, secs: f64) {
            let end = self.t + secs;
            while self.t < end {
                self.t += 0.05;
                self.at.tick(self.t);
            }
        }

        fn phase(&self) -> Option<Phase> {
            self.at.current_phase()
        }

        fn move_for(&mut self, secs: f64, interval_ms: f64) {
            let end = self.t + secs;
            while self.t < end {
                self.t += interval_ms / 1000.0;
                self.at.feed(self.t, &MouseEvent::Move { dx: 3, dy: -2 });
            }
        }

        fn click(&mut self, button: MouseButton, hold_ms: f64, gap_ms: f64) {
            self.at.feed(self.t, &MouseEvent::ButtonPress(button));
            self.t += hold_ms / 1000.0;
            self.at.feed(self.t, &MouseEvent::ButtonRelease(button));
            self.t += gap_ms / 1000.0;
            self.at.tick(self.t);
        }

        fn scroll(&mut self, delta: i32, gap_ms: f64) {
            self.at.feed(self.t, &MouseEvent::Scroll { delta });
            self.t += gap_ms / 1000.0;
            self.at.tick(self.t);
        }

        fn good_rest(&mut self) {
            assert_eq!(self.phase(), Some(Phase::Rest));
            let cfg = self.at.config();
            self.idle(cfg.rest_settle_secs + cfg.rest_secs + 0.1);
        }

        fn good_movement(&mut self) {
            assert_eq!(self.phase(), Some(Phase::Movement));
            self.move_for(10.5, 1.0);
            self.at.tick(self.t);
        }

        fn good_clicks(&mut self) {
            assert_eq!(self.phase(), Some(Phase::Clicks));
            for _ in 0..20 {
                self.click(MouseButton::Left, 70.0, 200.0);
            }
            for _ in 0..10 {
                self.click(MouseButton::Right, 80.0, 250.0);
            }
        }

        fn good_scroll(&mut self) {
            assert_eq!(self.phase(), Some(Phase::Scroll));
            for _ in 0..10 {
                self.scroll(-1, 90.0);
            }
            for _ in 0..10 {
                self.scroll(1, 90.0);
            }
        }

        /// Lifts and sets the mouse down three times; it shifts a fraction
        /// of a millimetre on landing. Each time it is then held still and
        /// moved in a small circle, as the instruction asks.
        fn good_lift(&mut self) {
            assert_eq!(self.phase(), Some(Phase::Lift));
            for _ in 0..3 {
                self.idle(0.8);
                self.set_down(&[(3, 1), (4, 0), (3, -1), (2, 0)], 2.0);
                self.idle(1.0);
                self.move_for(0.6, 1.0);
            }
            self.idle(10.5);
        }

        /// Reports `moves`, `interval_ms` apart, starting now.
        fn set_down(&mut self, moves: &[(i32, i32)], interval_ms: f64) {
            for &(dx, dy) in moves {
                self.t += interval_ms / 1000.0;
                self.at.feed(self.t, &MouseEvent::Move { dx, dy });
            }
        }
    }

    /// Feeds `secs` of circular motion the way a real mouse reports it: the
    /// sensor moves `speed` counts/s along a circle, the host polls at
    /// `poll_hz`, and a report is sent only on polls where a whole count
    /// accrued. `drop_every`/`drop_len` make the link lose `drop_len`
    /// consecutive polls every `drop_every` polls (the counts carry over).
    fn circle_stream(
        sim: &mut Sim,
        secs: f64,
        poll_hz: f64,
        speed: f64,
        drop_every: usize,
        drop_len: usize,
    ) {
        let period_s = 1.5;
        let omega = 2.0 * std::f64::consts::PI / period_s;
        let radius = speed / omega;
        let t0 = sim.t;
        let polls = (secs * poll_hz) as usize;
        let pos = |t: f64| {
            let a = omega * (t - t0);
            (
                (radius * a.cos()).floor() as i64,
                (radius * a.sin()).floor() as i64,
            )
        };
        let (mut rx, mut ry) = pos(t0);
        for k in 1..=polls {
            let t = t0 + k as f64 / poll_hz;
            if drop_every > 0 && k % drop_every < drop_len {
                continue;
            }
            let (x, y) = pos(t);
            if x != rx || y != ry {
                sim.t = t;
                sim.at.feed(
                    t,
                    &MouseEvent::Move {
                        dx: (x - rx) as i32,
                        dy: (y - ry) as i32,
                    },
                );
                rx = x;
                ry = y;
            }
        }
        sim.t = t0 + secs;
        sim.at.tick(sim.t);
    }

    /// Feeds `secs` of hand movement along `pos(t)` (counts, `t` in seconds
    /// from now) the way a real mouse reports it: polled at `poll_hz`, a
    /// report only once a whole count has built up, the fraction kept.
    /// Polls where `lost(t)` is true are not delivered (counts carry over).
    fn path_stream(
        sim: &mut Sim,
        secs: f64,
        poll_hz: f64,
        pos: impl Fn(f64) -> (f64, f64),
        lost: impl Fn(f64) -> bool,
    ) {
        let t0 = sim.t;
        let (mut rx, mut ry) = (0i64, 0i64);
        for k in 1..=(secs * poll_hz) as usize {
            let t = k as f64 / poll_hz;
            if lost(t) {
                continue;
            }
            let (x, y) = pos(t);
            let dx = (x - rx as f64).trunc() as i64;
            let dy = (y - ry as f64).trunc() as i64;
            if dx != 0 || dy != 0 {
                rx += dx;
                ry += dy;
                sim.t = t0 + t;
                sim.at.feed(
                    sim.t,
                    &MouseEvent::Move {
                        dx: dx as i32,
                        dy: dy as i32,
                    },
                );
            }
        }
        sim.t = t0 + secs;
        sim.at.tick(sim.t);
    }

    /// Back and forth along X: smooth (minimum-jerk) strokes of `stroke`
    /// counts lasting `stroke_s`, with a dwell of `dwell(i)` seconds at the
    /// end of the i-th stroke, and a slight drift on Y.
    fn back_and_forth_with_dwells(
        stroke: f64,
        stroke_s: f64,
        dwell: impl Fn(usize) -> f64,
    ) -> impl Fn(f64) -> (f64, f64) {
        let mut plan = Vec::new();
        let mut t = 0.0;
        for i in 0..200 {
            plan.push((t, i));
            t += stroke_s + dwell(i);
        }
        move |time: f64| {
            let &(start, i) = plan.iter().rev().find(|(s, _)| *s <= time).unwrap();
            let s = ((time - start) / stroke_s).min(1.0);
            let done = stroke * (10.0 * s.powi(3) - 15.0 * s.powi(4) + 6.0 * s.powi(5));
            // Strokes end between counts, as a real hand's do
            let x = 0.4 + if i % 2 == 0 { done } else { stroke - done };
            (x, 0.02 * stroke * (time * 0.7).sin())
        }
    }

    #[test]
    fn test_back_and_forth_with_dwells_is_not_a_stutter() {
        // A hand moving side to side at about 1.5 Hz (80 mm strokes, 0.3 s
        // each) instead of circling, resting 30-60 ms at each end, with
        // the mouse at 1000, 1600 and 3200 DPI.
        for (hz, stroke) in [(125.0, 3150.3), (250.0, 5040.3), (500.0, 10_080.3)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            let dwell = |i: usize| 0.03 + 0.003 * (i % 11) as f64;
            let pos = back_and_forth_with_dwells(stroke, 0.3, dwell);
            path_stream(&mut sim, 12.5, hz, pos, |_| false);
            assert_eq!(sim.phase(), Some(Phase::Clicks), "{} Hz", hz);
            let f = movement_findings(&sim);
            assert!(
                f.iter().all(|(s, _)| *s == Severity::Info),
                "{} Hz flagged: {:?}",
                hz,
                f
            );
            assert_eq!(sim.at.metrics.stutter_count, 0, "{} Hz", hz);
            assert_eq!(sim.at.metrics.polling_nominal_hz, Some(hz as u32));
        }
    }

    /// Circles of `radius` counts, one per second of movement, where once a
    /// second the hand slows to a stop over 30 ms, rests `pause` seconds and
    /// carries on the same way.
    fn circles_with_stops(radius: f64, pause: f64) -> impl Fn(f64) -> (f64, f64) {
        circles_with_stops_ramp(radius, pause, 0.03)
    }

    /// Like [`circles_with_stops`], slowing down and speeding up over `ramp`
    /// seconds.
    fn circles_with_stops_ramp(radius: f64, pause: f64, ramp: f64) -> impl Fn(f64) -> (f64, f64) {
        use std::f64::consts::{PI, TAU};
        let cycle = 1.0 + pause + ramp;
        let wave = move |w: f64| ramp / TAU * (PI * w / ramp).sin();
        // Seconds of full-speed movement covered by time `t`
        let travelled = move |t: f64| {
            let (n, f) = ((t / cycle).floor(), t % cycle);
            let part = if f < 1.0 - ramp {
                f
            } else if f < 1.0 {
                let w = f - (1.0 - ramp);
                1.0 - ramp + w / 2.0 + wave(w)
            } else if f < 1.0 + pause {
                1.0 - ramp / 2.0
            } else {
                let w = f - 1.0 - pause;
                1.0 - ramp / 2.0 + w / 2.0 - wave(w)
            };
            n * 1.0 + part
        };
        move |t: f64| {
            let a = TAU * travelled(t);
            (radius * a.cos(), radius * a.sin())
        }
    }

    #[test]
    fn test_circles_with_hesitations_are_not_a_stutter() {
        // Brisk circles at 125 Hz with the hand stopping for 40 ms once a
        // second and carrying on the same way.
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        path_stream(
            &mut sim,
            12.5,
            125.0,
            circles_with_stops(600.0, 0.04),
            |_| false,
        );
        let f = movement_findings(&sim);
        assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
        assert_eq!(sim.at.metrics.polling_nominal_hz, Some(125));
    }

    #[test]
    fn test_longer_stops_are_not_freezes() {
        // The hand stops for 0.3 s once a second: at 125 Hz and 26000 DPI
        // the reports either side still carry 2+ counts.
        for (hz, radius) in [(125.0, 30_000.0), (1000.0, 600.0)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            path_stream(&mut sim, 12.5, hz, circles_with_stops(radius, 0.3), |_| {
                false
            });
            let f = movement_findings(&sim);
            assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
            assert_eq!(sim.at.metrics.movement_freezes, 0, "{} Hz", hz);
        }
    }

    #[test]
    fn test_abrupt_stops_of_a_slow_hand_are_not_freezes() {
        // Slow circles (4-8 counts a poll at 125-250 Hz, 400 DPI) where the
        // hand stops within 10 ms, rests 0.3 s and carries on: a slowly
        // pushed mouse stops that fast. Nothing is held back over the stop.
        for (hz, radius) in [(125.0, 80.0), (250.0, 300.0)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            let circles = circles_with_stops_ramp(radius, 0.3, 0.01);
            path_stream(&mut sim, 12.5, hz, circles, |_| false);
            let f = movement_findings(&sim);
            assert!(
                f.iter().all(|(s, _)| *s == Severity::Info),
                "{} Hz: {:?}",
                hz,
                f
            );
            assert_eq!(sim.at.metrics.movement_freezes, 0, "{} Hz", hz);
        }
    }

    #[test]
    fn test_freezes_while_moving_are_flagged() {
        // Brisk circles while the link drops out for 150-400 ms every 2 s
        // (a wireless receiver next to a USB 3 port), at 1 kHz and 125 Hz.
        let lost = |t: f64| {
            let n = (t / 2.0).floor();
            let start = n * 2.0 + 1.0;
            (start..start + 0.15 + 0.05 * (n % 6.0)).contains(&t)
        };
        for (hz, radius) in [(1000.0, 600.0), (125.0, 400.0)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            let circle = move |t: f64| {
                let a = std::f64::consts::TAU * t;
                (radius * a.cos(), radius * a.sin())
            };
            path_stream(&mut sim, 12.5, hz, circle, lost);
            let f = movement_findings(&sim);
            assert!(
                f.contains(&(Severity::Warning, "Movement froze".to_string())),
                "{} Hz: {:?}",
                hz,
                f
            );
            // The step ends once 10 s of fast movement are timed
            let freezes = sim.at.metrics.movement_freezes;
            assert!((2..=6).contains(&freezes), "{} Hz: {}", hz, freezes);
        }

        // One freeze (a lift while moving looks the same) is only noted
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        let circle = |t: f64| {
            let a = std::f64::consts::TAU * t;
            (600.0 * a.cos(), 600.0 * a.sin())
        };
        path_stream(&mut sim, 12.5, 1000.0, circle, |t| (2.0..2.3).contains(&t));
        let f = movement_findings(&sim);
        assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
        assert!(f.iter().any(|(_, t)| t == "One freeze during movement"));
    }

    #[test]
    fn test_freezes_that_turn_while_circling_are_flagged() {
        // Circles at two turns a second while the link drops out for
        // 300-700 ms every 2 s: the cursor turns half a circle or more in
        // the gap, so the held-back movement (the chord of that arc) points
        // well away from the report before it (no gap is a whole turn)
        let lost = |t: f64| {
            let n = (t / 2.0).floor();
            let start = n * 2.0 + 1.0;
            (start..start + 0.3 + 0.08 * (n % 6.0)).contains(&t)
        };
        for (hz, radius) in [(1000.0, 300.0), (125.0, 400.0)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            let circle = move |t: f64| {
                let a = 2.0 * std::f64::consts::TAU * t;
                (radius * a.cos(), radius * a.sin())
            };
            path_stream(&mut sim, 12.5, hz, circle, lost);
            let f = movement_findings(&sim);
            assert!(
                f.contains(&(Severity::Warning, "Movement froze".to_string())),
                "{} Hz: {:?}",
                hz,
                f
            );
            let freezes = sim.at.metrics.movement_freezes;
            assert!((2..=6).contains(&freezes), "{} Hz: {}", hz, freezes);
        }

        // At 125-250 Hz a hand can stop within a poll or two. One that
        // stops for 150-650 ms and sets off at 135 degrees to its last
        // heading sends an ordinary report first, not a catch-up
        let passes = |t: f64| {
            let (mut x, mut y, mut start) = (0.0, 0.0, 0.0);
            for i in 0..20 {
                let heading = 0.375 * std::f64::consts::TAU * i as f64;
                let moved = 5000.0 * (t - start).clamp(0.0, 0.8);
                x += moved * heading.cos();
                y += moved * heading.sin();
                start += 0.8 + 0.15 + 0.1 * (i % 6) as f64;
            }
            (x, y)
        };
        for hz in [125.0, 250.0] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            path_stream(&mut sim, 12.5, hz, passes, |_| false);
            assert!(sim.at.gaps.len() >= 5, "{} Hz", hz);
            assert_eq!(sim.at.metrics.movement_freezes, 0, "{} Hz", hz);
        }
    }

    /// Like [`path_stream`], but the movement of lost polls is lost too
    /// (`clamp` also limits each axis of a report, as a report format does).
    fn lossy_stream(
        sim: &mut Sim,
        secs: f64,
        poll_hz: f64,
        pos: impl Fn(f64) -> (f64, f64),
        lost: impl Fn(f64) -> bool,
        clamp: i64,
    ) {
        let t0 = sim.t;
        let (mut rx, mut ry) = (0i64, 0i64);
        for k in 1..=(secs * poll_hz) as usize {
            let t = k as f64 / poll_hz;
            let (x, y) = pos(t);
            let dx = ((x - rx as f64).trunc() as i64).clamp(-clamp, clamp);
            let dy = ((y - ry as f64).trunc() as i64).clamp(-clamp, clamp);
            if lost(t) {
                rx = x.trunc() as i64;
                ry = y.trunc() as i64;
                continue;
            }
            if dx != 0 || dy != 0 {
                rx += dx;
                ry += dy;
                sim.t = t0 + t;
                sim.at.feed(
                    sim.t,
                    &MouseEvent::Move {
                        dx: dx as i32,
                        dy: dy as i32,
                    },
                );
            }
        }
        sim.t = t0 + secs;
        sim.at.tick(sim.t);
    }

    #[test]
    fn test_dropouts_that_lose_the_movement_are_flagged() {
        // Brisk circles while the link drops the reports (and their
        // movement) for 150-400 ms every 2 s, at 1 and 8 kHz
        let lost = |t: f64| {
            let n = (t / 2.0).floor();
            let start = n * 2.0 + 1.0;
            (start..start + 0.15 + 0.05 * (n % 6.0)).contains(&t)
        };
        for (hz, radius) in [(1000.0, 600.0), (8000.0, 4800.0)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            let circle = move |t: f64| {
                let a = std::f64::consts::TAU * t;
                (radius * a.cos(), radius * a.sin())
            };
            lossy_stream(&mut sim, 12.5, hz, circle, lost, i64::MAX);
            let f = movement_findings(&sim);
            assert!(
                f.contains(&(Severity::Warning, "Movement froze".to_string())),
                "{} Hz: {:?}",
                hz,
                f
            );
            let m = &sim.at.metrics;
            assert!((2..=6).contains(&m.movement_freezes), "{} Hz: {:?}", hz, m);
            assert_eq!(m.movement_dropouts, m.movement_freezes);
            let detail = &sim
                .at
                .findings_so_far()
                .iter()
                .find(|f| f.title == "Movement froze")
                .unwrap()
                .detail;
            assert!(detail.contains("movement in between lost"), "{}", detail);
            assert!(detail.contains("lifted"), "{}", detail);
        }
        // One is only noted
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        let circle = |t: f64| {
            let a = std::f64::consts::TAU * t;
            (600.0 * a.cos(), 600.0 * a.sin())
        };
        lossy_stream(
            &mut sim,
            12.5,
            1000.0,
            circle,
            |t| (2.0..2.3).contains(&t),
            i64::MAX,
        );
        let f = movement_findings(&sim);
        assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
        assert!(f.iter().any(|(_, t)| t == "One freeze during movement"));
        assert_eq!(sim.at.metrics.movement_dropouts, 1);
    }

    #[test]
    fn test_lost_movement_at_125hz_needs_the_dpi_to_be_a_fault() {
        // Fast circles (1.5 m/s at 1000 DPI) with the reports and their
        // movement gone for 0.3 s every 2 s. A hand could stop that hard
        // for all the counts say; at 1000 DPI it could not.
        let circle = |t: f64| {
            let a = std::f64::consts::TAU * 2.0 * t;
            (4800.0 * a.cos(), 4800.0 * a.sin())
        };
        let lost = |t: f64| t % 2.0 > 1.7;
        let run = |dpi: Option<f64>| {
            let mut sim = Sim::new(Config { dpi, ..cfg() });
            sim.good_rest();
            lossy_stream(&mut sim, 12.5, 125.0, circle, lost, i64::MAX);
            sim
        };
        let sim = run(Some(1000.0));
        let f = movement_findings(&sim);
        assert!(
            f.contains(&(Severity::Warning, "Movement froze".to_string())),
            "{:?}",
            f
        );

        let mut sim = run(None);
        let f = movement_findings(&sim);
        assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
        assert_eq!(sim.at.metrics.movement_freezes, 0);
        let stops = sim.at.metrics.movement_abrupt_stops;
        assert!(stops >= 5);
        let told = detail_of(&sim, &format!("Movement stopped {} times", stops));
        assert!(told.contains("hand") && told.contains("connection"));
        sim.good_clicks();
        sim.good_scroll();
        sim.good_lift();
        assert_eq!(sim.at.report().unwrap().verdict, Verdict::Inconclusive);
    }

    #[test]
    fn test_freezes_over_a_second_are_flagged() {
        // The link is gone for 1.3 s every 3.5 s: longer than the gaps the
        // Stutter page calls freezes
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        let circle = |t: f64| {
            let a = std::f64::consts::TAU * 1.5 * t;
            (900.0 * a.cos(), 900.0 * a.sin())
        };
        let lost = |t: f64| t % 3.5 > 2.2;
        lossy_stream(&mut sim, 12.5, 1000.0, circle, lost, i64::MAX);
        let f = movement_findings(&sim);
        assert!(
            f.contains(&(Severity::Warning, "Movement froze".to_string())),
            "{:?}",
            f
        );
        // Explained by the freezes, so not listed as pauses as well
        assert!(!f.iter().any(|(_, t)| t == "Pauses during movement"));
        assert!(sim.at.metrics.max_interval_ms > 1290.0);
    }

    #[test]
    fn test_hard_stops_at_high_rates_are_not_freezes() {
        // Circles at 1 and 8 kHz, at about 400 and 26000 DPI, where the hand
        // stops for 0.3 s once a second, slowing down and speeding up over
        // 8 ms (a hard stop)
        for (hz, radius) in [(1000.0, 600.0), (1000.0, 60_000.0), (8000.0, 60_000.0)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            let circles = circles_with_stops_ramp(radius, 0.3, 0.008);
            path_stream(&mut sim, 12.5, hz, circles, |_| false);
            let f = movement_findings(&sim);
            assert!(
                f.iter().all(|(s, _)| *s == Severity::Info),
                "{} Hz: {:?}",
                hz,
                f
            );
            assert_eq!(sim.at.metrics.movement_freezes, 0, "{} Hz {}", hz, radius);
        }
    }

    #[test]
    fn test_clipped_reports_are_flagged_not_stutters() {
        // Brisk circles at 125 Hz and 1600 DPI (about 200 counts a poll at
        // the fastest) on a mouse with 8-bit reports, full at 25 cm/s
        let circle = |t: f64| {
            let a = std::f64::consts::TAU * t;
            (4000.0 * a.cos(), 4000.0 * a.sin())
        };
        let clipped = |dpi: Option<f64>| {
            let mut sim = Sim::new(Config { dpi, ..cfg() });
            sim.good_rest();
            lossy_stream(&mut sim, 12.5, 125.0, circle, |_| false, 127);
            sim
        };
        let severity = |sim: &Sim| {
            movement_findings(sim)
                .into_iter()
                .find(|(_, title)| title == "Movement clipped at high speed")
                .map(|(severity, _)| severity)
        };
        // At 800 DPI they are full at 50 cm/s: what an office mouse does.
        // Without the DPI nobody can say which it is
        assert_eq!(severity(&clipped(Some(800.0))), Some(Severity::Info));
        let sim = clipped(None);
        assert_eq!(severity(&sim), Some(Severity::Info));
        let told = detail_of(&sim, "Movement clipped at high speed");
        assert!(
            told.contains("50 cm/s if the mouse is set to 800"),
            "{}",
            told
        );
        let sim = clipped(Some(1600.0));
        assert_eq!(severity(&sim), Some(Severity::Warning));
        let told = detail_of(&sim, "Movement clipped at high speed");
        assert!(told.contains("about 25 cm/s"), "{}", told);
        let f = movement_findings(&sim);
        assert!(!f.iter().any(|(_, t)| t.contains("tutter")), "{:?}", f);
        assert_eq!(sim.at.metrics.clip_limit_counts, Some(127));
        assert!(sim.at.metrics.clipped_reports > 100);
        // The same movement with 16-bit reports
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        lossy_stream(&mut sim, 12.5, 125.0, circle, |_| false, i64::MAX);
        let f = movement_findings(&sim);
        assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
        assert_eq!(sim.at.metrics.clipped_reports, 0);
    }

    #[test]
    fn test_clipping_on_a_ps2_port_is_told_to_lower_the_dpi() {
        // Nine bits a report, 100 a second: no setting raises that
        let circle = |t: f64| {
            let a = std::f64::consts::TAU * t;
            (6000.0 * a.cos(), 6000.0 * a.sin())
        };
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        lossy_stream(&mut sim, 12.5, 100.0, circle, |_| false, 255);
        assert_eq!(sim.at.metrics.clip_limit_counts, Some(255));
        let told = detail_of(&sim, "Movement clipped at high speed");
        assert!(told.contains("Lower the DPI"), "{}", told);
        assert!(!told.contains("raise"), "{}", told);
    }

    fn detail_of(sim: &Sim, title: &str) -> String {
        let findings = sim.at.findings_so_far();
        match findings.iter().find(|f| f.title == title) {
            Some(f) => f.detail.clone(),
            None => panic!("no {:?} in {:?}", title, movement_findings(sim)),
        }
    }

    fn movement_findings(sim: &Sim) -> Vec<(Severity, String)> {
        sim.at
            .findings_so_far()
            .iter()
            .filter(|f| f.phase == Phase::Movement)
            .map(|f| (f.severity, f.title.clone()))
            .collect()
    }

    fn titles(report: &Report) -> Vec<&str> {
        report.findings.iter().map(|f| f.title.as_str()).collect()
    }

    #[test]
    fn test_phase_order_and_titles() {
        let at = AutoTest::new(cfg());
        assert_eq!(
            at.phases(),
            &[
                Phase::Rest,
                Phase::Movement,
                Phase::Clicks,
                Phase::Scroll,
                Phase::Lift
            ]
        );
        for p in at.phases() {
            assert!(!p.title().is_empty());
            assert!(!p.instruction().is_empty());
        }
        assert!(!at.is_running());
        assert!(at.status().is_none());
    }

    #[test]
    fn test_unreliable_timing_skips_movement_phase() {
        let at = AutoTest::new(Config {
            timing_reliable: false,
            ..cfg()
        });
        assert!(!at.phases().contains(&Phase::Movement));
        // Lift-off needs raw sensor counts, not accelerated pointer deltas
        assert!(!at.phases().contains(&Phase::Lift));
    }

    #[test]
    fn test_healthy_mouse_full_run() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        sim.good_scroll();
        sim.good_lift();
        assert!(sim.at.is_finished());
        let r = sim.at.report().expect("report");
        assert_eq!(r.verdict, Verdict::Healthy, "findings: {:?}", titles(r));
        assert_eq!(r.count(Severity::Critical), 0);
        assert_eq!(r.count(Severity::Warning), 0);
        assert!(!r.aborted);
        assert_eq!(r.phases_completed.len(), 5);
        assert_eq!(r.metrics.polling_hz, Some(1000));
        assert_eq!(r.metrics.polling_nominal_hz, Some(1000));
        assert_eq!(r.metrics.left_clicks, 20);
        assert_eq!(r.metrics.right_clicks, 10);
        assert_eq!(r.metrics.scroll_up, 10);
        assert_eq!(r.metrics.scroll_down, 10);
        assert_eq!(r.metrics.scroll_reversals, 0);
        assert_eq!(r.metrics.lift_jumps, 0);
        assert_eq!(r.metrics.rest_move_events, 0);
        assert!(r.duration_secs > 20.0);
        // What is printed around the findings
        assert_eq!(r.headline(), "Healthy");
        assert!(r.steps_line().starts_with("5 of 5 steps gave a result in "));
        assert!(r.undecided_lines().is_empty());
        assert_eq!(r.left_out_line(), None);
        assert_eq!(
            r.not_covered_line(),
            "Not covered: DPI accuracy, angle snapping and acceleration (each has its own test), click latency, free spinning of the wheel (the app's Scroll Wheel page times it), and every button except left and right."
        );
        // Findings are sorted most severe first; all Info here
        assert!(r.findings.iter().all(|f| f.severity == Severity::Info));
    }

    #[test]
    fn test_report_names_the_mouse_it_measured() {
        let device = DeviceInfo::from_evdev("G305", crate::device::Connection::Usb, 0x046d, 0xc53f);
        let mut sim = Sim::new(Config {
            device: Some(device.clone()),
            ..cfg()
        });
        sim.good_rest();
        sim.at.abort();
        let r = sim.at.report().unwrap();
        assert_eq!(r.device, Some(device));
        assert_eq!(
            r.device_line().as_deref(),
            Some("Mouse: G305 (046D:C53F, USB receiver)")
        );
    }

    #[test]
    fn test_not_covered_line_follows_the_clicks() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.at.abort();
        let mut r = sim.at.report().unwrap().clone();
        assert!(r.not_covered_line().ends_with("and every button."));
        // The wheel's free spin is named once the wheel was looked at
        assert!(!r.not_covered_line().contains("wheel"));
        // Without raw input the page that is named cannot time it either
        r.phases_completed.push(Phase::Scroll);
        assert!(r
            .not_covered_line()
            .contains("(the app's Scroll Wheel page times it)"));
        r.timing_reliable = false;
        let line = r.not_covered_line();
        assert!(line.contains(" free spinning of the wheel, and "), "{line}");
        r.metrics.left_clicks = 12;
        assert!(r
            .not_covered_line()
            .ends_with("and every button except left."));
        // Which of the other buttons were clicked is not counted
        r.metrics.other_clicks = 2;
        assert!(r
            .not_covered_line()
            .ends_with("and any button you did not click."));
    }

    #[test]
    fn test_left_out_steps_are_named() {
        let mut sim = Sim::new(Config {
            include_scroll: false,
            include_lift: false,
            ..cfg()
        });
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        let r = sim.at.report().unwrap();
        assert_eq!(r.verdict, Verdict::Healthy, "{:?}", titles(r));
        let line = r.left_out_line().expect("left-out steps");
        assert!(line.starts_with("Left out: Scroll wheel (you said this device has none)"));
        assert!(line.ends_with("(you said this device cannot be lifted)"));
        assert!(r.steps_line().starts_with("3 of 3 steps"));
    }

    #[test]
    fn test_rest_phase_ignores_settle_window_but_flags_jitter_after() {
        let mut sim = Sim::new(cfg());
        // Within the 2 s settle window: ignored
        sim.t = 0.5;
        sim.at.feed(sim.t, &MouseEvent::Move { dx: 30, dy: 30 });
        sim.at
            .feed(sim.t, &MouseEvent::ButtonRelease(MouseButton::Left));
        sim.t = 1.9;
        sim.at.feed(sim.t, &MouseEvent::Move { dx: -40, dy: 5 });
        // After settle: single counts one way throughout the rest window
        sim.t = 2.2;
        for _ in 0..10 {
            sim.at.feed(sim.t, &MouseEvent::Move { dx: 1, dy: 0 });
            sim.t += 0.5;
        }
        sim.idle(3.0);
        assert_eq!(sim.phase(), Some(Phase::Movement));
        let f = sim.at.findings_so_far();
        assert!(f
            .iter()
            .any(|f| f.title == "Cursor drifts slowly at rest" && f.severity == Severity::Warning));
        assert_eq!(sim.at.metrics.rest_move_events, 10);
        assert_eq!(sim.at.metrics.rest_motion_seconds, 5);
        assert_eq!(sim.at.metrics.rest_reach_counts, 10.0);
        assert_eq!(sim.at.metrics.rest_drift_per_minute, Some(120.0));
        // No distance without the DPI
        assert_eq!(sim.at.metrics.rest_reach_mm, None);
    }

    #[test]
    fn test_a_trackball_gets_instructions_and_advice_that_fit() {
        let trackball = Config {
            include_lift: false,
            ..cfg()
        };
        for phase in AutoTest::new(trackball.clone()).phases() {
            let text = trackball.instruction(*phase);
            assert!(!text.contains("mouse"), "{}", text);
        }
        assert!(trackball.instruction(Phase::Movement).contains("ball"));
        assert_eq!(
            cfg().instruction(Phase::Movement),
            Phase::Movement.instruction()
        );
        // A pointing stick creeping back after use
        let rest_text = |cfg: Config| {
            let mut sim = Sim::new(cfg);
            for i in 0..40 {
                sim.at
                    .feed(2.05 + 0.12 * i as f64, &MouseEvent::Move { dx: 1, dy: 0 });
            }
            sim.t = 7.0;
            sim.idle(0.5);
            sim.at.findings_so_far()[0].detail.clone()
        };
        let text = rest_text(trackball);
        assert!(text.contains("pointing stick"), "{}", text);
        assert!(!text.contains("surface"), "{}", text);
        assert!(rest_text(cfg()).contains("surface"));
    }

    #[test]
    fn test_flicker_at_rest_is_not_a_warning() {
        // One count out and back, five times a second: a path of 24 counts
        // that goes nowhere
        for dpi in [None, Some(400.0), Some(26_000.0)] {
            let mut sim = Sim::new(Config { dpi, ..cfg() });
            for i in 0..24 {
                sim.at.feed(
                    2.1 + 0.2 * i as f64,
                    &MouseEvent::Move {
                        dx: 1 - 2 * (i % 2),
                        dy: 0,
                    },
                );
            }
            sim.t = 7.0;
            sim.idle(0.5);
            assert_eq!(
                rest_findings(&sim),
                vec![(Severity::Info, "Slight sensor noise at rest".to_string())]
            );
            assert_eq!(sim.at.metrics.rest_distance_counts, 24.0);
            assert_eq!(sim.at.metrics.rest_reach_counts, 1.0);
            assert!(sim.at.untested.is_empty());
        }
    }

    #[test]
    fn test_trembling_at_rest_is_judged_by_the_dpi() {
        // Up to 8 counts from where it was, all through the step
        let places = [0, 8, -8, 0, 8, 0, -8, 8, 0, -8];
        let run = |dpi: Option<f64>| {
            let mut sim = Sim::new(Config { dpi, ..cfg() });
            for i in 0..40usize {
                sim.at.feed(
                    2.05 + 0.12 * i as f64,
                    &MouseEvent::Move {
                        dx: places[i % 10] - if i > 0 { places[(i - 1) % 10] } else { 0 },
                        dy: 0,
                    },
                );
            }
            sim.t = 7.0;
            sim.idle(0.5);
            (rest_findings(&sim), sim.at.untested.clone())
        };
        assert_eq!(
            run(Some(800.0)),
            (
                vec![(Severity::Warning, "Sensor jitter at rest".to_string())],
                vec![]
            )
        );
        assert_eq!(
            run(Some(12_000.0)),
            (
                vec![(Severity::Info, "Slight sensor noise at rest".to_string())],
                vec![]
            )
        );
        // Not known: the step is inconclusive, not a warning and not a pass
        assert_eq!(
            run(None),
            (
                vec![(Severity::Info, "Possible sensor jitter at rest".to_string())],
                vec![Phase::Rest]
            )
        );
    }

    #[test]
    fn test_one_click_at_rest_asks_for_a_rerun() {
        let run = |presses: &[f64], moves: &[f64]| {
            let mut sim = Sim::new(cfg());
            for i in 0..5000 {
                let t = 2.0 + 0.001 * i as f64;
                let at = |times: &[f64]| times.iter().any(|&p| (p - t).abs() < 0.0005);
                if at(moves) {
                    sim.at.feed(t, &MouseEvent::Move { dx: 9, dy: 4 });
                }
                if at(presses) {
                    sim.at.feed(t, &MouseEvent::ButtonPress(MouseButton::Right));
                    sim.at
                        .feed(t + 0.0002, &MouseEvent::ButtonRelease(MouseButton::Right));
                }
            }
            sim.t = 7.0;
            sim.idle(0.5);
            (rest_findings(&sim), sim.at.untested.clone())
        };
        let with = |f: &[(Severity, String)], severity, title: &str| {
            f.contains(&(severity, title.to_string()))
        };
        let (f, untested) = run(&[4.0], &[]);
        assert!(with(&f, Severity::Warning, "Click during the rest step"));
        assert!(untested.is_empty());
        // Two separate ones are the switch
        let (f, _) = run(&[3.0, 4.8], &[]);
        assert!(with(&f, Severity::Critical, "Phantom clicks"));
        // The hand still on the mouse: nothing was learnt about the switch
        let (f, untested) = run(&[2.8], &[2.5, 2.7, 2.9, 2.91]);
        assert!(with(&f, Severity::Info, "Click before the hand had left"));
        assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
        assert_eq!(untested, vec![Phase::Rest]);
    }

    #[test]
    fn test_rest_phantom_clicks_and_drift_are_critical() {
        let mut sim = Sim::new(cfg());
        sim.t = 2.5;
        for at in [0.0, 1.5] {
            sim.at
                .feed(sim.t + at, &MouseEvent::ButtonPress(MouseButton::Left));
            sim.at.feed(
                sim.t + at + 0.05,
                &MouseEvent::ButtonRelease(MouseButton::Left),
            );
        }
        for i in 0..40 {
            sim.at
                .feed(sim.t + 0.1 * i as f64, &MouseEvent::Move { dx: 1, dy: 1 });
        }
        sim.at.feed(sim.t + 4.0, &MouseEvent::Scroll { delta: 1 });
        sim.idle(6.5);
        let f = sim.at.findings_so_far();
        assert!(f
            .iter()
            .any(|f| f.title == "Phantom clicks" && f.severity == Severity::Critical));
        assert!(f
            .iter()
            .any(|f| f.title == "Sensor moves on its own" && f.severity == Severity::Critical));
        assert!(f
            .iter()
            .any(|f| f.title == "Phantom scroll events" && f.severity == Severity::Warning));
    }

    #[test]
    fn test_movement_stutters_detected() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        // 1000 Hz moving fast (several counts per poll) with a 10 ms stall
        // every 20 reports (5% stutters)
        let mut n = 0;
        while sim.at.current_phase() == Some(Phase::Movement) && n < 20_000 {
            n += 1;
            sim.t += if n % 20 == 0 { 0.010 } else { 0.001 };
            sim.at.feed(sim.t, &MouseEvent::Move { dx: 4, dy: 3 });
        }
        let f = sim.at.findings_so_far();
        assert!(
            f.iter()
                .any(|f| f.title == "Frequent stutters" || f.title == "Occasional stutters"),
            "{:?}",
            f.iter().map(|f| &f.title).collect::<Vec<_>>()
        );
        assert!(sim.at.metrics.stutter_count > 0);
        assert_eq!(sim.at.metrics.polling_hz, Some(1000));
    }

    #[test]
    fn test_one_late_report_is_named_not_flagged() {
        // One 20 ms hitch in the whole step
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.move_for(4.0, 1.0);
        sim.t += 0.020;
        sim.move_for(6.5, 1.0);
        sim.at.tick(sim.t);
        let f = movement_findings(&sim);
        assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
        let told = detail_of(&sim, "Few late reports");
        assert!(told.starts_with("1 of "), "{}", told);
        assert!(told.contains("worst gap 21.0 ms"), "{}", told);
        sim.good_clicks();
        sim.good_scroll();
        sim.good_lift();
        assert_eq!(sim.at.report().unwrap().verdict, Verdict::Healthy);
    }

    #[test]
    fn test_clean_movement_says_how_much_was_judged() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        let told = detail_of(&sim, "Steady movement");
        assert!(
            told.starts_with("No stutters or freezes in 10 s of fast movement"),
            "{}",
            told
        );
        // 1000 Hz shows every hard stop of a hand, 125 Hz does not
        assert!(!told.contains("would not show"), "{}", told);
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.move_for(12.5, 8.0);
        sim.at.tick(sim.t);
        let told = detail_of(&sim, "Steady movement");
        assert!(told.contains("would not show"), "{}", told);
    }

    /// `secs` of fast movement on a mouse polled at `hz`; polls for which
    /// `misses(k)` bring nothing, and their movement comes with the next
    /// report when `summed`.
    fn polls(sim: &mut Sim, secs: f64, hz: f64, summed: bool, mut misses: impl FnMut(u64) -> bool) {
        let t0 = sim.t;
        let mut owed = 1;
        for k in 1..=(secs * hz) as u64 {
            if misses(k) {
                owed += i32::from(summed);
                continue;
            }
            sim.t = t0 + k as f64 / hz;
            let (dx, dy) = (8 * owed, -3 * owed);
            sim.at.feed(sim.t, &MouseEvent::Move { dx, dy });
            owed = 1;
        }
        sim.at.tick(sim.t);
    }

    #[test]
    fn test_a_mouse_at_its_own_pace_is_not_unstable() {
        // 600 and 750 reports a second on a 1000 Hz port
        for own in [600, 750] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            polls(&mut sim, 12.0, 1000.0, false, |k| {
                k * own / 1000 == (k - 1) * own / 1000
            });
            let f = movement_findings(&sim);
            assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
            detail_of(&sim, "The mouse reports at its own pace");
            assert!(sim.at.metrics.own_pace);
            let arriving = sim.at.metrics.delivered_hz.unwrap();
            assert!(arriving.abs_diff(own as u32) < 10, "{}", arriving);
            let told = detail_of(&sim, "Polling rate measured");
            assert!(
                told.starts_with(&format!("About {} reports a second arrive.", arriving)),
                "{}",
                told
            );
        }
    }

    #[test]
    fn test_lost_reports_are_flagged_at_8khz() {
        // Two in five reports never leave the mouse's radio; the next one
        // carries their movement
        let mut seed = 5u64;
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        polls(&mut sim, 12.0, 8000.0, true, |_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 33) % 5 < 2
        });
        assert!(!sim.at.metrics.own_pace);
        let arriving = sim.at.metrics.delivered_hz.unwrap();
        assert!((4600..5000).contains(&arriving), "{}", arriving);
        let f = movement_findings(&sim);
        assert!(f.iter().any(|(s, _)| *s == Severity::Warning), "{:?}", f);
    }

    #[test]
    fn test_movement_low_rate_and_pauses() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        // 40 Hz mouse with a 2 s dropout in the middle, and silent from 8 s
        // to the end of the step
        sim.move_for(3.0, 25.0);
        sim.t += 2.0;
        sim.move_for(3.0, 25.0);
        sim.idle(12.0);
        assert_eq!(sim.at.metrics.polling_hz, Some(40));
        assert!(movement_findings(&sim)
            .contains(&(Severity::Warning, "Very low polling rate".to_string())));
        let f = sim.at.findings_so_far();
        assert!(f.iter().any(|f| f.title == "Pauses during movement"));
        assert_eq!(sim.at.metrics.movement_pauses, 2);
    }

    #[test]
    fn test_silence_until_the_step_ends_is_a_pause() {
        // The mouse stops reporting for good after 5 s: no report comes to
        // end the gap
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.move_for(5.0, 1.0);
        sim.idle(12.0);
        assert_ne!(sim.phase(), Some(Phase::Movement));
        assert_eq!(sim.at.metrics.movement_pauses, 1);
        detail_of(&sim, "Pauses during movement");

        // Moved to the end of the step there is none, nor when the reports
        // stopped because the computer lost them: that has its own finding
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        assert_eq!(sim.at.metrics.movement_pauses, 0);
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.move_for(5.0, 1.0);
        sim.at.input_lost();
        sim.idle(12.0);
        assert_eq!(sim.at.metrics.movement_pauses, 0);
    }

    #[test]
    fn test_bluetooth_polling_rate_is_noted_not_flagged() {
        // A healthy Bluetooth mouse reports once per 11.25 ms connection
        // interval (89 Hz), moved briskly for the whole step
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        while sim.phase() == Some(Phase::Movement) {
            sim.move_for(0.5, 11.25);
            sim.at.tick(sim.t);
        }
        assert_eq!(sim.at.metrics.polling_hz, Some(89));
        let movement = movement_findings(&sim);
        assert!(
            movement.iter().all(|(s, _)| *s == Severity::Info),
            "{:?}",
            movement
        );
        // The title says no more than is known: the detail names Bluetooth
        // and PS/2 as normal, and a USB mouse as slow
        assert!(movement.iter().any(|(_, t)| t == "Low polling rate"));
        // No USB rate fits 89 Hz, so none is named: "looks like a 125 Hz
        // mouse" would read as a USB mouse running slow
        assert_eq!(sim.at.metrics.polling_nominal_hz, None);
        let measured = sim
            .at
            .findings_so_far()
            .iter()
            .find(|f| f.title == "Polling rate measured")
            .map(|f| f.detail.clone())
            .unwrap();
        assert!(measured.contains("= 89 Hz,"), "{}", measured);
        assert!(!measured.contains("looks like"), "{}", measured);
        sim.good_clicks();
        sim.good_scroll();
        sim.good_lift();
        let r = sim.at.report().unwrap();
        assert_eq!(r.verdict, Verdict::Healthy, "findings: {:?}", titles(r));
    }

    #[test]
    fn test_reports_sent_in_a_burst_after_an_outage_are_a_freeze() {
        // One report per 7.5 ms connection event; for 0.4 s every 2 s the
        // link is down, and then all the reports made meanwhile arrive
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        bluetooth_stream(&mut sim, 12.0, 7.5, 7.5, |k| {
            k as f64 * 7.5 % 2000.0 > 1600.0
        });
        let f = movement_findings(&sim);
        let warnings: Vec<_> = f.iter().filter(|(s, _)| *s != Severity::Info).collect();
        assert_eq!(
            warnings,
            [&(Severity::Warning, "Movement froze".to_string())]
        );
        assert_eq!(sim.at.metrics.polling_hz, Some(133));
        assert_eq!(sim.at.metrics.stutter_count, 0);
    }

    /// Feeds `secs` of brisk movement from a Bluetooth mouse that makes a
    /// report every `sample_ms` and is served every `event_ms`: each
    /// connection event delivers the reports made since the last one,
    /// 0.4 ms apart. Events for which `skip(k)` is true are missed.
    fn bluetooth_stream(
        sim: &mut Sim,
        secs: f64,
        sample_ms: f64,
        event_ms: f64,
        skip: impl Fn(usize) -> bool,
    ) {
        let t0 = sim.t;
        let mut sent = 0usize;
        for k in 1..=(secs * 1000.0 / event_ms) as usize {
            let made = (k as f64 * event_ms / sample_ms).floor() as usize;
            if skip(k) {
                continue;
            }
            for (i, _) in (sent..made).enumerate() {
                sim.t = t0 + (k as f64 * event_ms + 0.4 * i as f64) / 1000.0;
                sim.at.feed(sim.t, &MouseEvent::Move { dx: 6, dy: -3 });
            }
            sent = made;
        }
        sim.t = t0 + secs;
        sim.at.tick(sim.t);
    }

    #[test]
    fn test_bluetooth_batched_delivery_is_noted_not_flagged() {
        // A Bluetooth mouse sampling at 250 Hz over a 7.5, 11.25 or 15 ms
        // connection interval delivers two to four reports at once. Judged
        // per report, half or more of the intervals are near zero.
        for event_ms in [7.5, 11.25, 15.0] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            bluetooth_stream(&mut sim, 12.5, 4.0, event_ms, |_| false);
            assert_eq!(sim.phase(), Some(Phase::Clicks), "{} ms", event_ms);
            let f = movement_findings(&sim);
            assert!(
                f.iter().all(|(s, _)| *s == Severity::Info),
                "{} ms: {:?}",
                event_ms,
                f
            );
            assert!(
                f.iter().any(|(_, t)| t == "Reports arrive in batches"),
                "{:?}",
                f
            );
            let hz = sim.at.metrics.polling_hz.unwrap() as f64;
            assert!(
                (hz - 1000.0 / event_ms).abs() < 2.0,
                "{} ms: {} Hz",
                event_ms,
                hz
            );
            assert_eq!(sim.at.metrics.stutter_count, 0);
            // Deliveries per second are not a USB rate (133 Hz at 7.5 ms)
            assert_eq!(sim.at.metrics.polling_nominal_hz, None);
        }

        // One report per 7.5 ms connection event: nothing batched, but 133
        // Hz is no USB rate either
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        bluetooth_stream(&mut sim, 12.5, 7.5, 7.5, |_| false);
        assert!(!sim.at.metrics.batched_delivery);
        assert_eq!(sim.at.metrics.polling_hz, Some(133));
        assert_eq!(sim.at.metrics.polling_nominal_hz, None);
        assert!(
            movement_findings(&sim)
                .iter()
                .all(|(s, _)| *s == Severity::Info),
            "{:?}",
            movement_findings(&sim)
        );

        // A mouse sampling at 100 or 150 Hz over an 11.25 or 7.5 ms
        // interval: two reports in one connection event of eight, which per
        // report makes over a tenth of the intervals near zero
        for (sample_ms, event_ms) in [(10.0, 11.25), (6.67, 7.5)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            bluetooth_stream(&mut sim, 12.5, sample_ms, event_ms, |_| false);
            let f = movement_findings(&sim);
            assert!(
                f.iter().all(|(s, _)| *s == Severity::Info),
                "{} ms: {:?}",
                event_ms,
                f
            );
            assert!(sim.at.metrics.batched_delivery, "{} ms", event_ms);
            assert_eq!(sim.at.metrics.polling_nominal_hz, None);
        }

        // A 125 Hz USB mouse, a fifth of whose reports reach the program
        // almost a poll late, together with the next: not batching
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        let t0 = sim.t;
        for k in 1..1500 {
            let late = if k % 5 == 0 { 7.2 } else { 0.0 };
            sim.t = t0 + (k as f64 * 8.0 + late) / 1000.0;
            sim.at.feed(sim.t, &MouseEvent::Move { dx: 6, dy: -3 });
        }
        sim.at.tick(sim.t + 0.1);
        let f = movement_findings(&sim);
        assert!(
            f.contains(&(Severity::Warning, "Unstable polling interval".to_string())),
            "{:?}",
            f
        );
        assert!(!sim.at.metrics.batched_delivery);
        assert_eq!(sim.at.metrics.polling_nominal_hz, Some(125));

        // The link misses one connection event in four: per delivery that
        // is still a bad link
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        bluetooth_stream(&mut sim, 12.5, 4.0, 11.25, |k| k % 4 == 0);
        let f = movement_findings(&sim);
        assert!(
            f.contains(&(Severity::Warning, "Reports are being lost".to_string())),
            "{:?}",
            f
        );

        // Four reports per 15 ms event and mild interference (one event in
        // twelve missed, its reports sent with the next): still judged per
        // delivery, not as a 2000 Hz mouse that stutters all the time
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        bluetooth_stream(&mut sim, 12.5, 4.0, 15.0, |k| k % 12 == 0);
        let f = movement_findings(&sim);
        assert!(sim.at.metrics.batched_delivery, "{:?}", f);
        assert!(f.iter().all(|(s, _)| *s != Severity::Critical), "{:?}", f);
        assert_eq!(sim.at.metrics.polling_nominal_hz, None);
    }

    #[test]
    fn test_low_polling_rate_thresholds() {
        let sev = |hz| low_polling_finding(hz, false).map(|(s, _, _)| s);
        // Bluetooth connection intervals of 7.5-15 ms: 133-67 Hz
        assert_eq!(sev(133), None);
        assert_eq!(sev(89), Some(Severity::Info));
        assert_eq!(sev(67), Some(Severity::Info));
        // Fewer reports than a 60 Hz screen shows frames
        assert_eq!(sev(59), Some(Severity::Warning));
        assert_eq!(sev(30), Some(Severity::Warning));
        // USB mice: 125 Hz and up, with room for timing error
        assert_eq!(sev(125), None);
        assert_eq!(sev(110), None);
        assert_eq!(sev(109), Some(Severity::Info));
        let (_, _, detail) = low_polling_finding(100, false).unwrap();
        assert!(detail.contains("Bluetooth") && detail.contains("125 Hz"));
    }

    #[test]
    fn test_the_rate_is_named_with_what_to_do_if_it_should_be_higher() {
        for (interval_ms, hz, hint) in [(8.0, 125, true), (2.0, 500, true), (1.0, 1000, false)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            sim.move_for(12.5, interval_ms);
            sim.at.tick(sim.t);
            let told = detail_of(&sim, "Polling rate measured");
            assert!(
                told.contains(&format!("The mouse is running at {} Hz.", hz)),
                "{}",
                told
            );
            assert_eq!(told.contains("raise the setting"), hint, "{}", told);
        }
    }

    #[test]
    fn test_8khz_moved_too_slowly_is_told_to_raise_the_dpi() {
        // Mostly one count a poll, now and then two in a row with an empty
        // poll between them: those pairs alone would read 4000 Hz
        let run = |dpi: Option<f64>| {
            let mut sim = Sim::new(Config { dpi, ..cfg() });
            sim.good_rest();
            let t0 = sim.t;
            let mut poll = 0;
            for i in 0..70_000 {
                let (dx, polls) = if i % 10 < 3 { (2, 2) } else { (1, 1) };
                sim.t = t0 + poll as f64 * 0.000125;
                sim.at.feed(sim.t, &MouseEvent::Move { dx, dy: 0 });
                poll += polls;
            }
            sim.t = t0 + 12.5;
            sim.at.tick(sim.t);
            sim
        };
        let sim = run(Some(800.0));
        assert_eq!(sim.at.metrics.polling_hz, None);
        let told = detail_of(&sim, "Polling rate not clear");
        assert!(told.contains("1600 or more"), "{}", told);
        assert!(told.contains("give the new value"), "{}", told);
        // Raising the DPI is no help when it is high already
        let told = detail_of(&run(Some(3200.0)), "Polling rate not clear");
        assert!(!told.contains("DPI"), "{}", told);
    }

    #[test]
    fn test_movement_insufficient_data_is_inconclusive() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.move_for(0.05, 1.0); // ~50 reports only
        sim.idle(12.5);
        assert_eq!(sim.phase(), Some(Phase::Clicks));
        assert!(sim
            .at
            .findings_so_far()
            .iter()
            .any(|f| f.title == "Not enough fast movement recorded"));
        sim.good_clicks();
        sim.good_scroll();
        sim.good_lift();
        assert_eq!(sim.at.report().unwrap().verdict, Verdict::Inconclusive);
    }

    #[test]
    fn test_switch_bounce_is_critical() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        assert_eq!(sim.phase(), Some(Phase::Clicks));
        for i in 0..20 {
            sim.click(MouseButton::Left, 60.0, 200.0);
            if i % 4 == 0 {
                // bounce: another press 8 ms after the previous release
                sim.t -= 0.192;
                sim.click(MouseButton::Left, 2.0, 200.0);
            }
        }
        for _ in 0..10 {
            sim.click(MouseButton::Right, 80.0, 200.0);
        }
        let f = sim.at.findings_so_far();
        assert!(f
            .iter()
            .any(|f| f.title.starts_with("Switch bounce") && f.severity == Severity::Critical));
        assert!(f
            .iter()
            .any(|f| f.title == "Extremely short presses" && f.severity == Severity::Warning));
        assert!(sim.at.metrics.bounce_events >= 5);
        assert!(sim.at.metrics.micro_presses >= 5);
        assert!(sim.at.metrics.min_press_interval_ms.unwrap() < 80.0);
    }

    #[test]
    fn test_press_edge_bounce_counts_by_press_interval() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        // Each physical click registers as a 1 ms blip then the real 60 ms press
        for _ in 0..10 {
            sim.click(MouseButton::Left, 1.0, 30.0);
            sim.click(MouseButton::Left, 60.0, 200.0);
        }
        assert_eq!(sim.at.clicks.counts(MouseButton::Left).bounces, 10);
        assert_eq!(sim.at.clicks.clicks(MouseButton::Left), 10);
        let left = sim
            .at
            .clicks
            .short_presses(MouseButton::Left, cfg().micro_press_ms);
        assert_eq!(left, (10, 0));
    }

    /// A run up to the end of the click step, given what happens in it.
    fn click_step(clicks: impl Fn(&mut Sim)) -> Sim {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        assert_eq!(sim.phase(), Some(Phase::Clicks));
        clicks(&mut sim);
        while sim.phase() == Some(Phase::Clicks) {
            sim.idle(0.5);
        }
        sim
    }

    fn finding<'a>(sim: &'a Sim, title: &str) -> &'a Finding {
        let f = sim.at.findings_so_far();
        f.iter()
            .find(|f| f.title == title)
            .unwrap_or_else(|| panic!("no {:?} in {:?}", title, f))
    }

    #[test]
    fn test_bounces_are_no_clicks_and_the_last_one_is_seen() {
        // Every right click bounces 8 ms after its release. The step asks
        // for 10 clicks, not 10 releases, and waits for the last bounce.
        let sim = click_step(|sim| {
            for _ in 0..20 {
                sim.click(MouseButton::Left, 80.0, 200.0);
            }
            for _ in 0..10 {
                sim.click(MouseButton::Right, 80.0, 8.0);
                sim.click(MouseButton::Right, 4.0, 200.0);
            }
        });
        let m = &sim.at.metrics;
        assert_eq!(
            (m.left_clicks, m.right_clicks, m.bounce_events),
            (20, 10, 10)
        );
        assert_eq!(m.buttons.len(), 2);
        assert_eq!(m.buttons[1].button, "right");
        assert_eq!((m.buttons[1].clicks, m.buttons[1].bounces), (10, 10));
        assert_eq!(m.buttons[1].bounced_clicks_percent, 100.0);
        let f = finding(&sim, "Switch bounce (accidental double clicks)");
        assert_eq!(f.severity, Severity::Critical);
        assert!(
            f.detail.contains("right 10 (100% of 10 clicks)") && !f.detail.contains("left"),
            "{}",
            f.detail
        );
        assert!(!f.detail.contains("connection"), "{}", f.detail);
    }

    #[test]
    fn test_bounce_after_a_stalled_link_names_the_link_too() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.at.metrics.movement_freezes = 2;
        for i in 0..20 {
            sim.click(MouseButton::Left, 80.0, 8.0);
            sim.click(MouseButton::Left, if i < 3 { 4.0 } else { 80.0 }, 200.0);
        }
        sim.idle(5.0);
        while sim.phase() == Some(Phase::Clicks) {
            sim.idle(0.5);
        }
        let f = finding(&sim, "Switch bounce (accidental double clicks)");
        assert!(f.detail.contains("connection stall"), "{}", f.detail);
    }

    #[test]
    fn test_click_step_waits_for_slow_clickers() {
        // One click every 0.95 s: 19 s for the left button alone
        let sim = click_step(|sim| {
            for _ in 0..20 {
                sim.click(MouseButton::Left, 120.0, 830.0);
            }
            assert!(sim.at.status().unwrap().remaining_secs > 2.0);
            for _ in 0..10 {
                sim.click(MouseButton::Right, 120.0, 830.0);
            }
        });
        let m = &sim.at.metrics;
        assert_eq!((m.left_clicks, m.right_clicks), (20, 10));

        // Three clicks on each of four other buttons fit in as well
        let sim = click_step(|sim| {
            for (button, n) in [
                (MouseButton::Left, 20),
                (MouseButton::Middle, 3),
                (MouseButton::Side, 3),
                (MouseButton::Extra, 3),
                (MouseButton::Other(6), 3),
                (MouseButton::Right, 10),
            ] {
                for _ in 0..n {
                    sim.click(button, 120.0, 1080.0);
                }
            }
        });
        assert_eq!(sim.at.metrics.right_clicks, 10);
        let detail = &finding(&sim, "Clicks recorded").detail;
        assert!(detail.contains("No click seems lost"), "{detail}");

        // Slower still: the program stopped the clicks, no switch did
        let sim = click_step(|sim| {
            for i in 0..30 {
                let button = [MouseButton::Left, MouseButton::Right][i / 20];
                sim.click(button, 120.0, 2080.0);
            }
        });
        assert!((2..10).contains(&sim.at.metrics.right_clicks));
        let detail = &finding(&sim, "Clicks recorded").detail;
        assert!(
            detail.contains("time was up before you got to 10 right clicks"),
            "{detail}"
        );
        assert!(!detail.contains("being lost"), "{detail}");

        // Somebody who never leaves the left button is stopped after 60 s,
        // and the right button is not called dead
        let sim = click_step(|sim| {
            let start = sim.t;
            while sim.phase() == Some(Phase::Clicks) {
                sim.click(MouseButton::Left, 90.0, 400.0);
            }
            assert!((sim.t - start - 60.0).abs() < 1.0, "{}", sim.t - start);
        });
        let f = finding(&sim, "No right clicks registered");
        assert!(f.detail.contains("before you reached"), "{}", f.detail);
        assert!(!f.detail.contains("dead"), "{}", f.detail);
    }

    #[test]
    fn test_click_findings_say_what_was_and_was_not_checked() {
        let healthy = |others: &[MouseButton]| {
            let sim = click_step(|sim| {
                for _ in 0..20 {
                    sim.click(MouseButton::Left, 80.0, 200.0);
                }
                for &b in others {
                    for _ in 0..3 {
                        sim.click(b, 80.0, 200.0);
                    }
                }
                for _ in 0..10 {
                    sim.click(MouseButton::Right, 80.0, 200.0);
                }
            });
            finding(&sim, "Clicks recorded").detail.clone()
        };
        let detail = healthy(&[]);
        assert!(detail.starts_with("Left 20, right 10. "), "{}", detail);
        assert!(detail.contains("Not checked: the wheel button, side buttons and wheel tilt"));
        assert!(detail.contains("No click seems lost"));
        let detail = healthy(&[MouseButton::Middle, MouseButton::Other(6)]);
        assert!(
            detail.starts_with("Left 20, right 10, middle 3, forward 3. "),
            "{}",
            detail
        );
        assert!(detail.contains("Not checked: wheel tilt"), "{}", detail);
    }

    /// The click step of somebody with a beat of 400 ms, whose clicks in
    /// `lost_left` and `lost_right` (from 0) never arrive. The counter asks
    /// for the missing ones at the end.
    fn steady_click_step(lost_left: &[usize], lost_right: &[usize]) -> Sim {
        click_step(|sim| {
            for (button, n, lost) in [
                (MouseButton::Left, 20, lost_left),
                (MouseButton::Right, 10, lost_right),
            ] {
                for i in 0..n + lost.len() {
                    if lost.contains(&i) {
                        sim.t += 0.4;
                        sim.at.tick(sim.t);
                    } else {
                        sim.click(button, 80.0, 320.0);
                    }
                }
                sim.t += 0.3;
            }
        })
    }

    #[test]
    fn test_missing_beats_in_the_click_step() {
        // Nothing missing: said, with what so few clicks can prove
        let sim = steady_click_step(&[], &[]);
        let f = finding(&sim, "Clicks recorded");
        assert!(f.detail.contains("No click seems lost"), "{}", f.detail);
        assert!(f.detail.contains("loses only 1 in 20"), "{}", f.detail);
        assert!(!sim.at.step_undecided(Phase::Clicks));
        let left = &sim.at.metrics.buttons[0];
        assert_eq!(left.click_intervals_ms, vec![Some(400.0); 19]);
        assert_eq!(left.rhythm.beat_ms, Some(400.0));

        // One gap is a note that says where
        let sim = steady_click_step(&[7], &[]);
        let f = finding(&sim, "A click may be missing");
        assert_eq!(f.severity, Severity::Info);
        assert!(f.detail.contains("after left click 7:"), "{}", f.detail);
        assert!(f.detail.contains("Run the test again"), "{}", f.detail);
        assert!(!sim.at.step_undecided(Phase::Clicks));
        let recorded = &finding(&sim, "Clicks recorded").detail;
        assert!(!recorded.contains("seems lost"), "{recorded}");

        // Two, on whichever button, leave the step open: the hand could have
        let sim = steady_click_step(&[7], &[4]);
        let f = finding(&sim, "Possible lost clicks");
        assert!(f.undecided && f.severity == Severity::Info);
        assert!(
            f.detail
                .starts_with("2 clicks seem to be missing: after left click 7, right click 4."),
            "{}",
            f.detail
        );
        assert!(sim.at.step_undecided(Phase::Clicks));

        // Cannot tell: how to click, and the old advice
        let sim = click_step(|sim| {
            for i in 0..20 {
                sim.click(MouseButton::Left, 80.0, 100.0 + (i * 37 % 61) as f64 * 10.0);
            }
            for _ in 0..10 {
                sim.click(MouseButton::Right, 80.0, 320.0);
            }
        });
        let detail = &finding(&sim, "Clicks recorded").detail;
        assert!(
            detail.contains("lost cannot be told for the left button (the clicks came too unevenly). Click in a steady beat"),
            "{detail}"
        );
        assert!(detail.contains(COUNT_ALONG), "{detail}");
        assert!(!sim.at.step_undecided(Phase::Clicks));
        assert!(sim.at.findings.iter().all(|f| f.severity == Severity::Info));
        // ... which is also said beside the verdict
        assert_eq!(
            lost_clicks_beside_verdict(sim),
            (
                "lost clicks of the left button (the clicks came too unevenly)".to_string(),
                "0 (left: cannot tell)".to_string()
            )
        );
    }

    /// What the line of things not covered and the table of numbers say about
    /// lost clicks once the run is over.
    fn lost_clicks_beside_verdict(mut sim: Sim) -> (String, String) {
        sim.good_scroll();
        sim.good_lift();
        let r = sim.at.report().expect("report");
        let line = r.not_covered_line();
        let said = line
            .split("click latency, ")
            .nth(1)
            // The wheel was turned, so its free spin follows
            .and_then(|rest| rest.split(", free spinning of the wheel").next())
            .filter(|part| part.starts_with("lost clicks"));
        assert!(line.contains(", free spinning of the wheel"), "{line}");
        (
            said.unwrap_or("nothing").to_string(),
            r.missing_clicks().expect("clicks"),
        )
    }

    #[test]
    fn test_gaps_taken_for_the_hand_are_named() {
        // Two lost in a row, the second click, and slow clicks at the start:
        // "no gap" would not be true
        for (lost, after) in [(&[8, 9][..], "8"), (&[1], "1")] {
            let sim = steady_click_step(lost, &[]);
            let detail = &finding(&sim, "Clicks recorded").detail;
            assert!(
                detail.contains(&format!(
                    "No clear sign of a lost click. The longer gap after left click {after} was taken for yours: if you did not wait there, a click may be lost. In that case, click 60 times"
                )),
                "{detail}"
            );
            assert!(!detail.contains("No click seems lost"), "{detail}");
            assert_eq!(
                lost_clicks_beside_verdict(sim),
                ("nothing".to_string(), "0".to_string())
            );
        }
        let sim = click_step(|sim| {
            for i in 0..30 {
                let button = [MouseButton::Left, MouseButton::Right][i / 20];
                sim.click(button, 80.0, if i < 4 { 620.0 } else { 270.0 });
            }
        });
        assert!(!sim.at.step_undecided(Phase::Clicks));
        let detail = &finding(&sim, "Clicks recorded").detail;
        assert!(
            detail.contains("gaps after left click 1, 2, 3 and 4 were taken for yours"),
            "{detail}"
        );
    }

    #[test]
    fn test_a_gap_on_one_button_does_not_hide_the_other() {
        // One right click missing, and the left ones in no beat
        let sim = click_step(|sim| {
            for i in 0..20 {
                sim.click(MouseButton::Left, 80.0, 100.0 + (i * 37 % 61) as f64 * 10.0);
            }
            for i in 0..11 {
                if i == 3 {
                    sim.t += 0.4;
                } else {
                    sim.click(MouseButton::Right, 80.0, 320.0);
                }
            }
        });
        let f = finding(&sim, "A click may be missing");
        assert!(
            f.detail
                .starts_with("There is one gap in the beat, after right click 3:"),
            "{}",
            f.detail
        );
        let detail = &finding(&sim, "Clicks recorded").detail;
        assert!(
            detail.contains("cannot be told for the left button"),
            "{detail}"
        );
        assert_eq!(lost_clicks_beside_verdict(sim).1, "1 (left: cannot tell)");

        // A left button that loses 4 of 24 and a right one that loses 1 of 11:
        // all of them count
        let sim = steady_click_step(&[4, 9, 14, 18], &[3]);
        let f = finding(&sim, "Possible lost clicks");
        assert!(
            f.detail.starts_with(
                "5 clicks seem to be missing: after left click 4, 8, 12 and 15, right click 3. Each gap there is two of your beats long"
            ),
            "{}",
            f.detail
        );
        assert!(
            f.detail
                .contains("so does pausing after every 4 left clicks or so"),
            "{}",
            f.detail
        );
        assert!(sim.at.step_undecided(Phase::Clicks));

        // A worn right button alone, clicked 14 times
        let sim = steady_click_step(&[], &[2, 5, 8, 11]);
        finding(&sim, "Possible lost clicks");
        assert!(sim.at.step_undecided(Phase::Clicks));
    }

    #[test]
    fn test_a_bounce_outranks_the_missing_beats() {
        // A worn switch that splits a click and loses two: the bounce is the
        // proven part, and the split click still counts as one
        let sim = click_step(|sim| {
            for i in 0..22 {
                if [5, 14].contains(&i) {
                    sim.t += 0.4;
                } else if i == 3 {
                    sim.click(MouseButton::Left, 80.0, 8.0);
                    sim.click(MouseButton::Left, 4.0, 308.0);
                } else {
                    sim.click(MouseButton::Left, 80.0, 320.0);
                }
            }
            for _ in 0..10 {
                sim.click(MouseButton::Right, 80.0, 320.0);
            }
        });
        assert_eq!(sim.at.metrics.bounce_events, 1);
        let lost = finding(&sim, "Possible lost clicks");
        assert!(
            lost.detail.contains("after left click 5 and 13"),
            "{}",
            lost.detail
        );
        let of_clicks = || sim.at.findings.iter().filter(|f| f.phase == Phase::Clicks);
        assert!(of_clicks().any(|f| f.severity == Severity::Warning));
        // Shown in this order, too
        let place = |wanted: &dyn Fn(&Finding) -> bool| of_clicks().position(wanted).unwrap();
        assert!(
            place(&|f| f.severity == Severity::Warning)
                < place(&|f| f.title == "Possible lost clicks")
        );
    }

    #[test]
    fn test_fewer_clicks_than_asked_for_are_questioned() {
        let sim = click_step(|sim| {
            for _ in 0..11 {
                sim.click(MouseButton::Left, 80.0, 300.0);
            }
            for _ in 0..10 {
                sim.click(MouseButton::Right, 80.0, 300.0);
            }
        });
        let f = finding(&sim, "Clicks recorded");
        assert!(
            f.detail
                .contains("asked for 20 left clicks and 11 were registered"),
            "{}",
            f.detail
        );
        assert!(!f.detail.contains("right clicks"), "{}", f.detail);
        // Not followed by the opposite
        assert!(!f.detail.contains("No click seems lost"), "{}", f.detail);
        assert!(
            f.detail
                .contains("No beat is missing between those that arrived"),
            "{}",
            f.detail
        );
        assert!(sim.at.untested.is_empty());

        // The buttons swapped in the system settings: the user clicks what
        // they call left
        let sim = click_step(|sim| {
            for _ in 0..20 {
                sim.click(MouseButton::Right, 80.0, 200.0);
            }
            for _ in 0..3 {
                sim.click(MouseButton::Left, 80.0, 200.0);
            }
        });
        let f = finding(&sim, "Not enough clicks recorded");
        assert!(f.detail.contains("swapped"), "{}", f.detail);
        assert!(!sim.at.untested.is_empty());

        // One right click is no test of it
        let sim = click_step(|sim| {
            for _ in 0..20 {
                sim.click(MouseButton::Left, 80.0, 200.0);
            }
            sim.click(MouseButton::Right, 80.0, 200.0);
        });
        finding(&sim, "Not enough right clicks recorded");
        assert!(!sim.at.untested.is_empty());
    }

    #[test]
    fn test_fast_but_human_clicking_is_not_bounce() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        // 8 clicks per second: 60 ms hold, 65 ms gap -> 125 ms press-to-press
        for _ in 0..20 {
            sim.click(MouseButton::Left, 60.0, 65.0);
        }
        for _ in 0..10 {
            sim.click(MouseButton::Right, 60.0, 65.0);
        }
        sim.idle(0.1);
        assert_eq!(sim.phase(), Some(Phase::Scroll));
        assert_eq!(sim.at.metrics.left_clicks, 20);
        assert_eq!(sim.at.metrics.bounce_events, 0);
        assert_eq!(sim.at.metrics.micro_presses, 0);
    }

    #[test]
    fn test_sticky_and_stuck_buttons() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        for i in 0..19 {
            let hold = if i < 3 { 400.0 } else { 70.0 };
            sim.click(MouseButton::Left, hold, 150.0);
        }
        // Final press never releases
        sim.at
            .feed(sim.t, &MouseEvent::ButtonPress(MouseButton::Left));
        sim.idle(21.0);
        assert_eq!(sim.phase(), Some(Phase::Scroll));
        let f = sim.at.findings_so_far();
        assert!(f
            .iter()
            .any(|f| f.title == "Slow or sticky releases" && f.severity == Severity::Warning));
        assert!(f
            .iter()
            .any(|f| f.title == "Button stuck down" && f.severity == Severity::Critical));
        assert!(f.iter().any(|f| f.title == "No right clicks registered"));
        assert_eq!(sim.at.metrics.sticky_releases, 3);
        assert_eq!(sim.at.metrics.stuck_buttons, 1);
        assert!(finding(&sim, "Button stuck down").detail.contains("left"));
        assert!(finding(&sim, "Slow or sticky releases")
            .detail
            .contains("left 3 of 19"));
    }

    #[test]
    fn test_long_holds_in_line_with_the_others_are_the_hand() {
        let run = |left: f64, right: f64| {
            click_step(|sim| {
                for i in 0..20 {
                    sim.click(MouseButton::Left, left + (i % 4) as f64 * 15.0, 250.0);
                }
                for i in 0..10 {
                    sim.click(MouseButton::Right, right + (i % 4) as f64 * 15.0, 250.0);
                }
            })
        };
        // Both buttons held about 300 ms: how this person clicks
        let sim = run(280.0, 280.0);
        let f = finding(&sim, "Long clicks");
        assert_eq!(f.severity, Severity::Info);
        assert!(f.detail.contains("left 20 of 20") && f.detail.contains("right 10 of 10"));
        assert!(sim.at.untested.is_empty());
        assert_eq!(sim.at.metrics.sticky_releases, 30);
        // Only the right one: the switch or the finger, so no verdict
        let sim = run(90.0, 380.0);
        let f = finding(&sim, "One button held longer than the other");
        assert_eq!(f.severity, Severity::Info);
        assert_eq!(sim.at.untested, [Phase::Clicks]);
    }

    #[test]
    fn test_orphan_release_is_ignored_and_few_clicks_inconclusive() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.at
            .feed(sim.t, &MouseEvent::ButtonRelease(MouseButton::Left));
        sim.click(MouseButton::Left, 60.0, 100.0);
        sim.idle(21.0);
        assert_eq!(sim.at.metrics.left_clicks, 1);
        assert!(sim
            .at
            .findings_so_far()
            .iter()
            .any(|f| f.title == "Not enough clicks recorded"));
    }

    #[test]
    fn test_scroll_reversals_and_one_direction() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        assert_eq!(sim.phase(), Some(Phase::Scroll));
        // Only downward scrolling, with encoder skips every 3rd notch
        for i in 0..15 {
            sim.scroll(-1, 80.0);
            if i % 3 == 0 {
                sim.scroll(1, 10.0); // wrong-direction notch 10 ms later
                sim.scroll(-1, 80.0);
            }
        }
        sim.idle(13.0);
        assert_eq!(sim.phase(), Some(Phase::Lift));
        let f = sim.at.findings_so_far();
        assert!(f
            .iter()
            .any(|f| f.title == "Scroll wheel skipping" && f.severity == Severity::Critical));
        // "up" notches did occur (the skips), so no one-direction warning here
        assert!(sim.at.metrics.scroll_reversals >= 5);
    }

    #[test]
    fn test_one_wrong_way_notch_is_one_skip() {
        // Scrolling down a notch every 40 ms; the encoder bounces and sends
        // one wrong-way notch 2 ms after a real one. The next real notch,
        // 38 ms later, is the hand carrying on, not a second skip.
        let glitches = |n: usize| {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            sim.good_movement();
            sim.good_clicks();
            assert_eq!(sim.phase(), Some(Phase::Scroll));
            for i in 0..12 {
                sim.scroll(-1, if i % 5 == 2 && i / 5 < n { 2.0 } else { 40.0 });
                if i % 5 == 2 && i / 5 < n {
                    sim.scroll(1, 38.0);
                }
            }
            sim.idle(0.5);
            for _ in 0..10 {
                sim.scroll(1, 90.0);
            }
            sim.idle(13.0);
            sim
        };
        let sim = glitches(1);
        assert_eq!(sim.at.metrics.scroll_reversals, 1);
        let f = sim.at.findings_so_far();
        assert!(f
            .iter()
            .any(|f| f.title == "Possible scroll wheel skip" && f.detail.starts_with("1 notch")));
        // Two glitches are two skips: a re-test, as in the Scroll Wheel test
        let sim = glitches(2);
        assert_eq!(sim.at.metrics.scroll_reversals, 2);
        assert!(!sim
            .at
            .findings_so_far()
            .iter()
            .any(|f| f.severity == Severity::Critical));
    }

    /// A run up to the end of the scroll step, given what happens in it.
    fn scroll_step(scroll: impl Fn(&mut Sim)) -> Sim {
        let mut sim = click_step(Sim::good_clicks);
        assert_eq!(sim.phase(), Some(Phase::Scroll));
        scroll(&mut sim);
        while sim.phase() == Some(Phase::Scroll) {
            sim.idle(0.5);
        }
        sim
    }

    #[test]
    fn test_wrong_notches_at_a_slow_pace_ask_for_a_retest() {
        // A notch every 200 ms, three of them read the wrong way round
        let sim = scroll_step(|sim| {
            for i in 0..20 {
                sim.scroll(if i % 6 == 4 { 1 } else { -1 }, 200.0);
            }
            for _ in 0..7 {
                sim.scroll(1, 200.0);
            }
        });
        let m = &sim.at.metrics;
        assert_eq!((m.scroll_reversals, m.scroll_lone_reversals), (0, 3));
        assert_eq!(m.scroll_direction_changes, 7);
        let f = finding(&sim, "Possible scroll wheel skip");
        assert_eq!(f.severity, Severity::Warning);
        assert!(
            f.detail.starts_with("3 notch(es) came alone"),
            "{}",
            f.detail
        );
    }

    #[test]
    fn test_wheel_springing_back_at_each_stop_is_not_a_fault() {
        // Turned a notch at a time: each time the wheel falls back one
        let springing = |times: usize| {
            scroll_step(|sim| {
                for i in 0..24 {
                    let dir = if i < 12 { -1 } else { 1 };
                    if i < times {
                        sim.scroll(dir, 20.0);
                        sim.scroll(-dir, 330.0);
                    } else {
                        sim.scroll(dir, 250.0);
                    }
                }
            })
        };
        let sim = springing(2);
        let m = &sim.at.metrics;
        assert_eq!((m.scroll_reversals, m.scroll_came_back), (0, 2));
        assert!(sim.at.untested.is_empty());
        // Often: a worn encoder looks the same, so the step has no verdict
        let sim = springing(8);
        assert_eq!(sim.at.metrics.scroll_reversals, 0);
        assert_eq!(sim.at.untested, [Phase::Scroll]);
        assert_eq!(
            finding(&sim, "Notches that came back").severity,
            Severity::Info
        );
    }

    #[test]
    fn test_few_notches_are_questioned() {
        let turned = |down: usize, up: usize| {
            scroll_step(|sim| {
                for _ in 0..down {
                    sim.scroll(-1, 80.0);
                }
                sim.idle(0.4);
                for _ in 0..up {
                    sim.scroll(1, 80.0);
                }
            })
        };
        // Half of the notches lost both ways, or turned only half as far
        let sim = turned(6, 7);
        assert!(sim.at.untested.is_empty());
        let f = finding(&sim, "Scroll wheel recorded");
        assert!(f
            .detail
            .starts_with("6 notches down, 7 notches up. You were asked for about 10"));
        // Too few one way to say anything about it
        let sim = turned(12, 3);
        assert_eq!(sim.at.untested, [Phase::Scroll]);
        let f = finding(&sim, "Few notches in one direction");
        assert!(f.detail.starts_with("Only 3 notch(es) up"), "{}", f.detail);
        // Enough: the counts still cannot show lost notches
        let sim = turned(12, 12);
        assert!(finding(&sim, "Scroll wheel recorded")
            .detail
            .contains(LOST_NOTCHES));
    }

    #[test]
    fn test_scroll_dead_direction() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        for _ in 0..12 {
            sim.scroll(-1, 80.0);
        }
        sim.idle(13.0);
        let f = sim.at.findings_so_far();
        let dead = f
            .iter()
            .find(|f| f.title == "Wheel only registered one direction")
            .unwrap();
        assert!(dead.detail.starts_with("12 notches down and none up."));
        assert_eq!(sim.at.metrics.scroll_reversals, 0);
    }

    #[test]
    fn test_scroll_dead_direction_without_raw_input_is_not_named() {
        // Framework input: natural scrolling (the macOS default) swaps up
        // and down, so a dead physical "down" arrives as up notches only
        let mut sim = Sim::new(Config {
            timing_reliable: false,
            ..cfg()
        });
        sim.good_rest();
        sim.good_clicks();
        for _ in 0..12 {
            sim.scroll(1, 80.0);
        }
        sim.idle(13.0);
        let f = sim.at.findings_so_far();
        let dead = f
            .iter()
            .find(|f| f.title == "Wheel only registered one direction")
            .unwrap();
        assert!(dead
            .detail
            .starts_with("12 notches registered one way and none the other."));
        assert!(!dead.detail.contains("none down"), "{}", dead.detail);
    }

    #[test]
    fn test_scroll_multi_notch_deltas_count_each_notch() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        sim.scroll(-3, 100.0);
        sim.scroll(4, 100.0);
        assert_eq!(sim.at.metrics.scroll_down, 3);
        assert_eq!(sim.at.metrics.scroll_up, 4);
    }

    #[test]
    fn test_lift_jumps_flagged() {
        let mut sim = Sim::new(Config {
            dpi: Some(800.0),
            ..cfg()
        });
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        sim.good_scroll();
        assert_eq!(sim.phase(), Some(Phase::Lift));
        for _ in 0..3 {
            // The cursor jumps 100 counts (3.2 mm at 800 DPI) in 10 ms on
            // set-down, starting and stopping at full speed, then the mouse
            // is held still and moved in a circle.
            sim.idle(0.5);
            sim.set_down(&[(8, -6); 10], 1.0);
            sim.idle(1.0);
            sim.move_for(0.3, 1.0);
        }
        sim.idle(10.5);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 3, "{:?}", titles(r));
        assert_eq!(r.metrics.lift_possible_jumps, 0);
        assert_eq!(r.lift_jump_split(), Some((3, 0)));
        assert!((r.metrics.lift_max_jump_counts - 100.0).abs() < 1e-9);
        assert!((r.metrics.lift_max_jump_mm - 3.175).abs() < 1e-9);
        assert!(!r.metrics.lift_dpi_assumed);
        assert!(r
            .findings
            .iter()
            .any(|f| f.title == "Cursor jumps on lift" && f.severity == Severity::Warning));
        assert_eq!(r.verdict, Verdict::Attention);
    }

    #[test]
    fn test_lift_jumps_that_could_be_the_hand_are_inconclusive() {
        // Each set-down shifts the cursor 3.2 mm in a single report: one
        // report cannot show whether the mouse moved faster than a hand
        // moves it, so these are possible jumps - not a warning, and not
        // "healthy" either.
        let mut sim = sim_at_lift(Config {
            dpi: Some(800.0),
            ..cfg()
        });
        for _ in 0..3 {
            sim.idle(0.5);
            sim.at.feed(sim.t, &MouseEvent::Move { dx: 80, dy: -60 });
            sim.idle(1.0);
            sim.move_for(0.3, 1.0);
        }
        sim.idle(10.5);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 3, "{:?}", titles(r));
        assert_eq!(r.metrics.lift_possible_jumps, 3);
        // Not to be read as three confirmed jumps
        assert_eq!(r.lift_jump_split(), Some((0, 3)));
        assert_eq!(r.count(Severity::Warning), 0, "{:?}", titles(r));
        let f = lift_finding(r);
        assert_eq!(
            (f.severity, f.title.as_str()),
            (Severity::Info, "Possible cursor jumps on lift")
        );
        assert!(
            f.detail.contains("3 came in one or two reports"),
            "{}",
            f.detail
        );
        assert_eq!(r.verdict, Verdict::Inconclusive);
        assert_eq!(r.lift_jumps(), Some(3));
    }

    #[test]
    fn test_smooth_hand_nudges_in_the_lift_step_are_not_jumps() {
        // Instead of lifting, the hand nudges the mouse 3 mm three times,
        // speeding it up and slowing it down over 60 ms (1000 Hz, 800 DPI):
        // these were "jumps" when only the distance was judged.
        let mut sim = sim_at_lift(Config {
            dpi: Some(800.0),
            ..cfg()
        });
        let f = |tau: f64| 10.0 * tau.powi(3) - 15.0 * tau.powi(4) + 6.0 * tau.powi(5);
        for _ in 0..3 {
            sim.idle(0.6);
            let (mut carried, mut last) = (0.0, 0.0);
            for ms in 1..=60 {
                let x = 3.0 * f(ms as f64 / 60.0);
                carried += mm_to_counts(x - last, 800.0);
                last = x;
                sim.t += 0.001;
                if carried >= 1.0 {
                    let dx = carried.trunc();
                    carried -= dx;
                    sim.at.feed(
                        sim.t,
                        &MouseEvent::Move {
                            dx: dx as i32,
                            dy: 0,
                        },
                    );
                }
            }
        }
        sim.idle(10.5);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 0, "{:?}", titles(r));
        let f = lift_finding(r);
        assert_eq!(f.title, "No cursor jumps on lift", "{}", f.detail);
        assert!(f
            .detail
            .contains("3 movement(s) that sped up and slowed down smoothly"));
        assert_eq!(r.verdict, Verdict::Healthy, "{:?}", titles(r));
    }

    #[test]
    fn test_lift_jump_spread_over_many_reports_is_flagged() {
        // A set-down jump of 200 counts (6.4 mm at 800 DPI) delivered at
        // 1000 Hz as 10 counts per report. No single report is large.
        let mut sim = sim_at_lift(Config {
            dpi: Some(800.0),
            ..cfg()
        });
        for _ in 0..3 {
            sim.idle(0.6);
            sim.set_down(&[(10, 0); 20], 1.0);
            sim.idle(1.0);
            sim.move_for(0.5, 1.0);
        }
        sim.idle(10.5);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 3, "{:?}", titles(r));
        assert!(r
            .findings
            .iter()
            .any(|f| f.title == "Cursor jumps on lift" && f.severity == Severity::Warning));
    }

    #[test]
    fn test_lift_normal_starts_at_125hz_are_not_jumps() {
        // A 125 Hz mouse: the first report of an ordinary movement after a
        // pause already carries 60 counts. Starting to move is not a jump.
        let mut sim = sim_at_lift(cfg());
        for _ in 0..3 {
            sim.idle(0.6);
            sim.set_down(&[(60, 5); 60], 8.0);
        }
        sim.idle(10.5);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 0, "{:?}", titles(r));
        assert_eq!(r.count(Severity::Warning), 0, "{:?}", titles(r));
        // Only sliding was seen: the finding does not claim lifts were clean
        assert!(lift_finding(r)
            .detail
            .contains("or the mouse was not lifted"));
    }

    /// A run that reaches the lift step with healthy earlier steps.
    fn sim_at_lift(cfg: Config) -> Sim {
        let mut sim = Sim::new(cfg);
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        sim.good_scroll();
        assert_eq!(sim.phase(), Some(Phase::Lift));
        sim
    }

    fn lift_finding(r: &Report) -> &Finding {
        r.findings
            .iter()
            .find(|f| f.phase == Phase::Lift)
            .expect("a lift finding")
    }

    #[test]
    fn test_lift_threshold_uses_configured_dpi() {
        // Three 100-count set-down shifts: 3.2 mm at 800 DPI (jumps), but
        // only 1.6 mm at 1600 DPI (a normal set-down).
        let lifts = |sim: &mut Sim| {
            for _ in 0..3 {
                sim.idle(0.5);
                sim.set_down(&[(20, 0); 5], 1.0);
                sim.idle(1.0);
                sim.move_for(0.3, 1.0);
            }
            sim.idle(10.5);
        };
        let mut sim = sim_at_lift(Config {
            dpi: Some(800.0),
            ..cfg()
        });
        lifts(&mut sim);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 3);
        assert_eq!(lift_finding(r).title, "Cursor jumps on lift");
        assert!(!lift_finding(r).detail.contains("assumed"));

        let mut sim = sim_at_lift(Config {
            dpi: Some(1600.0),
            ..cfg()
        });
        lifts(&mut sim);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 0);
        assert_eq!(r.verdict, Verdict::Healthy, "{:?}", titles(r));
        assert_eq!(lift_finding(r).title, "No cursor jumps on lift");
        assert!(lift_finding(r).detail.contains(
            "; the 3 small lift or set-down movements seen stayed below that. A clean lift moves nothing"
        ));
        assert!(!lift_finding(r).detail.contains("assumed"));
        assert!(!r.metrics.lift_dpi_assumed);
        assert_eq!(r.metrics.lift_dpi, 1600.0);
    }

    #[test]
    fn test_one_trace_of_three_lifts_is_not_called_one_lift() {
        // An MX Master 3S over Bluetooth (a report every 7.5 ms), lifted
        // three times: only one landing moved the cursor at all
        let mut sim = sim_at_lift(cfg());
        for landing in [&[][..], &[(6, 1), (7, 0)], &[]] {
            sim.idle(0.8);
            sim.set_down(landing, 7.5);
            sim.idle(1.0);
            sim.move_for(0.6, 7.5);
        }
        sim.idle(10.5);
        let f = lift_finding(sim.at.report().unwrap());
        assert_eq!(f.title, "No cursor jumps on lift");
        assert!(
            f.detail
                .contains("the one small lift or set-down movement seen stayed below that")
                && f.detail.contains("this is not the number of lifts"),
            "{}",
            f.detail
        );
    }

    #[test]
    fn test_lift_jumps_with_dpi_unknown_are_inconclusive_not_a_warning() {
        // A healthy 3200 DPI mouse at 1000 Hz shifts 0.6 mm (75 counts) on
        // each set-down. Taken for 800 DPI that is 2.4 mm, a "jump"; without
        // the DPI the step cannot tell, so it must not raise a warning.
        let lifts = |sim: &mut Sim| {
            for _ in 0..3 {
                sim.idle(0.8);
                sim.set_down(&[(3, 0); 25], 1.0);
                sim.idle(1.0);
                sim.move_for(0.6, 1.0);
            }
            sim.idle(10.5);
        };
        let mut sim = sim_at_lift(cfg());
        lifts(&mut sim);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 3, "{:?}", titles(r));
        assert_eq!(r.count(Severity::Warning), 0, "{:?}", titles(r));
        let f = lift_finding(r);
        assert_eq!(
            (f.severity, f.title.as_str()),
            (Severity::Info, "Possible cursor jumps on lift")
        );
        assert!(f.detail.contains("DPI was not given"), "{}", f.detail);
        assert_eq!(r.verdict, Verdict::Inconclusive);
        // Inconclusive, but the jumps were seen: not "not tested"
        assert_eq!(r.lift_jumps(), Some(3));

        // With its DPI given, the same motion is a set of clean set-downs.
        let mut sim = sim_at_lift(Config {
            dpi: Some(3200.0),
            ..cfg()
        });
        lifts(&mut sim);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 0, "{:?}", titles(r));
        assert_eq!(lift_finding(r).title, "No cursor jumps on lift");
        assert_eq!(r.verdict, Verdict::Healthy, "{:?}", titles(r));
    }

    #[test]
    fn test_one_lift_jump_is_only_noted() {
        let mut sim = sim_at_lift(cfg());
        sim.idle(0.5);
        sim.set_down(&[(10, 0); 20], 1.0);
        sim.idle(1.0);
        sim.move_for(0.5, 1.0);
        sim.idle(10.5);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 1);
        let f = lift_finding(r);
        assert_eq!(
            (f.severity, f.title.as_str()),
            (Severity::Info, "One cursor jump after a pause")
        );
        assert_eq!(r.verdict, Verdict::Healthy, "{:?}", titles(r));
    }

    #[test]
    fn test_moving_through_the_whole_lift_step_is_not_tested() {
        // Never paused: there was no lift or set-down to check.
        let mut sim = sim_at_lift(cfg());
        sim.move_for(10.5, 1.0);
        sim.idle(0.5);
        let r = sim.at.report().unwrap();
        assert_eq!(lift_finding(r).title, "Lift-off not tested");
        assert_eq!(r.verdict, Verdict::Inconclusive);
    }

    #[test]
    fn test_motion_cut_off_by_the_step_end_is_not_judged() {
        // A 3 mm movement starts 30 ms before the step ends: it may be the
        // start of a slide, so it is not called a jump, but it does show
        // the user paused and then moved.
        let mut sim = sim_at_lift(cfg());
        let remaining = sim.at.status().unwrap().remaining_secs;
        sim.t += remaining - 0.03;
        sim.at.tick(sim.t);
        sim.set_down(&[(20, 0); 5], 1.0);
        sim.idle(0.5);
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 0);
        assert_eq!(lift_finding(r).title, "No cursor jumps on lift");
    }

    #[test]
    fn test_abort_produces_partial_report() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.at.abort();
        assert!(sim.at.is_finished());
        let r = sim.at.report().unwrap();
        assert!(r.aborted);
        assert_eq!(r.phases_completed, vec![Phase::Rest, Phase::Movement]);
        assert_eq!(r.verdict, Verdict::Inconclusive);
        // The steps that never ended are named, not counted as passed
        assert_eq!(r.step_state(Phase::Movement), StepState::Judged);
        assert_eq!(r.step_state(Phase::Clicks), StepState::NotFinished);
        assert!(r.steps_line().starts_with("2 of 5 steps"));
        assert!(r.steps_line().ends_with("(stopped early)"));
        let lines = r.undecided_lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("Not decided: Button clicks, Scroll wheel, "));
        assert!(lines[0].ends_with(" - not finished, the run was stopped."));
        // Aborting twice or feeding after finish is harmless
        sim.at.abort();
        sim.at.feed(sim.t + 1.0, &MouseEvent::Move { dx: 1, dy: 0 });
        assert!(sim.at.is_finished());
    }

    #[test]
    fn test_status_progress_and_detail() {
        let mut sim = Sim::new(cfg());
        let s = sim.at.status().unwrap();
        assert_eq!(s.phase, Phase::Rest);
        assert_eq!(s.index, 0);
        assert_eq!(s.total, 5);
        assert!(s.progress < 0.01);
        // Rest lasts 2 s settle + 5 s
        sim.idle(3.5);
        let s = sim.at.status().unwrap();
        assert!(s.progress > 0.4 && s.progress < 0.6);
        assert!(s.remaining_secs > 3.0 && s.remaining_secs < 4.0);
        sim.idle(3.7);
        sim.move_for(8.0, 1.0);
        let s = sim.at.status().unwrap();
        assert_eq!(s.phase, Phase::Movement);
        assert!(s.detail.contains("Hz"));
        assert!(!s.detail.contains("move faster"));
        // data progress (8/10 s) beats time progress (8/12)
        assert!(s.progress > 0.75, "{}", s.progress);
    }

    #[test]
    fn test_restart_clears_previous_run() {
        let mut sim = Sim::new(cfg());
        sim.t = 2.0;
        sim.at
            .feed(sim.t, &MouseEvent::ButtonPress(MouseButton::Left));
        sim.at.start(100.0);
        assert_eq!(sim.at.metrics.rest_clicks, 0);
        assert!(sim.at.findings_so_far().is_empty());
        assert_eq!(sim.at.current_phase(), Some(Phase::Rest));
    }

    #[test]
    fn test_report_serializes_to_json() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.at.abort();
        let json = serde_json::to_string(sim.at.report().unwrap()).unwrap();
        assert!(json.contains("\"verdict\":\"Inconclusive\""));
        assert!(json.contains("\"phases_completed\":[\"Rest\"]"));
    }

    // ── regression tests for audit findings ────────────────────────────

    #[test]
    fn test_slow_movement_on_healthy_1khz_mouse_is_not_flagged() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        // 300 counts/s: under one count per poll, so reports come every 2-5 ms
        circle_stream(&mut sim, 2.0, 1000.0, 300.0, 0, 0);
        let status = sim.at.status().unwrap();
        assert!(status.detail.contains("move faster"), "{}", status.detail);
        circle_stream(&mut sim, 10.5, 1000.0, 300.0, 0, 0);
        assert_eq!(sim.phase(), Some(Phase::Clicks));
        assert!(sim
            .at
            .findings_so_far()
            .iter()
            .any(|f| f.title == "Not enough fast movement recorded"));
        let f = movement_findings(&sim);
        assert!(
            f.iter().all(|(s, _)| *s == Severity::Info),
            "healthy mouse flagged: {:?}",
            f
        );
        // Either measured correctly or honestly not measured
        assert!(
            matches!(sim.at.metrics.polling_hz, None | Some(990..=1010)),
            "{:?}",
            sim.at.metrics.polling_hz
        );
    }

    #[test]
    fn test_slow_movement_on_healthy_8khz_mouse_is_not_flagged() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        // 4000 counts/s at 8 kHz is half a count per poll
        circle_stream(&mut sim, 12.5, 8000.0, 4000.0, 0, 0);
        assert_eq!(sim.phase(), Some(Phase::Clicks));
        let f = movement_findings(&sim);
        assert!(
            f.iter().all(|(s, _)| *s == Severity::Info),
            "healthy mouse flagged: {:?}",
            f
        );
        assert!(
            matches!(sim.at.metrics.polling_hz, None | Some(7900..=8100)),
            "{:?}",
            sim.at.metrics.polling_hz
        );
    }

    #[test]
    fn test_normal_speed_circles_measure_the_true_rate() {
        for (hz, speed) in [(1000.0, 2500.0), (8000.0, 24000.0), (125.0, 1500.0)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            circle_stream(&mut sim, 12.5, hz, speed, 0, 0);
            assert_eq!(sim.phase(), Some(Phase::Clicks), "{} Hz", hz);
            let f = movement_findings(&sim);
            assert!(
                f.iter().all(|(s, _)| *s == Severity::Info),
                "{} Hz flagged: {:?}",
                hz,
                f
            );
            assert_eq!(
                sim.at.metrics.polling_nominal_hz,
                Some(hz as u32),
                "{:?}",
                f
            );
        }
    }

    #[test]
    fn test_host_timestamp_jitter_is_not_flagged() {
        // Fast movement, every poll carries counts, but the host stamps
        // reports late by up to `jitter` and sometimes hands two over at once.
        for (hz, jitter_ms) in [(1000.0, 0.3), (8000.0, 0.06)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            let t0 = sim.t;
            let mut seed: u32 = 12345;
            for k in 1..=(12.5 * hz) as usize {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let noise = (seed >> 16) as f64 / 65_536.0 * jitter_ms / 1000.0;
                // Every 40th report waits for the next one (batched delivery)
                let late = if k % 40 == 0 { 1.0 / hz } else { 0.0 };
                let t = t0 + k as f64 / hz + noise + late;
                sim.t = sim.t.max(t);
                sim.at.feed(sim.t, &MouseEvent::Move { dx: 5, dy: -3 });
            }
            sim.idle(20.5);
            assert_eq!(sim.phase(), Some(Phase::Scroll), "{} Hz", hz);
            let f = movement_findings(&sim);
            assert!(
                f.iter().all(|(s, _)| *s == Severity::Info),
                "{} Hz flagged: {:?}",
                hz,
                f
            );
            assert_eq!(sim.at.metrics.polling_nominal_hz, Some(hz as u32));
        }
    }

    #[test]
    fn test_dropouts_during_fast_movement_are_flagged() {
        // 1 kHz, fast circles, 6 polls lost every 50 polls
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        circle_stream(&mut sim, 12.5, 1000.0, 5000.0, 50, 6);
        let f = movement_findings(&sim);
        assert!(
            f.iter()
                .any(|(s, t)| *s >= Severity::Warning && t.contains("stutter")),
            "{:?}",
            f
        );
        assert_eq!(sim.at.metrics.polling_hz, Some(1000));

        // 8 kHz, fast circles, 4 ms lost every 50 ms
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        circle_stream(&mut sim, 12.5, 8000.0, 30000.0, 400, 32);
        let f = movement_findings(&sim);
        assert!(
            f.iter()
                .any(|(s, t)| *s >= Severity::Warning && t.contains("stutter")),
            "{:?}",
            f
        );
    }

    #[test]
    fn test_single_bump_during_rest_is_not_a_fault() {
        let mut sim = Sim::new(cfg());
        // The hand leaves the mouse a little late and nudges it once
        sim.idle(2.2);
        for _ in 0..8 {
            sim.at.feed(sim.t, &MouseEvent::Move { dx: 9, dy: -4 });
            sim.t += 0.008;
        }
        sim.idle(6.0);
        assert_eq!(sim.phase(), Some(Phase::Movement));
        let f = sim.at.findings_so_far();
        assert!(
            f.iter().all(|f| f.severity == Severity::Info),
            "{:?}",
            f.iter().map(|f| &f.title).collect::<Vec<_>>()
        );
    }

    fn rest_findings(sim: &Sim) -> Vec<(Severity, String)> {
        sim.at
            .findings_so_far()
            .iter()
            .filter(|f| f.phase == Phase::Rest)
            .map(|f| (f.severity, f.title.clone()))
            .collect()
    }

    #[test]
    fn test_hand_leaving_late_is_not_a_fault() {
        let mut sim = Sim::new(cfg());
        // The hand stays on the mouse until 5 s after Start (3 s past the
        // settle time): small tremor movements, then the lift-off bump.
        sim.t = 2.0;
        while sim.t < 5.0 {
            sim.at.feed(sim.t, &MouseEvent::Move { dx: 1, dy: -1 });
            sim.t += 0.15;
        }
        for _ in 0..6 {
            sim.at.feed(sim.t, &MouseEvent::Move { dx: 12, dy: 7 });
            sim.t += 0.008;
        }
        sim.idle(3.0);
        assert_eq!(sim.phase(), Some(Phase::Movement));
        let f = rest_findings(&sim);
        assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
        assert!(f
            .iter()
            .any(|(_, t)| t == "Movement at the start of the rest step"));
        assert_eq!(sim.at.metrics.rest_motion_seconds, 4);
    }

    #[test]
    fn test_hand_leaving_late_after_a_still_second_is_not_a_fault() {
        // The hand rests on the mouse after Start: nothing in the first
        // second after the settle time, a few single-count tremors, then the
        // hand lifts off at 5.1 s and nothing more.
        for tremor in [1, 3] {
            let mut sim = Sim::new(cfg());
            for t in [3.2, 3.8, 4.3, 4.7] {
                sim.at.feed(t, &MouseEvent::Move { dx: tremor, dy: 0 });
            }
            sim.t = 5.1;
            for _ in 0..6 {
                sim.at.feed(sim.t, &MouseEvent::Move { dx: 12, dy: 7 });
                sim.t += 0.008;
            }
            sim.idle(2.5);
            assert_eq!(sim.phase(), Some(Phase::Movement));
            let f = rest_findings(&sim);
            // Not "at the start": the first second was still
            assert_eq!(
                f,
                vec![(Severity::Info, "Brief movement at rest".to_string())],
                "tremor {}",
                tremor
            );
            let detail = &sim.at.findings_so_far()[0].detail;
            assert!(detail.contains("between 1 and 4 s"), "{}", detail);
        }
    }

    #[test]
    fn test_drift_before_an_early_start_is_still_a_fault() {
        // The sensor drifts all through the step, then the user starts the
        // movement step early: the burst at the end excuses nothing.
        let mut sim = Sim::new(cfg());
        for i in 0..45 {
            sim.at
                .feed(2.05 + 0.1 * i as f64, &MouseEvent::Move { dx: 1, dy: 0 });
        }
        sim.t = 6.8;
        for _ in 0..20 {
            sim.at.feed(sim.t, &MouseEvent::Move { dx: 15, dy: 4 });
            sim.t += 0.008;
        }
        sim.idle(0.5);
        assert_eq!(sim.phase(), Some(Phase::Movement));
        let f = rest_findings(&sim);
        assert!(
            f.contains(&(Severity::Critical, "Sensor moves on its own".to_string())),
            "{:?}",
            f
        );

        // Drift after the hand leaves late is still drift. Without the DPI it
        // could be a pad springing back by 0.02 mm at 45000 DPI.
        for dpi in [Some(800.0), None] {
            let mut sim = Sim::new(Config { dpi, ..cfg() });
            sim.t = 3.0;
            for _ in 0..6 {
                sim.at.feed(sim.t, &MouseEvent::Move { dx: 12, dy: 7 });
                sim.t += 0.008;
            }
            for i in 0..30 {
                sim.at
                    .feed(4.05 + 0.1 * i as f64, &MouseEvent::Move { dx: 1, dy: 1 });
            }
            sim.t = 7.0;
            sim.idle(0.5);
            let f = rest_findings(&sim);
            if dpi.is_some() {
                assert!(f.iter().any(|(s, _)| *s >= Severity::Warning), "{:?}", f);
            } else {
                let open = (Severity::Info, "Possible cursor drift at rest".to_string());
                assert_eq!(f, vec![open]);
            }
        }
    }

    #[test]
    fn test_input_lost_during_a_step_is_not_healthy() {
        // The mouse's link drops for part of the rest step and comes back:
        // the step saw nothing then, which must not read as a still sensor
        let mut sim = Sim::new(cfg());
        sim.idle(3.0);
        for _ in 0..20 {
            sim.at.input_lost();
            sim.idle(0.05);
        }
        sim.idle(4.5);
        assert_eq!(sim.phase(), Some(Phase::Movement));
        sim.good_movement();
        sim.good_clicks();
        sim.good_scroll();
        sim.good_lift();
        let r = sim.at.report().unwrap();
        assert_eq!(r.verdict, Verdict::Inconclusive);
        assert_eq!(r.untested, vec![Phase::Rest]);
        let lost = r
            .findings
            .iter()
            .filter(|f| f.title == INPUT_LOST_TITLE)
            .count();
        assert_eq!(lost, 1);
        // "Perfectly still" is not said of a sensor that was away
        let mut rest = r.findings.iter().filter(|f| f.phase == Phase::Rest);
        assert_eq!(rest.next().unwrap().title, INPUT_LOST_TITLE);
        assert_eq!(rest.next(), None);
        let lines = r.undecided_lines();
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].contains("input from the mouse stopped"),
            "{lines:?}"
        );
        // Not running: nothing to note
        sim.at.input_lost();
        assert_eq!(sim.at.report().unwrap().untested, vec![Phase::Rest]);
    }

    #[test]
    fn test_a_release_lost_with_the_connection_is_not_a_stuck_button() {
        // The link drops while the left button is down, on the first click
        // or after enough good ones, and once more later on
        for good_clicks in [0, 12] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            sim.good_movement();
            assert_eq!(sim.phase(), Some(Phase::Clicks));
            for _ in 0..good_clicks {
                sim.click(MouseButton::Left, 90.0, 200.0);
            }
            for _ in 0..2 {
                sim.at
                    .feed(sim.t, &MouseEvent::ButtonPress(MouseButton::Left));
                sim.idle(0.05);
                sim.at.input_lost();
                sim.idle(0.05);
            }
            while sim.phase() == Some(Phase::Clicks) {
                sim.idle(1.0);
            }
            let f = sim.at.findings_so_far();
            assert!(f.iter().any(|f| f.title == INPUT_LOST_TITLE));
            assert!(
                f.iter().all(|f| f.title != "Button stuck down"),
                "{:?}",
                f.iter().map(|f| &f.title).collect::<Vec<_>>()
            );
            assert_eq!(sim.at.metrics.stuck_buttons, 0);
        }
    }

    #[test]
    fn test_a_moving_mouse_whose_connection_returns_is_no_jump() {
        // Circled without a pause while the link drops out again and again:
        // the mouse did not start or stop in between, it was only not seen
        let mut sim = Sim::new(Config {
            dpi: Some(1600.0),
            ..cfg()
        });
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        sim.good_scroll();
        assert_eq!(sim.phase(), Some(Phase::Lift));
        while sim.phase() == Some(Phase::Lift) {
            for _ in 0..50 {
                sim.at.feed(sim.t, &MouseEvent::Move { dx: 15, dy: 3 });
                sim.t += 0.001;
            }
            for _ in 0..18 {
                sim.at.input_lost();
                sim.idle(0.016);
            }
        }
        let r = sim.at.report().unwrap();
        assert_eq!(r.metrics.lift_jumps, 0);
        assert_eq!(r.untested, vec![Phase::Lift]);
        assert_eq!(r.verdict, Verdict::Inconclusive);
    }

    #[test]
    fn test_a_cursor_jumping_by_itself_is_not_healthy() {
        // 5 mm in 10 ms at 1600 DPI, and nothing in the last second
        let run = |jumps: &[f64]| {
            let mut sim = Sim::new(Config {
                dpi: Some(1600.0),
                ..cfg()
            });
            for at in jumps {
                for ms in 0..10 {
                    sim.at
                        .feed(at + 0.001 * ms as f64, &MouseEvent::Move { dx: 30, dy: 9 });
                }
            }
            sim.t = 7.0;
            sim.idle(0.5);
            sim.good_movement();
            sim.good_clicks();
            sim.good_scroll();
            sim.good_lift();
            sim.at.report().unwrap().clone()
        };
        let r = run(&[2.5, 3.5, 4.5]);
        assert_eq!(r.verdict, Verdict::Faulty);
        assert_eq!(r.findings[0].title, "Cursor jumps by itself at rest");
        let r = run(&[5.5]);
        assert_eq!(r.verdict, Verdict::Inconclusive);
        assert_eq!(r.untested, vec![Phase::Rest]);
        let lines = r.undecided_lines();
        assert!(lines[0].contains("the cursor jumped once"), "{:?}", lines);
    }

    #[test]
    fn test_steady_jitter_is_not_excused_as_a_hand_leaving() {
        // A noisy sensor on an untouched mouse: single counts all through
        // the step, two or three a second, fewer in the last two seconds
        // by chance. Its busiest second is no lift-off: it is no larger
        // than the noise before it.
        let run = |dpi: Option<f64>| {
            let mut sim = Sim::new(Config { dpi, ..cfg() });
            for t in [2.3, 2.7, 3.2, 3.6, 4.1, 4.4, 4.8, 5.5, 6.5] {
                sim.at.feed(t, &MouseEvent::Move { dx: 1, dy: 0 });
            }
            sim.t = 7.0;
            sim.idle(0.5);
            assert_eq!(sim.phase(), Some(Phase::Movement));
            (rest_findings(&sim), sim.at.untested.clone())
        };
        let (f, _) = run(Some(800.0));
        assert_eq!(
            f,
            vec![(
                Severity::Warning,
                "Cursor drifts slowly at rest".to_string()
            )]
        );
        // At an unknown DPI, creep that dies away may also be the mouse pad
        // springing back under a mouse at a very high one: no pass either
        let (f, untested) = run(None);
        assert_eq!(
            f,
            vec![(Severity::Info, "Possible cursor drift at rest".to_string())]
        );
        assert_eq!(untested, vec![Phase::Rest]);
    }

    #[test]
    fn test_nudge_with_slight_sensor_noise_is_not_a_fault() {
        let mut sim = Sim::new(cfg());
        // Single counts of noise in three seconds and one nudge of the desk
        for (t, dx) in [(2.5, 1), (4.5, 30), (4.51, 25), (5.5, 1), (6.5, 1)] {
            sim.at.feed(t, &MouseEvent::Move { dx, dy: 0 });
        }
        sim.t = 6.5;
        sim.idle(1.0);
        assert_eq!(sim.phase(), Some(Phase::Movement));
        let f = rest_findings(&sim);
        assert!(f.iter().all(|(s, _)| *s == Severity::Info), "{:?}", f);
        assert!(f.iter().any(|(_, t)| t == "Brief movement at rest"));
    }

    #[test]
    fn test_stuck_button_reported_even_with_few_clicks() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        for _ in 0..2 {
            sim.click(MouseButton::Left, 70.0, 200.0);
        }
        // The third press never comes back up; further clicks do nothing
        sim.at
            .feed(sim.t, &MouseEvent::ButtonPress(MouseButton::Left));
        sim.idle(21.0);
        sim.good_scroll();
        sim.good_lift();
        let r = sim.at.report().unwrap();
        assert!(
            r.findings
                .iter()
                .any(|f| f.title == "Button stuck down" && f.severity == Severity::Critical),
            "{:?}",
            titles(r)
        );
        assert_eq!(r.verdict, Verdict::Faulty);
    }

    #[test]
    fn test_step_with_a_fault_that_was_cut_short_says_so() {
        // The third left press never ends, the right button works
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        for _ in 0..2 {
            sim.click(MouseButton::Left, 70.0, 200.0);
        }
        sim.at
            .feed(sim.t, &MouseEvent::ButtonPress(MouseButton::Left));
        for _ in 0..5 {
            sim.click(MouseButton::Right, 80.0, 250.0);
        }
        sim.idle(21.0);
        sim.good_scroll();
        sim.good_lift();
        let r = sim.at.report().unwrap();
        assert_eq!(r.verdict, Verdict::Faulty, "{:?}", titles(r));
        let lines = r.undecided_lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("a problem was found, but"), "{lines:?}");
    }

    #[test]
    fn test_dead_right_button_or_wheel_is_never_healthy() {
        // No right clicks at all
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        for _ in 0..20 {
            sim.click(MouseButton::Left, 70.0, 200.0);
        }
        sim.idle(21.0);
        sim.good_scroll();
        sim.good_lift();
        let r = sim.at.report().unwrap();
        assert_eq!(r.verdict, Verdict::Inconclusive, "{:?}", titles(r));
        // The reason stands under the verdict and first among the notes
        let lines = r.undecided_lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with("Not decided: Button clicks - no right"),
            "{lines:?}"
        );
        assert_eq!(r.findings[0].title, "No right clicks registered");
        assert_eq!(r.finding_groups()[0].0, "Not decided");
        assert_eq!(r.step_state(Phase::Clicks), StepState::Undecided);
        assert!(r.steps_line().starts_with("4 of 5 steps"));

        // No scrolling at all
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        sim.idle(12.5);
        sim.good_lift();
        let r = sim.at.report().unwrap();
        assert_eq!(r.verdict, Verdict::Inconclusive, "{:?}", titles(r));
    }

    #[test]
    fn test_silent_device_is_one_finding_not_dead_parts() {
        let silent = |timing_reliable: bool, touch_at_rest: bool| {
            let mut sim = Sim::new(Config {
                timing_reliable,
                ..cfg()
            });
            if touch_at_rest {
                sim.t = 0.5;
                sim.at.feed(sim.t, &MouseEvent::Move { dx: 9, dy: 4 });
            }
            sim.idle(120.0);
            assert!(sim.at.is_finished());
            sim.at.report().unwrap().clone()
        };
        let r = silent(true, false);
        assert_eq!(r.verdict, Verdict::Inconclusive);
        assert_eq!(titles(&r), ["No input received"]);
        assert_eq!(r.untested, r.phases);
        assert_eq!(r.finding_steps(&r.findings[0]), "every step");
        assert!(r.steps_line().starts_with("0 of 5 steps"));
        let lines = r.undecided_lines();
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with("Not decided: every step - nothing was received from this device"),
            "{lines:?}"
        );

        // It did send something before falling silent: the rest step counts
        let r = silent(true, true);
        assert_eq!(r.count(Severity::Info), 2, "{:?}", titles(&r));
        assert_eq!(r.step_state(Phase::Rest), StepState::Judged);
        assert_eq!(r.untested.len(), 4);
        assert!(!titles(&r).iter().any(|t| t.contains("clicks")));

        // Without raw input the reason is another one
        let r = silent(false, false);
        assert_eq!(titles(&r), ["No input received", "Timing checks skipped"]);
        assert!(r.findings[0].detail.contains("outside this window"));
    }

    #[test]
    fn test_clicks_without_any_movement_point_at_the_sensor() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.idle(12.5);
        sim.good_clicks();
        sim.good_scroll();
        sim.idle(10.5);
        let r = sim.at.report().unwrap();
        assert_eq!(r.verdict, Verdict::Inconclusive);
        assert_eq!(r.untested, vec![Phase::Movement, Phase::Lift]);
        assert_eq!(r.findings[0].title, "No movement received");
        assert_eq!(r.undecided_lines().len(), 1, "{:?}", r.undecided_lines());
        assert!(!titles(r).contains(&"Not enough fast movement recorded"));
        assert!(!titles(r).contains(&"Lift-off not tested"));
    }

    #[test]
    fn test_skipped_lift_or_aborted_run_is_not_healthy() {
        // Lift step without a single pause-then-move
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        sim.good_scroll();
        sim.idle(10.5);
        let r = sim.at.report().unwrap();
        assert!(titles(r).contains(&"Lift-off not tested"));
        assert_eq!(r.verdict, Verdict::Inconclusive);

        // Stopped during the scroll step: scroll and lift never ran
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        sim.at.abort();
        let r = sim.at.report().unwrap();
        assert!(r.aborted);
        assert_eq!(r.verdict, Verdict::Inconclusive);
    }

    #[test]
    fn test_one_scroll_direction_is_untested_not_a_fault() {
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        for _ in 0..12 {
            sim.scroll(-1, 80.0);
        }
        sim.idle(13.0);
        sim.good_lift();
        let r = sim.at.report().unwrap();
        assert_eq!(r.count(Severity::Warning), 0, "{:?}", titles(r));
        assert_eq!(r.verdict, Verdict::Inconclusive, "{:?}", titles(r));
    }

    #[test]
    fn test_bounce_severity_depends_on_count_not_sample_size() {
        // One isolated bounce in a short run: a warning, not a fault
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        for i in 0..8 {
            sim.click(MouseButton::Left, 70.0, 200.0);
            if i == 3 {
                sim.t -= 0.192;
                sim.click(MouseButton::Left, 30.0, 200.0);
            }
        }
        sim.idle(21.0);
        let f = sim.at.findings_so_far();
        assert_eq!(sim.at.metrics.bounce_events, 1);
        assert!(
            !f.iter().any(|f| f.severity == Severity::Critical),
            "{:?}",
            f.iter().map(|f| &f.title).collect::<Vec<_>>()
        );
        assert!(f
            .iter()
            .any(|f| f.title == "Possible switch bounce" && f.severity == Severity::Warning));

        // In a long run two bounces still only ask for a re-test, and
        // three are a failing switch, as in the Double-Click test
        for (bounced_at, fault) in [(vec![10, 30], false), (vec![5, 20, 35], true)] {
            let mut sim = Sim::new(cfg());
            sim.good_rest();
            sim.good_movement();
            for i in 0..40 {
                sim.click(MouseButton::Left, 70.0, 150.0);
                if bounced_at.contains(&i) {
                    sim.t -= 0.142;
                    sim.click(MouseButton::Left, 30.0, 150.0);
                }
            }
            for _ in 0..10 {
                sim.click(MouseButton::Right, 80.0, 200.0);
            }
            let f = sim.at.findings_so_far();
            assert_eq!(sim.at.metrics.bounce_events, bounced_at.len());
            let severity = if fault {
                Severity::Critical
            } else {
                Severity::Warning
            };
            let title = if fault {
                "Switch bounce (accidental double clicks)"
            } else {
                "Possible switch bounce"
            };
            assert!(
                f.iter().any(|f| f.title == title && f.severity == severity),
                "{:?}",
                f.iter().map(|f| &f.title).collect::<Vec<_>>()
            );
        }
        assert_eq!(bounce_verdict(0), BounceVerdict::None);
        assert_eq!(bounce_verdict(2), BounceVerdict::Possible);
        assert_eq!(bounce_verdict(CONFIRMED_BOUNCES), BounceVerdict::Failing);
    }

    #[test]
    fn test_unmeasured_checks_have_no_numbers() {
        // Framework input: the timing checks were not run
        let mut sim = Sim::new(Config {
            timing_reliable: false,
            ..cfg()
        });
        sim.good_rest();
        sim.good_clicks();
        sim.good_scroll();
        let r = sim.at.report().unwrap();
        assert_eq!(r.verdict, Verdict::Healthy);
        assert_eq!(r.stutter_rate_percent(), None);
        assert_eq!(r.bounce_events(), None);
        assert_eq!(r.micro_presses(), None);
        assert_eq!(r.movement_freezes(), None);
        assert_eq!(r.scroll_reversals(), None);
        assert_eq!(r.lift_jumps(), None);
        assert_eq!(r.rest_unit(), "pointer units");

        // Raw input, but too little fast movement and no lift
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.move_for(0.05, 1.0);
        sim.idle(12.5);
        sim.good_clicks();
        sim.good_scroll();
        sim.idle(10.5);
        let r = sim.at.report().unwrap();
        assert_eq!(r.stutter_rate_percent(), None);
        assert_eq!(r.movement_freezes(), Some(0));
        assert_eq!(r.lift_jumps(), None);
        assert_eq!(r.bounce_events(), Some(0));
        assert_eq!(r.micro_presses(), Some(0));
        assert_eq!(r.scroll_reversals(), Some(0));
        assert_eq!(r.rest_unit(), "counts");

        // A full healthy run has every number
        let mut sim = Sim::new(cfg());
        sim.good_rest();
        sim.good_movement();
        sim.good_clicks();
        sim.good_scroll();
        sim.good_lift();
        let r = sim.at.report().unwrap();
        assert_eq!(r.stutter_rate_percent(), Some(0.0));
        assert_eq!(r.lift_jumps(), Some(0));
    }

    #[test]
    fn test_framework_input_skips_timing_and_count_checks() {
        let mut sim = Sim::new(Config {
            timing_reliable: false,
            ..cfg()
        });
        assert_eq!(
            sim.at.phases(),
            &[Phase::Rest, Phase::Clicks, Phase::Scroll]
        );
        sim.good_rest();
        assert_eq!(sim.phase(), Some(Phase::Clicks));
        // Frame-quantised: press and release of a quick click share a frame
        for _ in 0..20 {
            sim.click(MouseButton::Left, 0.0, 200.0);
        }
        for _ in 0..10 {
            sim.click(MouseButton::Right, 0.0, 16.0);
        }
        assert_eq!(sim.phase(), Some(Phase::Scroll));
        // Smooth scrolling turned into whole notches; two land in one frame
        for _ in 0..10 {
            sim.scroll(-1, 0.0);
            sim.scroll(-1, 16.0);
        }
        sim.scroll(1, 16.0);
        for _ in 0..10 {
            sim.scroll(1, 90.0);
        }
        assert!(sim.at.is_finished());
        let r = sim.at.report().unwrap();
        assert!(
            r.findings.iter().all(|f| f.severity == Severity::Info),
            "{:?}",
            titles(r)
        );
        assert_eq!(r.verdict, Verdict::Healthy, "{:?}", titles(r));
        assert!(!r.timing_reliable);
        // Half of the checks were not made: that is not called healthy
        assert!(r.is_limited());
        assert_eq!(r.headline(), "No fault found (limited check)");
    }

    #[test]
    fn test_raw_input_advice_fits_the_system() {
        for os in ["linux", "windows"] {
            assert!(raw_input_advice(os).contains("Measure on the Dashboard"));
        }
        // macOS has no other input to choose
        let advice = raw_input_advice("macos");
        assert!(!advice.contains("Dashboard"), "{advice}");
        assert!(advice.contains("Linux or Windows"), "{advice}");
    }

    #[test]
    fn test_short_reason_keeps_whole_sentences() {
        let short = |detail: &str| {
            short_reason(&Finding {
                severity: Severity::Info,
                phase: Phase::Clicks,
                title: "Too few clicks".to_string(),
                detail: detail.to_string(),
                undecided: true,
            })
        };
        assert_eq!(
            short("Only 1.5 s seen. Try again."),
            "only 1.5 s seen. Try again."
        );
        // Later sentences are dropped, a long first one gives way to the title
        let long = format!("Only 2 clicks. {} end.", "word ".repeat(40));
        assert_eq!(short(&long), "only 2 clicks.");
        let long = format!("Only {} end.", "word ".repeat(40));
        assert_eq!(short(&long), "too few clicks (see below).");
        assert_eq!(uncapitalised("DPI unknown"), "DPI unknown");
    }
}
