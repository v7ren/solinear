//! Controller capture without Win32 in it: which slots exist, when to probe them, and which packets (SPEC input 6, built by `gamepad`) a change makes.
//! The window glue (`win::pads` reads XInput, `win::rawpads` the Sony pads XInput does not see); the play loop calls `Poller::turn` once per turn with a clock and the focus. XInput's own numbers
//! are kept as they are: SPEC says nothing about a client dead zone, so sticks and triggers go raw (positive Y = up, as XInput and SPEC say).
use crate::gamepad::{self, caps, kind, State};
use crate::rawpads::Kind;

pub const SLOTS: usize = 4;
/// Present pads are read at most this often (ms); one empty slot is probed per `PROBE_GAP_MS` (round robin, so each of 4 empty slots every 2 s).
pub const TURN_MIN_MS: u64 = 4;
pub const PROBE_GAP_MS: u64 = 500;
/// XInput's documented buttons: the SPEC table's own low bits (Guide, 0x0400, is not in the documented API and is never sent).
const XINPUT_BUTTONS: u32 = 0xF3FF;

/// One reading of a pad (XInput's, or `rawpads::map`'s for a pad XInput does not see). `buttons` is the SPEC bit table; what a source cannot have is masked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Raw {
    pub packet: u32,
    pub buttons: u32,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
}

/// One vibration to set on a pad: the motors' speeds in XInput's own range (the host's rumble message uses the same 0 to 0xFFFF); (0, 0) is a stop.
/// `low` is the large, low-frequency motor, `high` the small one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vibe {
    pub slot: usize,
    pub low: u16,
    pub high: u16,
}

/// Where a slot's pad is read from. An XInput pad keeps its user index as its slot; a raw pad takes the highest free slot (so XInput's low indexes stay free for XInput).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Src {
    Xinput,
    Raw { id: u64, kind: Kind },
}

/// The readers `Poller::turn` calls (the Win32 glue, or a fake in the tests).
pub trait Source {
    /// One XInput read of user index `n`, None when no pad is there.
    fn xinput(&mut self, n: usize) -> Option<Raw>;
    /// The non-XInput pads of our table that are attached now (id, kind); called once per probe, which is also when the glue's list is refreshed.
    fn raw_list(&mut self) -> Vec<(u64, Kind)>;
    /// One read of a pad from the last `raw_list`; None when it is no longer listed or the read failed.
    fn raw(&mut self, id: u64) -> Option<Raw>;
}

#[derive(Clone, Copy)]
struct Slot {
    present: bool,
    src: Src,
    /// The last reading sent (None: send the next reading whatever it is). XInput's `packet` number tells whether it changed; a raw pad's reading (packet 0) is compared whole.
    last: Option<Raw>,
    /// What was last set on the pad (low, high), (0, 0) is off; None: unknown (a call failed), so the next stop is sent whatever.
    on: Option<(u16, u16)>,
}

impl Default for Slot {
    fn default() -> Slot {
        Slot { present: false, src: Src::Xinput, last: None, on: Some((0, 0)) }
    }
}

impl Slot {
    /// Whether `r` is what was last sent.
    fn same(&self, r: &Raw) -> bool {
        match self.src {
            Src::Xinput => self.last.is_some_and(|l| l.packet == r.packet),
            Src::Raw { .. } => self.last == Some(*r),
        }
    }
}

pub struct Poller {
    slots: [Slot; SLOTS],
    last_turn: Option<u64>,
    focused: bool,
    /// The slot the next probe starts looking from, and when that probe may happen (one for all slots: a clock that starts late cannot bunch them).
    cursor: usize,
    next_probe: u64,
    /// Claim rumble in the arrival packet and obey the host's rumble messages (`play --no-rumble` turns it off). Default on.
    pub rumble: bool,
    /// Whether our packets reach the host (`play --send-input`). The host rumbles only pads whose arrival it got, so with this off every rumble message is ignored.
    pub send_input: bool,
    /// Vibrations waiting for `flush`.
    vibes: Vec<Vibe>,
}

impl Default for Poller {
    fn default() -> Self {
        Self::new()
    }
}

