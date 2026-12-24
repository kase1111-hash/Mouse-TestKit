# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Auto Diagnostics**: a guided one-minute check-up (GUI panel and CLI menu
  option 13) that looks for faults by itself across five steps (rest, movement,
  clicks, scroll, lift) and reports a verdict with explained findings: phantom
  movement/clicks/scrolls at rest, stutters and unstable or very low polling
  rate, switch bounce (accidental double clicks), micro-presses, sticky and
  stuck buttons, scroll-wheel skips or a dead direction, and lift-off jumps.
  The report is included in JSON/CSV exports. The engine lives in
  `analysis::diagnostics` and is covered by synthetic-fault unit tests
- Shared stroke segmentation (`analysis::strokes`) used by the acceleration,
  angle-snapping and diagnostics tests
- Headless egui smoke tests that render every GUI panel with synthetic input
- Polling panels show the nearest nominal rate (125/250/500/1000/... Hz)
- Windows raw input now reports side/extra buttons
- Comprehensive project documentation
- **GUI device selection**: the raw-input bridge reads every mouse-like device,
  locks onto the one you actually move (shown by name on the Dashboard, with a
  picker to choose another) and picks a mouse up again after it is unplugged
  and replugged; Windows filters raw input by device the same way
- Shared, unit-tested analysis modules for lift-off jumps (`analysis::liftoff`,
  used by the CLI test, the GUI Lift-Off test and Auto Diagnostics) and scroll
  wheel faults (`analysis::scroll`)
- `input::fetch_timed_events`: CLI tests get one event per hardware report with
  its device timestamp (kernel time on Linux, raw-input thread time on Windows)
- **Tests on a simulated fleet of mice** (`tests/fleet*.rs`): 36 healthy mice
  from a 100 Hz PS/2 mouse to 8 kHz, wired, with a receiver and over Bluetooth,
  400 to 30,000 DPI, 8- to 16-bit reports, in gentle, brisk and vigorous hands.
  A healthy one must come out healthy with its real report rate; each fault put
  into them must be named, or the step left open, and nothing else blamed
- **Your mouse's DPI** can be confirmed (or taken over from a measurement) on
  the DPI Accuracy, Lift-Off, Jitter and Auto Diagnostics pages. It is
  remembered for each mouse, so another one is never judged with it; the CLI
  asks for it. With it, distances are judged in mm
- **Trackballs, pointing sticks and mice without a wheel** can leave out the
  Auto Diagnostics steps they cannot do and still pass
- **Middle, side and further buttons** are tested and named on the Click, Click
  Stickiness and Double-Click pages, in the CLI and in Auto Diagnostics (Linux
  reads up to 16 buttons, Windows 5)
- **How many reports really arrive** is shown when it differs from the polling
  rate, and whether the mouse keeps its own slower pace (harmless) or reports
  are being lost
- **The Auto Diagnostics report** says under the verdict which steps gave no
  result and why, names the mouse it was made for and what it does not cover
- **A report rate that changes** while you move (power saving, a weak link,
  software that switches it) is named with both rates, the usual causes and what
  to do, alike in Auto Diagnostics, Polling Rate, Stutter and the CLI. It was
  "frequent stutters" in one test and "Excellent" in another
- **A cursor that jumps by itself** while the mouse lies still is named, in Auto
  Diagnostics and both Jitter tests, instead of being put down to a late hand
- Every test page names the mouse its results come from, says why no mouse can
  be read directly, and says when a run stopped because the mouse went away
- JSON and CSV exports list the mouse and start time of each test, the tests not
  run and, with the reason, those that ran without a result; every DPI and jitter
  sample names its mouse. Serial numbers, Bluetooth addresses and system paths are
  left out
- The USB scanner shows how often a mouse asks to be polled, and always says
  which mice it cannot list
- **Real mouse names on Windows**: every mouse was called "Mouse". It now goes
  by the name it gives itself (USB), its name in Windows' list of Bluetooth
  devices, or what a Logitech receiver says is paired with it, for example "MX
  Master 3S (046D:C548, USB receiver)". The receiver is only read, nothing on
  it is changed. With several mice paired the name says so instead of guessing;
  when nothing can be found out, the receiver is named. The name is looked up in
  the background: no test waits for it or ends by it, and reports and exports use
  it. The CLI shows it when a mouse is selected
