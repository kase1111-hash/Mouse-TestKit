# Claude.md - Mouse TRAP

## Project Overview

Mouse TRAP (Test Response And Positioning) is a cross-platform mouse diagnostics and testing utility written in Rust. It provides both GUI and CLI interfaces for testing mouse hardware performance, including polling rate, click response, jitter, DPI accuracy, and more.

## Tech Stack

- **Language**: Rust (Edition 2021, requires 1.92+)
- **GUI Framework**: eframe/egui with egui_plot for graphs
- **Platform Input**: evdev (Linux), winapi Raw Input (Windows)
- **Serialization**: serde/serde_json for config and export
- **Terminal**: crossterm for CLI raw input handling

## Build Commands

```bash
# Debug build (GUI)
cargo build --bin mouse-testkit-gui

# Release build (GUI)
cargo build --release --bin mouse-testkit-gui

# CLI build (Linux and Windows)
cargo build --release --bin mouse-testkit

# Ultra-compact build
cargo build --profile keychain --bin mouse-testkit-gui
```

## Test and Lint Commands

```bash
cargo test --verbose          # Run tests
cargo fmt --check             # Check formatting
cargo fmt                     # Apply formatting
cargo clippy -- -D warnings   # Lint with strict warnings
```

CI runs `cargo clippy --all-targets --all-features -- -D warnings`, so test
code must be lint-clean too. `cargo test` includes headless egui smoke tests
that render every GUI panel with synthetic input (no display needed).

## Project Structure

```
src/
├── main.rs                   # CLI entry point (Linux/Windows)
├── lib.rs                    # Library re-exports (types, analysis, device)
├── device.rs                 # Names a mouse and its connection; why none can be read
├── types.rs                  # Shared MouseEvent and MouseButton types
├── evdev_input.rs            # Linux evdev reader shared by CLI and GUI (drops, resync)
├── mouse_name/               # Looks up what a mouse is called on Windows
│   ├── mod.rs                # Chooses the name, look-up thread (pure, unit-tested)
│   ├── receiver.rs           # Asks a Logitech receiver what is paired (HID++, fakes in tests)
│   └── windows.rs            # Collects the facts from Windows (FFI only)
├── input.rs                  # Linux input via evdev
├── input_windows.rs          # Windows input via Raw Input API
├── terminal.rs               # Terminal utilities
├── analysis/                 # Shared analysis logic (pure, unit-tested)
│   ├── mod.rs
│   ├── acceleration.rs       # Slow-vs-fast stroke comparison
│   ├── angle_snap.rs         # Stroke straightness / snapping detection
│   ├── clicks.rs             # Clicks, bounces, holds and lost clicks per button (ClickLog)
│   ├── coalesce.rs           # Merges evdev REL_X/REL_Y into one report
│   ├── diagnostics.rs        # Auto Diagnostics engine (phases, findings, report)
│   ├── dpi.rs                # DPI verdict and the parsers for typed DPIs and distances
│   ├── liftoff.rs            # Lift-off jump detection
│   ├── polling.rs            # Polling rate statistics and median-based Hz estimate
│   ├── rest.rs               # Judges a mouse at rest: noise, drift, phantom input
│   ├── scroll.rs             # Scroll wheel skip and dead-direction checks, free-spin timing (WheelCheck)
│   ├── strokes.rs            # Splits motion into strokes separated by pauses
│   └── stutter.rs            # Stutter detection algorithm
├── gui/
│   ├── main.rs               # GUI entry point
│   ├── app.rs                # Main application state
│   ├── config.rs             # Configuration persistence (JSON)
│   ├── theme.rs              # Dark theme styling
│   ├── input_bridge.rs       # Raw input bridge for GUI
│   ├── panels/               # Individual test UI panels
│   │   ├── mod.rs            # Panel exports + headless egui smoke tests
│   │   ├── area_clicks.rs    # Clicks inside a page's test area
│   │   ├── auto_test.rs      # Auto Diagnostics panel (drives analysis::diagnostics)
│   │   ├── polling.rs        # Polling rate monitor
│   │   ├── stutter.rs        # Movement irregularity detection
│   │   ├── click.rs          # Click response, stickiness, and lift-off tests
│   │   ├── dpi.rs            # DPI verification
│   │   ├── dpi_setting.rs    # The mouse's DPI and whether the user confirmed it
│   │   ├── accel.rs          # Acceleration and angle snapping detection
│   │   ├── double_click.rs   # Double-click detection
│   │   ├── jitter.rs         # Sensor noise measurement
│   │   ├── measured_mouse.rs # The mouse a run or a kept sample was taken with
│   │   └── scroll.rs         # Scroll wheel skip/dead-direction/free-spin test (GUI only)
│   └── export/
│       └── mod.rs            # JSON/CSV export
├── tests/                    # Test implementations (CLI)
│   ├── mod.rs
│   ├── polling.rs            # Real-time Hz measurement
│   ├── stutter.rs            # Stutter detection
│   ├── click_response.rs     # Click reaction time
│   ├── click_sticky.rs       # Stuck click detection
│   ├── liftoff.rs            # Lift-off distance testing
│   ├── dpi.rs                # DPI accuracy verification
│   ├── angle_snap.rs         # Angle snapping detection
│   ├── auto_test.rs          # Auto Diagnostics (CLI front-end for the shared engine)
│   ├── acceleration.rs       # Acceleration detection
│   ├── double_click.rs       # Switch failure detection
│   ├── jitter.rs             # Sensor noise testing
│   └── standard.rs           # Batch test runner
├── usb/
│   ├── mod.rs
│   └── conflicts.rs          # USB conflict detection (Linux only)
└── display/
    ├── mod.rs
    └── graph.rs              # ASCII graph rendering

tests/                        # Whole-program tests on simulated mice
├── support/sim.rs            # The simulator: mice, links, hands, faults
├── fleet.rs                  # The whole check-up on every mouse, healthy and faulty
├── fleet_links.rs            # Report rate, stutters, freezes, clipping
├── fleet_rest_lift.rs        # Rest and lift steps
├── fleet_buttons_wheel.rs    # Clicks and wheel
├── fleet_precision.rs        # DPI, acceleration, angle snapping
├── click_rhythm.rs           # Lost clicks: rates on a model of the hand
└── fleet_reports.rs          # What the report says around the findings
```

