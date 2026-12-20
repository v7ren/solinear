//! What the play loop does when the stream goes away: the reconnect after a network loss, and the reopen that a bitrate step is.
//! The rules are `crate::reconnect` and `crate::bitrate`; NOTES.md "Reconnect and automatic bitrate".
use super::{AudioThread, Player};
use crate::audio::PaceStats;
use crate::bitrate::{Controller, Second, Step};
pub use crate::reconnect::{reopener, tries, Reopen};
use crate::reconnect::{self, Event, Heard, Machine, Over, Poll, Tries};
use crate::stream::Stream;
use crate::win::decode::{Decoder, Picture};
use crate::Result;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) enum Why {
    /// The network is gone (what `step` said, or the silence).
    Lost(String),
    /// The bitrate controller wants this many kbit/s.
    Step(u32),
}

pub(super) struct Link {
    reopen: Reopen,
    /// Reconnect after a network loss; off (`--no-reconnect`), only a bitrate step reopens.
    pub(super) on_loss: bool,
    pub(super) machine: Machine,
    /// What the stream was last opened with.
    pub(super) kbps: u32,
    auto: Option<Controller>,
    /// The totals of the streams and audio outputs already replaced.
    pub(super) video: crate::video::Stats,
    pub(super) pace: PaceStats,
    heard: Heard,
    /// The controller's clock, and the stream's (FEC repairs, lost frames, IDR requests) at its last second.
    second: (Instant, (u64, u64, u32)),
    /// Set when the `run` that is using this ends, on any way out: reopen tries still running then end what they open.
    cancel: Arc<AtomicBool>,
}

impl Link {
    /// A stream just opened: nothing was heard or lost on it yet.
    pub(super) fn fresh(&mut self) {
        (self.heard, self.second) = (Heard::now(), (Instant::now(), (0, 0, 0)));
    }

    /// A `run` starts on a stream just opened. Keep what comes back until the run is over (it tells the reopen tries so).
    pub(super) fn begin(&mut self) -> Over {
        self.fresh();
        crate::win::present::capture().hold_mouse_off(false); // process-wide: a run that panicked while recovering must not leave it on
        self.cancel = Arc::new(AtomicBool::new(false));
        Over(self.cancel.clone())
    }

    pub(super) fn auto_kbps(&self) -> Option<u32> {
        self.auto.as_ref().map(|_| self.kbps)
    }

    /// Once a turn while playing. Some: the stream must be reopened, because the host has been silent on video AND control for `RESUME_AFTER_MS`
    /// (a host that only stops sending pictures is not a lost network: `video`'s own 10 s rule stays for that), or for a bitrate step.
    pub(super) fn watch(&mut self, stream: &mut Stream) -> Option<Why> {
        if let Some(e) = self.heard.silent(stream).filter(|_| self.on_loss) {
            return Some(Why::Lost(e));
        }
        let auto = self.auto.as_mut()?;
        if self.second.0.elapsed() < Duration::from_secs(1) {
            return None;
        }
        let (v, was) = (stream.video.stats(), self.second.1);
        let now = (v.recovered, v.dropped, stream.idr_requests() + stream.rfi_requests()); // an invalidation request is what an IDR request was
        self.second = (Instant::now(), now);
        match auto.second(Second { recovered: now.0 - was.0, dropped: now.1 - was.1, idr: now.2 - was.2 }) {
            Step::Keep => None,
            Step::Down(k) | Step::Up(k) => Some(Why::Step(k)),
        }
    }
}

impl Player {
    /// Keeps the stream through a network loss: `reopen` is tried (with growing pauses, for `reconnect::GIVE_UP_MS`) while the window stays
    /// with its last picture. `on_loss` off: only for bitrate steps. `auto`: the bitrate follows the loss, never above `kbps` (what the
    /// stream is opened with). Without this call nothing here runs and a lost stream ends `run` as it always did.
    pub fn reopen_with(&mut self, reopen: Reopen, kbps: u32, on_loss: bool, auto: bool) {
        let now = Instant::now();
        self.link = Some(Link { reopen, on_loss, machine: Machine::default(), kbps, auto: auto.then(|| Controller::new(kbps)), video: Default::default(), pace: Default::default(), heard: Heard::now(), second: (now, (0, 0, 0)), cancel: Default::default() });
    }

    /// The stream is gone, or must be reopened at another bitrate. Ok(true): `stream` is a new, running one. Ok(false): the user closed the
    /// window, `stop` was set or the seconds ran out meanwhile (`stream` is the dead old one). Err: given up, or the host no longer runs the app.
    pub(super) fn recover(&mut self, stream: &mut Stream, why: Why, last: Option<&Picture>, shown_ms: u64, t0: Instant, secs: Option<u64>) -> Result<bool> {
        let mut link = self.link.take().ok_or("no way to reopen the stream")?;
        // Nothing captures the mouse while the stream is away (the shortcut, `Handle::set_mouse_capture`, a first focus with `--capture-mouse`).
        crate::win::present::capture().hold_mouse_off(true);
        let r = self.recover_on(&mut link, stream, why, last, shown_ms, t0, secs);
        crate::win::present::capture().hold_mouse_off(false);
        self.link = Some(link);
        if !self.window.stats_wanted() {
            self.window.set_overlay(None);
        }
        r
    }