- **Lost clicks** are looked for in the beat of the clicking (Auto Diagnostics,
  Click Response page, CLI Click Stickiness Test): a click that never arrives
  leaves a gap of two or three beats, and the result says after which click.
  One gap is a note, two or more leave the step undecided, never a fault: a
  hand that skips a beat looks the same, so you are asked to count along.
  Longer gaps that look like your own are named too, and clicks too uneven, in
  groups or too few give "Cannot tell" with the reason. A clean result says how
  much it is worth. The JSON export holds the times between the clicks and the
  numbers behind the result, the CSV export the result;
  `tests/click_rhythm.rs` measures on a model of the hand how often a mouse that
  loses clicks is noticed and a healthy one is accused
- **How long the wheel spins freely**: the Scroll Wheel page times how long the
  wheel goes on after a flick without a new push ("Longest Spin", in seconds and
  notches, also in the exports) and says how to test a wheel made for it. A wheel
  that goes further than a push of the finger but soon stops is told apart from
  one that turns freely, with what may slow it down. It is never called a fault:
  with its clicks switched on, a good wheel stops as soon as a stuck one

### Fixed
- **Lost clicks went unnoticed**: a mouse that drops clicks passed the check-up
  as Healthy, because the click step simply waited for another click. Texts that
  said lost clicks cannot be seen are corrected
