//! Terminal handling utilities with proper error reporting
//!
//! Provides safe wrappers around terminal operations that give users
//! meaningful feedback when something goes wrong.

use mouse_testkit::types::{DeviceLost, InputBatch, MouseEvent};
use std::io::{self, Write};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::input::MouseDevice;
#[cfg(target_os = "windows")]
use crate::input_windows::MouseDevice;

/// One read of the mouse that waits up to the given time for input, e.g.
/// `|wait| input::read_events(&mut device, wait)`.
pub type ReadResult = Result<InputBatch, DeviceLost>;

/// How long a test loop waits for mouse input before it checks the keyboard
/// again. The loop wakes as soon as the mouse reports, so it keeps up with
/// an 8000 Hz mouse (whose reports overflow the system's input buffer after
/// about 5 ms of not reading), and a key press is seen within this time.
pub const READ_WAIT: Duration = Duration::from_millis(1);

/// Enable raw mode with error reporting
/// Returns true if successful, false otherwise
pub fn enable_raw_mode() -> bool {
    match crossterm::terminal::enable_raw_mode() {
        Ok(_) => true,
        Err(e) => {
            eprintln!("Warning: Could not enable raw terminal mode: {}", e);
            eprintln!("Some features like 'q' to quit may not work properly.");
            eprintln!("This can happen when running in certain terminal emulators or via SSH.");
            false
        }
    }
}

/// Disable raw mode with error reporting
/// Returns true if successful, false otherwise
pub fn disable_raw_mode() -> bool {
    match crossterm::terminal::disable_raw_mode() {
        Ok(_) => true,
        Err(e) => {
            eprintln!("Warning: Could not restore terminal mode: {}", e);
            eprintln!("Your terminal may behave unexpectedly. Try running 'reset' command.");
            false
        }
    }
}

/// Take the mouse for this test alone. Returns false when the test cannot
/// run: another program has already taken the mouse, so none of its input
/// would arrive. The user has then been told, and the test must return.
///
/// After any other error the test goes on with a warning: its input still
/// arrives, other programs just see it too.
#[cfg(target_os = "linux")]
#[must_use]
pub fn grab_device(device: &mut MouseDevice) -> bool {
    match device.grab() {
        Ok(_) => true,
        Err(e) if taken_by_another_program(&e) => {
            println!(
                "\nThis mouse cannot be tested: another program (a second copy of this one, a"
            );
            println!("remapping tool or a virtual machine) has taken this mouse, so none of its");
            println!("input reaches the test. Close that program and try again.");
            wait_for_enter();
            false
        }
        Err(e) => {
            eprintln!("Warning: Could not grab device exclusively: {}", e);
            eprintln!("Other applications may interfere with mouse input.");
            eprintln!("Close other mouse-related software for best results.");
            true
        }
    }
}

/// `EVIOCGRAB` answers EBUSY only while another reader holds the device.
#[cfg(target_os = "linux")]
fn taken_by_another_program(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::EBUSY)
}

/// On Windows nothing is taken: Raw Input delivers every mouse's reports to
/// every program that asks for them, so a test can always run.
#[cfg(target_os = "windows")]
#[must_use]
pub fn grab_device(_device: &mut MouseDevice) -> bool {
    true
}

/// Flush stdout with error handling
pub fn flush_stdout() {
    if let Err(e) = io::stdout().flush() {
        eprintln!("Warning: Could not flush output: {}", e);
    }
}

/// Break a sentence or two into lines that fit an 80-column terminal, each
/// indented by two spaces (as below a verdict).
pub fn wrapped(text: &str) -> String {
    const WIDTH: usize = 78;
    let mut lines = vec![String::from(" ")];
    for word in text.split_whitespace() {
        let line = lines.last_mut().expect("never empty");
        if line.trim().is_empty() || line.chars().count() + 1 + word.chars().count() <= WIDTH {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(format!("  {word}"));
        }
    }
    lines.join("\n")
}

/// Wait for user to press Enter with error handling
pub fn wait_for_enter() {
    print!("\nPress Enter to continue...");
    flush_stdout();

    let mut input = String::new();
    if let Err(e) = io::stdin().read_line(&mut input) {
        eprintln!("Warning: Could not read input: {}", e);
    }
}

/// Discard the input queued for a device so far. A device node buffers its
/// events from the moment it is opened, so clicks and movement made while a
/// prompt (such as the device list) waited would otherwise reach the test
/// with stale timestamps. A mouse that is gone is left for the test's own
/// read to report.
pub fn discard_queued(mut read: impl FnMut(Duration) -> ReadResult) {
    while let Ok(batch) = read(Duration::ZERO) {
        if batch.events.is_empty() && !batch.lost_data {
            break;
        }
    }
}

