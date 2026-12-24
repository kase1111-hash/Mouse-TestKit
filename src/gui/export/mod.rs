//! Test results export module
//!
//! Provides data structures and serialization for exporting test results
//! to JSON and CSV formats. Each test type has a corresponding export struct
//! containing all relevant metrics and raw data.

use chrono::{DateTime, Local};
use mouse_testkit::analysis::clicks::Rhythm;
use mouse_testkit::analysis::diagnostics::Report as AutoDiagnosticsReport;
use mouse_testkit::device::DeviceInfo;
use serde::Serialize;

/// The kinds of file the results can be saved as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Json,
    Csv,
}

impl ExportFormat {
    pub fn name(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::Csv => "CSV",
        }
    }
}

/// Complete export of all test results.
///
/// Contains optional results from each test type. Tests that haven't been
/// run will have `None` values. Can be serialized to JSON or CSV format.
#[derive(Serialize)]
pub struct TestResultsExport {
    pub export_info: ExportInfo,
    pub polling_rate: Option<PollingRateExport>,
    pub stutter: Option<StutterExport>,
    pub click_response: Option<ClickResponseExport>,
    pub click_sticky: Option<ClickStickyExport>,
    pub liftoff: Option<LiftOffExport>,
    pub jitter: Option<JitterExport>,
    pub double_click: Option<DoubleClickExport>,
    pub dpi: Option<DpiExport>,
    pub acceleration: Option<AccelerationExport>,
    pub angle_snap: Option<AngleSnapExport>,
    pub scroll: Option<ScrollExport>,
    /// Report from the automated diagnostics run, if one was completed.
    pub auto_diagnostics: Option<AutoDiagnosticsExport>,
    /// When and on which mouse each result above was measured.
    pub test_runs: Vec<TestRun>,
    /// Tests that were run but gave no result, and why.
    pub tests_without_result: Vec<TestWithoutResult>,
    /// Tests (named as in the CSV) whose results come from a run during
    /// which the system dropped some of the mouse's reports, because the
    /// computer did not read them in time. Nothing was timed across them,
    /// but clicks or movement in them are missing: re-run to confirm.
    pub reports_lost: Vec<String>,
}

/// Metadata about the export including app version and timestamp.
#[derive(Serialize)]
pub struct ExportInfo {
    pub app_name: String,
    pub app_version: String,
    pub export_time: String,
    pub platform: String,
    pub arch: String,
    /// Every mouse the results were measured on. Model and connection only:
    /// people pass exports on, so nothing in them identifies their unit.
    pub devices: Vec<DeviceInfo>,
    /// Said when that is more than one.
    pub note: Option<String>,
    /// Tests (named as in the CSV) that were not run, or whose results were
    /// cleared. See also `tests_without_result`.
    pub tests_not_run: Vec<String>,
}

/// When and on which mouse a test's results were measured.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TestRun {
    /// Named as in the CSV.
    pub test: String,
    /// When the (last) run started, local time.
    pub started: String,
    /// The mouse of the last run comes last. More than one when a page that
    /// collects samples (DPI, Jitter) was used with several mice since it was
    /// cleared, also if all samples of one were set aside.
    pub devices: Vec<DeviceInfo>,
}

/// A test whose last run gave nothing to judge.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TestWithoutResult {
    #[serde(flatten)]
    pub run: TestRun,
    /// What its page says about it, or a few words.
    pub reason: String,
}

/// The Auto Diagnostics report with the lines its page shows around it.
#[derive(Serialize)]
pub struct AutoDiagnosticsExport {
    /// The verdict in words. Unlike `verdict` it tells a run without the
    /// timing checks from a full one.
    pub verdict_label: String,
    /// What this check-up does not test.
    pub not_covered: String,
    #[serde(flatten)]
    pub report: AutoDiagnosticsReport,
}

impl From<AutoDiagnosticsReport> for AutoDiagnosticsExport {
    fn from(report: AutoDiagnosticsReport) -> Self {
        Self {
            verdict_label: report.headline().to_string(),
            not_covered: report.not_covered_line(),
            report,
        }
    }
}

impl ExportInfo {
    pub fn new() -> Self {
        let now: DateTime<Local> = Local::now();
        Self {
            app_name: "Mouse TRAP".to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            export_time: now.format("%Y-%m-%d %H:%M:%S").to_string(),
            platform: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            devices: Vec::new(),
            note: None,
            tests_not_run: Vec::new(),
        }
    }

    /// Name the devices the tests measured.
    pub fn set_devices(&mut self, devices: Vec<DeviceInfo>) {
        self.note = (devices.len() > 1).then(|| {
            let mut note = format!(
                "The tests measured {} different devices: compare results only where the test names the same one.",
                devices.len()
            );
            let repeated = |(i, device): (usize, &DeviceInfo)| devices[..i].contains(device);
            if devices.iter().enumerate().any(repeated) {
                note.push_str(" Devices with the same name are two units of one model, or one that was moved to another port.");
            }
            note
        });
        self.devices = devices;
    }
}

/// Polling rate test results with statistics and history.
#[derive(Serialize)]
pub struct PollingRateExport {
    pub current_hz: u32,
    pub min_hz: u32,
    pub max_hz: u32,
    pub avg_hz: f64,
    pub samples: u32,
    /// Reports arrived several at a time (Bluetooth connection events): the
    /// rates are deliveries per second.
    pub batched_delivery: bool,
    /// Reports that really arrived per second of fast movement; the rates
    /// above are the typical spacing and hide polls that brought nothing.
    /// Missing when the reports held too few counts to tell.
    pub delivered_hz: Option<f64>,
    /// Fewer arrive because the mouse makes its reports on its own, slower
    /// clock, not because any are lost.
    pub own_pace: bool,
    /// The two rates, the lower one first, when the report rate changed
    /// during the run.
    pub changed_between_hz: Option<[u32; 2]>,
    pub history: Vec<f64>,
}

/// Stutter detection results with timing deltas and stutter events.
#[derive(Serialize)]
pub struct StutterExport {
    /// The panel's rating, e.g. "Inconclusive" when too little fast
    /// movement was judged for the counts below to mean anything.
    pub rating: String,
    /// Stutters of 0.1-1 s while the mouse kept moving (link dropouts)...
    pub freezes: usize,
    /// ... of which this many lost the movement instead of catching up.
    pub freezes_movement_lost: usize,
    /// Gaps of 0.1-1 s that were a freeze or a hard stop of the hand.
    pub abrupt_stops: usize,
    /// All gaps of 0.1-1 s, the hand's own stops included, and the longest.
    pub gaps: usize,
    pub longest_gap_ms: f64,
    /// Percent of the judged time spent waiting for late reports, freezes
    /// left out.
    pub lost_time_percent: f64,
    /// Reports arrived several at a time (Bluetooth connection events): the
    /// intervals and rate are per delivery.
    pub batched_delivery: bool,
    /// Fast reports were pinned at this many counts, the limit of the
    /// mouse's report format: movement lost at high speed.
    pub clipped_at_counts: Option<i32>,
    pub total_stutter_count: usize,
    pub total_samples: usize,
    pub avg_delta_ms: f64,
    pub min_delta_ms: f64,
    pub max_delta_ms: f64,
    pub polling_rate_hz: f64,
    /// Reports that really arrived per second of fast movement (see
    /// [`PollingRateExport::delivered_hz`]).
    pub delivered_hz: Option<f64>,
    /// As in [`PollingRateExport::changed_between_hz`].
    pub changed_between_hz: Option<[u32; 2]>,
    pub threshold_multiplier: f64,
    pub stutter_rate_percent: f64,
    pub deltas: Vec<f64>,
}

/// Click response test results for every button clicked.
#[derive(Serialize)]
pub struct ClickResponseExport {
    /// Where press and release times came from: "device" (raw input, each
    /// report's own time) or "display frame" (about 16 ms steps; very short
    /// presses read as 0 ms and min_hold_ms is not a measurement).
    pub hold_timing: String,
    pub left: ClickButtonExport,
    pub right: ClickButtonExport,
    /// Any other button that was clicked.
    pub others: Vec<ClickButtonExport>,
}

