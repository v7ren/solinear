//! Reconnect after a network loss: why a stream ended, the retry schedule, and the reopen tries that follow it. The state machine is pure; `win/play/recover.rs` and `mac/play.rs` act on it.
//! See NOTES.md "Reconnect and automatic bitrate".
use crate::session::StreamConfig;
use crate::stream::{self, Lost, Stream, Via};
use crate::Result;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, SendError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Nothing at all from the host (no video datagram, no control acknowledgement of our 100 ms ping) for this long starts a resume. Why 6 s: a cut
/// shorter than this costs nothing (the old stream carries on in about 0.25 s, as without `--reconnect`); a longer one pays for the resume (measured
/// in the harness: 1.3 to 2.4 s after cuts of 7 to 9 s), and the host's and ENet's own timeouts are 10 s. Until then the old stream stays open.
pub const RESUME_AFTER_MS: u64 = 6_000;
/// From noticing the loss to giving up, a try still running or not.
pub const GIVE_UP_MS: u64 = 30_000;
/// The wait before try 1, 2, ...; the last one repeats.
const DELAYS_MS: [u64; 5] = [0, 250, 500, 1_000, 2_000];
/// After this many reconnects within `FLAP_MS` the next loss ends the stream: a link that drops this often is not playable, and each
/// reconnect makes the host start a session again.
pub const FLAP_MAX: usize = 5;
const FLAP_MS: u64 = 300_000;
/// A reopened stream that lived this long is back, picture or not (a minimised window presents none): what it loses then is a new outage.
const SETTLED_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The host said so (its termination message): the app exited or was quit there. Never reconnect.
    HostEnded,
    /// A channel died or went silent without a word from the host.
    Network,
    /// Ours (decode, window): a reconnect would not help.
    Local,
}

/// Why the play loop got this error.
pub fn cause(e: &crate::Error) -> Cause {
    match e.downcast_ref::<Lost>() {
        Some(Lost::Terminated(_) | Lost::AppGone) => Cause::HostEnded,
        Some(Lost::Network(_)) => Cause::Network,
        None => Cause::Local,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The stream is gone, or a try failed. `since_ms`: when the last picture was shown (read at the start of an outage only).
    Down { since_ms: u64 },
    /// A planned reopen (a bitrate step): the same path, counted apart.
    Step,
    /// A try gave a running stream.
    Opened,
    /// A picture was presented.
    Picture,
    /// The old stream was heard again before a try gave a new one: the outage is over, nothing is counted.
    Back,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Try { after_ms: u64 },
    GiveUp,
    /// `FLAP_MAX` reconnects in `FLAP_MS` already: this loss is not retried.
    TooMany,
}

/// What `play` reports at the end. Times run from the last picture before to the first picture after.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    pub reconnects: u32,
    pub lost_ms: u64,
    /// Bitrate steps (`--bitrate auto`) and the time they cost.
    pub steps: u32,
    pub step_ms: u64,
}

struct Outage {
    /// When it was noticed: the deadline runs from here (the last picture may be much older: a loss before the first one, a still screen).
    began_ms: u64,
    since_ms: u64,
    tries: usize,
    planned: bool,
    /// A new stream is open since then; its first picture ends the outage.
    opened_ms: Option<u64>,
}

/// All times are milliseconds on the caller's clock.
#[derive(Default)]
pub struct Machine {
    out: Option<Outage>,
    /// When the last reconnects (not bitrate steps) were done, for `FLAP_MAX`.
    recent: Vec<u64>,
    pub totals: Totals,
}

impl Machine {
    pub fn on(&mut self, now_ms: u64, e: Event) -> Action {
        match e {
            Event::Down { .. } | Event::Step => {
                let (planned, since_ms) = match e {
                    Event::Down { since_ms } => (false, since_ms.min(now_ms)),
                    _ => (true, now_ms),
                };
                if let Some(o) = self.out.take_if(|o| o.opened_ms.is_some_and(|t| now_ms.saturating_sub(t) > SETTLED_MS)) {
                    self.done(&o, o.opened_ms.unwrap_or(now_ms));
                }
                self.recent.retain(|t| now_ms.saturating_sub(*t) < FLAP_MS);
                if self.out.is_none() && !planned && self.recent.len() >= FLAP_MAX {
                    return Action::TooMany;
                }
                let o = self.out.get_or_insert(Outage { began_ms: now_ms, since_ms, tries: 0, planned, opened_ms: None });
                // A step whose reopen failed is a reconnect from then on.
                (o.planned, o.opened_ms) = (o.planned && planned, None);
                let after_ms = DELAYS_MS[o.tries.min(DELAYS_MS.len() - 1)];
                if now_ms + after_ms >= o.began_ms + GIVE_UP_MS {
                    return Action::GiveUp;
                }
                o.tries += 1;
                Action::Try { after_ms }
            }
            Event::Opened => {
                if let Some(o) = &mut self.out {
                    o.opened_ms = Some(now_ms);
                }
                Action::None
            }
            Event::Picture => {
                if let Some(o) = self.out.take_if(|o| o.opened_ms.is_some()) {
                    self.done(&o, now_ms);
                }
                Action::None
            }
            Event::Back => {
                self.out.take_if(|o| o.opened_ms.is_none());
                Action::None
            }
        }
    }

