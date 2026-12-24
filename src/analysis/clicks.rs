//! Click checks shared by Auto Diagnostics and the click tests
//!
//! [`ClickLog`] keeps every press and release of every button, each button
//! on its own, and answers the questions the tests ask about a switch:
//!
//! - **Bounce**: a worn contact opens and closes again within a click, so
//!   one click arrives as two presses. That shows as a gap shorter than
//!   [`Config::bounce_gap_ms`] after a release, or
//!   [`Config::bounce_threshold_ms`] after a press. Very fast or two-finger
//!   clicking can leave gaps that short too, but then both clicks are about
//!   as long as any other. A bounce *splits* a click, so one of the two
//!   presses beside the gap is much shorter than this person's usual one.
//! - **Late releases**: long holds count only when the same button also
//!   makes normal ones ([`HoldKind::Late`]): people differ in how long they
//!   hold a click, but a switch that sticks now and then stands out from its
//!   own clicks. Long holds that only end an even spread are the hand's,
//!   unless they are longer than any uneven hand's.
//! - **Presses too short for a finger**, alone or beside another press.
//!
//! - **Lost clicks** ([`ClickLog::rhythm`]): a click that never arrives leaves
//!   no event, but it leaves a hole in the beat of somebody who clicks
//!   steadily: one gap of two (or three) beats among even ones. A hand skips a
//!   beat too, so this is never proof, only a reason to count along. Without a
//!   steady beat nothing can be told, and the result says so.

use super::diagnostics::Config;
use crate::types::MouseButton;
use serde::Serialize;

/// A press beside a short gap is a piece of a split click when it lasted
/// less than this share of the usual hold.
const PIECE_OF_HOLD: f64 = 0.6;

/// Presses away from any short gap needed to take their median as the usual
/// hold. With fewer (a switch that bounces on nearly every click) the longer
/// holds of all presses are used instead: the pieces are the short ones.
const MIN_FREE_HOLDS: usize = 5;

/// A release is late when the hold lasted this many times one of the
/// button's quick clicks (the first quartile, so that it is still a normal
/// click when more than half are released late). Slow or unsteady hands spread
/// their holds that far too, but evenly: see [`LATE_STEP`] and
/// [`FAR_FACTOR`].
const LATE_FACTOR: f64 = 2.5;

/// A switch adds its delay to some of the clicks, which leaves a step between
/// the ordinary holds and the late ones: somewhere up to the first late hold,
/// next to no hold falls between an ordinary one and this many times its
/// length. Without such a step the long holds are only the end of one spread,
/// which is the hand's. Asked anywhere on the way and not right below the late
/// holds, because delays that vary fill the range above it.
const LATE_STEP: f64 = 1.5;
/// One hold inside the step is allowed for every this many beyond it. The more
/// clicks there are, the likelier one of them is an unusual one, and more
/// clicks must not hide a switch that sticks. A hand's holds get fewer the
/// longer they are, so its spread has no such range.
const BEYOND_PER_STRAY: usize = 10;
/// Delays that vary widely leave no step at all. Two holds over this many
/// times the quick clicks are late without one: even hands that are off by
/// half from click to click rarely get there.
const FAR_FACTOR: f64 = 5.0;
/// The step starts from an ordinary click: one that lasted at least this share
/// of a quick one. (Below that, a very short press would make a step.)
const ORDINARY_HOLD: f64 = 0.8;

/// One button's typical click is out of line with another's at this many
/// times its length, judged on at least [`MIN_COMPARED`] clicks of each.
const OUT_OF_LINE: f64 = 2.0;
const MIN_COMPARED: usize = 3;

/// A press or release of the same button this close (ms) makes a very short
/// press part of a bounce. Alone, it can also be a click held back by a
/// wireless link.
const COMPANY_MS: f64 = 50.0;

/// The beat at a click is taken from this many gaps on either side of it: few
/// enough to follow a hand that speeds up or slows down...
const BEAT_NEIGHBOURS: usize = 5;
/// ... and at least this many in all.
const MIN_BEAT_NEIGHBOURS: usize = 4;
/// It starts from a short one of them (this far up their order), so that a
/// button that loses many clicks does not pass its double gaps for the beat...
const BEAT_SEED: f64 = 0.3;
/// ... and is the middle of those this close to it.
const NEAR_SEED: std::ops::RangeInclusive<f64> = 0.6..=1.5;
/// A gap of this many beats or more is a pause: a click is missing, or the
/// hand waited.
const PAUSE_BEATS: f64 = 1.5;
/// Under this it is no beat either: a click that came late over the link and
/// has the next one right behind it, or a double click.
const HURRIED_BEATS: f64 = 0.6;
/// Fewer ordinary beats than this say nothing about how even the hand is.
const MIN_BEATS: usize = 7;
/// With the beats this far off on average (as a share of the beat), a hand's
/// own long ones reach half way to the double. Steady clicking stays under
/// 0.1.
const MAX_UNEVEN: f64 = 0.16;
/// One in this many gaps may be hurried, and one in so many a pause that fits
/// no missing click, before the hand is taken to click in no beat at all.
const GAPS_PER_HURRIED: usize = 5;
const GAPS_PER_PAUSE: usize = 8;
/// A pause is a whole number of beats when it is off by at most this many
/// times the usual unevenness, and by how many beats at least and at most.
/// (Half a beat would take in every pause.)
const WHOLE_BEATS: f64 = 2.5;
const WHOLE_BEATS_RANGE: (f64, f64) = (0.15, 0.27);
/// A longer pause is the hand's: a button that loses three clicks in a row in
/// an even run is hardly ever seen, a hand that waits often.
const MAX_LOST_IN_A_ROW: usize = 2;
/// A click held over this many times the usual hold was held on purpose (or
/// stuck): the rest of the time is no part of the beat.
const HELD_LONG: f64 = 2.0;
/// A click that begins with a press shorter than this share of the usual hold
/// was held back and came in with the ones after it.
const HELD_BACK: f64 = 0.5;
/// Somebody who clicks in groups makes each about as long as the last; a
/// button loses clicks at any place. Runs this even (spread over mean) are
/// groups: for two, three and more of them. Half as much for long ones: people
/// who pause after so many clicks have counted them.
const EVEN_RUNS: [f64; 3] = [0.12, 0.25, 0.5];
const LONG_RUN: f64 = 7.0;

/// The button used as the yardstick of a clean result: it loses 1 click in
/// this many.
const RARE_LOSS: f64 = 20.0;
/// Clicks at which such a button has lost one in 95 of 100 runs.
pub const CLICKS_TO_FIND_LOSSES: usize = 60;

/// How to click so that a lost click shows.
pub const STEADY_BEAT: &str =
    "Click in a steady beat, one or two clicks a second, like a slow clock";

/// The one proof there is, beside every result that cannot tell.
pub const COUNT_ALONG: &str =
    "If you had to click clearly more often than these numbers show, clicks are being lost.";

/// Said wherever a button that registered nothing might be dead.
pub const NOT_READABLE: &str = "a button this program cannot read (DPI buttons, buttons set to a key or macro; on Windows any beyond the fifth)";

/// What the hold times say about a button, most serious first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HoldKind {
    /// Presses too short for a finger, beside another press of the button.
    ShortBeside,
    /// The same with nothing else near them.
    ShortAlone,
    /// Two or more holds far longer than the button's quick clicks, and set
    /// apart from them or longer than an uneven hand gets: the switch may be
    /// releasing late.
    Late,
    /// The button's clicks are all long and another button's are not: a
    /// switch that releases late every time, or a finger that is slower on
    /// this button. The two cannot be told apart.
    LongerThanOther,
    /// Several clicks past `Config::sticky_threshold_ms`, but not far from
    /// the button's other clicks, or with every length in between: that is how
    /// long this person holds it.
    LongClicks,
    /// One long hold: usually the hand.
    OneLong,
}

impl HoldKind {
    pub fn title(self) -> &'static str {
        match self {
            HoldKind::ShortBeside => "Extremely short presses",
            HoldKind::ShortAlone => "Clicks that arrived all at once",
            HoldKind::Late => "Slow or sticky releases",
            HoldKind::LongerThanOther => "One button held longer than the other",
            HoldKind::LongClicks => "Long clicks",
            HoldKind::OneLong => "One long click",
        }
    }

    /// Whether it points at the mouse (the others describe the hand, or
    /// cannot tell).
    pub fn is_problem(self) -> bool {
        self <= HoldKind::Late
    }
}

/// A conclusion about hold times, with the sentences that say it.
#[derive(Debug, Clone, PartialEq)]
pub struct HoldNote {
    pub kind: HoldKind,
    pub text: String,
}

/// One press of a button (times in seconds).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Press {
    down: f64,
    /// `None` while the button is down, and when the release was not seen.
    up: Option<f64>,
    /// Another press or lost input followed without a release.
    unfinished: bool,
    /// Not comparable with the press before it (the first one, or input was
    /// lost in between).
    fresh: bool,
}

