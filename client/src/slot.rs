//! The Solinear slot: start and stop a stream from another program (instead of launching Moonlight). See SLOT.md.
//! One stream per process: the window, the mouse capture, the stats flag and the session volume are process-wide.
use crate::http::Net;
use crate::session::{self, StreamConfig};
use crate::video::Codec;
use crate::win::play::Player;
use crate::win::present::PresentOpts;
use crate::{apps, identity, rtsp, stream, Result};
use rand::rngs::OsRng;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecChoice {
    /// HEVC when this PC and the host both can, else H.264 (`play --codec auto`).
    Auto,
    H264,
    /// An error from `start` when either side cannot.
    Hevc,
    /// An error from `start` when this PC has no AV1 decoder (the AV1 Video Extension) or the host does not offer AV1. 8-bit only: `check` refuses `ten_bit`.
    Av1,
}

/// What `play` takes on its command line; `Default` is `play` without options.
#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    /// The host's HTTP port (47989 on Sunshine and Apollo).
    pub port: u16,
    /// App title or id, as `play`'s argument.
    pub app: String,
    /// Where the client identity and the pinned host certificate are (`solclient pair` writes them); None = `identity::home()`.
    pub state_dir: Option<PathBuf>,
    /// The stream's size; the bitrate follows from size and fps as in `play` unless `bitrate_kbps` is set.
    pub size: (u32, u32),
    pub fps: u32,
    pub codec: CodecChoice,
    pub vsync: bool,
    pub muted: bool,
    /// 0.0 to 1.0, set before the audio output opens; None leaves the process's session volume as it is. Process-wide.
    pub volume: Option<f32>,
    /// Open the window on the first non-primary monitor.
    pub secondary: bool,
    pub fullscreen: bool,
    /// Off: keyboard, mouse and controller input is only counted. On: it goes to the host.
    pub send_input: bool,
    /// Read controllers (XInput, and Sony DualSense / DualShock 4 through Windows.Gaming.Input) while the stream window is in front (`play --no-gamepad` turns it off). Like keyboard and mouse, their packets go to the
    /// host only with `send_input`; without it they are only counted. Rumble (`rumble`) drives the pads' motors from the host's messages.
    pub gamepads: bool,
    /// Claim rumble for the pads and drive their motors from the host's rumble messages (only with `gamepads` and `send_input`: the host knows a pad only from its arrival). Default on.
    pub rumble: bool,
    /// OFF by default (needs one hands-on check before that changes). While the mouse is captured, Win and Alt+Tab (also Alt+Esc, Ctrl+Esc) go to the host
    /// instead of Windows: a low-level keyboard hook, installed only during the capture, on its own thread (`play --system-keys`). Like all input, they reach
    /// the host only with `send_input`.
    pub capture_system_keys: bool,
    pub capture_mouse: bool,
    /// `play --mouse absolute`: the "remote desktop" mouse. The pointer stays free (never captured, Ctrl+Alt+G and --capture-mouse do nothing) and every move over
    /// the picture goes to the host as an absolute position, clamped to the picture's edge outside it. Off (relative, the default): as before, captured on request, relative moves.
    /// Ctrl+Alt+Shift+M switches at run time.
    pub absolute_mouse: bool,
    /// `play --reverse-scroll`: vertical wheel direction flipped (the horizontal one is left as it is).
    pub reverse_scroll: bool,
    /// `play --swap-mouse-buttons`: left and right exchanged.
    pub swap_mouse_buttons: bool,
    pub stats: bool,
    /// The video packet size announced to the host: a multiple of 16 from 512 to 1392 (default 1392; 1184 for a 1280-byte path).
    pub packet_size: usize,
    /// Video bitrate in kbit/s, 1000 to 150000 (Solinear's own bounds). None: from size and fps, 10 Mbit/s at 720p60 and proportional to the pixel rate.
    pub bitrate_kbps: Option<u32>,
    /// Quit the host's session when the stream ends (default). Off: NO way out of the stream quits (stop, error or panic) and the app keeps
    /// running on the host; the next `start` resumes it, and a caller that gives up must itself send `session::quit` (through `http::Net::paired`).
    pub quit_on_stop: bool,
    /// End by itself after this many seconds; None = until `stop` or the window is closed.
    pub seconds: Option<u64>,
    /// OFF by default. 10-bit SDR (`play --10bit`): the host is asked for a 10-bit HEVC Main10 stream, decoded as P010 and converted to the 8-bit SDR window. It is HEVC only
    /// (with `CodecChoice::H264` `check` refuses; with Auto it is HEVC or an error, never H.264), and refused with a clear error when this PC cannot decode Main10 or the host's codec
    /// support lacks it. Not HDR: the window and what it shows stay SDR.
    pub ten_bit: bool,
    /// Audio layout (`play --audio stereo|5.1|7.1`), default stereo. Always normal quality. The output device mixes down by itself when it has fewer channels.
    pub audio: crate::surround::Surround,
    /// OFF by default: it sends the PC's clipboard text to the host. On (`play --clipboard`) and when the host gives this client the clipboard
    /// permission, text is synced with the host's clipboard at the window's focus changes (see clip.rs; NOTES "Clipboard and one-step pairing").
    pub clipboard: bool,
    /// OFF by default until the live tests have passed (`play --reconnect` turns it on). When the network goes away (nothing from the host for 6 s, or the control connection dies; NOT when the
    /// host ends the session itself) the window stays with its last picture and a "reconnecting" line, and the app is resumed as soon as the host answers again;
    /// after 30 s without it, or at the sixth loss in five minutes, the stream ends with an Err as before. Input is released and dropped meanwhile.
    pub reconnect: bool,
    /// OFF by default (`play --bitrate auto`). The bitrate follows the loss: down on loss that lasts, up again after a long clean stretch, never above
    /// `bitrate_kbps` (or the size-and-fps figure) and not below 2000. Each step reopens the stream (a short hitch, not measured yet).
    /// With `reconnect` off a step whose reopen fails ends the stream.
    pub bitrate_auto: bool,
    /// Full range (0-255) colour, ON by default (`play --range full`; `--range limited` asks the host for 16-235): the ANNOUNCE says so and the video processor reads the stream as such. 8-bit only, 10-bit stays limited.
    pub full_range: bool,
    /// OFF by default (`play --rfi`): ask the host to repair a loss from an older good picture instead of a full new one (reference frame invalidation; not yet run against a host).
    pub rfi: bool,
}