    /// The outage ended at `end_ms`: counted.
    fn done(&mut self, o: &Outage, end_ms: u64) {
        let (n, ms) = if o.planned { (&mut self.totals.steps, &mut self.totals.step_ms) } else { (&mut self.totals.reconnects, &mut self.totals.lost_ms) };
        (*n, *ms) = (*n + 1, *ms + end_ms.saturating_sub(o.since_ms));
        if !o.planned {
            self.recent.push(end_ms);
        }
    }

    /// Tries so far in this outage, and the seconds left before giving up.
    pub fn progress(&self, now_ms: u64) -> (usize, u64) {
        self.out.as_ref().map_or((0, 0), |o| (o.tries, (o.began_ms + GIVE_UP_MS).saturating_sub(now_ms) / 1000))
    }

    /// The time is up and no new stream is open: give up now, whatever a try still running may bring (ask every turn).
    pub fn expired(&self, now_ms: u64) -> bool {
        self.out.as_ref().is_some_and(|o| o.opened_ms.is_none() && now_ms >= o.began_ms + GIVE_UP_MS)
    }
}

/// Resumes the app at this bitrate (kbit/s) and opens the stream again; Ok(None): the host no longer runs the app. Called on a thread of its
/// own. The flag is set when the play loop has ended: a stream opened after that must be ended there (`Stream::finish`), not handed back.
pub type Reopen = Arc<dyn Fn(u32, &AtomicBool) -> Result<Option<Stream>> + Send + Sync>;

/// The `Reopen` of a paired host: `stream::resume` with `cfg` at the bitrate asked. `net` is a copy of the caller's (its own connections).
pub fn reopener(net: crate::http::Net, uid: String, app: crate::apps::App, cfg: StreamConfig, via: Option<Via>) -> Reopen {
    let net = Mutex::new(net);
    Arc::new(move |kbps, cancel| stream::resume(&mut *net.lock().unwrap_or_else(|e| e.into_inner()), &uid, &app, &StreamConfig { bitrate_kbps: kbps, ..cfg }, via.as_ref(), cancel))
}

static TRIES: AtomicU64 = AtomicU64::new(0);

/// Reopen tries started in this process so far (tests read it, as they do `overlay::frames_drawn`).
pub fn tries() -> u64 {
    TRIES.load(Ordering::Relaxed)
}

/// Sets the flag when dropped: the play loop holds it for its whole run, so reopen tries still running when it ends end what they open.
pub struct Over(pub Arc<AtomicBool>);

impl Drop for Over {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// When the host was last heard on a running stream.
pub struct Heard {
    at: Instant,
    /// The video datagram count then.
    datagrams: u64,
    /// The last `silent` call.
    watched: Instant,
}

impl Heard {
    /// A stream just opened: nothing was heard or lost on it yet.
    pub fn now() -> Heard {
        let now = Instant::now();
        Heard { at: now, datagrams: 0, watched: now }
    }

    /// Once a turn while playing. Some: the host has been silent on video AND control for `RESUME_AFTER_MS` (a host that only stops sending
    /// pictures is not a lost network: `video`'s own 10 s rule stays for that), with the text for the "connection lost" line.
    pub fn silent(&mut self, stream: &mut Stream) -> Option<String> {
        let n = stream.video.datagrams();
        // Our own stall (a window dragged by its title bar stops the loop, so no ping went out and nothing was read) is not the host's silence.
        let stalled = std::mem::replace(&mut self.watched, Instant::now()).elapsed() >= Duration::from_millis(500);
        let heard = stream.control.heard();
        self.update(Instant::now(), n, heard, stalled).filter(|s| resume_due(*s)).map(|_| format!("nothing from the host for {} s", RESUME_AFTER_MS / 1000))
    }

