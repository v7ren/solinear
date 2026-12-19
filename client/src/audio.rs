//! Audio receive, SPEC.md "Audio stream": datagrams in, Opus packets out in sequence order, FEC and AES in between.
//! The host also wants its ping (SPEC audio 2): without one it ends the whole session about 10 seconds after the
//! encoder starts ("Initial Ping Timeout"), video and control included. Stereo only; decoding is a later slice.
use crate::fec;
use crate::video::{hold_start, ping_packet, read_timeout, recv, REORDER_WAIT};
use crate::Result;
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use aes::Aes128;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const DATA: u8 = 0x61;
const FEC: u8 = 0x7F;
const MAX_DATAGRAM: usize = 1400;
/// Shards of the fixed 4+2 scheme (SPEC audio 5).
const K: usize = 4;
const P: usize = 2;
/// SPEC audio 5.5: the parity rows of the generator matrix, row-major; the video construction does not give these.
pub const PARITY: [[u8; K]; P] = [[0x77, 0x40, 0x38, 0x0E], [0xC7, 0xA7, 0x0D, 0x6C]];
/// A block further ahead of the next one expected than this, or further behind, is forged or corrupt, not loss.
const MAX_AHEAD: i16 = 64;
const MAX_BEHIND: i16 = 16;
/// This many datagrams in a row outside that window mean the host's numbering changed: follow it.
const RESYNC_AFTER: u32 = 8;
const PING_EVERY: Duration = Duration::from_millis(500);
const TAP_LIMIT: usize = 256;

/// One Opus packet, or, with empty `data`, a gap: nothing could be had for `seq` (the decoder conceals it).
#[derive(Debug, Clone, PartialEq)]
pub struct AudioPacket {
    pub seq: u16,
    /// Milliseconds, the host's clock for this packet.
    pub timestamp: u32,
    pub data: Vec<u8>,
}