impl Default for Config {
    fn default() -> Config {
        Config { host: String::new(), port: 47989, app: "Desktop".into(), state_dir: None, size: (1280, 720), fps: 60, codec: CodecChoice::Auto, vsync: false, muted: false, volume: None, secondary: false, fullscreen: false, send_input: false, gamepads: true, rumble: true, capture_system_keys: false, capture_mouse: false, absolute_mouse: false, reverse_scroll: false, swap_mouse_buttons: false, stats: false, packet_size: session::DEFAULT_PACKET_SIZE, bitrate_kbps: None, quit_on_stop: true, seconds: None, ten_bit: false, audio: Default::default(), clipboard: false, reconnect: false, bitrate_auto: false, full_range: true, rfi: false }
    }
}

/// What a finished stream reports.
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    pub codec: Codec,
    pub frames_received: u64,
    pub frames_dropped: u64,
    pub fec_recovered: u64,
    /// Bytes of video datagrams received, headers and FEC parity included.
    pub video_bytes: u64,
    pub decoded: u64,
    pub presented: u64,
    /// Mean decode time per frame, ms (decoder input to picture).
    pub avg_decode_ms: f64,
    /// Input packets the window and the controllers made; they went to the host only with `send_input`.
    pub input_captured: u64,
    /// The host took our `/resume` (the app was already running), not a fresh `/launch`.
    pub resumed: bool,
    /// Audio packets the pacer played, the channel count the output was opened with (0: no audio) and why the audio did not start or stopped.
    pub audio_played: u64,
    pub audio_channels: usize,
    pub audio_error: Option<String>,
    /// Reconnects after a network loss and automatic bitrate steps, with the milliseconds each kind cost (last picture before to first picture after).
    pub link: crate::reconnect::Totals,
    /// With `bitrate_auto`: the bitrate the stream ended on, kbit/s.
    pub auto_kbps: Option<u32>,
}

static RUNNING: AtomicBool = AtomicBool::new(false);

/// Holds the one-stream-per-process slot; dropping it (when the stream thread is done, window and session gone) frees it.
struct Slot;