    /// While a resume is pending (the old stream is parked, its video thread still counting): true when a datagram came since the last call.
    /// Never once the control peer is gone: that session is over whatever video still arrives, and the resume decides.
    /// Never once its video thread has ended (its own 10 s rule): that stream cannot play again, and its frozen count would read as "back" forever.
    pub fn back(&mut self, stream: &Stream) -> bool {
        self.back_at(Instant::now(), stream.video.datagrams(), stream.control.is_gone(), stream.video.alive())
    }

    fn back_at(&mut self, now: Instant, datagrams: u64, control_gone: bool, video_alive: bool) -> bool {
        self.update(now, datagrams, false, false).is_none() && !control_gone && video_alive
    }

    /// None: the host was heard (or we stalled) and the silence starts over; else how long it has been silent.
    fn update(&mut self, now: Instant, datagrams: u64, control: bool, stalled: bool) -> Option<Duration> {
        if datagrams != self.datagrams || control || stalled {
            (self.at, self.datagrams) = (now, datagrams);
            None
        } else {
            Some(now.saturating_duration_since(self.at))
        }
    }
}

/// What a try has brought, if it has by now.
fn arrived<T>(rx: &Receiver<Result<Option<T>>>) -> Option<T> {
    match rx.try_recv() {
        Ok(Ok(Some(s))) => Some(s),
        _ => None,
    }
}

/// What was held when the outage began (key and button ups, neutral pads), once the old stream is back: the host still holds those keys, so the
/// releases go to it now (only with `--send-input`, as always).
pub fn held_to_host(held: Vec<Vec<u8>>, send_input: bool, send: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    crate::pads::deliver(held, &mut 0, send_input, send)
}

/// Whether a silence of this length starts a resume. (A peer that is known dead, `Lost::Network`, starts one at once: `starts_outage`.)
pub fn resume_due(silent: Duration) -> bool {
    silent >= Duration::from_millis(RESUME_AFTER_MS)
}

/// What the reopen try of one turn came to.
pub enum Poll {
    Waiting,
    /// The try failed; the next one is scheduled (`Tries::check` says when).
    Failed,
    /// A new, running stream.
    Open(Box<Stream>),
}

/// The tries of one outage, driven by the caller's loop (it pumps its window between the calls): each turn `check`, then `poll`.
pub struct Tries {
    next: Action,
    try_at: u64,
    flying: bool,
    tx: Sender<Result<Option<Stream>>>,
    rx: Receiver<Result<Option<Stream>>>,
    /// What a failed try is told to the machine as.
    down: Event,
    last_error: String,
    /// The run's flag (`Over`); also set when the caller leaves without a stream, before the last look at what a try brought.
    cancel: Arc<AtomicBool>,
    /// This outage's own flag, what the tries are given: set when the outage is abandoned or this is dropped, so a later outage starts clean.
    own: Arc<AtomicBool>,
}

impl Drop for Tries {
    fn drop(&mut self) {
        self.own.store(true, Ordering::Relaxed);
        // A stream that arrived after the last look is closed cleanly, not just dropped.
        if let Some(s) = arrived(&self.rx) {
            let _ = s.finish();
        }
    }
}

impl Tries {
    /// The outage starts: `first` is told to the machine (`Down` after a loss, `Step` for a planned reopen), `down` is what a failed try is.
    pub fn begin(machine: &mut Machine, now_ms: u64, first: Event, down: Event, last_error: String, cancel: &Arc<AtomicBool>) -> Tries {
        let (tx, rx) = channel();
        Tries { next: machine.on(now_ms, first), try_at: 0, flying: false, tx, rx, down, last_error, cancel: cancel.clone(), own: Default::default() }
    }

    /// Start of a turn. Err: the outage is over for good (too many losses, or the time is up); a stream a try brought just now is ended.
    pub fn check(&mut self, machine: &Machine, now_ms: u64) -> Result<()> {
        let over = match std::mem::replace(&mut self.next, Action::None) {
            Action::Try { after_ms } => {
                (self.try_at, self.flying) = (now_ms + after_ms, false);
                false
            }
            Action::TooMany => return Err(format!("connection lost again ({}) after {} reconnects in 5 minutes: giving up", self.last_error, FLAP_MAX).into()),
            a => a == Action::GiveUp,
        };
        if over || machine.expired(now_ms) {
            self.late();
            return Err(format!("connection lost and not back in {} s ({} tries); last: {}", GIVE_UP_MS / 1000, machine.progress(now_ms).0, self.last_error).into());
        }
        Ok(())
    }

    /// The caller leaves without a stream (window closed, the seconds ran out): one a try brought just now is ended (one that comes later ends itself).
    pub fn late(&self) {
        // First: a try still running ends its own stream at its next look (`stream::resume`), so none can slip in after the look below.
        self.cancel.store(true, Ordering::Relaxed);
        self.own.store(true, Ordering::Relaxed);
        if let Some(s) = arrived(&self.rx) {
            let _ = s.finish();
        }
    }