/// Click metrics for a single button (CPS, hold times).
#[derive(Serialize)]
pub struct ClickButtonExport {
    /// "left", "right", "middle", "side", ...
    pub button: String,
    /// Clicks, one that arrived as two presses counted once.
    pub click_count: usize,
    /// The extra presses of those (see the double-click test).
    pub bounces: usize,
    /// Clicks in the last second of the run (0 when the run was stopped
    /// after a pause)...
    pub cps: f64,
    /// ... the most in any one second...
    pub best_cps: Option<f64>,
    /// ... and per second from the first click to the last. `null` with
    /// fewer than two clicks.
    pub avg_cps: Option<f64>,
    pub avg_hold_ms: f64,
    pub min_hold_ms: f64,
    pub max_hold_ms: f64,
    pub hold_times: Vec<f64>,
    /// The time from each click to the next (ms, rounded to 0.1): the first is
    /// from click 1 to click 2. `null` where something in between was not
    /// recorded (lost input, a click outside the test area).
    pub click_intervals_ms: Vec<Option<f64>>,
    /// What those say about lost clicks, in one line as on the page...
    pub lost_clicks: String,
    /// ... and the numbers behind it.
    pub rhythm: Rhythm,
}

/// Click stickiness test results (buttons failing to release properly).
#[derive(Serialize)]
pub struct ClickStickyExport {
    /// A click held longer than this (ms) is a long hold.
    pub long_hold_threshold_ms: f64,
    pub left: StickyButtonExport,
    pub right: StickyButtonExport,
    /// Any other button that was clicked.
    pub others: Vec<StickyButtonExport>,
}

/// Stickiness metrics for a single button.
#[derive(Serialize)]
pub struct StickyButtonExport {
    /// "left", "right", "middle", "side", ...
    pub button: String,
    pub click_count: usize,
    /// Same as `long_hold_count`, under its older name.
    pub sticky_count: usize,
    /// Clicks held longer than `long_hold_threshold_ms`. Not a count of
    /// faults: one alone is usually the hand; `verdict` says what they mean.
    pub long_hold_count: usize,
    /// How long (ms) the button had been down when the user clicked Stop,
    /// if longer than any click: held on purpose, or stuck.
    pub held_at_stop_ms: Option<f64>,
    /// What the panel concluded for this button.
    pub verdict: String,
    pub avg_hold_ms: f64,
    pub max_hold_ms: f64,
    pub hold_times: Vec<f64>,
}

/// Lift-off jump test results (cursor jump when lifting the mouse or
/// setting it down), judged by `analysis::liftoff`.
#[derive(Serialize)]
pub struct LiftOffExport {
    /// Jumps no hand could make ("Jumps Detected" on the page).
    pub jump_count: usize,
    /// Jump-sized movements that could also have been the hand, such as a
    /// mouse landing while still sliding ("+N possible" on the page): set
    /// the mouse straight down and repeat.
    pub possible_jumps: usize,
    /// Jump-sized movements the hand made (smooth nudges), not judged.
    pub hand_movements_ignored: usize,
    /// Average of the jumps and possible jumps in raw sensor counts (the
    /// name is kept for existing readers of the export; these were never
    /// screen pixels).
    pub avg_distance_px: f64,
    /// Largest of them in raw sensor counts (see `avg_distance_px`).
    pub max_distance_px: f64,
    /// Each jump, then each possible jump, in raw sensor counts.
    pub jump_distances: Vec<f64>,
    /// The same in mm, converted with `dpi`.
    pub jump_distances_mm: Vec<f64>,
    pub max_distance_mm: f64,
    /// SPACE presses: lifts the user reported making.
    pub lifts_recorded: usize,
    /// Sliding movements, which are not judged.
    pub slides_ignored: usize,
    /// DPI used to convert counts to mm...
    pub dpi: f64,
    /// ... and whether it was assumed (the user had not confirmed it).
    pub dpi_assumed: bool,
    pub jump_threshold_mm: f64,
    /// "Cursor jumps on lift", "Possible jumps - DPI not set" (jumps at an
    /// assumed DPI), "One jump - repeat the test", "Possible jumps - repeat
    /// the test", "Inconclusive - too few lifts", "Inconclusive - the cursor
    /// moved during the lifts" or "No jumps".
    pub verdict: String,
}

/// Jitter test results (sensor noise when mouse is stationary).
#[derive(Serialize)]
pub struct JitterExport {
    /// The mouse of the last sample. The rating and the numbers up to it are
    /// from its samples only...
    pub device: String,
    /// ... which are this many (`in_rating` in `samples`).
    pub rated_sample_count: usize,
    /// Number of `samples`, of whatever mouse.
    pub sample_count: usize,
    pub avg_events: f64,
    /// Unit of every distance here: "counts" (raw sensor counts at the
    /// mouse's current DPI) or "points" (window-system pointer movement after
    /// OS acceleration, when raw input was unavailable). Each of `samples`
    /// names its own.
    pub distance_unit: String,
    /// Average total movement per sample, in `distance_unit` (the `_px`
    /// name is kept for existing readers; it is not pixels).
    pub avg_distance_px: f64,
    /// Largest single report, in `distance_unit` (`_px` as above).
    pub max_jitter_px: f64,
    /// Furthest the cursor got from where it was in any of them, in
    /// `distance_unit` (`avg_distance_px` is the length of its path, which
    /// flicker on the spot inflates)...
    pub max_reach: f64,
    /// ... and in mm, when the DPI was known.
    pub max_reach_mm: Option<f64>,
    /// DPI of the sample that `rating` is taken from (see
    /// `JitterSampleExport::dpi`).
    pub dpi: Option<f64>,
    /// "Excellent", "Good", "Moderate", "High Jitter", "Slow drift", "Drift"
    /// (a steady creep one way), "Possible jitter - DPI not set" or
    /// "Possible drift - DPI not set"; "Not rated (no raw input)" for points;
    /// "Disturbed" when the DPI, given afterwards, showed every sample to be
    /// the hand's movement.
    pub rating: String,
    /// Samples (of any mouse) not used because the mouse was touched or
    /// bumped, some of its reports were lost, or it dropped out.
    pub samples_set_aside: usize,
    pub samples: Vec<JitterSampleExport>,
}

/// Individual jitter sample measurement.
#[derive(Serialize)]
pub struct JitterSampleExport {
    /// The mouse it was taken with. A second unit of a model, or the same
    /// mouse in another port, is called "... #2".
    pub device: String,
    /// Whether the rating counts it: those of the last mouse do, unless the
    /// DPI, given afterwards, showed it to be the hand's movement.
    pub in_rating: bool,
    /// See `JitterExport::distance_unit`.
    pub distance_unit: String,
    /// DPI it was rated at: the one given when it was taken, or else the
    /// first one given afterwards. None when there was none (800 was then
    /// assumed).
    pub dpi: Option<f64>,
    pub events: usize,
    pub total_distance: f64,
    pub max_single: f64,
    /// Furthest the cursor got from where it was.
    pub reach: f64,
    /// Net speed of a steady creep one way (`distance_unit` a minute), None
    /// when there was none.
    pub drift_per_minute: Option<f64>,
    /// This sample's rating (see `JitterExport::rating`).
    pub rating: String,
}

/// Double-click test results (detecting switch issues).
#[derive(Serialize)]
pub struct DoubleClickExport {
    /// The panel's rating: "Switch Issue", "Possible Issue", "Good", "Switch
    /// not judged" (no raw input) or "Inconclusive: ...".
    pub verdict: String,
    /// Presses of all buttons, accidental ones included.
    pub total_clicks: usize,
    /// Presses up to 500 ms after the previous one of the same button that
    /// were not accidental: ordinary quick clicking, not a fault.
    pub double_click_count: u32,
    pub accidental_double_clicks: u32,
    /// False without raw input: frame-timed presses cannot show bounce, so
    /// `accidental_double_clicks` was not counted.
    pub bounce_measured: bool,
    pub avg_interval_ms: f64,
    pub min_interval_ms: f64,
    pub max_interval_ms: f64,
    pub threshold_ms: f64,
    pub consistency_percent: f64,
    /// Time between presses of the same button (ms).
    pub intervals: Vec<f64>,
    /// The result of each button that was clicked.
    pub buttons: Vec<DoubleClickButtonExport>,
}

/// Double-click results of one button.
#[derive(Debug, Clone, Serialize)]
pub struct DoubleClickButtonExport {
    /// "left", "right", "middle", "side", ...
    pub button: String,
    /// Clicks, one that arrived as two presses counted once.
    pub clicks: usize,
    pub accidental_double_clicks: usize,
    /// Share of the clicks that arrived as two or more presses.
    pub bounced_clicks_percent: f64,
    /// Whether there were enough clicks for "none accidental" to mean
    /// anything.
    pub enough_clicks: bool,
}