    fn recover_on(&mut self, link: &mut Link, stream: &mut Stream, why: Why, last: Option<&Picture>, shown_ms: u64, t0: Instant, secs: Option<u64>) -> Result<bool> {
        let now = || t0.elapsed().as_millis() as u64;
        // Nothing stays held or queued, the motors and the sound are off. The host lets go of held keys itself when the old session ends
        // (SPEC input 1.6); the new session starts with nothing down. After a loss the mouse is free; a bitrate step is over in a moment
        // and keeps the capture (and the system keys that go with it), unless its reopen fails.
        // After a loss the releases are kept: if the old stream comes back, the host still holds those keys and gets them then.
        self.window.release_input();
        let mut held = self.window.take_input();
        let free_mouse = |p: &Player| drop(crate::win::present::post_mouse_capture(p.window.hwnd(), false));
        if matches!(why, Why::Lost(_)) {
            free_mouse(self);
        }
        self.stop_vibration();
        let had_audio = self.audio.is_some();
        if let Some(a) = self.audio.take() {
            link.pace = link.pace + a.pace.lock().unwrap().pace;
        }
        let (step, down) = (matches!(why, Why::Step(_)).then_some(link.kbps), Event::Down { since_ms: shown_ms });
        let (first, last_error) = match why {
            Why::Lost(e) => (down, e),
            Why::Step(k) => {
                link.kbps = k;
                (Event::Step, String::new())
            }
        };
        match step {
            Some(from) => eprintln!("bitrate: {from} to {} kbit/s (the stream is reopened)", link.kbps),
            None => eprintln!("connection lost ({last_error}): reconnecting"),
        }
        // A bitrate step: the host ends the old session when it hears this, and may refuse a resume while that session lives. After a loss nothing is
        // sent: the old stream stays as it is, in case it comes back (below).
        if step.is_some() {
            stream.control.try_disconnect(Duration::from_millis(300));
        }
        let mut tries = Tries::begin(&mut link.machine, now(), first, down, last_error, &link.cancel);
        let mut drawn = None::<Instant>;
        loop {
            tries.check(&link.machine, now())?;
            if !self.window.pump() || self.stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)) || secs.is_some_and(|s| t0.elapsed() >= Duration::from_secs(s)) {
                tries.late();
                return Ok(false);
            }
            drop(self.window.take_input());
            if step.is_some() {
                stream.control.try_disconnect(Duration::ZERO); // again until it is heard; else the host's own 10 s timeout ends the old session
            }
            // Without reconnect (only bitrate steps reopen) a step that failed is the end: no retries were asked for.
            let mut opened = match tries.poll(&mut link.machine, now(), &link.reopen, link.kbps, link.on_loss)? {
                Poll::Open(new) => Some(new),
                Poll::Failed => {
                    free_mouse(self);
                    None
                }
                Poll::Waiting => None,
            };
            if opened.is_none() && step.is_none() && link.heard.back(stream) {
                // The old stream is heard again before a try gave a new one: no reconnect, carry on with it (unless a new one just arrived).
                opened = tries.abandon(&mut link.machine, now());
                if opened.is_none() {
                    eprintln!("the old stream is back: no reconnect");
                    self.resumed(link, stream, had_audio, now(), true)?;
                    reconnect::held_to_host(std::mem::take(&mut held), self.send_input, |p| stream.control.send_input(p))?;
                    return Ok(true);
                }
            }
            if let Some(new) = opened {
                let mut old = std::mem::replace(stream, *new);
                old.control.forget(); // the host has replaced that session: a disconnect now would end the new one
                let seen = old.video.stats();
                link.video = link.video + old.video.finish().unwrap_or(seen);
                let _ = old.audio.finish();
                return self.resumed(link, stream, had_audio, now(), false).map(|()| true);
            }
            if drawn.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) || self.window.resized() {
                drawn = Some(Instant::now());
                self.window.set_overlay(Some(&reconnect::status(step.map(|_| link.kbps), link.machine.progress(now()))));
                if let Some(p) = last.filter(|_| self.window.ready()) {
                    self.window.draw(p)?;
                    self.window.flip()?;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// `stream` is the new one: what belonged to the old one starts again. The decoder and the swap chain stay (the new stream begins with a key frame).
    /// `old`: the old stream is back, not a new one: its session still knows the pads.
    fn resumed(&mut self, link: &mut Link, stream: &mut Stream, had_audio: bool, now_ms: u64, old: bool) -> Result<()> {
        let codec = stream.negotiated.codec;
        if codec != self.decoder.codec {
            self.decoder = Decoder::on_device(self.decoder.device.clone(), codec, self.size.0, self.size.1)?; // (never 10-bit, as in `run_with`)
        }
        self.window.set_touch(stream.negotiated.host_features & 1 != 0);
        if had_audio {
            // A new decoder and a new pacer; the output opens as muted, and with as many channels, as the first one did.
            self.audio = AudioThread::start(self.muted, self.channels).map_err(|e| eprintln!("no audio: {e}")).ok();
            if let Some(t) = &self.audio {
                t.send(super::AudioMsg::Layout(stream.negotiated.layout.clone()));
            }
        }
        if let Some((p, ..)) = self.pads.as_mut().filter(|_| !old) {
            // The new session knows no pad: each one arrives again.
            let rumble = p.rumble;
            *p = crate::pads::Poller::new();
            p.rumble = rumble;
        }
        // What was pressed while the stream was away never reached the host: forget it, so a key still held is sent again when it repeats.
        self.window.release_input();
        drop(self.window.take_input());
        link.fresh();
        if let Some(a) = &mut link.auto {
            a.opened();
        }
        link.machine.on(now_ms, Event::Opened);
        Ok(())
    }
}