impl Poller {
    pub fn new() -> Poller {
        Poller { slots: [Slot::default(); SLOTS], last_turn: None, focused: false, cursor: 0, next_probe: 0, rumble: true, send_input: false, vibes: Vec::new() }
    }

    /// Queues a vibration for slot `n` unless the pad is known to run it.
    fn set(&mut self, n: usize, to: (u16, u16)) {
        if self.slots[n].on != Some(to) {
            self.slots[n].on = Some(to);
            self.vibes.push(Vibe { slot: n, low: to.0, high: to.1 });
        }
    }

    /// The host's rumble message for `controller` (our slot number: arrivals use the slot as the controller number). Ignored for a slot with no
    /// pad, for a raw pad (no rumble is claimed for it, and none is driven), for a controller number beyond the slots, with `rumble` off, and without `send_input` (the host never saw the arrival, so it
    /// cannot rumble that pad). While the window is not in front it is dropped (not remembered): a rumble that was on when the user left does not come back until the host's next message.
    pub fn rumble(&mut self, controller: u16, low: u16, high: u16) {
        let n = usize::from(controller);
        if !(self.rumble && self.send_input) || n >= SLOTS || !self.slots[n].present || self.slots[n].src != Src::Xinput {
            return;
        }
        if self.focused {
            self.set(n, (low, high));
        }
    }

    /// Every motor that is on (or whose state is unknown after a failed call) gets a stop: the stream is over (or ending).
    pub fn stop_all(&mut self) {
        (0..SLOTS).for_each(|n| self.set(n, (0, 0)));
    }

    /// Hands the queued vibrations to `set` (the XInput call); one that fails leaves nothing marked as on.
    pub fn flush(&mut self, set: &mut dyn FnMut(Vibe) -> bool) {
        for v in std::mem::take(&mut self.vibes) {
            if !set(v) {
                self.slots[v.slot].on = None;
            }
        }
    }

    fn mask(&self) -> u16 {
        self.slots.iter().enumerate().map(|(i, s)| u16::from(s.present) << i).sum()
    }

    fn state(&self, n: usize, r: Option<&Raw>) -> Vec<u8> {
        let mut s = State { number: n as u8, active: self.mask(), buttons: 0, left_trigger: 0, right_trigger: 0, left_x: 0, left_y: 0, right_x: 0, right_y: 0 };
        if let Some(r) = r {
            let mask = match self.slots[n].src {
                Src::Xinput => XINPUT_BUTTONS,
                Src::Raw { kind, .. } => kind.supported(),
            };
            (s.buttons, s.left_trigger, s.right_trigger) = (r.buttons & mask, r.left_trigger, r.right_trigger);
            (s.left_x, s.left_y, s.right_x, s.right_y) = (r.left_x, r.left_y, r.right_x, r.right_y);
        }
        gamepad::state(&s)
    }