impl Slot {
    fn take() -> Result<Slot> {
        RUNNING.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).map_err(|_| "a stream is already running in this process (one at a time)")?;
        Ok(Slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// The first-frame signal: set once by the play loop at the first Present, and the end of the stream releases waiters that never got it.
#[derive(Default)]
pub struct Signal {
    /// (a picture was presented, the stream is over)
    state: Mutex<(bool, bool)>,
    /// The stream window's HWND while it exists, else 0 (cleared when the window is dropped, before the quit; the end of the stream clears it too).
    hwnd: std::sync::atomic::AtomicIsize,
    cv: Condvar,
}

impl Signal {
    fn set(&self, first: bool, ended: bool) {
        if ended {
            self.hwnd.store(0, Ordering::SeqCst);
        }
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (s.0, s.1) = (s.0 || first, s.1 || ended);
        self.cv.notify_all();
    }

    fn first(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).0
    }

    fn wait(&self, timeout: std::time::Duration) -> bool {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.cv.wait_timeout_while(s, timeout, |s| !s.0 && !s.1).unwrap_or_else(|e| e.into_inner()).0 .0
    }
}

pub struct Handle {
    stop: Arc<AtomicBool>,
    signal: Arc<Signal>,
    thread: Option<JoinHandle<Result<Stats>>>,
}

impl Handle {
    /// Asks the stream to end; returns at once, and again is harmless. The loop ends at its next turn, the session is quit and the window,
    /// the cursor clip and the hidden cursor are given back, as when Esc is pressed.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// The stream window's raw HWND value: Some from when `start` returns until the loop ends (Esc, `stop`, the end of the stream), None from
    /// then on, so before the window is closed and before the quit, while `is_running()` is still true. A small race remains (the window can close between your read and
    /// your use): use it promptly; a stale value fails harmlessly (`IsWindow` false) unless Windows reused the value. The window belongs to the
    /// stream thread: read its rect, position your own windows relative to it or bring it forward, but never destroy or subclass it.
    pub fn hwnd(&self) -> Option<isize> {
        Some(self.signal.hwnd.load(Ordering::SeqCst)).filter(|&h| h != 0)
    }

    fn window(&self) -> Result<isize> {
        self.hwnd().ok_or_else(|| "the stream window is gone".into())
    }

    /// Borderless fullscreen on the monitor the window is on (Alt+Enter's toggle; no mode switch) or back to the windowed placement. Does nothing
    /// when it already is so; the stream thread does it at its next turn (a few ms). Err when the window is gone.
    pub fn set_fullscreen(&self, on: bool) -> Result<()> {
        self.window()?;
        crate::win::present::want_fullscreen(on);
        Ok(())
    }

    /// The stats overlay on or off (the flag Ctrl+Alt+S flips). Err when the window is gone.
    pub fn set_stats(&self, on: bool) -> Result<()> {
        self.window()?;
        crate::win::present::set_stats(on);
        Ok(())
    }

    pub fn stats(&self) -> bool {
        crate::win::present::stats_on()
    }

    /// Mouse capture (Ctrl+Alt+G's, `--capture-mouse`'s code, run on the window's thread). On: captures at once only if the window HAS the focus;
    /// otherwise it is armed and starts at the window's first focus (as `--capture-mouse`: nothing is taken, clipped or hidden while another app
    /// has the focus, and the focus is never taken). Off: releases, and cancels an arming. Err when the window is gone. Raw mouse input goes to
    /// the host only with `send_input`.
    pub fn set_mouse_capture(&self, on: bool) -> Result<()> {
        crate::win::present::post_mouse_capture(self.window()?, on)
    }

    /// True once the first picture has been presented. Never blocks.
    pub fn first_frame(&self) -> bool {
        self.signal.first()
    }