/// DPI accuracy test results.
#[derive(Serialize)]
pub struct DpiExport {
    /// The mouse of the last sample, which the target, median and verdict
    /// are about.
    pub device: String,
    /// The DPI the last samples were compared with, whatever the setting is
    /// now...
    pub target_dpi: u32,
    /// ... and whether the user never said that the mouse is set to it (one
    /// taken over from a measurement does not say so either).
    pub target_assumed: bool,
    pub samples: Vec<DpiSampleExport>,
    /// Mean accuracy score of the samples behind `median_dpi`. The scores
    /// ignore the direction of the deviation: see
    /// `median_deviation_percent` for that.
    pub avg_accuracy_percent: f32,
    /// Median of the samples taken with the last mouse, target DPI and
    /// distance (the mean of two), how far it is off the target (positive:
    /// too many counts), and the number of those samples.
    pub median_dpi: f64,
    pub median_deviation_percent: f64,
    pub median_sample_count: usize,
    /// False when they differ by more than placing the mouse explains.
    pub samples_agree: bool,
    /// The panel's rating of the median, in the words of the samples'
    /// ratings, or "Samples disagree". "Not judged": the target was only
    /// assumed.
    pub verdict: String,
}

/// Individual DPI measurement sample.
#[derive(Serialize)]
pub struct DpiSampleExport {
    /// The mouse it was taken with (see `JitterSampleExport::device`).
    pub device: String,
    /// Whether `median_dpi` and the verdict count it.
    pub in_median: bool,
    pub target_dpi: u32,
    pub target_assumed: bool,
    pub measured_dpi: f32,
    /// 100 is exact; 10% too high and 10% too low both read 90.
    pub accuracy_percent: f32,
    /// The panel's rating; "Check setup" means the sample is too far off to
    /// be the sensor or fits another common DPI stage better (a wrong stage
    /// or distance, a missed mark). "Too short to judge" and "Too close to
    /// call": placing the mouse by hand explains the deviation.
    pub rating: String,
    pub distance_mm: f64,
    /// Deviation from the target; positive: too many counts.
    pub deviation_percent: f64,
    /// Error from placing the mouse 1 mm off at each mark.
    pub placement_error_percent: f64,
}

/// Acceleration detection results.
#[derive(Serialize)]
pub struct AccelerationExport {
    /// The panel's verdict: "acceleration", "no acceleration", "fast passes
    /// lose counts" (the sensor losing tracking, not acceleration) or
    /// "inconclusive".
    pub verdict: String,
    /// What was measured: raw sensor counts, which cannot show OS pointer
    /// acceleration, or the on-screen pointer, which includes it.
    pub input: String,
    /// True only when fast passes produced more counts (the verdict is
    /// "acceleration").
    pub has_acceleration: bool,
    /// False when the slow and fast passes were too similar in speed, or
    /// differed by less than a hand can.
    pub conclusive: bool,
    /// Median counts of fast passes divided by median counts of slow passes.
    pub accel_factor: f64,
    /// Median speed of fast passes divided by median speed of slow passes.
    pub speed_ratio: f64,
    /// From the number of passes and the speed contrast only; see
    /// `passes_differ_percent` for how even they were.
    pub confidence_percent: f32,
    pub slow_sample_count: usize,
    pub fast_sample_count: usize,
    /// Largest difference in counts between two passes of the same speed
    /// group, in percent of the group's median.
    pub passes_differ_percent: f64,
    /// Movements left out: small ones between two passes, and passes that
    /// went there and back without a pause. A correction at the mark is part
    /// of its pass.
    pub left_out_count: usize,
    /// The largest count a report of this mouse can hold, when its reports
    /// ran into that limit during the run.
    pub clipped_at_counts: Option<i32>,
}

/// Angle snapping detection results (prediction/smoothing enabled).
#[derive(Serialize)]
pub struct AngleSnapExport {
    pub has_snapping: bool,
    /// False when the lines could not show whether snapping is on.
    pub conclusive: bool,
    /// Share of the near-axis strokes that were straightened onto the axis.
    pub snap_strength_percent: f64,
    pub dominant_angles: Vec<f64>,
    pub stroke_count: usize,
    pub near_axis_stroke_count: usize,
    pub snapped_stroke_count: usize,
    /// The panel's verdict in words, with the reason when inconclusive.
    pub verdict: String,
    /// Strokes tilted little enough for snapping to act on.
    pub usable_stroke_count: usize,
    /// Share of their nearly straight stretches without any sideways count;
    /// 70% or more on nearly every line means snapping.
    pub flat_stretch_percent: f64,
    /// Lines that arrived in too few reports to be looked at; not part of
    /// `stroke_count`.
    pub too_quick_stroke_count: usize,
    /// Strokes that were several lines drawn without a pause.
    pub without_pause_stroke_count: usize,
}

/// Scroll wheel test results.
#[derive(Serialize)]
pub struct ScrollExport {
    /// Wheel reports (one report can carry several notches).
    pub total_steps: usize,
    /// Notches up and down, as the input source reports the direction.
    pub scroll_up: f32,
    pub scroll_down: f32,
    pub direction_changes: usize,
    pub avg_speed_sps: f64,
    /// Share of wheel reports that were not skips (100 = no skips). Speed is
    /// not part of it.
    pub consistency_percent: u32,
    /// Wheel reports counted as skips: reversed within `skip_window_ms` of
    /// the previous report, faster than a finger turns the wheel back.
    pub skips: usize,
    /// Reports that came alone, the wrong way, during a turn, slower than a
    /// skip: a misread notch, or a quick correction by the finger.
    pub lone_reversals: usize,
    /// Reports that reversed within `skip_window_ms` as the wheel stopped,
    /// as a healthy wheel let go between two clicks does; not in `skips`.
    pub came_back_at_stops: usize,
    /// False without raw input: frame-timed notches cannot show a skip, so
    /// `skips`, `lone_reversals`, `came_back_at_stops` and
    /// `consistency_percent` were not measured.
    pub skips_measured: bool,
    pub skip_window_ms: f64,
    /// The longest time the wheel kept turning after a flick, without a new
    /// push, and the notches it made. None without a hard flick, or without
    /// raw input. Short is no fault: a wheel with its clicks switched on
    /// stops at once.
    pub longest_spin_secs: Option<f64>,
    pub longest_spin_notches: Option<usize>,
    /// What that says about the wheel spinning freely, in a few words.
    pub free_spin: String,
    /// What the panel concluded about the wheel.
    pub verdict: String,
}