- **A receiver with a low-energy link** (Logitech's Bolt, for example) was shown
  as a 125 Hz mouse, with the advice to raise a setting that it does not have. It
  is now read as what it is, 133 Hz or 114 Hz, however the computer asks for its
  reports, and the text says that this pace is normal for an office mouse. Reports
  lost on such a link are no longer explained as a normal low rate
- A finger that catches a spinning wheel and throws it the other way no longer
  counts as a skip
- The stutter page and the CLI say "typical interval" instead of "median": on slow
  connections it is an average
- The lift step of Auto Diagnostics said "1 lift or set-down movement(s)
  checked" after three clean lifts, as if two had been missed. It now says that
  a clean lift leaves no movement to count, and which test counts the lifts
- **The export buttons could not be reached in a low window**: at the size the
  program opens with, the last tests of the sidebar, JSON, CSV and About were
  below the edge of the window, and in a somewhat higher one they were drawn
  over each other. The export now always stays in view, the list of tests above
  it scrolls, and a finished Auto Diagnostics run can be saved from its own page
- A test page opened as far scrolled down as the one before had been left, with its
  Start button out of view
- The Stutter and Click pages and a finished Auto Diagnostics report were a little
  wider than the window as it opens, and the box to click in during the check-up was
  partly below its edge
- The Dashboard's third column of tests was cut off in that window: the cards
  now take as many columns as fit, and pages too wide for the window scroll
  sideways
- **Healthy mice were warned about**:
  - a mouse whose own clock is slower than its port (750 Hz on a 1 kHz port)
    was "unstable", and Bluetooth mice on slow connections stuttered. That the
    mouse sets this pace itself is only said when the reports leave no doubt and
    nothing else is wrong with the movement
  - one brief hiccup could throw away all the movement before it, on mice at
    1 kHz and more
  - 4 and 8 kHz mice read by a busy computer were shown rates such as 10438 Hz
    and told that reports are lost. Rates no mouse can have are not shown, and
    reports read a little late are a note ("Reports arrive unevenly")
  - one late report ended a check-up in "Needs attention", and a good wireless
    mouse with a few barely late reports was rated Poor: stutters are now
    judged by the time lost to them, over 10 s of fast movement instead of 3
  - a sensor flickering by a count on the spot was drifting; a click made while
    the hand was still leaving was a phantom click. Trembling that is normal at a
    high DPI asks for the DPI when it was not given
  - fast clicking was a worn switch: a quick second press now counts only when
    it splits one click in two. People who hold clicks longer, or for uneven
    times, had sticky buttons
  - a wheel that springs back a notch as it stops was skipping
  - corrections at the mark, overshooting, a halt on the way and a trembling hand
    were strong acceleration
  - hard stops of a trackball were freezes on the Stutter page, which now knows
    the "Cannot be lifted" tick of Auto Diagnostics
  - a mouse set to another DPI stage was badly calibrated
  - small report formats, as in most office mice, are now a note about the
    mouse's limit; a warning only when the DPI is set so high for them that
    everyday movement (30 cm/s) is cut short
- **Faults that were missed**:
  - freezes at report rates below 1 kHz, with the movement arriving a report
    late, and up to 3 s long. One that cannot be told from a hard stop of the
    hand leaves the step undecided instead of passing, and stops that may have
    been the hand are told, with what to do if you did not stop
  - reports lost on the way: from a fifth missing, Auto Diagnostics, the Stutter
    page and the CLI all say so, with the rate the port really has. When the
    reports hold too few counts to tell, they say that and what to do
  - slow drift at rest, shown with its speed
  - angle snapping: the test asked for lines too steep to show it. It now asks
    for barely tilted ones (1-3 degrees) and calls steeper ones inconclusive.
    Lines too quick for a slow connection, or drawn without a pause, are named as
    the reason, and 10 reports are enough to judge a line. The last counts of a
    line that ends softly are no longer listed as a line "too short"
  - acceleration of 5-15% was a clean result; it is now inconclusive, with what to
    do: marks about 20 cm apart, or a hard stop at each end
  - wrong-way wheel notches at a slow pace (a re-test is asked for)
  - a sensor losing track on fast passes, which the acceleration test now
    reports as losing counts
  - movement cut off by the report size on PS/2 ports
- **An 8 kHz mouse moved at moderate speed** was shown as 4000 Hz; the program
  now asks for faster movement or 1600 DPI. A USB rate is only named when the
  measurement is close to it
- **DPI test**: results say whether the DPI is too high or too low, how much
  placing the mouse by hand explains, and one result from the median of the
  samples. Without a DPI from you, a reading is not judged. Numbers can be typed
  as you write them (1,600, 1.6k, 12,5 cm); text that cannot be used changes
  nothing and is pointed out. The export names the DPI the samples were compared
  with, and samples of two mice are not mixed. Samples that contradict each other
  give no result, and under about 4 cm the sensor is never called off
- **Jitter test**: a bumped sample is set aside with the reason instead of being
  rated, and results are in mm as well as counts. The rating is about one mouse,
  which the page names, and every sample keeps the DPI it was taken at
- **Lift-off**: hand movements over slow Bluetooth links are no longer called
  jumps, and a cursor that moves during most lifts is no longer a clean result
- **Unplugging the mouse with a button held down** was a stuck button
- The CLI test suite no longer gives "too little data" as the reason for every
  inconclusive test
- **A selected mouse that sends nothing** gets one clear message instead of a
  suspicion against each part, and the CLI checks it before starting. On Linux
  a CLI test stops with an explanation when another program has taken the mouse
- **When no mouse can be read**, the help fits the cause (permissions, no input
  devices, no mouse connected) instead of always naming the `input` group
- Pages show a dash instead of a made-up 0 ms or 50% before anything is measured
- **A lost mouse went unnoticed in the CLI**: unplugging the mouse or its
  receiver (or a Windows device removal) left tests judging the silence. Every
  CLI test now stops, keeps what it measured before, and reports a clean result
  as Inconclusive; CLI Auto Diagnostics is never Healthy over an input loss
- **Reports lost to a full input buffer** (an 8 kHz mouse on a busy machine,
  `SYN_DROPPED`) looked like stutters, freezes, bounces or a stuck button. The
  CLI and GUI now detect the loss, time and count nothing across it, restore a
  button release lost in it, say so in the results and record it in exports;
  CLI loops wake as soon as the mouse sends data instead of sleeping
- **GUI runs mixed two mice** when another mouse was pinned on the Dashboard or
  took over after an unplug; a run now ends with a note when the measured
  device changes, on any page
- **Dropouts that throw away movement** were not detected: a 0.1-1 s gap with
  full-speed reports on both sides (at 1 kHz and up, which no hand produces)
  is now a freeze, as is a freeze whose catch-up turned away while circling.
  Reports pinned at a report-format limit (127, 2047 or 32767 counts) are
  reported as movement lost at high speed
- **Bluetooth mice** that deliver several reports per connection event were
  rated unstable or stuttering; rate, stutters and stability are now judged
  per delivery, and no USB rate is named for Bluetooth rates (including a
  steady 133 Hz)
- **Lift-off** could not tell a quick hand nudge from a sensor jump. Movements
  are now classified by shape: a jump starts and stops more abruptly than a
  hand can (about 30 m/s^2), a smooth hand movement is not judged, and anything
  in between is a possible jump; stray counts no longer hide a spike, and
  timestamp jitter at 4-8 kHz is tolerated. Jumps at an assumed DPI are only
  possible jumps everywhere. The GUI test can be stopped from the keyboard, the
  move onto its Stop button is not counted, and it shows when it is waiting for
  the mouse to be still
- The scroll panel without raw input no longer judges skips on frame times
- Linux GUI: the "add yourself to the input group" hint is shown when the mouse
  is unreadable, even if another input device can be read
- Windows: two units of the same mouse model get different labels, and input
  from a device that was just removed cannot re-add it
- CLI click reaction test: quitting at the start prompt is "not run", not
  inconclusive
- **Timing used read time, not report time**: CLI tests and the GUI bridge
  stamped events when the queue was drained, so a batch of reports looked
  simultaneous and 2-8 kHz mice read as millions of Hz (CLI polling) or as
  ~476 Hz (CLI Auto Diagnostics). Kernel/raw-input timestamps are used now
- **Healthy mice flagged for stutter**: mice only report when counts build up,
  so slow movement, reversals and brief stops leave normal 2-20 ms gaps.
  Polling and stutter (GUI, CLI, Auto Diagnostics) are now judged only between
  reports fast enough to prove the mouse reported every poll, against the
  median interval with a 2.5 ms floor; with too little fast movement the result
  is "move faster" / inconclusive. Pairs of reports must point the same way, so
  reversals and brief stops are not timed. The CLI stutter totals also
  re-counted the same window several times a second, and the CLI polling
  monitor timed slow movement, showing a fraction of the real rate
- **Freezes were invisible**: a 0.1-1 s gap in the middle of fast movement (a
  wireless dropout or the sensor losing tracking) was ignored by Auto
  Diagnostics and the Stutter test. It is now reported when the held-back
  movement arrives after the gap
- **Auto Diagnostics verdicts**: a stuck button, a dead right button or a dead
  wheel could still end "Healthy"; untested or skipped parts now make the
  verdict Inconclusive and say what was not tested. One bump, or a hand that
  lets go late, during the rest step no longer reads as sensor drift (movement
  must recur in 3 separate seconds after a 2 s settle). Switch bounce uses one
  rule everywhere (Auto Diagnostics, GUI and CLI double-click tests): 1-2
  bounces mean re-test, 3 or more a failing switch, whatever the number of
  clicks. Scroll skips are counted once, as in the Scroll test. Without raw
  input the timing-based checks are skipped instead of being judged on frame
  times, wheel deltas are summed into whole notches, a run keeps the input it
  started with, and losing raw input mid-run makes the result inconclusive.
  Checks that did not run show "not tested" instead of 0. Abort no longer sits
  under the click target, and export is disabled mid-run
- **Lift-off** (CLI, GUI and Auto Diagnostics) checked one axis of one report:
  real jumps spread over several reports were missed and ordinary starts at
  high DPI were flagged. Motion is now summed over 100 ms after a pause and
  compared with a physical distance (2 mm) at the mouse's DPI; tests need real
  lifts before saying "no jumps", and an assumed DPI is stated
- **Sticky clicks**: a single normal 100-150 ms click was called sticky (CLI
  and GUI). The Auto Diagnostics rule (250 ms, at least 2 long holds) is used
  everywhere, a button still held at the end is reported, and clicks on the
  panel's own Stop button are no longer recorded
- **CLI double-click test** missed a bounce on release (press within 25 ms of
  the previous release)
- **CLI angle-snapping test** asked for diagonal lines (which snapping never
  changes) and measured X and Y events separately, so it could never detect
  snapping; it now uses the GUI's stroke analysis with near-axis lines
- **DPI test**: the GUI summed path length (overshoot and wobble read high) and
  the CLI counted only X and started counting before the mouse was on the
  start mark. Both now use net displacement, distance in inches or cm, and a
  wider DPI range (also kept when the settings are reloaded); the CLI uses the
  median of samples, asks again when it cannot read the DPI you typed instead
  of assuming 800, and reports a result more than 25% off as a setup problem
- **Jitter** recorded the click on "Take Sample" (GUI) and the hand letting go,
  and the CLI rated one bump as sensor noise; both now wait 2 s and set aside
  disturbed samples. A GUI sample keeps recording when you switch pages
- **CLI tests that saw no input** (jitter, lift-off) reported a clean result;
  they now check that the selected mouse moves first. Input queued while
  choosing the device is discarded instead of being read as a bounce or a
  jump, and stickiness and double-click results list which buttons registered
- **Click tests (GUI)** counted presses anywhere in the window, including the
  sidebar and the panel's own buttons; without raw input they also missed
  clicks shorter than a frame and judged bounce from frame times. Presses now
  count only on the test target, and frame-timed results say so
- **Scroll wheel (GUI)** graded the user's scrolling rhythm ("Poor") and
  claimed missed-step detection it did not have. It now detects reversed
  notches and a direction that never registers; high-resolution wheel deltas
  add up on Windows instead of being dropped
- **Acceleration tests** claimed to verify OS acceleration and "1:1" input,
  although raw counts are read before OS acceleration; they now cover
  sensor/firmware acceleration only. Passes are compared by their median, and
  out-and-back strokes, the return trip and the move to the GUI's Stop button
  are no longer counted as passes. Lost counts at speed are not called
  acceleration, and the export says which verdict and input the run used. On
  Windows the CLI no longer records a second pass on every SPACE release
- **USB conflict scan** read only device-level classes, so mice were "Other"
  and it could never report anything. It now reads interface classes, link
  speed and hubs, and treats a shared bus as information, not a conflict
- **CLI click reaction test** recorded clicks made before the cue as ~0 ms; it
  now rejects false starts, randomises the delay and says it measures human
  reaction time, not mouse latency (GUI text no longer claims latency either)
- **CLI standard runner** reported every test as successful even when it was
  quit or no mouse was found
- **Without raw input** (macOS, Linux outside the `input` group) the polling,
  stutter and DPI panels showed the display frame rate and OS-accelerated
  pointer movement as mouse measurements; they now explain that raw input is
  required
- Windows CLI merged every mouse and touchpad into the selected device and
  ignored side buttons; it now filters by device and ignores absolute reports,
  and clicks on the console window no longer paste into the test
- CLI screens drawn in raw mode no longer render as a staircase, and the batch
  runner no longer counts a test without a mouse as run
- The GUI Polling panel's Start now clears the previous run's Min/Max/Avg
- Loaded GUI config values are clamped to the ranges the UI allows
- CI: the retired `macos-13` runner left the Intel macOS job queued until it
  was cancelled (it is now cross-compiled on `macos-latest`), and new clippy
  lints are fixed
- **Acceleration test (GUI)** reported acceleration on every mouse: it compared
  the size of individual reports, which grows with speed by definition. It now
  compares the counts produced by whole passes over the same distance at slow
  and fast speeds, and says so when the speeds were too similar to judge
- **Angle-snapping test (GUI)** flagged normal mice because integer sensor
  counts make most slow reports exactly axis-aligned. It now judges whole
  strokes: a slightly tilted freehand stroke that comes out perfectly straight
  and on-axis is the signature of snapping
- **Double-click test** used the widget's `clicked()`, which merges several
  presses in one frame into a single click and therefore could not see a
  bouncing switch. It now counts raw button presses (and egui pointer events
  as a fallback) and also flags a press within 25 ms of the previous release
- **Polling rate** was the number of reports in the last second, so the first
  fraction of a second of movement produced tiny readings that stuck in "Min".
  It is now derived from the median report interval (GUI and CLI)
- **Scroll wheel** counted every notch twice and totals were inflated 120x on
  kernels that emit `REL_WHEEL_HI_RES`; only the notch event is used now
- **CLI tests stalled** until the mouse moved because the evdev device was
  opened in blocking mode: the quit key and timed samples (jitter, click
  response) only worked while the mouse was producing events
- The raw-input channel grew without bound while the pointer was outside the
  window and no test was running (the GUI never repainted, so never drained
  it). The channel is now bounded and the app repaints periodically when idle
- Config was written to disk on every frame while a slider was dragged; it is
  now debounced and flushed on exit
- CSV/JSON export contained `f64::MAX` for the minimum hold time of a button
  that was never clicked
- CLI angle-snapping average angle was an arithmetic mean, which broke for
  movements straddling +/-180 degrees; it is now a circular mean
- Dashboard shows whether raw input is active and how to enable it on Linux
- Documented Rust requirement corrected to 1.92 (required by eframe 0.35)

### Changed
- A mouse behind a USB receiver is shown and exported with the connection "USB
  receiver" instead of "USB", on Linux too, when its ID or name tells
- The "Not covered" line of the report names lost clicks, with the button and the
  reason, when the clicks could not be judged
- Without raw input a check-up with no problems reads "No fault found (limited
  check)" instead of "Healthy"
