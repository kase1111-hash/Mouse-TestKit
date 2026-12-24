# Mouse TRAP User Manual

Precision diagnostics for your mouse.

---

## Getting Started

Launch the application and you'll see the Dashboard. Use the sidebar to navigate between tests. In a low window its list of tests scrolls; the **JSON** and **CSV** export buttons and **About** always stay in view below it. **Ctrl +** and **Ctrl -** make everything larger or smaller, **Ctrl 0** sets it back.

Results are kept only while the program is open: export them before you close it.

The Dashboard shows the **input source** and which device the tests measure. Mouse TRAP reads every mouse-like device; in **Auto** it measures the one you click, scroll or move a few millimetres, and keeps that device while a test runs (a bumped second mouse or a drifting TrackPoint cannot take over). A run measures one device: choosing another in the **Measure** list during a run, or another device taking over after the measured one was unplugged, ends every test running (on whichever page), so two mice are never mixed in one result. (A Scroll run in which no notch was counted yet goes on and belongs to the new device.) The test's page says so and keeps what was measured before; Auto Diagnostics does not judge the step in progress. Use the **Measure** list to pin a specific device, or choose "Pointer (framework input)". "RAW INPUT" plus the device name means the app reads that mouse's hardware reports directly and timing tests are precise. "FRAMEWORK" means the tests only see what the window system delivers (frame-rate limited, after OS acceleration): this is the case until you use a readable mouse, when the pointer is driven by something that cannot be read directly (touchpad, tablet, remote session), and on Linux when your user is not in the `input` group (see below). Whenever a mouse-like device cannot be opened for lack of permission, the Dashboard says so with the fix, even if another device (for example a virtual one the desktop lets every user open) can be read. If the pointer keeps moving while the measured device reports nothing, a warning appears: select the mouse you are actually testing. While no mouse is read directly, every test page says why and what to do. A mouse that is unplugged and plugged back in is picked up again within a few seconds. Each device in the list shows its name, model number (vendor and product ID, for example `046D:C08B`), connection (USB, USB receiver, Bluetooth, PS/2) and where it is attached, so two units of the same model have different entries. On Windows the name has to be looked up, so a mouse can be listed under a plain name for a moment; a test already running goes on and uses the real name. See [Mouse names on Windows](#mouse-names-on-windows). If the computer falls behind reading the mouse while a test runs (the system then drops some of its reports), the test's page says so, and so does the JSON/CSV export (`reports_lost`, or a "Reports Lost" row for that test). As in the CLI, nothing is timed across the lost reports (they are not counted as a stutter, bounce, slow release or lift-off jump), and a DPI measurement, acceleration pass or jitter sample cut by them is set aside to be taken again (an angle-snapping line is dropped); clicks or movement lost with them are missing from the results, so run the test again to confirm.

Every test page shows which **mouse** its last run was with, and names the next one if another has been chosen since. DPI Accuracy and Jitter keep samples of several runs, so they also list the mice of earlier runs, and say whose results they show when that is not the mouse of the last run. The JSON/CSV export lists the devices measured, the device (or devices) and start time of each test, a note when more than one device was measured, the tests that were run without a result, with the reason (for example too little fast movement), and the tests that were not run. Clearing or resetting a page makes its test count as not run. Serial numbers, Bluetooth addresses and system paths are never shown or exported.

If no mouse can be read, the Dashboard (and the CLI) says why:

- **Permission denied (Linux)** - add your user to the `input` group: `sudo usermod -aG input $USER`, then log out and back in. If it says the group does not exist (Bazzite, Silverblue, Kinoite), first run `grep -q '^input:' /etc/group || getent group input | sudo tee -a /etc/group`. Programs you run can then read every input device, the keyboard included; remove yourself again with `sudo gpasswd -d $USER input` when you are done testing
- **No input devices** - a container, WSL or a server: run Mouse TRAP on the computer the mouse is connected to
- **No mouse connected** - check the cable or receiver; a wireless mouse may be switched off, asleep or out of battery
- **macOS** - no raw input: only the checks that do not need precise timing can be run

### Mouse names on Windows

Windows does not tell a program what a mouse is called, so Mouse TRAP looks it up:

- **USB cable** - what the mouse calls itself
- **Bluetooth** - the name in Windows' list of Bluetooth devices, or else the model number the mouse reports. A name you gave the mouse yourself is used too, and is then also in exported files
- **Logitech receiver** - the receiver is asked what is paired with it, for example "MX Master 3S (046D:C548, USB receiver)". Nothing is changed on it. The number is the receiver's. A long name can end in "..." because the receiver only hands out its beginning
- **Another brand's receiver** - what the receiver calls itself: it stands for the mouse

Windows does not say which of several mice behind one receiver is moving. With more than one paired, the name says so ("MX Master 3S or M650", "MX Master 3S, one of 2 paired"), and they count as one mouse, also for the DPI. A mouse switched off is still paired, and a keyboard known to have a touchpad (K400, K600, K830) counts as a mouse here.

If nothing can be found out, the receiver is named ("Logi Bolt receiver"), or the mouse is just called "Mouse", with its maker if that is known ("Logitech Mouse"), and the model number tells it apart. The tests are the same either way. If the receiver was busy with other mouse software, or you have paired another mouse with it since, plug it in again.

---

## Auto Diagnostics (recommended first step)

A one-minute guided check-up that looks for faults by itself. Available from the Dashboard ("Run Check-up"), the sidebar, or CLI menu option 13.

1. On the start page you can tell the check-up about your mouse; all of it is optional. Enter its **DPI** and it is used to judge distances in mm; if the field already shows the right value, click **This is my mouse's DPI**. It is kept for this mouse only (see DPI Accuracy). Not sure: leave it, 800 is assumed and results that depend on it stay inconclusive. Tick **No scroll wheel** or **Cannot be lifted (trackball, pointing stick)** to leave out a step the device cannot do; the run can still end Healthy. The Stutter Detection page uses the **Cannot be lifted** tick too. Then click **Start Diagnostics** and take your hand off the mouse
2. Follow the instruction shown for each step. Every step ends on its own once enough data is collected or its time runs out:
   - **Sensor at rest** (about 7 s: 2 s to let go, then 5 s) - do not touch the mouse or the desk. Movement is judged by how far the cursor got from where it was, not by how many reports came. A sensor that flickers on the spot (within 3 counts, or 0.1 mm if that is more) is noted and is not a fault. Trembling further than that in 3 or more separate seconds is a warning, and from 5 counts and 0.6 mm a fault. A cursor that creeps one way is **drift**, shown with its speed in counts per minute and mm/s: a warning when slow, a fault when it gets 0.6 mm or some 25 counts in the 5 s. A cursor that is thrown 1 mm or more and lies still again, more abruptly than a hand can move the mouse, **jumps by itself**: twice or more is a fault, once is inconclusive, and so are jumps that a slow or stalling connection does not show clearly: run again, and if they come back clean the sensor lens and try another surface (on a trackball, clean the ball and the sensor window behind it). A single bump is noted but is not a fault, and neither is a hand that leaves late (some movement, then stillness). When the DPI was not given, trembling that is normal at a high DPI is not called a fault: the step is inconclusive, names the DPI from which it is normal and asks for the DPI. A cursor that creeps on steadily is reported either way. A click while the mouse lies still asks you to run again; clicks at two or more separate moments are phantom clicks, a fault. A click made while the hand was still moving the mouse says nothing about the switch, so the step is inconclusive
   - **Continuous movement** (10-12 s) - move in brisk, wide circles, keep the mouse on the surface and do not stop until the step ends (with **Cannot be lifted** ticked: roll the ball or push the stick). A mouse only sends a report when it has moved, so only reports sent while it moves fast enough to report on every poll are timed. If your movement is too slow to time (common at 2-8 kHz or low DPI) the step shows "move faster" and the polling checks are inconclusive rather than flagged; at those rates a DPI of 1600 or more helps as much as speed. Stutters and lost reports seen in the faster stretches are reported all the same. What it looks for:
     - **Report rate**: how often the mouse is polled, and how many reports really arrive. When clearly fewer arrive, it says why if the reports show it: a mouse that makes them on its own, slower clock (for example 750 a second on a 1000 Hz port) is harmless and only noted, with what to do when that is slow for a USB mouse (under 110 a second). That is only said when the reports leave no doubt and nothing else is wrong with the movement; reports lost on the way are noted when more than a tenth is missing, and a warning from a fifth. Reports that all arrive, but that the computer hands over several at a time ("Reports arrive in groups") or at uneven times ("Reports arrive unevenly"), are only noted: the rate is then the average. When the reports hold too few counts to tell whether some are lost, the step says so and what to do: raise the DPI to 1600 or more for the test, or move faster. A rate of 60-110 Hz is only noted: it is normal for a mouse on a low-energy wireless link (67-133 Hz), which is Bluetooth or a receiver that works like it, while a USB mouse should report 125 Hz or more. Under 60 Hz the pointer moves in visible steps on any connection and is a warning. A Bluetooth mouse that delivers two or more reports at once, one connection event (7.5-30 ms) apart, is judged per delivery
     - **Changing report rate**: when the rate switches between two values, one at least one and a half times the other, and each holds for about a second or more in all, the step warns "The report rate changed" and names both, for example 125 and 1000 Hz. At the lower rate the pointer moves less smoothly, and under 60 Hz in visible steps. Usual causes are power saving, a low battery, a weak wireless link or mouse software that switches the rate: charge the mouse, keep the receiver close, turn off power saving and automatic switching, and run again. The reports at the lower rate are then not counted as stutters. The Polling Rate and Stutter Detection pages and the CLI say the same
     - **Stutters**: reports that arrive late, judged by the share of movement time lost to them: up to 1% is only noted, up to 5% a warning, more a fault. As in the Stutter test, reports 4 ms late or more are also a warning when one comes every two seconds or so, and direction reversals and brief stops are not timed
     - **Freezes**: the reports stopping for 0.1-3 s while the mouse was moving at full speed, after which either the held-back movement arrives all at once (the cursor freezes and jumps) or the reports go on at full speed with the movement in between lost (the cursor stops and carries on). With the DPI given, a gap in slower movement counts too when no hand could have stopped that hard and the held-back movement arrives afterwards; with the movement lost it is an abrupt stop (below), because a mouse lifted at the edge of the pad looks the same. One freeze is only noted, as a moment of interference can cause it; two or more are a warning. A mouse lifted at full speed looks like a freeze too, so keep it on the surface
     - **Abrupt stops**: at 1 kHz and up no hand stops and sets off again without it showing in the reports. At 125-500 Hz and over Bluetooth a hard stop can fall between two reports; there the speed decides, which needs the DPI (give it before the run; it is not used for a trackball or pointing stick, because a finger stops a ball faster than a hand stops a mouse). When it is still unclear and it keeps happening, or when two gaps were too abrupt for any hand that did not lift the mouse, the step says "Movement stopped N times" and is inconclusive: run again without stopping or lifting the mouse. If it happens again, it is the connection
     - **Stops**: a gap the mouse slowed down for is taken for your hand stopping. A connection that drops out while you slow down or turn looks the same, so the result says how often and for how long the reports stopped. If you did not stop, run again and keep moving in circles, where it shows best. Silence of over a second, also at the end of the step, is noted as a pause
     - **Clipping**: fast reports pinned at the largest value the mouse's report format holds (127 counts for 8-bit reports, 255 on a PS/2 port, 2047 for 12-bit, 32767 for 16-bit), with none larger, mean that the mouse cannot report faster movement and loses or delays it. This is noted; it is a warning only when you gave the DPI and the limit is reached below 30 cm/s, so that everyday movement is cut short. Lower the DPI, or raise the polling rate if the mouse allows it (a PS/2 port does not). It is not counted as stutter
   - **Button clicks** (20 s, or longer while you keep clicking, at most 60 s) - point at the box shown and click in a steady beat, one or two clicks a second, like a slow clock: about 20 left clicks, then about 10 right clicks. Left and right are the sides of the mouse, even if you swapped the buttons in the system settings. Click any other button a few times before the right one to have it checked too. Looks for switch bounce on every button clicked (accidental double clicks: one or two are a warning to re-run, three or more a fault, as in the Double-Click test), presses too short for a finger, sticky releases (as in the Click Stickiness test) and buttons that never release (reported however few clicks were made). At least 10 left and 2 right clicks are needed. The findings name the button, count a click that arrived as two only once, and say which buttons were not checked. A click that gets lost leaves a gap in the beat, two or three beats long. A hand that skips a beat leaves the same gap, so this is never called a fault: one gap is noted with its place ("after left click 7"), two or more leave the step undecided ("Possible lost clicks"). Longer gaps that look like your own are named too ("The longer gap after left click 8 was taken for yours"), because only you know whether you waited there. To be sure, use the Click Response page. If you clicked too unevenly, in groups or with many pauses, the step and the "Not covered" line beside the verdict say that lost clicks could not be judged, and for which button; the other checks are not affected
   - **Scroll wheel** (up to 12 s) - about 10 notches down, then 10 up; at least 5 each way are needed. Looks for notches reported in the wrong direction (encoder skipping), with the rules of the Scroll Wheel page. Lost notches cannot be seen: if you had to turn the wheel clearly further than the counter shows, it is losing notches
   - **Lift-off** (10 s) - lift the mouse straight up about 1 cm and set it straight back down without sliding it, keep it still for a second, then move it in a small circle and stop; three times. Uses the rules of the Lift-Off Jump test: motion after a pause that carries the cursor more than 2 mm within 100 ms and then stops is a jump, judged by its shape as there (one is noted; two or more that no hand could make are a warning; two or more that could also be the hand make the step inconclusive); longer movements, and smooth movements of the hand, are not judged. If the cursor also moved while the mouse was in the air, the lift-off distance is too high; only you can see that. Distances use the DPI you gave; otherwise 800 DPI is assumed, the finding says so, and two or more jumps make the step inconclusive rather than a warning, because on a higher-DPI mouse they may be ordinary set-down shifts. If the mouse never paused and then moved, or was never still, lift-off is reported as not tested
3. Read the verdict: **Healthy**, **Needs attention** (warnings), **Fault detected** (a critical finding), **No fault found (limited check)** (nothing wrong, but without raw input the timing checks could not be made), or **Inconclusive** (a step did not collect enough data, or a button or wheel direction registered nothing or very little - if you did use it, it may be dead, or set to a key or macro; if you skipped it, re-run and follow the instructions for the whole step, or the mouse's raw input stopped during a step: it was unplugged, its link dropped out, or another input was chosen). A run is only Healthy when every step completed. A run keeps the input it started with: if raw input stops or another device is chosen (or takes over after the mouse was unplugged), the step in progress is not judged and nothing else is measured in its place until the mouse is back (plugged into the same port again, or its wireless link reconnected); another unit of the same model is not taken for it
   - Under the verdict, one "Not decided" line per step without a result gives the reason, so you know what to repeat; steps you left out are named too. In the step list ✔ is a step that gave a result, ? one that ran without one, and ○ (- in the CLI) one that never finished
   - If nothing at all arrived after the first step, the report says so instead of suspecting the sensor, the buttons and the wheel one by one: you probably used another mouse than the one being measured. If clicks or scrolling arrived but no movement, the sensor may be dead, or the device is a virtual machine, remote desktop or tablet pointer
   - The last line lists what the check-up does not cover: DPI accuracy, angle snapping and acceleration (each has its own test), click latency, how long the wheel spins freely (after a scroll step; with raw input the Scroll Wheel page times it), and the buttons you did not click
4. Each finding explains what was measured and what it usually means. Tick **Show raw measurements** for the numbers behind it
5. Press **Abort** (top right) or **Esc** to stop early (a partial report is still produced) or **Run Again** to repeat. During the click step only Esc stops the run, so stray clicks cannot end it, and the sidebar export buttons stay disabled until the run ends
6. **Save as JSON** or **Save as CSV**, next to **Run Again**, saves the results; it is the same export as in the sidebar, with the results of every test

Without raw input (FRAMEWORK input source) the movement and lift-off steps are left out, movement at rest is given in pointer units without mm, and switch bounce, very short presses and scroll skips are not judged, because window-system events are frame-rate limited and pointer movement is accelerated. A scroll direction that registered nothing is not named either: natural scrolling swaps the system's up and down. The verdict is then at best "No fault found (limited check)", never "Healthy". Keep the pointer inside the window: clicks and scrolls outside it are not seen.

The report names the mouse it was made for and is included in the JSON/CSV export (in the JSON, `verdict_label` is the verdict as shown). If a warning appears once, re-run: a fault that repeats is real, a one-off is often the hand.

---

## Core Tests

### Polling Rate Monitor
Measures how often your mouse reports its position to the computer. Requires raw input ("RAW INPUT" on the Dashboard); with framework input the panel explains why it cannot measure instead of showing the display refresh rate as Hz.

1. Click **Start**
2. Move the mouse quickly and continuously, e.g. in circles
3. View real-time Hz readings and graph. "Nominal" is the standard USB rate the measurement corresponds to. Under 110 Hz none is named: that is normal for a mouse on a low-energy wireless link (67-133 Hz), and the panel says so. Nor is one named for a reading more than 4% above or 8% below a standard rate (at 125 Hz: 2.5% above or 4% below): about 133 Hz and 114 Hz are the pace of a low-energy wireless link, with a report every 7.5 or 8.75 ms, and 200 Hz is a PS/2 port. Such a link is Bluetooth or a receiver that works like it (Logitech's Bolt, for example). Its pace is normal for an office mouse, and no setting raises it. Nor is one named when the rate changed while you moved: the panel then says between which two rates, and what to do (see "Changing report rate" under Auto Diagnostics). For a named rate under 1000 Hz, compare it with the mouse's box or software: if that says more, raise the setting there and plug the mouse straight into the computer
4. "Arriving" appears, first in the row, when clearly fewer reports arrive (more than 10%) than the polling rate asks for, with the reason if the reports show it: the mouse's own, slower clock (harmless unless it is slow for a USB mouse, which is said), or reports lost on the way (move the receiver closer, try another port)
5. Each **Start** begins a new measurement, so switching the polling-rate setting or the mouse between runs does not blend the readings. If the mouse's raw input stops (unplugged, link dropped, or another input chosen) the run ends and says so; it does not carry on with whatever input comes next

A Bluetooth mouse can deliver two or more reports at once, one connection event apart: the panel (and the CLI monitor) then says so and shows deliveries per second, which is how often the cursor moves, and names no USB rate.

A mouse only sends a report when it has moved at least one count, so slow movement and direction changes legitimately produce fewer reports. Readings are only taken while the mouse moves fast enough to report at every poll; otherwise "Current" shows "-" and asks you to move faster, and Min/Avg/Nominal are not affected. The CLI monitor (1) uses the same rule. At 2000-8000 Hz each report holds very few counts: move briskly, or raise the DPI to 1600 or more for the test. Moved too slowly for its rate, a mouse shows no reading rather than a wrong one. The same goes for a rate that no mouse can have, as when the computer hands reports over in heaps: Min and Max only show rates that held for at least a tenth of a second.

**Common polling rates:** 125Hz, 250Hz, 500Hz, 1000Hz, 2000Hz, 4000Hz, 8000Hz

---

### Stutter Detection
Detects reports that arrive late while the mouse is moving fast (choppy cursor movement). Requires raw input.

1. Click **Start**
2. Move the mouse quickly and continuously in circles, on the surface, until at least 3 s of fast movement has been judged
3. Spikes above the red threshold line indicate stutters

Only intervals during fast, steady movement are judged against the typical interval; slow passes, direction reversals and pauses are ignored because a healthy mouse legitimately sends fewer reports then. Each interval is counted once. A stutter must also be at least 2.5 ms long, so normal sub-millisecond timing noise at 2-8 kHz is not flagged. Reports that arrive in batches (a Bluetooth mouse) are judged per delivery, and reports pinned at the largest value the mouse's report format holds are shown as clipping (movement lost at high speed), not as stutters. If the mouse's raw input stops, the run ends and says so.

A gap of 0.1-1 s that begins at full speed is a **freeze** when no hand could have made it: the held-back movement arrives all at once afterwards (the cursor freezes, then jumps), or the reports go on at full speed with the movement lost. A hand always slows down before it stops and speeds up after. That shows in the reports at 1 kHz and up; at 125-500 Hz and over Bluetooth it can fall between two reports, so there a gap that lost its movement counts as a freeze only when the DPI is known (set it on the DPI Accuracy page) and the hand would have had to stop impossibly hard. Otherwise it is an **abrupt stop**, which may be your hand or the connection. With the DPI set, a gap in slower movement is judged too: a freeze when no hand could have stopped that hard and the held-back movement arrives afterwards, an abrupt stop when the movement is lost, because a mouse lifted at the edge of the pad looks the same. Lifted at full speed and set down still moving it looks like a freeze, so keep it on the pad. Any other gap is taken for your hand stopping. The page says how many there were and how long, because a connection that drops out while the hand slows down or turns looks the same: if you did not stop, run again and keep moving in circles. Pauses over a second are taken as your hand stopping too; Auto Diagnostics, which asks you to keep moving, judges them up to 3 s. For a trackball or pointing stick, tick **Cannot be lifted** on the Auto Diagnostics page first: a finger stops a ball faster than a hand stops a mouse, so the DPI is then not used to judge stops.

**Rating:** the share of movement time lost to late reports decides, freezes left out: **Excellent** with no stutter, **Good** up to 1%, **Fair** up to 5%, **Poor** above. Stutters 4 ms late or more also count by how many there are per second, and two or more freezes make the rating at least Fair. So does a fifth or more of the reports getting lost on the way, even when hardly any is late (common at 4-8 kHz, where a missing report is over too quickly to be late); from a tenth the rating is at most Good. A report rate that changed while you moved makes it at least Fair too; the page then names both rates and what to do, and does not count the reports at the lower rate as stutters. Auto Diagnostics warns at the same points. When the reports hold too few counts to tell whether some are lost, the page says so: raise the DPI to 1600 or more for the test, or move faster. The rating is **Inconclusive** until enough fast movement was recorded, and when abrupt stops repeat and are most of the gaps, or two of them were too abrupt for any hand that did not lift the mouse: run again without stopping or lifting the mouse.

At 125-250 Hz, a hand that stops for a moment (under 0.1 s) and sets off again the same way can still count as a stutter: keep moving. Requiring the held-back movement to arrive after every late report would stop that, but would also hide links that drop reports and their movement.

**Tip:** Adjust sensitivity slider (multiple of the typical interval) - lower = more sensitive detection. The default is 2.5x, as in the CLI and Auto Diagnostics; a setting saved at the old default of 2.0x is moved to 2.5x.

---

### Click Response
Counts clicks, measures hold duration and looks for lost clicks. Click latency (the delay inside the mouse) is not measured; that needs external hardware.

1. Select the button: left, right, middle, side or extra (often the thumb buttons). On Linux, buttons beyond the fifth can be chosen once they were clicked. All buttons are recorded; if you click another one than the one selected, the page says so
2. Click **Start**
3. Click inside the test area (only presses there count)
4. View clicks count, CPS (clicks per second) and hold times. **CPS now** counts the last second, **Best CPS** is the most in any one second and **Avg CPS** runs from the first click to the last; the last two stay after Stop and are exported. A click that arrives as two (switch bounce) counts once, and the page says how often that happened

A button that adds nothing to the counter may be dead, or be one this program cannot read: DPI buttons, buttons set to a key or macro and, on Windows, any beyond the fifth.

**Lost clicks:** click one button 60 times in a steady beat, one or two clicks a second, like a slow clock, without a pause. A click that never arrives leaves a gap of two or three beats, and the page says how many clicks may be missing and after which ones ("2 clicks may be missing, after click 14 and 31").

- A gap is not proof: you may have skipped a beat. **Count along** and compare with the counter. If it shows fewer twice in a row (once can be a miscount), clicks are being lost; then charge the mouse, bring its receiver close and repeat, because a wireless link can lose clicks just as a worn switch does
- "None seen" means that every beat had its click. It is worth more the longer you click. The page says how much: a button that loses 1 click in 20 loses at least one of 60 in 95% of runs. One that loses fewer needs more clicks
- "No clear sign" means that there were longer gaps which look like your own, and names them: gaps of any other length, several slow clicks in a row, the first and the last gap, a single gap of three beats, and gaps in which you held the button. If you did not wait there, clicks may be lost
- "Cannot tell" means that the clicks came too unevenly, in groups or with too many gaps of different lengths, or that there were too few in a row (at least 8 are needed, more are better). The page says which
- In long runs a few gaps are no more than a hand makes: two are too many in up to 80 clicks, three in up to 120, and so on. Fewer are shown in yellow
- Gaps with a click beside the test area or of another button in them are not judged. A wireless link that stalls and then delivers the click late, right before the next one, has not lost it

The JSON export holds the times between the clicks and the numbers behind the result, the CSV export the result only.

Without raw input every click is still counted, even a press and release within one display frame, but press and release times are only known to the frame (about 16 ms): hold times are rounded to frames, the shortest hold is not shown, and the export says so. A run ends, and the page says so, if raw input is lost or gained part way, so one run never mixes the two timings.

---

### Click Stickiness
Detects stuck or delayed button releases (common switch failure symptom).

1. Select the button, as in the Click Response test
2. Click **Start**
3. Click rapidly in the test area, at least 10 times. (The CLI's Click Stickiness Test looks for lost clicks too and asks for a steady beat instead; its Click Response Test measures reaction time and does not)
4. Clicks held longer than 250 ms (the Auto Diagnostics threshold) are counted as long holds. Two or more that are far longer than the button's quick clicks and clearly set apart from them are reported as slow or sticky releases; a single one is treated as the hand, not the switch, and so are clicks of every length from short to long, unless two or more last over five times as long as the quick ones
5. A button held down for over a second is reported as possibly stuck. If it is still down when you click **Stop**, that stays on the page and in the export

If your clicks are long, or of every length from short to long, that is most likely how you click: they are shown as **Long clicks**, not as a fault. If they are long on one button only, the result is inconclusive: click both as briefly as you can and compare. Presses under 3 ms are too short for a finger: right beside another press they point to contact bounce, alone they come from a wireless link that stalled for a moment or from a worn contact.

---

### Lift-Off Jump
Detects cursor jumps when the mouse is lifted or set down. Needs raw input: with the FRAMEWORK input source the test does not run, because accelerated per-frame pointer motion cannot be measured in mm. If the mouse's raw input stops or another input is chosen during a run, the run ends and says so; a motion still under way at that moment is not judged (as in the CLI).

1. Enter your mouse's DPI at the top of the page, or click **This is my mouse's DPI** if the value is already right, so jumps can be measured in mm (otherwise 800 DPI is assumed and the page says so)
2. Rest the mouse on the pad, click **Start** and keep the mouse still
3. Lift it straight up about 1 cm, hold it a moment, then set it straight back down without sliding it, and press **SPACE** with your other hand
4. Wait about a second and repeat at least 5 times, then press **Enter** or **Esc** (or click **Stop**: that moves the mouse, so motion in the last 0.6 s before the click is taken as the trip to the button and not judged)

Until the mouse has been still for 0.1 s after **Start**, the status reads "Waiting for the mouse to be still" and nothing is judged.

Motion in the first 100 ms after the mouse was still is summed; if it carries the cursor more than 2 mm, it is jump-sized. A movement that keeps going for more than another 2 mm is treated as sliding and not judged. A jump-sized movement is then judged by its shape, from its report times: one that started and stopped (or turned back) harder than about 3 g, which no hand does, is a **jump**; one that sped up and slowed down smoothly in one direction is the hand nudging the mouse and is not judged; anything in between is a **possible jump** - typically the mouse landing while it still slid sideways, a movement that came in one or two reports, too few to tell a jump from the hand (125 Hz mice), reports that a Bluetooth link delivered in bunches, or a movement still under way when the test was stopped. One jump may be a hand slip; two or more mean a high lift-off distance (LOD), unless the DPI was assumed: then they may be ordinary set-down shifts of a higher-DPI mouse, and the result is **Possible jumps - DPI not set** (as in the CLI test and Auto Diagnostics). Possible jumps (with fewer than two jumps) ask you to set the mouse straight down and repeat; if they come back, the lift-off distance is likely too high. A clean lift moves nothing, so with no jumps and fewer than 5 lifts recorded the result is inconclusive. It is also inconclusive when the cursor moved smoothly in half or more of the lifts: either the mouse slid on the pad, or the sensor kept tracking in the air, which means the lift-off distance is too high. The CLI test uses the same rules, and so does the Auto Diagnostics lift step, which only mentions smooth movements because it asks for a small circle after each lift.

---

### USB Conflict Detection (CLI, Linux only)
Shows how each mouse is connected: its USB bus, the hubs in between, its link speed, and what else shares the bus.

1. Select **USB Conflict Scanner** from the CLI menu
2. The scanner reads `/sys/bus/usb/devices`; a mouse is recognised by its HID boot-mouse interface (Bluetooth, PS/2, USB mice that need another driver and the few without the boot protocol are not listed, and the scanner always says so). An entry that is also a keyboard is headed "Keyboard or receiver with a mouse interface": many keyboards have one nobody uses
3. Sharing a bus or controller with other devices is normal and is shown as information. Low speed (1.5 Mbit/s) is noted because it is made for polling at about 125 Hz. A mouse behind a 12 Mbit/s (USB 1.1) hub together with an audio, video or storage device is shown as a possible issue: if the stutter test shows problems, plug the mouse straight into the computer and compare
4. "Asks to be polled every 8 ms: up to 125 Hz at its current setting" is the interval the mouse itself requests, which can be far below what its link allows: a mouse sold as 1000 Hz that asks for 8 ms is set to 125 Hz in its software. It is an upper limit, not a measurement; the Polling Rate test shows the real rate. If the `mousepoll` option of the `usbhid` driver is set on this computer, it replaces the mouse's interval and is shown as well

---

### Scroll Wheel (GUI only)
Counts wheel notches and checks for encoder faults. This test is only available in the GUI application.

1. Click **Start**
2. Hover over the test area
3. Scroll steadily down at least 10 notches, then up at least 10
4. A notch reported in the opposite direction within 60 ms of the previous one, while the wheel turns on, is a skip (a finger cannot turn the wheel back that fast). One or two are reported as a possible skip, three or more as a skipping wheel. When the wheel is turned slowly, a wrong notch keeps your finger's pace: one that comes alone, the wrong way, during a steady turn is counted as **Lone Wrong-Way** and reported as a possible skip, because a finger can do that too. Many notches one way and none the other means that direction may be dead. Without raw input (always on macOS) up and down are as the system reports them, and natural scrolling swaps them, so the panel then does not say which direction is missing: turn the wheel both ways and see which one adds nothing. Skips are then not judged either, as in Auto Diagnostics: the system's wheel events only carry the display frame's time, too coarse to time a reversal. If raw input starts or stops during a run that has counted notches, the run ends and says so
5. Lost notches are not detected automatically. Press **Reset**, then **Start**, and roll the wheel slowly down by 10 clicks you can feel: **Scroll Down** should rise by 10 and **Scroll Up** stay the same (9 to 11 is fine on a high-resolution wheel). Then do the same upwards

A wheel let go between two clicks springs back, and may report one notch back as it stops. That is healthy, so it is not counted as a skip. A worn encoder looks the same when the wheel is turned one click at a time, so when it happens three times or more the result is inconclusive: turn the wheel in longer strokes to tell them apart. If the direction changed often and you did not turn the wheel to and fro, the page says so.

**Longest Spin**, beside the notch counts, is how long the wheel kept turning after a flick without a new push ("-" before the first flick and without raw input). The page says under the analysis what that means. An ordinary wheel stops within a fraction of a second, which is normal. Some wheels can spin freely (Logitech MX Master, MX Anywhere, G502, M720 and others). To test one:
1. Switch its clicks off: with the button behind the wheel, or in the mouse's software (in Logi Options+: SmartShift off and free spin chosen, or SmartShift at a low threshold)
2. Flick the wheel once, hard, and let go
3. The page says "The wheel turned freely for ... s" when it went on by itself for two seconds or more. "The wheel ran on for ... s" means that it went further than one push of a finger usually takes a wheel with clicks, but stopped sooner than a freely spinning wheel usually does: flick it harder, and if it still stops that soon with the clicks off, something slows it down, such as dirt or hair beside it (or its software switched the clicks back on). If it stops at once although you feel no clicks, something is holding it back; if you still feel clicks, they did not switch off

A wheel that does not spin freely is never called a fault: with the clicks on, a good wheel and a stuck one look the same. A spin of a second or more that a finger could have made too is called not clear, and two fingers taking turns on a wheel with clicks can make it "run on". A notch now and then that comes out the wrong way round does not end the spin; it is counted as a skip. Raw input is needed.

Scrolling speed is shown but not rated: it describes your hand, not the wheel.

---

## Advanced Tests

DPI Accuracy, Angle Snapping and Acceleration Detection need a mouse that you move over a surface; they say nothing about a trackball or pointing stick, and neither does Lift-Off Jump.

### DPI Accuracy
Verifies your mouse's actual DPI matches the configured setting. Requires raw input (the window-system pointer is scaled by OS acceleration).

1. Set your mouse DPI in its software
2. Enter that DPI (50 to 64000). If the field already shows it, click **This is my mouse's DPI**. If you do not know it, leave the field alone: the DPI is then measured, but not judged
3. Enter the distance you'll move, in inches or cm (use a ruler; longer is more accurate; 4 in or 10 cm by default)
4. Put the mouse on the start mark and press **SPACE**
5. Move the mouse to the end mark slowly, about 1-2 seconds for 10 cm (4 in)
6. Press **SPACE** to finish. Repeat it: 3 samples that agree rule out a slip of the hand

Numbers can be typed as you write them: `1600`, `1,600`, `1 600` or `1.6k`, and `4`, `12,5 cm`, `120mm` or `4in` (a unit typed switches the field to it). They apply as you type, so **SPACE** can follow without Enter; **Esc** gives the field its old value and unit back; a space inside a number (`26 000`, `10 cm`) does not start a measurement. Text that is no usable number changes nothing, and the page says so.

The result uses the straight-line distance between where the movement started and ended, so wobble or overshooting and coming back to the mark does not inflate it. If the mouse's raw input stops during a measurement (unplugged, link dropped, or another input chosen), the measurement is cancelled and the panel says so: counts from whatever input comes next are never added to it.

Every sample shows its deviation with its direction (+ means too many counts) and, after the ±, what placing the mouse 1 mm off at each mark already explains: 2% over 10 cm, 8% over 1 inch. When the table has samples of several mice it names the mouse of each, and so does the export. The overall line below the table uses the median of the samples taken with the last mouse, DPI and distance (the mean of two), so one sample that went wrong does not decide it. When no majority of the samples agrees there is no result and no DPI is offered, however many you took: at least one was lifted, moved too fast or started off the mark. Take more, slowly, until most of them agree. What it can say:

- **Accurate** - within 5%, as sensors are. The export rates it "Excellent" (within 2%) or "Good"
- **Too short to judge** / **Too close to call** - placing the mouse by hand explains the deviation: measure over 10 cm or more. Under about 4 cm (1.6 in) the sensor is never called off, only **Check setup** when the reading is far beyond what the hand explains
- **Check setup** - the reading fits another common DPI setting better than the one entered (the page names it, if you moved 10 cm or more), or is more than 25% off: check the DPI stage first, then the distance and the marks, and repeat slowly
- **Fair** (5-10%) or **Poor** (more) - off by more than your hand explains. Check the stage, the distance and the marks and repeat slowly: moving faster than the sensor can follow reads low; if 3 samples agree and all of these are right, the sensor itself is off by that much
- **Not judged** - you have not said what DPI the mouse is set to, so 800 is only assumed and even a reading of 800 proves nothing. Compare the reading with the DPI set in the mouse's software: up to 5% apart is normal. To have it judged, enter that DPI and measure again (if it is 800, click **This is my mouse's DPI**: that judges the samples you have)

If the mouse sent its largest possible report during a sample and counts are missing, the sample is not recorded: at that DPI and polling rate it cannot report movement this fast. Move more slowly, lower the DPI or raise the polling rate. Nor is a sample of fewer than 10 counts, as after pressing **SPACE** twice.

**Used by other tests:** Auto Diagnostics, Lift-Off Jump and Jitter use this DPI for distances in mm once it is confirmed: by editing it on any of these pages, or by clicking **This is my mouse's DPI**. If you do not know the DPI, measure it and click **Use ... as my mouse's DPI**: the other tests then use it, but as it comes from the measurement it cannot show whether the DPI is accurate, so samples stay **Not judged** until you enter the DPI. **Not sure** goes back to an assumed 800.

The DPI belongs to the mouse it was given for and is remembered for each mouse, also after a restart. When another mouse is measured, its own DPI is used, or 800 is assumed and the page says that the DPI you gave was for another mouse. The same mouse in another USB port usually counts as another one: give its DPI again there. A DPI given while no mouse is measured (see the Dashboard) belongs to the next one you use. The settings file holds a short code for each mouse, not its serial number or Bluetooth address.

---

### Angle Snapping
Detects firmware that straightens near-horizontal or near-vertical hand movements into perfectly axis-aligned lines.

1. Click **Start Test**
2. Draw freehand lines of 5-10 cm that are *barely* tilted from horizontal or vertical (1-3°: about 2-5 mm over 10 cm), one at a time. Take about a second for each line and stop for half a second after it. Do not use a ruler or a pad edge
3. Draw at least 5 such lines, then click **Stop Test**

Snapping acts only within a few degrees of an axis, so steeper lines cannot show it. When there are too few usable lines the result is **Inconclusive** and names the main reason: the lines were too tilted, too quick (fewer than 10 reports arrived for a line, as happens over a slow Bluetooth link or without raw input), or drawn on without a pause, so that several became one. The lines are cut into short stretches. A hand passes through every slight angle all the time; under snapping, a stretch is either exactly on the axis or beyond the snap angle. If 70% or more of the nearly straight stretches have no sideways movement at all, on nearly every line, the lines were snapped. From 60% it could also be a very steady hand, and the result is **Inconclusive**. Lines drawn along a ruler look like snapping: repeat freehand before changing any setting.

**No hard angle snapping seen** means your lines kept their natural wobble. A correction that only softens the wobble, or acts within less than about 5° of the axis, can go unnoticed.

---

### Acceleration Detection
Detects if the number of counts for a fixed distance changes with movement speed.

With raw input this covers the mouse's **sensor/firmware** only: OS pointer acceleration (Windows "Enhance pointer precision", macOS or libinput acceleration) is applied after the raw counts, so a "no acceleration" result says nothing about that setting. Without raw input the test measures the on-screen pointer, which does include OS acceleration.

1. Pick a fixed physical distance: between two marks about 20 cm (8 in) apart, or as far as your mousepad allows, or between two hard stops the mouse is pushed against. The test can only be as exact as your passes: a hand misses a mark by the same 1-3 mm however far apart they are, so over 5 cm that is often too much for a result and over 20 cm it hardly matters. Without raw input, choose a distance on which the pointer stays inside the window
2. Click **Start Test**
3. Move across that exact distance, stop for half a second, move back, stop again - about 5 passes slowly
4. Do about 5 more passes quickly, then press **Enter** (or **Esc**) to stop without moving the mouse. **Stop Test** works too: the move to the button is not counted as a pass

A pass is measured from rest on one mark to rest on the other: an overshoot adds nothing when you bring it back to the mark, at once or after a moment, and one or two halts on the way do not split a pass as long as you move there and back. You may also lift the mouse back to the start and make all passes the same way; then do not halt on the way, because each halt counts as the end of a pass. A pass ends when the mouse rests, even if your hand trembles on it. Each pass must be at least 50 counts. Other movements under a quarter of a full pass (such as the hand settling between two passes) and movements that go there and back without the pause are left out, and the page says how many. The passes are sorted by how long they took, and the slow and fast ones compared by their medians, so one stray movement cannot decide the result; if a third or more of the fast passes are more than 15% off the typical slow one, equal medians are no clean result either (**Inconclusive**, with how much the passes differ). The fast passes must be at least 1.5x as fast as the slow ones, otherwise the result is **Inconclusive**.

**1.0x factor** = No acceleration (ideal). Up to 5% either way the result is clean and names the difference: "the same counts within N%, up to the speed of your fast passes". From 5% to 15% it is **Inconclusive**: a slight acceleration (or a slight loss of counts) and a hand that ends beyond the mark (or short of it) when it moves fast look the same. Repeat against a hard stop at each end, about 20 cm apart; if the difference stays, it is not your hand. Above 1.15x is reported as acceleration; below 0.85x as fast passes losing counts, which is almost always the sensor losing tracking at speed (or the pointer hitting the screen edge), not an acceleration setting. Either is only reported if the counts of the fast passes lie outside those of the slow ones (one exception is allowed from 5 passes each); if passes made at the same speed differ just as much, the result is **Inconclusive**, with how much they differ: use two marks farther apart (the longer the distance, the less your hand matters) or a hard stop at each end. **Passes agree within** shows that figure for every result. If the fast passes come up short because the mouse sent its largest possible report again and again, that is said instead: lower the DPI, raise the polling rate or make the fast passes slower.

The export records the verdict and whether raw counts or the on-screen pointer were measured. The result keeps describing the input the run used, and a run is stopped, with a note on the page, if raw input is lost or gained part way.

---

### Double-Click Test
Detects switch issues that cause accidental double-clicks.

1. Click **Start**, then click the large target about 20 times at a normal pace with each button you want to check. Every button is counted and judged on its own
2. A press closer than the threshold to the button's previous press, or within 25 ms of its previous release, is flagged as accidental when one of the two is much shorter than your usual click: one click was split in two. Very fast clicking, or two fingers on one button, can look the same, so click at a normal pace
3. One or two accidental double-clicks are a possible fault (run the test again); three or more indicate a failing switch. The result names the buttons. A button without any needs at least 10 clicks to be rated Good. The export has the rating too

Only presses on the target count. Switch bounce needs raw input: without it presses are only known to the display frame (about 16 ms), too coarse for these checks, so clicks and intervals are shown but the switch is not judged (as in Auto Diagnostics).

---

### Jitter Test
Measures sensor noise when the mouse is stationary.

1. Place mouse on pad
2. Click **Take Sample (5s)**, then let go of the mouse: recording starts 2 seconds later so the click and your hand leaving are not recorded
3. Wait 5 seconds without touching the mouse or the desk. The sample keeps recording if you open another page meanwhile
4. Read the rating. It uses the rules of the **Sensor at rest** step: how far the cursor got from where it was, in counts and (when the DPI is given at the top of the page) in mm. **Drift** is a cursor creeping one way, with its speed; **jitter** is trembling around the spot; **cursor jumps** are throws too abrupt for a hand, counted over all samples of the mouse together: two or more clear ones are rated **Cursor jumps** (a fault), two or more that a slow or stalling connection does not show clearly **Possible jumps** (run it again). A single one among three or more samples does not change the rating; take a few more samples to see whether it comes back. A healthy sensor reports nothing, or flickers within 3 counts

A sample is set aside, with the reason, when a button or the wheel was used, when its movement looks like a bump or the hand leaving late, or when raw input stopped or some movement was lost. Take it again; after three disturbed samples in a row the page says what to check instead. The export has the number of samples set aside, for whatever reason and with whatever mouse.

You can enter the DPI after taking samples: those of the mouse measured now that had no DPI yet are judged again with it. After that a sample keeps its DPI: switching the mouse to another DPI stage and entering the new DPI only affects the samples you take from then on, and the page says so. If you gave a wrong DPI, enter the right one, click **Clear All** and take new samples. A sample that the DPI shows to be the hand's movement is rated **Disturbed** and is not counted as soon as there is another sample.

Samples stay in the list when you change to another mouse, each with the name of its mouse, but the rating and the numbers above the list are only about the last mouse with a sample that was not set aside. The page and the export name that mouse, and the export also names those whose samples were all set aside.

Without raw input no rating is given: only pointer movement in screen points is visible.

---

## Tips

- Close other applications for most accurate timing tests
- Use a consistent mousepad surface
- Let mouse warm up for a few minutes for best results

---

## Command-Line (CLI) Tests

The `mouse-testkit` binary (Linux and Windows) runs the same tests from a text menu. Timing comes from the device's own report timestamps, and click thresholds are the Auto Diagnostics ones, so the CLI, the GUI and the check-up agree. On Windows the tested mouse's clicks still reach the window under the pointer, so while a test runs the console's own mouse handling (QuickEdit selection, right-click paste) is switched off: clicking on the console window cannot paste text into the test or pause it. If the mouse disconnects during a CLI test (it is unplugged, its cable or receiver drops out, or a Bluetooth link is lost), the test stops at once and says so: the results cover only the input before that, a press or lift still open at that moment is not judged, and a clean result is reported as **Inconclusive** (a problem already found still stands); Auto Diagnostics is never Healthy then. Stutter and Jitter show and rate what was measured before that, followed by the same note. If the computer falls behind reading the mouse and the system drops some of its reports, nothing is timed across the gap (it is not counted as a stutter, bounce or lift-off jump), a DPI or acceleration pass or a jitter sample in progress is set aside to be taken again (an angle-snapping line is dropped, a reaction-time trial repeated), and a note at the end of every test says how often it happened. If another program (a second copy of Mouse TRAP, a remapping tool or a virtual machine) has taken the mouse on Linux, none of its input would arrive: the test says so and does not start. Where a CLI test works differently from the GUI panel described above:

- **Click Reaction Time (4)** - after a random 1.5-4 s wait, `CLICK NOW!` appears; click as fast as you can. Clicking before the cue (or under 100 ms after it, which is a guess rather than a reaction) is a false start and the trial is repeated. The result is your reaction time plus display and input delay (typically 200-300 ms). It is not the mouse's own click latency, which is a few ms and cannot be separated from human reaction this way. Pressing `q` at the "press any key to start" prompt counts as not run
- **Click Stickiness (5)** - click normally about 20 times with each button you want to check. Holds are judged as in the GUI: two or more over 250 ms that are far longer than the button's quick clicks and clearly set apart from them (or over five times as long) are a late-releasing switch, one is treated as the hand, and evenly long ones, or clicks of every length, as the way you click (**Inconclusive** if only one button has them). Presses under 3 ms right beside another press (contact bounce) and a button still held for over a second when you press `q` (stuck switch) are also reported; short presses standing alone are only a **Possible issue**, because a wireless link that stalls does the same. The result lists the clicks each button registered and only covers buttons with at least 10; without any the test is **Inconclusive**. If only one button registered, it says so (a button you clicked that is missing may be dead, or one the program cannot read). Clicks made before the test started (for example while choosing the device) are not counted
- **Lift-Off Jump (6)** - enter the mouse's DPI (or press Enter if you are not sure: 800 is assumed) and nudge the mouse when asked, which confirms the right device is being read (a clean lift sends nothing, so does a silent device). Then lift the mouse straight up about 1 cm and set it straight back down, 5-10 times with a pause in between, pressing **SPACE** after each lift. Motion in the first 100 ms of each lift or set-down is summed; if it carries the cursor more than 2 mm, it is a jump. A movement that keeps going for more than another 2 mm after that is treated as sliding and not judged. Jumps are judged by their shape as in the GUI panel: a smooth hand movement is not judged, and one that could also be the hand is only a possible jump (**Possible issue** - set the mouse straight down and repeat). One jump may be a hand slip; two or more that no hand could make mean a high lift-off distance, unless the DPI was assumed: then they may be ordinary set-down shifts of a higher-DPI mouse and the result is **Inconclusive** (as in Auto Diagnostics and the GUI panel). A clean lift produces no motion at all, so with no jumps and fewer than 5 lifts recorded the result is **Inconclusive**, as it is when the cursor moved smoothly in half or more of the lifts; with no movement at all the test asks you to nudge the mouse again to confirm it is still connected
- **DPI Accuracy (7)** - enter the configured DPI (`1600`, `1,600`, `1.6k` and `1,6k` all work; press Enter to just measure the DPI without judging it) and the distance you will move (for example `10cm`, `12,5 cm` or `4in`; press Enter for 10 cm). A distance that cannot be read or is not between 1 cm and 1 m is asked for again. Line up one edge of the mouse with the start mark of a ruler, press **SPACE**, slide it slowly until the same edge is on the end mark in one movement (any direction), press **SPACE** again. The straight-line distance in counts gives the DPI. Take 3 or more samples: the verdict uses their median, so one sample spoiled by lifting the mouse does not decide it; when no majority of them agrees the result is **Inconclusive**. The verdict is the GUI's. If the deviation could be explained by placing the mouse 1 mm off at each end, the result is **Inconclusive**; so is one that fits another common DPI setting or is more than 25% off (check the setup: almost always another DPI stage than entered, a wrong distance or a missed mark), not a sensor fault. A DPI more than 10% off is only called a problem when 3 or more samples agree
- **Angle Snapping (8)** - draw freehand lines of 5-10 cm that are *barely* tilted from horizontal or vertical (1-3°); take about a second for each and stop for half a second after it; press `q` when done. Each line is described as it ends, with what to do differently if it cannot be judged. Uses the same line analysis as the GUI; fewer than 3 usable lines is **Inconclusive**, with the reason
- **Acceleration (9)** - make two marks about 20 cm (8 in) apart, or as far as your mousepad allows. Put the mouse on the start mark and press **SPACE**, move it to the end mark and press **SPACE** again: that is one pass. How you bring the mouse back to the start mark does not matter. Make about 5 slow and 5 quick passes, in any order, then press `q`. `r` cancels a pass. A pass that ends where it started is not recorded. The verdict is the GUI's; it covers the sensor and firmware only
- **Double-Click (10)** - click normally about 20 times per button. A press within 50 ms of the previous press, or within 25 ms of the previous release, of the same button is an accidental double-click when one of the two is much shorter than your usual click. 1-2 are a possible fault (re-run), 3 or more a failing switch. As in test 5, the result lists the clicks per button, covers buttons with at least 10, and notes when only one button registered
- **Jitter (11)** - enter the mouse's DPI (or press Enter if you are not sure), nudge the mouse when asked (this confirms the device is live), let go, then press SPACE. Recording starts 2 s later, as in the GUI, and samples are rated and set aside by the same rules
- **Auto Diagnostics (13)** - asks for the mouse's DPI and for steps to leave out (`w` for no scroll wheel, `l` for a trackball or pointing stick that cannot be lifted) before it starts; press Enter at both for an ordinary mouse whose DPI you do not know. Then it asks you to move or click the mouse, to confirm the right one was chosen; if nothing arrives you can choose again or go on anyway (`g`), for a mouse that may be dead
- **Run All Standard Tests (12)** - before each test you can press Enter to run it, `s` to skip it or `q` to stop the suite. The summary shows what each test found (problem, possible problem, no problem, a measurement, inconclusive, not run); run an inconclusive test again on its own to see why it gave no verdict and what to do. Tests that were skipped or had no mouse are never reported as completed. The suite does not include Auto Diagnostics, the scroll wheel (checked by Auto Diagnostics) or the USB scanner, and says so

---

## About

Click the **About** button in the sidebar to view version info.

Licensed under MIT License.
