//! The `play` loop: one thread pumps the window, steps the stream, decodes every frame and presents the newest picture.
use super::audio_out::AudioOut;
use super::bench::{qpc_us, Probe};
use super::decode::{Decoder, Picture};
use super::display::DisplayProbe;
use super::opus::Multi;
use super::present::{PresentOpts, Window, HEIGHT, WIDTH};
use crate::audio::PaceStats;
use crate::bench::{Sample, Stages};
use crate::overlay::Rolls;
use crate::stream::{Output, Stream};
use crate::surround::{Layout, Surround};
use crate::video::Codec;
use crate::Result;
use std::path::Path;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

mod recover;
pub use recover::{reopener, tries, Reopen};

#[derive(Debug)]
pub struct Stats {
    pub decoded: u64,
    pub presented: u64,
    pub avg_decode_ms: f64,
    pub codec: Codec,
    /// Audio packets played / dropped by the pacer; None without audio.
    pub audio: Option<PaceStats>,
    /// Channels the audio output was opened with (0: no audio), packets played as gaps for not splitting into the host's streams, and why the
    /// audio did not start or stopped, if it did not or did.
    pub audio_channels: usize,
    pub audio_malformed: u64,
    pub audio_error: Option<String>,
    /// Input packets the window and the controllers made; they were sent to the host only when `Player::send_input` was on.
    pub input_captured: u64,
    pub input_sent: bool,
    /// With `Player::bench`: one sample per PRESENTED picture (the read-back runs after Present, so a picture replaced before its Present has none), and the mean cost of one barcode read-back in microseconds.
    pub bench: Option<(Vec<Sample>, (f64, u64))>,
    /// Decode calls that returned other than exactly one picture: the frame-to-picture match of the stage stamps assumes one.
    pub odd_decodes: u64,
    /// With `Player::bench`: how the swap chain's frame statistics behaved (see `DisplayProbe::notes`).
    pub display: Option<String>,
    /// Bits per sample of the last decoded picture (8 or 10); 0 when none came out.
    pub bit_depth: u8,
    /// The host's last HDR mode message (0x010e) of the stream; None when it sent none. Stored, not acted on.
    pub hdr: Option<crate::control::HdrInfo>,
    /// Reconnects and bitrate steps, with the time they cost (`reopen_with`; all zero without it).
    pub link: crate::reconnect::Totals,
    /// The video totals of the streams a reconnect or a bitrate step replaced: add them to the last stream's.
    pub earlier_video: crate::video::Stats,
    /// The run ended while the stream was lost (window closed or time up during an outage): the last stream is dead, its end says nothing (`reconnect::totals_at_end`).
    pub dead: bool,
    /// With automatic bitrate: the figure the stream ended on, kbit/s.
    pub auto_kbps: Option<u32>,
}

/// The stamps "present" and "packet to present" are measured from: the picture's own (when it came out, its frame's first
/// packet), kept from `prev` when this frame gave no picture. Independent of the bench probe.
fn picture_stamps(prev: (Instant, Option<Instant>), pic: Option<(Instant, Instant)>, want_stats: bool) -> (Instant, Option<Instant>) {
    pic.map_or(prev, |(t_pic, t_first)| (t_pic, want_stats.then_some(t_first)))
}

/// An undisplayed picture: its bench sample, when it came out, and (stats overlay) its frame's first packet.
type Owed = (Option<(u64, Stages)>, Instant, Option<Instant>);

/// Opus decode and WASAPI output on their own thread, so neither can stall presenting. It owns its COM objects: they
/// are made on that thread and never leave it.
struct AudioThread {
    tx: Option<SyncSender<AudioMsg>>,
    thread: Option<JoinHandle<()>>,
    pace: Arc<Mutex<AudioLog>>,
}

enum AudioMsg {
    /// The host's Opus layout, sent once the stream is negotiated; the decoders are rebuilt when it differs from the one in use.
    Layout(Layout),
    /// An audio packet; empty is a gap.
    Packet(Vec<u8>),
}