- The click step of Auto Diagnostics asks for 10 right clicks and a steady beat of
  one or two clicks a second, waits up to 60 s for them, and says so when the time
  is up before all are made; the scroll step needs 5 notches each way
- The CLI acceleration test takes SPACE on the start mark and again on the end
  mark; there are no slow and fast modes any more
- Exports: ratings can have the new values "Not judged" (DPI), "Cursor jumps" and
  "Possible jumps" (jitter); the DPI target is the one the samples were compared
  with, and `target_assumed` says whether you gave it
- The default DPI distance is 4 in (10 cm) instead of 2 in; a saved 2 in from an
  earlier version is changed once
- The Double-Click page no longer counts quick normal clicking as
  "Double-Clicks". The CSV rows `CPS` and `Double-Clicks` are now `Best CPS`,
  `Average CPS` and `Intervals up to 500 ms`; JSON keys are kept. Click counts
  in the Auto Diagnostics metrics no longer include bounces
- The GUI stutter threshold defaults to 2.5x the median interval, like the CLI
  and Auto Diagnostics (a saved old default of 2.0x is updated)
- A measured polling rate of 60-110 Hz is noted as normal for Bluetooth
  instead of flagged, and no USB nominal rate is shown for it (Auto
  Diagnostics, Polling panel and CLI); only rates under 60 Hz are a warning
