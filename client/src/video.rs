//! Video receive, SPEC.md "Video stream (UDP)": datagrams in, whole H.264, HEVC or AV1 frames out, FEC in between.
//! Unencrypted video only.
use crate::fec;
use crate::Result;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const HEADER: usize = 32;
const FRAME_HEADER: usize = 8;
const IDR: u8 = 2;
/// Frame type of the first frame the host encodes after it took a reference frame invalidation (SPEC video 6; Apollo stream.cpp, "5 if after_ref_frame_invalidation").
pub const AFTER_RFI: u8 = 5;
/// Waiting for that frame: this many frames discarded without it and the wait is over, an IDR frame is asked for. SPEC gives no bound; 30 frames is half a second at 60 fps, a few round trips of a bad link.
const RFI_GIVE_UP: u32 = 30;
/// Frames being assembled at once; garbage with ever new frame indexes must not grow memory.
const MAX_PENDING: usize = 8;
/// While waiting for an IDR frame, ask again this long after the last request: the IDR frame itself may have been lost (a big frame on a lossy link).
/// Time, not frames: during a stall frames stop arriving. A new loss during the wait asks again too, this far apart: measured on the
/// Mac head-to-head, the other client re-asks 60-120 ms after its last request and recovers more frames on a lossy link than 250 ms did.
const REASK_EVERY: Duration = Duration::from_millis(100);
/// After this many unanswered re-asks, only every `REASK_SLOW`: no request storm on a link that loses every IDR frame.
const REASK_FAST: u32 = 8;
const REASK_SLOW: Duration = Duration::from_secs(1);
/// A frame index further ahead of the next expected one is forged or corrupt, not loss.
const MAX_AHEAD: i32 = 1024;
/// A finished frame waits this long for an older frame that is incomplete (its packets may be late) before that one
/// is given up as lost. The caller keeps the clock: see `Depacketizer::holding`.
pub const REORDER_WAIT: Duration = Duration::from_millis(10);
const PING_EVERY: Duration = Duration::from_millis(500);
const SILENCE: Duration = Duration::from_secs(10);
/// The first datagrams are kept for the recording test.
const TAP_LIMIT: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

#[derive(Debug)]
pub struct Frame {
    pub index: u32,
    pub frame_type: u8,
    /// Annex B bytes of one access unit (H.264, HEVC), or the OBUs of one temporal unit (AV1).
    pub data: Vec<u8>,
    /// Host frame processing time from the frame header, 0.1 ms units, 0 = unknown.
    pub host_100us: u16,
    /// Rebuilt from parity (some data packet was missing), or finished only after waiting for an older frame.
    pub fec: bool,
    pub held: bool,
    /// Stage stamps on this PC's monotonic clock: first datagram of the frame, the datagram that made it complete,
    /// complete (after any FEC rebuild), and taken from the channel by the session loop (`Stream::step`).
    pub t_first: Instant,
    pub t_last: Instant,
    pub t_done: Instant,
    pub t_taken: Instant,
}

/// What a frame is: its index, type and bytes. The stamps and the host_100us, fec and held notes are not part of it.
impl PartialEq for Frame {
    fn eq(&self, o: &Frame) -> bool {
        (self.index, self.frame_type, &self.data) == (o.index, o.frame_type, &o.data)
    }
}

impl Frame {
    pub fn is_idr(&self) -> bool {
        self.frame_type == IDR
    }
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Frame(Frame),
    /// The decoder has no valid reference: ask the host for an IDR frame (control channel).
    NeedIdr,
    /// The frames from `first` up to the newest one received, `last`, include lost ones: ask the host to stop using them as references (0x0301, control channel). The depacketizer discards frames until the host's answer, see `Depacketizer::with_rfi`.
    Invalidate { first: u32, last: u32 },
    /// Why the `NeedIdr` or `Invalidate` right after it was sent.
    Loss(LossInfo),
}