/// What the audio thread reports: the pacer's counts, the channel count opened, packets played as gaps for being malformed, and why it stopped.
#[derive(Default)]
struct AudioLog {
    pace: PaceStats,
    /// Channels the output was opened with (set when the thread is up).
    channels: usize,
    malformed: u64,
    error: Option<String>,
}

impl AudioThread {
    /// `channels`: `audio_out::channels()` for the first stream (the setting is process-wide and `play_session` puts it back); a reopened
    /// stream's output is the first one's again.
    fn start(muted: bool, channels: usize) -> Result<AudioThread> {
        let (tx, rx) = sync_channel::<AudioMsg>(64); // 320 ms of packets
        let (ready_tx, ready) = sync_channel(1);
        let pace = Arc::new(Mutex::new(AudioLog::default()));
        let pace2 = pace.clone();
        let thread = std::thread::spawn(move || {
            // The layout the surround choice implies, until the host's own arrives (the same one for Apollo).
            let made = Multi::new(Layout::default_for(Surround::from_channels(channels))).and_then(|d| Ok((d, AudioOut::with_channels(muted, channels)?)));
            let (mut decoder, mut out) = match made {
                Ok(x) => x,
                Err(e) => return drop(ready_tx.send(Err(e))),
            };
            pace2.lock().unwrap().channels = out.channels();
            let _ = ready_tx.send(Ok(()));
            for msg in rx {
                let r = match msg {
                    AudioMsg::Layout(l) if l.channels != decoder.layout().channels => Err(format!("the host's layout has {} channels, the output opened {}", l.channels, decoder.layout().channels).into()),
                    AudioMsg::Layout(l) if l != *decoder.layout() => Multi::new(l).map(|d| decoder = d),
                    AudioMsg::Layout(_) => Ok(()),
                    AudioMsg::Packet(p) => decoder.decode(&p).and_then(|pcm| out.write(&pcm)),
                };
                if let Err(e) = r {
                    eprintln!("audio stopped: {e}");
                    pace2.lock().unwrap().error = Some(e.to_string());
                    return;
                }
                let mut log = pace2.lock().unwrap();
                (log.pace, log.malformed) = (out.stats(), decoder.malformed());
            }
        });
        ready.recv()??;
        Ok(AudioThread { tx: Some(tx), thread: Some(thread), pace })
    }

    /// A gap is an empty packet. When the thread is behind and the channel is full the packet is dropped: the video
    /// loop must not wait for audio.
    fn send(&self, msg: AudioMsg) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(msg);
        }
    }
}

impl Drop for AudioThread {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub struct Player {
    // Field order is drop order: the window goes before the decoder's device.
    window: Window,
    decoder: Decoder,
    audio: Option<AudioThread>,
    /// Why there is no audio thread (no Opus decoder, no output device, ...); None when there is one or it was not tried.
    audio_start_error: Option<String>,
    /// Off: captured keyboard, mouse and controller input is only counted. On: it goes to the host (`play --send-input`).
    pub send_input: bool,
    /// The stream size, for a decoder made later.
    size: (u32, u32),
    probe: Option<Probe>,
    display_stats: bool,
    /// Set from outside (`slot::Handle::stop`): the loop ends at its next turn, the same exit as Esc or the seconds running out.
    stop: Option<Arc<AtomicBool>>,
    /// Called once, right after the first picture was presented (`slot::Handle::wait_first_frame`).
    first_frame: Option<Box<dyn FnOnce() + Send>>,
    /// Controller capture (XInput, and Sony pads through Windows.Gaming.Input), polled on the loop's thread; None: off (`play --no-gamepad`).
    pads: Option<(crate::pads::Poller, Instant, super::rawpads::Live)>,
    /// As the audio output was opened: one opened after a reconnect is the same.
    muted: bool,
    channels: usize,
    /// Reconnect and bitrate steps (`reopen_with`); None: a lost stream ends `run`.
    link: Option<recover::Link>,
}

impl Player {
    /// Opens the decoder and the window (the stream's size); do it before starting the stream so no frame waits for them.
    /// With `hevc` it tries the HEVC decoder first and says why it fell back to H.264 when there is none: see `hevc`.
    /// `muted` opens the audio output at session volume 0. With no usable audio device the video plays on without sound.
    pub fn new(muted: bool, hevc: bool) -> Result<Player> {
        Self::sized(muted, hevc, WIDTH, HEIGHT)
    }