- Exports keep their existing JSON keys and add fields that say what the
  numbers are (units, long-hold threshold and verdicts, scroll skips, lift-off
  distances in mm, DPI sample ratings, stutter rating and freezes); CSV labels
  say counts instead of px, and "not tested" instead of 0
- Updated `eframe`/`egui` from 0.29 to 0.35 and `egui_plot` from 0.29 to 0.36,
  migrating to the new `eframe::App::ui` entry point, `egui::Panel` API,
  `CornerRadius` styling, and named plot-item constructors
- Updated `evdev` from 0.12 to 0.13, migrating to the `KeyCode`,
  `RelativeAxisCode`, and `EventSummary` event API
- Updated `crossterm` from 0.27 to 0.29 and `rfd` from 0.15 to 0.17
- Formatted the entire codebase with `rustfmt` so the CI formatting check passes

## [0.1.0] - 2025-01-01

### Added
- Initial release of Mouse TRAP
- GUI application with egui framework
- CLI application for Linux
- **Polling Rate Monitor** - Real-time Hz measurement with graph visualization
- **Stutter Detection** - Movement irregularity detection with visual graphing
- **USB Conflict Detection** - Shows devices sharing USB controller/hub
- **Click Response Test** - Button latency measurement
- **Click Stickiness Test** - Stuck click detection
- **Lift-Off Distance Test** - Cursor jump detection during lift
- **DPI Accuracy Test** - Actual vs configured DPI verification
- **Angle Snapping Detection** - Artificial movement straightening detection
- **Acceleration Detection** - Unwanted acceleration curve testing
- **Double-Click Test** - Switch failure detection
- **Jitter Test** - Sensor noise measurement at rest
- **Scroll Wheel Test** - Scroll functionality validation (GUI only)
- **Run All Tests** - Complete test suite execution
- Cross-platform support (Linux, Windows, macOS)
- Test result export functionality
- Configurable test parameters
- Dark theme UI

### Platform Support
- Linux x64 (GUI + CLI) with X11/Wayland
- Windows x64 (GUI only)
- macOS ARM64 (GUI only)
- macOS x64 (GUI only)