impl AudioPacket {
    pub fn is_gap(&self) -> bool {
        self.data.is_empty()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Stats {
    /// Data packets that arrived (duplicates and datagrams outside the window not counted).
    pub received: u64,
    /// Data packets rebuilt from parity.
    pub recovered: u64,
    /// Gap markers: lost for good, undecryptable, or dropped because the consumer lagged.
    pub lost: u64,
}

/// Queue the output is steered to: little latency, enough to ride out a late packet. An empty queue is primed to it.
pub const TARGET_QUEUE_MS: u32 = 40;
/// Ceiling of the output queue: past it the audio is too far behind the picture, so packets are dropped until the
/// queue is back at the target.
pub const HIGH_QUEUE_MS: u32 = 100;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct PaceStats {
    pub played: u64,
    pub dropped: u64,
    /// Packets that found the output queue empty (the first one of a stream too); each one was primed with silence.
    pub found_empty: u64,
}

/// The totals of two outputs, one after the other (a reconnect).
impl std::ops::Add for PaceStats {
    type Output = PaceStats;
    fn add(self, o: PaceStats) -> PaceStats {
        PaceStats { played: self.played + o.played, dropped: self.dropped + o.dropped, found_empty: self.found_empty + o.found_empty }
    }
}

/// Keeps the audio queued in the output device between 0 and about 100 ms (basic A/V sync): per decoded packet, from
/// what the device still has queued, prime, play or drop. Over the ceiling it drops a whole run, down to the target,
/// not one packet now and then; from empty it first primes the target's worth of silence so real-time input sits near
/// the target instead of at 0. No clock inside: the caller reads the queue. The queue it sees is the device buffer
/// only, not the audio engine's own latency or packets waiting in the player's channel.
// shortcut: a lost packet (a gap) is just silence of the same length, nothing is stretched or filled; add concealment when it is audible.
#[derive(Default)]
pub struct Pacer {
    dropping: bool,
    pub stats: PaceStats,
}

impl Pacer {
    /// None: drop the packet (`dur_ms` long). Some(ms): write `ms` of silence first (0 normally, the target when the
    /// queue was empty), then the packet.
    pub fn admit(&mut self, queued_ms: u32, dur_ms: u32) -> Option<u32> {
        let mut prime = 0;
        if queued_ms == 0 {
            self.stats.found_empty += 1;
            (self.dropping, prime) = (false, TARGET_QUEUE_MS);
        } else if queued_ms <= TARGET_QUEUE_MS {
            self.dropping = false;
        } else if queued_ms + dur_ms > HIGH_QUEUE_MS {
            self.dropping = true;
        }
        self.stats.played += !self.dropping as u64;
        self.stats.dropped += self.dropping as u64;
        (!self.dropping).then_some(prime)
    }
}

#[derive(Default)]
struct Block {
    /// Sequence number of data shard 0, a multiple of 4.
    base: u16,
    /// Timestamp of data shard 0.
    ts: Option<u32>,
    data: [Option<Vec<u8>>; K],
    parity: [Option<Vec<u8>>; P],
    /// Data shards already handed out, in order.
    emitted: usize,
    tried: bool,
}

pub struct AudioQueue {
    /// Packet duration in ms, the timestamp step.
    dur: u32,
    /// Stream key and key id when audio is encrypted.
    crypt: Option<([u8; 16], u32)>,
    /// Base of the block being emitted; None until the first data packet decides where to start.
    next: Option<u16>,
    pending: Vec<Block>,
    strays: u32,
    /// Last packet emitted, to date a gap nothing else dates.
    clock: Option<(u16, u32)>,
    pub stats: Stats,
}

impl AudioQueue {
    pub fn new(dur_ms: u32, crypt: Option<([u8; 16], u32)>) -> AudioQueue {
        AudioQueue { dur: dur_ms, crypt, next: None, pending: Vec::new(), strays: 0, clock: None, stats: Stats::default() }
    }

    /// Feeds one datagram, in any order; returns the packets it released, in sequence order.
    // shortcut: the host's startup backlog is not dropped (SPEC audio 6.1). Add it when playback exists and the latency can be heard.
    pub fn push(&mut self, pkt: &[u8]) -> Vec<AudioPacket> {
        let mut out = Vec::new();
        if self.absorb(pkt) {
            self.release(false, &mut out);
        }
        out
    }

    /// True while a hole is waiting for its packet (SPEC audio 6.5). The caller calls `flush` once this has lasted
    /// `REORDER_WAIT`; the queue itself keeps no clock.
    pub fn holding(&self) -> bool {
        let Some(next) = self.next else { return false };
        self.pending.iter().any(|b| b.base != next || b.data.iter().skip(b.emitted + 1).any(Option::is_some) || b.parity.iter().any(Option::is_some))
    }

    /// The wait is over: everything held is released, a gap for each packet that is still missing.
    pub fn flush(&mut self) -> Vec<AudioPacket> {
        let mut out = Vec::new();
        self.release(true, &mut out);
        out
    }

    /// Stores the datagram; false when it is not usable.
    fn absorb(&mut self, pkt: &[u8]) -> bool {
        if !(12..=MAX_DATAGRAM).contains(&pkt.len()) || pkt[0] != 0x80 {
            return false;
        }
        let seq = u16::from_be_bytes([pkt[2], pkt[3]]);
        match pkt[1] {
            DATA => {
                let payload = &pkt[12..];
                // Ciphertext is whole AES blocks; plain Opus is never empty.
                if payload.is_empty() || (self.crypt.is_some() && !payload.len().is_multiple_of(16)) {
                    return false;
                }
                let (base, idx) = (seq & !3, (seq & 3) as usize);
                // Start at a block start, so the first block is whole: this one when its first packet is it.
                self.next.get_or_insert(if idx == 0 { base } else { base.wrapping_add(4) });
                let ts = u32::from_be_bytes(pkt[4..8].try_into().unwrap()).wrapping_sub(idx as u32 * self.dur);
                let Some(b) = self.block(base) else { return false };
                if b.data[idx].is_some() {
                    return false;
                }
                b.data[idx] = Some(payload.to_vec());
                b.ts.get_or_insert(ts);
                self.stats.received += 1;
                true
            }
            FEC => {
                // After the RTP header: shard index, protected payload type, block base, base timestamp, SSRC, parity.
                if pkt.len() <= 24 || pkt[12] as usize >= P || pkt[13] != DATA {
                    return false;
                }
                let (j, base) = (pkt[12] as usize, u16::from_be_bytes([pkt[14], pkt[15]]));
                let ts = u32::from_be_bytes(pkt[16..20].try_into().unwrap());
                if base & 3 != 0 {
                    return false;
                }
                let Some(b) = self.block(base) else { return false };
                if b.parity[j].is_some() {
                    return false;
                }
                b.parity[j] = Some(pkt[24..].to_vec());
                b.ts.get_or_insert(ts);
                true
            }
            _ => false,
        }
    }

    /// The block at `base`, made when new. None before the start is known and outside the window of blocks we take.
    fn block(&mut self, base: u16) -> Option<&mut Block> {
        let next = self.next?;
        let rel = (base.wrapping_sub(next) as i16) / 4;
        if !(-MAX_BEHIND..=MAX_AHEAD).contains(&rel) {
            self.strays += 1;
            if self.strays < RESYNC_AFTER {
                return None;
            }
            (self.pending, self.next) = (Vec::new(), Some(base)); // whatever was held is out of date
        }
        self.strays = 0;
        if rel < 0 && self.next != Some(base) {
            return None; // late: already emitted or given up
        }
        let at = self.pending.iter().position(|b| b.base == base).unwrap_or_else(|| {
            self.pending.push(Block { base, ..Default::default() });
            self.pending.len() - 1
        });
        Some(&mut self.pending[at])
    }

    /// Hands out what is ready, blocks in order. A packet that is missing waits for its turn, until `force`.
    fn release(&mut self, force: bool, out: &mut Vec<AudioPacket>) {
        while let Some(next) = self.next {
            let Some(i) = self.pending.iter().position(|b| b.base == next) else {
                if !force || self.pending.is_empty() {
                    return;
                }
                (0..K).for_each(|idx| self.emit(next, None, None, idx, out)); // the whole block never arrived
                self.next = Some(next.wrapping_add(4));
                continue;
            };
            let mut b = self.pending.remove(i);
            self.stats.recovered += recover(&mut b) as u64;
            while b.emitted < K {
                let d = b.data[b.emitted].as_deref();
                if d.is_none() && !force {
                    break;
                }
                self.emit(next, b.ts, d, b.emitted, out);
                b.emitted += 1;
            }
            if b.emitted < K {
                self.pending.insert(i, b); // waits for its missing packets
                return;
            }
            self.next = Some(next.wrapping_add(4));
        }
    }

    fn emit(&mut self, base: u16, block_ts: Option<u32>, payload: Option<&[u8]>, idx: usize, out: &mut Vec<AudioPacket>) {
        let seq = base.wrapping_add(idx as u16);
        let timestamp = block_ts
            .map(|t| t.wrapping_add(idx as u32 * self.dur))
            .or_else(|| self.clock.map(|(s, t)| t.wrapping_add(self.dur.wrapping_mul(seq.wrapping_sub(s) as u32))))
            .unwrap_or(0);
        let data = payload
            .and_then(|p| match &self.crypt {
                Some((key, id)) => decrypt(key, &iv(*id, seq), p).ok(), // a bad frame is dropped (SPEC audio 7)
                None => Some(p.to_vec()),
            })
            .unwrap_or_default();
        self.stats.lost += data.is_empty() as u64;
        self.clock = Some((seq, timestamp));
        out.push(AudioPacket { seq, timestamp, data });
    }
}

/// Rebuilds missing data shards from the parity that arrived (SPEC audio 5). Returns how many.
fn recover(b: &mut Block) -> usize {
    let have = b.data.iter().chain(&b.parity).flatten().count();
    let missing = b.data.iter().filter(|d| d.is_none()).count();
    if b.tried || missing == 0 || have < K {
        return 0;
    }
    b.tried = true; // a block whose shards differ in length stays as it is
    let mut shards: Vec<Option<Vec<u8>>> = b.data.iter().chain(&b.parity).cloned().collect();
    if fec::recover_with(K, &mut shards, &|i, j| PARITY[j][i]).is_err() {
        return 0;
    }
    for (d, s) in b.data.iter_mut().zip(shards) {
        d.get_or_insert_with(|| s.unwrap());
    }
    missing
}

/// SPEC audio 7: the key id plus the RTP sequence number, modulo 2^32, big-endian in the first 4 bytes.
fn iv(key_id: u32, seq: u16) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[..4].copy_from_slice(&key_id.wrapping_add(seq as u32).to_be_bytes());
    iv
}

/// AES-128-CBC, then PKCS#7 padding removed. Err when the length is no whole number of blocks or the padding is bad.
pub fn decrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    unpad(cbc_decrypt(key, iv, data)?)
}