    /// `new` for a stream of `width` x `height`.
    pub fn sized(muted: bool, hevc: bool, width: u32, height: u32) -> Result<Player> {
        Self::open(muted, hevc, width, height, false, PresentOpts::default())
    }

    /// `sized` for benchmark mode: the window is created topmost (see `Window::new_topmost`); call `bench` next.
    pub fn sized_bench(muted: bool, hevc: bool, width: u32, height: u32) -> Result<Player> {
        Self::open(muted, hevc, width, height, true, PresentOpts::default())
    }

    /// `sized` with the presentation experiments of `opts`.
    pub fn sized_with(muted: bool, hevc: bool, width: u32, height: u32, opts: PresentOpts) -> Result<Player> {
        Self::open(muted, hevc, width, height, false, opts)
    }

    /// `sized_bench` with the presentation experiments of `opts`.
    pub fn sized_bench_with(muted: bool, hevc: bool, width: u32, height: u32, opts: PresentOpts) -> Result<Player> {
        Self::open(muted, hevc, width, height, true, opts)
    }

    fn open(muted: bool, hevc: bool, width: u32, height: u32, topmost: bool, opts: PresentOpts) -> Result<Player> {
        let decoder = if opts.ten_bit {
            // 10-bit has no H.264 fallback: no Main10 decoder is an error.
            Decoder::new_with(Codec::Hevc, width, height, true).map_err(|e| format!("10-bit: this PC cannot decode HEVC Main10: {e}"))?
        } else {
            let hevc_decoder = hevc.then(|| Decoder::new(Codec::Hevc, width, height).map_err(|e| eprintln!("no HEVC decode on this PC, using H.264: {e}"))).and_then(|r| r.ok());
            match hevc_decoder {
                Some(d) => d,
                None => Decoder::new(Codec::H264, width, height)?,
            }
        };
        let channels = super::audio_out::channels();
        let (audio, audio_start_error) = match AudioThread::start(muted, channels) {
            Ok(a) => (Some(a), None),
            Err(e) => {
                eprintln!("no audio: {e}");
                (None, Some(e.to_string()))
            }
        };
        let window = if topmost { Window::new_topmost_with(&decoder, width, height, opts)? } else { Window::with_options(&decoder, width, height, opts)? };
        Ok(Player { window, decoder, audio, audio_start_error, send_input: false, size: (width, height), probe: None, display_stats: false, stop: None, first_frame: None, pads: Some((crate::pads::Poller::new(), Instant::now(), Default::default())), muted, channels, link: None })
    }

    /// Benchmark mode: every decoded frame is read for the barcode `examples/bench_pattern.rs` draws at the top-left of
    /// a `desktop`-sized host screen. The window is moved below y = 100 (and shrunk to fit) so it never covers the
    /// real pattern: the host captures this window too, and a covered or copied pattern would be read instead.
    /// Fullscreen (`--fullscreen`) covers the pattern, so the window stays where it is and the barcodes read are our own
    /// picture's: no desktop-to-... latency then, but every figure that starts at the first packet works.
    pub fn bench(&mut self, desktop: (u32, u32)) -> Result<()> {
        self.read_barcode(desktop);
        if self.window.is_fullscreen() {
            if let Some(p) = &mut self.probe {
                p.host_stamp = false;
            }
            return Ok(());
        }
        self.park()
    }

    /// The barcode read-back of `bench` alone: window placement and everything else stay as they are (the lab demo uses it to
    /// see that the pattern is in the captured picture).
    pub fn read_barcode(&mut self, desktop: (u32, u32)) {
        self.probe = Some(Probe::new(self.decoder.device.clone(), desktop));
    }