/// Print, below a test's results, that the mouse disappeared during it.
pub fn print_device_lost() {
    println!("\n⚠ The mouse stopped responding during the test: it was unplugged, or its");
    println!("  cable, receiver or wireless link dropped out. The test stopped there, so the");
    println!("  results above cover only the input before that and a clean result is not a");
    println!("  verdict: run the test again. If you did not unplug the mouse, the connection");
    println!("  is failing - try another port or cable, or move the receiver closer.");
}

/// Print, below a test's results, how often reports were lost because the
/// program fell behind (nothing when `gaps` is 0).
pub fn print_lost_data_note(gaps: usize) {
    if gaps > 0 {
        println!(
            "\nNote: {} time(s) the computer did not read the mouse in time and the system",
            gaps
        );
        println!("dropped some of its reports. Nothing was timed or counted across those gaps; if");
        println!("it keeps happening, close other busy programs and re-run the test.");
    }
}

/// Seconds from `start` to an event at `t`, or `None` for an event from
/// before `start`: input queued earlier must be left out, not counted as
/// happening at the start (two stale clicks would be 0 ms apart).
pub fn secs_after(start: Instant, t: Instant) -> Option<f64> {
    t.checked_duration_since(start).map(|d| d.as_secs_f64())
}

/// `text` with every line ending as "\r\n", for printing in raw mode: there
/// the terminal does not turn "\n" into a return to the start of the line,
/// so lines printed with a bare "\n" each start where the last one ended.
pub fn raw_lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// How long [`confirm_device_moves`] and [`confirm_device_sends`] wait.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(10);
/// How long each of their reads waits for input.
const CONFIRM_READ_WAIT: Duration = Duration::from_millis(5);

/// Ask the user to nudge the mouse and wait for movement from the device:
/// proof that the device read is the mouse being tested and that it is
/// connected. Input queued before the prompt does not count. Returns false
/// when nothing arrived within [`CONFIRM_TIMEOUT`].
///
/// Tests in which a healthy mouse sends nothing (sensor at rest, clean
/// lifts) need this before "nothing seen" can mean a clean result: a silent
/// device node (the wrong one of several, one held by another program, or a
/// mouse that was unplugged) sends nothing too. A mouse that is reported
/// gone ends the wait at once.
pub fn confirm_device_moves(prompt: &str, read: impl FnMut(Duration) -> ReadResult) -> bool {
    let confirmed = wait_for_event(
        prompt,
        read,
        |event| matches!(*event, MouseEvent::Move { dx, dy } if dx != 0 || dy != 0),
    );
    if confirmed == Some(false) {
        println!("no movement.");
    }
    confirmed == Some(true)
}

/// As [`confirm_device_moves`], but anything the device sends will do: a
/// test that looks for a dead sensor must not refuse the mouse that has one.
pub fn confirm_device_sends(prompt: &str, read: impl FnMut(Duration) -> ReadResult) -> bool {
    let confirmed = wait_for_event(prompt, read, |_| true);
    if confirmed == Some(false) {
        println!("nothing arrived.");
    }
    confirmed == Some(true)
}

/// Print `prompt` and wait for an event that `counts`, ignoring what was
/// queued before. `Some(false)` when none came in time, `None` (after saying
/// so) when the mouse is gone.
fn wait_for_event(
    prompt: &str,
    mut read: impl FnMut(Duration) -> ReadResult,
    counts: impl Fn(&MouseEvent) -> bool,
) -> Option<bool> {
    discard_queued(&mut read);
    print!("{} ", prompt);
    flush_stdout();
    let deadline = Instant::now() + CONFIRM_TIMEOUT;
    while Instant::now() < deadline {
        let Ok(batch) = read(CONFIRM_READ_WAIT) else {
            println!("the mouse is not responding (disconnected).");
            return None;
        };
        if batch.events.iter().any(|e| counts(&e.event)) {
            println!("OK");
            return Some(true);
        }
    }
    Some(false)
}

/// RAII guard that enables raw terminal mode on creation and disables it on drop.
/// Guarantees terminal state cleanup even if a test panics.
///
/// On Windows it also takes the console's mouse input for the program while
/// it lives. Raw Input does not keep the tested mouse's clicks from the
/// window under the pointer, which is usually this console: otherwise a
/// right-click pastes the clipboard into the test's key input (a 'q' in it
/// ends the test) and a left click starts a QuickEdit selection that pauses
/// the program's output. With mouse input enabled those clicks arrive as
/// mouse events, which the tests ignore.
pub struct TerminalGuard {
    raw_mode_enabled: bool,
    #[cfg(target_os = "windows")]
    mouse_captured: bool,
}