fn cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err("ciphertext is not a whole number of AES blocks".into());
    }
    let aes = Aes128::new(key.into());
    let mut out = data.to_vec();
    let mut prev = *iv;
    for block in out.chunks_mut(16) {
        let cipher: [u8; 16] = block.try_into().unwrap();
        aes.decrypt_block(GenericArray::from_mut_slice(block));
        block.iter_mut().zip(prev).for_each(|(b, p)| *b ^= p);
        prev = cipher;
    }
    Ok(out)
}

fn unpad(mut v: Vec<u8>) -> Result<Vec<u8>> {
    let pad = *v.last().ok_or("empty")? as usize;
    if !(1..=16).contains(&pad) || v.len() < pad || v[v.len() - pad..].iter().any(|&b| b as usize != pad) {
        return Err("bad PKCS#7 padding".into());
    }
    v.truncate(v.len() - pad);
    Ok(v)
}

/// The receive thread: owns the UDP socket, pings from it (the host answers to the ping's source), runs the queue.
pub struct Audio {
    rx: Receiver<AudioPacket>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<Stats>>>,
    tap: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Audio {
    /// `ping` is the 16-character payload from the RTSP SETUP reply.
    pub fn start(host: SocketAddr, ping: [u8; 16], dur_ms: u32, crypt: Option<([u8; 16], u32)>) -> Result<Audio> {
        let sock = UdpSocket::bind(if host.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
        sock.set_read_timeout(Some(Duration::from_millis(100)))?;
        let (tx, rx) = mpsc::sync_channel(256);
        let (stop, tap) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
        let (stop2, tap2) = (stop.clone(), tap.clone());
        let thread = std::thread::spawn(move || receive(sock, host, ping, AudioQueue::new(dur_ms, crypt), tx, &stop2, &tap2));
        Ok(Audio { rx, stop, thread: Some(thread), tap })
    }

    /// The next packet, waiting up to `wait`. Err when the receive thread died (socket error).
    pub fn next(&mut self, wait: Duration) -> Result<Option<AudioPacket>> {
        match self.rx.recv_timeout(wait) {
            Ok(p) => Ok(Some(p)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(match self.thread.take().map(JoinHandle::join) {
                Some(Ok(Err(e))) => e,
                _ => "audio receive thread ended".into(),
            }),
        }
    }

    /// The first datagrams received, raw.
    pub fn tap(&self) -> Vec<Vec<u8>> {
        self.tap.lock().unwrap().clone()
    }

    pub fn finish(mut self) -> Result<Stats> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().ok_or("audio receive thread already ended")?.join().map_err(|_| "audio receive thread panicked")?
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn receive(sock: UdpSocket, host: SocketAddr, ping: [u8; 16], mut queue: AudioQueue, tx: mpsc::SyncSender<AudioPacket>, stop: &AtomicBool, tap: &Mutex<Vec<Vec<u8>>>) -> Result<Stats> {
    let mut buf = [0u8; 2048];
    // Half a period after the video ping: Apollo keeps the sender of both pings in one slot (SPEC video 1.1).
    let (mut next_ping, mut counter) = (Instant::now() + PING_EVERY / 2, 1u32);
    let (mut hold, mut timeout) = (None::<Instant>, Some(Duration::from_millis(100)));
    let timeout_on_change = crate::rxopt::from_env().unwrap_or_default().timeout; // a bad value was refused when the video socket opened
    while !stop.load(Ordering::Relaxed) {
        read_timeout(&sock, hold, &mut timeout, timeout_on_change)?;
        if next_ping <= Instant::now() {
            next_ping += PING_EVERY;
            let _ = sock.send_to(&ping_packet(&ping, counter), host); // the host may not be bound yet
            counter += 1;
        }
        let mut got = Vec::new();
        if let Some((n, from)) = recv(&sock, &mut buf)? {
            if from == host {
                let mut tap = tap.lock().unwrap();
                if tap.len() < TAP_LIMIT {
                    tap.push(buf[..n].to_vec());
                }
                drop(tap);
                got = queue.push(&buf[..n]);
            }
        }
        if hold.is_some_and(|t| t.elapsed() >= REORDER_WAIT) {
            got.extend(queue.flush());
        }
        hold = hold_start(hold, queue.holding(), !got.is_empty());
        for p in got {
            // Never block: a full channel would stop the pings and the host ends the session.
            match tx.try_send(p) {
                Err(mpsc::TrySendError::Full(p)) => queue.stats.lost += !p.is_gap() as u64, // a gap is counted already
                Err(mpsc::TrySendError::Disconnected(_)) => return Ok(queue.stats),
                Ok(()) => {}
            }
        }
    }
    Ok(queue.stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncrypt;
    use rand::{seq::SliceRandom, Rng, SeedableRng};

    const KEY: [u8; 16] = [0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f, 0x3c];
    const KEY_ID: u32 = 0xFFFF_FFF0; // the sum with a sequence number wraps modulo 2^32
    const DUR: u32 = 5;

    fn cbc_encrypt(key: &[u8; 16], iv: &[u8; 16], pt: &[u8]) -> Vec<u8> {
        let pad = 16 - pt.len() % 16;
        let mut out = [pt, &vec![pad as u8; pad]].concat();
        let aes = Aes128::new(key.into());
        let mut prev = *iv;
        for b in out.chunks_mut(16) {
            b.iter_mut().zip(prev).for_each(|(x, p)| *x ^= p);
            aes.encrypt_block(GenericArray::from_mut_slice(b));
            prev.copy_from_slice(b);
        }
        out
    }

    /// The host's side (SPEC audio 3, 5, 7): per block 4 data datagrams then 2 parity, `crypt` for ciphertext.
    /// Returns the datagrams per block and the plaintext packets. Packet n has sequence number seq0 + n, timestamp n * 5.
    fn host(seq0: u16, blocks: usize, crypt: bool) -> (Vec<Vec<Vec<u8>>>, Vec<Vec<u8>>) {
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(3);
        let (mut out, mut plain) = (Vec::new(), Vec::new());
        for b in 0..blocks {
            let len = 20 + b % 7; // equal inside a block, different between blocks
            let base = seq0.wrapping_add(4 * b as u16);
            let pts: Vec<Vec<u8>> = (0..4).map(|_| (0..len).map(|_| rng.gen()).collect()).collect();
            let shards: Vec<Vec<u8>> = pts.iter().enumerate().map(|(i, p)| if crypt { cbc_encrypt(&KEY, &iv(KEY_ID, base.wrapping_add(i as u16)), p) } else { p.clone() }).collect();
            let parity = fec::encode_with(P, &shards, &|i, j| PARITY[j][i]);
            let ts = |i: usize| (4 * b + i) as u32 * DUR;
            let mut dg: Vec<Vec<u8>> = shards
                .iter()
                .enumerate()
                .map(|(i, s)| [&[0x80, DATA][..], &base.wrapping_add(i as u16).to_be_bytes(), &ts(i).to_be_bytes(), &[0; 4], s].concat())
                .collect();
            for (j, p) in parity.iter().enumerate() {
                dg.push([&[0x80, FEC][..], &base.wrapping_add(4 + j as u16).to_be_bytes(), &[0; 8], &[j as u8, DATA], &base.to_be_bytes(), &ts(0).to_be_bytes(), &[0; 4], p].concat());
            }
            out.push(dg);
            plain.extend(pts);
        }
        (out, plain)
    }

    fn queue(crypt: bool) -> AudioQueue {
        AudioQueue::new(DUR, crypt.then_some((KEY, KEY_ID)))
    }

    fn feed<'a>(q: &mut AudioQueue, dgs: impl IntoIterator<Item = &'a Vec<u8>>) -> Vec<AudioPacket> {
        dgs.into_iter().flat_map(|d| q.push(d)).collect()
    }

    /// Packets n.. of the stream that starts at `seq0`, as the queue should deliver them.
    fn expect(seq0: u16, first: usize, plain: &[Vec<u8>]) -> Vec<AudioPacket> {
        plain.iter().enumerate().map(|(n, d)| AudioPacket { seq: seq0.wrapping_add((first + n) as u16), timestamp: (first + n) as u32 * DUR, data: d.clone() }).collect()
    }

    /// A simulated device draining the queue in real time; `waits` are the ms between packets.
    /// Returns (max queue after a write, the pacer, queue after each packet).
    fn sim(start_queue: f64, waits: impl Iterator<Item = f64>) -> (f64, Pacer, Vec<f64>) {
        let (mut q, mut max, mut p, mut trace) = (start_queue, 0f64, Pacer::default(), Vec::new());
        for w in waits {
            q = (q - w).max(0.0);
            if let Some(prime) = p.admit(q as u32, 5) {
                q += 5.0 + prime as f64;
            }
            max = max.max(q);
            trace.push(q);
        }
        (max, p, trace)
    }

    #[test]
    fn pacing_real_time_input_from_an_empty_queue_is_primed_to_the_target_and_never_drops() {
        let (max, p, trace) = sim(0.0, std::iter::repeat_n(5.0, 12_000));
        assert_eq!(p.stats, PaceStats { played: 12_000, dropped: 0, found_empty: 1 });
        assert!(max <= TARGET_QUEUE_MS as f64 + 5.0);
        assert!(trace[1..].iter().all(|q| (TARGET_QUEUE_MS as f64..=TARGET_QUEUE_MS as f64 + 5.0).contains(q)), "settles at 40-45 ms");
    }

    #[test]
    fn pacing_input_one_percent_fast_stays_under_the_high_mark_and_drops_little() {
        let n = (60_000.0 * 1.01 / 5.0) as usize; // 60 s of the device's time
        let (max, p, _) = sim(TARGET_QUEUE_MS as f64, std::iter::repeat_n(5.0 / 1.01, n));
        let frac = p.stats.dropped as f64 / n as f64;
        eprintln!("1% fast: max queue {max:.1} ms, dropped {} of {n} ({:.2}%)", p.stats.dropped, frac * 100.0);
        assert!(max <= HIGH_QUEUE_MS as f64 + 5.0, "{max}");
        assert!(p.stats.dropped > 0 && frac < 0.02);
    }

    #[test]
    fn pacing_cuts_a_500_ms_burst_back_to_the_target() {
        // After a stall the queue is empty; then 100 packets arrive at once, then real time again.
        let waits = std::iter::repeat_n(0.0, 100).chain(std::iter::repeat_n(5.0, 40));
        let (max, p, trace) = sim(0.0, waits);
        eprintln!("burst: max queue {max:.1} ms, dropped {}, queue after 100 ms {:.1}", p.stats.dropped, trace[119]);
        assert!(max <= HIGH_QUEUE_MS as f64 + 5.0, "{max}");
        assert!(trace[119] <= TARGET_QUEUE_MS as f64 + 5.0, "{}", trace[119]); // 20 packets (100 ms) after the burst
        assert!(p.stats.dropped >= 70);
    }

    #[test]
    fn pacing_an_underrun_then_normal_flow_drops_nothing() {
        let waits = std::iter::repeat_n(5.0, 50).chain([500.0]).chain(std::iter::repeat_n(5.0, 500));
        let (_, p, _) = sim(0.0, waits);
        assert_eq!(p.stats.dropped, 0);
        assert_eq!(p.stats.found_empty, 2); // the start and the stall; each primed
    }

    #[test]
    fn cbc_matches_nist_sp_800_38a_f_2_2() {
        let iv: [u8; 16] = (0..16).collect::<Vec<u8>>().try_into().unwrap();
        let ct = hex::decode("7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b273bed6b8e3c1743b7116e69e222295163ff1caa1681fac09120eca307586e1a7").unwrap();
        let pt = hex::decode("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710").unwrap();
        assert_eq!(cbc_decrypt(&KEY, &iv, &ct).unwrap(), pt);
        // With the padding block after it, through the test encryptor and the real decrypt.
        let padded = cbc_encrypt(&KEY, &iv, &pt);
        assert_eq!((&padded[..64], padded.len()), (&ct[..], 80));
        assert_eq!(decrypt(&KEY, &iv, &padded).unwrap(), pt);
        assert!(decrypt(&KEY, &iv, &ct[..60]).is_err() && decrypt(&KEY, &iv, &[]).is_err());
    }

    #[test]
    fn pkcs7_padding_is_checked() {
        assert_eq!(unpad([&[7u8; 9][..], &[7; 7]].concat()).unwrap(), [7; 9]);
        assert_eq!(unpad(vec![16; 16]).unwrap(), []);
        assert_eq!(unpad([&[1u8; 15][..], &[1]].concat()).unwrap(), [1; 15]);
        for bad in [vec![0u8; 16], vec![17; 16], [&[1u8; 14][..], &[2, 3]].concat(), [&[9u8; 15][..], &[2]].concat(), vec![]] {
            assert!(unpad(bad.clone()).is_err(), "{bad:?}");
        }
        // Wrong key: the padding of the garbage is almost never right (this one is not).
        let ct = cbc_encrypt(&KEY, &[0; 16], &[5; 30]);
        assert!(decrypt(&[1; 16], &[0; 16], &ct).is_err());
        assert_eq!(decrypt(&KEY, &[0; 16], &ct).unwrap(), [5; 30]);
    }

    #[test]
    fn the_parity_matrix_recovers_every_two_losses() {
        let (blocks, plain) = host(0, 2, false);
        for lost in [[0, 1], [0, 2], [0, 3], [1, 2], [1, 3], [2, 3]] {
            let mut q = queue(false);
            feed(&mut q, &blocks[0]); // the stream has started
            let got = feed(&mut q, blocks[1].iter().enumerate().filter(|(i, _)| !lost.contains(i)).map(|(_, d)| d));
            assert_eq!(got, expect(0, 4, &plain[4..]), "lost {lost:?}");
            assert_eq!(q.stats, Stats { received: 6, recovered: 2, lost: 0 });
        }
    }

    #[test]
    fn in_order_plain_and_encrypted_with_the_sequence_number_wrapping() {
        for crypt in [false, true] {
            let seq0 = 65_528;
            let (blocks, plain) = host(seq0, 6, crypt); // 65528..65535, then 0..15
            let mut q = queue(crypt);
            // Data packets come out as they arrive, parity or not: after the 4 data datagrams of block 0 all 4 are out.
            assert_eq!(feed(&mut q, &blocks[0][..4]).len(), 4);
            let got = [feed(&mut q, &blocks[0][4..]), feed(&mut q, blocks[1..].iter().flatten())].concat();
            assert_eq!(got, expect(seq0, 4, &plain[4..]), "crypt {crypt}");
            assert_eq!(q.stats, Stats { received: 24, recovered: 0, lost: 0 });
        }
    }

    #[test]
    fn shuffled_within_a_block_and_duplicated() {
        let (blocks, plain) = host(100, 8, true);
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(9);
        let mut q = queue(true);
        let mut got = feed(&mut q, &blocks[0]); // the first block in order: it decides where the stream starts
        for b in &blocks[1..] {
            let mut dg: Vec<&Vec<u8>> = b.iter().chain(b.iter().take(3)).collect(); // three duplicates
            dg.shuffle(&mut rng);
            got.extend(feed(&mut q, dg));
        }
        assert_eq!(got, expect(100, 0, &plain));
        assert_eq!(q.stats.lost, 0);
    }

    #[test]
    fn one_and_two_losses_per_block_are_recovered_and_three_become_gaps() {
        for crypt in [false, true] {
            let (blocks, plain) = host(0, 5, crypt);
            let drop: [&[usize]; 5] = [&[1], &[0, 3], &[2], &[1, 2], &[0, 1, 3]]; // the last block loses three
            let mut q = queue(crypt);
            let mut got = Vec::new();
            for (b, d) in blocks.iter().zip(drop) {
                got.extend(feed(&mut q, b.iter().enumerate().filter(|(i, _)| !d.contains(i)).map(|(_, p)| p)));
            }
            got.extend(q.flush()); // the wait for the last block's packets is over
            let want = expect(0, 0, &plain);
            assert_eq!(got.len(), 20, "crypt {crypt}");
            assert!(!q.holding());
            assert_eq!(got[..16], want[..16]);
            // Block 4 had only data packet 2 and both parity packets: 3 shards, not enough.
            for (i, g) in got[16..20].iter().enumerate() {
                assert_eq!(g.is_gap(), i != 2, "packet {}", 16 + i);
                assert_eq!((g.seq, g.timestamp), (16 + i as u16, 5 * (16 + i as u32)));
            }
            assert_eq!(got[18], want[18]);
            assert_eq!((q.stats.recovered, q.stats.lost), (1 + 2 + 1 + 2, 3));
        }
    }

    #[test]
    fn a_missing_block_is_four_gaps_and_a_late_packet_is_ignored() {
        let (blocks, plain) = host(0, 5, false);
        let mut q = queue(false);
        let mut got = feed(&mut q, &blocks[0]);
        got.extend(feed(&mut q, blocks[3].iter().chain(&blocks[4])));
        assert!(q.holding());
        got.extend(q.flush());
        assert_eq!(got.iter().map(|p| p.is_gap()).collect::<Vec<_>>(), [vec![false; 4], vec![true; 8], vec![false; 8]].concat());
        assert_eq!(got.iter().map(|p| p.seq).collect::<Vec<_>>(), (0..20).collect::<Vec<u16>>());
        assert_eq!(got[8].timestamp, 40); // dated from the last packet before the hole
        assert_eq!(got[12..], expect(0, 12, &plain[12..])[..]);
        assert!(feed(&mut q, &blocks[1]).is_empty() && feed(&mut q, &blocks[0]).is_empty(), "late packets");
        assert_eq!(q.stats.lost, 8);
    }

    #[test]
    fn starts_at_the_first_whole_block_and_follows_a_new_numbering() {
        let (blocks, plain) = host(0, 4, false);
        let mut q = queue(false);
        // Joined mid-block: packets 2 and 3 of block 0 and its parity are dropped, block 1 is the first one delivered.
        assert!(feed(&mut q, &blocks[0][2..]).is_empty());
        assert_eq!(feed(&mut q, &blocks[1]), expect(0, 4, &plain[4..8]));
        // The host restarts at 1000 (a multiple of 4): after 8 stray datagrams in a row we follow it.
        let (fresh, plain2) = host(1000, 3, false);
        let got = feed(&mut q, fresh.iter().flatten());
        // Block 1000 is lost to the strays, 1004's first packet too (parity rebuilds it): all of 1004..1011 come out whole.
        assert_eq!(got.iter().map(|p| p.seq).collect::<Vec<_>>(), (1004..1012).collect::<Vec<u16>>());
        assert!(got.iter().all(|p| p.data == plain2[p.seq as usize - 1000]));
    }

    #[test]
    fn garbage_is_ignored_without_panic_and_does_not_disturb_the_stream() {
        let (blocks, plain) = host(0, 20, true);
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(5);
        let mut q = queue(true);
        let mut got = Vec::new();
        for b in &blocks {
            for d in b {
                got.extend(q.push(d));
                // Between valid datagrams: random bytes of every size up to past the cap, and structured near-misses.
                let n = [0, 1, 11, 12, 13, 23, 24, 25, 100, 1400, 1401, 3000][rng.gen_range(0..12)];
                let mut junk: Vec<u8> = (0..n).map(|_| rng.gen()).collect();
                if n > 2 && rng.gen() {
                    junk[0] = 0x80;
                    junk[1] = [DATA, FEC, 0x62][rng.gen_range(0..3)];
                }
                let mut fecish = vec![0x80, FEC, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, rng.gen_range(0..4), DATA, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3];
                fecish[14] = rng.gen(); // a base that is rarely a multiple of 4
                let far = [&[0x80, DATA][..], &rng.gen::<u16>().to_be_bytes(), &[0; 8], &[1; 16]].concat();
                for j in [junk, fecish, far] {
                    got.extend(q.push(&j));
                }
            }
        }
        // Forged packets may cost a block here and there but must never put wrong audio out or panic.
        for p in &got {
            if !p.is_gap() {
                assert_eq!(p.data, plain[p.seq as usize], "seq {}", p.seq);
            }
        }
        assert!(got.iter().filter(|p| !p.is_gap()).count() >= 40);
        // Exact oracles for single bad datagrams.
        let mut q = queue(true);
        let (b, _) = host(0, 1, true);
        let mut bad = b[0][0].clone();
        bad[0] = 0x81;
        let mut odd = b[0][1].clone();
        odd.push(0); // not whole AES blocks
        let mut big = b[0][1].clone();
        big.resize(1401, 0);
        let mut idx2 = b[0][4].clone();
        idx2[12] = 2;
        let mut base3 = b[0][4].clone();
        base3[15] = 3;
        for d in [&bad, &odd, &big, &idx2, &base3, &b[0][4][..24].to_vec(), &vec![0x80, DATA, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]] {
            assert!(q.push(d).is_empty());
        }
        assert_eq!(q.stats, Stats::default());
        assert_eq!(feed(&mut q, &b[0]).len(), 4);
    }
}