    /// The loop also ends when this becomes true (checked once per turn).
    pub fn set_stop(&mut self, stop: Arc<AtomicBool>) {
        self.stop = Some(stop);
    }

    pub fn on_first_frame(&mut self, f: Box<dyn FnOnce() + Send>) {
        self.first_frame = Some(f);
    }

    /// The window's raw HWND value.
    pub fn hwnd(&self) -> isize {
        self.window.hwnd()
    }

    /// `play --no-gamepad`: controllers are not read at all.
    pub fn no_gamepads(&mut self) {
        self.pads = None;
    }

    /// `play --no-rumble`: the arrival does not claim rumble and the host's rumble messages are ignored.
    pub fn no_rumble(&mut self) {
        if let Some((p, ..)) = &mut self.pads {
            p.rumble = false;
        }
    }

    /// `play --stats`: the stats overlay starts on (Ctrl+Alt+S toggles it).
    pub fn show_stats(&self) {
        self.window.set_stats_wanted(true);
    }

    /// `play --capture-mouse` (see `mousecap`).
    pub fn capture_mouse_on_focus(&self) {
        self.window.arm_mouse_capture();
    }

    /// `play --reverse-scroll`, `--swap-mouse-buttons`, `--mouse absolute`.
    pub fn mouse_options(&self, reverse_scroll: bool, swap_buttons: bool, absolute: bool) {
        self.window.set_mouse_options(reverse_scroll, swap_buttons, absolute);
    }

    /// Only the window placement of `bench`, without the barcode read-back.
    pub fn park(&self) -> Result<()> {
        self.window.park_below(100)
    }

    /// With `bench`: read the swap chain's frame statistics and GPU event queries (`--display-stats`); off, the benchmark
    /// is exactly what it was without them.
    pub fn display_stats(&mut self) -> Result<()> {
        if self.probe.is_none() {
            return Err("--display-stats needs --bench".into());
        }
        self.display_stats = true;
        self.window.set_gpu_timing()
    }

    /// Whether tearing was asked for and granted by the system.
    pub fn tearing_granted(&self) -> bool {
        self.window.tearing_granted()
    }

    /// Borderless fullscreen from the first frame (`--fullscreen`); call before `bench`.
    pub fn fullscreen(&mut self) {
        self.window.enter_fullscreen();
    }

    /// Present waits for the refresh (default: it does not).
    pub fn set_vsync(&mut self, on: bool) {
        self.window.set_vsync(on);
    }

    /// Swaps the decoder for `codec` on the window's device: an error (no decoder) now, not after the host has started a session.
    pub fn use_codec(&mut self, codec: Codec) -> Result<()> {
        self.decoder = Decoder::on_device(self.decoder.device.clone(), codec, self.size.0, self.size.1)?;
        Ok(())
    }

    /// Whether HEVC can be decoded here: put it in `StreamConfig::hevc`.
    pub fn hevc(&self) -> bool {
        self.decoder.codec == Codec::Hevc
    }

    /// Plays until the window is closed or `secs` have passed. With `shot` and `secs` a screenshot of a presented
    /// frame is saved about 1 s before the end (3 s in without `secs`).
    pub fn run(&mut self, stream: &mut Stream, secs: Option<u64>, shot: Option<&Path>) -> Result<Stats> {
        let shot_at = Duration::from_secs(secs.map_or(3, |s| s.saturating_sub(1)));
        let mut shot = shot;
        let r = self.run_with(stream, secs, |t, w| match shot {
            Some(path) if t >= shot_at => {
                shot = None;
                w.screenshot(path)
            }
            _ => Ok(()),
        });
        self.stop_vibration(); // an error exit too: the caller's `finish` can take seconds
        self.release_on_exit(stream);
        r
    }

