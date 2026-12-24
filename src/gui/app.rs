//! Main application module for Mouse TRAP GUI
//!
//! Contains the primary application struct and UI rendering logic.
//! Manages navigation between test panels, theming, and result export.

use eframe::egui;
use std::time::{Duration, Instant};

use crate::config::{mouse_key, Config};
use crate::export::{ExportFormat, ExportInfo, TestResultsExport, TestRun, TestWithoutResult};
use crate::input_bridge::{DeviceChoice, InputBridge, InputDevice, RawInputEvent, Renamed};
use crate::panels::{
    forget_typed_text, take_cleared, AccelPanel, AutoTestPanel, ClickPanel, DoubleClickPanel,
    DpiPanel, DpiSetting, JitterPanel, MeasuredMouse, PollingPanel, ScrollPanel, StutterPanel,
};
use crate::theme::{self, ThemeColors};
use mouse_testkit::device::{NoRawInput, INPUT_GROUP_ADVICE};

/// How long after the last settings change the config is written to disk.
const CONFIG_SAVE_DEBOUNCE: Duration = Duration::from_millis(750);
/// Repaint interval while idle, so the raw-input channel keeps being drained
/// even when the pointer is outside the window.
const IDLE_REPAINT_INTERVAL: Duration = Duration::from_millis(250);
/// Width of a Dashboard card with its margins, and the space between cards.
const CARD_WIDTH: f32 = 232.0;
const CARD_GAP: f32 = 16.0;

/// Represents the currently active test or view in the application.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum ActiveTest {
    Dashboard,
    AutoTest,
    PollingRate,
    Stutter,
    ClickResponse,
    ClickSticky,
    LiftOff,
    ScrollWheel,
    Dpi,
    AngleSnap,
    Acceleration,
    DoubleClick,
    Jitter,
}

/// Main application struct for Mouse TRAP.
///
/// Manages all test panels, navigation state, theming, and configuration.
/// Implements `eframe::App` to integrate with the egui framework.
pub struct MouseTestKitApp {
    /// Currently displayed test panel
    active_test: ActiveTest,
    /// Polling rate measurement panel
    polling_panel: PollingPanel,
    /// Stutter detection panel
    stutter_panel: StutterPanel,
    /// Click testing panel (response, sticky, liftoff)
    click_panel: ClickPanel,
    /// Sensor jitter analysis panel
    jitter_panel: JitterPanel,
    /// DPI accuracy verification panel
    dpi_panel: DpiPanel,
    /// Acceleration and angle snapping panel
    accel_panel: AccelPanel,
    /// Double-click detection panel
    double_click_panel: DoubleClickPanel,
    /// Scroll wheel testing panel
    scroll_panel: ScrollPanel,
    /// Automated diagnostics panel
    auto_test_panel: AutoTestPanel,
    /// Whether to show the About dialog
    show_about: bool,
    /// Status message from last export operation
    export_status: Option<String>,
    /// User configuration
    config: Config,
    /// When settings last changed and still need saving (debounced)
    config_dirty_since: Option<Instant>,
    /// Background raw input thread, unless none could be started...
    input_bridge: Option<InputBridge>,
    /// ... because of this
    no_raw_input: NoRawInput,
    /// The device measured in the last frame (None: framework input), to
    /// notice when the input under test changes
    measured: Option<InputDevice>,
    /// The DPI setting as last seen, to notice when the user changes it
    last_dpi: DpiSetting,
    /// The mouse measured last and its DPI, while the user has given
    /// another one for the next mouse ([`Self::note_dpi`])
    dpi_kept: Option<(String, DpiSetting)>,
    /// The DPI confirmed for the last mouse, while the one measured now has
    /// none: the setting was put back
    dpi_put_back: Option<u32>,
    /// Pages whose test run lost some of the mouse's reports
    lost_reports: LostReportsNotice,
    /// Which mouse each page's results come from
    run_log: RunLog,
}

