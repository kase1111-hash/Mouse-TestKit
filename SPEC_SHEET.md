# Mouse TRAP Specification Sheet

## Overview

Mouse TRAP is a comprehensive mouse testing utility designed to analyze and diagnose mouse performance, connectivity, and reliability.

---

## Features & Specifications

### 0. Auto Diagnostics

| Specification | Description |
|---------------|-------------|
| Function | Guided one-minute check-up that looks for faults automatically |
| Steps | Rest (2 s settle + 5 s), Movement (10 s of fast movement, up to 12 s), Clicks (20 s, or longer while clicks keep coming, up to 60 s), Scroll (up to 12 s), Lift (10 s); each ends on its own once enough data is collected or its time is up. Scroll and Lift can be left out before the run for a mouse without a wheel or a trackball |
| Detects | **At rest** (test 11 rules): a cursor that jumps by itself, drift, trembling, phantom clicks (1 = warning, 2+ more than 0.5 s apart = fault) and phantom scrolls. **Moving** (test 1 rules): stutters by the time lost to them (up to 1% = info, up to 5% or repeatedly 4+ ms late = warning, more = fault), freezes of 0.1-3 s (1 = info, 2+ = warning), abrupt stops (2+ = undecided), lost reports (warning when 80% or less of the port's rate arrive), a report rate that changes (test 2 rule, warning), a rate under 60 Hz (warning; 60-110 Hz is only noted: normal for a low-energy wireless link and PS/2), clipping. **Clicks** (tests 5 and 10 rules, every button): bounces (1-2 = warning, 3+ = fault), late releases, presses under 3 ms, buttons still down at the end, gaps in a steady beat that a lost click would leave (1 = info, 2+ = undecided). **Wheel** (test 12 rules): skips (1-2 = warning, 3+ = fault), lone wrong-way notches. **Lift** (test 6 rules): 2+ jumps no hand could make = warning |
| Output | Verdict (Healthy / Needs attention / Fault detected / Inconclusive; without raw input at best "No fault found (limited check)"), the steps without a result and why, findings with severity and explanation, what is not covered, raw measurements; included in JSON/CSV export. A button or scroll direction that registered nothing, too little fast movement, or an aborted run gives Inconclusive, never Healthy. Stutters and lost reports in the faster stretches are reported even when the step as a whole shows no polling rate |
| Availability | GUI panel and CLI menu option 13 (device timestamps per report). Without raw input (macOS) the Movement and Lift steps are left out and bounce, short-press and scroll-skip checks are not judged |

### 1. Stutter Detection & Graphing

| Specification | Description |
|---------------|-------------|
| Function | Detects mouse movement stutter and irregularities |
| Method | Judges report intervals only during fast, steady movement (slow movement, reversals and pauses legitimately skip polls; the small reports of a hand slowing to a brief stop are left out); stutter = more than the chosen multiple (default 2.5x) of the typical interval (see Measurement under test 2) and at least 2.5 ms. Batched (Bluetooth) delivery is judged per delivery |
| Rating | By the share of time lost to late reports: up to 1% Good, up to 5% Fair, above Poor; at most Good when more than a tenth of the reports never arrive, at most Fair from a fifth or when the report rate changed. 3 s of fast movement are needed |
| Freezes | A gap of 0.1-1 s (Auto Diagnostics: 0.1-3 s) that begins at full speed, after which the held-back counts arrive within two reports, or the reports go on at full speed with the movement lost; 2+ rate the session at least Fair. With the DPI known, a slower gap counts too when stopping and starting would have needed more than 60 m/s^2 and the held-back movement arrives; with the movement lost it is an abrupt stop, as a mouse lifted at the edge of the pad looks the same. The DPI is not used for this when **Cannot be lifted** is ticked on the Auto Diagnostics page: a finger stops a ball faster than a hand stops a mouse. Several abrupt stops leave the result inconclusive. Gaps the hand slowed down for are only told |
| Clipping | Fast reports pinned at 127, 255 (PS/2), 2047 or 32767 counts with none larger. A limit of the report format, not a stutter; a warning only when the known DPI puts it below 30 cm/s |
| Output | Visual graph representation of stutter events |
| Use Case | Identifying inconsistent tracking or frame drops |

### 2. Polling Rate Monitor

| Specification | Description |
|---------------|-------------|
| Function | Displays real-time mouse polling rate |
| Measurement | Hz (polls per second), from the median interval of fast movement only (slow movement and reversals skip polls), or for intervals of 5 ms and more the average of those near the median: within 2.5 ms, or 5.5 ms when they are one steady period passed on in steps (a low-energy receiver passes 7.5 ms reports on after 7 or 8 ms, or after 4 or 8 ms); deliveries per second when a Bluetooth mouse delivers reports in batches; GUI and CLI. Reports really arriving per second are shown beside it when they differ by more than 10%, with the reason (the mouse's own slower clock, reports being lost, or reports handed over in groups by the computer). No rate is shown when the movement was too slow to fill every poll, or for a rate no mouse can have; a reading needs 0.1 s of fast movement |
| Own pace | "The mouse sets this pace itself" is only said when gaps over 3.5 polls take up at most 5% of the time, a shortfall of 5% or more remains and nothing else is wrong with the movement |
| Changing rate | Fast movement is read in stretches of 0.4 s; two rates at least 1.5x apart that each hold for two stretches are both named, with the causes. Reports at the lower rate are then not counted as stutters |
| Common Values | 125Hz, 250Hz, 500Hz, 1000Hz, 2000Hz, 4000Hz, 8000Hz; a USB rate is named from 8% below to 4% above it (125 Hz: from 4% below to 2.5% above), and never under 110 Hz (normal for a low-energy wireless link and PS/2). 114 and 133 Hz are named as the pace of such a link: Bluetooth or a receiver that works like it |
| Use Case | Verifying advertised polling rates and consistency |

### 3. USB Conflict Detection

| Specification | Description |
|---------------|-------------|
| Function | Shows each mouse's USB bus, hubs, link speed and what shares the bus (device types from interface descriptors) |
| Purpose | Explain polling limits (low speed: about 125 Hz; the interval the mouse itself asks for; the usbhid `mousepoll` option) and flag a mouse sharing a 12 Mbit/s hub with audio, video or storage devices; sharing a bus is reported as information. Bluetooth and PS/2 mice are not listed, and it says so |
| Use Case | Checking how a mouse is connected when other tests show low polling or stutter |

### 4. Click Response Test

| Specification | Description |
|---------------|-------------|
| Function | Measures click reaction time (human reaction plus display and input delay, not the mouse's own latency) |
| Measurement | Milliseconds (ms) |
| GUI page | Counts clicks and measures hold times and clicks per second instead, and looks for lost clicks |
| Lost clicks | (GUI page, CLI test 5, Auto Diagnostics.) Judged per button by the beat of the clicking, taken from up to 5 gaps on either side: a gap of 2 or 3 beats among even ones = a click may be missing, named by the click before it. No result with fewer than 7 gaps in a row or 4 ordinary beats, clicks over 16% off the beat on average (down to 11% with few clicks or many long gaps), or many gaps of other lengths. Other long gaps are named as the hand's ("No clear sign"): any other length, slower stretches at the start, the end or for 3 and more beats, a single gap of 3 beats, a held button. Not judged: gaps across lost input or another button's click, late clicks delivered together by the link. Never a fault, because a hand can skip a beat: 2+ gaps, and more than 1 in 40 beats, leave the result open |
| Use Case | Checking that clicks register and gauging overall reaction time |

### 5. Click Stickiness Test

| Specification | Description |
|---------------|-------------|
| Function | Tests for stuck or delayed click release; the CLI test also looks for lost clicks (see test 4), and 2+ gaps (in long runs more than 1 in 40 beats) make it inconclusive |
| Detection | Per button (left, right, middle, side and further ones), from 10 clicks: two or more holds over 250 ms and over 2.5x the button's quick clicks that stand apart from the other clicks, or are over 5x as long = releases late; one is taken as the hand; a button down for over 1 s = possibly stuck |
| Use Case | Diagnosing worn or faulty mouse switches |

### 6. Lift-Off Distance (LOD) Jump Test

| Specification | Description |
|---------------|-------------|
| Function | Tests for cursor jump during mouse lift |
| Detection | Motion that starts after the mouse has been still for 100 ms is summed over its first 100 ms; carrying the cursor more than 2 mm makes it jump-sized. Counts are converted with the mouse's DPI (800 assumed, and reported as assumed, when not given). Movement that continues more than 2 mm after that window is sliding and is not judged. A jump-sized movement is judged by its shape: from its report times and counts, the least acceleration it needed to start from rest, to come to rest and to turn back is worked out (allowing for counts a mouse holds back, a quarter report interval of timing error, and a waking sensor putting extra motion into its first report). Above 30 m/s^2 (about 3 g, more than a hand gives the mouse) at both ends, or to turn back, with 3+ steadily timed reports (a resting hand's stray counts just before or after it aside) = jump; straight, slow at both ends compared with its top speed, 5+ reports over 25+ ms and needing no more than 30 m/s^2 anywhere = the hand, not judged; anything else (the mouse landing while it slid, 1-2 reports, 125 Hz reports too coarse to show the shape, bunched Bluetooth or host timing, motion cut off by the end of the test) = possible jump |
| Verdict | 2+ jumps = problem; 2+ jumps and possible jumps with fewer than 2 jumps = possible problem (repeat without sliding the mouse); 1 of either = possible problem (repeat); with the DPI assumed, 2+ jumps = inconclusive (the GUI panel says "Possible jumps - DPI not set"; they may be ordinary set-down shifts at a higher DPI); "no jumps" needs 5 lifts reported with SPACE, otherwise inconclusive. The GUI panel stops with Enter or Esc; when Stop is clicked, motion that ended within 0.6 s of the click (the trip to the button) is not judged. The Auto Diagnostics lift step uses the same jump rules (possible jumps make it inconclusive), but cannot count lifts: one movement after a pause is enough for its "no jumps" note, which says when no lift or set-down motion was seen at all |
| Availability | CLI menu option 6 and GUI panel; needs raw input |
| Use Case | Evaluating sensor lift-off behavior and calibration |

### 7. DPI Accuracy Test

| Specification | Description |
|---------------|-------------|
| Function | Verifies mouse DPI matches advertised/configured value |
| Method | Net counts from start mark to end mark over a distance measured with a ruler (default 10 cm / 4 in); placing the mouse by hand is taken as 2 mm. Median of the samples taken with the same settings |
| Output | Measured DPI, signed deviation and placement error; within 5% = accurate, over 10% = far off. A reading that fits another common DPI setting within 4%, or is more than 25% off, is a question of the setup, not of the sensor. Movement clipped by the report size is not rated, and without a DPI entered by the user the reading is not judged. No result unless most samples agree; under about 4 cm never "off", only too short or a question of the setup |
| Use Case | Validating sensor accuracy and DPI calibration |

### 8. Angle Snapping Detection

| Specification | Description |
|---------------|-------------|
| Function | Detects if mouse has angle snapping/prediction enabled |
| Method | Freehand lines of 5-10 cm tilted by 1-3 degrees, judged in short stretches (60 counts or 1/40 of the line): snapping flattens stretches near an axis completely |
| Detection | 70% flat stretches on at least 75% of the usable lines = snapping; from 60% = inconclusive. Needs 3 usable lines (100 counts and 10 reports each) and 20 stretches; steeper lines cannot show snapping and are not a clean result. Without a verdict the reason is named: no pause between lines, too quick for the connection, too tilted, or too few lines |
| Use Case | Verifying raw input for competitive gaming |

### 9. Acceleration Detection

| Specification | Description |
|---------------|-------------|
| Function | Tests for unwanted acceleration curves in the mouse's sensor/firmware |
| Method | Compares the median counts of slow and fast passes over the same distance (at least 3 each, 1.5x apart in duration) between two marks about 20 cm (8 in) apart or two hard stops. A pass runs from rest on one mark to rest on the other: a short correction before the next pass belongs to it (without its time), and two or three strokes the same way are one pass that halted when together they are within 15% of the pass before or after. Other short strokes and strokes that turn back on themselves are left out |
| Output | Fast/slow count factor and verdict: none up to 5%, acceleration above 1.15x, lost counts (sensor outrun) below 0.85x, inconclusive in between, when a third of the fast passes are over 15% off the typical slow one, when passes at the same speed differ as much or the reports were clipped; with the input measured |
| Scope | Raw counts are read before OS pointer acceleration, which is not covered |
| Use Case | Ensuring the mouse itself reports 1:1 for precision tasks |

### 10. Double-Click Test

| Specification | Description |
|---------------|-------------|
| Function | Detects faulty switches causing unintended double-clicks |
| Method | A press within the threshold of the previous press, or within 25 ms of its release, is a bounce when one of the two is under 0.6x the button's usual hold; judged per button. 1-2 = possible, 3+ = failing switch |
| Threshold | 50 ms, adjustable in the GUI (10-100 ms) |
| Use Case | Diagnosing switch degradation or defects |

### 11. Jitter Test

| Specification | Description |
|---------------|-------------|
| Function | Measures micro-movements when mouse is stationary |
| Method | How far the cursor gets from where it was, and how fast it drifts, over 5 s at rest; a sample disturbed by a bump or a touch is set aside |
| Output | Noise up to 3 counts or 0.1 mm (whichever is more) is normal; from 5 counts and 0.6 mm in 3+ separate seconds is a fault; a throw of 1 mm or more, more abrupt than a hand (30 m/s^2) and still before and after, is a jump (2+ = fault, 1 or unclear = inconclusive); net movement of 3+ counts in one direction is drift, shown per minute. In mm when the DPI is known; when it is not, trembling is a fault only if it would be one at any DPI on sale (judged at 50,000), and otherwise the DPI is asked for. Recorded after a 2 s settle period so the click that started it is not counted |
| Use Case | Evaluating sensor stability and noise floor |

### 12. Scroll Wheel Test

| Specification | Description |
|---------------|-------------|
| Function | Counts wheel notches and checks for encoder faults |
| Measurement | Notch count each way, speed (not rated), direction changes, longest spin after a flick (seconds and notches; raw input only) |
| Detection | Notches reversed within 60 ms while the wheel turns on (skipping, raw input only; 1-2 = possible, 3+ = fault), lone wrong-way notches at a slower pace (possible), notches that come back as the wheel stops (left open), a direction that never registers; lost notches are checked by the user counting detents |
| Free spin | After a flick (5 notches within 0.15 s) and with no sign of a new push. Turned freely: at least 2 s, with 25 notches in the first half second or 75 in all, slowing down (or 120 at any pace). Ran on: 30 notches within the first second, slowing down (or 45 at any pace); more than one push of a finger, less than a free wheel usually does. Otherwise 1 s or more is not clear, and less is normal for an ordinary wheel. A lone wrong-way report during a spin does not end it. Never a fault |
| Availability | GUI only |
| Use Case | Validating scroll wheel reliability and encoder quality |

### 13. Run All Standard Tests

| Specification | Description |
|---------------|-------------|
| Function | Executes complete test suite sequentially |
| Coverage | CLI tests 1, 2 and 4-11 with a summary of what each found; Auto Diagnostics, the USB scanner and the scroll wheel are not part of it |
| Use Case | Full mouse performance validation |

### Mouse Identification

| Specification | Description |
|---------------|-------------|
| Shown | Name, vendor and product ID, connection (USB, USB receiver, Bluetooth, PS/2); in the GUI, the CLI, reports and JSON/CSV exports. Never a serial number, Bluetooth address or system path |
| Linux | The name the kernel gives |
| Windows | USB: the mouse's own strings. Bluetooth: the name in the device list, else the model number. Logitech Bolt, Unifying and Lightspeed receivers: the paired devices, read from the receiver (HID++ 1.0 register 0xB5, never written) until the list comes out the same twice in a row, as other programs ask it too. Several mice paired: the name lists up to two and counts the rest, as Windows does not tell them apart |
| Look-up | On its own thread, up to 4 times within about 15 s; a test does not wait for it and does not end by it. The CLI waits at most 3 s. Without an answer: the receiver's name, or "Mouse" (with the maker if known) and the ID |

---

## System Requirements

| Component | Requirement |
|-----------|-------------|
| Platform | Linux x64, Windows x64, macOS ARM64/x64 |
| Rust | 1.92 or later |
| USB | USB 2.0 or higher |
| Input | HID-compliant mouse device |

---

## Target Use Cases

- Gaming mouse performance validation
- Quality assurance testing for mouse manufacturers
- Troubleshooting mouse performance issues
- Comparing mouse specifications and real-world performance
- Identifying hardware defects or wear

---

## Version

**Version:** 0.1.0