    /// Waits until the first picture has been presented (true), the timeout passes or the stream ends first (false).
    pub fn wait_first_frame(&self, timeout: std::time::Duration) -> bool {
        self.signal.wait(timeout)
    }

    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Waits for the stream to end (it does not ask it to). Errors after `start` returned (the host died, a decode failure, a panic
    /// on the stream thread) come back here.
    pub fn wait(mut self) -> Result<Stats> {
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(r)) => r,
            _ => Err("the stream thread panicked".into()),
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Refuses what cannot work, before anything starts: an empty host or app, zero size or fps, a volume outside 0..1, a bad packet size, a bad
/// SOLCLIENT_RX_OPT.
pub fn check(c: &Config) -> Result<()> {
    if c.host.is_empty() || c.app.is_empty() {
        return Err("no host or no app".into());
    }
    if c.size.0 == 0 || c.size.1 == 0 || c.fps == 0 {
        return Err("size and fps must not be zero".into());
    }
    if c.volume.is_some_and(|v| !(0.0..=1.0).contains(&v)) {
        return Err("volume must be between 0 and 1".into());
    }
    session::check_packet_size(c.packet_size)?;
    if c.ten_bit && c.codec == CodecChoice::H264 {
        return Err(session::TEN_BIT_NEEDS_HEVC.into());
    }
    if c.ten_bit && c.codec == CodecChoice::Av1 {
        return Err("10-bit video is HEVC only here: AV1 is 8-bit (leave --10bit off, or use HEVC)".into());
    }
    if let Some(b) = c.bitrate_kbps {
        session::check_bitrate(b)?;
    }
    crate::rxopt::from_env()?; // a misspelt SOLCLIENT_RX_OPT stops here, before anything starts
    Ok(())
}

/// The bitrate a stream asks for: the configured one, else the formula below.
pub fn effective_bitrate(c: &Config) -> u32 {
    c.bitrate_kbps.unwrap_or_else(|| bitrate_kbps(c.size, c.fps))
}

/// Bitrate for a stream: 10 Mbit/s at 1280x720x60, scaling with pixels per second (u64 maths: no overflow).
pub fn bitrate_kbps(size: (u32, u32), fps: u32) -> u32 {
    (10_000.0 * (u64::from(size.0) * u64::from(size.1) * u64::from(fps)) as f64 / (1280.0 * 720.0 * 60.0)) as u32
}

fn quit_if(want: bool, quit: impl FnOnce() -> Result<()>) -> Result<()> {
    if want {
        quit()
    } else {
        Ok(())
    }
}

fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
    format!("the stream thread panicked: {msg}")
}

/// Starts a stream on its own thread (the window lives there) and returns once it is up: the host has launched or resumed the app,
/// RTSP is negotiated, the window is open, and the loop is about to run. Everything that fails before that (not paired, no such app,
/// host unreachable, `Hevc` asked but not available, no window, another stream running, a bad `Config`) is the `Err` of THIS call, and nothing is left
/// running. What fails later comes back from `Handle::wait`. Waits: connecting 5 s, launch or resume 30 s; do not call it on a UI thread.
pub fn start(cfg: Config) -> Result<Handle> {
    check(&cfg)?;
    let slot = Slot::take()?;
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready) = sync_channel::<std::result::Result<(), String>>(1);
    let (stop2, signal) = (stop.clone(), Arc::new(Signal::default()));
    let signal2 = signal.clone();
    let thread = std::thread::Builder::new().name("solclient-slot".into()).spawn(move || {
        let _slot = slot; // freed last, after the window and the session are gone
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&cfg, &stop2, &ready_tx, &signal2))).unwrap_or_else(|p| Err(panic_text(&*p).into()));
        if let Err(e) = &r {
            let _ = ready_tx.send(Err(e.to_string())); // a no-op once `start` has its answer
        }
        signal2.set(false, true);
        r
    })?;
    match ready.recv() {
        Ok(Ok(())) => Ok(Handle { stop, signal, thread: Some(thread) }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e.into())
        }
        Err(_) => {
            let _ = thread.join();
            Err("the stream thread ended before the stream was up".into())
        }
    }
}

fn run(cfg: &Config, stop: &Arc<AtomicBool>, ready: &SyncSender<std::result::Result<(), String>>, signal: &Arc<Signal>) -> Result<Stats> {
    let dir = match &cfg.state_dir {
        Some(d) => d.clone(),
        None => identity::home()?,
    };
    let (mut net, uid) = Net::paired(&cfg.host, cfg.port, &dir)?;
    let p = play_session(cfg, &Extras::default(), Some(stop), Some((ready, signal)), &mut net, &uid)?;
    Ok(Stats { codec: p.play.codec, frames_received: p.video.frames, frames_dropped: p.video.dropped, fec_recovered: p.video.recovered, video_bytes: p.video.bytes, decoded: p.play.decoded, presented: p.play.presented, avg_decode_ms: p.play.avg_decode_ms, input_captured: p.play.input_captured, resumed: p.resumed, audio_played: p.play.audio.map_or(0, |a| a.played), audio_channels: p.play.audio_channels, audio_error: p.play.audio_error, link: p.play.link, auto_kbps: p.play.auto_kbps })
}