impl MouseTestKitApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::set_style(&cc.egui_ctx);

        // Start background raw input thread
        match InputBridge::start() {
            Ok(bridge) => Self::with_parts(Config::load(), Some(bridge)),
            Err(reason) => {
                eprintln!("Note: Raw input not available. GUI tests will use framework input.");
                eprintln!("{}", reason.explain());
                let mut app = Self::with_parts(Config::load(), None);
                app.no_raw_input = reason;
                app
            }
        }
    }

    /// Always dark, styled once (the style persists across frames).
    fn set_style(ctx: &egui::Context) {
        ctx.set_theme(egui::Theme::Dark);
        theme::setup_custom_style(ctx);
    }

    /// Build the app from a loaded configuration and an (optional) raw input
    /// bridge.
    fn with_parts(config: Config, input_bridge: Option<InputBridge>) -> Self {
        // Create panels with config values
        let mut stutter_panel = StutterPanel::new();
        stutter_panel.set_threshold_multiplier(config.stutter_threshold_multiplier);

        let mut dpi_panel = DpiPanel::new();
        dpi_panel.load_dpi_setting(config.dpi());
        dpi_panel.set_target_distance(config.dpi_distance_inches);

        let last_dpi = dpi_panel.dpi_setting();

        let mut double_click_panel = DoubleClickPanel::new();
        double_click_panel.set_threshold_ms(config.double_click_threshold_ms);

        Self {
            active_test: ActiveTest::Dashboard,
            polling_panel: PollingPanel::new(),
            stutter_panel,
            click_panel: ClickPanel::new(),
            jitter_panel: JitterPanel::new(),
            dpi_panel,
            accel_panel: AccelPanel::new(),
            double_click_panel,
            scroll_panel: ScrollPanel::new(),
            auto_test_panel: AutoTestPanel::new(),
            show_about: false,
            export_status: None,
            config,
            config_dirty_since: None,
            input_bridge,
            no_raw_input: NoRawInput::Unsupported,
            measured: None,
            last_dpi,
            dpi_kept: None,
            dpi_put_back: None,
            lost_reports: LostReportsNotice::default(),
            run_log: RunLog::default(),
        }
    }

    /// Drain this frame's raw input (none without the bridge). Before any
    /// test sees it, runs end if the measured device changed: the input may
    /// be another device's, chosen on the Dashboard or claimed after the
    /// measured mouse was unplugged (see [`Self::input_changed`]).
    fn poll_input(&mut self, pointer_moved: bool) -> Vec<RawInputEvent> {
        let tests_running = self.any_test_running();
        let Some(bridge) = self.input_bridge.as_mut() else {
            return Vec::new();
        };
        // Auto device selection must not switch devices mid-test
        bridge.set_selection_frozen(tests_running);
        let events = bridge.poll();
        bridge.cross_check_pointer(Instant::now(), pointer_moved, &events);
        for renamed in bridge.renamed().to_vec() {
            self.mouse_renamed(&renamed);
        }
        let active = self.input_bridge.as_ref().and_then(|b| b.active_device());
        if active.map(|d| d.id) != self.measured.as_ref().map(|d| d.id) {
            self.measured = active.cloned();
            let mouse = self.measured_mouse();
            self.input_changed(&mouse);
            if let Some(unit) = &mouse.unit {
                self.use_dpi_of(mouse_key(unit));
            }
        }
        events
    }

    /// A mouse got its real name, which is looked up while it is in use
    /// already. It is still the same mouse: no run ends, its DPI stays, and
    /// the name goes wherever the plain one was noted.
    fn mouse_renamed(&mut self, renamed: &Renamed) {
        if let Some(device) = &mut self.measured {
            renamed.apply(Some(&device.unit), &mut device.info);
        }
        self.run_log.mouse_renamed(renamed);
        self.jitter_panel.mouse_renamed(renamed);
        self.dpi_panel.mouse_renamed(renamed);
        self.auto_test_panel.mouse_renamed(renamed);
    }

    /// `mouse` is measured now: use the DPI the user gave for it. One given
    /// for another mouse says nothing about it. A DPI given before any mouse
    /// was seen belongs to this one.
    fn use_dpi_of(&mut self, mouse: String) {
        let given = self.dpi_panel.dpi_setting();
        self.dpi_kept = None;
        let last = self.config.dpi_mouse.replace(mouse.clone());
        if last.as_ref() == Some(&mouse) {
            return;
        }
        self.config_dirty_since = Some(Instant::now());
        self.dpi_put_back = None;
        if last.is_none() && given.confirmed {
            return;
        }
        if let Some(last) = last {
            self.config.remember_dpi(last, given);
        }
        let own = self.config.other_mice_dpi.remove(&mouse);
        self.last_dpi = own.unwrap_or_default();
        self.dpi_panel.set_dpi_setting(self.last_dpi);
        self.dpi_put_back = (given.confirmed && own.is_none()).then_some(given.value);
    }

    /// Notice a DPI the user has just given. While no mouse is measured
    /// (the last one was unplugged) it is for the next one. But it is the
    /// last one's if it was measured with it, or if it is again what it was:
    /// the text was cancelled or refused, and 160 on the way to 160x was a
    /// DPI for a moment.
    fn note_dpi(&mut self) {
        let given = self.dpi_panel.dpi_setting();
        let before = std::mem::replace(&mut self.last_dpi, given);
        if given == before || self.measured.is_some() {
            return;
        }
        let is_lasts = |(_, dpi): &mut (String, DpiSetting)| given.measured || *dpi == given;
        if let Some((last, _)) = self.dpi_kept.take_if(is_lasts) {
            self.config.dpi_mouse = Some(last);
        } else if given.is_given() {
            if let Some(last) = self.config.dpi_mouse.take() {
                self.config.remember_dpi(last.clone(), before);
                self.dpi_kept = Some((last, before));
            }
        }
    }

    /// Said on the pages that ask for the DPI when the one given does not
    /// apply to the mouse measured now.
    fn dpi_notice(&self) -> Option<String> {
        use ActiveTest::{AutoTest, Dpi, Jitter, LiftOff};
        let page = self.active_test;
        let asks = self.measured.is_some()
            && matches!(page, AutoTest | Dpi | Jitter | LiftOff)
            && !self.running_pages().contains(&page);
        let dpi = self
            .dpi_put_back
            .filter(|_| asks && !self.dpi_panel.dpi_setting().confirmed)?;
        Some(format!(
            "{dpi} DPI was given for another mouse (or for this one in another USB port). The next run does not use it: give this mouse's DPI below if you know it."
        ))
    }

    /// What a run started now measures.
    fn measured_mouse(&self) -> MeasuredMouse {
        MeasuredMouse::new(self.measured.as_ref())
    }

    /// Note which mouse the runs that have just started measure.
    fn note_runs(&mut self) {
        let running = self.running_pages();
        self.run_log.update(&running, &self.measured_mouse());
    }

    /// Whether the last run of a page (if any) was on the mouse measured
    /// now.
    fn results_are_of_measured_mouse(&self, page: ActiveTest) -> bool {
        let now = self.measured.as_ref().map(|d| &d.unit);
        self.run_log
            .run(page)
            .is_none_or(|run| run.mice.last().map(|m| m.unit.as_ref()) == Some(now))
    }

    /// The line on every test page that says which mouse it is about.
    fn mouse_line(&self, page: ActiveTest) -> String {
        let now = self.measured_mouse();
        let run = self.run_log.run(page);
        let Some((last, earlier)) = run.and_then(|run| run.mice.split_last()) else {
            return format!("Mouse: {}", now.info.label());
        };
        let mut tested = last.info.label();
        if !earlier.is_empty() {
            let labels: Vec<String> = earlier.iter().map(|m| m.info.label()).collect();
            tested += &format!(". Earlier runs: {}", labels.join(", "));
        }
        if self.results_are_of_measured_mouse(page) {
            return format!("Mouse: {tested}");
        }
        // With its location: the next mouse can be another unit of the model
        let next = match &self.measured {
            Some(device) => device.label(),
            None => now.info.label(),
        };
        format!("Last run: {tested}. Next run: {next}")
    }

    /// The measured input changed: another device was chosen or claimed,
    /// the measured one went away, or raw input started. A run measures one
    /// input, so every test running ends (Auto Diagnostics does not judge
    /// the step in progress), whichever page is shown: a test whose page is
    /// not shown would otherwise carry on with the next input when shown
    /// again. `mouse` is measured now.
    fn input_changed(&mut self, mouse: &MeasuredMouse) {
        self.polling_panel.input_changed();
        self.stutter_panel.input_changed();
        self.click_panel.input_changed();
        self.jitter_panel.input_changed(mouse);
        self.dpi_panel.input_changed(mouse);
        self.accel_panel.input_changed();
        self.double_click_panel.input_changed();
        self.scroll_panel.input_changed();
        if self.scroll_panel.is_running() {
            // Nothing was counted yet: the run goes on with this mouse
            self.run_log.run_is_of(ActiveTest::ScrollWheel, mouse);
        }
        self.auto_test_panel.input_changed(mouse.unit.as_deref());
    }

    fn any_test_running(&self) -> bool {
        self.polling_panel.is_running()
            || self.stutter_panel.is_running()
            || self.click_panel.is_running()
            || self.jitter_panel.is_running()
            || self.dpi_panel.is_running()
            || self.accel_panel.is_running()
            || self.double_click_panel.is_running()
            || self.scroll_panel.is_running()
            || self.auto_test_panel.is_running()
    }

    /// Pages whose test is running. Each test counts on its own, also
    /// where pages share a panel (the three click tests; angle snap and
    /// acceleration): one left running says nothing about the others.
    fn running_pages(&self) -> Vec<ActiveTest> {
        let click = &self.click_panel;
        [
            (ActiveTest::AutoTest, self.auto_test_panel.is_running()),
            (ActiveTest::PollingRate, self.polling_panel.is_running()),
            (ActiveTest::Stutter, self.stutter_panel.is_running()),
            (ActiveTest::ClickResponse, click.response_is_running()),
            (ActiveTest::ClickSticky, click.sticky_is_running()),
            (ActiveTest::LiftOff, click.liftoff_is_running()),
            (ActiveTest::ScrollWheel, self.scroll_panel.is_running()),
            (ActiveTest::Dpi, self.dpi_panel.is_running()),
            (ActiveTest::AngleSnap, self.accel_panel.angle_is_running()),
            (
                ActiveTest::Acceleration,
                self.accel_panel.accel_is_running(),
            ),
            (
                ActiveTest::DoubleClick,
                self.double_click_panel.is_running(),
            ),
            (ActiveTest::Jitter, self.jitter_panel.is_running()),
        ]
        .into_iter()
        .filter_map(|(page, running)| running.then_some(page))
        .collect()
    }

    /// Collect current settings and update config
    fn update_config(&mut self) {
        self.config.stutter_threshold_multiplier = self.stutter_panel.get_threshold_multiplier();
        self.config.set_dpi(self.dpi_panel.dpi_setting());
        self.config.dpi_distance_inches = self.dpi_panel.get_target_distance();
        self.config.double_click_threshold_ms = self.double_click_panel.get_threshold_ms();
    }

    /// Save config to disk once settings have stopped changing for
    /// [`CONFIG_SAVE_DEBOUNCE`] (or immediately when `force` is set).
    fn save_config_if_needed(&mut self, force: bool) {
        let due = match self.config_dirty_since {
            Some(since) => force || since.elapsed() >= CONFIG_SAVE_DEBOUNCE,
            None => false,
        };
        // (unit tests must not write over the user's settings)
        if due && !cfg!(test) {
            self.update_config();
            if let Err(e) = self.config.save() {
                eprintln!("Warning: Failed to save config: {}", e);
            }
            self.config_dirty_since = None;
        }
    }

    /// The tests (named as in the export) whose results lost reports.
    fn reports_lost(&self) -> Vec<String> {
        TEST_PAGES
            .into_iter()
            .filter(|&(page, _)| self.lost_reports.applies_to(page))
            .map(|(_, name)| name.to_string())
            .collect()
    }

    /// Why the last run of `page` left nothing to export: what the page says
    /// about it, or a few words.
    fn no_result_reason(&self, page: ActiveTest) -> &str {
        use ActiveTest::*;
        if self.running_pages().contains(&page) {
            return "still running, nothing to judge yet";
        }
        match page {
            PollingRate | Stutter => "too little fast movement to time the reports",
            ClickResponse | ClickSticky | DoubleClick => "no click in the test area was counted",
            LiftOff => "no lift was counted",
            ScrollWheel => "no wheel notch was counted",
            Dpi => {
                let said = self.dpi_panel.not_recorded();
                said.unwrap_or("no measurement was recorded")
            }
            AngleSnap => "no line was judged",
            Acceleration => "too few slow and fast passes to compare",
            Jitter => "every sample was set aside",
            Dashboard | AutoTest => "it was not finished",
        }
    }

    fn collect_results(&self) -> TestResultsExport {
        let mut results = TestResultsExport {
            export_info: ExportInfo::new(),
            polling_rate: self.polling_panel.export(),
            stutter: self.stutter_panel.export(),
            click_response: self.click_panel.export_response(),
            click_sticky: self.click_panel.export_sticky(),
            liftoff: self.click_panel.export_liftoff(),
            jitter: self.jitter_panel.export(),
            double_click: self.double_click_panel.export(),
            dpi: self.dpi_panel.export(),
            acceleration: self.accel_panel.export_accel(),
            angle_snap: self.accel_panel.export_angle(),
            scroll: self.scroll_panel.export(),
            auto_diagnostics: self.auto_test_panel.report().cloned().map(Into::into),
            test_runs: Vec::new(),
            tests_without_result: Vec::new(),
            reports_lost: self.reports_lost(),
        };
        let mut mice: Vec<&MeasuredMouse> = Vec::new();
        for ((name, has_results), (page, page_name)) in results.tests().into_iter().zip(TEST_PAGES)
        {
            debug_assert_eq!(name, page_name);
            let run = self.run_log.run(page);
            let export = run.map(|run| TestRun {
                test: name.to_string(),
                started: run.started.clone(),
                devices: run.mice.iter().map(|m| m.info.clone()).collect(),
            });
            match (export, has_results) {
                (Some(run), true) => results.test_runs.push(run),
                (Some(run), false) => {
                    let reason = self.no_result_reason(page).to_string();
                    let without = TestWithoutResult { run, reason };
                    results.tests_without_result.push(without);
                }
                (None, true) => {}
                (None, false) => results.export_info.tests_not_run.push(name.to_string()),
            }
            for mouse in run.filter(|_| has_results).iter().flat_map(|r| &r.mice) {
                if !mice.iter().any(|m| m.is(mouse)) {
                    mice.push(mouse);
                }
            }
        }
        let devices = mice.into_iter().map(|m| m.info.clone()).collect();
        results.export_info.set_devices(devices);
        results
    }

    /// Ask where to save the results of every test, and save them.
    fn export(&mut self, format: ExportFormat) {
        match format {
            ExportFormat::Json => self.export_json(),
            ExportFormat::Csv => self.export_csv(),
        }
    }

    fn export_json(&mut self) {
        let results = self.collect_results();
        match results.to_json() {
            Ok(json) => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Export Results as JSON")
                    .set_file_name("mouse-trap-results.json")
                    .add_filter("JSON", &["json"])
                    .save_file()
                {
                    match std::fs::write(&path, json) {
                        Ok(_) => {
                            self.export_status = Some(format!("Exported to {}", path.display()))
                        }
                        Err(e) => self.export_status = Some(format!("Error: {}", e)),
                    }
                }
            }
            Err(e) => self.export_status = Some(format!("Error: {}", e)),
        }
    }

    fn export_csv(&mut self) {
        let results = self.collect_results();
        let csv = results.to_csv();
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Export Results as CSV")
            .set_file_name("mouse-trap-results.csv")
            .add_filter("CSV", &["csv"])
            .save_file()
        {
            match std::fs::write(&path, csv) {
                Ok(_) => self.export_status = Some(format!("Exported to {}", path.display())),
                Err(e) => self.export_status = Some(format!("Error: {}", e)),
            }
        }
    }

    fn render_sidebar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("sidebar")
            .resizable(false)
            .default_size(200.0)
            .frame(
                egui::Frame::new()
                    .fill(ThemeColors::sidebar_bg())
                    .stroke(egui::Stroke::new(1.0, ThemeColors::border())),
            )
            .show(ui, |ui| {
                egui::Panel::bottom("sidebar_export")
                    .resizable(false)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 12)))
                    .show(ui, |ui| self.render_export(ui));

                // What does not fit above it scrolls
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.add_space(20.0);

                        // Logo/Title with mouse head icon
                        ui.vertical_centered(|ui| {
                            // Draw mouse head icon (1 big circle + 2 ear circles)
                            let icon_size = 40.0;
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(icon_size, icon_size),
                                egui::Sense::hover(),
                            );
                            let painter = ui.painter();
                            let center = rect.center();

                            // Main head circle
                            let head_radius = 14.0;
                            painter.circle_filled(center, head_radius, ThemeColors::accent());

                            // Left ear
                            let ear_radius = 7.0;
                            let ear_offset_x = 12.0;
                            let ear_offset_y = -10.0;
                            painter.circle_filled(
                                egui::pos2(center.x - ear_offset_x, center.y + ear_offset_y),
                                ear_radius,
                                ThemeColors::accent(),
                            );

                            // Right ear
                            painter.circle_filled(
                                egui::pos2(center.x + ear_offset_x, center.y + ear_offset_y),
                                ear_radius,
                                ThemeColors::accent(),
                            );
                        });

                        ui.add_space(24.0);

                        // Separator with gradient look
                        ui.horizontal(|ui| {
                            ui.add_space(20.0);
                            let rect = ui.available_rect_before_wrap();
                            let painter = ui.painter();
                            painter.line_segment(
                                [
                                    egui::pos2(rect.left(), rect.top()),
                                    egui::pos2(rect.right() - 20.0, rect.top()),
                                ],
                                egui::Stroke::new(1.0, ThemeColors::border()),
                            );
                            ui.add_space(ui.available_width());
                        });

                        ui.add_space(16.0);

                        // Navigation section
                        ui.horizontal(|ui| {
                            ui.add_space(16.0);
                            ui.label(
                                egui::RichText::new("NAVIGATION")
                                    .size(10.0)
                                    .strong()
                                    .color(ThemeColors::text_muted()),
                            );
                        });
                        ui.add_space(8.0);

                        self.nav_button(ui, "Dashboard", ActiveTest::Dashboard, true);
                        self.nav_button(ui, "Auto Diagnostics", ActiveTest::AutoTest, false);

                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            ui.add_space(16.0);
                            ui.label(
                                egui::RichText::new("CORE TESTS")
                                    .size(10.0)
                                    .strong()
                                    .color(ThemeColors::text_muted()),
                            );
                        });
                        ui.add_space(8.0);

                        self.nav_button(ui, "Polling Rate", ActiveTest::PollingRate, false);
                        self.nav_button(ui, "Stutter Detection", ActiveTest::Stutter, false);
                        self.nav_button(ui, "Click Response", ActiveTest::ClickResponse, false);
                        self.nav_button(ui, "Click Stickiness", ActiveTest::ClickSticky, false);
                        self.nav_button(ui, "Lift-Off Jump", ActiveTest::LiftOff, false);
                        self.nav_button(ui, "Scroll Wheel", ActiveTest::ScrollWheel, false);

                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            ui.add_space(16.0);
                            ui.label(
                                egui::RichText::new("ADVANCED TESTS")
                                    .size(10.0)
                                    .strong()
                                    .color(ThemeColors::text_muted()),
                            );
                        });
                        ui.add_space(8.0);

                        self.nav_button(ui, "DPI Accuracy", ActiveTest::Dpi, false);
                        self.nav_button(ui, "Angle Snapping", ActiveTest::AngleSnap, false);
                        self.nav_button(ui, "Acceleration", ActiveTest::Acceleration, false);
                        self.nav_button(ui, "Double-Click", ActiveTest::DoubleClick, false);
                        self.nav_button(ui, "Jitter Test", ActiveTest::Jitter, false);
                    });
            });
    }

    /// The end of the sidebar: always in view, however low the window.
    fn render_export(&mut self, ui: &mut egui::Ui) {
        ui.label(
            egui::RichText::new("EXPORT RESULTS")
                .size(10.0)
                .strong()
                .color(ThemeColors::text_muted()),
        );
        ui.add_space(4.0);

        // Disabled during Auto Diagnostics: the file dialog blocks the window
        // while the step timer runs.
        let export_enabled = !self.auto_test_panel.is_running();
        ui.horizontal(|ui| {
            for (format, hint) in [
                (ExportFormat::Json, "Export all results to JSON"),
                (ExportFormat::Csv, "Export all results to CSV"),
            ] {
                let button = egui::Button::new(
                    egui::RichText::new(format.name())
                        .size(11.0)
                        .color(ThemeColors::accent()),
                )
                .fill(ThemeColors::accent_dim())
                .stroke(egui::Stroke::new(1.0, ThemeColors::accent()))
                .corner_radius(6.0)
                .min_size(egui::vec2(50.0, 28.0));
                if ui
                    .add_enabled(export_enabled, button)
                    .on_hover_text(hint)
                    .on_disabled_hover_text("Finish or abort Auto Diagnostics first")
                    .clicked()
                {
                    self.export(format);
                }
            }
        });

        // Where the file went. A path has no spaces to break at, and wraps
        // anywhere.
        if let Some(status) = &self.export_status {
            let color = if status.starts_with("Error") {
                egui::Color32::RED
            } else {
                ThemeColors::success()
            };
            ui.add_space(4.0);
            ui.label(egui::RichText::new(status).size(10.0).color(color));
        }
        ui.add_space(4.0);

        let about = egui::Button::new(
            egui::RichText::new("About")
                .size(12.0)
                .color(ThemeColors::text_secondary()),
        )
        .fill(ThemeColors::bg_glass())
        .stroke(egui::Stroke::new(1.0, ThemeColors::border()))
        .corner_radius(8.0)
        .min_size(egui::vec2(60.0, 28.0));
        if ui.add(about).clicked() {
            self.show_about = true;
        }
    }

    fn nav_button(&mut self, ui: &mut egui::Ui, label: &str, test: ActiveTest, _is_home: bool) {
        let selected = self.active_test == test;

        ui.horizontal(|ui| {
            ui.add_space(12.0);

            let (bg_fill, stroke, text_color) = if selected {
                (
                    ThemeColors::sidebar_selected(),
                    egui::Stroke::new(1.0, ThemeColors::accent()),
                    ThemeColors::accent(),
                )
            } else {
                (
                    egui::Color32::TRANSPARENT,
                    egui::Stroke::NONE,
                    ThemeColors::text_secondary(),
                )
            };

            let button = egui::Button::new(egui::RichText::new(label).size(13.0).color(text_color))
                .fill(bg_fill)
                .stroke(stroke)
                .corner_radius(8.0)
                .min_size(egui::vec2(172.0, 32.0));

            let response = ui.add(button);

            if response.hovered() && !selected {
                // Draw hover effect
                let rect = response.rect;
                ui.painter().rect_filled(
                    rect,
                    8.0,
                    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 5),
                );
            }

            if response.clicked() {
                self.active_test = test;
            }

            // Accent indicator for selected item
            if selected {
                let rect = response.rect;
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(rect.left(), rect.top() + 6.0),
                        egui::vec2(3.0, rect.height() - 12.0),
                    ),
                    2.0,
                    ThemeColors::accent(),
                );
            }
        });

        ui.add_space(2.0);
    }

    fn render_dashboard(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::heading_style("Welcome to Mouse TRAP"));
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(
                "Test Response And Positioning — precision diagnostics for your mouse.",
            )
            .color(ThemeColors::text_secondary()),
        );

        ui.add_space(28.0);

        // Auto diagnostics call-to-action
        ui.label(theme::subheading_style("CHECK-UP"));
        ui.add_space(12.0);
        theme::card_frame(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("🔍").size(28.0));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new("Auto Diagnostics")
                            .strong()
                            .size(15.0)
                            .color(ThemeColors::text_primary()),
                    );
                    ui.label(
                        egui::RichText::new(
                            "One-minute guided check-up that looks for faults by itself: phantom input, stutters, switch bounce, lost clicks, sticky buttons, scroll skips and lift-off jumps.",
                        )
                        .size(12.0)
                        .color(ThemeColors::text_muted()),
                    );
                    ui.add_space(8.0);
                    let btn = egui::Button::new(
                        egui::RichText::new("Run Check-up")
                            .size(12.0)
                            .color(ThemeColors::text_primary()),
                    )
                    .fill(ThemeColors::accent())
                    .corner_radius(6.0)
                    .min_size(egui::vec2(110.0, 28.0));
                    if ui.add(btn).clicked() {
                        self.active_test = ActiveTest::AutoTest;
                    }
                });
            });
        });

        ui.add_space(28.0);

        // Quick start section
        ui.label(theme::subheading_style("QUICK START"));
        ui.add_space(12.0);

        const CARDS: [(&str, &str, &str, ActiveTest); 6] = [
            (
                "Polling Rate",
                "Measure your mouse's polling rate in Hz",
                "⚡",
                ActiveTest::PollingRate,
            ),
            (
                "Stutter Test",
                "Detect movement irregularities",
                "📊",
                ActiveTest::Stutter,
            ),
            (
                "Click Response",
                "Measure hold time and speed, look for lost clicks",
                "🖱",
                ActiveTest::ClickResponse,
            ),
            (
                "Jitter Test",
                "Measure sensor noise at rest",
                "〰",
                ActiveTest::Jitter,
            ),
            (
                "DPI Accuracy",
                "Verify your DPI settings",
                "🎯",
                ActiveTest::Dpi,
            ),
            (
                "Double-Click",
                "Detect switch issues",
                "👆",
                ActiveTest::DoubleClick,
            ),
        ];
        // As many next to each other as fit, up to three
        let fit = (ui.available_width() + CARD_GAP) / (CARD_WIDTH + CARD_GAP);
        let columns = (fit as usize).clamp(1, 3);
        egui::Grid::new("quick_start_grid")
            .spacing([CARD_GAP, CARD_GAP])
            .striped(false)
            .show(ui, |ui| {
                for row in CARDS.chunks(columns) {
                    for &(title, description, icon, test) in row {
                        self.test_card(ui, title, description, icon, test);
                    }
                    ui.end_row();
                }
            });

        ui.add_space(32.0);

        // System info
        ui.label(theme::subheading_style("SYSTEM INFO"));
        ui.add_space(12.0);

        let status = input_source_status(self.input_bridge.as_ref().ok_or(self.no_raw_input));

        theme::glass_frame(ui).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(theme::metric_label_style("PLATFORM"));
                    ui.label(
                        egui::RichText::new(std::env::consts::OS.to_uppercase())
                            .size(16.0)
                            .strong()
                            .color(ThemeColors::text_primary()),
                    );
                });
                ui.add_space(40.0);
                ui.vertical(|ui| {
                    ui.label(theme::metric_label_style("ARCHITECTURE"));
                    ui.label(
                        egui::RichText::new(std::env::consts::ARCH.to_uppercase())
                            .size(16.0)
                            .strong()
                            .color(ThemeColors::text_primary()),
                    );
                });
                ui.add_space(40.0);
                ui.vertical(|ui| {
                    ui.label(theme::metric_label_style("INPUT SOURCE"));
                    ui.label(
                        egui::RichText::new(status.headline)
                            .size(16.0)
                            .strong()
                            .color(if status.raw {
                                ThemeColors::success()
                            } else {
                                egui::Color32::YELLOW
                            }),
                    );
                });
            });
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(&status.detail)
                    .size(11.0)
                    .color(ThemeColors::text_muted()),
            );
            if let Some(warning) = &status.warning {
                ui.label(
                    egui::RichText::new(format!(
                        "{warning} If you are testing a different mouse, select it below."
                    ))
                    .size(11.0)
                    .color(egui::Color32::YELLOW),
                );
            }
            if let Some(hint) = &status.permission_hint {
                ui.label(
                    egui::RichText::new(hint)
                        .size(11.0)
                        .color(egui::Color32::YELLOW),
                );
            }
            if let Some(bridge) = self.input_bridge.as_mut() {
                ui.add_space(8.0);
                device_picker(ui, bridge);
            }
        });
    }

    fn test_card(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        description: &str,
        icon: &str,
        test: ActiveTest,
    ) {
        theme::card_frame(ui).show(ui, |ui| {
            ui.set_min_size(egui::vec2(200.0, 110.0));
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(icon).size(20.0));
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(title)
                            .strong()
                            .size(15.0)
                            .color(ThemeColors::text_primary()),
                    );
                });
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(description)
                        .size(12.0)
                        .color(ThemeColors::text_muted()),
                );
                ui.add_space(12.0);

                let btn = egui::Button::new(
                    egui::RichText::new("Start Test")
                        .size(12.0)
                        .color(ThemeColors::accent()),
                )
                .fill(ThemeColors::accent_dim())
                .stroke(egui::Stroke::new(1.0, ThemeColors::accent()))
                .corner_radius(6.0)
                .min_size(egui::vec2(90.0, 28.0));

                if ui.add(btn).clicked() {
                    self.active_test = test;
                }
            });
        });
    }

    fn render_about_window(&mut self, ctx: &egui::Context) {
        egui::Window::new("About Mouse TRAP")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(
                egui::Frame::new()
                    .fill(ThemeColors::bg_panel())
                    .stroke(egui::Stroke::new(1.0, ThemeColors::border()))
                    .corner_radius(12)
                    .inner_margin(24)
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 8],
                        blur: 24,
                        spread: 0,
                        color: egui::Color32::from_rgba_unmultiplied(0, 0, 0, 100),
                    }),
            )
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    // Draw mouse head icon in About dialog
                    let icon_size = 50.0;
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(icon_size, icon_size),
                        egui::Sense::hover(),
                    );
                    let painter = ui.painter();
                    let center = rect.center();

                    // Main head circle
                    let head_radius = 18.0;
                    painter.circle_filled(center, head_radius, ThemeColors::accent());

                    // Left ear
                    let ear_radius = 9.0;
                    let ear_offset_x = 15.0;
                    let ear_offset_y = -12.0;
                    painter.circle_filled(
                        egui::pos2(center.x - ear_offset_x, center.y + ear_offset_y),
                        ear_radius,
                        ThemeColors::accent(),
                    );

                    // Right ear
                    painter.circle_filled(
                        egui::pos2(center.x + ear_offset_x, center.y + ear_offset_y),
                        ear_radius,
                        ThemeColors::accent(),
                    );

                    ui.add_space(8.0);

                    ui.label(
                        egui::RichText::new("Mouse TRAP")
                            .size(24.0)
                            .strong()
                            .color(ThemeColors::accent()),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new("Test Response And Positioning")
                            .size(12.0)
                            .color(ThemeColors::text_secondary()),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("Version 0.1.0")
                            .size(12.0)
                            .color(ThemeColors::text_muted()),
                    );
                    ui.add_space(16.0);

                    ui.label(
                        egui::RichText::new("Test Response And Positioning")
                            .color(ThemeColors::text_secondary()),
                    );

                    ui.add_space(16.0);

                    theme::glass_frame(ui).show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new("Features")
                                    .strong()
                                    .color(ThemeColors::text_primary()),
                            );
                            ui.add_space(8.0);
                            for feature in [
                                "Polling rate monitoring",
                                "Stutter detection with graphs",
                                "Click hold time and rate, lost clicks",
                                "DPI accuracy verification",
                                "Sensor jitter analysis",
                            ] {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("•").color(ThemeColors::accent()));
                                    ui.label(
                                        egui::RichText::new(feature)
                                            .color(ThemeColors::text_secondary()),
                                    );
                                });
                            }
                        });
                    });

                    ui.add_space(20.0);

                    let close_btn = egui::Button::new(
                        egui::RichText::new("Close").color(ThemeColors::text_primary()),
                    )
                    .fill(ThemeColors::accent())
                    .corner_radius(8)
                    .min_size(egui::vec2(100.0, 32.0));

                    if ui.add(close_btn).clicked() {
                        self.show_about = false;
                    }

                    // Hidden message
                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("MERRY CHRISTMAS // TO: XANDER FROM: DAD")
                            .size(8.0)
                            .color(egui::Color32::from_rgba_unmultiplied(80, 80, 80, 60)),
                    );
                });
            });
    }
}