## Coding Conventions

### Cross-Platform Code

Use conditional compilation for platform-specific code:

```rust
#[cfg(target_os = "linux")]
use crate::input::{self, MouseEvent};
#[cfg(target_os = "windows")]
use crate::input_windows::{self as input, MouseEvent};
```

### GUI Panels

Each test panel follows this pattern:
- Struct with internal state (is_running, results, settings)
- `ui(&mut self, ui: &mut egui::Ui)` method for rendering
- State management within the panel
- `input_changed()`, which the app calls (whichever page is shown) when the
  measured device changes: a run in progress ends, so two inputs are never
  mixed in one result
- `panels::clear_button` for a Reset or Clear button, so that the app forgets
  the page's run and the export lists the test as not run

### Test Modules

CLI tests follow this pattern:
- Separate module with `pub fn run()` entry point
- Test-specific data structures for results
- Clear user prompts and output

### Analysis vs. UI

Anything that decides whether a mouse has a problem belongs in `src/analysis/`
as a pure function or state machine driven by plain numbers (timestamps in
seconds, `types::MouseEvent`), with unit tests that feed synthetic streams.
GUI panels and CLI tests only collect input, call into `analysis`, and display
the result. The Auto Diagnostics engine (`analysis::diagnostics::AutoTest`) is
the reference example: both `gui/panels/auto_test.rs` and `tests/auto_test.rs`
are thin front-ends over it.

A rule or threshold must hold for every mouse in `tests/support/sim.rs`
(`fleet()`), not only the one at hand: a change there is not done until the
`fleet*` tests pass. A result must be a finding, a clean result, or
inconclusive with the reason and what to do next. In `AutoTest`, push the phase
to `untested` first and the `Info` finding that explains it right after: the
report takes the reason from there.

### Timing Uses Device Timestamps

Anything that measures time between reports must use the time each report
was produced, never the time the code got round to reading it: events read in
one batch would share one timestamp, and the interval would measure the read
loop instead of the mouse. CLI tests read input with
`input::read_events(&mut device, terminal::READ_WAIT)`, which waits for the
mouse and returns a `types::InputBatch` of `types::TimedEvent` (`time` +
`event`): the kernel evdev timestamp on Linux, the `WM_INPUT` receive time on
Windows (Raw Input carries no hardware timestamp). It returns `DeviceLost`
once the mouse is unplugged: the test must stop and not judge the silence.
A batch with `lost_data` follows reports the system dropped because the
reader fell behind: nothing may be timed across it (e.g.
`StutterDetector::break_continuity`, `AutoTest::input_gap`). The GUI bridge
marks the same gaps (`InputBridge::gaps`, and `RawInputEvent::lost_before` on
the first event after each), and GUI panels apply the same rules. GUI panels
use `RawInputEvent::timestamp` from the input bridge. Without raw input
(framework input, always on macOS) events only carry the frame time (steps
of about 16 ms), so a check that needs finer timing than that (polling rate,
stutters, switch bounce, very short presses) must say it was not measured
rather than show a number.

### Mouse Names Arrive Late

On Windows a mouse is announced under a plain name and renamed when the
look-up (`mouse_name`, on its own thread) is done: it can take seconds, and the
raw input thread must never wait. `BridgeMessage::Named` changes only the
`DeviceInfo`. Tell mice apart by `InputDevice::unit`, never by name, and pass
`InputBridge::renamed` on to everything that keeps a `DeviceInfo`
(`MouseTestKitApp::mouse_renamed`). A receiver's registers are only read, never
written, and an answer that is missing or odd means "not known". Other programs
ask it at the same time and see all answers, and an error does not say whose
question it is about: a slot is empty only when no value follows the error, and
the list counts only when it reads the same twice in a row.

### Error Handling

- Use `Option<T>` for optional values
- Use `Result<T, E>` for recoverable errors
- Provide graceful fallbacks for missing devices
- Clear error messages for user guidance

### Documentation

- Module-level doc comments (`//!`) for all modules
- Public API documentation on structs and functions
- Test modules with `#[cfg(test)]` attributes

## Platform Support

| Platform | GUI | CLI |
|----------|-----|-----|
| Linux x64 | Yes | Yes |
| Windows x64 | Yes | Yes |
| macOS ARM64 | Yes | No |
| macOS x64 | Yes | No |

## Configuration

Config is stored as JSON at platform-specific locations:
- **Windows**: `%APPDATA%/mouse-trap/config.json`
- **macOS**: `~/Library/Application Support/mouse-trap/config.json`
- **Linux**: `~/.config/mouse-trap/config.json`

The DPI is kept per mouse. `InputDevice::unit` can hold a serial number or a
Bluetooth address: only its hash (`config::mouse_key`) may be written to a file.

## Key Files

- `Cargo.toml` - Project manifest with two binary targets
- `.cargo/config.toml` - Cross-compilation and build aliases
- `docs/BUILD.md` - Detailed build instructions
- `docs/USER_MANUAL.md` - Usage guide
- `SPEC_SHEET.md` - Technical specifications