    /// Key, button and finger ups for what the host still holds, after an error exit too (a `?` in `run_with` skips its own release). Best effort: a send on a
    /// dead control channel fails and is ignored (the send only queues, it does not wait). A panic skips it (no network send belongs in a Drop).
    fn release_on_exit(&mut self, stream: &mut Stream) {
        self.window.release_input();
        let packets = self.window.take_input();
        if self.send_input {
            let _ = packets.iter().try_for_each(|p| stream.control.send_input(p));
        }
    }

    /// Every motor that is on is stopped (once).
    fn stop_vibration(&mut self) {
        if let Some((p, ..)) = &mut self.pads {
            p.stop_all();
            p.flush(&mut super::pads::set_vibration);
        }
    }

    /// `run`, calling `each` with the time since the start and the window after every drawn picture, before it is
    /// shown: the back buffer holds that picture, so `Window::screenshot` saves it. Tests drive the window from here.
    pub fn run_with(&mut self, stream: &mut Stream, secs: Option<u64>, mut each: impl FnMut(Duration, &mut Window) -> Result<()>) -> Result<Stats> {
        let mut codec = stream.negotiated.codec;
        if codec != self.decoder.codec {
            // The host did not offer HEVC: same device, so the window's pictures stay valid.
            self.decoder = Decoder::on_device(self.decoder.device.clone(), codec, self.size.0, self.size.1)?; // (never 10-bit: the handshake refuses H.264 then)
        }
        self.window.set_touch(stream.negotiated.host_features & 1 != 0);
        self.window.set_esc_closes(!self.send_input);
        if let Some(t) = &self.audio {
            t.send(AudioMsg::Layout(stream.negotiated.layout.clone()));
        }
        let t0 = Instant::now();
        let (mut decoded, mut presented, mut decode_time, mut odd_decodes) = (0, 0, Duration::ZERO, 0);
        let mut last: Option<Picture> = None;
        let mut captured = 0;
        let mut disp = (self.probe.is_some() && self.display_stats).then(DisplayProbe::default);
        let count_behind = disp.is_some();
        // Newest decoded picture not yet presented (its bench sample and when it came out): it stays owed while a waitable
        // swap chain is not ready, and a newer picture replaces it (never presented).
        let mut owed: Option<Owed> = None;
        let mut warned_av1 = false;
        let mut rfi_skipped = 0u32; // frames skipped while waiting
        let mut rfi_wait = false; // RFI on and a decode failed: frames are skipped until the IDR frame this asked for
        // The stats overlay (off by default): rolling windows are only fed while it is on.
        let (mut overlay_on, mut last_refresh, mut rolls) = (false, Instant::now(), Rolls::new());
        let (mut last_check, mut topmost_lost) = (Instant::now(), false);
        // When the last picture was shown (ms since `t0`), and whether the loop ended with the stream lost (nothing can be sent on it).
        let (mut shown_ms, mut dead) = (0, false);
        let _over = self.link.as_mut().map(|l| l.begin());
        while self.window.pump() && !self.stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)) && secs.is_none_or(|s| t0.elapsed() < Duration::from_secs(s)) {
            if let Err(e) = self.forward_input(stream, &mut captured) {
                // A send only fails on a dead control connection: with a reconnect to come, `step` reports that below.
                if !self.link.as_ref().is_some_and(|l| l.on_loss) {
                    return Err(e);
                }
            }
            let want_stats = self.window.stats_wanted();
            if want_stats != overlay_on {
                overlay_on = want_stats;
                rolls = Rolls::new();
                last_refresh = Instant::now() - Duration::from_secs(1); // show at once
                if !want_stats {
                    self.window.set_overlay(None);
                }
            }
            // Benchmark mode: the grab must see the window, so keep it on top and say once when that was lost.
            if self.probe.is_some() && !self.window.is_fullscreen() && last_check.elapsed() >= Duration::from_millis(500) {
                last_check = Instant::now();
                if self.window.reassert_topmost() && !topmost_lost {
                    topmost_lost = true;
                    eprintln!("bench: the window lost its topmost state at {:.1} s (hung: {}); put back", t0.elapsed().as_secs_f64(), self.window.hung());
                }
            }
            let (mut newest, mut failed): (Option<Picture>, Result<()>) = (None, Ok(()));
            let mut newest_meta = None;
            let mut newest_first = None;
            let mut newest_pic = Instant::now();
            let mut turn_frames = 0u16;
            // A picture is owed because the waitable swap chain had no free slot: wait on the swap chain itself (bounded, a
            // little over a 60 Hz refresh), take the slot, then only drain what already arrived (zero wait) and present the
            // newest picture. A timer-based wait would round up to the Windows timer tick.
            let mut slot = false;
            let wait = if owed.is_some() {
                // A window message or input wakes it early: the turn then runs normally (newest frame still wins) and waits again.
                slot = self.window.wait_ready(20) == super::present::Waited::Slot;
                Duration::ZERO
            } else {
                Duration::from_millis(5)
            };
            let rfi_on = stream.negotiated.rfi.is_some();
            let mut rfi_failed = false; // ask for an IDR frame after this turn
            let stepped = stream.step_for(wait, |o| {
                let f = match o {
                    Output::Frame(f) => f,
                    Output::Audio(a) => {
                        if let Some(t) = &self.audio {
                            t.send(AudioMsg::Packet(a.data));
                        }
                        return;
                    }
                };
                if failed.is_err() {
                    return;
                }
                if f.is_idr() {
                    (rfi_wait, rfi_skipped) = (false, 0);
                }
                if rfi_wait {
                    // The IDR frame asked for may itself have been lost: ask again now and then, or the picture stays frozen.
                    rfi_skipped += 1;
                    rfi_failed |= ask_again(rfi_skipped);
                    return;
                }
                if self.decoder.codec == Codec::Av1 && f.is_idr() && !warned_av1 && !crate::av1::is_key_start(&f.data) {
                    warned_av1 = true;
                    eprintln!("AV1: key frame {} has no sequence header OBU ({} bytes): the decoder may refuse it", f.index, f.data.len());
                }
                let t = Instant::now();
                match self.decoder.decode(&f.data) {
                    Ok(pics) => {
                        let t_pic = Instant::now();
                        odd_decodes += u64::from(pics.len() != 1);
                        decode_time += t_pic - t; // before the bench read-back
                        if want_stats {
                            let now = t0.elapsed().as_secs_f64();
                            rolls.decode.push(now, (t_pic - t).as_secs_f64() * 1000.0);
                            if f.host_100us > 0 {
                                rolls.host.push(now, f64::from(f.host_100us) / 10.0);
                            }
                        }
                        let t_decoded = if self.probe.is_some() { qpc_us() } else { 0 };
                        let mut stages = Stages::new(&f, t, t_pic);
                        if count_behind {
                            stages.behind = turn_frames;
                            turn_frames = turn_frames.saturating_add(1);
                        }
                        // A picture's own stamps (never those of a frame that gave none): present and packet-to-present are measured from them.
                        (newest_pic, newest_first) = picture_stamps((newest_pic, newest_first), (!pics.is_empty()).then_some((t_pic, f.t_first)), want_stats);
                        // The barcode of the newest picture is read AFTER it is presented (below), not here.
                        if self.probe.is_some() && !pics.is_empty() {
                            newest_meta = Some((t_decoded, stages));
                        }
                        decoded += pics.len() as u64;
                        newest = pics.into_iter().next_back().or(newest.take());
                    }
                    // With RFI the frame after a recovery frame may reference what the decoder never got: not the end of the session, an IDR frame mends it.
                    Err(_) if rfi_on => (rfi_wait, rfi_failed) = (true, true),
                    Err(e) => failed = Err(e),
                }
            });
            // The stream is gone for a network reason, the host is silent, or the bitrate must change: reopen it, keeping the window and its picture.
            let away = match stepped {
                Err(e) if crate::reconnect::starts_outage(self.link.as_ref().is_some_and(|l| l.on_loss), &e) => Some(recover::Why::Lost(e.to_string())),
                Err(e) => return Err(e),
                Ok(()) => None,
            };
            failed?;
            if rfi_failed {
                stream.request_idr()?;
            }
            if let Some(why) = away.or_else(|| self.link.as_mut().and_then(|l| l.watch(stream))) {
                last = newest.or(last.take());
                if !self.recover(stream, why, last.as_ref(), shown_ms, t0, secs)? {
                    dead = true;
                    break;
                }
                (codec, owed, rolls) = (stream.negotiated.codec, None, Rolls::new());
                continue;
            }
            if newest.is_some() {
                owed = Some((newest_meta, newest_pic, newest_first));
            }
            last = newest.or(last.take());
            // A new picture, or the window changed size under a still one: draw it again at the new size.
            if let Some(p) = last.as_ref().filter(|_| owed.is_some() || self.window.resized()) {
                if slot || self.window.ready() {
                    let drawing = Instant::now();
                    self.window.draw(p)?;
                    each(t0.elapsed(), &mut self.window)?;
                    self.window.flip()?;
                    if let Some((meta, t_pic, t_first)) = owed.take() {
                        presented += 1;
                        shown_ms = t0.elapsed().as_millis() as u64;
                        if let Some(l) = &mut self.link {
                            l.machine.on(shown_ms, crate::reconnect::Event::Picture);
                        }
                        let (t_flipped, present_us) = (qpc_us(), t_pic.elapsed().as_micros() as u32);
                        if let Some(f) = self.first_frame.take() {
                            f();
                        }
                        if let (true, Some(first)) = (want_stats, t_first) {
                            let now = t0.elapsed().as_secs_f64();
                            rolls.present.push(now, f64::from(present_us) / 1000.0);
                            rolls.packet.push(now, first.elapsed().as_secs_f64() * 1000.0);
                        }
                        // The read-back copy is queued after Present returned (its Map comes later, without waiting): it is not in the presented chain. The
                        // picture is still held by `last`. A picture decoded but replaced before it was presented gets no sample.
                        let sample = match (&mut self.probe, meta) {
                            (Some(pr), Some((t_decoded, stages))) => Some(pr.read(p, t_decoded, stages)?),
                            _ => None,
                        };
                        if let (Some(p), Some(i)) = (&mut self.probe, sample) {
                            p.samples[i].t_presented = Some(t_flipped);
                            p.samples[i].st.present = Some(present_us);
                            if self.window.is_waitable() {
                                p.samples[i].st.owed_wait = Some(drawing.saturating_duration_since(t_pic).as_micros() as u32);
                            }
                            if let Some(d) = &mut disp {
                                d.presented(&self.window, i, &mut p.samples);
                            }
                        }
                    }
                }
            }
            if let (Some(d), Some(p)) = (&mut disp, &mut self.probe) {
                d.poll(&self.window, &mut p.samples);
            }
            // (a failed draw has turned the overlay off: not rebuilt in the same turn)
            if want_stats && self.window.stats_wanted() && last_refresh.elapsed() >= Duration::from_millis(500) {
                last_refresh = Instant::now();
                let v = stream.video.stats();
                let (earlier, more) = self.link.as_ref().map_or((Default::default(), String::new()), |l| (l.video, crate::reconnect::summary(&l.machine.totals, l.auto_kbps())));
                let v = v + earlier;
                let text = rolls.text(t0.elapsed().as_secs_f64(), self.size, &format!("{codec:?}"), &v, stream.control.rtt_ms(), true);
                self.window.set_overlay(Some(&if more.is_empty() { text } else { format!("{text}\n{more}") }));
            }
        }
        self.window.release_input();
        if !dead {
            self.forward_input(stream, &mut captured)?;
        }
        self.stop_vibration(); // after the last turn: a rumble message that arrived in it must not leave a motor on
        if let Some(p) = &mut self.probe {
            p.poll(true)?;
            eprintln!("read-back: {} of {} copies skipped (ring slot still busy)", p.skipped, p.samples.len());
        }
        // The last presents are shown a refresh or two after the loop ends.
        if let (Some(d), Some(p)) = (&mut disp, &mut self.probe) {
            for _ in 0..3 {
                std::thread::sleep(Duration::from_millis(20));
                d.poll(&self.window, &mut p.samples);
            }
        }
        let (totals, earlier_video, earlier_pace, auto_kbps) = self.link.as_ref().map_or_else(Default::default, |l| (l.machine.totals, l.video, l.pace, l.auto_kbps()));
        Ok(Stats { link: totals, earlier_video, dead, auto_kbps, decoded, presented, avg_decode_ms: decode_time.as_secs_f64() * 1000.0 / decoded.max(1) as f64, codec, audio: crate::reconnect::pace_total(earlier_pace, self.audio.as_ref().map(|a| a.pace.lock().unwrap().pace)), audio_channels: self.audio.as_ref().map_or(0, |a| a.pace.lock().unwrap().channels), audio_malformed: self.audio.as_ref().map_or(0, |a| a.pace.lock().unwrap().malformed), audio_error: self.audio.as_ref().and_then(|a| a.pace.lock().unwrap().error.clone()).or(self.audio_start_error.clone()), input_captured: captured, input_sent: self.send_input, odd_decodes, display: disp.map(|d| format!("{}; GPU time of the blit {}", d.notes(), crate::bench::gpu_note(self.window.gpu_blit_us()))), bench: self.probe.take().map(|p| (p.read_us(), p.skipped, p.samples)).map(|(r, k, s)| (s, (r, k))), bit_depth: last.as_ref().map_or(0, |p| p.bit_depth), hdr: stream.hdr_mode() })
    }

    /// The sink for the window's input packets: counted, and sent only with `send_input`.
    fn forward_input(&mut self, stream: &mut Stream, captured: &mut u64) -> Result<()> {
        let mut packets = self.window.take_input();
        if let Some((poller, t0, live)) = &mut self.pads {
            poller.send_input = self.send_input;
            // `turn` first: it learns that the window lost the front, so a rumble message of the same turn is not switched on and straight off.
            packets.extend(poller.turn(t0.elapsed().as_millis() as u64, self.window.foreground(), live));
            for (c, low, high) in stream.take_rumble() {
                poller.rumble(c, low, high);
            }
            poller.flush(&mut super::pads::set_vibration);
        }
        crate::pads::deliver(packets, captured, self.send_input, |p| stream.control.send_input(p))
    }
}