impl TerminalGuard {
    pub fn new() -> Self {
        let raw_mode_enabled = enable_raw_mode();
        #[cfg(target_os = "windows")]
        let mouse_captured =
            crossterm::execute!(io::stdout(), crossterm::event::EnableMouseCapture).is_ok();
        Self {
            raw_mode_enabled,
            #[cfg(target_os = "windows")]
            mouse_captured,
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        // In reverse order: mouse capture restores the raw-mode console mode
        #[cfg(target_os = "windows")]
        if self.mouse_captured {
            crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture).ok();
        }
        if self.raw_mode_enabled {
            disable_raw_mode();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mouse_testkit::types::TimedEvent;

    #[test]
    fn raw_lines_return_to_the_start_of_each_line() {
        assert_eq!(raw_lines("a\nb\r\nc\n"), "a\r\nb\r\nc\r\n");
    }

    #[test]
    fn wrapped_text_fits_the_terminal() {
        let text = wrapped(&"some words ".repeat(20));
        assert_eq!(text.split_whitespace().count(), 40);
        assert!(text.lines().count() > 2);
        for line in text.lines() {
            assert!(line.starts_with("  ") && line.len() <= 78, "{:?}", line);
        }
        assert_eq!(wrapped("short"), "  short");
    }

    #[test]
    fn events_from_before_the_start_are_left_out() {
        let start = Instant::now();
        assert_eq!(
            secs_after(start, start + Duration::from_millis(250)),
            Some(0.25)
        );
        if let Some(earlier) = start.checked_sub(Duration::from_millis(5)) {
            assert_eq!(secs_after(start, earlier), None);
        }
    }

    fn batch(events: usize, lost_data: bool) -> ReadResult {
        Ok(InputBatch {
            events: (0..events)
                .map(|_| TimedEvent {
                    time: Instant::now(),
                    event: MouseEvent::Move { dx: 1, dy: 0 },
                })
                .collect(),
            lost_data,
        })
    }

    #[test]
    fn discard_queued_drains_every_batch() {
        // Read back to front: two batches, a gap with nothing after it, two
        // more batches, then nothing
        let mut reads = vec![
            batch(0, false),
            batch(1, false),
            batch(2, false),
            batch(0, true),
            batch(1, false),
            batch(1, false),
        ];
        // Stops at the first empty read: nothing more is queued
        discard_queued(|wait| {
            assert_eq!(wait, Duration::ZERO, "draining must not wait");
            reads.pop().unwrap_or_else(|| batch(0, false))
        });
        assert!(reads.is_empty());

        // A mouse that is gone stops the draining too
        let mut calls = 0;
        discard_queued(|_| {
            calls += 1;
            Err(DeviceLost)
        });
        assert_eq!(calls, 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_taken_mouse_stops_the_test() {
        let error = io::Error::from_raw_os_error;
        assert!(taken_by_another_program(&error(libc::EBUSY)));
        for other in [libc::EINVAL, libc::ENODEV, libc::EACCES] {
            assert!(!taken_by_another_program(&error(other)));
        }
    }

    #[test]
    fn a_mouse_with_a_dead_sensor_is_still_a_mouse() {
        let click = || {
            Ok(InputBatch {
                events: vec![TimedEvent {
                    time: Instant::now(),
                    event: MouseEvent::ButtonPress(mouse_testkit::types::MouseButton::Left),
                }],
                lost_data: false,
            })
        };
        let mut reads = vec![click(), batch(0, false), batch(0, false)];
        assert!(confirm_device_sends("Use the mouse...", |_| {
            reads.pop().unwrap_or(Err(DeviceLost))
        }));
        // A click is no proof that the sensor works
        let mut reads = vec![click(), batch(0, false)];
        assert!(!confirm_device_moves("Nudge the mouse...", |_| {
            reads.pop().unwrap_or(Err(DeviceLost))
        }));
    }

    #[test]
    fn confirming_a_disconnected_mouse_does_not_wait() {
        let start = Instant::now();
        let mut reads = vec![Err(DeviceLost), batch(0, false)];
        let confirmed = confirm_device_moves("Nudge the mouse...", |_| {
            reads.pop().unwrap_or(Err(DeviceLost))
        });
        assert!(!confirmed);
        assert!(start.elapsed() < CONFIRM_TIMEOUT);
    }

    #[test]
    fn confirming_needs_movement_after_the_prompt() {
        // Movement queued before the prompt is discarded; the next counts
        let mut reads = vec![batch(1, false), batch(0, false), batch(3, false)];
        assert!(confirm_device_moves("Nudge the mouse...", |_| {
            reads.pop().unwrap_or_else(|| batch(0, false))
        }));
        assert!(reads.is_empty());
    }
}