/// What only the bench and experiment options of `play` add; `Default` is a plain stream.
#[derive(Default)]
pub struct Extras<'a> {
    /// `--bench`: read the host-desktop barcode (a desktop of this size); the window is created topmost and parked below it unless fullscreen.
    pub bench: Option<(u32, u32)>,
    pub display_stats: bool,
    /// `--shot`: a screenshot about 1 s before the end.
    pub shot: Option<&'a std::path::Path>,
    pub no_tearing: bool,
    pub no_waitable: bool,
    /// `solclient play`: print the first-frame line (`stream::first_frame_line`) to stderr.
    pub print_first_frame: bool,
    /// Tests: where the stream's UDP flows really go (a relay), at the start and at every reopen.
    pub via: Option<stream::Via>,
}

/// What `start` hands the play loop: the channel that answers `start` (with the window's HWND) and the first-frame signal.
pub type Ready<'a> = (&'a SyncSender<std::result::Result<(), String>>, &'a Arc<Signal>);

/// Zeroes the window cell when dropped (the loop is over: the window is about to close).
struct ZeroHwnd<'a>(Option<&'a Signal>);

impl Drop for ZeroHwnd<'_> {
    fn drop(&mut self) {
        if let Some(s) = self.0 {
            s.hwnd.store(0, Ordering::SeqCst);
        }
    }
}

/// What a finished stream leaves.
pub struct Played {
    pub play: crate::win::play::Stats,
    pub video: crate::video::Stats,
    /// The system granted tearing to the swap chain.
    pub tearing: bool,
    /// The host took our `/resume` (the app was already running), not a `/launch`.
    pub resumed: bool,
}

/// Launch, run, clean up. `quit` runs only when the launch or resume succeeded (it would end someone else's session otherwise), on every
/// way out of `run`, a panic included (turned into an Err). The run's error is returned when it failed; a quit that fails is only logged.
fn guarded<C, S, T>(ctx: &mut C, launch: impl FnOnce(&mut C) -> Result<S>, run: impl FnOnce(S) -> Result<T>, quit: impl FnOnce(&mut C) -> Result<()>) -> Result<T> {
    let s = launch(ctx)?;
    let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(s))).unwrap_or_else(|p| Err(panic_text(&*p).into()));
    match (got, quit(ctx)) {
        (Err(e), q) => {
            if let Err(q) = q {
                eprintln!("the quit failed too: {q}");
            }
            Err(e)
        }
        (Ok(v), q) => {
            if let Err(q) = q {
                eprintln!("quit: {q}"); // the run was good: a quit that failed is a line, never an error (it would end a good stream as a failure)
            }
            Ok(v)
        }
    }
}