    /// The old stream is heard again before `poll` gave a new one. A stream that has arrived meanwhile wins (the host replaced the old session
    /// when it started it): Some, to be used as `poll`'s. Else None: the tries end (one still running ends its own stream) and the outage is
    /// over without being counted. Ask after `poll` in a turn.
    pub fn abandon(&self, machine: &mut Machine, now_ms: u64) -> Option<Box<Stream>> {
        if let Some(s) = arrived(&self.rx) {
            return Some(Box::new(s));
        }
        self.own.store(true, Ordering::Relaxed);
        machine.on(now_ms, Event::Back);
        None
    }

    /// Starts the try when it is due, and takes its answer. `reopen` is called with `kbps` on a thread of its own. Err: the host no longer runs the
    /// app (`Lost::AppGone`), or a try failed with `retry` off (a planned reopen that failed is the end: no retries were asked for).
    pub fn poll(&mut self, machine: &mut Machine, now_ms: u64, reopen: &Reopen, kbps: u32, retry: bool) -> Result<Poll> {
        if !self.flying && now_ms >= self.try_at {
            self.flying = true;
            TRIES.fetch_add(1, Ordering::Relaxed);
            let (reopen, tx, cancel) = (reopen.clone(), self.tx.clone(), self.own.clone());
            std::thread::spawn(move || {
                // Nobody waits any more (the loop ended): the stream must not be left open on the host.
                if let Err(SendError(Ok(Some(s)))) = tx.send(reopen(kbps, &cancel)) {
                    let _ = s.finish();
                }
            });
        }
        Ok(match self.rx.try_recv() {
            Ok(Ok(Some(new))) => Poll::Open(Box::new(new)),
            Ok(Ok(None)) => return Err(Lost::AppGone.into()),
            Ok(Err(e)) if !retry => return Err(format!("the stream could not be reopened at {kbps} kbit/s: {e}").into()),
            Ok(Err(e)) => {
                self.last_error = e.to_string();
                eprintln!("reconnect try {} failed: {}", machine.progress(now_ms).0, self.last_error);
                self.next = machine.on(now_ms, self.down);
                Poll::Failed
            }
            Err(_) => Poll::Waiting,
        })
    }
}

/// Whether a stream error that ended a turn starts an outage: reconnect is on and the network went (not the host's word, not ours: `cause`).
pub fn starts_outage(on: bool, e: &crate::Error) -> bool {
    on && cause(e) == Cause::Network
}

/// The video totals of the run's last stream. One the loop left while it was lost (`lost`: window closed or time up during the outage) has a
/// video thread that ended with its own error: that is not an error of the run, the totals seen before are used (as for a stream a reconnect replaced).
pub fn totals_at_end(finished: Result<crate::video::Stats>, seen: crate::video::Stats, lost: bool) -> Result<crate::video::Stats> {
    if lost {
        Ok(finished.unwrap_or(seen))
    } else {
        finished
    }
}

/// The audio totals of the run: the outputs already replaced plus the current one, if any. None: there was never any sound (the current output is
/// also missing while the stream is away, when the run ends then).
pub fn pace_total(earlier: crate::audio::PaceStats, now: Option<crate::audio::PaceStats>) -> Option<crate::audio::PaceStats> {
    now.map(|n| earlier + n).or((earlier != Default::default()).then_some(earlier))
}

/// The overlay line while the stream is away.
pub fn status(step_kbps: Option<u32>, (tries, left_s): (usize, u64)) -> String {
    match step_kbps {
        Some(k) if tries <= 1 => format!("changing the bitrate to {k} kbit/s"),
        _ => format!("connection lost: reconnecting (try {tries}, giving up in {left_s} s)"),
    }
}

/// What the stats overlay and `play`'s last line add; empty when nothing happened and the bitrate is fixed.
pub fn summary(t: &Totals, auto_kbps: Option<u32>) -> String {
    let secs = |ms: u64| ms as f64 / 1000.0;
    let mut s = String::new();
    if t.reconnects > 0 {
        s += &format!("reconnects {} ({:.1} s lost)", t.reconnects, secs(t.lost_ms));
    }
    if let Some(k) = auto_kbps {
        s += &format!("{}bitrate {k} kbit/s (auto, {} steps, {:.1} s)", if s.is_empty() { "" } else { ", " }, t.steps, secs(t.step_ms));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::{GiveUp, None as Nothing, TooMany, Try};
    use Event::{Opened, Picture, Step};

    const DOWN: Event = Event::Down { since_ms: 0 };

    fn run(events: &[(u64, Event)]) -> (Vec<Action>, Totals) {
        let mut m = Machine::default();
        (events.iter().map(|&(t, e)| m.on(t, e)).collect(), m.totals)
    }

    #[test]
    fn why_a_stream_ended() {
        let host: crate::Error = Lost::Terminated(0x8003_0023).into();
        let net: crate::Error = Lost::Network("control channel disconnected".into()).into();
        let decode: crate::Error = "the decoder failed".into();
        assert_eq!((cause(&host), cause(&net), cause(&decode)), (Cause::HostEnded, Cause::Network, Cause::Local));
        assert_eq!(cause(&Lost::AppGone.into()), Cause::HostEnded);
        // the texts are the ones `step` always gave
        assert_eq!(host.to_string(), "host terminated the stream (code 0x80030023)");
        assert_eq!(net.to_string(), "control channel disconnected");
    }

    #[test]
    fn sequences_of_events_give_these_actions() {
        let t = |after_ms| Try { after_ms };
        // (name, events, actions, totals)
        let table: [(&str, &[(u64, Event)], &[Action], Totals); 7] = [
            ("no failure: nothing to do, nothing counted", &[(16, Picture), (33, Picture), (50, Picture)], &[Nothing; 3], Totals::default()),
            (
                "one loss, the first try works: counted at the first picture, from the last picture before",
                &[(5_000, Event::Down { since_ms: 3_000 }), (5_800, Opened), (6_100, Picture), (6_116, Picture)],
                &[t(0), Nothing, Nothing, Nothing],
                Totals { reconnects: 1, lost_ms: 3_100, ..Totals::default() },
            ),
            (
                "tries fail: the delays grow to 2 s and stay",
                &[(2_000, DOWN), (2_100, DOWN), (2_500, DOWN), (3_200, DOWN), (4_500, DOWN), (7_000, DOWN), (9_500, Opened), (9_900, Picture)],
                &[t(0), t(250), t(500), t(1_000), t(2_000), t(2_000), Nothing, Nothing],
                Totals { reconnects: 1, lost_ms: 9_900, ..Totals::default() },
            ),
            (
                "a new stream that dies before its first picture is the same outage, and 30 s after the loss was noticed it is over",
                &[(2_000, DOWN), (2_700, Opened), (4_700, DOWN), (20_000, DOWN), (27_999, DOWN), (29_999, DOWN), (30_000, DOWN), (40_000, Picture)],
                &[t(0), Nothing, t(250), t(500), t(1_000), t(2_000), GiveUp, Nothing],
                Totals::default(),
            ),
            (
                "a last picture that is old already (a loss before the first one, a still screen) still gets its tries; the time lost is the whole gap",
                &[(100_000, Event::Down { since_ms: 10_000 }), (100_100, Event::Down { since_ms: 10_000 }), (100_900, Opened), (101_000, Picture)],
                &[t(0), t(250), Nothing, Nothing],
                Totals { reconnects: 1, lost_ms: 91_000, ..Totals::default() },
            ),
            (
                "a bitrate step is counted apart, from the moment it was decided",
                &[(60_000, Step), (60_700, Opened), (60_900, Picture)],
                &[t(0), Nothing, Nothing],
                Totals { steps: 1, step_ms: 900, ..Totals::default() },
            ),
            (
                "a step whose reopen fails becomes a reconnect",
                &[(60_000, Step), (60_500, Event::Down { since_ms: 59_990 }), (61_500, Opened), (62_000, Picture)],
                &[t(0), t(250), Nothing, Nothing],
                Totals { reconnects: 1, lost_ms: 2_000, ..Totals::default() },
            ),
        ];
        for (name, events, actions, totals) in table {
            assert_eq!(run(events), (actions.to_vec(), totals), "{name}");
        }
    }

    #[test]
    fn a_picture_of_the_old_stream_does_not_end_an_outage() {
        let mut m = Machine::default();
        assert_eq!(m.on(1_000, DOWN), Try { after_ms: 0 });
        assert_eq!((m.on(1_100, Picture), m.totals, m.progress(1_100)), (Nothing, Totals::default(), (1, 29)));
    }

    #[test]
    fn a_try_that_hangs_is_cut_at_the_deadline() {
        let mut m = Machine::default();
        assert!(!m.expired(u64::MAX), "nothing is lost");
        assert_eq!(m.on(1_000, DOWN), Try { after_ms: 0 });
        // no event comes (the one try is still connecting): the clock alone ends it, 30 s after the loss was noticed
        assert!(!m.expired(30_999) && m.expired(31_000));
        m.on(31_500, Opened);
        assert!(!m.expired(40_000), "a stream that did open is not given up on; if it stays silent that is a new Down");
        assert_eq!(m.on(41_500, DOWN), GiveUp, "it died within 10 s of opening: still the same outage, long over");
    }

    #[test]
    fn a_reopened_stream_that_lived_ten_seconds_without_a_picture_is_back_and_its_loss_is_a_new_outage() {
        // a minimised window presents nothing, so no Picture ever ends the first outage
        let mut m = Machine::default();
        assert_eq!((m.on(1_000, DOWN), m.on(1_500, Opened)), (Try { after_ms: 0 }, Nothing));
        assert_eq!(m.on(40_000, DOWN), Try { after_ms: 0 }, "not GiveUp: its own 30 s and its own first try");
        assert_eq!((m.totals, m.progress(40_000)), (Totals { reconnects: 1, lost_ms: 1_500, ..Totals::default() }, (1, 30)), "the first one is counted to when it opened");
        assert!(!m.expired(69_999) && m.expired(70_000));
    }

    #[test]
    fn a_link_that_keeps_dropping_is_given_up_on() {
        let mut m = Machine::default();
        for i in 0..FLAP_MAX as u64 {
            let t = i * 20_000;
            assert_eq!((m.on(t, Event::Down { since_ms: t }), m.on(t + 500, Opened), m.on(t + 900, Picture)), (Try { after_ms: 0 }, Nothing, Nothing), "{i}");
        }
        assert_eq!(m.on(90_000, Step), Try { after_ms: 0 }, "a bitrate step is not a loss");
        assert_eq!((m.on(90_500, Opened), m.on(90_600, Picture)), (Nothing, Nothing));
        assert_eq!(m.on(100_000, DOWN), TooMany, "the sixth loss in five minutes");
        assert!(!m.expired(u64::MAX) && m.totals.reconnects == 5, "no outage was started");
        // the first reconnect was done at 900: five minutes later it no longer counts
        assert_eq!(m.on(300_899, DOWN), TooMany);
        assert_eq!(m.on(300_900, DOWN), Try { after_ms: 0 });
        // the same bound when the window shows nothing (each outage ends by living 10 s)
        let mut m = Machine::default();
        let mut acts = vec![];
        for i in 0..FLAP_MAX as u64 {
            acts.push(m.on(i * 20_000, DOWN));
            m.on(i * 20_000 + 500, Opened);
        }
        assert_eq!(acts.last(), Some(&Try { after_ms: 0 }));
        assert_eq!(m.on(130_000, DOWN), TooMany);
    }

    #[test]
    fn the_tries_of_an_outage_end_with_the_machine_and_say_why() {
        // the player on either OS ends an outage with these texts
        let mut m = Machine::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut t = Tries::begin(&mut m, 1_000, DOWN, DOWN, "no route".into(), &cancel);
        assert!(t.check(&m, 1_000).is_ok() && t.check(&m, 30_999).is_ok());
        assert!(!cancel.load(Ordering::Relaxed));
        assert_eq!(t.check(&m, 31_000).unwrap_err().to_string(), "connection lost and not back in 30 s (1 tries); last: no route");
        assert!(cancel.load(Ordering::Relaxed), "a try still running is told before the last look at what it brought");
        let mut m = Machine::default();
        for i in 0..FLAP_MAX as u64 {
            let t = i * 20_000;
            m.on(t, DOWN);
            m.on(t + 500, Opened);
            m.on(t + 900, Picture);
        }
        let mut t = Tries::begin(&mut m, 100_000, DOWN, DOWN, "gone".into(), &Arc::default());
        assert_eq!(t.check(&m, 100_000).unwrap_err().to_string(), "connection lost again (gone) after 5 reconnects in 5 minutes: giving up");
    }

    fn reopen_with(f: impl Fn() -> Result<Option<Stream>> + Send + Sync + 'static) -> Reopen {
        Arc::new(move |_, _| f())
    }

    /// Polls until the try (it runs on its own thread) has answered; `now` stays where it is.
    fn answer(t: &mut Tries, m: &mut Machine, now: u64, r: &Reopen, retry: bool) -> Result<Poll> {
        for _ in 0..2_000 {
            match t.poll(m, now, r, 4_000, retry)? {
                Poll::Waiting => std::thread::sleep(Duration::from_millis(5)),
                p => return Ok(p),
            }
        }
        Err("no answer from the try".into())
    }

    #[test]
    fn a_try_that_fails_ends_the_outage_without_retries_and_a_gone_app_is_the_hosts_word() {
        let mut m = Machine::default();
        let mut t = Tries::begin(&mut m, 1_000, DOWN, DOWN, String::new(), &Arc::default());
        t.check(&m, 1_000).unwrap();
        let e = answer(&mut t, &mut m, 1_000, &reopen_with(|| Err("refused".into())), false).err().unwrap();
        assert_eq!(e.to_string(), "the stream could not be reopened at 4000 kbit/s: refused");
        let mut m = Machine::default();
        let mut t = Tries::begin(&mut m, 1_000, DOWN, DOWN, String::new(), &Arc::default());
        t.check(&m, 1_000).unwrap();
        let e = answer(&mut t, &mut m, 1_000, &reopen_with(|| Ok(None)), true).err().unwrap();
        assert!(crate::session::host_ended(&e) && !starts_outage(true, &e), "the app is gone: no quit, no reconnect");
    }

    #[test]
    fn a_failed_try_is_tried_again_once_its_delay_has_passed() {
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = count.clone();
        let r = reopen_with(move || {
            c.fetch_add(1, Ordering::Relaxed);
            Err("no route".into())
        });
        let mut m = Machine::default();
        let mut t = Tries::begin(&mut m, 1_000, DOWN, DOWN, String::new(), &Arc::default());
        t.check(&m, 1_000).unwrap();
        assert!(matches!(answer(&mut t, &mut m, 1_000, &r, true).unwrap(), Poll::Failed));
        assert_eq!(count.load(Ordering::Relaxed), 1);
        t.check(&m, 1_000).unwrap(); // the next try is due 250 ms later
        assert!(matches!(t.poll(&mut m, 1_100, &r, 4_000, true).unwrap(), Poll::Waiting));
        assert_eq!(count.load(Ordering::Relaxed), 1, "not before its delay");
        assert!(matches!(answer(&mut t, &mut m, 1_250, &r, true).unwrap(), Poll::Failed));
        assert_eq!(count.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn what_a_run_that_left_a_lost_stream_reports() {
        let seen = crate::video::Stats { frames: 7, ..Default::default() };
        let died = || -> Result<crate::video::Stats> { Err("no video datagram for 10 seconds".into()) };
        assert_eq!(totals_at_end(died(), seen, true).unwrap(), seen);
        assert!(totals_at_end(died(), seen, false).is_err(), "a stream that was not lost keeps its error");
        assert_eq!(totals_at_end(Ok(Default::default()), seen, true).unwrap(), crate::video::Stats::default());
        let a = crate::audio::PaceStats { played: 5, dropped: 1, found_empty: 2 };
        assert_eq!((pace_total(a, None), pace_total(Default::default(), None), pace_total(a, Some(a))), (Some(a), None, Some(a + a)), "sound that played before the outage still counts");
        let net: crate::Error = Lost::Network("x".into()).into();
        assert!(starts_outage(true, &net) && !starts_outage(false, &net) && !starts_outage(true, &Lost::Terminated(0).into()) && !starts_outage(true, &"the decoder failed".into()));
    }

    #[test]
    fn a_short_silence_starts_no_resume_and_the_old_stream_coming_back_cancels_one() {
        let ms = Duration::from_millis;
        let mut h = Heard::now();
        let t = h.at;
        // nothing heard: the silence grows, and only RESUME_AFTER_MS of it is a resume
        assert_eq!(h.update(t + ms(2_000), 0, false, false), Some(ms(2_000)));
        assert!(!resume_due(ms(2_000)) && !resume_due(ms(RESUME_AFTER_MS - 1)) && resume_due(ms(RESUME_AFTER_MS)));
        // a datagram (or control) in time: the silence starts over
        assert_eq!(h.update(t + ms(5_000), 1, false, false), None);
        assert_eq!(h.update(t + ms(9_000), 1, false, false), Some(ms(4_000)));
        assert_eq!(h.update(t + ms(9_500), 1, true, false), None);
        // while a resume is pending: no datagram, not back; one datagram, back (and counted once)
        assert_eq!(h.update(t + ms(11_000), 1, false, false), Some(ms(1_500)));
        assert_eq!(h.update(t + ms(12_000), 2, false, false), None);
        // a peer that died is the error that starts a resume at once
        assert!(starts_outage(true, &Lost::Network("control channel disconnected".into()).into()));
        // the outage the resume began is dropped, not counted, and a try running is told to end
        let mut m = Machine::default();
        let hang = Arc::new(AtomicBool::new(false));
        let seen = hang.clone();
        let r: Reopen = Arc::new(move |_, cancel| {
            while !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(ms(2));
            }
            seen.store(true, Ordering::Relaxed);
            Err("the stream ended while it was being reopened".into())
        });
        let run = Arc::new(AtomicBool::new(false));
        let mut tries = Tries::begin(&mut m, 6_000, DOWN, DOWN, String::new(), &run);
        tries.check(&m, 6_000).unwrap();
        assert!(matches!(tries.poll(&mut m, 6_000, &r, 4_000, true).unwrap(), Poll::Waiting));
        assert!(tries.abandon(&mut m, 7_000).is_none());
        for _ in 0..1_000 {
            if hang.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(ms(5));
        }
        assert!(hang.load(Ordering::Relaxed), "the try was told");
        assert!(!run.load(Ordering::Relaxed), "the run goes on: its flag is not set");
        assert_eq!((m.totals, m.progress(7_000), m.expired(u64::MAX)), (Totals::default(), (0, 0), false));
        // the next loss starts clean: its tries are not cancelled
        let tries = Tries::begin(&mut m, 20_000, DOWN, DOWN, String::new(), &run);
        assert!(!tries.own.load(Ordering::Relaxed));
        assert_eq!(m.progress(20_000), (1, 30));
        // once a new stream was open, Back is no more than a no-op (that outage ends with its picture)
        assert_eq!((m.on(20_500, Opened), m.on(20_600, Event::Back)), (Nothing, Nothing));
        assert_eq!(m.on(20_700, Picture), Nothing);
        assert_eq!(m.totals.reconnects, 1);
    }

    #[test]
    fn a_dead_control_is_never_the_old_stream_back() {
        let ms = Duration::from_millis;
        let mut h = Heard::now();
        let t = h.at;
        assert!(!h.back_at(t + ms(100), 0, false, true), "no datagram");
        assert!(h.back_at(t + ms(200), 1, false, true), "a datagram and a live control");
        assert!(!h.back_at(t + ms(300), 2, true, true), "video still arrives but the control peer is gone: the resume decides");
    }

    #[test]
    fn a_stream_whose_video_thread_ended_is_never_back() {
        // Seen live: the thread ended on its 10 s rule, each resume started a fresh `Heard` (count 0) against the frozen count,
        // so "back" was true at once, and the player looped resume-outage until it could start no more threads.
        let mut h = Heard::now();
        let t = h.at;
        assert!(!h.back_at(t, 5000, false, false), "a frozen count after a fresh Heard is not the host");
        assert!(!h.back_at(t, 5001, false, false));
    }

    #[test]
    fn a_stream_that_has_arrived_wins_over_the_old_one() {
        let (tx, rx) = channel::<Result<Option<u32>>>();
        assert_eq!(arrived(&rx), None);
        tx.send(Err("refused".into())).unwrap();
        assert_eq!(arrived(&rx), None, "a failed try is no stream");
        tx.send(Ok(Some(7))).unwrap();
        assert_eq!(arrived(&rx), Some(7));
        assert_eq!(arrived(&rx), None, "taken once");
    }

    #[test]
    fn what_was_held_goes_to_the_host_when_the_old_stream_is_back_and_input_is_on() {
        let held = vec![vec![1u8, 2], vec![3]];
        let mut sent = Vec::new();
        held_to_host(held.clone(), false, |p| {
            sent.push(p.to_vec());
            Ok(())
        })
        .unwrap();
        assert!(sent.is_empty(), "view-only: nothing is sent");
        held_to_host(held.clone(), true, |p| {
            sent.push(p.to_vec());
            Ok(())
        })
        .unwrap();
        assert_eq!(sent, held);
    }

    #[test]
    fn the_texts() {
        assert_eq!(status(None, (3, 21)), "connection lost: reconnecting (try 3, giving up in 21 s)");
        assert_eq!(status(Some(7_000), (1, 29)), "changing the bitrate to 7000 kbit/s");
        assert_eq!(status(Some(7_000), (2, 28)), "connection lost: reconnecting (try 2, giving up in 28 s)");
        assert_eq!(summary(&Totals::default(), None), "", "the default output gains nothing");
        let t = Totals { reconnects: 2, lost_ms: 6_240, steps: 1, step_ms: 900 };
        assert_eq!(summary(&t, None), "reconnects 2 (6.2 s lost)");
        assert_eq!(summary(&t, Some(7_000)), "reconnects 2 (6.2 s lost), bitrate 7000 kbit/s (auto, 1 steps, 0.9 s)");
        assert_eq!(summary(&Totals::default(), Some(10_000)), "bitrate 10000 kbit/s (auto, 0 steps, 0.0 s)");
    }
}