/// A pad must never go on buzzing: every way out of the loop, an error or a panic included, ends here.
impl Drop for Player {
    fn drop(&mut self) {
        self.stop_vibration();
    }
}

/// After a decode failure with RFI on, frames are skipped until an IDR frame; the request is repeated after this many skipped frames (a second at 60 fps).
const RFI_REASK_FRAMES: u32 = 60;

/// Whether the `skipped`th frame skipped while waiting for the IDR frame is the time to ask for it again.
fn ask_again(skipped: u32) -> bool {
    skipped > 0 && skipped.is_multiple_of(RFI_REASK_FRAMES)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_idr_frame_is_asked_for_again_every_sixty_skipped_frames() {
        let asks: Vec<u32> = (0..=200).filter(|&n| super::ask_again(n)).collect();
        assert_eq!(asks, [60, 120, 180]);
    }

    use super::*;

    #[test]
    fn present_is_measured_from_the_picture_not_the_turn_start() {
        let turn = Instant::now();
        let (t_first, t_pic) = (turn + Duration::from_millis(1), turn + Duration::from_millis(4));
        assert_eq!(picture_stamps((turn, None), Some((t_pic, t_first)), true), (t_pic, Some(t_first)));
        assert_eq!(picture_stamps((turn, None), Some((t_pic, t_first)), false), (t_pic, None), "no probe or overlay needed for the picture stamp");
    }

    #[test]
    fn a_frame_without_a_picture_lends_nothing() {
        let turn = Instant::now();
        let kept = (turn + Duration::from_millis(2), Some(turn));
        assert_eq!(picture_stamps(kept, None, true), kept);
    }
}
