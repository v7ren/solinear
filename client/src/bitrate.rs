//! Automatic bitrate (`play --bitrate auto`): from one second's losses to keep, step down or step up. Pure.
//! The protocol has no message that changes the bitrate of a running stream (SPEC control 1.7; launch 9.2: it is only in RTSP ANNOUNCE), so a
//! step is a quick resume, a visible hitch: down only on loss that lasts, up rarely. See NOTES.md "Reconnect and automatic bitrate".

/// Never below this (Solinear's own automatic figure stops at 2 Mbit/s too), or the user's figure when that is lower.
pub const FLOOR_KBPS: u32 = 2_000;
/// At most one change in this many seconds.
const MIN_GAP_S: u32 = 20;
/// Step down when this many of the last `WINDOW_S` seconds lost a frame.
const WINDOW_S: u32 = 10;
const BAD_S: u32 = 5;
/// Step up after this many seconds in a row without any loss, FEC repairs included; doubled (to at most the maximum) each time a step up had to be taken back.
const UP_AFTER_S: u32 = 120;
const UP_AFTER_MAX_S: u32 = 960;
/// A step down this soon after a step up means the step up was wrong.
const TRIAL_S: u32 = 60;
/// Steps down in a row with no good `WINDOW_S` between them: more would only cost picture on a link that loses packets at any rate.
const DOWNS_IN_A_ROW: u8 = 2;

/// What one second of the stream lost.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Second {
    /// Packets lost on the way and rebuilt by FEC (nothing was seen).
    pub recovered: u64,
    /// Frames lost for good (after FEC).
    pub dropped: u64,
    pub idr: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Keep,
    Down(u32),
    Up(u32),
}

pub struct Controller {
    ceiling: u32,
    floor: u32,
    kbps: u32,
    /// Bit n: the second n seconds ago lost a frame.
    bad: u16,
    /// Seconds since the last change (or the start).
    quiet: u32,
    clean: u32,
    up_after: u32,
    downs: u8,
    after_up: bool,
    /// The figure before the last step up: where a step up that brought loss goes back to.
    before_up: u32,
}

impl Controller {
    /// Starts at `ceiling`, the user's bitrate, and never asks for more.
    pub fn new(ceiling: u32) -> Controller {
        Controller { ceiling, floor: FLOOR_KBPS.min(ceiling), kbps: ceiling, bad: 0, quiet: 0, clean: 0, up_after: UP_AFTER_S, downs: 0, after_up: false, before_up: ceiling }
    }

    /// The bitrate it wants now, kbit/s.
    pub fn kbps(&self) -> u32 {
        self.kbps
    }

    /// Call once a second. A step is taken as done: `kbps` is the new figure from then on.
    pub fn second(&mut self, s: Second) -> Step {
        let bad = s.dropped > 0 || s.idr > 0;
        self.bad = (self.bad << 1 | u16::from(bad)) & ((1 << WINDOW_S) - 1);
        self.clean = if bad || s.recovered > 0 { 0 } else { self.clean + 1 };
        self.quiet = self.quiet.saturating_add(1);
        if self.bad == 0 && self.quiet >= WINDOW_S {
            self.downs = 0; // the last step down helped
        }
        if self.quiet < MIN_GAP_S {
            return Step::Keep;
        }
        if self.bad.count_ones() >= BAD_S && self.kbps > self.floor && self.downs < DOWNS_IN_A_ROW {
            // A step up that brought the loss back is taken back: to the figure that worked, not below it.
            let back = self.after_up && self.quiet < TRIAL_S;
            if back {
                self.up_after = (self.up_after * 2).min(UP_AFTER_MAX_S);
            }
            self.downs += 1;
            return Step::Down(self.change(if back { self.before_up } else { (self.kbps * 7 / 10 / 100 * 100).max(self.floor) }, false));
        }
        if self.clean >= self.up_after && self.kbps < self.ceiling {
            self.before_up = self.kbps;
            return Step::Up(self.change((self.kbps * 5 / 4 / 100 * 100).min(self.ceiling), true));
        }
        Step::Keep
    }

    /// A stream was opened (after a step, or a reconnect): what the old one lost says nothing about this one, and the next change waits `MIN_GAP_S` from here.
    pub fn opened(&mut self) {
        (self.bad, self.quiet, self.clean) = (0, 0, 0);
    }