/// The one `play` path: app lookup, codec choice, bitrate, window, launch, loop, window gone, session quit. `solclient play` and the slot both
/// use it (call `check` first); `ready` is told (once) when the stream is up and the loop is about to run.
pub fn play_session(cfg: &Config, extras: &Extras, stop: Option<&Arc<AtomicBool>>, ready: Option<Ready>, net: &mut Net, uid: &str) -> Result<Played> {
    let list = apps::list(net, uid, &mut OsRng)?;
    let app = apps::find(&list, &cfg.app).ok_or_else(|| format!("no app {:?} on the host", cfg.app))?;
    crate::win::audio_out::set_surround(cfg.audio);
    crate::win::audio_out::set_session_volume(cfg.volume.unwrap_or(1.0)); // 1.0 leaves the session alone: an earlier stream's volume must not carry over
    let popts = PresentOpts { tearing: !cfg.vsync && !extras.no_tearing, waitable: !extras.no_waitable, secondary: cfg.secondary, hidden: false, ten_bit: cfg.ten_bit, full_range: cfg.full_range };
    let try_hevc = !matches!(cfg.codec, CodecChoice::H264 | CodecChoice::Av1);
    let mut player = if extras.bench.is_some() && !cfg.fullscreen { Player::sized_bench_with(cfg.muted, try_hevc, cfg.size.0, cfg.size.1, popts)? } else { Player::sized_with(cfg.muted, try_hevc, cfg.size.0, cfg.size.1, popts)? };
    crate::win::audio_out::set_surround(crate::surround::Surround::Stereo); // the player has read it; a later player must not inherit 5.1
    player.send_input = cfg.send_input;
    if !cfg.gamepads {
        player.no_gamepads();
    }
    if !cfg.rumble {
        player.no_rumble();
    }
    crate::win::syskeys::set_enabled(cfg.capture_system_keys);
    if let Some(s) = stop {
        player.set_stop(s.clone());
    }
    if cfg.stats {
        player.show_stats();
    }
    player.mouse_options(cfg.reverse_scroll, cfg.swap_mouse_buttons, cfg.absolute_mouse);
    if cfg.capture_mouse {
        player.capture_mouse_on_focus();
    }
    if cfg.fullscreen {
        player.fullscreen();
    }
    if let Some(desktop) = extras.bench {
        player.bench(desktop)?;
    }
    if extras.display_stats {
        player.display_stats()?;
    }
    player.set_vsync(cfg.vsync);
    let tearing = player.tearing_granted();
    if cfg.codec == CodecChoice::Hevc && !player.hevc() {
        return Err("--codec hevc: this PC cannot decode HEVC".into());
    }
    if cfg.codec == CodecChoice::Av1 {
        player.use_codec(Codec::Av1)?; // before the host starts anything: no AV1 decoder is an error here
    }
    let sc = StreamConfig { width: cfg.size.0, height: cfg.size.1, fps: cfg.fps, bitrate_kbps: effective_bitrate(cfg), audio_encryption: true, hevc: player.hevc(), packet_size: cfg.packet_size, av1: cfg.codec == CodecChoice::Av1, ten_bit: cfg.ten_bit, surround: cfg.audio, rfi: cfg.rfi, full_range: cfg.full_range };
    if cfg.reconnect || cfg.bitrate_auto {
        player.reopen_with(crate::win::play::reopener(net.clone(), uid.into(), app.clone(), sc, extras.via.clone()), sc.bitrate_kbps, cfg.reconnect, cfg.bitrate_auto);
    }
    let (resumed, app_gone) = (std::cell::Cell::new(false), std::cell::Cell::new(false));
    let (play, video) = guarded(
        net,
        |net| session::start(net, uid, app, &sc, &mut OsRng),
        |session| {
            resumed.set(session.resumed);
            if extras.print_first_frame {
                eprintln!("{}", stream::STARTED_LINE); // from here on the host runs our session: a kill needs a quit
            }
            let got = (|| {
                let mut s = stream::open_via(&mut rtsp::Tcp::new(&session.rtsp_url)?, &session, &sc, &mut |flow, addr| extras.via.as_ref().map_or(addr, |v| v(flow, addr)))?;
                if cfg.codec == CodecChoice::Hevc && s.negotiated.codec != Codec::Hevc {
                    let _ = s.finish();
                    return Err("--codec hevc: the host does not offer HEVC".into());
                }
                let t_up = std::time::Instant::now();
                let (signal, print) = (ready.map(|(_, s)| s.clone()), extras.print_first_frame);
                player.on_first_frame(Box::new(move || {
                    if print {
                        eprintln!("{}", stream::first_frame_line(t_up.elapsed().as_millis()));
                    }
                    if let Some(s) = signal {
                        s.set(true, false);
                    }
                }));
                if let Some((r, _)) = ready {
                    if let Some(s) = ready.map(|(_, s)| s) {
                        s.hwnd.store(player.hwnd(), Ordering::SeqCst);
                    }
                    let _ = r.send(Ok(()));
                }
                let zero = ZeroHwnd(ready.map(|(_, s)| &**s));
                let clip = cfg.clipboard.then(|| crate::win::clipboard::spawn(cfg.host.clone(), cfg.port, cfg.state_dir.clone(), player.hwnd())); // stops on drop, also on a panic
                let played = player.run(&mut s, cfg.seconds, extras.shot);
                drop(clip);
                drop(zero); // also on a panic: `hwnd()` is never Some for a window that is closing
                let seen = s.video.stats();
                let st = s.finish().map(|(v, _)| v);
                played.and_then(|p| Ok((crate::reconnect::totals_at_end(st, seen, p.dead)? + p.earlier_video, p))).map(|(v, p)| (p, v))
            })();
            drop(player); // gives a captured mouse back before the blocking quit
            app_gone.set(got.as_ref().is_err_and(session::host_ended));
            if extras.print_first_frame && got.is_ok() {
                eprintln!("{}", stream::ENDED_LINE); // a clean end only: a failed run is retried by Solinear, which must see its error line
            }
            got
        },
        |net| quit_if(cfg.quit_on_stop && !app_gone.get(), || session::quit_ours(net, uid, app.id, &mut OsRng, session::QUIT_TIMEOUT, session::QUIT_END_TIMEOUT)),
    )?;
    Ok(Played { play, video, tearing, resumed: resumed.get() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_cell_is_some_until_cleared_and_the_stream_end_clears_it() {
        let s = Signal::default();
        assert_eq!(s.hwnd.load(Ordering::SeqCst), 0);
        s.hwnd.store(0x1234, Ordering::SeqCst);
        assert_eq!(s.hwnd.load(Ordering::SeqCst), 0x1234);
        s.hwnd.store(0, Ordering::SeqCst);
        assert_eq!(s.hwnd.load(Ordering::SeqCst), 0);
        s.hwnd.store(0x1234, Ordering::SeqCst);
        s.set(false, true); // the backstop: the stream thread's exit
        assert_eq!(s.hwnd.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_first_frame_signal_is_set_once_and_waiters_do_not_outlive_the_stream() {
        use std::time::{Duration, Instant};
        let ms = Duration::from_millis;
        let s = Arc::new(Signal::default());
        assert!(!s.first() && !s.wait(ms(30)), "timeout path");
        let s2 = s.clone();
        let waiter = std::thread::spawn(move || s2.wait(Duration::from_secs(10)));
        std::thread::sleep(ms(50));
        s.set(true, false);
        assert!(waiter.join().unwrap() && s.first());
        let t = Instant::now();
        s.set(true, false); // again: harmless
        assert!(s.wait(Duration::from_secs(10)) && t.elapsed() < ms(500), "after the signal a wait returns at once");
        // the stream ends without a frame: the waiter is released with false, well before its timeout
        let e = Arc::new(Signal::default());
        let e2 = e.clone();
        let t = Instant::now();
        let waiter = std::thread::spawn(move || e2.wait(Duration::from_secs(10)));
        std::thread::sleep(ms(50));
        e.set(false, true);
        assert!(!waiter.join().unwrap() && t.elapsed() < Duration::from_secs(5) && !e.first());
        assert!(!e.wait(Duration::from_secs(10)), "an ended stream answers at once");
    }

    #[test]
    fn the_defaults_are_plays_defaults() {
        let c = Config::default();
        assert_eq!((c.port, c.app.as_str(), c.size, c.fps, c.codec), (47989, "Desktop", (1280, 720), 60, CodecChoice::Auto));
        assert!(!c.vsync && !c.muted && !c.secondary && !c.fullscreen && !c.send_input && c.gamepads && c.rumble && !c.capture_system_keys && !c.capture_mouse && !c.stats);
        assert!(!c.absolute_mouse && !c.reverse_scroll && !c.swap_mouse_buttons, "the mouse options are off unless asked for");
        assert!(c.volume.is_none() && c.seconds.is_none() && c.state_dir.is_none());
        assert!(!c.ten_bit, "10-bit is off unless asked for");
        assert!(c.full_range && !c.rfi, "full range unless asked otherwise; invalidation only when asked");
    }

    #[test]
    fn a_bad_config_is_refused_before_anything_starts() {
        let ok = Config { host: "h".into(), ..Config::default() };
        assert!(check(&ok).is_ok());
        for bad in [Config::default(), Config { fps: 0, ..ok.clone() }, Config { size: (0, 720), ..ok.clone() }, Config { volume: Some(1.5), ..ok.clone() }] {
            assert!(check(&bad).is_err());
        }
    }

    #[test]
    fn nothing_launched_means_no_quit_and_a_launched_session_is_always_quit() {
        use std::cell::Cell;
        let quits = Cell::new(0);
        let q = |_: &mut ()| {
            quits.set(quits.get() + 1);
            Ok(())
        };
        // the launch failed (another app running, bad app, no window): someone else's session must not be cancelled
        let r: Result<u8> = guarded(&mut (), |_| Err("busy".into()), |()| unreachable!("no run without a launch"), q);
        assert!(r.is_err() && quits.get() == 0);
        // launched, the run failed: quit anyway, the run's error comes back
        let r: Result<u8> = guarded(&mut (), |_| Ok(()), |()| Err("lost".into()), q);
        assert_eq!((r.err().unwrap().to_string().as_str(), quits.get()), ("lost", 1));
        // launched, the run panicked: quit anyway, the panic text is the error
        let r: Result<u8> = guarded(&mut (), |_| Ok(()), |()| panic!("boom"), q);
        let e = r.err().unwrap().to_string();
        assert!(e.contains("panicked") && e.contains("boom") && quits.get() == 2, "{e}");
        // a quit that fails after a good run is only a line: a failed quit must never turn a good stream into an error; when the run failed, its error is the one returned
        let r: Result<u8> = guarded(&mut (), |_| Ok(()), |()| Ok(7), |_| Err("no quit".into()));
        assert_eq!(r.ok(), Some(7), "a failed end-of-stream quit must never turn a good run into an error");
        let r: Result<u8> = guarded(&mut (), |_| Ok(()), |()| Err("lost".into()), |_| Err("no quit".into()));
        assert_eq!(r.err().unwrap().to_string(), "lost");
    }

    #[test]
    fn a_stream_the_host_ended_sends_no_quit() {
        assert!(session::host_ended(&stream::Lost::AppGone.into()));
        assert!(session::host_ended(&stream::Lost::Terminated(1).into()), "a quit must never end another device's session: the host ended our stream");
        assert!(!session::host_ended(&stream::Lost::Network("x".into()).into()) && !session::host_ended(&"lost".into()));
    }

    #[test]
    fn quit_on_stop_off_leaves_the_host_session_alone() {
        assert!(Config::default().quit_on_stop);
        assert!(quit_if(false, || panic!("must not be called")).is_ok());
        assert!(quit_if(true, || Err("called".into())).is_err());
    }

    #[test]
    fn bitrate_follows_pixel_rate_and_cannot_overflow() {
        assert_eq!(bitrate_kbps((1280, 720), 60), 10_000);
        assert_eq!(bitrate_kbps((1920, 1080), 60), 22_500);
        assert!(bitrate_kbps((65_535, 65_535), 240) > 0, "u32 products of size would have overflowed");
    }

    #[test]
    fn the_bitrate_is_the_configured_one_or_the_formula_and_must_be_in_range() {
        let ok = Config { host: "h".into(), ..Config::default() };
        assert_eq!(effective_bitrate(&ok), 10_000, "None: today's formula");
        assert_eq!(effective_bitrate(&Config { size: (1920, 1080), bitrate_kbps: None, ..ok.clone() }), 22_500);
        assert_eq!(effective_bitrate(&Config { bitrate_kbps: Some(4_000), ..ok.clone() }), 4_000);
        assert!(check(&Config { bitrate_kbps: Some(4_000), ..ok.clone() }).is_ok());
        for bad in [0, 999, 150_001] {
            assert!(check(&Config { bitrate_kbps: Some(bad), ..ok.clone() }).is_err(), "{bad}");
        }
    }

    #[test]
    fn ten_bit_with_h264_is_refused_before_anything_starts() {
        let ok = Config { host: "h".into(), ten_bit: true, ..Config::default() };
        assert!(check(&ok).is_ok(), "Auto and Hevc are fine");
        assert!(check(&Config { codec: CodecChoice::Hevc, ..ok.clone() }).is_ok());
        let e = check(&Config { codec: CodecChoice::H264, ..ok }).err().unwrap().to_string();
        assert!(e.contains("needs HEVC"), "{e}");
        let e = check(&Config { host: "h".into(), ten_bit: true, codec: CodecChoice::Av1, ..Config::default() }).err().unwrap().to_string();
        assert!(e.contains("AV1 is 8-bit"), "{e}");
    }

    #[test]
    fn a_bad_packet_size_is_refused() {
        let ok = Config { host: "h".into(), ..Config::default() };
        assert_eq!(ok.packet_size, 1392);
        assert!(check(&Config { packet_size: 1184, ..ok.clone() }).is_ok());
        assert!(check(&Config { packet_size: 1000, ..ok.clone() }).is_err());
        assert!(check(&Config { app: String::new(), ..ok }).is_err());
    }

    #[test]
    fn only_one_stream_at_a_time() {
        let first = Slot::take().unwrap();
        let e = start(Config { host: "h".into(), ..Config::default() }).err().unwrap();
        assert!(e.to_string().contains("already running"), "{e}");
        drop(first);
        let again = Slot::take();
        assert!(again.is_ok(), "the slot is free again");
    }
}