impl Press {
    fn hold_ms(&self) -> Option<f64> {
        self.up.map(|up| (up - self.down) * 1000.0)
    }

    fn is_open(&self) -> bool {
        self.up.is_none() && !self.unfinished
    }
}

/// Everything one button did.
#[derive(Debug, Clone, PartialEq)]
struct ButtonLog {
    button: MouseButton,
    presses: Vec<Press>,
    /// Input was lost since the last press.
    after_gap: bool,
}

/// Two presses of one button in a row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PressPair {
    pub button: MouseButton,
    /// When the second press came (s).
    pub t: f64,
    /// Time since the previous press (ms).
    pub interval_ms: f64,
    /// Time since the previous release (ms), when it was seen.
    pub release_gap_ms: Option<f64>,
    /// The second press was a bounce: it split a click in two.
    pub bounce: bool,
}

/// What the beat of a button's clicks says about lost ones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum RhythmVerdict {
    /// Too few clicks in a row to know the beat.
    #[default]
    TooFewClicks,
    /// The beat is so uneven that a double gap could be the hand's own.
    Uneven,
    /// Clicked in groups (four clicks, a pause, four clicks): the pause
    /// between them looks like a lost click.
    InGroups,
    /// Pauses of all lengths: the hand waited now and then.
    Paused,
    /// A steady beat without a gap a lost click would leave.
    NoneMissing,
    /// A steady beat with gaps as long as two or three beats
    /// ([`Rhythm::missing_after`]). The hand may have skipped a beat.
    MaybeMissing,
}

/// The beat of one button's clicks (see [`ClickLog::rhythm`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Rhythm {
    pub verdict: RhythmVerdict,
    /// The usual time from click to click (ms).
    pub beat_ms: Option<f64>,
    /// How far the clicks are off the beat on average, as a percentage of it.
    pub uneven_percent: Option<f64>,
    /// Ordinary beats: a click lost there would have shown.
    pub beats: usize,
    /// The clicks (the first is 1) after which one seems to be missing. Empty
    /// unless `verdict` is `MaybeMissing`.
    pub missing_after: Vec<usize>,
    /// How many clicks those gaps make: one of three beats is two clicks.
    pub missing_clicks: usize,
    /// Pauses taken for the hand's.
    pub pauses: usize,
    /// Clicks in each group, when they came in groups.
    pub group_size: Option<usize>,
}

/// "7", "7 and 15", "7, 15 and 31"; past the sixth only how many more.
fn click_numbers(clicks: &[usize]) -> String {
    const SHOWN: usize = 6;
    let mut parts: Vec<String> = clicks.iter().take(SHOWN).map(usize::to_string).collect();
    if clicks.len() > SHOWN {
        parts.push(format!("{} more", clicks.len() - SHOWN));
    }
    match parts.split_last() {
        Some((last, before)) if !before.is_empty() => {
            format!("{} and {}", before.join(", "), last)
        }
        _ => parts.concat(),
    }
}

impl Rhythm {
    /// Whether the beat was even enough for a result either way.
    pub fn is_decided(&self) -> bool {
        matches!(
            self.verdict,
            RhythmVerdict::NoneMissing | RhythmVerdict::MaybeMissing
        )
    }

    /// In how many of 100 runs like this one a button that loses 1 click in
    /// 20 would have lost at least one: what a clean result is worth.
    pub fn sure_percent(&self) -> f64 {
        sure_percent(self.beats)
    }

    /// The clicks beside the gaps: "click 7 and 15".
    pub fn missing_places(&self) -> String {
        click_numbers(&self.missing_after)
    }

    /// The result in one line, for headings and exports.
    pub fn summary(&self) -> String {
        match self.verdict {
            RhythmVerdict::NoneMissing => "None seen (no gap in the beat)".to_string(),
            RhythmVerdict::MaybeMissing => format!(
                "{} click{} may be missing, after click {}",
                self.missing_clicks,
                if self.missing_clicks == 1 { "" } else { "s" },
                self.missing_places()
            ),
            _ => format!("Cannot tell: {}", self.why_unknown()),
        }
    }

    /// Why the beat says nothing. Empty when it does.
    pub fn why_unknown(&self) -> &'static str {
        match self.verdict {
            RhythmVerdict::TooFewClicks => "too few clicks in a row",
            RhythmVerdict::Uneven => "the clicks came too unevenly",
            RhythmVerdict::InGroups => "the clicks came in groups",
            RhythmVerdict::Paused => "too many pauses between the clicks",
            RhythmVerdict::NoneMissing | RhythmVerdict::MaybeMissing => "",
        }
    }

    /// What the result means and what to do next, for the page or test where
    /// one button is clicked many times.
    pub fn explanation(&self) -> String {
        match self.verdict {
            RhythmVerdict::TooFewClicks => format!(
                "{}, at least 10 times without a pause. A click that gets lost then leaves a gap.",
                STEADY_BEAT
            ),
            RhythmVerdict::Uneven => format!(
                "Your clicks came too unevenly to notice a missing one{}. {}.",
                self.uneven_percent
                    .filter(|&percent| percent > MAX_UNEVEN * 100.0)
                    .map(|percent| format!(
                        " ({:.0}% off the beat on average, {:.0}% at most)",
                        percent,
                        MAX_UNEVEN * 100.0
                    ))
                    .unwrap_or_default(),
                STEADY_BEAT
            ),
            RhythmVerdict::InGroups => format!(
                "You clicked in groups{}, and the pause between two groups looks like a lost click. Go on clicking without a pause.",
                self.group_size
                    .map(|n| format!(" of about {}", n))
                    .unwrap_or_default()
            ),
            RhythmVerdict::Paused => format!(
                "You paused {} times, for different lengths of time, so a lost click would not stand out. {}, without a pause.",
                self.pauses, STEADY_BEAT
            ),
            RhythmVerdict::NoneMissing => {
                let sure = self.sure_percent().round();
                let sure_at_last = sure_percent(CLICKS_TO_FIND_LOSSES).round();
                let mut text = format!(
                    "A button that loses 1 click in {:.0} would have lost at least one by now in {:.0}% of runs",
                    RARE_LOSS, sure
                );
                text += &if sure < sure_at_last {
                    format!(
                        "; after {} clicks that is {:.0}%, so click on to be surer.",
                        CLICKS_TO_FIND_LOSSES, sure_at_last
                    )
                } else {
                    ". One that loses fewer takes more clicks to show.".to_string()
                };
                if self.pauses > 0 {
                    text += &format!(" {} longer pause(s) were taken for yours.", self.pauses);
                }
                text
            }
            RhythmVerdict::MaybeMissing => format!(
                "{} there is as long as {} of your beats ({:.0} ms each), as if a click in between never arrived. You may also have skipped a beat. To be sure, count along while you click, for example to 50: if the counter shows fewer, clicks are being lost.",
                if self.missing_after.len() == 1 {
                    "The gap"
                } else {
                    "Every gap"
                },
                if self.missing_after.len() == self.missing_clicks {
                    "two"
                } else {
                    "two or three"
                },
                self.beat_ms.unwrap_or(0.0)
            ),
        }
    }
}

/// See [`Rhythm::sure_percent`].
fn sure_percent(beats: usize) -> f64 {
    (1.0 - (1.0 - 1.0 / RARE_LOSS).powf(beats as f64)) * 100.0
}

/// A click as the rhythm check sees it.
struct Beat {
    down: f64,
    /// How long it was held (ms), `None` when its release was not seen.
    hold_ms: Option<f64>,
    /// Not comparable with the click before it.
    fresh: bool,
    /// It was held back by the link and came in with the ones after it.
    held_back: bool,
    /// Its number in [`ClickLog::counts`], from 1.
    number: usize,
}

/// The time from one click to the next, and what it is in beats.
struct BeatGap {
    /// The click before it (index).
    click: usize,
    ms: f64,
    beat_ms: f64,
    /// The first or last of its run: people start slowly, and add a click at
    /// the end when the counter shows one too few.
    edge: bool,
}

impl BeatGap {
    fn beats(&self) -> f64 {
        self.ms / self.beat_ms
    }
}

/// The beat among these gaps (ms), which must not be empty.
fn beat_of(mut gaps: Vec<f64>) -> f64 {
    gaps.sort_by(f64::total_cmp);
    let seed = gaps[((gaps.len() - 1) as f64 * BEAT_SEED) as usize];
    gaps.retain(|gap| NEAR_SEED.contains(&(gap / seed)));
    let n = gaps.len();
    (gaps[(n - 1) / 2] + gaps[n / 2]) / 2.0
}

