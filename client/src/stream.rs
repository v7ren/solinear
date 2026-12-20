//! A started stream: launch is done, RTSP negotiated, control connected, video and audio flowing.
use crate::audio::{Audio, AudioPacket};
use crate::control::{Control, HdrInfo, HostMessage};
use crate::http::Transport;
use crate::apps::App;
use crate::rtsp::{self, Negotiated, RtspLink};
use crate::session::{self, Session, StreamConfig};
use crate::video::{Event, Frame, LossInfo, Video, Why};
use crate::Result;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static LOSS_LOG: AtomicBool = AtomicBool::new(false);

/// What `solclient play` prints (stderr, both OSes) when the first picture is shown; Solinear reads it as "the stream is up". `ms` is the time since the stream was up.
pub fn first_frame_line(ms: u128) -> String {
    format!("first frame after {ms} ms")
}

/// What `solclient play` prints (stderr) once a run ended well: its window is closed and the stream stopped, before the blocking quit (up to 15 s); Solinear reads it as "the stream is over, return to the device list".
pub const ENDED_LINE: &str = "stream ended";

/// What `solclient play` prints (stderr) once the host runs our session (launch or resume succeeded): from then on a killed client leaves it running. Solinear reads it to decide whether a fallback needs a quit.
pub const STARTED_LINE: &str = "session started";

/// `play --loss-log`: every IDR and invalidation request prints one line with its reason to stderr (`LossInfo::line`). The reasons are counted either way.
pub fn set_loss_log(on: bool) {
    LOSS_LOG.store(on, Ordering::Relaxed);
}

pub struct Stream {
    pub negotiated: Negotiated,
    pub control: Control,
    pub video: Video,
    pub audio: Audio,
    idr_requests: u32,
    rfi_requests: u32,
    /// Requests per `Why` (index = `Why as usize`), the one that came before the next request, and when the last request was sent.
    reasons: [u32; 5],
    loss: Option<LossInfo>,
    last_request: Option<Instant>,
    /// The latest rumble message per controller (low motor, high motor) not yet taken by the player (`take_rumble`); fixed size, so nothing grows when nobody takes them.
    rumble: [Option<(u16, u16)>; crate::pads::SLOTS],
    /// The host's latest HDR mode message (0x010e), stored and not acted on yet (HDR output is a later slice).
    hdr: Option<HdrInfo>,
    /// Motion-enable messages (controller, rate Hz, sensor) not yet taken by `take_motion`; at most `MOTION_QUEUE`, the oldest dropped.
    motion: Vec<(u16, u16, u8)>,
}

const MOTION_QUEUE: usize = 16;

/// Why `step` gave up: the play loop reconnects after `Network`, never after `Terminated`. The texts are the ones `step` always gave.
#[derive(Debug)]
pub enum Lost {
    /// The host's termination message (SPEC control 1.9): it ended the session itself (the app exited or was quit there, the host shuts down).
    Terminated(u32),
    /// A channel died or went silent with no word from the host.
    Network(String),
    /// At a reconnect the host no longer ran our app (it was quit there, or another one runs): nothing of ours is left to resume or to quit.
    AppGone,
}

impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Lost::Terminated(code) => write!(f, "host terminated the stream (code {code:#x})"),
            Lost::Network(e) => f.write_str(e),
            Lost::AppGone => f.write_str("the host no longer runs the app (it was quit there): not reconnecting"),
        }
    }
}

impl std::error::Error for Lost {}

/// One of a stream's three UDP flows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Control,
    Video,
    Audio,
}

/// Where a flow really goes, given the host's address for it (tests put a relay there); kept for every reopen of the stream.
pub type Via = std::sync::Arc<dyn Fn(Flow, SocketAddr) -> SocketAddr + Send + Sync>;

/// What a session turn hands out.
pub enum Output {
    Frame(Frame),
    Audio(AudioPacket),
}

/// RTSP handshake, control connect and start messages, then the video and audio pings, for a session `session::start` returned.
pub fn open(link: &mut dyn RtspLink, session: &Session, cfg: &StreamConfig) -> Result<Stream> {
    open_with(link, session, cfg, &mut |addr| addr)
}

/// `open`, but `remap` may swap the host's address of the video and the audio flow (tests put a lossy relay there):
/// it is called for video first, then for audio. Control stays direct.
pub fn open_with(link: &mut dyn RtspLink, session: &Session, cfg: &StreamConfig, remap: &mut dyn FnMut(SocketAddr) -> SocketAddr) -> Result<Stream> {
    open_via(link, session, cfg, &mut |flow, addr| if flow == Flow::Control { addr } else { remap(addr) })
}