    fn change(&mut self, kbps: u32, up: bool) -> u32 {
        (self.kbps, self.bad, self.quiet, self.clean, self.after_up) = (kbps, 0, 0, 0, up);
        kbps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLEAN: Second = Second { recovered: 0, dropped: 0, idr: 0 };
    const LOSSY: Second = Second { recovered: 0, dropped: 3, idr: 1 };
    const REPAIRED: Second = Second { recovered: 4, dropped: 0, idr: 0 };

    /// Feeds `n` seconds of `s`; the steps taken, with the second (counted from 1 within this call) they came in.
    fn feed(c: &mut Controller, n: u32, s: Second) -> Vec<(u32, Step)> {
        (1..=n).map(|i| (i, c.second(s))).filter(|x| x.1 != Step::Keep).collect()
    }

    #[test]
    fn a_stream_without_loss_never_changes() {
        let mut c = Controller::new(10_000);
        assert_eq!(feed(&mut c, 3_600, CLEAN), [], "at the ceiling there is nowhere to go");
        assert_eq!(c.kbps(), 10_000);
    }

    #[test]
    fn sequences_of_seconds_give_these_steps() {
        use Step::{Down, Up};
        // (name, ceiling, [(seconds, what each lost)], the steps of each part)
        type Part = (u32, Second);
        let table: [(&str, u32, &[Part], &[&[(u32, Step)]]); 7] = [
            ("loss that lasts: down once the first 20 s are over, not before", 10_000, &[(19, LOSSY), (1, LOSSY)], &[&[], &[(1, Down(7_000))]]),
            ("a short burst is not enough (4 bad seconds of 10)", 10_000, &[(30, CLEAN), (4, LOSSY), (60, CLEAN)], &[&[], &[], &[]]),
            ("loss FEC repaired is not a reason to go down", 10_000, &[(300, REPAIRED)], &[&[]]),
            ("one change per 20 s, two steps down in a row at most, then it stays", 10_000, &[(100, LOSSY)], &[&[(20, Down(7_000)), (40, Down(4_900))]]),
            (
                "down, then 120 clean seconds: up again; repaired loss in between starts the count again",
                10_000,
                &[(20, LOSSY), (119, CLEAN), (1, REPAIRED), (119, CLEAN), (1, CLEAN), (119, CLEAN), (1, CLEAN)],
                &[&[(20, Down(7_000))], &[], &[], &[], &[(1, Up(8_700))], &[], &[(1, Up(10_000))]],
            ),
            (
                "a step up that brings the loss back is taken back to the figure before it (not 0.7 x), and the next one waits twice as long",
                10_000,
                &[(20, LOSSY), (120, CLEAN), (20, LOSSY), (239, CLEAN), (1, CLEAN)],
                &[&[(20, Down(7_000))], &[(120, Up(8_700))], &[(20, Down(7_000))], &[], &[(1, Up(8_700))]],
            ),
            ("never below the floor, and a ceiling under the floor is the floor", 2_500, &[(100, LOSSY)], &[&[(20, Down(2_000))]]),
        ];
        for (name, ceiling, parts, want) in table {
            let mut c = Controller::new(ceiling);
            let got: Vec<Vec<(u32, Step)>> = parts.iter().map(|&(n, s)| feed(&mut c, n, s)).collect();
            assert_eq!(got, want.iter().map(|w| w.to_vec()).collect::<Vec<_>>(), "{name}");
        }
        let mut low = Controller::new(1_500);
        assert_eq!((feed(&mut low, 200, LOSSY), low.kbps()), (vec![], 1_500), "the user's own figure is under the floor: it is kept");
    }

    #[test]
    fn a_newly_opened_stream_starts_the_counts_again() {
        let mut c = Controller::new(10_000);
        assert_eq!(feed(&mut c, 19, LOSSY), []);
        c.opened(); // a reconnect: the loss before it was the old stream's
        assert_eq!(feed(&mut c, 19, LOSSY), [], "no step right after a reconnect");
        assert_eq!(feed(&mut c, 1, LOSSY), [(1, Step::Down(7_000))]);
        c.opened();
        assert_eq!(feed(&mut c, 119, CLEAN), []);
        c.opened();
        assert_eq!(feed(&mut c, 119, CLEAN), [], "the clean run counts on one stream");
        assert_eq!(feed(&mut c, 1, CLEAN), [(1, Step::Up(8_700))]);
    }

    #[test]
    fn after_a_good_stretch_it_may_step_down_again() {
        let mut c = Controller::new(20_000);
        assert_eq!(feed(&mut c, 100, LOSSY), [(20, Step::Down(14_000)), (40, Step::Down(9_800))]);
        assert_eq!(feed(&mut c, 10, CLEAN), []);
        assert_eq!(feed(&mut c, 20, LOSSY), [(5, Step::Down(6_800))], "ten good seconds showed the steps helped: the next five bad ones count again");
    }
}