/// What ended the wait for a frame (or made the client ask), for the loss log.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// A frame that never completed was given up when `REORDER_WAIT` ran out (the caller's `flush`).
    Timer,
    #[default]
    /// A later frame completed first.
    NextFrame,
    /// The player's decoder said so (`Stream::request_idr`).
    Decoder,
    /// The first frame was not an IDR frame.
    Start,
    /// No answer to an IDR or invalidation request in time.
    Timeout,
}

impl Why {
    pub const ALL: [Why; 5] = [Why::Timer, Why::NextFrame, Why::Decoder, Why::Start, Why::Timeout];

    pub fn name(self) -> &'static str {
        ["late-packet timer", "next frame arrived", "decoder", "start of stream", "recovery timeout"][self as usize]
    }

    /// The short name of `Stream::loss_reasons`.
    pub fn short(self) -> &'static str {
        ["timer", "next frame", "decoder", "start", "timeout"][self as usize]
    }
}

/// What the depacketizer knew when it asked; None is "not known here" and prints as `?`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LossInfo {
    /// The first frame that was lost or unusable.
    pub frame: Option<u32>,
    /// That frame's shards: received, data, parity (all blocks together); None when no datagram of it arrived or blocks of it are unknown.
    pub shards: Option<(u32, u32, u32)>,
    /// From its first datagram to the decision.
    pub waited_ms: Option<u64>,
    pub why: Why,
}

impl LossInfo {
    pub fn new(why: Why) -> LossInfo {
        LossInfo { why, ..Default::default() }
    }

    /// The `--loss-log` line. `since_ms`: since the previous request of any kind; `asked`: "IDR" or "RFI". Shards missing = data + parity - received.
    pub fn line(&self, since_ms: Option<u64>, asked: &str) -> String {
        fn q<T: std::fmt::Display>(v: Option<T>) -> String {
            v.map_or("?".into(), |v| v.to_string())
        }
        let s = self.shards;
        format!(
            "loss: frame {}, shards got {} of {} data + {} parity (missing {}), waited {} ms, ended by {}, {} ms since the previous request, asked {asked}",
            q(self.frame),
            q(s.map(|s| s.0)),
            q(s.map(|s| s.1)),
            q(s.map(|s| s.2)),
            q(s.map(|s| (s.1 + s.2).saturating_sub(s.0))),
            q(self.waited_ms),
            self.why.name(),
            q(since_ms)
        )
    }
}