/// `open`, but `via` may swap the host's address of each flow: it is called for control, then video, then audio.
pub fn open_via(link: &mut dyn RtspLink, session: &Session, cfg: &StreamConfig, via: &mut dyn FnMut(Flow, SocketAddr) -> SocketAddr) -> Result<Stream> {
    let negotiated = rtsp::handshake(link, &session.rtsp_url, cfg)?;
    if negotiated.encryption_enabled & 2 != 0 {
        // shortcut: encrypted video (SPEC video 9) is not implemented; the host only demands it when configured so
        return Err("the host requires encrypted video, which is not supported".into());
    }
    let host = rtsp::authority(&session.rtsp_url)?.rsplit_once(':').ok_or("RTSP URL has no port")?.0;
    let at = |port| -> Result<SocketAddr> { (host.trim_matches(['[', ']']), port).to_socket_addrs()?.next().ok_or_else(|| "host did not resolve".into()) };
    let control = Control::connect(via(Flow::Control, at(negotiated.control_port)?), negotiated.control_connect_data, session.key)?;
    let video = Video::start(via(Flow::Video, at(negotiated.video_port)?), negotiated.video_ping, rtsp::packet_size(cfg.packet_size, negotiated.encryption_enabled), negotiated.rfi)?;
    let crypt = (negotiated.encryption_enabled & 4 != 0).then_some((session.key, session.key_id));
    let audio = Audio::start(via(Flow::Audio, at(negotiated.audio_port)?), negotiated.audio_ping, rtsp::PACKET_DURATION_MS, crypt)?;
    Ok(Stream { negotiated, control, video, audio, idr_requests: 0, rfi_requests: 0, reasons: [0; 5], loss: None, last_request: None, rumble: [None; crate::pads::SLOTS], hdr: None, motion: Vec::new() })
}

/// Launch (or resume) `app`, then `open` over plain TCP RTSP.
pub fn start(t: &mut dyn Transport, uniqueid: &str, app: &App, cfg: &StreamConfig, rng: &mut (impl rand::RngCore + rand::CryptoRng)) -> Result<Stream> {
    let session = session::start(t, uniqueid, app, cfg, rng)?;
    open(&mut rtsp::Tcp::new(&session.rtsp_url)?, &session, cfg)
}

/// For a reconnect: resumes `app` only while the host still runs it (`session::resume`), then `open_via`. Ok(None): the host does not run it
/// any more, and nothing was launched. `cancel` set meanwhile (nobody wants the stream any more): an Err, and a stream that was opened is
/// ended first. A session only resumed, never connected to, the host drops by itself.
pub fn resume(t: &mut dyn Transport, uniqueid: &str, app: &App, cfg: &StreamConfig, via: Option<&Via>, cancel: &std::sync::atomic::AtomicBool) -> Result<Option<Stream>> {
    let cancelled = || cancel.load(std::sync::atomic::Ordering::Relaxed);
    if cancelled() {
        return Err(NOT_WANTED.into());
    }
    let Some(session) = session::resume(t, uniqueid, app, cfg, &mut rand::rngs::OsRng)? else { return Ok(None) };
    if cancelled() {
        return Err(NOT_WANTED.into());
    }
    let s = open_via(&mut rtsp::Tcp::new(&session.rtsp_url)?, &session, cfg, &mut |flow, addr| via.map_or(addr, |v| v(flow, addr)))?;
    if cancelled() {
        let _ = s.finish();
        return Err(NOT_WANTED.into());
    }
    Ok(Some(s))
}

const NOT_WANTED: &str = "the stream ended while it was being reopened";

impl Stream {
    /// The latest rumble message per controller since the last call: (controller, low, high), by controller number.
    pub fn take_rumble(&mut self) -> Vec<(u16, u16, u16)> {
        let got = std::mem::take(&mut self.rumble);
        got.iter().enumerate().filter_map(|(c, m)| m.map(|(low, high)| (c as u16, low, high))).collect()
    }

    /// The host's motion-enable messages since the last call, oldest first: (controller, rate in Hz, sensor).
    pub fn take_motion(&mut self) -> Vec<(u16, u16, u8)> {
        std::mem::take(&mut self.motion)
    }

