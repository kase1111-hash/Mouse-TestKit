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
//! A click that never arrives leaves no trace, so lost clicks are not found
//! here: only somebody who counts their own clicks can notice them
//! ([`LOST_CLICKS`]).

use super::diagnostics::Config;
use crate::types::MouseButton;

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

/// Said beside every click count: a lost click leaves no trace.
pub const LOST_CLICKS: &str = "Lost clicks cannot be seen here: if you had to click clearly more often than these numbers show, clicks are being lost.";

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
}