/// How far the gaps are off a whole number of beats on average (as
/// `MAX_UNEVEN`, longer ones allowed more). In no beat at all, short gaps can
/// pass for the beat and long ones for missing clicks, but then there are some
/// of every length in between.
fn off_whole_beats(gaps: &[BeatGap]) -> f64 {
    let off: Vec<f64> = gaps
        .iter()
        .map(|gap| (gap.beats(), gap.beats().round().max(1.0)))
        .filter(|&(_, whole)| whole <= (MAX_LOST_IN_A_ROW + 1) as f64)
        .map(|(beats, whole)| (beats - whole).powi(2) / whole)
        .collect();
    (off.iter().sum::<f64>() / off.len().max(1) as f64).sqrt()
}

/// The clicks in each group, when the runs between the pauses are all about
/// as long as each other.
fn group_size(runs: &[usize]) -> Option<usize> {
    // The last run is as long as the user went on
    let (&last, runs) = runs.split_last()?;
    let limit = *EVEN_RUNS.get(runs.len().checked_sub(2)?.min(2))?;
    let mean = runs.iter().sum::<usize>() as f64 / runs.len() as f64;
    let variance = runs.iter().map(|&n| (n as f64 - mean).powi(2)).sum::<f64>() / runs.len() as f64;
    let limit = if mean > LONG_RUN { limit / 2.0 } else { limit };
    let longest = runs.iter().copied().max()?;
    (variance.sqrt() <= limit * mean && last <= longest + 1).then_some(mean.round() as usize)
}

/// Milliseconds rounded to 0.1, as exported.
fn tenths(ms: f64) -> f64 {
    (ms * 10.0).round() / 10.0
}

/// How often a button was clicked and how often its switch bounced.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClickCounts {
    /// Finished clicks, a click split by bounces counted once.
    pub clicks: usize,
    /// Extra presses made by bounces.
    pub bounces: usize,
    /// Clicks that bounced at least once.
    pub bounced: usize,
}

impl ClickCounts {
    /// Share of the clicks that bounced.
    pub fn bounced_percent(self) -> f64 {
        if self.clicks == 0 {
            0.0
        } else {
            (self.bounced as f64 / self.clicks as f64 * 100.0).min(100.0)
        }
    }
}

/// `q` = 0 the smallest value, 1 the largest.
fn quantile(mut values: Vec<f64>, q: f64) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let last = values.len().checked_sub(1)?;
    values.get((last as f64 * q).round() as usize).copied()
}

/// The middle value of hold times, `None` without any.
pub fn typical_ms(holds_ms: &[f64]) -> Option<f64> {
    quantile(holds_ms.to_vec(), 0.5)
}