    /// The latest HDR mode message from the host; None until it sends one (it does at the start of each encode session).
    pub fn hdr_mode(&self) -> Option<HdrInfo> {
        self.hdr
    }

    /// Asks the host for an IDR frame now (the player dropped a frame); counted with the others.
    pub fn request_idr(&mut self) -> Result<()> {
        self.control.request_idr()?;
        self.idr_requests += 1;
        self.note(LossInfo::new(Why::Decoder), "IDR");
        Ok(())
    }

    /// Counts the reason of a request just sent and logs it with `--loss-log`.
    fn note(&mut self, info: LossInfo, asked: &str) {
        self.reasons[info.why as usize] += 1;
        if LOSS_LOG.load(Ordering::Relaxed) {
            eprintln!("{}", info.line(self.last_request.map(|t| t.elapsed().as_millis() as u64), asked));
        }
        self.last_request = Some(Instant::now());
    }

    /// One line for the stats: how many requests each reason caused.
    pub fn loss_reasons(&self) -> String {
        format!("loss reasons: {}", Why::ALL.iter().map(|w| format!("{} {}", w.short(), self.reasons[*w as usize])).collect::<Vec<_>>().join(", "))
    }

    /// IDR requests sent so far.
    pub fn idr_requests(&self) -> u32 {
        self.idr_requests
    }

    /// Reference frame invalidation requests sent so far (each one stands in for an IDR request).
    pub fn rfi_requests(&self) -> u32 {
        self.rfi_requests
    }

    /// One turn of the session loop, a few milliseconds long: control poll, IDR requests, finished frames and audio packets.
    /// Err once the host ends the stream or either channel dies.
    pub fn step(&mut self, out: impl FnMut(Output)) -> Result<()> {
        self.step_for(Duration::from_millis(5), out)
    }

    /// `step` that waits at most `wait` for the first frame. Every Err is a `Lost`.
    pub fn step_for(&mut self, wait: Duration, out: impl FnMut(Output)) -> Result<()> {
        self.turn(wait, out).map_err(|e| if e.is::<Lost>() { e } else { Lost::Network(e.to_string()).into() })
    }

    fn turn(&mut self, wait: Duration, mut out: impl FnMut(Output)) -> Result<()> {
        for m in self.control.poll()? {
            match m {
                HostMessage::Termination { code } => return Err(Lost::Terminated(code).into()),
                HostMessage::Rumble { controller, low, high } => {
                    if let Some(s) = self.rumble.get_mut(usize::from(controller)) {
                        *s = Some((low, high));
                    }
                }
                HostMessage::HdrMode(h) => self.hdr = Some(h),
                HostMessage::Other { ty, data } => {
                    if let Some(crate::gamepad::Feedback::MotionEnable { controller, rate_hz, sensor }) = crate::gamepad::decode_feedback(ty, &data) {
                        if self.motion.len() == MOTION_QUEUE {
                            self.motion.remove(0);
                        }
                        self.motion.push((controller, rate_hz, sensor));
                    }
                }
            }
        }
        let mut wait = wait;
        while let Some(e) = self.video.next(wait)? {
            match e {
                Event::Frame(mut f) => {
                    f.t_taken = Instant::now();
                    out(Output::Frame(f));
                }
                Event::Loss(i) => self.loss = Some(i),
                Event::NeedIdr => {
                    self.control.request_idr()?;
                    self.idr_requests += 1;
                    let i = self.loss.take().unwrap_or_default();
                    self.note(i, "IDR");
                }
                Event::Invalidate { first, last } => {
                    self.control.request_rfi(first, last)?;
                    self.rfi_requests += 1;
                    let i = self.loss.take().unwrap_or_default();
                    self.note(i, "RFI");
                }
            }
            wait = Duration::ZERO;
        }
        while let Some(p) = self.audio.next(Duration::ZERO)? {
            out(Output::Audio(p));
        }
        Ok(())
    }

    /// Disconnects control, stops video and audio. The caller still has to `session::quit`.
    pub fn finish(self) -> Result<(crate::video::Stats, crate::audio::Stats)> {
        self.control.disconnect();
        let audio = self.audio.finish();
        Ok((self.video.finish()?, audio?))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_first_frame_line_is_the_one_solinear_watches_for() {
        assert_eq!(super::first_frame_line(412), "first frame after 412 ms");
        assert_eq!(super::ENDED_LINE, "stream ended"); // solinear's solclient.rs matches this text
        assert_eq!(super::STARTED_LINE, "session started"); // and this
    }
}