/// Escape a string value for safe CSV embedding (RFC 4180).
fn csv_escape(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// A name with a capital, for the start of a CSV section.
pub fn capitalised(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

impl TestResultsExport {
    /// Every test, named as in the CSV, and whether it has results here.
    pub fn tests(&self) -> [(&'static str, bool); 12] {
        [
            ("Auto Diagnostics", self.auto_diagnostics.is_some()),
            ("Polling Rate", self.polling_rate.is_some()),
            ("Stutter", self.stutter.is_some()),
            ("Click Response", self.click_response.is_some()),
            ("Click Sticky", self.click_sticky.is_some()),
            ("Lift-Off", self.liftoff.is_some()),
            ("Scroll", self.scroll.is_some()),
            ("DPI", self.dpi.is_some()),
            ("Angle Snap", self.angle_snap.is_some()),
            ("Acceleration", self.acceleration.is_some()),
            ("Double-Click", self.double_click.is_some()),
            ("Jitter", self.jitter.is_some()),
        ]
    }

    /// An export with no test results.
    #[cfg(test)]
    pub(crate) fn empty_for_test() -> Self {
        Self {
            export_info: ExportInfo::new(),
            polling_rate: None,
            stutter: None,
            click_response: None,
            click_sticky: None,
            liftoff: None,
            jitter: None,
            double_click: None,
            dpi: None,
            acceleration: None,
            angle_snap: None,
            scroll: None,
            auto_diagnostics: None,
            test_runs: Vec::new(),
            tests_without_result: Vec::new(),
            reports_lost: Vec::new(),
        }
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn to_csv(&self) -> String {
        let mut csv = String::new();

        // Header
        csv.push_str("Test,Metric,Value\n");

        // Export info — string values are escaped
        csv.push_str(&format!(
            "Info,App Name,{}\n",
            csv_escape(&self.export_info.app_name)
        ));
        csv.push_str(&format!(
            "Info,Version,{}\n",
            csv_escape(&self.export_info.app_version)
        ));
        csv.push_str(&format!(
            "Info,Export Time,{}\n",
            csv_escape(&self.export_info.export_time)
        ));
        csv.push_str(&format!(
            "Info,Platform,{}\n",
            csv_escape(&self.export_info.platform)
        ));
        csv.push_str(&format!(
            "Info,Architecture,{}\n",
            csv_escape(&self.export_info.arch)
        ));
        for device in &self.export_info.devices {
            csv.push_str(&format!("Info,Device,{}\n", csv_escape(&device.label())));
        }
        if let Some(note) = &self.export_info.note {
            csv.push_str(&format!("Info,Note,{}\n", csv_escape(note)));
        }
        if !self.export_info.tests_not_run.is_empty() {
            csv.push_str(&format!(
                "Info,Tests Not Run,{}\n",
                csv_escape(&self.export_info.tests_not_run.join(", "))
            ));
        }
        if !self.tests_without_result.is_empty() {
            let names: Vec<&str> = self
                .tests_without_result
                .iter()
                .map(|t| t.run.test.as_str())
                .collect();
            csv.push_str(&format!(
                "Info,Tests Without a Result,{}\n",
                csv_escape(&names.join(", "))
            ));
        }
        let without_result = self.tests_without_result.iter().map(|t| &t.run);
        for run in self.test_runs.iter().chain(without_result) {
            let test = csv_escape(&run.test);
            csv.push_str(&format!("{},Started,{}\n", test, csv_escape(&run.started)));
            for device in &run.devices {
                csv.push_str(&format!(
                    "{},Device,{}\n",
                    test,
                    csv_escape(&device.label())
                ));
            }
        }
        for test in &self.tests_without_result {
            csv.push_str(&format!(
                "{},No Result,{}\n",
                csv_escape(&test.run.test),
                csv_escape(&test.reason)
            ));
        }

        // Polling rate
        if let Some(ref p) = self.polling_rate {
            csv.push_str(&format!("Polling Rate,Current Hz,{}\n", p.current_hz));
            csv.push_str(&format!("Polling Rate,Min Hz,{}\n", p.min_hz));
            csv.push_str(&format!("Polling Rate,Max Hz,{}\n", p.max_hz));
            csv.push_str(&format!("Polling Rate,Avg Hz,{:.1}\n", p.avg_hz));
            csv.push_str(&format!("Polling Rate,Samples,{}\n", p.samples));
            if p.batched_delivery {
                csv.push_str("Polling Rate,Delivery,batched (rates are deliveries per second)\n");
            }
            if let Some(hz) = p.delivered_hz {
                csv.push_str(&format!("Polling Rate,Delivered Hz,{:.0}\n", hz));
            }
            if p.own_pace {
                csv.push_str("Polling Rate,Report Clock,the mouse's own (slower than its port)\n");
            }
            if let Some([slow, fast]) = p.changed_between_hz {
                csv.push_str(&format!(
                    "Polling Rate,Changed Between (Hz),{} and {}\n",
                    slow, fast
                ));
            }
        }

        // Stutter
        if let Some(ref s) = self.stutter {
            csv.push_str(&format!("Stutter,Rating,{}\n", csv_escape(&s.rating)));
            csv.push_str(&format!("Stutter,Freezes (0.1-1 s),{}\n", s.freezes));
            csv.push_str(&format!(
                "Stutter,Freezes That Lost the Movement,{}\n",
                s.freezes_movement_lost
            ));
            csv.push_str(&format!("Stutter,Abrupt Stops,{}\n", s.abrupt_stops));
            csv.push_str(&format!("Stutter,Gaps (0.1-1 s),{}\n", s.gaps));
            csv.push_str(&format!(
                "Stutter,Longest Gap (ms),{:.0}\n",
                s.longest_gap_ms
            ));
            csv.push_str(&format!(
                "Stutter,Time Lost To Late Reports (%),{:.2}\n",
                s.lost_time_percent
            ));
            if s.batched_delivery {
                csv.push_str("Stutter,Delivery,batched (intervals are per delivery)\n");
            }
            if let Some(limit) = s.clipped_at_counts {
                csv.push_str(&format!("Stutter,Clipped At (counts),{}\n", limit));
            }
            csv.push_str(&format!(
                "Stutter,Total Stutters,{}\n",
                s.total_stutter_count
            ));
            csv.push_str(&format!("Stutter,Total Samples,{}\n", s.total_samples));
            csv.push_str(&format!("Stutter,Avg Delta (ms),{:.2}\n", s.avg_delta_ms));
            csv.push_str(&format!("Stutter,Min Delta (ms),{:.2}\n", s.min_delta_ms));
            csv.push_str(&format!("Stutter,Max Delta (ms),{:.2}\n", s.max_delta_ms));
            csv.push_str(&format!(
                "Stutter,Polling Rate (Hz),{:.0}\n",
                s.polling_rate_hz
            ));
            if let Some(hz) = s.delivered_hz {
                csv.push_str(&format!("Stutter,Delivered Rate (Hz),{:.0}\n", hz));
            }
            if let Some([slow, fast]) = s.changed_between_hz {
                csv.push_str(&format!(
                    "Stutter,Rate Changed Between (Hz),{} and {}\n",
                    slow, fast
                ));
            }
            csv.push_str(&format!(
                "Stutter,Stutter Rate (%),{:.1}\n",
                s.stutter_rate_percent
            ));
        }

        // Click Response
        if let Some(ref c) = self.click_response {
            csv.push_str(&format!("Click Response,Hold Timing,{}\n", c.hold_timing));
            for b in [&c.left, &c.right].into_iter().chain(&c.others) {
                let name = format!("Click Response ({})", capitalised(&b.button));
                csv.push_str(&format!("{},Click Count,{}\n", name, b.click_count));
                if b.bounces > 0 {
                    csv.push_str(&format!("{},Accidental Presses,{}\n", name, b.bounces));
                }
                for (label, cps) in [
                    ("Best CPS (any one second)", b.best_cps),
                    ("Average CPS (first to last click)", b.avg_cps),
                ] {
                    if let Some(cps) = cps {
                        csv.push_str(&format!("{},{},{:.1}\n", name, label, cps));
                    }
                }
                csv.push_str(&format!("{},Avg Hold (ms),{:.1}\n", name, b.avg_hold_ms));
                if b.click_count > 0 {
                    csv.push_str(&format!(
                        "{},Lost Clicks,{}\n",
                        name,
                        csv_escape(&b.lost_clicks)
                    ));
                }
            }
        }

        // Click Sticky
        if let Some(ref c) = self.click_sticky {
            for b in [&c.left, &c.right].into_iter().chain(&c.others) {
                let name = format!("Click Sticky ({})", capitalised(&b.button));
                csv.push_str(&format!("{},Click Count,{}\n", name, b.click_count));
                csv.push_str(&format!(
                    "{},Long Holds (>{:.0} ms),{}\n",
                    name, c.long_hold_threshold_ms, b.long_hold_count
                ));
                csv.push_str(&format!("{},Verdict,{}\n", name, csv_escape(&b.verdict)));
            }
        }

        // Lift-off
        if let Some(ref l) = self.liftoff {
            csv.push_str(&format!("Lift-Off,Verdict,{}\n", csv_escape(&l.verdict)));
            csv.push_str(&format!("Lift-Off,Lifts Recorded,{}\n", l.lifts_recorded));
            csv.push_str(&format!("Lift-Off,Jump Count,{}\n", l.jump_count));
            csv.push_str(&format!("Lift-Off,Possible Jumps,{}\n", l.possible_jumps));
            csv.push_str(&format!(
                "Lift-Off,Hand Movements Ignored,{}\n",
                l.hand_movements_ignored
            ));
            csv.push_str(&format!(
                "Lift-Off,Max Jump (mm),{:.1}\n",
                l.max_distance_mm
            ));
            csv.push_str(&format!(
                "Lift-Off,Avg Jump (counts),{:.1}\n",
                l.avg_distance_px
            ));
            csv.push_str(&format!(
                "Lift-Off,Max Jump (counts),{:.1}\n",
                l.max_distance_px
            ));
            csv.push_str(&format!("Lift-Off,Slides Ignored,{}\n", l.slides_ignored));
            csv.push_str(&format!(
                "Lift-Off,DPI Used,{:.0}{}\n",
                l.dpi,
                if l.dpi_assumed { " (assumed)" } else { "" }
            ));
        }

        // Jitter
        if let Some(ref j) = self.jitter {
            for (i, sample) in j.samples.iter().enumerate() {
                let n = i + 1;
                csv.push_str(&format!(
                    "Jitter,Sample {} Device,{}\n",
                    n,
                    csv_escape(&sample.device)
                ));
                csv.push_str(&format!(
                    "Jitter,Sample {} Furthest From Start ({}),{:.2}\n",
                    n, sample.distance_unit, sample.reach
                ));
                if let Some(dpi) = sample.dpi {
                    csv.push_str(&format!("Jitter,Sample {} DPI,{:.0}\n", n, dpi));
                }
                csv.push_str(&format!(
                    "Jitter,Sample {} Rating,{}\n",
                    n,
                    csv_escape(&sample.rating)
                ));
                csv.push_str(&format!(
                    "Jitter,Sample {} In Rating,{}\n",
                    n, sample.in_rating
                ));
            }
            // The rows below are about the mouse of the last sample
            csv.push_str(&format!("Jitter,Rated Device,{}\n", csv_escape(&j.device)));
            csv.push_str(&format!("Jitter,Sample Count,{}\n", j.sample_count));
            csv.push_str(&format!("Jitter,Rated Samples,{}\n", j.rated_sample_count));
            csv.push_str(&format!("Jitter,Avg Events,{:.1}\n", j.avg_events));
            let unit = csv_escape(&j.distance_unit);
            csv.push_str(&format!(
                "Jitter,Avg Distance per Sample ({}),{:.2}\n",
                unit, j.avg_distance_px
            ));
            csv.push_str(&format!(
                "Jitter,Max Jitter ({}),{:.2}\n",
                unit, j.max_jitter_px
            ));
            csv.push_str(&format!(
                "Jitter,Furthest From Start ({}),{:.2}\n",
                unit, j.max_reach
            ));
            if let Some(mm) = j.max_reach_mm {
                csv.push_str(&format!("Jitter,Furthest From Start (mm),{:.3}\n", mm));
            }
            let rated = j.samples.iter().filter(|s| s.in_rating);
            let drift = rated.filter_map(|s| s.drift_per_minute);
            if let Some(fastest) = drift.reduce(f64::max) {
                csv.push_str(&format!(
                    "Jitter,Fastest Drift ({} per minute),{:.0}\n",
                    unit, fastest
                ));
            }
            csv.push_str(&format!(
                "Jitter,Samples Set Aside,{}\n",
                j.samples_set_aside
            ));
            csv.push_str(&format!("Jitter,Rating,{}\n", csv_escape(&j.rating)));
        }

        // Double-click
        if let Some(ref d) = self.double_click {
            csv.push_str(&format!(
                "Double-Click,Verdict,{}\n",
                csv_escape(&d.verdict)
            ));
            csv.push_str(&format!("Double-Click,Total Clicks,{}\n", d.total_clicks));
            csv.push_str(&format!(
                "Double-Click,Intervals up to 500 ms (normal quick clicking),{}\n",
                d.double_click_count
            ));
            if d.bounce_measured {
                csv.push_str(&format!(
                    "Double-Click,Accidental,{}\n",
                    d.accidental_double_clicks
                ));
            } else {
                csv.push_str("Double-Click,Accidental,not measured (no raw input)\n");
            }
            for b in &d.buttons {
                let name = format!("Double-Click ({})", capitalised(&b.button));
                csv.push_str(&format!("{},Clicks,{}\n", name, b.clicks));
                if d.bounce_measured {
                    csv.push_str(&format!(
                        "{},Accidental,{}\n",
                        name, b.accidental_double_clicks
                    ));
                }
            }
            csv.push_str(&format!(
                "Double-Click,Avg Interval (ms),{:.1}\n",
                d.avg_interval_ms
            ));
            csv.push_str(&format!(
                "Double-Click,Consistency (%),{:.0}\n",
                d.consistency_percent
            ));
        }

        // DPI
        if let Some(ref d) = self.dpi {
            csv.push_str(&format!("DPI,Judged Device,{}\n", csv_escape(&d.device)));
            csv.push_str(&format!("DPI,Target DPI,{}\n", d.target_dpi));
            csv.push_str(&format!("DPI,Target Assumed,{}\n", d.target_assumed));
            csv.push_str(&format!(
                "DPI,Avg Accuracy (%),{:.1}\n",
                d.avg_accuracy_percent
            ));
            for (i, sample) in d.samples.iter().enumerate() {
                csv.push_str(&format!(
                    "DPI,Sample {} Device,{}\n",
                    i + 1,
                    csv_escape(&sample.device)
                ));
                csv.push_str(&format!(
                    "DPI,Sample {} Target DPI,{}\n",
                    i + 1,
                    sample.target_dpi
                ));
                csv.push_str(&format!(
                    "DPI,Sample {} Measured,{:.0}\n",
                    i + 1,
                    sample.measured_dpi
                ));
                csv.push_str(&format!(
                    "DPI,Sample {} Accuracy (%),{:.1}\n",
                    i + 1,
                    sample.accuracy_percent
                ));
                csv.push_str(&format!(
                    "DPI,Sample {} Rating,{}\n",
                    i + 1,
                    csv_escape(&sample.rating)
                ));
                csv.push_str(&format!(
                    "DPI,Sample {} Distance (mm),{:.1}\n",
                    i + 1,
                    sample.distance_mm
                ));
                csv.push_str(&format!(
                    "DPI,Sample {} Deviation (%),{:.1}\n",
                    i + 1,
                    sample.deviation_percent
                ));
                csv.push_str(&format!(
                    "DPI,Sample {} Placement Error (%),{:.1}\n",
                    i + 1,
                    sample.placement_error_percent
                ));
                csv.push_str(&format!(
                    "DPI,Sample {} In Median,{}\n",
                    i + 1,
                    sample.in_median
                ));
            }
            csv.push_str(&format!("DPI,Median DPI,{:.0}\n", d.median_dpi));
            csv.push_str(&format!(
                "DPI,Median Deviation (%),{:.1}\n",
                d.median_deviation_percent
            ));
            csv.push_str(&format!(
                "DPI,Samples in Median,{}\n",
                d.median_sample_count
            ));
            csv.push_str(&format!("DPI,Samples Agree,{}\n", d.samples_agree));
            csv.push_str(&format!("DPI,Verdict,{}\n", csv_escape(&d.verdict)));
        }

        // Acceleration
        if let Some(ref a) = self.acceleration {
            csv.push_str(&format!("Acceleration,Verdict,{}\n", a.verdict));
            csv.push_str(&format!("Acceleration,Input,{}\n", a.input));
            csv.push_str(&format!("Acceleration,Detected,{}\n", a.has_acceleration));
            csv.push_str(&format!("Acceleration,Conclusive,{}\n", a.conclusive));
            csv.push_str(&format!("Acceleration,Factor,{:.2}\n", a.accel_factor));
            csv.push_str(&format!("Acceleration,Speed Ratio,{:.2}\n", a.speed_ratio));
            csv.push_str(&format!(
                "Acceleration,Confidence (%),{:.0}\n",
                a.confidence_percent
            ));
            csv.push_str(&format!(
                "Acceleration,Passes Differ (%),{:.1}\n",
                a.passes_differ_percent
            ));
            csv.push_str(&format!("Acceleration,Left Out,{}\n", a.left_out_count));
            if let Some(limit) = a.clipped_at_counts {
                csv.push_str(&format!(
                    "Acceleration,Reports Clipped At (counts),{limit}\n"
                ));
            }
        }

        // Angle Snap
        if let Some(ref a) = self.angle_snap {
            csv.push_str(&format!("Angle Snap,Detected,{}\n", a.has_snapping));
            csv.push_str(&format!("Angle Snap,Conclusive,{}\n", a.conclusive));
            csv.push_str(&format!(
                "Angle Snap,Strength (%),{:.1}\n",
                a.snap_strength_percent
            ));
            csv.push_str(&format!("Angle Snap,Strokes,{}\n", a.stroke_count));
            csv.push_str(&format!("Angle Snap,Verdict,{}\n", csv_escape(&a.verdict)));
            csv.push_str(&format!(
                "Angle Snap,Usable Strokes,{}\n",
                a.usable_stroke_count
            ));
            csv.push_str(&format!(
                "Angle Snap,Too Quick Strokes,{}\n",
                a.too_quick_stroke_count
            ));
            csv.push_str(&format!(
                "Angle Snap,Strokes Without A Pause,{}\n",
                a.without_pause_stroke_count
            ));
            csv.push_str(&format!(
                "Angle Snap,Flat Stretches (%),{:.1}\n",
                a.flat_stretch_percent
            ));
        }

        // Scroll
        if let Some(ref s) = self.scroll {
            csv.push_str(&format!("Scroll,Total Steps,{}\n", s.total_steps));
            csv.push_str(&format!("Scroll,Up,{:.0}\n", s.scroll_up));
            csv.push_str(&format!("Scroll,Down,{:.0}\n", s.scroll_down));
            csv.push_str(&format!(
                "Scroll,Direction Changes,{}\n",
                s.direction_changes
            ));
            csv.push_str(&format!("Scroll,Avg Speed (sps),{:.1}\n", s.avg_speed_sps));
            if s.skips_measured {
                csv.push_str(&format!(
                    "Scroll,Skips (reversed within {:.0} ms),{}\n",
                    s.skip_window_ms, s.skips
                ));
                csv.push_str(&format!(
                    "Scroll,Lone Wrong-Way Notches,{}\n",
                    s.lone_reversals
                ));
                csv.push_str(&format!(
                    "Scroll,Came Back as the Wheel Stopped,{}\n",
                    s.came_back_at_stops
                ));
                csv.push_str(&format!(
                    "Scroll,Reports Not Skipped (%),{}\n",
                    s.consistency_percent
                ));
            } else {
                csv.push_str("Scroll,Skips,not measured (no raw input)\n");
            }
            if let (Some(secs), Some(notches)) = (s.longest_spin_secs, s.longest_spin_notches) {
                csv.push_str(&format!("Scroll,Longest Spin (s),{:.2}\n", secs));
                csv.push_str(&format!("Scroll,Longest Spin (notches),{}\n", notches));
            }
            csv.push_str(&format!("Scroll,Free Spin,{}\n", csv_escape(&s.free_spin)));
            csv.push_str(&format!("Scroll,Verdict,{}\n", csv_escape(&s.verdict)));
        }

        // Auto diagnostics
        if let Some(ref auto) = self.auto_diagnostics {
            let r = &auto.report;
            csv.push_str(&format!(
                "Auto Diagnostics,Verdict,{}\n",
                csv_escape(&auto.verdict_label)
            ));
            csv.push_str(&format!(
                "Auto Diagnostics,Steps,{}\n",
                csv_escape(&r.steps_line())
            ));
            for line in r.left_out_line().into_iter().chain(r.undecided_lines()) {
                // "Not decided: Button clicks - ..."
                let (metric, value) = line.split_once(": ").unwrap_or(("Note", &line));
                csv.push_str(&format!(
                    "Auto Diagnostics,{},{}\n",
                    metric,
                    csv_escape(value)
                ));
            }
            csv.push_str(&format!("Auto Diagnostics,Aborted,{}\n", r.aborted));
            csv.push_str(&format!(
                "Auto Diagnostics,Duration (s),{:.1}\n",
                r.duration_secs
            ));
            if let Some(hz) = r.metrics.polling_hz {
                csv.push_str(&format!("Auto Diagnostics,Polling Rate (Hz),{}\n", hz));
            }
            if let Some(hz) = r.metrics.delivered_hz {
                csv.push_str(&format!("Auto Diagnostics,Delivered Rate (Hz),{}\n", hz));
            }
            if let (Some(slow), Some(fast)) = (r.metrics.rate_slow_hz, r.metrics.rate_fast_hz) {
                csv.push_str(&format!(
                    "Auto Diagnostics,Rate Changed Between (Hz),{} and {}\n",
                    slow, fast
                ));
            }
            // A check that was not run or had too little data says so: a 0
            // would read as a measured pass.
            let or_not_tested = |v: Option<String>| v.unwrap_or_else(|| "not tested".to_string());
            csv.push_str(&format!(
                "Auto Diagnostics,Stutter Rate (%),{}\n",
                or_not_tested(r.stutter_rate_percent().map(|v| format!("{:.2}", v)))
            ));
            csv.push_str(&format!(
                "Auto Diagnostics,Movement Freezes,{}\n",
                or_not_tested(r.movement_freezes().map(|v| v.to_string()))
            ));
            csv.push_str(&format!(
                "Auto Diagnostics,Movement Gaps (0.1-1 s),{}\n",
                or_not_tested(
                    r.movement_freezes()
                        .map(|_| r.metrics.movement_gaps.to_string())
                )
            ));
            csv.push_str(&format!(
                "Auto Diagnostics,Rest Movement ({}),{:.1}\n",
                r.rest_unit(),
                r.metrics.rest_distance_counts
            ));
            csv.push_str(&format!(
                "Auto Diagnostics,Switch Bounces,{}\n",
                or_not_tested(r.bounce_events().map(|v| v.to_string()))
            ));
            csv.push_str(&format!(
                "Auto Diagnostics,Clicks Possibly Lost,{}\n",
                or_not_tested(r.missing_clicks())
            ));
            csv.push_str(&format!(
                "Auto Diagnostics,Scroll Reversals,{}\n",
                or_not_tested(r.scroll_reversals().map(|v| v.to_string()))
            ));
            csv.push_str(&format!(
                "Auto Diagnostics,Lone Wrong-Way Notches,{}\n",
                or_not_tested(r.scroll_lone_reversals().map(|v| v.to_string()))
            ));
            let split = r.lift_jump_split();
            csv.push_str(&format!(
                "Auto Diagnostics,Lift Jumps,{}\n",
                or_not_tested(split.map(|(jumps, _)| jumps.to_string()))
            ));
            csv.push_str(&format!(
                "Auto Diagnostics,Lift Possible Jumps,{}\n",
                or_not_tested(split.map(|(_, possible)| possible.to_string()))
            ));
            for f in &r.findings {
                csv.push_str(&format!(
                    "Auto Diagnostics,{},{}\n",
                    csv_escape(&format!("{}: {}", f.severity.label(), f.title)),
                    csv_escape(&f.detail)
                ));
            }
            csv.push_str(&format!(
                "Auto Diagnostics,Not covered,{}\n",
                csv_escape(auto.not_covered.trim_start_matches("Not covered: "))
            ));
        }

        // Runs that lost some of the mouse's reports
        for test in &self.reports_lost {
            csv.push_str(&format!(
                "{},Reports Lost,\"yes: nothing was timed across them, but clicks or movement in them are missing - re-run to confirm\"\n",
                csv_escape(test)
            ));
        }

        csv
    }
}

/// Helper to save export to file
#[allow(dead_code)]
pub fn save_to_file(content: &str, path: &std::path::Path) -> std::io::Result<()> {
    std::fs::write(path, content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_csv_escape_plain_string() {
        assert_eq!(csv_escape("hello"), "hello");
    }

    #[test]
    fn test_csv_escape_empty_string() {
        assert_eq!(csv_escape(""), "");
    }

    #[test]
    fn test_csv_escape_contains_comma() {
        assert_eq!(csv_escape("one,two"), "\"one,two\"");
    }

    #[test]
    fn test_csv_escape_contains_double_quote() {
        // Input: say "hi"  →  Output: "say ""hi"""
        assert_eq!(csv_escape("say \"hi\""), "\"say \"\"hi\"\"\"");
    }

    #[test]
    fn test_csv_escape_contains_newline() {
        assert_eq!(csv_escape("line1\nline2"), "\"line1\nline2\"");
    }

    #[test]
    fn test_csv_escape_comma_and_quote_combined() {
        // Input: a,b"c  →  Output: "a,b""c"
        assert_eq!(csv_escape("a,b\"c"), "\"a,b\"\"c\"");
    }

    #[test]
    fn test_csv_includes_auto_diagnostics_findings_escaped() {
        use mouse_testkit::analysis::diagnostics::{Finding, Phase, Severity, Verdict};
        // Stopped after the rest step
        let mut report = auto_report(true, 7.5, true);
        report.verdict = Verdict::Attention;
        report.findings = vec![Finding {
            severity: Severity::Warning,
            phase: Phase::Clicks,
            title: "Possible switch bounce".to_string(),
            detail: "1 press came within 25 ms, re-run".to_string(),
            undecided: false,
        }];
        let mut export = empty_export();
        export.auto_diagnostics = Some(report.into());
        let csv = export.to_csv();
        assert!(csv.contains("Auto Diagnostics,Verdict,Needs attention\n"));
        // Only the rest step ran: the other checks are not reported as 0
        assert!(csv.contains("Auto Diagnostics,Stutter Rate (%),not tested\n"));
        assert!(csv.contains("Auto Diagnostics,Switch Bounces,not tested\n"));
        assert!(csv.contains("Auto Diagnostics,Lift Jumps,not tested\n"));
        assert!(csv.contains("Auto Diagnostics,Lift Possible Jumps,not tested\n"));
        assert!(csv.contains("Auto Diagnostics,Rest Movement (counts),0.0\n"));
        assert!(csv.contains(
            "Auto Diagnostics,WARNING: Possible switch bounce,\"1 press came within 25 ms, re-run\"\n"
        ));
        assert!(export
            .to_json()
            .unwrap()
            .contains("\"verdict\": \"Attention\""));
    }

    /// A run in which nothing arrives, after `secs`, stopped then if `abort`.
    fn auto_report(timing_reliable: bool, secs: f64, abort: bool) -> AutoDiagnosticsReport {
        use mouse_testkit::analysis::diagnostics::{AutoTest, Config};
        let mut engine = AutoTest::new(Config {
            timing_reliable,
            ..Config::default()
        });
        engine.start(0.0);
        for tick in 0..=(secs * 10.0) as u32 {
            engine.tick(f64::from(tick) / 10.0);
        }
        if abort {
            engine.abort();
        }
        engine.report().expect("a finished run").clone()
    }

    #[test]
    fn test_auto_diagnostics_export_carries_the_page_lines() {
        use mouse_testkit::analysis::diagnostics::Verdict;
        let mut export = empty_export();
        export.auto_diagnostics = Some(auto_report(true, 120.0, false).into());
        let csv = export.to_csv();
        for row in [
            "Auto Diagnostics,Verdict,Inconclusive\n",
            "Auto Diagnostics,Steps,0 of 5 steps gave a result in ",
            "Auto Diagnostics,Not decided,\"every step - nothing was received",
            "Auto Diagnostics,Not covered,\"DPI accuracy, ",
        ] {
            assert!(csv.contains(row), "{row} in {csv}");
        }

        // Without the timing checks "Healthy" would claim too much: the
        // label says so, the value older readers look for stays
        let mut report = auto_report(false, 7.5, true);
        report.verdict = Verdict::Healthy;
        export.auto_diagnostics = Some(report.into());
        assert!(export
            .to_csv()
            .contains("Auto Diagnostics,Verdict,No fault found (limited check)\n"));
        let json = export.to_json().unwrap();
        assert!(json.contains("\"verdict\": \"Healthy\""));
        assert!(json.contains("\"verdict_label\": \"No fault found (limited check)\""));
        assert!(json.contains("\"not_covered\": \"Not covered: DPI accuracy"));
    }

    #[test]
    fn test_exports_name_the_devices_and_what_was_not_run() {
        use mouse_testkit::device::Connection;
        let mouse = |name, id| DeviceInfo::from_evdev(name, Connection::Usb, 0x046d, id);
        let (a, b) = (mouse("G305", 0xc53f), mouse("Mouse, large", 0xc077));
        let mut export = empty_export();
        export.export_info.set_devices(vec![a.clone()]);
        assert_eq!(export.export_info.note, None);
        export.export_info.set_devices(vec![a.clone(), b.clone()]);
        export.export_info.tests_not_run = vec!["Jitter".to_string(), "DPI".to_string()];
        export.test_runs.push(TestRun {
            test: "Stutter".to_string(),
            started: "2026-01-02 03:04:05".to_string(),
            devices: vec![b.clone()],
        });
        let csv = export.to_csv();
        for row in [
            "Info,Architecture,",
            "Info,Device,\"G305 (046D:C53F, USB receiver)\"\n",
            "Info,Note,The tests measured 2 different devices",
            "Info,Tests Not Run,\"Jitter, DPI\"\n",
            "Stutter,Started,2026-01-02 03:04:05\n",
            "Stutter,Device,\"Mouse, large (046D:C077, USB)\"\n",
        ] {
            assert!(csv.contains(row), "{row} in {csv}");
        }
        let json = export.to_json().unwrap();
        assert!(json.contains("\"vid_pid\": \"046D:C53F\""), "{json}");
        assert!(json.contains("\"tests_not_run\""));

        // Two units of one model cannot be told apart by name: said
        let same = "Devices with the same name";
        assert!(!export.export_info.note.as_ref().unwrap().contains(same));
        export.export_info.set_devices(vec![a.clone(), b, a]);
        assert!(export.export_info.note.as_ref().unwrap().contains(same));
    }

    fn empty_export() -> TestResultsExport {
        TestResultsExport::empty_for_test()
    }

    #[test]
    fn test_csv_keeps_dpi_and_stutter_qualifiers() {
        let mut export = empty_export();
        export.dpi = Some(DpiExport {
            device: "Mouse".to_string(),
            target_dpi: 800,
            target_assumed: false,
            samples: vec![DpiSampleExport {
                device: "Mouse".to_string(),
                in_median: true,
                target_dpi: 800,
                target_assumed: false,
                measured_dpi: 1600.0,
                accuracy_percent: 0.0,
                rating: "Check setup".to_string(),
                distance_mm: 100.0,
                deviation_percent: 100.0,
                placement_error_percent: 2.0,
            }],
            avg_accuracy_percent: 0.0,
            median_dpi: 1600.0,
            median_deviation_percent: 100.0,
            median_sample_count: 1,
            samples_agree: true,
            verdict: "Check setup".to_string(),
        });
        export.stutter = Some(StutterExport {
            rating: "Inconclusive".to_string(),
            freezes: 0,
            freezes_movement_lost: 0,
            abrupt_stops: 0,
            gaps: 0,
            longest_gap_ms: 0.0,
            lost_time_percent: 0.1,
            batched_delivery: false,
            clipped_at_counts: None,
            total_stutter_count: 3,
            total_samples: 1500,
            avg_delta_ms: 1.0,
            min_delta_ms: 1.0,
            max_delta_ms: 8.0,
            polling_rate_hz: 1000.0,
            delivered_hz: Some(998.0),
            changed_between_hz: None,
            threshold_multiplier: 2.0,
            stutter_rate_percent: 0.2,
            deltas: Vec::new(),
        });
        let csv = export.to_csv();
        assert!(csv.contains("DPI,Sample 1 Rating,Check setup\n"), "{}", csv);
        assert!(csv.contains("DPI,Target Assumed,false\n"), "{}", csv);
        assert!(csv.contains("DPI,Sample 1 Target DPI,800\n"), "{}", csv);
        assert!(csv.contains("Stutter,Rating,Inconclusive\n"), "{}", csv);
    }

    fn jitter(unit: &str) -> JitterExport {
        JitterExport {
            device: "Mouse".to_string(),
            rated_sample_count: 2,
            sample_count: 2,
            avg_events: 1.5,
            distance_unit: unit.to_string(),
            avg_distance_px: 2.0,
            max_jitter_px: 1.41,
            max_reach: 2.0,
            max_reach_mm: Some(0.0635),
            dpi: Some(800.0),
            rating: "Good".to_string(),
            samples_set_aside: 1,
            samples: vec![JitterSampleExport {
                device: "Mouse".to_string(),
                in_rating: true,
                distance_unit: unit.to_string(),
                dpi: Some(800.0),
                events: 3,
                total_distance: 4.0,
                max_single: 1.41,
                reach: 2.0,
                drift_per_minute: Some(36.0),
                rating: "Slow drift".to_string(),
            }],
        }
    }

    #[test]
    fn test_jitter_labels_name_the_unit_not_pixels() {
        let mut export = empty_export();
        export.jitter = Some(jitter("counts"));
        let csv = export.to_csv();
        assert!(csv.contains("Jitter,Avg Distance per Sample (counts),2.00\n"));
        assert!(csv.contains("Jitter,Max Jitter (counts),1.41\n"));
        assert!(csv.contains("Jitter,Furthest From Start (counts),2.00\n"));
        assert!(csv.contains("Jitter,Furthest From Start (mm),0.064\n"));
        assert!(csv.contains("Jitter,Fastest Drift (counts per minute),36\n"));
        assert!(csv.contains("Jitter,Samples Set Aside,1\n"));
        assert!(csv.contains("Jitter,Sample 1 DPI,800\n"));
        assert!(!csv.contains("(px)"));
        let json = export.to_json().unwrap();
        assert!(json.contains("\"distance_unit\": \"counts\""));
        // Existing readers still find the old key
        assert!(json.contains("\"avg_distance_px\": 2.0"));

        export.jitter = Some(jitter("points"));
        assert!(export
            .to_csv()
            .contains("Jitter,Avg Distance per Sample (points),2.00\n"));
    }

    #[test]
    fn test_sticky_export_says_long_holds_and_the_verdict() {
        let button = |button: &str, long, verdict: &str| StickyButtonExport {
            button: button.to_string(),
            click_count: 6,
            sticky_count: long,
            long_hold_count: long,
            held_at_stop_ms: None,
            verdict: verdict.to_string(),
            avg_hold_ms: 150.0,
            max_hold_ms: 400.0,
            hold_times: Vec::new(),
        };
        let mut export = empty_export();
        export.click_sticky = Some(ClickStickyExport {
            long_hold_threshold_ms: 250.0,
            left: button(
                "left",
                1,
                "One long click, usually the hand, not the switch",
            ),
            right: button("right", 3, "Slow or sticky releases"),
            others: vec![button("middle", 0, "No slow releases")],
        });
        let csv = export.to_csv();
        assert!(csv.contains("Click Sticky (Left),Long Holds (>250 ms),1\n"));
        assert!(csv.contains(
            "Click Sticky (Left),Verdict,\"One long click, usually the hand, not the switch\"\n"
        ));
        assert!(csv.contains("Click Sticky (Right),Long Holds (>250 ms),3\n"));
        assert!(csv.contains("Click Sticky (Right),Verdict,Slow or sticky releases\n"));
        assert!(csv.contains("Click Sticky (Middle),Verdict,No slow releases\n"));
        assert!(!csv.contains("Sticky Count"));
        let json = export.to_json().unwrap();
        assert!(json.contains("\"long_hold_threshold_ms\": 250.0"));
        assert!(json.contains("\"long_hold_count\": 1"));
        assert!(json.contains("\"sticky_count\": 1"));
    }

    #[test]
    fn test_click_export_gives_the_rates_of_the_run() {
        let button = |button: &str, click_count, rates: Option<(f64, f64)>| ClickButtonExport {
            button: button.to_string(),
            click_count,
            bounces: 0,
            cps: 0.0,
            best_cps: rates.map(|r| r.0),
            avg_cps: rates.map(|r| r.1),
            avg_hold_ms: 80.0,
            min_hold_ms: 70.0,
            max_hold_ms: 90.0,
            hold_times: Vec::new(),
            click_intervals_ms: vec![Some(133.3), None],
            lost_clicks: "2 clicks may be missing, after click 14 and 31".to_string(),
            rhythm: Rhythm::default(),
        };
        let mut export = empty_export();
        export.click_response = Some(ClickResponseExport {
            hold_timing: "device".to_string(),
            left: button("left", 40, Some((8.0, 7.5))),
            right: button("right", 0, None),
            others: vec![button("side", 1, None)],
        });
        // The run was stopped after a pause: not "CPS 0.0"
        let csv = export.to_csv();
        assert!(csv.contains("Click Response (Left),Best CPS (any one second),8.0\n"));
        assert!(csv.contains("Click Response (Left),Average CPS (first to last click),7.5\n"));
        assert!(csv.contains("Click Response (Side),Click Count,1\n"));
        assert!(csv.contains(
            "Click Response (Left),Lost Clicks,\"2 clicks may be missing, after click 14 and 31\"\n"
        ));
        assert!(!csv.contains("133.3"));
        assert!(!csv.contains("CPS,0.0") && !csv.contains("(Right),Best"));
        let json = export.to_json().unwrap();
        assert!(json.contains("\"cps\": 0.0") && json.contains("\"best_cps\": 8.0"));
        assert!(json.contains("\"avg_cps\": null"));
    }

    #[test]
    fn test_double_click_export_names_the_buttons() {
        let button = |button: &str, accidental_double_clicks| DoubleClickButtonExport {
            button: button.to_string(),
            clicks: 20,
            accidental_double_clicks,
            bounced_clicks_percent: accidental_double_clicks as f64 * 5.0,
            enough_clicks: true,
        };
        let mut export = empty_export();
        export.double_click = Some(DoubleClickExport {
            verdict: "Switch Issue".to_string(),
            total_clicks: 43,
            double_click_count: 38,
            accidental_double_clicks: 3,
            bounce_measured: true,
            avg_interval_ms: 300.0,
            min_interval_ms: 85.0,
            max_interval_ms: 500.0,
            threshold_ms: 50.0,
            consistency_percent: 60.0,
            intervals: Vec::new(),
            buttons: vec![button("left", 0), button("right", 3)],
        });
        let csv = export.to_csv();
        // Clicking twice within half a second is no fault
        assert!(!csv.contains("Double-Click,Double-Clicks"));
        assert!(csv.contains("Double-Click,Intervals up to 500 ms (normal quick clicking),38\n"));
        assert!(csv.contains("Double-Click,Verdict,Switch Issue\n"));
        assert!(csv.contains("Double-Click (Left),Accidental,0\n"));
        assert!(csv.contains("Double-Click (Right),Accidental,3\n"));
        let json = export.to_json().unwrap();
        assert!(json.contains("\"double_click_count\": 38"));
        assert!(json.contains("\"button\": \"right\""));
    }

    #[test]
    fn test_scroll_export_counts_skips_not_consistency() {
        let mut export = empty_export();
        export.scroll = Some(ScrollExport {
            total_steps: 52,
            scroll_up: 20.0,
            scroll_down: 32.0,
            direction_changes: 17,
            avg_speed_sps: 30.0,
            consistency_percent: 85,
            skips: 8,
            lone_reversals: 2,
            came_back_at_stops: 1,
            skips_measured: true,
            skip_window_ms: 60.0,
            longest_spin_secs: Some(2.876),
            longest_spin_notches: Some(142),
            free_spin: "The wheel turned freely for 2.9 s".to_string(),
            verdict: "Wheel is skipping".to_string(),
        });
        let csv = export.to_csv();
        assert!(csv.contains("Scroll,Skips (reversed within 60 ms),8\n"));
        assert!(csv.contains("Scroll,Lone Wrong-Way Notches,2\n"));
        assert!(csv.contains("Scroll,Came Back as the Wheel Stopped,1\n"));
        assert!(csv.contains("Scroll,Reports Not Skipped (%),85\n"));
        assert!(csv.contains("Scroll,Longest Spin (s),2.88\n"));
        assert!(csv.contains("Scroll,Longest Spin (notches),142\n"));
        assert!(csv.contains("Scroll,Free Spin,The wheel turned freely for 2.9 s\n"));
        assert!(csv.contains("Scroll,Verdict,Wheel is skipping\n"));
        assert!(!csv.contains("Consistency"));
        let json = export.to_json().unwrap();
        assert!(json.contains("\"skips\": 8"));
        assert!(json.contains("\"consistency_percent\": 85"));
        // Without raw input no skip count is given
        if let Some(s) = export.scroll.as_mut() {
            s.skips = 0;
            s.consistency_percent = 100;
            s.skips_measured = false;
            s.longest_spin_secs = None;
            s.longest_spin_notches = None;
            s.free_spin = "Free spin not measured".to_string();
        }
        let csv = export.to_csv();
        assert!(csv.contains("Scroll,Free Spin,Free spin not measured\n"));
        assert!(!csv.contains("Longest Spin"), "{}", csv);
        assert!(
            csv.contains("Scroll,Skips,not measured (no raw input)\n"),
            "{}",
            csv
        );
        assert!(!csv.contains("Reports Not Skipped"), "{}", csv);
    }

    #[test]
    fn test_csv_escape_carriage_return_not_handled() {
        // Documents that bare \r does NOT trigger quoting (current behavior)
        assert_eq!(csv_escape("a\rb"), "a\rb");
    }

    #[test]
    fn test_csv_escape_formula_injection_not_handled() {
        // Documents that formula-injection prefixes are NOT quoted (current behavior).
        // A future hardening pass may choose to address this.
        assert_eq!(csv_escape("=cmd"), "=cmd");
        assert_eq!(csv_escape("+cmd"), "+cmd");
        assert_eq!(csv_escape("-cmd"), "-cmd");
        assert_eq!(csv_escape("@cmd"), "@cmd");
    }
}