/// "left 3, right 2" for the buttons with a count above 0.
pub fn by_button(counts: impl IntoIterator<Item = (MouseButton, usize)>) -> String {
    counts
        .into_iter()
        .filter(|&(_, n)| n > 0)
        .map(|(b, n)| format!("{} {}", b.name(), n))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Presses and releases of every button of one mouse.
#[derive(Debug, Clone)]
pub struct ClickLog {
    bounce_threshold_ms: f64,
    bounce_gap_ms: f64,
    /// Whether the times are precise enough to tell a bounce from a click.
    timed: bool,
    /// In the order the buttons were first pressed.
    buttons: Vec<ButtonLog>,
    last_edge: Option<f64>,
}

impl ClickLog {
    /// Uses the bounce limits of `cfg`, and `Config::timing_reliable`:
    /// without precise times nothing is taken for a bounce.
    pub fn new(cfg: &Config) -> Self {
        Self {
            bounce_threshold_ms: cfg.bounce_threshold_ms,
            bounce_gap_ms: cfg.bounce_gap_ms,
            timed: cfg.timing_reliable,
            buttons: Vec::new(),
            last_edge: None,
        }
    }

    /// Change the press-to-press limit (ms); clicks already seen are judged
    /// with it too.
    pub fn set_bounce_threshold_ms(&mut self, ms: f64) {
        self.bounce_threshold_ms = ms;
    }

    /// Whether times are precise enough to judge bounces.
    pub fn is_timed(&self) -> bool {
        self.timed
    }

    pub fn is_empty(&self) -> bool {
        self.buttons.is_empty()
    }

    pub fn press(&mut self, t: f64, button: MouseButton) {
        self.last_edge = Some(t);
        let i = match self.buttons.iter().position(|b| b.button == button) {
            Some(i) => i,
            None => {
                self.buttons.push(ButtonLog {
                    button,
                    presses: Vec::new(),
                    after_gap: true,
                });
                self.buttons.len() - 1
            }
        };
        let log = &mut self.buttons[i];
        // A press cannot follow a press: the release between was not seen
        if let Some(last) = log.presses.last_mut().filter(|p| p.is_open()) {
            last.unfinished = true;
        }
        log.presses.push(Press {
            down: t,
            up: None,
            unfinished: false,
            fresh: std::mem::take(&mut log.after_gap),
        });
    }

    /// Returns how long the button was held (ms), or `None` for a release
    /// whose press was not seen, which is ignored.
    pub fn release(&mut self, t: f64, button: MouseButton) -> Option<f64> {
        let log = self.buttons.iter_mut().find(|b| b.button == button)?;
        let press = log.presses.last_mut().filter(|p| p.is_open())?;
        press.up = Some(t.max(press.down));
        self.last_edge = Some(t);
        press.hold_ms()
    }

    /// Reports were lost: nothing is compared across the gap. A press still
    /// waiting for its release stays a click of unknown length, and a
    /// release restored after the gap (it carries the time of the drop, not
    /// its own) is ignored.
    pub fn input_gap(&mut self) {
        for log in &mut self.buttons {
            log.after_gap = true;
            if let Some(last) = log.presses.last_mut().filter(|p| p.is_open()) {
                last.unfinished = true;
            }
        }
    }

    /// A click was made that this log does not hold (outside a page's test
    /// area): the clicks around it are not one after the other.
    pub fn ignored_press(&mut self) {
        for log in &mut self.buttons {
            log.after_gap = true;
        }
    }

    /// The buttons that were pressed, in the order they first were.
    pub fn buttons(&self) -> impl Iterator<Item = MouseButton> + '_ {
        self.buttons.iter().map(|b| b.button)
    }

    fn log(&self, button: MouseButton) -> Option<&ButtonLog> {
        self.buttons.iter().find(|b| b.button == button)
    }

    /// Every press of every button, bounces and unfinished ones included.
    pub fn presses(&self) -> usize {
        self.buttons.iter().map(|b| b.presses.len()).sum()
    }

    /// The last press of any button.
    pub fn last_press(&self) -> Option<(f64, MouseButton)> {
        self.buttons
            .iter()
            .filter_map(|b| b.presses.last().map(|p| (p.down, b.button)))
            .max_by(|a, b| a.0.total_cmp(&b.0))
    }

    /// Time of the last press or release of any button.
    pub fn last_edge(&self) -> Option<f64> {
        self.last_edge
    }

    /// The buttons that are down, with the time since when.
    pub fn held(&self) -> Vec<(MouseButton, f64)> {
        self.buttons
            .iter()
            .filter_map(|b| {
                let last = b.presses.last().filter(|p| p.is_open())?;
                Some((b.button, last.down))
            })
            .collect()
    }

    /// The presses of `log` that split a click. A press still down is judged
    /// once it is released.
    fn bounces_in(&self, log: &ButtonLog) -> Vec<bool> {
        let presses = &log.presses;
        let mut bounces = vec![false; presses.len()];
        if !self.timed {
            return bounces;
        }
        // Presses right after another one, with how long that one lasted at
        // most (without a release it ended before the next began)
        let close: Vec<(usize, f64)> = (1..presses.len())
            .filter(|&i| !presses[i].fresh)
            .filter_map(|i| {
                let (before, press) = (&presses[i - 1], &presses[i]);
                let interval_ms = (press.down - before.down) * 1000.0;
                let near_release = before
                    .up
                    .is_some_and(|up| (press.down - up) * 1000.0 < self.bounce_gap_ms);
                (interval_ms < self.bounce_threshold_ms || near_release)
                    .then(|| (i, before.hold_ms().unwrap_or(interval_ms)))
            })
            .collect();
        if close.is_empty() {
            return bounces;
        }
        let mut free = vec![true; presses.len()];
        for &(i, _) in &close {
            free[i - 1] = false;
            free[i] = false;
        }
        let free_holds: Vec<f64> = presses
            .iter()
            .zip(free)
            .filter(|&(_, free)| free)
            .filter_map(|(p, _)| p.hold_ms())
            .collect();
        let usual = if free_holds.len() >= MIN_FREE_HOLDS {
            quantile(free_holds, 0.5)
        } else {
            quantile(presses.iter().filter_map(Press::hold_ms).collect(), 0.75)
        };
        let Some(usual) = usual else {
            return bounces;
        };
        for (i, first) in close {
            let shorter = presses[i].hold_ms().map_or(first, |hold| hold.min(first));
            bounces[i] = shorter < PIECE_OF_HOLD * usual;
        }
        bounces
    }

    /// Every two presses in a row of the same button, oldest first.
    pub fn pairs(&self) -> Vec<PressPair> {
        let mut pairs = Vec::new();
        for log in &self.buttons {
            let bounces = self.bounces_in(log);
            for (pair, &bounce) in log.presses.windows(2).zip(bounces.iter().skip(1)) {
                if pair[1].fresh {
                    continue;
                }
                pairs.push(PressPair {
                    button: log.button,
                    t: pair[1].down,
                    interval_ms: (pair[1].down - pair[0].down) * 1000.0,
                    release_gap_ms: pair[0].up.map(|up| (pair[1].down - up) * 1000.0),
                    bounce,
                });
            }
        }
        pairs.sort_by(|a, b| a.t.total_cmp(&b.t));
        pairs
    }

    /// The clicks of a button as (first press, last release): one split by
    /// bounces is one click.
    fn clicks_in(&self, log: &ButtonLog) -> Vec<(f64, Option<f64>)> {
        let mut clicks: Vec<(f64, Option<f64>)> = Vec::new();
        for (press, bounce) in log.presses.iter().zip(self.bounces_in(log)) {
            match clicks.last_mut() {
                Some(click) if bounce => click.1 = press.up,
                _ => clicks.push((press.down, press.up)),
            }
        }
        clicks
    }

    /// Clicks, bounces and clicks that bounced of one button. A click still
    /// under way is not counted.
    pub fn counts(&self, button: MouseButton) -> ClickCounts {
        let Some(log) = self.log(button) else {
            return ClickCounts::default();
        };
        let bounces = self.bounces_in(log);
        let extra = bounces.iter().filter(|&&b| b).count();
        let open = usize::from(log.presses.last().is_some_and(Press::is_open));
        ClickCounts {
            clicks: (log.presses.len() - extra).saturating_sub(open),
            bounces: extra,
            // The first bounce of each click
            bounced: bounces.windows(2).filter(|w| w[1] && !w[0]).count(),
        }
    }

    /// Clicks of a button, not counting the presses that were bounces.
    pub fn clicks(&self, button: MouseButton) -> usize {
        self.counts(button).clicks
    }

    /// Clicks of every button pressed (see [`by_button`]).
    pub fn clicks_by_button(&self) -> Vec<(MouseButton, usize)> {
        self.buttons().map(|b| (b, self.clicks(b))).collect()
    }

    /// Bounces of every button pressed.
    pub fn bounces_by_button(&self) -> Vec<(MouseButton, usize)> {
        self.buttons()
            .map(|b| (b, self.counts(b).bounces))
            .collect()
    }

    pub fn bounces(&self) -> usize {
        self.bounces_by_button().iter().map(|&(_, n)| n).sum()
    }

    /// "left 4 (20% of 20 clicks), right 1 (10% of 10 clicks)" for the
    /// buttons that bounced.
    pub fn bounce_summary(&self) -> String {
        self.buttons()
            .map(|b| (b, self.counts(b)))
            .filter(|(_, counts)| counts.bounces > 0)
            .map(|(b, counts)| {
                format!(
                    "{} {} ({:.0}% of {} clicks)",
                    b.name(),
                    counts.bounces,
                    counts.bounced_percent(),
                    counts.clicks
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Hold times (ms) of a button's clicks, from the first press to the
    /// last release of a click that bounces split.
    pub fn holds_ms(&self, button: MouseButton) -> Vec<f64> {
        self.log(button)
            .map(|log| self.clicks_in(log))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(down, up)| up.map(|up| (up - down) * 1000.0))
            .collect()
    }

    /// The clicks of a button for the rhythm check. Presses that split a click
    /// are part of it.
    fn beats_of(&self, log: &ButtonLog) -> Vec<Beat> {
        let typical = typical_ms(&self.holds_ms(log.button)).unwrap_or(0.0);
        let mut beats: Vec<Beat> = Vec::new();
        let mut number = 0;
        for (i, (press, bounce)) in log.presses.iter().zip(self.bounces_in(log)).enumerate() {
            number += usize::from(!bounce);
            // Frame times cannot tell a bounce, but no beat is this quick
            let company = !self.timed
                && !press.fresh
                && i.checked_sub(1).is_some_and(|before| {
                    (press.down - log.presses[before].down) * 1000.0 < COMPANY_MS
                });
            match beats.last_mut() {
                Some(beat) if bounce || company => {
                    beat.hold_ms = press.up.map(|up| (up - beat.down) * 1000.0);
                    beat.held_back |= company;
                    beat.number = number;
                }
                _ => beats.push(Beat {
                    down: press.down,
                    hold_ms: press.hold_ms(),
                    fresh: press.fresh,
                    held_back: self.timed
                        && press.hold_ms().is_some_and(|ms| ms < HELD_BACK * typical),
                    number,
                }),
            }
        }
        beats
    }

    /// Whether another button was pressed between two moments.
    fn other_press_between(&self, button: MouseButton, from: f64, to: f64) -> bool {
        self.buttons.iter().filter(|b| b.button != button).any(|b| {
            let next = b.presses.partition_point(|p| p.down <= from);
            b.presses.get(next).is_some_and(|p| p.down < to)
        })
    }

    /// The gaps between a button's clicks, each with the beat around it.
    /// Nothing is compared across lost reports or a click of another button.
    fn gaps_of(&self, button: MouseButton, beats: &[Beat]) -> Vec<BeatGap> {
        let typical = typical_ms(&self.holds_ms(button)).unwrap_or(0.0);
        // Runs of (click before the gap, its length in ms)
        let mut runs: Vec<Vec<(usize, f64)>> = vec![Vec::new()];
        for (i, pair) in beats.windows(2).enumerate() {
            let hold = pair[0].hold_ms.filter(|_| {
                !pair[1].fresh && !self.other_press_between(button, pair[0].down, pair[1].down)
            });
            match (hold, runs.last_mut()) {
                (Some(hold), Some(run)) => {
                    let held_longer = if hold > HELD_LONG * typical {
                        hold - typical
                    } else {
                        0.0
                    };
                    run.push((i, (pair[1].down - pair[0].down) * 1000.0 - held_longer));
                }
                _ => runs.push(Vec::new()),
            }
        }
        let mut gaps = Vec::new();
        for run in runs.iter().filter(|run| run.len() > MIN_BEAT_NEIGHBOURS) {
            for (j, &(click, ms)) in run.iter().enumerate() {
                let from = j.saturating_sub(BEAT_NEIGHBOURS);
                let around = run[from..run.len().min(j + 1 + BEAT_NEIGHBOURS)]
                    .iter()
                    .filter(|&&(other, _)| other != click)
                    .map(|&(_, ms)| ms)
                    .collect();
                gaps.push(BeatGap {
                    click,
                    ms,
                    beat_ms: beat_of(around),
                    edge: j == 0 || j + 1 == run.len(),
                });
            }
        }
        gaps
    }

    /// Looks for lost clicks in the beat of a button's clicks.
    ///
    /// Somebody who clicks steadily keeps the beat when a click gets lost, so
    /// the gap there is two beats long (three when two are lost in a row). A
    /// hand that hesitates waits any length of time: pauses that fit no whole
    /// number of beats speak for the hand, and when they are as many as the
    /// others nothing is concluded. A click held back by a stalled link also
    /// leaves a gap, but then the next click comes right behind it: none is
    /// missing.
    ///
    /// Frame times (steps of about 16 ms, [`Self::is_timed`] false) are good
    /// enough: they only make beats under 200 ms a little less even.
    pub fn rhythm(&self, button: MouseButton) -> Rhythm {
        let mut rhythm = Rhythm::default();
        let Some(log) = self.log(button) else {
            return rhythm;
        };
        let clicks = self.beats_of(log);
        let gaps = self.gaps_of(button, &clicks);
        let off_beat: Vec<f64> = gaps
            .iter()
            .map(BeatGap::beats)
            .filter(|beats| (HURRIED_BEATS..PAUSE_BEATS).contains(beats))
            .map(|beats| (beats - 1.0).powi(2))
            .collect();
        rhythm.beats = off_beat.len();
        if rhythm.beats < MIN_BEATS {
            return rhythm;
        }
        let uneven = (off_beat.iter().sum::<f64>() / off_beat.len() as f64).sqrt();
        rhythm.uneven_percent = Some(tenths(uneven * 100.0));
        rhythm.beat_ms = quantile(gaps.iter().map(|g| g.beat_ms).collect(), 0.5).map(tenths);

        let hurried = |gap: &BeatGap| gap.beats() < HURRIED_BEATS;
        // Clicks between the pauses, and the pauses as (click, lost clicks)
        let mut runs = vec![1];
        let mut whole: Vec<(usize, usize)> = Vec::new();
        for (i, gap) in gaps.iter().enumerate() {
            if gap.beats() < PAUSE_BEATS {
                if let Some(run) = runs.last_mut() {
                    *run += 1;
                }
                continue;
            }
            runs.push(1);
            // The next click came right behind the late one
            let caught_up = clicks[gap.click + 1].held_back
                || gaps
                    .get(i + 1)
                    .is_some_and(|next| next.click == gap.click + 1 && hurried(next));
            if gap.edge || caught_up {
                continue;
            }
            let beats = gap.beats().round();
            let (least, most) = WHOLE_BEATS_RANGE;
            let slack = (WHOLE_BEATS * uneven * beats.sqrt()).clamp(least, most);
            let lost = beats as usize - 1;
            if lost <= MAX_LOST_IN_A_ROW && (gap.beats() - beats).abs() <= slack {
                whole.push((clicks[gap.click].number, lost));
            } else {
                rhythm.pauses += 1;
            }
        }
        // A gap of three beats alone is more likely the hand, and so is a
        // single one right in the middle ("ten, and another ten")
        let in_the_middle = matches!(runs[..], [first, second] if first == second);
        if in_the_middle || !whole.iter().any(|&(_, lost)| lost == 1) {
            rhythm.pauses += whole.len();
            whole.clear();
        }

        let too_many_hurried =
            gaps.iter().filter(|g| hurried(g)).count() * GAPS_PER_HURRIED > gaps.len();
        rhythm.group_size = group_size(&runs);
        rhythm.verdict = if uneven > MAX_UNEVEN || too_many_hurried {
            rhythm.group_size = None;
            RhythmVerdict::Uneven
        } else if rhythm.group_size.is_some() {
            RhythmVerdict::InGroups
        } else if whole.is_empty() {
            if rhythm.pauses * GAPS_PER_PAUSE > gaps.len() {
                RhythmVerdict::Paused
            } else {
                RhythmVerdict::NoneMissing
            }
        } else if rhythm.pauses >= whole.len() || off_whole_beats(&gaps) > MAX_UNEVEN {
            rhythm.pauses += whole.len();
            RhythmVerdict::Paused
        } else {
            rhythm.missing_after = whole.iter().map(|&(click, _)| click).collect();
            rhythm.missing_clicks = whole.iter().map(|&(_, lost)| lost).sum();
            RhythmVerdict::MaybeMissing
        };
        rhythm
    }

    /// The times between a button's clicks (ms, rounded to 0.1), a click split
    /// by bounces counted once: the first is from click 1 to click 2. `None`
    /// where something in between was not recorded.
    pub fn intervals_ms(&self, button: MouseButton) -> Vec<Option<f64>> {
        let Some(log) = self.log(button) else {
            return Vec::new();
        };
        let mut clicks: Vec<&Press> = Vec::new();
        for (press, bounce) in log.presses.iter().zip(self.bounces_in(log)) {
            if !bounce {
                clicks.push(press);
            }
        }
        clicks
            .windows(2)
            .map(|pair| (!pair[1].fresh).then(|| tenths((pair[1].down - pair[0].down) * 1000.0)))
            .collect()
    }

    /// Clicks of a button that began in the second before `now`.
    pub fn clicks_in_last_second(&self, button: MouseButton, now: f64) -> usize {
        let Some(log) = self.log(button) else {
            return 0;
        };
        self.clicks_in(log)
            .iter()
            .filter(|(down, _)| (0.0..1.0).contains(&(now - down)))
            .count()
    }

    /// Clicks per second of a button: the most in any one second, and the
    /// average from the first click to the last (`None` with fewer than two).
    pub fn click_rates(&self, button: MouseButton) -> Option<(f64, f64)> {
        let clicks = self.clicks_in(self.log(button)?);
        let (first, last) = (clicks.first()?.0, clicks.last()?.0);
        if clicks.len() < 2 || last <= first {
            return None;
        }
        let mut best = 0;
        let mut start = 0;
        for (end, (t, _)) in clicks.iter().enumerate() {
            while t - clicks[start].0 > 1.0 - 1e-6 {
                start += 1;
            }
            best = best.max(end + 1 - start);
        }
        Some((best as f64, (clicks.len() - 1) as f64 / (last - first)))
    }

    /// Presses of a button that lasted under `limit_ms`, too short for a
    /// finger: `(beside another press of the button, standing alone)`. None
    /// without precise times.
    pub fn short_presses(&self, button: MouseButton, limit_ms: f64) -> (usize, usize) {
        let presses = match self.log(button) {
            Some(log) if self.timed => &log.presses,
            _ => return (0, 0),
        };
        let near = |a: f64, b: f64| (b - a) * 1000.0 < COMPANY_MS;
        let mut found = (0, 0);
        for (i, press) in presses.iter().enumerate() {
            let Some(up) = press
                .up
                .filter(|_| press.hold_ms().is_some_and(|h| h < limit_ms))
            else {
                continue;
            };
            let before = i.checked_sub(1).map(|j| presses[j]);
            if before.is_some_and(|p| near(p.up.unwrap_or(p.down), press.down))
                || presses.get(i + 1).is_some_and(|p| near(up, p.down))
            {
                found.0 += 1;
            } else {
                found.1 += 1;
            }
        }
        found
    }

    /// What one button's hold times say beyond normal clicks, with the part
    /// of the sentence about it.
    fn judge_holds(&self, button: MouseButton, cfg: &Config) -> Option<(HoldKind, String)> {
        let holds = self.holds_ms(button);
        let limit = cfg.sticky_threshold_ms;
        let quick = quantile(holds.clone(), 0.25)?;
        let typical = typical_ms(&holds)?;
        let longest = holds.iter().copied().fold(0.0, f64::max);
        let over = |ms: f64| holds.iter().filter(|&&h| h > ms).count();
        let name = button.name();

        let mut sorted = holds.clone();
        sorted.sort_by(f64::total_cmp);
        let late = over(limit.max(LATE_FACTOR * quick));
        let first_late = sorted.len() - late;
        // From the hold at `i` to the first one beyond its step
        let step = |i: usize| {
            let beyond = sorted.partition_point(|&h| h < LATE_STEP * sorted[i]);
            let strays = beyond.saturating_sub(i + 1);
            sorted[i] >= ORDINARY_HOLD * quick
                && beyond <= first_late
                && strays * BEYOND_PER_STRAY <= sorted.len() - beyond
        };
        let far = over(limit.max(FAR_FACTOR * quick));
        if late >= 2 && (far >= 2 || (0..first_late).any(step)) {
            let text = format!(
                "{} {} of {} (longest {:.0} ms)",
                name,
                late,
                holds.len(),
                longest
            );
            return Some((HoldKind::Late, text));
        }
        let long = over(limit);
        if long < 2 {
            return (long == 1).then(|| (HoldKind::OneLong, format!("{} {:.0} ms", name, longest)));
        }
        let quickest_other = self
            .buttons()
            .filter(|&b| b != button)
            .map(|b| (b, self.holds_ms(b)))
            .filter(|(_, other)| other.len() >= MIN_COMPARED && holds.len() >= MIN_COMPARED)
            .filter_map(|(b, other)| typical_ms(&other).map(|ms| (b, ms)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((other, other_ms)) = quickest_other {
            if typical > limit && typical >= OUT_OF_LINE * other_ms {
                let text = format!(
                    "The {} button's clicks typically lasted {:.0} ms, the {} button's {:.0} ms. If you did not hold the {} button longer, its switch releases late every time.",
                    name, typical, other.name(), other_ms, name
                );
                return Some((HoldKind::LongerThanOther, text));
            }
        }
        let text = format!(
            "{} {} of {} (typically {:.0} ms)",
            name,
            long,
            holds.len(),
            typical
        );
        Some((HoldKind::LongClicks, text))
    }

    /// What the hold times of `buttons` say, most serious first. Empty when
    /// every click was a normal one.
    pub fn hold_notes(&self, buttons: &[MouseButton], cfg: &Config) -> Vec<HoldNote> {
        let mut found: Vec<(HoldKind, String)> = Vec::new();
        for &button in buttons {
            let (beside, alone) = self.short_presses(button, cfg.micro_press_ms);
            for (kind, n) in [
                (HoldKind::ShortBeside, beside),
                (HoldKind::ShortAlone, alone),
            ] {
                if n > 0 {
                    found.push((kind, format!("{} {}", button.name(), n)));
                }
            }
            found.extend(self.judge_holds(button, cfg));
        }
        found.sort_by_key(|&(kind, _)| kind);
        let (micro, limit) = (cfg.micro_press_ms, cfg.sticky_threshold_ms);
        found
            .chunk_by(|a, b| a.0 == b.0)
            .map(|same| {
                let kind = same[0].0;
                let parts: Vec<&str> = same.iter().map(|(_, part)| part.as_str()).collect();
                let which = parts.join(if kind == HoldKind::LongerThanOther {
                    " "
                } else {
                    ", "
                });
                let text = match kind {
                    HoldKind::ShortBeside => format!(
                        "Presses under {:.0} ms, which a finger cannot do, right beside another press of the same button: {}. This points to contact bounce inside the switch.",
                        micro, which
                    ),
                    HoldKind::ShortAlone => format!(
                        "Clicks whose press and release came less than {:.0} ms apart, faster than a finger, with no other press of the button near them: {}. A wireless link that stalls for a moment does this, and so does a worn contact that barely touches. Run the test again with the mouse charged and close to its receiver; if it stays, or the mouse has a cable, suspect the switch.",
                        micro, which
                    ),
                    HoldKind::Late => format!(
                        "Clicks held longer than {:.0} ms, and far longer than the button's other clicks: {}. If you were not holding the button, the switch is releasing late.",
                        limit, which
                    ),
                    HoldKind::LongerThanOther => format!(
                        "{} A finger that is slower on that button looks the same: run the test again and click both as briefly as you can.",
                        which
                    ),
                    HoldKind::LongClicks => format!(
                        "Clicks held longer than {:.0} ms: {}. They are in line with your other clicks of the button, so this is most likely how you click. If you let go at once every time, the switch releases late.",
                        limit, which
                    ),
                    HoldKind::OneLong => format!(
                        "One click of a button was held longer than {:.0} ms: {}. A single long hold is usually the hand, not the switch.",
                        limit, which
                    ),
                };
                HoldNote { kind, text }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MouseButton::{Left, Middle, Right};

    /// Clicks of `button` every `period` ms from `t0` (ms) with these holds.
    fn click(log: &mut ClickLog, button: MouseButton, t0: f64, period: f64, holds: &[f64]) -> f64 {
        for (i, hold) in holds.iter().enumerate() {
            let t = t0 + period * i as f64;
            log.press(t / 1000.0, button);
            log.release((t + hold) / 1000.0, button);
        }
        t0 + period * holds.len() as f64
    }

    fn log() -> ClickLog {
        ClickLog::new(&Config::default())
    }

    fn kinds(log: &ClickLog) -> Vec<HoldKind> {
        let buttons: Vec<MouseButton> = log.buttons().collect();
        log.hold_notes(&buttons, &Config::default())
            .iter()
            .map(|n| n.kind)
            .collect()
    }

    /// Clicks 300 ms apart, held about 90 ms; every `nth` closes again
    /// `gap` ms after its release for `piece` ms.
    fn bouncing(n: usize, nth: usize, gap: f64, piece: f64) -> ClickLog {
        let mut log = log();
        for i in 0..n {
            let t = 300.0 * i as f64;
            let up = t + 80.0 + (i * 7 % 21) as f64;
            click(&mut log, Left, t, 1.0, &[up - t]);
            if i % nth == 0 {
                click(&mut log, Left, up + gap, 1.0, &[piece]);
            }
        }
        log
    }

    #[test]
    fn test_split_clicks_are_bounces_and_counted_once() {
        // Re-closing 8 ms after the release, for 4 ms, on every 5th click
        let l = bouncing(20, 5, 8.0, 4.0);
        let counts = l.counts(Left);
        assert_eq!((counts.clicks, counts.bounces, counts.bounced), (20, 4, 4));
        assert_eq!(counts.bounced_percent(), 20.0);
        assert_eq!(l.bounce_summary(), "left 4 (20% of 20 clicks)");
        assert_eq!(l.presses(), 24);
        // On every click: no untouched click is left to compare with
        let counts = bouncing(20, 1, 8.0, 4.0).counts(Left);
        assert_eq!((counts.clicks, counts.bounces), (20, 20));
        assert_eq!(counts.bounced_percent(), 100.0);

        // Contact lost for 6 ms in the middle of a hold, twice in one click
        let mut l = log();
        let t = click(&mut l, Left, 0.0, 300.0, &[90.0; 8]);
        click(&mut l, Left, t, 36.0, &[30.0, 30.0, 25.0]);
        let counts = l.counts(Left);
        assert_eq!((counts.clicks, counts.bounces, counts.bounced), (9, 2, 1));
        // The click lasted from its first press to its last release
        assert_eq!(l.holds_ms(Left).len(), 9);
        assert!((l.holds_ms(Left)[8] - 97.0).abs() < 1e-6);
    }

    #[test]
    fn test_fast_clicking_with_full_holds_is_not_bounce() {
        // 10 clicks a second, held 82-88 ms: gaps of 12-18 ms, but every
        // press is a whole click
        let holds: Vec<f64> = (0..30).map(|i| 82.0 + (i % 7) as f64).collect();
        let mut l = log();
        click(&mut l, Left, 0.0, 100.0, &holds);
        assert_eq!(l.counts(Left).bounces, 0);
        assert_eq!(l.clicks(Left), 30);
        // Two fingers in turn, 45 ms from press to press
        let mut l = log();
        click(&mut l, Left, 0.0, 45.0, &[30.0; 30]);
        assert_eq!(l.counts(Left).bounces, 0);
    }

    #[test]
    fn test_a_bounce_is_judged_once_its_press_ends() {
        let mut l = log();
        click(&mut l, Left, 0.0, 300.0, &[90.0]);
        l.press(0.098, Left);
        assert_eq!(l.bounces(), 0);
        l.release(0.101, Left);
        assert_eq!(l.bounces(), 1);
        let pair = l.pairs()[0];
        assert!(pair.bounce && pair.button == Left);
        assert!((pair.release_gap_ms.unwrap() - 8.0).abs() < 1e-6);
        assert!((pair.interval_ms - 98.0).abs() < 1e-6);
        // Closing for 2 ms first and then for good: known at once
        let mut l = log();
        click(&mut l, Left, 0.0, 300.0, &[90.0; 3]);
        click(&mut l, Left, 900.0, 300.0, &[2.0]);
        l.press(0.910, Left);
        assert_eq!(l.bounces(), 1);
        // A click still held is not counted yet
        assert_eq!(l.clicks(Left), 3);
        assert_eq!(l.held(), [(Left, 0.910)]);
    }

    #[test]
    fn test_buttons_are_judged_apart() {
        // Left and right together, 5 ms apart; the wheel button bounces
        let mut l = log();
        for i in 0..6 {
            click(&mut l, Left, 400.0 * i as f64, 1.0, &[90.0]);
            click(&mut l, Right, 400.0 * i as f64 + 5.0, 1.0, &[95.0]);
        }
        let t = click(&mut l, Middle, 3000.0, 400.0, &[90.0; 5]);
        click(&mut l, Middle, t - 300.0, 1.0, &[3.5]);
        assert_eq!(by_button(l.bounces_by_button()), "middle 1");
        assert_eq!(by_button(l.clicks_by_button()), "left 6, right 6, middle 5");
        // Times apart by more than either limit say nothing
        let mut l = log();
        click(&mut l, Left, 0.0, 90.0, &[60.0, 5.0, 60.0]);
        assert_eq!(l.bounces(), 0);
    }

    #[test]
    fn test_nothing_is_compared_across_lost_reports() {
        // The release is among the lost reports; the one restored for it
        // carries the time of the drop, 10 ms before the next press
        let mut l = log();
        l.press(0.0, Left);
        l.input_gap();
        assert_eq!(l.release(0.290, Left), None);
        assert!(l.held().is_empty());
        click(&mut l, Left, 300.0, 300.0, &[100.0, 100.0]);
        assert_eq!(l.bounces(), 0);
        assert_eq!(l.pairs().len(), 1);
        assert_eq!(l.clicks(Left), 3);
        assert_eq!(l.holds_ms(Left).len(), 2);
        // A release whose press was never seen is ignored
        assert_eq!(l.release(1.0, Right), None);
        assert_eq!(l.release(1.0, Left), None);
    }

    #[test]
    fn test_frame_timed_clicks_are_only_counted() {
        let mut l = ClickLog::new(&Config {
            timing_reliable: false,
            ..Config::default()
        });
        click(&mut l, Left, 0.0, 16.0, &[0.0; 12]);
        assert_eq!(l.clicks(Left), 12);
        assert_eq!(l.bounces(), 0);
        assert_eq!(l.short_presses(Left, 3.0), (0, 0));
        assert!(kinds(&l).is_empty());
    }

    #[test]
    fn test_late_releases_stand_out_from_the_other_clicks() {
        let mut l = log();
        click(
            &mut l,
            Left,
            0.0,
            700.0,
            &[90.0, 380.0, 110.0, 420.0, 100.0, 95.0],
        );
        assert_eq!(kinds(&l), [HoldKind::Late]);
        let note = &l.hold_notes(&[Left], &Config::default())[0];
        assert!(note.text.contains("left 2 of 6 (longest 420 ms)"));
        // More late releases than normal ones
        let mut l = log();
        let holds: Vec<f64> = (0..20)
            .map(|i| if i % 5 < 3 { 400.0 } else { 100.0 })
            .collect();
        click(&mut l, Left, 0.0, 700.0, &holds);
        assert_eq!(kinds(&l), [HoldKind::Late]);
        // One alone is the hand
        let mut l = log();
        click(&mut l, Left, 0.0, 700.0, &[90.0, 380.0, 110.0, 100.0]);
        assert_eq!(kinds(&l), [HoldKind::OneLong]);
    }

    /// `n` holds spread evenly (on the scale of ratios) from `low` to `high`,
    /// in a mixed order.
    fn spread(n: usize, low: f64, high: f64) -> Vec<f64> {
        (0..n)
            .map(|i| low * (high / low).powf((i * 7 % n) as f64 / (n - 1) as f64))
            .collect()
    }

    #[test]
    fn test_late_releases_are_set_apart_from_an_uneven_hand() {
        // A slow, unsteady hand: 80 to 420 ms with every length in between.
        // The longest are over 2.5 times the quick ones, yet nothing sticks
        let mut l = log();
        click(&mut l, Left, 0.0, 700.0, &spread(23, 80.0, 420.0));
        assert_eq!(kinds(&l), [HoldKind::LongClicks]);
        // The same person's switch sticks: a step between the two groups
        let mut holds = spread(20, 80.0, 180.0);
        holds.extend([460.0, 520.0, 490.0]);
        let mut l = log();
        click(&mut l, Left, 0.0, 700.0, &holds);
        assert_eq!(kinds(&l), [HoldKind::Late]);
        // Delays that vary reach down almost to the ordinary clicks: the step
        // is below the late holds, not right before the first of them
        let mut holds = spread(14, 75.0, 105.0);
        holds.extend([170.0, 205.0, 240.0, 280.0, 330.0, 380.0]);
        let mut l = log();
        click(&mut l, Left, 0.0, 700.0, &holds);
        assert_eq!(kinds(&l), [HoldKind::Late]);
        // One unusual click between the two groups does not close the step
        let mut holds = spread(29, 80.0, 150.0);
        holds.extend(spread(12, 300.0, 470.0));
        holds.push(210.0);
        let mut l = log();
        click(&mut l, Left, 0.0, 700.0, &holds);
        assert_eq!(kinds(&l), [HoldKind::Late]);
        // A step from a bounce's stub to the first real click is none
        let mut holds = spread(22, 80.0, 420.0);
        holds.push(20.0);
        let mut l = log();
        click(&mut l, Left, 0.0, 700.0, &holds);
        assert_eq!(kinds(&l), [HoldKind::LongClicks]);
    }

    #[test]
    fn test_more_clicks_do_not_hide_a_switch_that_sticks() {
        // An ordinary hand; 7 of 20 releases come 50 to 1000 ms late, evenly
        // spread, so with more clicks no gap is left anywhere
        for n in [20, 50, 100] {
            let late = n * 7 / 20;
            let mut holds = spread(n, 70.0, 180.0);
            for (i, hold) in holds[..late].iter_mut().enumerate() {
                *hold += 50.0 + 950.0 * i as f64 / (late - 1) as f64;
            }
            let mut l = log();
            let t = click(&mut l, Left, 0.0, 1500.0, &holds);
            assert_eq!(kinds(&l), [HoldKind::Late], "{} clicks", n);
            // A right button that sticks as badly and was clicked less
            click(&mut l, Right, t, 1500.0, &holds[..n / 2]);
            let note = &l.hold_notes(&[Left, Right], &Config::default())[0];
            assert!(note.text.contains("right "), "{}", note.text);
        }
        // One click far over the others is still the hand
        let mut holds = spread(23, 80.0, 420.0);
        holds.push(900.0);
        let mut l = log();
        click(&mut l, Left, 0.0, 1500.0, &holds);
        assert_eq!(kinds(&l), [HoldKind::LongClicks]);
    }

    #[test]
    fn test_somebody_who_holds_every_click_long_is_no_fault() {
        // 220-360 ms, both buttons alike
        let holds: Vec<f64> = (0..20).map(|i| 220.0 + (i * 37 % 141) as f64).collect();
        let mut l = log();
        let t = click(&mut l, Left, 0.0, 700.0, &holds);
        click(&mut l, Right, t, 700.0, &holds[..10]);
        assert_eq!(kinds(&l), [HoldKind::LongClicks]);
        let note = &l.hold_notes(&[Left, Right], &Config::default())[0];
        assert!(note.text.contains("left ") && note.text.contains("right "));
        assert!(!note.kind.is_problem());

        // Every click of one button long, the other's not: a switch that is
        // late every time, or a slower finger
        let mut l = log();
        let t = click(&mut l, Left, 0.0, 700.0, &[95.0; 20]);
        click(&mut l, Right, t, 700.0, &[390.0, 400.0, 410.0, 405.0]);
        assert_eq!(kinds(&l), [HoldKind::LongerThanOther]);
        assert!(!HoldKind::LongerThanOther.is_problem());
    }

    #[test]
    fn test_very_short_presses_alone_and_in_company() {
        // Clicks held back by a stalled link: press and release together
        let mut l = log();
        click(&mut l, Left, 0.0, 400.0, &[90.0, 0.5, 95.0, 1.0, 90.0]);
        assert_eq!(l.short_presses(Left, 3.0), (0, 2));
        assert_eq!(kinds(&l), [HoldKind::ShortAlone]);
        // Beside another press: the contact
        assert_eq!(bouncing(10, 5, 8.0, 1.0).short_presses(Left, 3.0), (2, 0));
        // Another button's press nearby is no company
        let mut l = log();
        click(&mut l, Left, 0.0, 400.0, &[90.0]);
        click(&mut l, Right, 100.0, 400.0, &[1.0]);
        assert_eq!(l.short_presses(Right, 3.0), (0, 1));
    }

    #[test]
    fn test_click_rates() {
        let mut l = log();
        assert_eq!(l.click_rates(Left), None);
        // 8 a second for 2 s, then one click a second for 4 s
        let t = click(&mut l, Left, 0.0, 125.0, &[60.0; 16]);
        click(&mut l, Left, t, 1000.0, &[60.0; 5]);
        let (best, average) = l.click_rates(Left).unwrap();
        assert_eq!(best, 8.0);
        assert!((average - 20.0 / 6.0).abs() < 1e-9);
        assert_eq!(l.clicks_in_last_second(Left, 1.99), 8);
        assert_eq!(l.clicks_in_last_second(Left, 9.0), 0);
        // One click has no rate
        let mut l = log();
        click(&mut l, Left, 0.0, 1.0, &[60.0]);
        assert_eq!(l.click_rates(Left), None);
    }

    /// A deterministic, slightly uneven hand: click `i` is off the beat by up
    /// to 3% of it.
    fn off_beat(i: usize) -> f64 {
        (i * 37 % 25) as f64 / 400.0 - 0.03
    }

    /// `n` clicks of `button` in a beat of `period` ms from `t0` (ms), the
    /// ones in `lost` (from 0) never arriving. Returns when the next is due.
    fn steady(
        log: &mut ClickLog,
        button: MouseButton,
        t0: f64,
        period: f64,
        n: usize,
        lost: &[usize],
    ) -> f64 {
        for i in (0..n).filter(|i| !lost.contains(i)) {
            let t = t0 + period * (i as f64 + off_beat(i));
            click(log, button, t, 1.0, &[85.0]);
        }
        t0 + period * n as f64
    }

    #[test]
    fn test_a_lost_click_leaves_a_gap_in_the_beat() {
        let mut l = log();
        steady(&mut l, Left, 0.0, 400.0, 20, &[]);
        let r = l.rhythm(Left);
        assert_eq!(r.verdict, RhythmVerdict::NoneMissing);
        assert_eq!((r.beats, r.missing_clicks, r.pauses), (19, 0, 0));
        assert!((r.beat_ms.unwrap() - 400.0).abs() < 15.0, "{r:?}");
        assert!(r.uneven_percent.unwrap() < 8.0, "{r:?}");
        assert_eq!(r.summary(), "None seen (no gap in the beat)");

        // The 8th of 21 never arrives: named by the click before it
        let mut l = log();
        steady(&mut l, Left, 0.0, 400.0, 21, &[7]);
        let r = l.rhythm(Left);
        assert_eq!(r.verdict, RhythmVerdict::MaybeMissing);
        assert_eq!(r.missing_after, [7]);
        assert_eq!(r.summary(), "1 click may be missing, after click 7");
        assert!(r.explanation().contains("skipped a beat"));

        // Three gaps, one of them two clicks long, counted as they arrived
        let mut l = log();
        steady(&mut l, Right, 0.0, 250.0, 40, &[6, 20, 21, 33]);
        let r = l.rhythm(Right);
        assert_eq!(
            (r.missing_after.as_slice(), r.missing_clicks),
            (&[6, 19, 30][..], 4)
        );
        assert_eq!(
            r.summary(),
            "4 clicks may be missing, after click 6, 19 and 30"
        );
        // Another button knows nothing of it
        assert_eq!(l.rhythm(Left), Rhythm::default());
    }

    #[test]
    fn test_a_hand_that_waits_is_not_a_lost_click() {
        // Pauses of any other length are the hand's
        for pause in [1.6, 2.5, 4.0, 8.0] {
            let mut l = log();
            let t = steady(&mut l, Left, 0.0, 400.0, 8, &[]);
            steady(&mut l, Left, t + 400.0 * (pause - 1.0), 400.0, 13, &[]);
            let r = l.rhythm(Left);
            assert_eq!(r.verdict, RhythmVerdict::NoneMissing, "{pause}: {r:?}");
            assert_eq!(r.pauses, 1);
            assert!(r.explanation().contains("1 longer pause(s)"));
        }
        // As many of those as double gaps: nothing can be said
        let mut l = log();
        let t = steady(&mut l, Left, 0.0, 400.0, 20, &[7]);
        steady(&mut l, Left, t + 600.0, 400.0, 10, &[]);
        assert_eq!(l.rhythm(Left).verdict, RhythmVerdict::Paused);
        // Slow to start and to end, however long
        let mut l = log();
        click(&mut l, Left, 0.0, 1.0, &[85.0]);
        let t = steady(&mut l, Left, 800.0, 400.0, 18, &[]);
        click(&mut l, Left, t + 400.0, 1.0, &[85.0]);
        let r = l.rhythm(Left);
        assert_eq!((r.verdict, r.pauses), (RhythmVerdict::NoneMissing, 0));
        // Held on purpose for two beats
        let mut l = log();
        let t = steady(&mut l, Left, 0.0, 400.0, 8, &[]);
        click(&mut l, Left, t, 1.0, &[480.0]);
        steady(&mut l, Left, t + 800.0, 400.0, 12, &[]);
        assert_eq!(l.rhythm(Left).verdict, RhythmVerdict::NoneMissing);
    }

    #[test]
    fn test_clicking_in_no_beat_cannot_be_judged() {
        // Four clicks, a pause of two beats, four clicks, ...
        let mut l = log();
        let mut t = 0.0;
        for _ in 0..5 {
            t = steady(&mut l, Left, t, 300.0, 4, &[]) + 300.0;
        }
        let r = l.rhythm(Left);
        assert_eq!(
            (r.verdict, r.group_size),
            (RhythmVerdict::InGroups, Some(4))
        );
        assert!(r.missing_after.is_empty());
        assert!(r.explanation().contains("groups of about 4"));
        // Ten, a pause, and another ten
        let mut l = log();
        let t = steady(&mut l, Left, 0.0, 300.0, 10, &[]);
        steady(&mut l, Left, t + 300.0, 300.0, 10, &[]);
        assert_eq!(l.rhythm(Left).verdict, RhythmVerdict::NoneMissing);
        // Double clicks on purpose
        let mut l = log();
        for i in 0..12 {
            click(&mut l, Left, 700.0 * i as f64, 170.0, &[80.0, 80.0]);
        }
        assert!(!l.rhythm(Left).is_decided());
        // Anything from 200 to 800 ms between two clicks
        let mut l = log();
        let mut t = 0.0;
        for i in 0..30 {
            click(&mut l, Left, t, 1.0, &[85.0]);
            t += 200.0 + (i * 37 % 61) as f64 * 10.0;
        }
        let r = l.rhythm(Left);
        assert_eq!(r.verdict, RhythmVerdict::Uneven);
        assert!(r
            .explanation()
            .contains("% off the beat on average, 16% at most"));
        // Too few to know the beat
        let mut l = log();
        steady(&mut l, Left, 0.0, 400.0, 6, &[]);
        assert_eq!(l.rhythm(Left).verdict, RhythmVerdict::TooFewClicks);
        assert!(l.rhythm(Left).explanation().contains("at least 10 times"));
    }

    #[test]
    fn test_the_beat_follows_the_hand() {
        // From 600 to 200 ms: the first beats are three of the last
        let mut l = log();
        let mut t = 0.0;
        for i in 0..40 {
            if i != 28 {
                click(&mut l, Left, t, 1.0, &[70.0]);
            }
            t += 600.0 * (1.0f64 / 3.0).powf(i as f64 / 39.0);
        }
        let r = l.rhythm(Left);
        assert_eq!(r.missing_after, [28], "{r:?}");
        // Very quick clicking keeps a beat too
        let mut l = log();
        steady(&mut l, Left, 0.0, 110.0, 40, &[12, 30]);
        assert_eq!(l.rhythm(Left).missing_after, [12, 29]);
    }

    #[test]
    fn test_nothing_is_missing_where_the_log_was_not_told() {
        let runs = |between: &dyn Fn(&mut ClickLog, f64)| {
            let mut l = log();
            let t = steady(&mut l, Left, 0.0, 400.0, 8, &[]);
            between(&mut l, t);
            steady(&mut l, Left, t + 400.0, 400.0, 12, &[]);
            l
        };
        // Without anything in between it is a gap
        assert_eq!(runs(&|_, _| {}).rhythm(Left).missing_after, [8]);
        // The program lost reports, the click went beside the test area, or it
        // was another button's
        let lost = runs(&|l, _| l.input_gap());
        let beside = runs(&|l, _| l.ignored_press());
        let other = runs(&|l, t| {
            click(l, Right, t, 1.0, &[85.0]);
        });
        for l in [&lost, &beside, &other] {
            let r = l.rhythm(Left);
            assert_eq!((r.verdict, r.beats), (RhythmVerdict::NoneMissing, 18));
        }
        // The exported times say where nothing was measured
        let known = |l: &ClickLog| l.intervals_ms(Left)[7].is_some();
        assert!(!known(&lost) && !known(&beside) && known(&other));
        assert_eq!(lost.intervals_ms(Left).len(), 19);
        assert!(lost.intervals_ms(Middle).is_empty());
    }

    #[test]
    fn test_clicks_held_back_by_the_link_are_not_lost() {
        // The link stops at click 8 and delivers it with click 9, or with
        // click 9 half a beat later, or right before click 9
        for (late, with_next) in [(400.0, true), (600.0, true), (380.0, false)] {
            let mut l = log();
            let t = steady(&mut l, Left, 0.0, 400.0, 8, &[]);
            let end = t + late;
            for i in 0..=usize::from(with_next) {
                click(&mut l, Left, end + 2.0 * i as f64, 1.0, &[1.0]);
            }
            let next = t + if with_next { 800.0 } else { 400.0 };
            steady(&mut l, Left, next, 400.0, 11, &[]);
            let r = l.rhythm(Left);
            assert!(r.missing_after.is_empty(), "{late}: {r:?}");
        }
        // A bounce is no click of its own: the count goes on as shown
        let mut l = log();
        let t = steady(&mut l, Left, 0.0, 400.0, 5, &[]);
        click(&mut l, Left, t, 93.0, &[85.0, 4.0]);
        steady(&mut l, Left, t + 400.0, 400.0, 16, &[6]);
        assert_eq!(l.counts(Left).bounces, 1);
        assert_eq!(l.rhythm(Left).missing_after, [12]);
        assert_eq!(l.intervals_ms(Left).len(), 20);
    }

    #[test]
    fn test_frame_times_still_show_the_beat() {
        let mut l = ClickLog::new(&Config {
            timing_reliable: false,
            ..Config::default()
        });
        let frame = |ms: f64| (ms / 16.7).ceil() * 0.0167;
        for i in (0..30).filter(|i| ![9, 21].contains(i)) {
            let t = 250.0 * (i as f64 + off_beat(i));
            l.press(frame(t), Left);
            l.release(frame(t + 60.0), Left);
        }
        // Not told from a bounce, but no click of the beat either
        l.press(frame(250.0 * 30.0), Left);
        l.release(frame(250.0 * 30.0), Left);
        l.press(frame(250.0 * 30.0 + 17.0), Left);
        assert_eq!(l.rhythm(Left).missing_after, [9, 20]);
    }

    #[test]
    fn test_what_a_clean_result_is_worth() {
        let sure = |n: usize| {
            let mut l = log();
            steady(&mut l, Left, 0.0, 400.0, n, &[]);
            l.rhythm(Left).explanation()
        };
        let text = sure(20);
        assert!(
            text.contains("1 click in 20") && text.contains("in 62% of runs"),
            "{text}"
        );
        assert!(text.contains("after 60 clicks that is 95%"), "{text}");
        let text = sure(60);
        assert!(
            text.contains("in 95% of runs") && text.contains("takes more clicks"),
            "{text}"
        );
        assert_eq!(click_numbers(&[3]), "3");
        assert_eq!(
            click_numbers(&[1, 2, 3, 4, 5, 6, 7, 8]),
            "1, 2, 3, 4, 5, 6 and 2 more"
        );
    }
}