    /// The packets this turn makes. `now` is milliseconds on any steady clock, `focused` is whether the stream window is the foreground window
    /// (while it is not, nothing is read: one neutral state per present pad when it is lost, and the current state again when it returns),
    /// `src` reads the pads, and is not touched while the window is not in front.
    pub fn turn(&mut self, now: u64, focused: bool, src: &mut dyn Source) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if !focused {
            if std::mem::take(&mut self.focused) {
                out.extend((0..SLOTS).filter(|&n| self.slots[n].present).map(|n| self.state(n, None)));
                (0..SLOTS).for_each(|n| self.set(n, (0, 0))); // the wishes are forgotten, not resumed when the window returns
            }
            return out;
        }
        if !std::mem::replace(&mut self.focused, true) {
            self.last_turn = None;
            self.slots.iter_mut().for_each(|s| s.last = None); // the first reading of each present pad is sent again
        }
        if self.last_turn.is_some_and(|t| now.saturating_sub(t) < TURN_MIN_MS) {
            return out;
        }
        self.last_turn = Some(now);
        for n in 0..SLOTS {
            if !self.slots[n].present {
                continue;
            }
            let read = match self.slots[n].src {
                Src::Xinput => src.xinput(n),
                Src::Raw { id, .. } => src.raw(id),
            };
            match read {
                Some(r) if !self.slots[n].same(&r) => {
                    self.slots[n].last = Some(r);
                    out.push(self.state(n, Some(&r)));
                }
                Some(_) => {}
                None => {
                    self.set(n, (0, 0));
                    self.slots[n] = Slot::default(); // joins the round robin
                    out.push(self.state(n, None)); // the mask no longer has the bit: the host removes the pad
                }
            }
        }
        // One probe per 500 ms (reading an empty XInput slot is slow): one empty slot is read through XInput, then the raw list is looked at (so XInput's pad gets its own index before a raw pad can take that slot).
        if now >= self.next_probe {
            self.next_probe = now + PROBE_GAP_MS;
            if let Some(i) = (0..SLOTS).map(|k| (self.cursor + k) % SLOTS).find(|&i| !self.slots[i].present) {
                self.cursor = (i + 1) % SLOTS;
                if let Some(r) = src.xinput(i) {
                    self.slots[i] = Slot { present: true, last: Some(r), ..Slot::default() };
                    out.push(gamepad::arrival(i as u8, kind::XBOX, caps::ANALOG_TRIGGERS | if self.rumble { caps::RUMBLE } else { 0 }, XINPUT_BUTTONS));
                    out.push(self.state(i, Some(&r)));
                }
            }
            for (id, kind) in src.raw_list() {
                let listed = |s: &Slot| s.present && s.src == Src::Raw { id, kind };
                let Some(i) = (0..SLOTS).rev().find(|&i| !self.slots[i].present) else { break };
                if self.slots.iter().any(listed) {
                    continue;
                }
                if let Some(r) = src.raw(id) {
                    self.slots[i] = Slot { present: true, src: Src::Raw { id, kind }, last: Some(r), ..Slot::default() };
                    out.push(gamepad::arrival(i as u8, kind::PLAYSTATION, caps::ANALOG_TRIGGERS, kind.supported()));
                    out.push(self.state(i, Some(&r)));
                }
            }
        }
        out
    }
}