/// What the Dashboard says about where test input comes from.
struct InputSourceStatus {
    headline: &'static str,
    /// Raw input from a device is in use.
    raw: bool,
    detail: String,
    /// The measured device is not the one moving the pointer.
    warning: Option<String>,
    /// Some mouse could not be opened for lack of permission: how to fix it.
    permission_hint: Option<String>,
}

/// Shown when a mouse-capable device could not be opened (Linux: the user
/// is not in the `input` group). Another device being readable says nothing
/// about the mouse being tested, so this is shown whenever one is denied.
fn permission_hint(unreadable: usize) -> Option<String> {
    (unreadable > 0).then(|| {
        format!(
            "{unreadable} mouse device(s) cannot be read: permission denied. If the mouse you are testing is one of them, it needs your permission. {INPUT_GROUP_ADVICE}"
        )
    })
}

/// The test pages and their names in the export.
const TEST_PAGES: [(ActiveTest, &str); 12] = [
    (ActiveTest::AutoTest, "Auto Diagnostics"),
    (ActiveTest::PollingRate, "Polling Rate"),
    (ActiveTest::Stutter, "Stutter"),
    (ActiveTest::ClickResponse, "Click Response"),
    (ActiveTest::ClickSticky, "Click Sticky"),
    (ActiveTest::LiftOff, "Lift-Off"),
    (ActiveTest::ScrollWheel, "Scroll"),
    (ActiveTest::Dpi, "DPI"),
    (ActiveTest::AngleSnap, "Angle Snap"),
    (ActiveTest::Acceleration, "Acceleration"),
    (ActiveTest::DoubleClick, "Double-Click"),
    (ActiveTest::Jitter, "Jitter"),
];

/// The last run of a page.
#[derive(Debug, Clone, PartialEq)]
struct PageRun {
    started: String,
    /// One, or several where samples of earlier runs are still on the page.
    mice: Vec<MeasuredMouse>,
}

/// Remembers which mouse each page's results come from: they stay on the
/// page, and in the export, after another mouse is chosen.
#[derive(Default)]
struct RunLog {
    /// Pages whose test was running in the last frame.
    was_running: Vec<ActiveTest>,
    runs: Vec<(ActiveTest, PageRun)>,
}

impl RunLog {
    /// Update once per frame with the pages whose test is running and the
    /// mouse measured. DPI Accuracy and Jitter collect the samples of several
    /// runs until they are cleared, so the mice of those runs stay listed.
    fn update(&mut self, running: &[ActiveTest], mouse: &MeasuredMouse) {
        for &page in running {
            if self.was_running.contains(&page) {
                continue;
            }
            let mut mice = Vec::new();
            if matches!(page, ActiveTest::Dpi | ActiveTest::Jitter) {
                mice.extend(self.run(page).into_iter().flat_map(|r| r.mice.clone()));
            }
            mice.retain(|m| !m.is(mouse));
            mice.push(mouse.clone());
            let started = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
            self.runs.retain(|(p, _)| *p != page);
            self.runs.push((page, PageRun { started, mice }));
        }
        self.was_running = running.to_vec();
    }

    /// The run of `page` goes on with another mouse, having measured nothing
    /// with the one it started with.
    fn run_is_of(&mut self, page: ActiveTest, mouse: &MeasuredMouse) {
        for (_, run) in self.runs.iter_mut().filter(|(p, _)| *p == page) {
            run.mice = vec![mouse.clone()];
        }
    }

    fn mouse_renamed(&mut self, renamed: &Renamed) {
        for mouse in self.runs.iter_mut().flat_map(|(_, run)| &mut run.mice) {
            mouse.renamed(renamed);
        }
    }

    /// The user cleared the results of `page`. A test still running counts
    /// as a new run.
    fn forget(&mut self, page: ActiveTest) {
        self.runs.retain(|(p, _)| *p != page);
        self.was_running.retain(|p| *p != page);
    }

    fn run(&self, page: ActiveTest) -> Option<&PageRun> {
        self.runs.iter().find(|(p, _)| *p == page).map(|(_, r)| r)
    }
}

/// Shown on a test's page when some of the measured mouse's reports were
/// lost while the test ran.
const LOST_REPORTS_WARNING: &str = "Some reports from the mouse were lost during this test: the computer did not read them in time (it was busy). Nothing was timed across them, but clicks or movement in them are missing from the results - run the test again to confirm.";

/// Pages whose running test takes the mouse's input whichever page is
/// shown; every other test only sees input while its page is shown.
const BACKGROUND_PAGES: [ActiveTest; 2] = [ActiveTest::AutoTest, ActiveTest::Jitter];

/// Remembers which test pages lost some of the measured mouse's reports
/// (the system dropped them, see `InputBridge::gaps`) during their test's
/// run, until that test runs again.
#[derive(Default)]
struct LostReportsNotice {
    /// Pages whose test was running in the last frame.
    was_running: Vec<ActiveTest>,
    pages: Vec<ActiveTest>,
}

impl LostReportsNotice {
    /// Update once per frame with the pages whose test is running, the page
    /// shown and whether reports were lost this frame. Only a running test
    /// that took this frame's input is flagged: the one on the page shown,
    /// and Auto Diagnostics and Jitter, which take input on any page. Old
    /// results on a page whose test is not running are left alone.
    fn update(&mut self, running: &[ActiveTest], shown: ActiveTest, lost: bool) {
        // A test that starts again starts without the notice
        let was_running = std::mem::replace(&mut self.was_running, running.to_vec());
        self.pages
            .retain(|page| was_running.contains(page) || !running.contains(page));
        if !lost {
            return;
        }
        for &page in running {
            let took_input = page == shown || BACKGROUND_PAGES.contains(&page);
            if took_input && !self.pages.contains(&page) {
                self.pages.push(page);
            }
        }
    }

    /// The user cleared the results of `page`.
    fn forget(&mut self, page: ActiveTest) {
        self.pages.retain(|p| *p != page);
    }

    fn applies_to(&self, page: ActiveTest) -> bool {
        self.pages.contains(&page)
    }
}

const FRAMEWORK_HEADLINE: &str = "FRAMEWORK (REDUCED ACCURACY)";
const FRAMEWORK_EXPLAINED: &str =
    "tests use framework input (frame-rate limited, after OS acceleration)";

/// `bridge` is why there is none, if so.
fn input_source_status(bridge: Result<&InputBridge, NoRawInput>) -> InputSourceStatus {
    let bridge = match bridge {
        Ok(bridge) => bridge,
        Err(reason) => {
            return InputSourceStatus {
                headline: FRAMEWORK_HEADLINE,
                raw: false,
                detail: format!("{}\nFor now {FRAMEWORK_EXPLAINED}.", reason.explain()),
                warning: None,
                permission_hint: None,
            }
        }
    };
    let hint = permission_hint(bridge.unreadable_mice());
    if let Some(device) = bridge.active_device() {
        let detail = if bridge.choice() == DeviceChoice::Auto {
            format!(
                "Measuring {}: the mouse you last moved or clicked (kept while a test runs).",
                device.label()
            )
        } else {
            format!("Measuring {}, as selected below.", device.label())
        };
        return InputSourceStatus {
            headline: "RAW INPUT",
            raw: true,
            detail,
            warning: pointer_mismatch_warning(bridge),
            permission_hint: hint,
        };
    }
    let detail = if bridge.choice() == DeviceChoice::Pointer {
        format!("Pointer input selected: {FRAMEWORK_EXPLAINED}.")
    } else if let Some(reason) = bridge.without_mouse() {
        // Mice that may not be opened have their own hint below
        let reason = match reason {
            NoRawInput::Denied(_) => "No mouse can be read directly.".to_string(),
            _ => reason.explain(),
        };
        format!(
            "{reason} For now {FRAMEWORK_EXPLAINED}. A mouse plugged in later is picked up automatically."
        )
    } else if bridge.pointer_mismatch() {
        format!(
            "The pointer is moving but no readable mouse is: the device in use (touchpad, tablet, remote session) cannot be read directly, so {FRAMEWORK_EXPLAINED}."
        )
    } else {
        format!(
            "Raw input is ready on {} device(s). Move or click the mouse you want to test to select it; until then {FRAMEWORK_EXPLAINED}.",
            bridge.devices().len()
        )
    };
    InputSourceStatus {
        headline: FRAMEWORK_HEADLINE,
        raw: false,
        detail,
        warning: None,
        permission_hint: hint,
    }
}

/// Why no mouse is measured and what to do, in a line for the test pages:
/// [`input_source_status`] on the Dashboard has the details. None while one
/// is measured.
fn why_no_raw_input(bridge: Result<&InputBridge, NoRawInput>) -> Option<&'static str> {
    const DENIED: &str =
        "The mouse cannot be read: permission denied. The Dashboard says how to allow it.";
    let reason = match bridge {
        Err(reason) => Some(reason),
        Ok(bridge) if bridge.is_delivering() => return None,
        Ok(bridge) if bridge.choice() == DeviceChoice::Pointer => {
            return Some("Pointer input is chosen on the Dashboard. To test a mouse, set Measure there to Auto.");
        }
        Ok(bridge) => bridge.without_mouse(),
    };
    Some(match (reason, bridge) {
        (Some(NoRawInput::Denied(_)), _) => DENIED,
        (Some(NoRawInput::NoMouse), _) => {
            "No mouse is connected, or it is switched off, asleep or out of battery."
        }
        (Some(NoRawInput::NoInputDevices), _) => {
            "Programs cannot read any input device here. The Dashboard says why."
        }
        (Some(NoRawInput::RegistrationFailed), _) => {
            "Windows did not give this program raw mouse input. The Dashboard says what to do."
        }
        (Some(NoRawInput::Unsupported), _) => {
            "Mouse TRAP cannot read a mouse directly on this system."
        }
        // The pointer moves, but no mouse that can be read does
        (None, Ok(bridge)) if bridge.pointer_mismatch() && bridge.unreadable_mice() > 0 => DENIED,
        (None, Ok(bridge)) if bridge.pointer_mismatch() => {
            "What moves the pointer (touchpad, tablet, remote session) cannot be read directly. Use a mouse to test it."
        }
        (None, _) => "Move or click the mouse you want to test.",
    })
}

/// Warning shown while the pointer moves but the measured device does not.
fn pointer_mismatch_warning(bridge: &InputBridge) -> Option<String> {
    let device = bridge.active_device()?;
    bridge.pointer_mismatch().then(|| {
        format!(
            "The pointer is moving but the measured device, {}, is not reporting it.",
            device.label()
        )
    })
}