/// The shards a frame had when it was given up.
fn facts(a: &Asm, why: Why) -> LossInfo {
    let blocks: Option<Vec<&Block>> = a.blocks.iter().map(Option::as_ref).collect();
    let shards = blocks.map(|bs| bs.iter().fold((0, 0, 0), |(g, d, p), b| (g + b.have as u32, d + b.k as u32, p + (b.k * b.pct as usize).div_ceil(100) as u32)));
    LossInfo { frame: Some(a.index), shards, waited_ms: Some(a.t_first.elapsed().as_millis() as u64), why }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Stats {
    pub frames: u64,
    /// Frames lost for good or discarded while waiting for an IDR frame.
    pub dropped: u64,
    /// Data packets rebuilt from parity.
    pub recovered: u64,
    /// Bytes of video datagrams received (headers and parity included), for a measured bitrate.
    pub bytes: u64,
}

/// The totals of two streams, one after the other (a reconnect).
impl std::ops::Add for Stats {
    type Output = Stats;
    fn add(self, o: Stats) -> Stats {
        Stats { frames: self.frames + o.frames, dropped: self.dropped + o.dropped, recovered: self.recovered + o.recovered, bytes: self.bytes + o.bytes }
    }
}

struct Block {
    k: usize,
    pct: u32,
    /// Datagram length B, equal for every shard of the block.
    len: usize,
    /// Sequence number of shard 0.
    start: u16,
    shards: Vec<Option<Vec<u8>>>,
    have: usize,
    done: bool,
    /// A recovered shard failed the flag check (SPEC 7.7): the block can never complete.
    bad: bool,
}

struct Asm {
    index: u32,
    blocks: Vec<Option<Block>>,
    /// Every block has its data packets.
    done: bool,
    t_first: Instant,
    t_last: Instant,
    t_done: Instant,
    fec: bool,
    held: bool,
}

#[derive(Default)]
pub struct Depacketizer {
    /// Every datagram is exactly the negotiated packet size plus the 16-byte RTP/NV header (SPEC video).
    datagram: usize,
    next: Option<u32>,
    pending: Vec<Asm>,
    waiting: bool,
    /// While waiting: when the last IDR request went out, and how many re-asks followed the first one.
    asked: Option<Instant>,
    reasks: u32,
    /// Reference frame invalidation is on (`with_rfi`): the host's reference buffer size, 0 = off.
    rfi_refs: u32,
    /// An IDR frame has been delivered: the decoder has something to invalidate from (SPEC video 8.8).
    have_ref: bool,
    /// Invalidation asked for, the host's answer (frame type 5) not seen yet: frames discarded so far.
    rfi: Option<u32>,
    /// A frame was lost or unusable while waiting for that answer: it may have been the answer.
    rfi_lost: bool,
    /// For the loss log: the loss being judged, the one that started the invalidation wait, and the first one lost during it.
    ctx: LossInfo,
    rfi_ctx: LossInfo,
    lost_ctx: LossInfo,
    /// A finished frame is waiting for an older incomplete one.
    holding: bool,
    pub stats: Stats,
}

impl Depacketizer {
    /// The stream must start with an IDR frame: anything before it is discarded.
    pub fn new(packet_size: usize) -> Depacketizer {
        Depacketizer { datagram: packet_size + 16, waiting: true, ..Default::default() }
    }

    /// Turns reference frame invalidation on: a loss that the host's reference buffer (`refs` frames) can cover is repaired by `Event::Invalidate` and a wait for the
    /// host's first frame after it (type 5, or an IDR frame), instead of `Event::NeedIdr`. Needs the ANNOUNCE to have asked for 0 reference frames.
    pub fn with_rfi(mut self, refs: u32) -> Depacketizer {
        self.rfi_refs = refs;
        self
    }

    /// Feeds one datagram, in any order; returns the frames it completed, in order, and IDR requests.
    pub fn push(&mut self, pkt: &[u8]) -> Vec<Event> {
        let mut ev = Vec::new();
        self.absorb(pkt);
        self.deliver(false, &mut ev);
        ev
    }

    /// True while a finished frame waits for an older one. The caller calls `flush` once this has lasted `REORDER_WAIT`.
    pub fn holding(&self) -> bool {
        self.holding
    }

    /// The wait is over: finished frames stop waiting for older ones that have not shown up.
    pub fn flush(&mut self) -> Vec<Event> {
        let mut ev = Vec::new();
        self.deliver(true, &mut ev);
        ev
    }

    /// Hands out finished frames, oldest first. One behind a frame that is not finished waits for it (a frame's
    /// packets may arrive after the next frame's) until `force`, then the older ones are lost.
    fn deliver(&mut self, force: bool, ev: &mut Vec<Event>) {
        loop {
            let base = self.next.or(self.pending.first().map(|a| a.index)).unwrap_or(0);
            let key = |a: &Asm| a.index.wrapping_sub(base) as i32;
            let Some(head) = self.pending.iter().filter(|a| a.done).min_by_key(|a| key(a)) else {
                return self.holding = false;
            };
            let (index, k) = (head.index, key(head));
            let blocked = match self.next {
                Some(next) => next != index,
                None => self.pending.iter().any(|a| key(a) < k), // an older frame is still being assembled
            };
            if blocked && !force {
                self.pending.iter_mut().filter(|a| a.done).for_each(|a| a.held = true);
                return self.holding = true;
            }
            self.finish(index, blocked && force, ev);
        }
    }

    /// Stores the datagram; marks its frame done when that completed it.
    fn absorb(&mut self, pkt: &[u8]) {
        if pkt.len() != self.datagram || pkt.len() <= HEADER || pkt[0] & 0x10 == 0 {
            return;
        }
        let seq = u16::from_be_bytes([pkt[2], pkt[3]]);
        let frame = u32::from_le_bytes(pkt[20..24].try_into().unwrap());
        let info = u32::from_le_bytes(pkt[28..32].try_into().unwrap());
        let (k, idx, pct) = ((info >> 22) as usize, ((info >> 12) & 0x3ff) as usize, (info >> 4) & 0xff);
        let p = (k * pct as usize).div_ceil(100);
        let (blk, last) = (((pkt[27] >> 4) & 3) as usize, ((pkt[27] >> 6) & 3) as usize);
        if k == 0 || idx >= k + p || blk > last || (p > 0 && k + p > 255) {
            return;
        }
        if self.next.is_some_and(|next| !(0..=MAX_AHEAD).contains(&(frame.wrapping_sub(next) as i32))) {
            return; // a frame we already gave up on or delivered, or one far ahead (forged)
        }
        let now = Instant::now();
        let at = match self.pending.iter().position(|a| a.index == frame) {
            Some(i) => i,
            None => {
                if self.pending.len() >= MAX_PENDING {
                    // The oldest frame still being assembled (else the oldest); it is counted as dropped when a later one completes.
                    let base = self.next.unwrap_or(self.pending[0].index);
                    let oldest = (0..self.pending.len()).min_by_key(|&i| (self.pending[i].done, self.pending[i].index.wrapping_sub(base) as i32));
                    self.pending.remove(oldest.unwrap());
                }
                self.pending.push(Asm { index: frame, blocks: (0..=last).map(|_| None).collect(), done: false, t_first: now, t_last: now, t_done: now, fec: false, held: false });
                self.pending.len() - 1
            }
        };
        let asm = &mut self.pending[at];
        if asm.blocks.len() != last + 1 {
            return;
        }
        let b = asm.blocks[blk].get_or_insert_with(|| Block {
            k,
            pct,
            len: pkt.len(),
            start: seq.wrapping_sub(idx as u16),
            shards: vec![None; k + p],
            have: 0,
            done: false,
            bad: false,
        });
        if (b.k, b.pct, b.len) != (k, pct, pkt.len()) || b.done || b.shards[idx].is_some() {
            return; // inconsistent, late or duplicate
        }
        b.shards[idx] = Some(pkt.to_vec());
        b.have += 1;
        asm.t_last = now;
        if b.have >= b.k && !b.bad {
            match complete(b, frame, blk, last) {
                Ok(n) => {
                    self.stats.recovered += n as u64;
                    asm.fec |= n > 0;
                }
                Err(()) => b.bad = true,
            }
        }
        asm.done = asm.blocks.iter().all(|b| b.as_ref().is_some_and(|b| b.done));
        if asm.done {
            asm.t_done = Instant::now();
        }
    }

    /// Frame `index` is done: everything before it that did not complete is lost.
    fn finish(&mut self, index: u32, timer: bool, ev: &mut Vec<Event>) {
        let asm = self.pending.remove(self.pending.iter().position(|a| a.index == index).unwrap());
        let first = self.next.unwrap_or(index); // the first frame to complete sets the baseline
        let gap = index.wrapping_sub(first);
        let why = if timer { Why::Timer } else { Why::NextFrame };
        let own = facts(&asm, why);
        self.ctx = LossInfo { frame: Some(first), ..LossInfo::new(why) };
        if gap > 0 {
            // The first lost frame may have had datagrams here: it is still being assembled.
            if let Some(a) = self.pending.iter().find(|a| a.index == first) {
                self.ctx = facts(a, why);
            }
        }
        let frame = assemble(asm);
        if gap > 0 {
            self.stats.dropped += gap as u64;
            self.lose(first, index, frame.as_ref().is_some_and(Frame::is_idr), ev);
        }
        self.pending.retain(|a| (a.index.wrapping_sub(index) as i32) > 0);
        self.next = Some(index.wrapping_add(1));
        let Some(frame) = frame else {
            self.stats.dropped += 1;
            self.ctx = own;
            return self.lose(index, index, false, ev);
        };
        if frame.is_idr() {
            (self.waiting, self.asked, self.reasks, self.have_ref) = (false, None, 0, true);
            (self.rfi, self.rfi_lost) = (None, false);
        } else if self.waiting {
            self.stats.dropped += 1;
            let why = if self.asked.is_some() { Why::Timeout } else { Why::Start };
            self.ask(LossInfo { frame: Some(frame.index), ..LossInfo::new(why) }, Instant::now(), ev);
            return;
        } else if let Some(n) = self.rfi {
            if frame.frame_type == AFTER_RFI {
                (self.rfi, self.rfi_lost) = (None, false); // the host has stopped using the lost frames: decodable again, from this one
            } else {
                // A frame lost or unusable since the request may have been the answer (nothing says which): the next frame cannot be told to be good.
                self.stats.dropped += 1;
                if self.rfi_lost {
                    self.need_idr(self.lost_ctx, ev);
                } else if n + 1 >= RFI_GIVE_UP {
                    self.need_idr(LossInfo { why: Why::Timeout, ..self.rfi_ctx }, ev);
                } else {
                    self.rfi = Some(n + 1);
                }
                return;
            }
        }
        self.stats.frames += 1;
        ev.push(Event::Frame(frame));
    }

    // shortcut: no early loss prediction; the request goes out as soon as the loss is declared (after the reorder grace),
    // not after the next fully received frame (SPEC 8.5, 8.8).
    /// Frames `first` up to `last`, the newest one received, include lost ones: invalidation when it is on, an IDR frame has been delivered, we are not waiting for one and the host's
    /// buffer covers the range stretched to `last` (it stretches it to its newest frame itself, and gives an IDR frame for a range as long as its buffer, SPEC video 10), else an IDR request.
    /// `idr`: the frame that shows the loss is an IDR frame itself: no invalidation is sent (any other path still sends its IDR request, harmless).
    fn lose(&mut self, first: u32, last: u32, idr: bool, ev: &mut Vec<Event>) {
        if self.rfi.is_some() {
            if !self.rfi_lost {
                self.lost_ctx = self.ctx;
            }
            self.rfi_lost = true;
        } else if self.rfi_refs > 0 && self.have_ref && !self.waiting && last.wrapping_sub(first) < self.rfi_refs - 1 {
            if !idr {
                self.rfi = Some(0);
                self.rfi_ctx = self.ctx;
                ev.push(Event::Loss(self.ctx));
                ev.push(Event::Invalidate { first, last });
            }
        } else {
            let info = if self.have_ref { self.ctx } else { LossInfo { why: Why::Start, ..self.ctx } };
            self.need_idr(info, ev);
        }
    }

    /// From now on every frame is discarded until an IDR frame comes; asks for it (a loss during the wait asks again, `REASK_EVERY` apart).
    fn need_idr(&mut self, info: LossInfo, ev: &mut Vec<Event>) {
        (self.rfi, self.rfi_lost, self.waiting) = (None, false, true);
        self.ask(info, Instant::now(), ev);
    }

    /// While waiting for an IDR frame: the first request at once, then again `REASK_EVERY` after the last one, `REASK_SLOW` after `REASK_FAST` unanswered re-asks.
    fn ask(&mut self, info: LossInfo, now: Instant, ev: &mut Vec<Event>) {
        let gap = if self.reasks < REASK_FAST { REASK_EVERY } else { REASK_SLOW };
        if self.asked.is_some_and(|t| now.saturating_duration_since(t) < gap) {
            return;
        }
        self.reasks += u32::from(self.asked.is_some());
        self.asked = Some(now);
        ev.push(Event::Loss(info));
        ev.push(Event::NeedIdr);
    }

    /// The caller's clock, at least every 100 ms: an IDR request that got no answer is asked again even when no frame arrives.
    pub fn tick(&mut self, now: Instant) -> Vec<Event> {
        let mut ev = Vec::new();
        if self.waiting && self.asked.is_some() {
            self.ask(LossInfo::new(Why::Timeout), now, &mut ev);
        }
        ev
    }
}

/// All K data shards of the block are there or can be rebuilt. Returns how many were rebuilt.
fn complete(b: &mut Block, frame: u32, blk: usize, last: usize) -> std::result::Result<usize, ()> {
    let missing: Vec<usize> = (0..b.k).filter(|&i| b.shards[i].is_none()).collect();
    if !missing.is_empty() {
        let template = b.shards.iter().flatten().next().unwrap()[..16].to_vec();
        fec::recover(b.k, &mut b.shards).map_err(|_| ())?;
        for &i in &missing {
            let s = b.shards[i].as_mut().unwrap();
            // Parity was computed with the RTP and FEC-info bytes still zero: rebuild them (SPEC 7.5).
            s[..16].copy_from_slice(&template);
            s[2..4].copy_from_slice(&b.start.wrapping_add(i as u16).to_be_bytes());
            s[20..24].copy_from_slice(&frame.to_le_bytes());
            s[27] = (blk as u8) << 4 | (last as u8) << 6;
            s[28..32].copy_from_slice(&((b.k as u32) << 22 | (i as u32) << 12 | b.pct << 4).to_le_bytes());
            let f = s[24];
            let ok = f & !7 == 0 && f & 1 != 0 && (i != 0 || f & 4 != 0) && (i != b.k - 1 || f & 2 != 0);
            if !ok {
                return Err(());
            }
        }
    }
    b.shards.truncate(b.k); // parity is done with
    b.done = true;
    Ok(missing.len())
}

/// Joins the data shards, strips the 8-byte frame header and the padding of the last packet.
fn assemble(asm: Asm) -> Option<Frame> {
    let shards: Vec<Vec<u8>> = asm.blocks.into_iter().flatten().flat_map(|b| b.shards.into_iter().flatten()).collect();
    let payload = shards[0].len() - HEADER;
    let mut data: Vec<u8> = shards.iter().flat_map(|s| &s[HEADER..]).copied().collect();
    if data.len() <= FRAME_HEADER || data[0] != 1 {
        return None; // not the 8-byte header Apollo sends
    }
    let last = u16::from_le_bytes([data[4], data[5]]) as usize;
    if (1..=payload).contains(&last) {
        data.truncate((shards.len() - 1) * payload + last);
    }
    (data.len() > FRAME_HEADER).then(|| Frame {
        index: asm.index,
        frame_type: data[3],
        host_100us: u16::from_le_bytes([data[1], data[2]]),
        fec: asm.fec,
        held: asm.held,
        t_first: asm.t_first,
        t_last: asm.t_last,
        t_done: asm.t_done,
        t_taken: asm.t_done,
        data: data.split_off(FRAME_HEADER),
    })
}

/// The receive thread: owns the UDP socket, pings from it, depacketizes and hands events over a channel.
pub struct Video {
    rx: Receiver<Event>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<Stats>>>,
    tap: Arc<Mutex<Vec<Vec<u8>>>>,
    /// The receive thread's running totals, for the on-screen stats (`stats`); `finish` still returns the final ones.
    live: Arc<Mutex<Stats>>,
    /// Datagrams from the host so far (`datagrams`).
    heard: Arc<std::sync::atomic::AtomicU64>,
}

impl Video {
    /// `ping` is the 16-character payload from the RTSP SETUP reply.
    pub fn start(host: SocketAddr, ping: [u8; 16], packet_size: usize, rfi: Option<u32>) -> Result<Video> {
        let sock = UdpSocket::bind(if host.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
        sock.set_read_timeout(Some(Duration::from_millis(100)))?;
        let opts = crate::rxopt::from_env()?;
        if opts.rcvbuf {
            match crate::rxopt::set_rcvbuf(&sock, crate::rxopt::RCVBUF) {
                Ok(got) if got < crate::rxopt::RCVBUF => eprintln!("video socket receive buffer: asked {}, granted {got}", crate::rxopt::RCVBUF),
                Ok(_) => {}
                Err(e) => eprintln!("video socket receive buffer not set: {e}"),
            }
        }
        let (tx, rx) = mpsc::sync_channel(128);
        let (stop, tap) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
        let (stop2, tap2) = (stop.clone(), tap.clone());
        let live = Arc::new(Mutex::new(Stats::default()));
        let live2 = live.clone();
        let heard = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let heard2 = heard.clone();
        let thread = std::thread::spawn(move || {
            if opts.prio {
                crate::rxopt::raise_priority();
            }
            receive(sock, host, ping, (packet_size, rfi), tx, &stop2, (&tap2, &live2, &heard2))
        });
        Ok(Video { rx, stop, thread: Some(thread), tap, live, heard })
    }

    /// The next event, waiting up to `wait`. Err when the receive thread died (silence, socket error).
    pub fn next(&mut self, wait: Duration) -> Result<Option<Event>> {
        match self.rx.recv_timeout(wait) {
            Ok(e) => Ok(Some(e)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(match self.thread.take().map(JoinHandle::join) {
                Some(Ok(Err(e))) => e,
                _ => "video receive thread ended".into(),
            }),
        }
    }

    /// The totals so far (frames, dropped, FEC recoveries).
    pub fn stats(&self) -> Stats {
        *self.live.lock().unwrap()
    }

    /// The receive thread still runs (not ended on silence, its 10 s rule or a socket error).
    pub fn alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Datagrams received from the host so far: while it grows, the host is there (a frame need not complete for that).
    pub fn datagrams(&self) -> u64 {
        self.heard.load(Ordering::Relaxed)
    }

    /// The first datagrams received, raw.
    pub fn tap(&self) -> Vec<Vec<u8>> {
        self.tap.lock().unwrap().clone()
    }

    pub fn finish(mut self) -> Result<Stats> {
        self.stop.store(true, Ordering::Relaxed);
        while self.rx.try_recv().is_ok() {} // a send blocked on a full channel must get through
        self.thread.take().ok_or("video receive thread already ended")?.join().map_err(|_| "video receive thread panicked")?
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// SPEC video 1.3: the 16 payload characters, then a big-endian counter that starts at 1.
pub(crate) fn ping_packet(payload: &[u8; 16], counter: u32) -> Vec<u8> {
    [&payload[..], &counter.to_be_bytes()].concat()
}

/// One datagram, or None on a timeout and on the errors that only mean "nothing usable arrived".
pub(crate) fn recv(sock: &UdpSocket, buf: &mut [u8]) -> Result<Option<(usize, SocketAddr)>> {
    match sock.recv_from(buf) {
        Ok(r) => Ok(Some(r)),
        // Windows reports an ICMP "port unreachable" for an earlier ping as a reset on the next read.
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::ConnectionReset) => Ok(None),
        // Windows fails the read of a datagram bigger than the buffer (WSAEMSGSIZE) instead of truncating it:
        // drop it, or anyone could end the stream with one large datagram to this port.
        Err(e) if cfg!(windows) && e.raw_os_error() == Some(10040) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Since when a hold lasts, given whether one does now. Anything handed out meanwhile means the hole it waited for
/// was filled, so the clock starts again for the next one.
pub(crate) fn hold_start(since: Option<Instant>, holding: bool, progressed: bool) -> Option<Instant> {
    holding.then(|| since.filter(|_| !progressed).unwrap_or_else(Instant::now))
}

/// The socket wakes up when the hold runs out, else after 100 ms. `current` is what the socket has now: with
/// `RxOpts::timeout` the syscall is skipped while that is still what is wanted (one per datagram otherwise).
pub(crate) fn read_timeout(sock: &UdpSocket, hold: Option<Instant>, current: &mut Option<Duration>, only_on_change: bool) -> Result<()> {
    let want = if only_on_change { crate::rxopt::wanted_timeout(hold.map(|t| t.elapsed()), Duration::from_millis(100), REORDER_WAIT) } else { hold.map_or(Duration::from_millis(100), |t| REORDER_WAIT.saturating_sub(t.elapsed())).max(Duration::from_millis(1)) };
    crate::rxopt::apply_timeout(sock, want, current, only_on_change)
}

const STATS_EVERY: Duration = Duration::from_millis(250);

/// Whether `Video::stats` is due a fresh copy: at once on a loss or a recovery, else every STATS_EVERY so frames and bytes move on a clean link too.
fn publish_due(now: &Stats, published: &Stats, since: Duration) -> bool {
    (now.dropped, now.recovered) != (published.dropped, published.recovered) || since >= STATS_EVERY
}

fn receive(sock: UdpSocket, host: SocketAddr, ping: [u8; 16], (packet_size, rfi): (usize, Option<u32>), tx: mpsc::SyncSender<Event>, stop: &AtomicBool, (tap, live, heard): (&Mutex<Vec<Vec<u8>>>, &Mutex<Stats>, &std::sync::atomic::AtomicU64)) -> Result<Stats> {
    let (mut published, mut last_publish) = (Stats::default(), Instant::now());
    let mut dep = Depacketizer::new(packet_size).with_rfi(rfi.unwrap_or(0));
    let mut buf = [0u8; 4096];
    let (t0, mut next_ping, mut counter) = (Instant::now(), Instant::now(), 1u32);
    let (mut last_rx, mut first_rx) = (t0, None::<Instant>);
    let (mut last_frame, mut frames) = (None::<Instant>, 0);
    let (mut hold, mut timeout) = (None::<Instant>, Some(Duration::from_millis(100)));
    let timeout_on_change = crate::rxopt::from_env().unwrap_or_default().timeout; // a bad value was refused when the video socket opened
    while !stop.load(Ordering::Relaxed) {
        read_timeout(&sock, hold, &mut timeout, timeout_on_change)?;
        let mut progressed = false;
        if next_ping <= Instant::now() {
            next_ping += PING_EVERY;
            let _ = sock.send_to(&ping_packet(&ping, counter), host); // the host may not be bound yet
            counter += 1;
        }
        match recv(&sock, &mut buf)? {
            Some((n, from)) if from == host => {
                last_rx = Instant::now();
                first_rx.get_or_insert(last_rx);
                heard.fetch_add(1, Ordering::Relaxed);
                let mut tap = tap.lock().unwrap();
                if tap.len() < TAP_LIMIT {
                    tap.push(buf[..n].to_vec());
                }
                drop(tap);
                dep.stats.bytes += n as u64;
                for e in dep.push(&buf[..n]) {
                    progressed = true;
                    if tx.send(e).is_err() {
                        return Ok(dep.stats);
                    }
                }
            }
            _ => {}
        }
        if hold.is_some_and(|t| t.elapsed() >= REORDER_WAIT) {
            for e in dep.flush() {
                if tx.send(e).is_err() {
                    return Ok(dep.stats);
                }
            }
        }
        for e in dep.tick(Instant::now()) {
            if tx.send(e).is_err() {
                return Ok(dep.stats);
            }
        }
        hold = hold_start(hold, dep.holding(), progressed);
        if last_rx.elapsed() > SILENCE {
            return Err("no video datagram for 10 seconds".into());
        }
        // Only what the overlay reads, so the lock is taken on a loss, a recovery or every STATS_EVERY, not on every frame.
        if publish_due(&dep.stats, &published, last_publish.elapsed()) {
            (published, last_publish) = (dep.stats, Instant::now());
            *live.lock().unwrap() = published;
        }
        if dep.stats.frames != frames {
            (frames, last_frame) = (dep.stats.frames, Some(Instant::now()));
        }
        last_frame = last_frame.or(first_rx);
        // Also catches a stream that datagrams keep arriving for but that no longer delivers.
        if last_frame.is_some_and(|t| t.elapsed() > SILENCE) {
            return Err("no complete video frame for 10 seconds while datagrams arrive".into());
        }
    }
    Ok(dep.stats)
}

#[cfg(test)]
mod publish_tests {
    use super::*;

    #[test]
    fn stats_are_published_on_a_loss_or_every_250_ms() {
        let (old, clean) = (Stats::default(), Stats { frames: 60, bytes: 1_000_000, ..Stats::default() });
        let lossy = Stats { dropped: 1, ..old };
        assert!(publish_due(&clean, &old, Duration::from_millis(250)), "Video::stats must publish frames and bytes at least every 250 ms, not only on a loss");
        assert!(!publish_due(&clean, &old, Duration::from_millis(10)), "no lock on every frame");
        assert!(publish_due(&lossy, &old, Duration::ZERO), "a loss is published at once");
    }
}