/// Counts every packet and hands it to `send` only when `send_input` is on (the gate for keyboard, mouse and pads alike).
pub fn deliver<E>(packets: impl IntoIterator<Item = Vec<u8>>, captured: &mut u64, send_input: bool, mut send: impl FnMut(&[u8]) -> Result<(), E>) -> Result<(), E> {
    for p in packets {
        *captured += 1;
        if send_input {
            send(&p)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamepad::buttons;

    fn raw(packet: u32) -> Raw {
        Raw { packet, buttons: buttons::A | 0x0400, left_trigger: 255, right_trigger: 0, left_x: -5, left_y: 7, right_x: 32767, right_y: -32768 }
    }

    /// XInput readings by slot (every call is recorded in `reads`), and the raw pads that are listed (id, kind, reading; None: the read fails).
    struct Pads {
        pads: [Option<Raw>; SLOTS],
        reads: Vec<usize>,
        raw: Vec<(u64, Kind, Option<Raw>)>,
        raw_reads: usize,
    }

    impl Source for Pads {
        fn xinput(&mut self, n: usize) -> Option<Raw> {
            self.reads.push(n);
            self.pads[n]
        }
        fn raw_list(&mut self) -> Vec<(u64, Kind)> {
            self.raw.iter().map(|&(id, k, _)| (id, k)).collect()
        }
        fn raw(&mut self, id: u64) -> Option<Raw> {
            self.raw_reads += 1;
            self.raw.iter().find(|r| r.0 == id).and_then(|r| r.2)
        }
    }

    impl Pads {
        fn turn(&mut self, p: &mut Poller, now: u64, focused: bool) -> Vec<Vec<u8>> {
            p.turn(now, focused, self)
        }
    }

    /// A poller as `play --send-input` has it, with a pad in slot 0, a turn done in front, and the actions the arrival made flushed.
    fn running() -> (Poller, Pads) {
        let (mut p, mut x) = (Poller::new(), pads(Some(raw(1))));
        p.send_input = true;
        x.turn(&mut p, 0, true);
        assert!(p.vibes.is_empty());
        (p, x)
    }

    /// The fake sink: everything `flush` hands out, all calls succeeding.
    fn flushed(p: &mut Poller) -> Vec<Vibe> {
        let mut got = vec![];
        p.flush(&mut |v| { got.push(v); true });
        got
    }

    fn vibe(low: u16, high: u16) -> Vibe {
        Vibe { slot: 0, low, high }
    }

    fn pads(a: Option<Raw>) -> Pads {
        Pads { pads: [a, None, None, None], reads: vec![], raw: vec![], raw_reads: 0 }
    }

    fn mask_of(p: &[u8]) -> u16 {
        u16::from_le_bytes([p[12], p[13]])
    }

    #[test]
    fn a_pad_appearing_makes_an_arrival_then_a_state_with_the_right_bytes() {
        let (mut p, mut x) = (Poller::new(), pads(Some(raw(1))));
        p.rumble = false;
        let out = x.turn(&mut p, 0, true);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], gamepad::arrival(0, kind::XBOX, caps::ANALOG_TRIGGERS, 0xF3FF), "with rumble off the arrival is what it always was");
        let s = &out[1];
        assert_eq!(s.len(), 34);
        assert_eq!((u16::from_le_bytes([s[10], s[11]]), mask_of(s)), (0, 1));
        assert_eq!(u16::from_le_bytes([s[16], s[17]]), 0x1000, "the Guide bit is not sent");
        assert_eq!((s[18], s[19]), (255, 0));
        let sticks: Vec<i16> = (20..28).step_by(2).map(|i| i16::from_le_bytes([s[i], s[i + 1]])).collect();
        assert_eq!(sticks, [-5, 7, 32767, -32768], "raw values, positive Y up");
    }

    #[test]
    fn an_unchanged_packet_number_makes_nothing_and_a_change_one_state() {
        let (mut p, mut x) = (Poller::new(), pads(Some(raw(1))));
        x.turn(&mut p, 0, true);
        assert!(x.turn(&mut p, 10, true).is_empty());
        x.pads[0] = Some(raw(2));
        let out = x.turn(&mut p, 20, true);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), 34);
        assert!(x.turn(&mut p, 30, true).is_empty());
    }

    #[test]
    fn turns_closer_than_4_ms_read_nothing() {
        let (mut p, mut x) = (Poller::new(), pads(Some(raw(1))));
        x.turn(&mut p, 100, true);
        let n = x.reads.len();
        assert!(x.turn(&mut p, 102, true).is_empty() && x.reads.len() == n);
        x.turn(&mut p, 104, true);
        assert!(x.reads.len() > n);
    }

    #[test]
    fn a_pad_disappearing_makes_a_state_whose_mask_lacks_it() {
        let (mut p, mut x) = (Poller::new(), pads(Some(raw(1))));
        x.turn(&mut p, 0, true);
        x.pads[0] = None;
        let out = x.turn(&mut p, 10, true);
        assert_eq!(out.len(), 1);
        assert_eq!((mask_of(&out[0]), out[0][18], u16::from_le_bytes([out[0][16], out[0][17]])), (0, 0, 0));
        assert!(x.turn(&mut p, 20, true).is_empty());
    }

    #[test]
    fn losing_the_foreground_sends_one_neutral_state_and_regaining_it_the_current_one() {
        let (mut p, mut x) = (Poller::new(), pads(Some(raw(1))));
        x.turn(&mut p, 0, true);
        let n = x.reads.len();
        let out = x.turn(&mut p, 10, false);
        assert_eq!(out.len(), 1);
        assert_eq!((mask_of(&out[0]), out[0][18], u16::from_le_bytes([out[0][16], out[0][17]])), (1, 0, 0), "still present, everything released");
        assert!(x.turn(&mut p, 20, false).is_empty() && x.turn(&mut p, 30, false).is_empty());
        assert_eq!(x.reads.len(), n, "nothing is read while unfocused");
        let out = x.turn(&mut p, 40, true);
        assert_eq!(out.len(), 1, "the unchanged state is sent again");
        assert_eq!(out[0][18], 255);
    }

    /// Turns every 4 ms from `from` to `to` with no pad; the clock times of every probe.
    fn probe_times(p: &mut Poller, x: &mut Pads, from: u64, to: u64, focused: bool) -> Vec<u64> {
        let mut at = vec![];
        for t in (from..to).step_by(4) {
            let n = x.reads.len();
            x.turn(p, t, focused);
            assert!(x.reads.len() - n <= 1, "at most one probe per turn");
            at.extend((n..x.reads.len()).map(|_| t));
        }
        at
    }

    #[test]
    fn empty_slots_are_probed_one_per_500_ms_round_robin_whenever_the_clock_starts() {
        let (mut p, mut x) = (Poller::new(), pads(None));
        // the clock is already at 3000 ms at the first turn (the Player was built seconds earlier)
        let at = probe_times(&mut p, &mut x, 3000, 7000, true);
        assert!(at.windows(2).all(|w| w[1] - w[0] >= 500), "bunched probes: {at:?}");
        assert_eq!(at.len(), 8);
        assert_eq!(x.reads[..8], [0, 1, 2, 3, 0, 1, 2, 3], "each slot every 2 s");
        // after the window was away for a long time the probes are not bunched either
        probe_times(&mut p, &mut x, 7000, 9000, false);
        let at = probe_times(&mut p, &mut x, 9000, 12000, true);
        assert!(at.windows(2).all(|w| w[1] - w[0] >= 500) && at.len() == 6, "after refocus: {at:?}");
    }

    #[test]
    fn a_pad_found_late_is_picked_up_by_a_probe() {
        let (mut p, mut x) = (Poller::new(), pads(None));
        x.turn(&mut p, 0, true);
        x.pads[2] = Some(raw(9));
        let mut found = vec![];
        for t in (4..2500).step_by(4) {
            found.extend(x.turn(&mut p, t, true));
        }
        assert_eq!(found.len(), 2);
        assert_eq!(mask_of(&found[1]), 4);
    }

    #[test]
    fn the_arrival_claims_rumble_only_when_rumble_is_on() {
        let arrival = |rumble| {
            let (mut p, mut x) = (Poller::new(), pads(Some(raw(1))));
            p.rumble = rumble;
            x.turn(&mut p, 0, true).remove(0)
        };
        let (off, on) = (arrival(false), arrival(true));
        assert_eq!(off, gamepad::arrival(0, kind::XBOX, caps::ANALOG_TRIGGERS, 0xF3FF));
        assert_eq!(on, gamepad::arrival(0, kind::XBOX, caps::ANALOG_TRIGGERS | caps::RUMBLE, 0xF3FF));
        assert_eq!(off.iter().zip(&on).filter(|(a, b)| a != b).count(), 1, "only the capability byte differs");
    }

    #[test]
    fn a_host_rumble_sets_the_motors_once_and_repeats_make_nothing() {
        let (mut p, _x) = running();
        p.rumble(0, 0x1234, 0xFFFF);
        assert_eq!(flushed(&mut p), [vibe(0x1234, 0xFFFF)]);
        p.rumble(0, 0x1234, 0xFFFF);
        assert!(flushed(&mut p).is_empty(), "identical values");
        p.rumble(0, 0, 0);
        assert_eq!(flushed(&mut p), [vibe(0, 0)], "the host's own stop");
        p.rumble(0, 0, 0);
        assert!(flushed(&mut p).is_empty());
    }

    #[test]
    fn rumble_for_an_empty_or_unknown_slot_is_ignored() {
        let (mut p, _x) = running();
        for c in [1, 3, 4, 7, 0xFFFF] {
            p.rumble(c, 1000, 1000);
        }
        assert!(flushed(&mut p).is_empty());
        p.stop_all();
        assert!(flushed(&mut p).is_empty(), "nothing was on");
    }

    #[test]
    fn rumble_is_ignored_with_rumble_off_and_without_send_input() {
        let (mut p, _x) = running();
        p.rumble = false;
        p.rumble(0, 500, 500);
        assert!(flushed(&mut p).is_empty());
        p.rumble = true;
        p.send_input = false; // the host never got the arrival, so it never rumbles this pad
        p.rumble(0, 500, 500);
        assert!(flushed(&mut p).is_empty());
    }

    #[test]
    fn losing_the_foreground_stops_the_motors_once_and_the_wish_is_forgotten() {
        let (mut p, mut x) = running();
        p.rumble(0, 100, 200);
        flushed(&mut p);
        x.turn(&mut p, 10, false);
        assert_eq!(flushed(&mut p), [vibe(0, 0)]);
        x.turn(&mut p, 20, false);
        p.rumble(0, 300, 400); // arrives while the user is elsewhere: dropped
        assert!(flushed(&mut p).is_empty(), "one stop only, nothing started");
        x.turn(&mut p, 30, true);
        assert!(flushed(&mut p).is_empty(), "no resume on return: the next host message decides");
        p.rumble(0, 500, 600);
        assert_eq!(flushed(&mut p), [vibe(500, 600)]);
    }

    #[test]
    fn a_pad_going_away_gets_a_stop_and_does_not_buzz_when_it_comes_back() {
        let (mut p, mut x) = running();
        p.rumble(0, 100, 200);
        flushed(&mut p);
        x.pads[0] = None;
        x.turn(&mut p, 10, true);
        assert_eq!(flushed(&mut p), [vibe(0, 0)]);
        x.pads[0] = Some(raw(5));
        for t in (14..2500).step_by(4) {
            x.turn(&mut p, t, true); // found again by a probe
        }
        assert!(flushed(&mut p).is_empty(), "the old wish is gone with the old pad");
    }

    #[test]
    fn the_end_of_the_stream_stops_every_motor_that_is_on() {
        let (mut p, mut x) = running();
        x.pads[1] = Some(raw(1));
        for t in (4..1200).step_by(4) {
            x.turn(&mut p, t, true);
        }
        p.rumble(0, 1, 2);
        p.rumble(1, 3, 4);
        flushed(&mut p);
        p.stop_all();
        assert_eq!(flushed(&mut p), [vibe(0, 0), Vibe { slot: 1, low: 0, high: 0 }]);
        p.stop_all();
        assert!(flushed(&mut p).is_empty(), "once");
        x.turn(&mut p, 5000, false);
        x.turn(&mut p, 5100, true);
        assert!(flushed(&mut p).is_empty(), "nothing restarts after stop_all");
    }

    #[test]
    fn a_failed_call_leaves_the_state_unknown_so_a_stop_is_always_tried_again() {
        let (mut p, _x) = running();
        p.rumble(0, 10, 20);
        p.flush(&mut |_| false);
        p.rumble(0, 10, 20);
        assert_eq!(flushed(&mut p), [vibe(10, 20)], "the same value is tried again");
        p.stop_all();
        p.flush(&mut |_| false); // the stop failed
        p.stop_all();
        assert_eq!(flushed(&mut p), [vibe(0, 0)], "a failed stop is retried");
        // two vibrations for one slot in one turn: the first fails, the second works; the motor runs, so a stop must follow
        p.rumble(0, 1, 1);
        p.rumble(0, 2, 2);
        let mut n = 0;
        p.flush(&mut |_| { n += 1; n == 2 });
        p.stop_all();
        assert_eq!(flushed(&mut p), [vibe(0, 0)]);
    }

    /// A raw pad's reading as `rawpads::map` gives it (packet 0); `lx` is the left stick.
    fn ds(lx: i16) -> Raw {
        Raw { packet: 0, buttons: buttons::A | buttons::GUIDE | buttons::TOUCHPAD, left_trigger: 200, right_trigger: 0, left_x: lx, left_y: 2, right_x: 3, right_y: 4 }
    }

    fn with_raw(x: &mut Pads, id: u64) {
        x.raw.push((id, Kind::DualSense, Some(ds(1))));
    }

    fn word(s: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([s[at], s[at + 1]])
    }

    /// Turns every 4 ms from `from` until `to`, everything they made.
    fn run(p: &mut Poller, x: &mut Pads, from: u64, to: u64) -> Vec<Vec<u8>> {
        (from..to).step_by(4).flat_map(|t| x.turn(p, t, true)).collect()
    }

    #[test]
    fn a_raw_pad_takes_the_highest_free_slot_beside_an_xinput_pad_and_arrives_as_a_playstation_pad() {
        let (mut p, mut x) = (Poller::new(), pads(Some(raw(1))));
        with_raw(&mut x, 77);
        let out = run(&mut p, &mut x, 0, 2200);
        assert_eq!(out.len(), 4, "arrival and state, for each of the two");
        assert_eq!(out[2], gamepad::arrival(3, kind::PLAYSTATION, caps::ANALOG_TRIGGERS, Kind::DualSense.supported()), "no rumble claimed, though p.rumble is on");
        let s = &out[3];
        assert_eq!((mask_of(s), word(s, 10)), (0b1001, 3));
        assert_eq!((word(s, 16), word(s, 30)), ((buttons::A | buttons::GUIDE) as u16, 0x10), "A, Guide and the touchpad click are sent for a raw pad");
        assert_eq!((s[18], s[19]), (200, 0));
        assert_eq!(out[0], gamepad::arrival(0, kind::XBOX, caps::ANALOG_TRIGGERS | caps::RUMBLE, 0xF3FF));
        assert_eq!((mask_of(&out[1]), word(&out[1], 16)), (0b0001, 0x1000), "an XInput pad still never sends Guide");
        assert!(p.slots[3].present && p.slots[0].present && !p.slots[1].present);
    }

    #[test]
    fn a_raw_pad_that_is_listed_late_or_changes_is_handled_like_an_xinput_pad() {
        let (mut p, mut x) = (Poller::new(), pads(None));
        assert!(run(&mut p, &mut x, 0, 1500).is_empty(), "WinRT's list is empty at first");
        with_raw(&mut x, 5);
        assert_eq!(run(&mut p, &mut x, 1500, 2200).len(), 2, "found by a later probe");
        assert!(run(&mut p, &mut x, 2200, 2400).is_empty(), "the same reading makes nothing, whatever the pad's clock says");
        let base = ds(1);
        for (i, changed) in [Raw { buttons: base.buttons | buttons::B, ..base }, Raw { left_x: 9, ..base }, Raw { right_trigger: 1, ..base }, Raw { right_y: -4, ..base }].into_iter().enumerate() {
            x.raw[0].2 = Some(changed);
            let from = 2400 + 400 * i as u64;
            let out = run(&mut p, &mut x, from, from + 200);
            assert_eq!((out.len(), mask_of(&out[0])), (1, 8), "change {i} sends one state");
            assert!(run(&mut p, &mut x, from + 200, from + 400).is_empty(), "and then nothing");
            x.raw[0].2 = Some(base);
            assert_eq!(run(&mut p, &mut x, from + 400, from + 404).len(), 1, "going back is a change too");
        }
    }

    #[test]
    fn a_raw_pad_that_goes_makes_a_removal_and_frees_its_slot() {
        let (mut p, mut x) = (Poller::new(), pads(None));
        with_raw(&mut x, 5);
        run(&mut p, &mut x, 0, 100);
        x.raw.clear(); // unlisted by the next probe, then its read fails
        let out = run(&mut p, &mut x, 100, 700);
        assert_eq!(out.len(), 1);
        assert_eq!((mask_of(&out[0]), out[0][18], word(&out[0], 16)), (0, 0, 0));
        assert!(!p.slots[3].present && p.vibes.is_empty());
        with_raw(&mut x, 6);
        assert_eq!(run(&mut p, &mut x, 700, 1300).len(), 2, "the slot is free again");
    }

    #[test]
    fn a_raw_pad_whose_read_fails_goes_the_same_way() {
        let (mut p, mut x) = (Poller::new(), pads(None));
        with_raw(&mut x, 5);
        run(&mut p, &mut x, 0, 100);
        x.raw[0].2 = None;
        let out = run(&mut p, &mut x, 100, 120);
        assert_eq!((out.len(), mask_of(&out[0])), (1, 0));
    }

    #[test]
    fn four_pads_fill_the_slots_and_a_fifth_is_ignored_until_one_frees() {
        let (mut p, mut x) = (Poller::new(), pads(Some(raw(1))));
        for id in 1..=4 {
            with_raw(&mut x, id);
        }
        let out = run(&mut p, &mut x, 0, 2200);
        assert_eq!(out.len(), 8, "four arrivals, four states: the xinput pad and three raw ones");
        assert_eq!(mask_of(out.last().unwrap()), 0b1111);
        assert_eq!(p.slots.iter().filter(|s| s.src == Src::Raw { id: 4, kind: Kind::DualSense }).count(), 0, "the fifth pad has no slot");
        assert!(run(&mut p, &mut x, 2200, 3200).is_empty(), "and makes nothing");
        x.raw.remove(0); // pad 1 goes
        let out = run(&mut p, &mut x, 3200, 4400);
        assert_eq!(out.len(), 3, "its removal, then pad 4 arrives in the freed slot");
        assert_eq!(mask_of(&out[0]), 0b0111);
        assert_eq!(mask_of(&out[2]), 0b1111);
    }

    #[test]
    fn a_raw_pad_follows_the_foreground_rule() {
        let (mut p, mut x) = (Poller::new(), pads(None));
        with_raw(&mut x, 5);
        run(&mut p, &mut x, 0, 100);
        let n = x.raw_reads;
        let out = x.turn(&mut p, 200, false);
        assert_eq!((out.len(), mask_of(&out[0]), out[0][18], word(&out[0], 16), word(&out[0], 30)), (1, 8, 0, 0, 0), "one neutral state, pad still present");
        assert!(x.turn(&mut p, 300, false).is_empty() && x.turn(&mut p, 5000, false).is_empty());
        assert_eq!(x.raw_reads, n, "no raw read, and no probe, while away");
        let out = x.turn(&mut p, 5100, true);
        assert_eq!((out.len(), out[0][18]), (1, 200), "the current state again");
    }

    #[test]
    fn raw_pads_are_counted_and_sent_only_with_the_gate_on_and_get_no_rumble() {
        let (mut p, mut x) = (Poller::new(), pads(None));
        with_raw(&mut x, 5);
        let out = run(&mut p, &mut x, 0, 100);
        let (mut n, mut sent) = (0, 0);
        deliver::<()>(out.clone(), &mut n, false, |_| { sent += 1; Ok(()) }).unwrap();
        assert_eq!((n, sent), (2, 0));
        deliver::<()>(out, &mut n, true, |_| { sent += 1; Ok(()) }).unwrap();
        assert_eq!((n, sent), (4, 2));
        p.send_input = true;
        for c in [0, 3] {
            p.rumble(c, 1000, 1000);
        }
        p.stop_all();
        assert!(flushed(&mut p).is_empty(), "a rumble message for a raw pad's slot is ignored, so nothing is ever driven or stopped");
        x.turn(&mut p, 200, false);
        assert!(flushed(&mut p).is_empty());
    }

    /// The vibration function is named in one file only: the glue, which `Poller::flush` feeds.
    #[test]
    fn only_the_glue_names_the_vibration_function() {
        let needle = ["XInput", "SetState"].concat();
        let mut hits = vec![];
        let mut dirs = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                let name = e.file_name();
                if p.is_dir() && !matches!(name.to_str(), Some("target" | ".git" | "fixtures")) {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") && std::fs::read_to_string(&p).unwrap_or_default().contains(&needle) {
                    hits.push(p.strip_prefix(env!("CARGO_MANIFEST_DIR")).unwrap().to_string_lossy().replace('\\', "/"));
                }
            }
        }
        assert_eq!(hits, ["src/win/pads.rs"], "the vibration call belongs in win/pads.rs only, fed by Poller::flush");
    }

    #[test]
    fn packets_are_counted_and_sent_only_with_the_gate_on() {
        let (mut n, mut sent) = (0, 0);
        deliver::<()>(vec![vec![1], vec![2]], &mut n, false, |_| { sent += 1; Ok(()) }).unwrap();
        assert_eq!((n, sent), (2, 0));
        deliver::<()>(vec![vec![1], vec![2]], &mut n, true, |_| { sent += 1; Ok(()) }).unwrap();
        assert_eq!((n, sent), (4, 2));
    }
}