/// Combo box choosing which device the tests measure.
fn device_picker(ui: &mut egui::Ui, bridge: &mut InputBridge) {
    const AUTO: &str = "Auto (the mouse you move or click)";
    const POINTER: &str = "Pointer (framework input)";
    let mut choice = bridge.choice();
    let selected = match choice {
        DeviceChoice::Auto => AUTO.to_string(),
        DeviceChoice::Device(id) => bridge
            .devices()
            .iter()
            .find(|d| d.id == id)
            .map_or_else(|| AUTO.to_string(), |d| d.label()),
        DeviceChoice::Pointer => POINTER.to_string(),
    };
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Measure:")
                .size(12.0)
                .color(ThemeColors::text_secondary()),
        );
        egui::ComboBox::from_id_salt("input_device_choice")
            .selected_text(selected)
            .width(320.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut choice, DeviceChoice::Auto, AUTO);
                for device in bridge.devices() {
                    ui.selectable_value(
                        &mut choice,
                        DeviceChoice::Device(device.id),
                        device.label(),
                    );
                }
                ui.selectable_value(&mut choice, DeviceChoice::Pointer, POINTER);
            });
    });
    if choice != bridge.choice() {
        bridge.set_choice(choice);
    }
}

impl eframe::App for MouseTestKitApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        // Poll raw input events from the background thread (once per frame).
        // Use a local variable so the borrow checker doesn't conflict with &mut self in the closure.
        let pointer_moved = ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
        let dpi_before = self.dpi_panel.dpi_setting();
        let frame_events = self.poll_input(pointer_moved);
        if self.dpi_panel.dpi_setting() != dpi_before {
            // Another mouse is measured: a DPI still in its field was typed
            // for the last one, and would be taken for this one as soon as
            // the field loses the keyboard
            ctx.memory_mut(|memory| memory.stop_text_input());
            forget_typed_text(ctx);
        }
        let reports_lost = self
            .input_bridge
            .as_ref()
            .is_some_and(|bridge| !bridge.gaps().is_empty());
        let running_pages = self.running_pages();
        self.lost_reports
            .update(&running_pages, self.active_test, reports_lost);
        // Raw input is used only while a device is actually being measured;
        // until then (and when pointer input is chosen) panels use framework
        // input and say so.
        let has_bridge = self
            .input_bridge
            .as_ref()
            .is_some_and(InputBridge::is_delivering);
        let why_no_raw_input =
            why_no_raw_input(self.input_bridge.as_ref().ok_or(self.no_raw_input));
        let mismatch_warning = self
            .input_bridge
            .as_ref()
            .and_then(pointer_mismatch_warning);

        // The auto diagnostics engine and a jitter sample must see every
        // frame's events even while another panel is displayed.
        self.auto_test_panel
            .process_input(ctx, &frame_events, has_bridge);
        self.jitter_panel
            .process_input(ctx, &frame_events, has_bridge);

        // Check if any panel settings changed and mark config dirty
        if self.stutter_panel.settings_changed()
            || self.dpi_panel.settings_changed()
            || self.double_click_panel.settings_changed()
        {
            self.config_dirty_since = Some(Instant::now());
        }

        // Save config once changes have settled
        self.save_config_if_needed(false);

        // Render sidebar
        self.render_sidebar(ui);

        let raw_events = &frame_events;
        // Checks that measure in mm use the DPI the user gave on any of
        // their pages, kept by the DPI Accuracy page. Until the user has
        // given one they assume 800 and say so.
        let dpi = self.dpi_panel.dpi_setting();
        self.jitter_panel.set_dpi(dpi);

        // Render main content with styled central panel
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(ThemeColors::bg_dark())
                    .inner_margin(24),
            )
            .show(ui, |ui| {
                // Test pages say when the measured device is not the one
                // moving the pointer (the Dashboard has its own notice)
                if let Some(warning) = &mismatch_warning {
                    if self.active_test != ActiveTest::Dashboard {
                        ui.label(
                            egui::RichText::new(format!(
                                "{warning} Choose the mouse you are testing on the Dashboard."
                            ))
                            .size(11.0)
                            .color(egui::Color32::YELLOW),
                        );
                        ui.add_space(8.0);
                    }
                }
                if self.lost_reports.applies_to(self.active_test) {
                    ui.label(
                        egui::RichText::new(LOST_REPORTS_WARNING)
                            .size(11.0)
                            .color(egui::Color32::YELLOW),
                    );
                    ui.add_space(8.0);
                }
                if self.active_test != ActiveTest::Dashboard {
                    ui.label(
                        egui::RichText::new(self.mouse_line(self.active_test))
                            .weak()
                            .size(11.0),
                    );
                    // A scope counts as one widget with and without the
                    // text. A text on its own would, when it comes or goes,
                    // renumber the fields below and take the keyboard from
                    // the one being typed in.
                    let notices = why_no_raw_input.map(str::to_owned);
                    ui.scope(|ui| {
                        for text in notices.into_iter().chain(self.dpi_notice()) {
                            ui.label(
                                egui::RichText::new(text)
                                    .size(11.0)
                                    .color(egui::Color32::YELLOW),
                            );
                        }
                    });
                    ui.add_space(4.0);
                }
                // Each page is scrolled by itself: it must not open where the one
                // before was left, with its Start button out of view
                let pages = egui::ScrollArea::both().id_salt(self.active_test as u8);
                pages.show(ui, |ui| match self.active_test {
                    ActiveTest::Dashboard => self.render_dashboard(ui),
                    ActiveTest::AutoTest => {
                        self.auto_test_panel.set_dpi(dpi);
                        self.auto_test_panel.set_device(self.measured_mouse().info);
                        self.auto_test_panel.ui(ui, ctx, has_bridge);
                        self.dpi_panel.set_dpi_setting(self.auto_test_panel.dpi());
                        if let Some(format) = self.auto_test_panel.take_export() {
                            self.export(format);
                        }
                    }
                    ActiveTest::PollingRate => {
                        self.polling_panel.ui(ui, ctx, raw_events, has_bridge)
                    }
                    ActiveTest::Stutter => {
                        // Results of another mouse keep being judged by
                        // that mouse's DPI
                        if self.results_are_of_measured_mouse(ActiveTest::Stutter) {
                            self.stutter_panel.set_dpi(dpi.known());
                            let liftable = self.auto_test_panel.liftable();
                            self.stutter_panel.set_liftable(liftable);
                        }
                        self.stutter_panel.ui(ui, ctx, raw_events, has_bridge)
                    }
                    ActiveTest::ClickResponse => self
                        .click_panel
                        .ui_response(ui, ctx, raw_events, has_bridge),
                    ActiveTest::ClickSticky => {
                        self.click_panel.ui_sticky(ui, ctx, raw_events, has_bridge)
                    }
                    ActiveTest::LiftOff => {
                        self.click_panel.set_liftoff_dpi(dpi);
                        self.click_panel.ui_liftoff(ui, ctx, raw_events, has_bridge);
                        self.dpi_panel
                            .set_dpi_setting(self.click_panel.liftoff_dpi_setting());
                    }
                    ActiveTest::ScrollWheel => {
                        self.scroll_panel.ui(ui, ctx, raw_events, has_bridge)
                    }
                    ActiveTest::Dpi => self.dpi_panel.ui(ui, ctx, raw_events, has_bridge),
                    ActiveTest::AngleSnap => {
                        self.accel_panel.ui_angle(ui, ctx, raw_events, has_bridge)
                    }
                    ActiveTest::Acceleration => {
                        self.accel_panel.ui_accel(ui, ctx, raw_events, has_bridge)
                    }
                    ActiveTest::DoubleClick => {
                        self.double_click_panel.ui(ui, ctx, raw_events, has_bridge)
                    }
                    ActiveTest::Jitter => {
                        self.jitter_panel.ui(ui, has_bridge);
                        self.dpi_panel.set_dpi_setting(self.jitter_panel.dpi());
                    }
                });
            });

        if take_cleared(ctx) {
            self.run_log.forget(self.active_test);
            self.lost_reports.forget(self.active_test);
        }
        self.note_runs();
        self.note_dpi();
        // Not while it is typed or dragged: 160 on the way to 1600 is no DPI
        if !ctx.text_edit_focused() && !ctx.egui_is_using_pointer() {
            self.jitter_panel.keep_dpi(self.dpi_panel.dpi_setting());
        }

        // About window
        if self.show_about {
            self.render_about_window(ctx);
        }

        // Only request continuous repaints when a test is actively running.
        // While idle, repaint occasionally so the raw-input channel is drained
        // (and devices are picked up) even when the pointer is outside the
        // window.
        if self.any_test_running() {
            ctx.request_repaint();
        } else if self.input_bridge.is_some() {
            ctx.request_repaint_after(IDLE_REPAINT_INTERVAL);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_config_if_needed(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_bridge::{BridgeMessage, RawButton, RawInputKind};
    use mouse_testkit::device::{Connection, DeviceInfo};

    fn device(id: u64, name: &str, location: &str) -> BridgeMessage {
        unit_device(id, name, location, &format!("{name} | {location}"))
    }

    fn unit_device(id: u64, name: &str, location: &str, unit: &str) -> BridgeMessage {
        BridgeMessage::Added(InputDevice {
            id,
            info: DeviceInfo::from_evdev(name, Connection::Unknown, 0, 0),
            location: location.to_string(),
            unit: unit.to_string(),
        })
    }

    fn press(id: u64) -> BridgeMessage {
        BridgeMessage::Event(
            id,
            RawInputEvent {
                kind: RawInputKind::ButtonPress(RawButton::Left),
                timestamp: Instant::now(),
                lost_before: false,
            },
        )
    }

    fn render_dashboard(app: &mut MouseTestKitApp) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            ..Default::default()
        };
        for _ in 0..2 {
            let _ = ctx.run_ui(input.clone(), |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| app.render_dashboard(ui));
            });
        }
    }

    #[test]
    fn dashboard_claims_raw_input_only_while_a_device_delivers() {
        let (mut bridge, sender) = InputBridge::for_test();
        // A laptop: TrackPoint node plus an external mouse, neither used yet
        sender
            .send(device(1, "TPPS/2 TrackPoint", "event10"))
            .unwrap();
        sender.send(device(2, "Gaming Mouse", "event2")).unwrap();
        bridge.poll();
        let status = input_source_status(Ok(&bridge));
        assert!(!status.raw);
        assert_eq!(status.headline, FRAMEWORK_HEADLINE);
        assert!(status.detail.contains("Move or click"), "{}", status.detail);

        // The user clicks with the external mouse
        sender.send(press(2)).unwrap();
        assert_eq!(bridge.poll().len(), 1);
        let status = input_source_status(Ok(&bridge));
        assert!(status.raw);
        assert!(status.detail.contains("Gaming Mouse (event2)"));
        assert!(status.warning.is_none());

        let mut app = MouseTestKitApp::with_parts(Config::default(), Some(bridge));
        render_dashboard(&mut app);

        // Pointer input chosen in the picker
        let bridge = app.input_bridge.as_mut().unwrap();
        bridge.set_choice(DeviceChoice::Pointer);
        let status = input_source_status(Ok(bridge));
        assert!(!status.raw);
        assert!(status.detail.starts_with("Pointer input selected"));
        render_dashboard(&mut app);
    }

    #[test]
    fn unplugging_the_measured_mouse_falls_back_to_framework_input() {
        let (mut bridge, sender) = InputBridge::for_test();
        sender.send(device(5, "USB Mouse", "event5")).unwrap();
        sender.send(press(5)).unwrap();
        bridge.poll();
        assert!(input_source_status(Ok(&bridge)).raw);

        sender.send(BridgeMessage::Removed(5)).unwrap();
        bridge.poll();
        let status = input_source_status(Ok(&bridge));
        assert!(!status.raw);
        assert!(
            status.detail.contains("plugged in later"),
            "{}",
            status.detail
        );
    }

    #[test]
    fn a_denied_mouse_gets_the_group_hint_even_when_another_device_is_readable() {
        // Not in the 'input' group: a virtual device the desktop lets every
        // user open is readable, the real mouse is not
        let (mut bridge, sender) = InputBridge::for_test();
        sender
            .send(device(1, "Virtual pointer", "event20"))
            .unwrap();
        sender.send(BridgeMessage::Unreadable(1)).unwrap();
        bridge.poll();
        let status = input_source_status(Ok(&bridge));
        let hint = status.permission_hint.expect("hint shown");
        assert!(hint.contains("usermod -aG input"), "{}", hint);
        // Still shown once that device is being measured
        sender.send(press(1)).unwrap();
        bridge.poll();
        assert!(input_source_status(Ok(&bridge)).permission_hint.is_some());
        let mut app = MouseTestKitApp::with_parts(Config::default(), Some(bridge));
        render_dashboard(&mut app);

        // Every mouse readable: no hint
        let (mut bridge, sender) = InputBridge::for_test();
        sender.send(device(2, "USB Mouse", "event5")).unwrap();
        sender.send(BridgeMessage::Unreadable(0)).unwrap();
        bridge.poll();
        assert!(input_source_status(Ok(&bridge)).permission_hint.is_none());
    }

    #[test]
    fn lost_reports_are_noted_on_the_running_test_until_the_next_run() {
        use ActiveTest::{AutoTest, Dashboard, Dpi, Stutter};
        let mut notice = LostReportsNotice::default();
        // Lost while nothing runs: not about any test
        notice.update(&[], Stutter, true);
        assert!(!notice.applies_to(Stutter));
        // A clean run is never flagged
        for _ in 0..100 {
            notice.update(&[Stutter], Stutter, false);
        }
        assert!(!notice.applies_to(Stutter));
        // Lost during a Stutter run with Auto Diagnostics going as well
        notice.update(&[AutoTest, Stutter], Stutter, true);
        notice.update(&[], Stutter, false);
        assert!(notice.applies_to(Stutter));
        assert!(notice.applies_to(AutoTest));
        assert!(!notice.applies_to(Dpi));
        // Kept after the run ends, cleared when that test runs again
        notice.update(&[Stutter], Stutter, false);
        assert!(!notice.applies_to(Stutter));
        assert!(notice.applies_to(AutoTest));
        notice.update(&[AutoTest], AutoTest, false);
        assert!(!notice.applies_to(AutoTest));
        // Leaving a running test's page and coming back is not a new run
        notice.update(&[Stutter], Stutter, true);
        notice.update(&[Stutter], Dashboard, false);
        notice.update(&[Stutter], Stutter, false);
        assert!(notice.applies_to(Stutter));
    }

    #[test]
    fn lost_reports_are_only_noted_on_tests_that_took_the_input() {
        use ActiveTest::{AutoTest, Jitter, PollingRate, Stutter};
        let mut notice = LostReportsNotice::default();
        // Auto Diagnostics runs while the user looks at the Stutter page,
        // whose test is not running: its earlier results are not affected
        notice.update(&[AutoTest], Stutter, true);
        assert!(notice.applies_to(AutoTest));
        assert!(!notice.applies_to(Stutter));
        // A jitter sample takes input on any page; a polling run whose page
        // is not shown saw none of it
        notice.update(&[AutoTest, PollingRate, Jitter], Stutter, true);
        assert!(notice.applies_to(Jitter));
        assert!(!notice.applies_to(PollingRate));
        assert!(!notice.applies_to(Stutter));
    }

    fn move_from(id: u64) -> BridgeMessage {
        BridgeMessage::Event(
            id,
            RawInputEvent {
                kind: RawInputKind::Move { dx: 40, dy: 0 },
                timestamp: Instant::now(),
                lost_before: false,
            },
        )
    }

    /// An app measuring "Office Mouse" (1), with "Gaming Mouse" (2) also
    /// connected, and runs started on mouse 1 on several pages; the
    /// Dashboard is shown.
    fn runs_on_mouse_one() -> (MouseTestKitApp, std::sync::mpsc::SyncSender<BridgeMessage>) {
        let (bridge, sender) = InputBridge::for_test();
        sender.send(device(1, "Office Mouse", "event3")).unwrap();
        sender.send(device(2, "Gaming Mouse", "event4")).unwrap();
        sender.send(press(1)).unwrap();
        let mut app = MouseTestKitApp::with_parts(Config::default(), Some(bridge));
        app.poll_input(false);
        assert_eq!(app.measured.as_ref().map(|d| d.id), Some(1));
        app.polling_panel.start_for_test();
        app.stutter_panel.start_for_test();
        app.double_click_panel.start_for_test();
        app.accel_panel.start_accel_for_test();
        app.auto_test_panel.start_for_test(true);
        app.active_test = ActiveTest::Dashboard;
        (app, sender)
    }

    #[test]
    fn choosing_another_mouse_ends_the_runs_on_every_page() {
        // The user pins mouse 2 in the Measure picker while the runs go on
        let (mut app, sender) = runs_on_mouse_one();
        app.input_bridge
            .as_mut()
            .unwrap()
            .set_choice(DeviceChoice::Device(2));
        sender.send(move_from(2)).unwrap();
        assert_eq!(app.poll_input(false).len(), 1);
        assert!(!app.polling_panel.is_running());
        assert!(!app.stutter_panel.is_running());
        assert!(!app.double_click_panel.is_running());
        assert!(!app.accel_panel.is_running());
        // Auto Diagnostics runs on by its clock, judging nothing of mouse 2
        assert!(app.auto_test_panel.is_running());
        let found = app.auto_test_panel.finding_titles_for_test();
        assert!(
            found.iter().any(|t| t == "Input lost during the step"),
            "{:?}",
            found
        );
        // Nothing changes while the same mouse is measured
        app.polling_panel.start_for_test();
        sender.send(move_from(2)).unwrap();
        app.poll_input(false);
        assert!(app.polling_panel.is_running());
    }

    #[test]
    fn another_mouse_taking_over_after_an_unplug_ends_hidden_runs() {
        // Mouse 1 is unplugged and mouse 2 clicked before the next frame:
        // no frame without raw input is ever seen
        let (mut app, sender) = runs_on_mouse_one();
        sender.send(BridgeMessage::Removed(1)).unwrap();
        sender.send(press(2)).unwrap();
        app.poll_input(false);
        assert_eq!(app.measured.as_ref().map(|d| d.id), Some(2));
        assert!(!app.polling_panel.is_running());
        assert!(!app.stutter_panel.is_running());
    }

    #[test]
    fn another_unit_of_the_same_model_is_not_the_auto_runs_mouse() {
        // Two units of one model (same name) in two ports. The run's unit is
        // unplugged and the other one clicked: it is not measured in its
        // place. The run's unit plugged back into its port (a new device)
        // is measured again.
        let name = "HID mouse VID_046D PID_C077";
        let (bridge, sender) = InputBridge::for_test();
        sender
            .send(unit_device(1, name, "instance 7&1a", "unit A"))
            .unwrap();
        sender
            .send(unit_device(2, name, "instance 7&2b", "unit B"))
            .unwrap();
        sender.send(press(1)).unwrap();
        let mut app = MouseTestKitApp::with_parts(Config::default(), Some(bridge));
        app.poll_input(false);
        app.auto_test_panel.start_for_test(true);
        assert!(app.auto_test_panel.on_run_mouse_for_test());
        sender.send(BridgeMessage::Removed(1)).unwrap();
        sender.send(press(2)).unwrap();
        app.poll_input(false);
        assert_eq!(app.measured.as_ref().map(|d| d.id), Some(2));
        assert!(!app.auto_test_panel.on_run_mouse_for_test());
        // Unit A back: pinned on the Dashboard, as the Auto choice keeps B
        sender
            .send(unit_device(3, name, "instance 7&1a", "unit A"))
            .unwrap();
        app.poll_input(false);
        app.input_bridge
            .as_mut()
            .unwrap()
            .set_choice(DeviceChoice::Device(3));
        app.poll_input(false);
        assert_eq!(app.measured.as_ref().map(|d| d.id), Some(3));
        assert!(app.auto_test_panel.on_run_mouse_for_test());
    }

    #[test]
    fn tests_that_share_a_panel_are_noted_on_their_own() {
        use ActiveTest::{AngleSnap, ClickResponse, ClickSticky, LiftOff};
        // Click Test left running while the user looks at Lift-Off, whose
        // test is not running, then starts it: reports lost meanwhile are
        // not about the lift run
        let mut app = MouseTestKitApp::with_parts(Config::default(), None);
        app.click_panel.start_response_for_test();
        let running = app.running_pages();
        assert!(running.contains(&ClickResponse));
        assert!(!running.contains(&ClickSticky) && !running.contains(&LiftOff));
        app.lost_reports.update(&running, LiftOff, true);
        assert!(!app.lost_reports.applies_to(LiftOff));
        // Lost during a lift run with Click Test still going: cleared when
        // the lift test runs again
        app.click_panel.start_liftoff_for_test();
        app.lost_reports.update(&app.running_pages(), LiftOff, true);
        assert!(app.lost_reports.applies_to(LiftOff));
        assert!(!app.lost_reports.applies_to(ClickResponse));
        app.click_panel.stop_liftoff_for_test();
        app.lost_reports
            .update(&app.running_pages(), LiftOff, false);
        app.click_panel.start_liftoff_for_test();
        app.lost_reports
            .update(&app.running_pages(), LiftOff, false);
        assert!(!app.lost_reports.applies_to(LiftOff));
        // Angle snapping and acceleration likewise
        app.accel_panel.start_angle_for_test();
        let running = app.running_pages();
        assert!(running.contains(&AngleSnap));
        assert!(!running.contains(&ActiveTest::Acceleration));
    }

    #[test]
    fn a_confirmed_800_dpi_is_known_and_saved() {
        // 800 is also the value the program starts with, so on its own it
        // says nothing about the mouse
        let app = MouseTestKitApp::with_parts(Config::default(), None);
        assert_eq!(app.dpi_panel.dpi_setting().known(), None);
        let config = Config {
            dpi_confirmed: true,
            ..Config::default()
        };
        let mut app = MouseTestKitApp::with_parts(config, None);
        let dpi = app.dpi_panel.dpi_setting();
        assert_eq!(dpi.known(), Some(800.0));
        assert!(!app.dpi_panel.settings_changed());
        // Every page hands the setting back as it took it
        app.jitter_panel.set_dpi(dpi);
        app.auto_test_panel.set_dpi(dpi);
        app.click_panel.set_liftoff_dpi(dpi);
        assert_eq!(app.jitter_panel.dpi(), dpi);
        assert_eq!(app.auto_test_panel.dpi(), dpi);
        assert_eq!(app.click_panel.liftoff_dpi_setting(), dpi);
        app.update_config();
        assert!(app.config.dpi_confirmed);
    }

    /// The whole window, drawn without a display.
    struct Window {
        ctx: egui::Context,
        app: MouseTestKitApp,
        sender: std::sync::mpsc::SyncSender<BridgeMessage>,
        /// Its size
        size: egui::Vec2,
        /// The texts of the last frame and where they were
        texts: Vec<(String, egui::Pos2)>,
        /// Those that could not be seen in full, and the part of the window
        /// they belong in
        cut_off: Vec<(String, egui::Rect, egui::Rect)>,
    }

    impl Window {
        fn new(config: Config) -> Self {
            let (bridge, sender) = InputBridge::for_test();
            let ctx = egui::Context::default();
            MouseTestKitApp::set_style(&ctx);
            Self {
                ctx,
                app: MouseTestKitApp::with_parts(config, Some(bridge)),
                sender,
                // High enough to draw every page in full
                size: egui::vec2(1280.0, 4000.0),
                texts: Vec::new(),
                cut_off: Vec::new(),
            }
        }

        /// Plug in two mice (1 and 2) with a serial number each.
        fn with_two_mice(config: Config) -> Self {
            let window = Self::new(config);
            window.send(unit_device(1, "Office Mouse", "event3", "secret-serial-1"));
            window.send(unit_device(2, "Gaming Mouse", "event4", "secret-serial-2"));
            window
        }

        /// Close the program and start it again with the settings it saved.
        fn restarted(mut self) -> Self {
            self.app.update_config();
            let saved = serde_json::to_string(&self.app.config).unwrap();
            assert!(!saved.contains("secret-serial"), "{saved}");
            Self::with_two_mice(Config::parse(&saved).unwrap())
        }

        fn send(&self, message: BridgeMessage) {
            self.sender.send(message).unwrap();
        }

        /// One frame of `page`: the text shown.
        fn frame(&mut self, page: ActiveTest, events: Vec<egui::Event>) -> String {
            fn collect(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
                match shape {
                    egui::Shape::Text(t) => {
                        out.push((t.galley.text().to_string(), t.visual_bounding_rect()));
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                    _ => {}
                }
            }
            self.app.active_test = page;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, self.size);
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let app = &mut self.app;
            let output = self.ctx.run_ui(input, |ui| {
                eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest());
            });
            self.texts.clear();
            self.cut_off.clear();
            for clipped in &output.shapes {
                let mut texts = Vec::new();
                collect(&clipped.shape, &mut texts);
                let seen = clipped.clip_rect.intersect(screen);
                for (text, rect) in texts {
                    self.texts.push((text.clone(), rect.center()));
                    if !text.is_empty() && !seen.contains_rect(rect.shrink(1.0)) {
                        self.cut_off.push((text, rect, seen));
                    }
                }
            }
            let texts: Vec<&str> = self.texts.iter().map(|(text, _)| text.as_str()).collect();
            texts.join("\n")
        }

        /// Click on the widget that shows exactly `text`.
        fn click_on(&mut self, page: ActiveTest, text: &str) {
            let found = self.texts.iter().find(|(shown, _)| shown == text);
            let pos = found
                .unwrap_or_else(|| panic!("no {text:?} in {:?}", self.texts))
                .1;
            self.frame(page, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let click = egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                self.frame(page, vec![click]);
            }
        }

        fn press_key(&mut self, page: ActiveTest, key: egui::Key) {
            let press = egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(page, vec![press]);
            self.frame(page, Vec::new());
        }

        /// Type into the field that has the keyboard, one key at a time.
        fn type_text(&mut self, page: ActiveTest, text: &str) {
            for c in text.chars() {
                self.frame(page, vec![egui::Event::Text(c.to_string())]);
                self.frame(page, Vec::new());
            }
        }

        /// Click with mouse `id`, which makes it the one measured, and look
        /// at `page`.
        fn use_mouse(&mut self, id: u64, page: ActiveTest) -> String {
            self.send(press(id));
            self.frame(page, Vec::new());
            assert_eq!(self.app.measured.as_ref().map(|d| d.id), Some(id));
            self.frame(page, Vec::new())
        }

        /// Give a DPI as on any page that asks for it.
        fn give_dpi(&mut self, value: u32) {
            self.app.dpi_panel.set_dpi_setting(DpiSetting::given(value));
            self.frame(ActiveTest::Dashboard, Vec::new());
        }

        /// Type a DPI into its field on `page`, which shows `before`.
        fn type_dpi(&mut self, page: ActiveTest, before: &str, text: &str) {
            self.frame(page, Vec::new());
            self.click_on(page, before);
            self.type_text(page, text);
            self.press_key(page, egui::Key::Enter);
            assert_eq!(self.known_dpi(), text.parse().ok());
        }

        fn choose(&mut self, choice: DeviceChoice) {
            self.app.input_bridge.as_mut().unwrap().set_choice(choice);
        }

        /// Mouse `id` reports `kind` `ms` after `start`.
        fn report(&self, id: u64, start: Instant, ms: u64, kind: RawInputKind) {
            self.send(BridgeMessage::Event(
                id,
                RawInputEvent {
                    kind,
                    timestamp: start + Duration::from_millis(ms),
                    lost_before: false,
                },
            ));
        }

        /// Take a Jitter sample with mouse `id`, which meanwhile reports
        /// `moves` (dx, dy) evenly over the 5 s.
        fn jitter_sample(&mut self, id: u64, moves: &[(i32, i32)]) -> String {
            let page = ActiveTest::Jitter;
            self.use_mouse(id, page);
            let ago = Duration::from_secs(8);
            let start = Instant::now() - ago;
            self.app.jitter_panel.start_for_test(ago);
            self.app.note_runs();
            for (i, &(dx, dy)) in moves.iter().enumerate() {
                let ms = 2_050 + 4_900 * i as u64 / moves.len() as u64;
                self.report(id, start, ms, RawInputKind::Move { dx, dy });
            }
            self.frame(page, Vec::new());
            self.frame(page, Vec::new())
        }

        /// Turn the wheel of mouse `id`: every fifth notch comes back.
        fn turn_skipping_wheel(&mut self, id: u64) -> String {
            let start = Instant::now();
            for i in 0..30 {
                let delta = if i % 5 == 4 { 1 } else { -1 };
                self.report(id, start, 25 * i, RawInputKind::Scroll { delta });
            }
            self.frame(ActiveTest::ScrollWheel, Vec::new());
            self.frame(ActiveTest::ScrollWheel, Vec::new())
        }

        fn csv(&self) -> String {
            self.app.collect_results().to_csv()
        }

        fn known_dpi(&self) -> Option<f64> {
            self.app.dpi_panel.dpi_setting().known()
        }
    }

    const OTHER_DPI: &str = "The DPI was changed after a sample was taken";
    const PUT_BACK: &str = "3200 DPI was given for another mouse";

    #[test]
    fn the_dpi_of_one_mouse_is_not_used_for_another() {
        use ActiveTest::{AutoTest, Dpi, Jitter, LiftOff, PollingRate};
        let mut w = Window::with_two_mice(Config::default());
        w.use_mouse(1, Dpi);
        w.give_dpi(3200);
        assert!(w
            .use_mouse(1, LiftOff)
            .contains("Distances in mm use this value"));
        // The other mouse has none, and the pages that ask for it say so
        for page in [AutoTest, LiftOff, Jitter, Dpi] {
            let shown = w.use_mouse(2, page);
            assert_eq!(w.known_dpi(), None);
            assert!(shown.contains(PUT_BACK), "{shown}");
        }
        assert!(!w.use_mouse(2, PollingRate).contains(PUT_BACK));
        // The first one is recognised, also when plugged in again
        w.use_mouse(1, LiftOff);
        assert_eq!(w.known_dpi(), Some(3200.0));
        w.send(BridgeMessage::Removed(1));
        w.frame(LiftOff, Vec::new());
        w.send(unit_device(3, "Office Mouse", "event9", "secret-serial-1"));
        assert!(!w.use_mouse(3, LiftOff).contains(PUT_BACK));
        assert_eq!(w.known_dpi(), Some(3200.0));
        // Each keeps its own, over a restart too
        w.use_mouse(2, Dpi);
        w.give_dpi(800);
        let mut w = w.restarted();
        w.use_mouse(2, Dpi);
        assert_eq!(w.known_dpi(), Some(800.0));
        w.use_mouse(1, Dpi);
        assert_eq!(w.known_dpi(), Some(3200.0));
        let mut w = w.restarted();
        w.send(unit_device(4, "Office Mouse", "event5", "secret-serial-4"));
        assert!(w.use_mouse(4, Dpi).contains(PUT_BACK));
        assert_eq!(w.known_dpi(), None);
        // "Not sure" forgets it
        w.use_mouse(2, Dpi);
        w.app.dpi_panel.set_dpi_setting(DpiSetting::default());
        w.use_mouse(1, Dpi);
        w.use_mouse(2, Dpi);
        assert_eq!(w.known_dpi(), None);
    }

    #[test]
    fn a_dpi_given_before_the_mouse_was_seen_is_that_mouses() {
        // Saved by an earlier version, which did not note whose it was
        let old = r#"{"version": 2, "stutter_threshold_multiplier": 2.5, "dpi_target": 1600,
            "dpi_confirmed": true, "dpi_distance_inches": 4.0, "double_click_threshold_ms": 50.0}"#;
        let mut w = Window::with_two_mice(Config::parse(old).unwrap());
        w.use_mouse(1, ActiveTest::Dpi);
        assert_eq!(w.known_dpi(), Some(1600.0));
        assert!(w.app.config_dirty_since.is_some(), "whose it is, is saved");
        w.use_mouse(2, ActiveTest::Dpi);
        assert_eq!(w.known_dpi(), None);

        // Given (with a touchpad) after the last mouse was unplugged: for
        // the next one, not for the last
        w.use_mouse(1, ActiveTest::Dpi);
        w.send(BridgeMessage::Removed(1));
        w.frame(ActiveTest::Dpi, Vec::new());
        assert_eq!(w.known_dpi(), Some(1600.0));
        w.give_dpi(400);
        w.use_mouse(2, ActiveTest::Dpi);
        assert_eq!(w.known_dpi(), Some(400.0));
        w.send(unit_device(1, "Office Mouse", "event3", "secret-serial-1"));
        w.use_mouse(1, ActiveTest::Dpi);
        assert_eq!(w.known_dpi(), Some(1600.0));

        // Cancelled, or refused after "160" was a DPI for a moment: nothing
        // was given, and it is still the last mouse's
        for page in [ActiveTest::LiftOff, ActiveTest::Dpi] {
            for (text, end) in [("1600", egui::Key::Escape), ("160x", egui::Key::Tab)] {
                let mut w = Window::with_two_mice(Config::default());
                w.use_mouse(1, page);
                w.give_dpi(3200);
                w.send(BridgeMessage::Removed(1));
                w.frame(page, Vec::new());
                w.frame(page, Vec::new());
                w.click_on(page, "3200");
                w.type_text(page, text);
                w.press_key(page, end);
                assert_eq!(w.known_dpi(), Some(3200.0));
                assert!(w.use_mouse(2, page).contains(PUT_BACK), "{text}");
                assert_eq!(w.known_dpi(), None);
                w.send(unit_device(1, "Office Mouse", "event3", "secret-serial-1"));
                w.use_mouse(1, page);
                assert_eq!(w.known_dpi(), Some(3200.0));
            }
        }
    }

    #[test]
    fn a_measured_dpi_can_be_accepted_while_no_mouse_is_measured() {
        // The touchpad that goes for the button is not measured. A DPI given
        // meanwhile for the next mouse makes way.
        for meanwhile in [None, Some(400)] {
            let page = ActiveTest::Dpi;
            let mut w = Window::with_two_mice(Config::default());
            w.use_mouse(1, page);
            w.press_key(page, egui::Key::Space);
            w.send(BridgeMessage::Event(
                1,
                RawInputEvent {
                    kind: RawInputKind::Move { dx: 4760, dy: 0 },
                    timestamp: Instant::now(),
                    lost_before: false,
                },
            ));
            w.frame(page, Vec::new());
            w.press_key(page, egui::Key::Space);
            w.send(BridgeMessage::Removed(1));
            w.frame(page, Vec::new());
            if let Some(dpi) = meanwhile {
                w.give_dpi(dpi);
            }
            w.frame(page, Vec::new());
            w.click_on(page, "Use 1200 as my mouse's DPI");
            assert_eq!(w.known_dpi(), Some(1200.0));
            // It is the DPI of the mouse it was measured with
            w.use_mouse(2, page);
            assert_eq!(w.known_dpi(), None);
            w.send(unit_device(1, "Office Mouse", "event3", "secret-serial-1"));
            // ... and only measured, also after a restart
            for last_used in [1, 2] {
                w.use_mouse(last_used, page);
                w = w.restarted();
                w.use_mouse(1, page);
                let dpi = w.app.dpi_panel.dpi_setting();
                assert_eq!((dpi.known(), dpi.is_given()), (Some(1200.0), false));
            }
        }
    }

    #[test]
    fn the_notice_is_true_beside_results_that_use_that_dpi() {
        let page = ActiveTest::LiftOff;
        let mut w = Window::with_two_mice(Config::default());
        w.use_mouse(1, page);
        w.give_dpi(3200);
        w.frame(page, Vec::new());
        w.app.click_panel.start_liftoff_for_test();
        // (SPACE counts a lift: a result to show)
        w.press_key(page, egui::Key::Space);
        w.app
            .input_bridge
            .as_mut()
            .unwrap()
            .set_choice(DeviceChoice::Device(2));
        let shown = w.use_mouse(2, page);
        assert!(shown.contains("Last run: Office Mouse. Next run: Gaming Mouse"));
        assert!(
            shown.contains("The distances below use 3200 DPI"),
            "{shown}"
        );
        assert!(shown.contains(PUT_BACK), "{shown}");
        assert!(shown.contains("The next run does not use it"), "{shown}");
    }

    #[test]
    fn typing_the_dpi_is_not_cut_short_by_the_notice_that_asks_for_it() {
        // The notice goes away once a DPI is known, which "160" already is
        let mut w = Window::with_two_mice(Config::default());
        w.use_mouse(1, ActiveTest::Dpi);
        w.give_dpi(3200);
        for page in [ActiveTest::LiftOff, ActiveTest::Dpi] {
            assert!(w.use_mouse(2, page).contains(PUT_BACK));
            // Click into the field, which shows 800
            w.click_on(page, "800");
            w.type_text(page, "1600");
            assert_eq!(w.known_dpi(), Some(1600.0));
            w.app.dpi_panel.set_dpi_setting(DpiSetting::default());
            w.use_mouse(1, page);
        }
    }

    #[test]
    fn a_dpi_being_typed_does_not_move_on_to_the_next_mouse() {
        for page in [ActiveTest::LiftOff, ActiveTest::Dpi] {
            let mut w = Window::with_two_mice(Config::default());
            w.use_mouse(1, page);
            w.click_on(page, "800");
            w.frame(page, vec![egui::Event::Text("1600".to_string())]);
            assert_eq!(w.known_dpi(), Some(1600.0));
            // No Enter: the field still has the keyboard
            w.use_mouse(2, page);
            assert_eq!(w.known_dpi(), None);
            w.click_on(page, "800");
            w.click_on(page, "Mouse: Gaming Mouse");
            assert_eq!(w.known_dpi(), None);
            w.use_mouse(1, page);
            assert_eq!(w.known_dpi(), Some(1600.0));
        }
    }

    #[test]
    fn a_button_is_not_undone_by_the_text_typed_before_it() {
        for page in [ActiveTest::LiftOff, ActiveTest::Dpi] {
            for text in ["1600", "160x"] {
                let mut w = Window::with_two_mice(Config::default());
                w.use_mouse(1, page);
                w.give_dpi(3200);
                w.frame(page, Vec::new());
                w.click_on(page, "3200");
                // No Enter: the click ends the edit
                w.type_text(page, text);
                w.click_on(page, "Not sure");
                w.frame(page, Vec::new());
                w.frame(page, Vec::new());
                assert_eq!(w.known_dpi(), None, "{text}");
            }
        }
    }

    #[test]
    fn a_stutter_result_is_not_judged_by_the_next_mouses_dpi() {
        // An 8-bit mouse at 3200 DPI: 127 counts at 125 Hz are 13 cm/s
        let mut w = Window::with_two_mice(Config::default());
        w.use_mouse(1, ActiveTest::Stutter);
        w.give_dpi(3200);
        w.app.stutter_panel.start_for_test();
        w.frame(ActiveTest::Stutter, Vec::new());
        let start = Instant::now();
        for i in 0..600 {
            w.send(BridgeMessage::Event(
                1,
                RawInputEvent {
                    kind: RawInputKind::Move { dx: 127, dy: 9 },
                    timestamp: start + Duration::from_millis(8 * i),
                    lost_before: false,
                },
            ));
        }
        w.frame(ActiveTest::Stutter, Vec::new());
        let judged = "At 3200 DPI and 125 reports a second";
        let shown = w.frame(ActiveTest::Stutter, Vec::new());
        assert!(shown.contains(judged), "{shown}");
        // Another mouse, with no DPI and then with one
        w.app
            .input_bridge
            .as_mut()
            .unwrap()
            .set_choice(DeviceChoice::Device(2));
        let shown = w.use_mouse(2, ActiveTest::Stutter);
        assert!(shown.contains("Last run: Office Mouse"), "{shown}");
        assert!(shown.contains(judged), "{shown}");
        w.give_dpi(400);
        assert!(w.use_mouse(2, ActiveTest::Stutter).contains(judged));
    }

    /// The smallest window, the one the program opens with, and maximized
    /// ones on a small laptop and on a full HD screen scaled to 125%.
    const WINDOW_SIZES: [[f32; 2]; 4] = [
        crate::MIN_WINDOW_SIZE,
        crate::WINDOW_SIZE,
        [1366.0, 700.0],
        [1536.0, 810.0],
    ];

    #[test]
    fn every_window_size_shows_the_export_buttons() {
        for size in WINDOW_SIZES {
            let mut w = Window::with_two_mice(Config::default());
            w.size = size.into();
            w.app.export_status = Some(format!(
                "Exported to C:\\Users\\someone\\Documents\\{}.json",
                "mouse-results-".repeat(4)
            ));
            w.use_mouse(1, ActiveTest::AutoTest);
            // A finished run, which can be saved from its page as well
            w.app.auto_test_panel.start_for_test(true);
            for secs in 1..=120 {
                w.app.auto_test_panel.tick_for_test(f64::from(secs));
            }
            w.frame(ActiveTest::AutoTest, Vec::new());
            let status = w.app.export_status.clone().unwrap();
            for text in [
                "EXPORT RESULTS",
                "JSON",
                "CSV",
                "About",
                status.as_str(),
                "Save as JSON",
            ] {
                assert!(w.texts.iter().any(|(t, _)| t == text), "{size:?}: {text}");
                let cut = w.cut_off.iter().find(|(t, ..)| t == text);
                assert!(cut.is_none(), "{size:?}: {cut:?}");
            }
            // The report is as wide as the window, except in the smallest
            if size != crate::MIN_WINDOW_SIZE {
                for (text, rect, seen) in &w.cut_off {
                    let fits = rect.right() <= seen.right() + 1.0;
                    assert!(fits, "{size:?}: {text:?} {rect:?} {seen:?}");
                }
            }
            // The list of tests ends above them, and its last one can be
            // scrolled to
            let export = w.texts.iter().find(|(t, _)| t == "EXPORT RESULTS");
            let export_y = export.unwrap().1.y;
            let last = |w: &Window| {
                let (_, rect, seen) = w.cut_off.iter().find(|(t, ..)| t == "Jitter Test")?;
                assert!(seen.bottom() < export_y, "{size:?}: {seen:?}");
                Some(rect.top())
            };
            let hidden = last(&w).is_some();
            let wheel = egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -2000.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            };
            let over = egui::Event::PointerMoved(egui::pos2(100.0, 150.0));
            w.frame(ActiveTest::AutoTest, vec![over, wheel]);
            for _ in 0..60 {
                w.frame(ActiveTest::AutoTest, Vec::new());
            }
            assert_eq!(last(&w), None, "{size:?}, hidden before: {hidden}");
        }
    }

    #[test]
    fn the_longest_spin_is_seen_without_scrolling_the_page() {
        // Only the wheel that is being tested could scroll there, and it adds
        // notches to the run
        let mut w = Window::with_two_mice(Config::default());
        w.size = crate::WINDOW_SIZE.into();
        let page = w.use_mouse(1, ActiveTest::ScrollWheel);
        assert!(page.contains("how long the wheel kept turning"), "{page}");
        w.app.scroll_panel.start_for_test();
        let start = Instant::now();
        // 100 notches a second at first, and it stands still after 3 s
        for i in 0..150 {
            let secs = 3.0 * (1.0 - (1.0 - f64::from(i) / 150.0).sqrt());
            w.send(BridgeMessage::Event(
                1,
                RawInputEvent {
                    kind: RawInputKind::Scroll { delta: -1 },
                    timestamp: start + Duration::from_secs_f64(secs),
                    lost_before: false,
                },
            ));
        }
        w.frame(ActiveTest::ScrollWheel, Vec::new());
        w.frame(ActiveTest::ScrollWheel, Vec::new());
        let in_view = |text: &str| {
            let there = |(t, center): &(String, egui::Pos2)| {
                t == text && !w.cut_off.iter().any(|(_, rect, _)| rect.contains(*center))
            };
            w.texts.iter().any(there)
        };
        assert!(in_view("Longest Spin") && in_view("2.7 s"), "{:?}", w.texts);
    }

    #[test]
    fn a_page_does_not_open_where_the_last_one_was_scrolled_to() {
        let mut w = Window::with_two_mice(Config::default());
        w.size = crate::WINDOW_SIZE.into();
        w.use_mouse(1, ActiveTest::ClickResponse);
        let start_in_view = |w: &Window| {
            w.texts.iter().any(|(t, _)| t == "Start")
                && !w.cut_off.iter().any(|(t, ..)| t == "Start")
        };
        assert!(start_in_view(&w));
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -2000.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        let over = egui::Event::PointerMoved(egui::pos2(500.0, 400.0));
        w.frame(ActiveTest::ClickResponse, vec![over, wheel]);
        for _ in 0..60 {
            w.frame(ActiveTest::ClickResponse, Vec::new());
        }
        assert!(!start_in_view(&w));
        w.frame(ActiveTest::ScrollWheel, Vec::new());
        w.frame(ActiveTest::ScrollWheel, Vec::new());
        assert!(start_in_view(&w), "{:?}", w.cut_off);
        // The page left is found again as it was
        w.frame(ActiveTest::ClickResponse, Vec::new());
        assert!(!start_in_view(&w));
    }

    #[test]
    fn the_click_page_fits_while_clicks_are_counted() {
        let mut w = Window::with_two_mice(Config::default());
        w.size = crate::WINDOW_SIZE.into();
        w.use_mouse(1, ActiveTest::ClickResponse);
        // Nothing clicked, nothing said about lost clicks
        assert!(!w.texts.iter().any(|(t, _)| t.contains("Cannot tell")));
        // 60 beats, of which two make no click; then long presses, whose
        // times take more room
        let lost: &[u64] = &[14, 32];
        let gaps = "2 clicks may be missing, after click 14 and 31";
        for (lost, beat, hold, shown) in [
            (lost, 450, 123, ["58", "123.0 ms", gaps]),
            (&[], 1900, 1234, ["60", "1234.0 ms", "Lost clicks:"]),
        ] {
            w.app.click_panel.start_response_for_test();
            w.frame(ActiveTest::ClickResponse, Vec::new());
            let area = w.texts.iter().find(|(t, _)| t == "Left click here!");
            let over = egui::Event::PointerMoved(area.expect("click area").1);
            w.frame(ActiveTest::ClickResponse, vec![over]);
            let start = Instant::now();
            for i in (0..60_u64).filter(|i| !lost.contains(i)) {
                for (kind, after) in [
                    (RawInputKind::ButtonPress(RawButton::Left), 0),
                    (RawInputKind::ButtonRelease(RawButton::Left), hold),
                ] {
                    w.send(BridgeMessage::Event(
                        1,
                        RawInputEvent {
                            kind,
                            timestamp: start + Duration::from_millis(beat * i + after),
                            lost_before: false,
                        },
                    ));
                }
            }
            w.frame(ActiveTest::ClickResponse, Vec::new());
            w.frame(ActiveTest::ClickResponse, Vec::new());
            for text in shown {
                assert!(w.texts.iter().any(|(t, _)| t == text), "{:?}", w.texts);
            }
            for (text, rect, seen) in &w.cut_off {
                assert!(rect.right() <= seen.right() + 1.0, "{text:?} {rect:?}");
            }
            // Nor is the last of the three hold times broken into two lines
            let holds = w.texts.iter().filter(|(t, _)| *t == shown[1]);
            let lines: Vec<f32> = holds.map(|(_, center)| center.y).collect();
            assert!(lines.len() == 3 && lines.iter().all(|y| *y == lines[0]));
        }
    }

    #[test]
    fn the_place_to_click_is_in_view_during_the_check_up() {
        // The wheel is tested next: it cannot be used to scroll there
        let mut w = Window::with_two_mice(Config::default());
        w.size = crate::WINDOW_SIZE.into();
        w.use_mouse(1, ActiveTest::AutoTest);
        w.app.auto_test_panel.start_for_test(true);
        for secs in 1..=22 {
            w.app.auto_test_panel.tick_for_test(f64::from(secs));
        }
        w.frame(ActiveTest::AutoTest, Vec::new());
        let at = |text: &str| w.texts.iter().find(|(t, _)| t.starts_with(text));
        let center = at("Point here and click").expect("place to click").1;
        // Half its height, and the margin of the window
        assert!(center.y + 70.0 + 20.0 <= w.size.y, "{center:?}");
        assert!(at("Click the left button about 20 times").is_some());
    }

    /// Something of everything a mouse sends, for `secs` seconds from `start`:
    /// fast circles, slow clicks and notches both ways.
    fn busy_mouse(w: &mut Window, page: ActiveTest, start: Instant, secs: u64) {
        let mut events = Vec::new();
        for ms in 0..secs * 1000 {
            let angle = ms as f64 / 1000.0 * 2.0 * std::f64::consts::PI;
            let (dx, dy) = ((30.0 * angle.cos()) as i32, (30.0 * angle.sin()) as i32);
            events.push((ms, RawInputKind::Move { dx, dy }));
            match ms % 500 {
                100 => events.push((ms, RawInputKind::ButtonPress(RawButton::Left))),
                210 => events.push((ms, RawInputKind::ButtonRelease(RawButton::Left))),
                300 => {
                    let delta = if ms < secs * 500 { 1 } else { -1 };
                    events.push((ms, RawInputKind::Scroll { delta }));
                }
                _ => {}
            }
        }
        for chunk in events.chunks(500) {
            for (ms, kind) in chunk {
                w.send(BridgeMessage::Event(
                    1,
                    RawInputEvent {
                        kind: kind.clone(),
                        timestamp: start + Duration::from_millis(*ms),
                        lost_before: false,
                    },
                ));
            }
            w.frame(page, Vec::new());
        }
    }

    #[test]
    fn no_page_is_cut_off_during_a_run() {
        for (page, _) in TEST_PAGES {
            let mut w = Window::with_two_mice(Config::default());
            w.size = crate::WINDOW_SIZE.into();
            w.use_mouse(1, page);
            match page {
                ActiveTest::AutoTest => w.app.auto_test_panel.start_for_test(true),
                ActiveTest::PollingRate => w.app.polling_panel.start_for_test(),
                ActiveTest::Stutter => w.app.stutter_panel.start_for_test(),
                ActiveTest::ClickResponse => w.app.click_panel.start_response_for_test(),
                ActiveTest::ClickSticky => w.app.click_panel.start_sticky_for_test(),
                ActiveTest::LiftOff => w.app.click_panel.start_liftoff_for_test(),
                ActiveTest::ScrollWheel => w.app.scroll_panel.start_for_test(),
                ActiveTest::AngleSnap => w.app.accel_panel.start_angle_for_test(),
                ActiveTest::Acceleration => w.app.accel_panel.start_accel_for_test(),
                ActiveTest::DoubleClick => w.app.double_click_panel.start_for_test(),
                ActiveTest::Jitter => w.app.jitter_panel.start_for_test(Duration::from_secs(3)),
                ActiveTest::Dashboard | ActiveTest::Dpi => {}
            }
            w.frame(page, Vec::new());
            // The middle of the box to click in
            let over = egui::Event::PointerMoved(egui::pos2(550.0, 340.0));
            w.frame(page, vec![over]);
            busy_mouse(&mut w, page, Instant::now(), 12);
            let mut wide = Vec::new();
            for (text, rect, seen) in &w.cut_off {
                if rect.right() > seen.right() + 1.0 {
                    wide.push((text.as_str(), rect.right() - seen.right()));
                }
            }
            assert!(wide.is_empty(), "{page:?}: {wide:?}");
        }
    }

    #[test]
    fn no_page_is_cut_off_at_the_side() {
        for size in &WINDOW_SIZES[1..] {
            for page in std::iter::once(ActiveTest::Dashboard)
                .chain(TEST_PAGES.into_iter().map(|(page, _)| page))
            {
                let mut w = Window::with_two_mice(Config::default());
                w.size = (*size).into();
                w.use_mouse(1, page);
                for (text, rect, seen) in &w.cut_off {
                    assert!(
                        rect.right() <= seen.right() + 1.0,
                        "{page:?} at {size:?}: {text:?} {rect:?} {seen:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_stutter_page_knows_a_trackball_from_a_mouse() {
        // Strokes at half a metre a second that start and stop within one
        // report: no hand does that to a mouse, a finger does to a ball
        for trackball in [false, true] {
            let mut w = Window::with_two_mice(Config::default());
            w.use_mouse(1, ActiveTest::AutoTest);
            if trackball {
                let label = "Cannot be lifted (trackball, pointing stick)";
                w.click_on(ActiveTest::AutoTest, label);
            }
            w.use_mouse(1, ActiveTest::Stutter);
            w.give_dpi(800);
            w.app.stutter_panel.start_for_test();
            w.frame(ActiveTest::Stutter, Vec::new());
            let start = Instant::now();
            for i in (0..1500).filter(|i| i % 63 < 38) {
                w.send(BridgeMessage::Event(
                    1,
                    RawInputEvent {
                        kind: RawInputKind::Move { dx: 126, dy: 9 },
                        timestamp: start + Duration::from_millis(8 * i),
                        lost_before: false,
                    },
                ));
            }
            w.frame(ActiveTest::Stutter, Vec::new());
            let shown = w.frame(ActiveTest::Stutter, Vec::new());
            let blamed = shown.contains("which no hand does");
            assert_eq!(blamed, !trackball, "{shown}");
            // It is not told to give the DPI either, which is known
            assert!(!shown.contains("If you give the mouse's DPI"), "{shown}");
        }
    }

    #[test]
    fn a_good_mouse_is_not_rated_by_the_samples_of_the_one_before() {
        let mut w = Window::with_two_mice(Config::default());
        let shown = w.jitter_sample(1, &[(1, 0); 300]);
        assert!(shown.contains("The cursor crept"), "{shown}");
        assert!(!shown.contains("These results are about"), "{shown}");
        let shown = w.jitter_sample(2, &[]);
        assert!(!shown.contains("The cursor crept"), "{shown}");
        assert!(!shown.contains("clean the sensor lens"), "{shown}");
        for line in [
            "Mouse: Gaming Mouse. Earlier runs: Office Mouse",
            "These results are about Gaming Mouse, the last mouse with a usable sample. Samples of other mice are only listed.",
            "No movement was reported while the mouse was untouched.",
            "Sample 1, Office Mouse: Drift - 300 report(s), up to 300.0 counts from the start (not counted)",
            "Sample 2, Gaming Mouse: Excellent - 0 report(s), up to 0.0 counts from the start",
        ] {
            assert!(shown.lines().any(|l| l == line), "{line} in {shown}");
        }
        let csv = w.csv();
        for row in [
            "Jitter,Sample 1 Device,Office Mouse\n",
            "Jitter,Sample 1 Rating,Drift\n",
            "Jitter,Rated Device,Gaming Mouse\n",
            "Jitter,Sample Count,2\n",
            "Jitter,Rated Samples,1\n",
            "Jitter,Furthest From Start (counts),0.00\n",
            "Jitter,Rating,Excellent\n",
        ] {
            assert!(csv.contains(row), "{row} in {csv}");
        }
        assert!(!csv.contains("Fastest Drift"), "{csv}");
    }

    #[test]
    fn entering_the_dpi_the_jitter_page_asks_for_settles_it() {
        let trembling = [(8, 0), (-16, 0), (8, 0), (0, 8), (0, -8)].repeat(8);
        let mut w = Window::with_two_mice(Config::default());
        let asks = "Enter the mouse's DPI and run again";
        assert!(w.jitter_sample(1, &trembling).contains(asks));
        w.give_dpi(16_000);
        let shown = w.jitter_sample(1, &trembling);
        assert!(!shown.contains(asks), "{shown}");
        assert!(!shown.contains("800 was assumed"), "{shown}");
        assert!(w.csv().contains("Jitter,Rating,Good\n"), "{}", w.csv());
    }

    #[test]
    fn a_jitter_sample_keeps_the_dpi_it_was_taken_at() {
        let page = ActiveTest::Jitter;
        // 0.012 mm at 26000 DPI, where the page says that a lower DPI makes
        // the trembling smaller; 0.38 mm at 800
        let trembling = [(12, 0), (-12, 0), (-12, 0), (12, 0)].repeat(12);
        // The DPI is given before the sample, or after it
        for given_first in [true, false] {
            let mut w = Window::with_two_mice(Config::default());
            w.use_mouse(1, page);
            if given_first {
                w.type_dpi(page, "800", "26000");
            }
            let shown = w.jitter_sample(1, &trembling);
            if !given_first {
                assert!(shown.contains("DPI not set"), "{shown}");
                w.type_dpi(page, "800", "26000");
            }
            let shown = w.frame(page, Vec::new());
            assert!(shown.contains("a lower DPI makes it smaller"), "{shown}");
            assert!(!shown.contains(OTHER_DPI), "{shown}");
            // The mouse is switched to 800, on the page that measures it
            w.frame(ActiveTest::Dpi, Vec::new());
            w.type_dpi(ActiveTest::Dpi, "26000", "800");
            let shown = w.frame(page, Vec::new());
            assert!(shown.contains("\nGood\n"), "{shown}");
            assert!(shown.contains("at 26000 DPI"), "{shown}");
            assert!(shown.contains(OTHER_DPI), "{shown}");
            assert!(w.csv().contains("Jitter,Rating,Good\n"), "{}", w.csv());
            let shown = w.jitter_sample(1, &[]);
            assert!(shown.contains("Sample 2: Excellent"), "{shown}");
            assert!(shown.contains("Sample 1: Good"), "{shown}");
            assert!(shown.contains("the rating is from one at 26000 DPI"));
            assert!(w.csv().contains("Jitter,Rating,Good\n"), "{}", w.csv());
        }
        // Nor does a higher DPI make a fault look smaller
        let mut w = Window::with_two_mice(Config::default());
        w.use_mouse(1, page);
        w.give_dpi(800);
        w.jitter_sample(1, &[(1, 0); 60]);
        assert!(w.csv().contains("Jitter,Rating,Drift\n"), "{}", w.csv());
        w.give_dpi(26_000);
        w.frame(page, Vec::new());
        assert!(w.csv().contains("Jitter,Rating,Drift\n"), "{}", w.csv());
    }

    #[test]
    fn a_mouse_without_a_usable_sample_stays_named() {
        let page = ActiveTest::Jitter;
        let mut w = Window::with_two_mice(Config::default());
        w.jitter_sample(1, &[]);
        // Moved in one short burst, three times
        let bumped: Vec<(i32, i32)> = (0..60).map(|i| (if i < 4 { 40 } else { 0 }, 0)).collect();
        for _ in 0..3 {
            w.jitter_sample(2, &bumped);
        }
        let shown = w.frame(page, Vec::new());
        for part in [
            "Mouse: Gaming Mouse. Earlier runs: Office Mouse\n",
            "3 samples in a row were disturbed",
            "These results are about Office Mouse, the last mouse with a usable sample.",
        ] {
            assert!(shown.contains(part), "{part} in {shown}");
        }
        let csv = w.csv();
        for row in [
            "Jitter,Device,Office Mouse\n",
            "Jitter,Device,Gaming Mouse\n",
            "Jitter,Rated Device,Office Mouse\n",
            "Jitter,Samples Set Aside,3\n",
        ] {
            assert!(csv.contains(row), "{row} in {csv}");
        }
        // Also when another one is tested after it
        let shown = w.jitter_sample(1, &[]);
        assert!(
            shown.contains("Mouse: Office Mouse. Earlier runs: Gaming Mouse\n"),
            "{shown}"
        );
        assert!(!shown.contains("These results are about"), "{shown}");
        assert!(w.csv().contains("Jitter,Device,Gaming Mouse\n"));
        w.click_on(page, "Clear All");
        assert_eq!(w.app.mouse_line(page), "Mouse: Office Mouse");

        // The same on the DPI page, where the second mouse ends its
        // measurement where it began it
        let page = ActiveTest::Dpi;
        w.use_mouse(1, page);
        w.press_key(page, egui::Key::Space);
        w.report(1, Instant::now(), 0, RawInputKind::Move { dx: 3200, dy: 0 });
        w.frame(page, Vec::new());
        w.press_key(page, egui::Key::Space);
        w.use_mouse(2, page);
        w.press_key(page, egui::Key::Space);
        w.press_key(page, egui::Key::Space);
        let shown = w.frame(page, Vec::new());
        for part in [
            "Mouse: Gaming Mouse. Earlier runs: Office Mouse\n",
            "Not recorded: the mouse ended 0 counts",
            "These results are about Office Mouse, the last mouse with a recorded measurement.",
        ] {
            assert!(shown.contains(part), "{part} in {shown}");
        }
        let csv = w.csv();
        for row in ["DPI,Device,Office Mouse\n", "DPI,Device,Gaming Mouse\n"] {
            assert!(csv.contains(row), "{row} in {csv}");
        }
    }

    #[test]
    fn the_export_says_why_a_finished_dpi_measurement_was_not_recorded() {
        let page = ActiveTest::Dpi;
        let mut w = Window::with_two_mice(Config::default());
        w.use_mouse(1, page);
        w.press_key(page, egui::Key::Space);
        // An 8-bit mouse at its limit
        for i in 0..60 {
            let kind = RawInputKind::Move { dx: 127, dy: 0 };
            w.report(1, Instant::now(), 8 * i, kind);
        }
        w.frame(page, Vec::new());
        w.press_key(page, egui::Key::Space);
        let shown = w.frame(page, Vec::new());
        let why = shown.lines().find(|l| l.starts_with("Not recorded ("));
        let why = why.unwrap_or_else(|| panic!("{shown}"));
        let csv = w.csv();
        assert!(csv.contains(&format!("DPI,No Result,\"{why}\"\n")), "{csv}");
        // Cancelled with Esc: the last run has nothing more to say
        w.press_key(page, egui::Key::Space);
        w.press_key(page, egui::Key::Escape);
        let row = "DPI,No Result,no measurement was recorded\n";
        assert!(w.csv().contains(row), "{}", w.csv());
    }

    #[test]
    fn a_scroll_run_is_named_after_the_mouse_whose_wheel_turned() {
        let page = ActiveTest::ScrollWheel;
        // Started with the touchpad, then with mouse 1 but mouse 2 chosen
        for first in [None, Some(1)] {
            let mut w = Window::with_two_mice(Config::default());
            if let Some(id) = first {
                w.use_mouse(id, page);
            }
            w.frame(page, Vec::new());
            w.click_on(page, "Start");
            w.choose(DeviceChoice::Device(2));
            let shown = w.turn_skipping_wheel(2);
            assert!(shown.contains("Wheel is skipping"), "{shown}");
            assert!(shown.contains("\nMouse: Gaming Mouse\n"), "{shown}");
            let csv = w.csv();
            assert!(csv.contains("Scroll,Device,Gaming Mouse\n"), "{csv}");
            assert!(!csv.contains("Office") && !csv.contains("System pointer"));
            // Counted: another mouse now ends the run, which keeps its name
            w.choose(DeviceChoice::Device(1));
            let shown = w.turn_skipping_wheel(1);
            assert!(shown.contains("The run stopped"), "{shown}");
            assert!(w.csv().contains("Scroll,Device,Gaming Mouse\n"));
        }
    }

    #[test]
    fn a_test_that_ran_without_a_result_is_not_called_not_run() {
        use ActiveTest::{Acceleration, Jitter, PollingRate, Stutter};
        let mut w = Window::with_two_mice(Config::default());
        for page in [PollingRate, Stutter] {
            w.use_mouse(1, page);
            w.click_on(page, "Start");
            // A count every 40 ms
            let start = Instant::now();
            for i in 0..50 {
                w.report(1, start, 40 * i, RawInputKind::Move { dx: 1, dy: 0 });
            }
            w.frame(page, Vec::new());
            assert!(w.csv().contains(",No Result,\"still running, "));
            w.frame(page, Vec::new());
            w.click_on(page, "Stop");
        }
        w.use_mouse(2, Acceleration);
        w.click_on(Acceleration, "Start Test");
        w.press_key(Acceleration, egui::Key::Enter);
        w.app.jitter_panel.start_for_test(Duration::ZERO);
        w.app.note_runs();
        w.send(BridgeMessage::Removed(2));
        w.frame(Jitter, Vec::new());

        let results = w.app.collect_results();
        let without: Vec<(&str, &str)> = results
            .tests_without_result
            .iter()
            .map(|t| (t.run.test.as_str(), t.run.devices[0].name.as_str()))
            .collect();
        assert_eq!(
            without,
            [
                ("Polling Rate", "Office Mouse"),
                ("Stutter", "Office Mouse"),
                ("Acceleration", "Gaming Mouse"),
                ("Jitter", "Gaming Mouse"),
            ]
        );
        let not_run = &results.export_info.tests_not_run;
        assert_eq!(not_run.len(), 8, "{not_run:?}");
        assert!(!without
            .iter()
            .any(|(test, _)| not_run.iter().any(|n| n == test)));
        assert!(results.test_runs.is_empty());
        let csv = w.csv();
        for row in [
            "Info,Tests Without a Result,\"Polling Rate, Stutter, Acceleration, Jitter\"\n",
            "Stutter,Device,Office Mouse\n",
            "Stutter,No Result,too little fast movement to time the reports\n",
            "Jitter,No Result,every sample was set aside\n",
        ] {
            assert!(csv.contains(row), "{row} in {csv}");
        }
        let json = results.to_json().unwrap();
        assert!(json.contains("\"tests_without_result\"") && json.contains("\"reason\""));

        // Cleared by the user: there is no run left to speak of
        w.frame(Stutter, Vec::new());
        assert!(w.app.mouse_line(Stutter).starts_with("Last run: Office"));
        w.click_on(Stutter, "Reset");
        assert_eq!(
            w.app.mouse_line(Stutter),
            format!("Mouse: {}", w.app.measured_mouse().info.label())
        );
        let info = w.app.collect_results().export_info;
        assert!(info.tests_not_run.iter().any(|t| t == "Stutter"));
    }

    #[test]
    fn every_test_page_says_why_no_mouse_is_measured() {
        let mut w = Window::with_two_mice(Config::default());
        for (page, _) in TEST_PAGES {
            let shown = w.frame(page, Vec::new());
            assert!(shown.contains("Move or click the mouse you want to test."));
            for wrong in ["usermod", "macOS yet"] {
                assert!(!shown.contains(wrong), "{shown}");
            }
        }
        let why = |bridge: &InputBridge| why_no_raw_input(Ok(bridge));
        w.use_mouse(1, ActiveTest::Stutter);
        let bridge = w.app.input_bridge.as_mut().unwrap();
        assert_eq!(why(bridge), None);
        bridge.set_choice(DeviceChoice::Pointer);
        assert!(why(bridge).unwrap().contains("set Measure there to Auto"));
        bridge.set_choice(DeviceChoice::Auto);

        // Nothing plugged in, then a mouse the user may not open
        let mut w = Window::new(Config::default());
        assert!(w
            .frame(ActiveTest::PollingRate, Vec::new())
            .contains("No mouse is connected"));
        w.send(BridgeMessage::Unreadable(1));
        assert!(w
            .frame(ActiveTest::PollingRate, Vec::new())
            .contains("permission denied"));
        for reason in [
            NoRawInput::Denied(2),
            NoRawInput::NoInputDevices,
            NoRawInput::NoMouse,
            NoRawInput::RegistrationFailed,
            NoRawInput::Unsupported,
        ] {
            let text = why_no_raw_input(Err(reason)).unwrap();
            assert!(!text.contains("Move or click"), "{reason:?}: {text}");
        }
    }

    #[test]
    fn exports_say_which_results_lost_reports() {
        use ActiveTest::{AutoTest, Stutter};
        let mut app = MouseTestKitApp::with_parts(Config::default(), None);
        assert!(app.collect_results().reports_lost.is_empty());
        // Reports lost during a Stutter run with Auto Diagnostics going too
        app.lost_reports.update(&[AutoTest, Stutter], Stutter, true);
        let results = app.collect_results();
        assert_eq!(results.reports_lost, ["Auto Diagnostics", "Stutter"]);
        let csv = results.to_csv();
        assert!(csv.contains("\nStutter,Reports Lost,"), "{}", csv);
        assert!(results.to_json().unwrap().contains("\"reports_lost\""));
    }

    #[test]
    fn results_name_the_mouse_they_were_measured_on() {
        use ActiveTest::{AutoTest, Dpi, Stutter};
        let (bridge, sender) = InputBridge::for_test();
        sender
            .send(unit_device(1, "Office Mouse", "event3", "secret-serial-1"))
            .unwrap();
        sender
            .send(unit_device(2, "Gaming Mouse", "event4", "secret-serial-2"))
            .unwrap();
        let mut app = MouseTestKitApp::with_parts(Config::default(), Some(bridge));
        app.poll_input(false);
        // Nothing moved yet: the pointer is what would be measured
        assert!(app.mouse_line(Stutter).starts_with("Mouse: System pointer"));
        sender.send(press(1)).unwrap();
        app.poll_input(false);
        assert_eq!(app.mouse_line(Stutter), "Mouse: Office Mouse");

        // Auto Diagnostics on mouse 1, then mouse 2 is chosen
        app.auto_test_panel
            .set_device(app.measured_mouse().info.clone());
        app.auto_test_panel.start_for_test(true);
        app.note_runs();
        assert_eq!(app.mouse_line(AutoTest), "Mouse: Office Mouse");
        for secs in 0..300 {
            app.auto_test_panel.tick_for_test(f64::from(secs));
        }
        assert!(!app.auto_test_panel.is_running());
        app.note_runs();
        sender.send(press(2)).unwrap();
        app.poll_input(false);
        assert_eq!(
            app.mouse_line(AutoTest),
            "Last run: Office Mouse. Next run: Gaming Mouse (event4)"
        );
        assert_eq!(app.mouse_line(Dpi), "Mouse: Gaming Mouse");

        let results = app.collect_results();
        let info = &results.export_info;
        assert_eq!(info.devices.len(), 1);
        assert_eq!(info.devices[0].name, "Office Mouse");
        assert_eq!(info.note, None);
        assert_eq!(info.tests_not_run.len(), 11);
        assert_eq!(results.test_runs.len(), 1);
        assert_eq!(results.test_runs[0].test, "Auto Diagnostics");
        let report = &results.auto_diagnostics.as_ref().unwrap().report;
        assert_eq!(report.device, Some(info.devices[0].clone()));
        // What identifies the user's own device stays out of the files
        for text in [results.to_json().unwrap(), results.to_csv()] {
            assert!(text.contains("Office Mouse"));
            assert!(!text.contains("secret-serial"), "{text}");
        }
    }

    #[test]
    fn pages_that_keep_samples_name_the_mouse_of_every_run() {
        use ActiveTest::{Jitter, Stutter};
        let mouse = |name: &str, unit: &str| MeasuredMouse {
            info: DeviceInfo::from_evdev(name, Connection::Usb, 0x046d, 0xc077),
            unit: Some(unit.to_string()),
        };
        let (a, b) = (mouse("Mouse", "port 1"), mouse("Mouse", "port 2"));
        let mut log = RunLog::default();
        for m in [&a, &b, &b] {
            log.update(&[Jitter, Stutter], m);
            // Still running: another mouse is not measured by this run
            log.update(&[Jitter, Stutter], &a);
            log.update(&[], m);
        }
        assert_eq!(log.run(Jitter).unwrap().mice, [a.clone(), b.clone()]);
        assert_eq!(log.run(Stutter).unwrap().mice, [b]);
        // The samples were cleared before the next run
        log.forget(Jitter);
        log.update(&[Jitter], &a);
        assert_eq!(log.run(Jitter).unwrap().mice, [a]);
    }

    /// Mouse `id`, a Bolt receiver in `port`, and its real name.
    fn receiver_mouse(id: u64, port: &str) -> (BridgeMessage, BridgeMessage) {
        let info = DeviceInfo::from_evdev("Logi Bolt receiver", Connection::Usb, 0x046d, 0xc548);
        let named = BridgeMessage::Named {
            id,
            unit: port.to_string(),
            info: info.with_name("MX Master 3S"),
        };
        let device = InputDevice {
            id,
            info,
            location: port.to_string(),
            unit: port.to_string(),
        };
        (BridgeMessage::Added(device), named)
    }

    const PLAIN: &str = "Logi Bolt receiver (046D:C548, USB receiver)";
    const REAL: &str = "MX Master 3S (046D:C548, USB receiver)";

    #[test]
    fn a_name_found_during_a_run_goes_everywhere_and_ends_nothing() {
        use ActiveTest::{AutoTest, Dashboard, Dpi, Jitter, Stutter};
        let mut w = Window::new(Config::default());
        let (added, named) = receiver_mouse(1, "port 1");
        w.send(added);
        // Another one of the same model, whose name is not known
        w.send(receiver_mouse(2, "port 2").0);
        w.jitter_sample(1, &[(1, 0); 60]);
        w.use_mouse(1, Dpi);
        w.give_dpi(1600);
        w.app.stutter_panel.start_for_test();
        w.frame(AutoTest, Vec::new());
        w.app.auto_test_panel.start_for_test(true);
        w.app.auto_test_panel.tick_for_test(3.0);
        assert!(w.frame(Stutter, Vec::new()).contains(PLAIN));
        w.app.config_dirty_since = None;

        w.send(named);
        // Every page, and the run finished under the new name
        for page in [Stutter, AutoTest, Jitter, Dpi] {
            let shown = w.frame(page, Vec::new());
            let line = shown.lines().find(|l| l.starts_with("Mouse: ")).unwrap();
            assert_eq!(line, format!("Mouse: {REAL}"), "{page:?}");
            assert!(!shown.contains(PLAIN), "{page:?}: {shown}");
        }
        let shown = w.frame(Dashboard, Vec::new());
        let measuring = "Measuring MX Master 3S (046D:C548, USB receiver, port 1)";
        assert!(shown.contains(measuring), "{shown}");
        assert!(w.app.stutter_panel.is_running());
        assert!(w.app.auto_test_panel.is_running());
        assert!(w.app.auto_test_panel.on_run_mouse_for_test());
        // Still the same mouse for its DPI, also after a restart
        assert_eq!(w.known_dpi(), Some(1600.0));
        assert!(w.app.config_dirty_since.is_none(), "nothing to save");
        assert_eq!(w.app.config.dpi_mouse, Some(mouse_key("port 1")));

        // To its end: nobody does what the steps ask for
        let end = (4..600).find(|&secs| {
            w.app.auto_test_panel.tick_for_test(f64::from(secs));
            !w.app.auto_test_panel.is_running()
        });
        assert!(end.is_some());
        assert!(w.frame(AutoTest, Vec::new()).contains(REAL));
        let results = w.app.collect_results();
        let report = &results.auto_diagnostics.as_ref().unwrap().report;
        assert_eq!(report.device.as_ref().unwrap().label(), REAL);
        for text in [results.to_json().unwrap(), results.to_csv()] {
            assert!(text.contains("MX Master 3S"), "{text}");
            assert!(!text.contains("Logi Bolt receiver"), "{text}");
        }
        // The other receiver keeps its name
        let devices = w.app.input_bridge.as_ref().unwrap().devices();
        let other = devices.iter().find(|d| d.id == 2).unwrap();
        assert_eq!(other.info.label(), PLAIN);
    }

    #[test]
    fn a_name_found_after_a_run_reaches_its_results() {
        // Also when the mouse was unplugged and is back under a new ID
        let mut w = Window::new(Config::default());
        w.send(receiver_mouse(1, "port 1").0);
        w.use_mouse(1, ActiveTest::AutoTest);
        w.app.auto_test_panel.start_for_test(true);
        w.app.note_runs();
        for secs in 1..=120 {
            w.app.auto_test_panel.tick_for_test(f64::from(secs));
        }
        w.send(BridgeMessage::Removed(1));
        assert!(w.frame(ActiveTest::AutoTest, Vec::new()).contains(PLAIN));
        let (added, named) = receiver_mouse(5, "port 1");
        w.send(added);
        w.send(named);
        w.use_mouse(5, ActiveTest::AutoTest);
        let results = w.app.collect_results();
        let report = &results.auto_diagnostics.as_ref().unwrap().report;
        assert_eq!(report.device.as_ref().unwrap().label(), REAL);
        assert_eq!(results.test_runs[0].devices[0].label(), REAL);
    }

    #[test]
    fn every_test_page_has_its_export_name() {
        let app = MouseTestKitApp::with_parts(Config::default(), None);
        let names: Vec<&str> = app.collect_results().tests().map(|(name, _)| name).to_vec();
        assert_eq!(names, TEST_PAGES.map(|(_, name)| name));
    }

    #[test]
    fn dashboard_renders_without_raw_input() {
        let mut app = MouseTestKitApp::with_parts(Config::default(), None);
        render_dashboard(&mut app);
        assert!(!input_source_status(Err(NoRawInput::Unsupported)).raw);
        // The reason decides the help: the group does not help a container
        let detail = |reason| input_source_status(Err(reason)).detail;
        assert!(detail(NoRawInput::Denied(3)).contains("usermod"));
        assert!(!detail(NoRawInput::NoInputDevices).contains("usermod"));
        assert!(detail(NoRawInput::NoInputDevices).contains("container"));
    }
}
