#![allow(dead_code)] // each test binary uses a different half
use rand::SeedableRng;
use solclient::apps::{self, App};
use solclient::http::Transport;
use solclient::serverinfo::{self, ServerInfo};
use solclient::session::{self, Session, StreamConfig};
use solclient::rtsp::RtspLink;
use solclient::audio::{AudioPacket, AudioQueue};
use solclient::video::{Depacketizer, Event, Frame};
use solclient::Result;
use rand::Rng;
use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SEED: u64 = 0x50414952;
pub const PIN: &str = "1234";

pub fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pair")
}

pub fn apps_fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/apps")
}

pub struct Outcome {
    pub apps: Vec<App>,
    pub session: Session,
    pub during: ServerInfo,
    pub after: ServerInfo,
}

/// The exchange sequence recorded live and replayed: list, launch Desktop, look, quit, look.
pub fn apps_scenario(t: &mut dyn Transport, uniqueid: &str) -> Result<Outcome> {
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(SEED);
    let apps = apps::list(t, uniqueid, &mut rng)?;
    let desktop = apps::find(&apps, "Desktop").ok_or("no Desktop app")?;
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    let session = session::start(t, uniqueid, desktop, &cfg, &mut rng)?;
    let during = serverinfo::fetch(t, true, uniqueid, &mut rng)?;
    session::quit(t, uniqueid, &mut rng)?;
    let after = serverinfo::fetch(t, true, uniqueid, &mut rng)?;
    Ok(Outcome { apps, session, during, after })
}

/// One request line "http|https <path>" per N.req, its response body in N.resp.
pub type Exchange = (bool, String, Vec<u8>);

/// A fresh directory: files of an older, longer recording must not survive next to the new one.
fn clear(dir: &std::path::Path) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
}

pub fn write_exchanges(dir: &std::path::Path, log: &[Exchange]) {
    clear(dir);
    for (i, (tls, path, body)) in log.iter().enumerate() {
        std::fs::write(dir.join(format!("{i}.req")), format!("{} {path}", if *tls { "https" } else { "http" })).unwrap();
        std::fs::write(dir.join(format!("{i}.resp")), body).unwrap();
    }
}

pub fn read_exchanges(dir: &std::path::Path) -> Vec<Exchange> {
    let mut v = Vec::new();
    while let Ok(req) = std::fs::read_to_string(dir.join(format!("{}.req", v.len()))) {
        let (scheme, path) = req.split_once(' ').unwrap();
        v.push((scheme == "https", path.to_string(), std::fs::read(dir.join(format!("{}.resp", v.len()))).unwrap()));
    }
    v
}

pub struct Recorder<T: Transport> {
    pub inner: T,
    pub log: Vec<Exchange>,
}

impl<T: Transport> Transport for Recorder<T> {
    fn get(&mut self, tls: bool, path: &str) -> Result<Vec<u8>> {
        let body = self.inner.get(tls, path)?;
        self.log.push((tls, path.to_string(), body.clone()));
        Ok(body)
    }
    fn pin_host_cert(&mut self, pem: &[u8]) -> Result<()> {
        self.inner.pin_host_cert(pem)
    }
    fn host(&self) -> Option<&str> {
        self.inner.host()
    }
}

pub struct Replay {
    pub exchanges: Vec<Exchange>,
    pub next: usize,
    pub pinned: Option<Vec<u8>>,
}

impl Transport for Replay {
    fn get(&mut self, tls: bool, path: &str) -> Result<Vec<u8>> {
        let (t, p, body) = self.exchanges.get(self.next).ok_or("more requests than recorded")?;
        if (*t, p.as_str()) != (tls, path) {
            return Err(format!("request {} differs from the recording:\n  sent     {tls} {path}\n  recorded {t} {p}", self.next).into());
        }
        self.next += 1;
        Ok(body.clone())
    }
    fn pin_host_cert(&mut self, pem: &[u8]) -> Result<()> {
        self.pinned = Some(pem.to_vec());
        Ok(())
    }
}

pub fn rtsp_fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rtsp")
}

pub fn control_fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/control")
}

/// (request, response) raw bytes, N.req and N.resp.
pub type RtspExchange = (Vec<u8>, Vec<u8>);

pub fn write_rtsp(dir: &std::path::Path, log: &[RtspExchange]) {
    clear(dir);
    for (i, (req, resp)) in log.iter().enumerate() {
        std::fs::write(dir.join(format!("{i}.req")), req).unwrap();
        std::fs::write(dir.join(format!("{i}.resp")), resp).unwrap();
    }
}

pub fn read_rtsp(dir: &std::path::Path) -> Vec<RtspExchange> {
    let mut v = Vec::new();
    while let Ok(req) = std::fs::read(dir.join(format!("{}.req", v.len()))) {
        v.push((req, std::fs::read(dir.join(format!("{}.resp", v.len()))).unwrap()));
    }
    v
}

pub struct RtspRecorder<T: RtspLink> {
    pub inner: T,
    pub log: Vec<RtspExchange>,
}

impl<T: RtspLink> RtspLink for RtspRecorder<T> {
    fn roundtrip(&mut self, request: &[u8]) -> Result<Vec<u8>> {
        let resp = self.inner.roundtrip(request)?;
        self.log.push((request.to_vec(), resp.clone()));
        Ok(resp)
    }
}

pub struct RtspReplay {
    pub exchanges: Vec<RtspExchange>,
    pub next: usize,
}

impl RtspLink for RtspReplay {
    fn roundtrip(&mut self, request: &[u8]) -> Result<Vec<u8>> {
        let (req, resp) = self.exchanges.get(self.next).ok_or("more requests than recorded")?;
        if req != request {
            return Err(format!("RTSP request {} differs from the recording:\n  sent     {:?}\n  recorded {:?}", self.next, String::from_utf8_lossy(request), String::from_utf8_lossy(req)).into());
        }
        self.next += 1;
        Ok(resp.clone())
    }
}

/// Control envelopes as hex text: N.send (ours, the first 12) and N.recv (the host's, the first 4).
pub fn write_control(dir: &std::path::Path, tap: &[(bool, Vec<u8>)], key: &[u8; 16]) {
    clear(dir);
    std::fs::write(dir.join("key"), hex::encode(key)).unwrap();
    let (mut s, mut r) = (0, 0);
    for (sent, bytes) in tap {
        let n = if *sent { &mut s } else { &mut r };
        if *n >= if *sent { 12 } else { 4 } {
            continue;
        }
        std::fs::write(dir.join(format!("{n}.{}", if *sent { "send" } else { "recv" })), hex::encode(bytes)).unwrap();
        *n += 1;
    }
}

pub fn read_control(dir: &std::path::Path, name: &str) -> Vec<u8> {
    hex::decode(std::fs::read_to_string(dir.join(name)).unwrap().trim()).unwrap()
}

pub fn video_fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/video")
}

/// Raw video datagrams as hex, one file per datagram, in arrival order.
pub fn write_video(dir: &std::path::Path, datagrams: &[Vec<u8>]) {
    clear(dir);
    for (i, d) in datagrams.iter().enumerate() {
        std::fs::write(dir.join(format!("{i}")), hex::encode(d)).unwrap();
    }
}

pub fn read_video(dir: &std::path::Path) -> Vec<Vec<u8>> {
    let mut v = Vec::new();
    while let Ok(h) = std::fs::read_to_string(dir.join(format!("{}", v.len()))) {
        v.push(hex::decode(h.trim()).unwrap());
    }
    v
}

/// The synthetic test-pattern clip (see tests/fixtures/README.md for the ffmpeg command that made it).
pub fn clip() -> Vec<u8> {
    std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/testsrc2.h264")).unwrap()
}

/// An Annex B clip cut into frames, `(is_idr, bytes)`: SPS, PPS and SEI stay with the slice after them. One slice per
/// frame (the clip is made with one encoder thread), so a frame ends with its slice NAL.
pub fn clip_frames(clip: &[u8]) -> Vec<(bool, Vec<u8>)> {
    let mut starts: Vec<usize> = (0..clip.len() - 3).filter(|&i| clip[i..i + 3] == [0, 0, 1]).map(|i| if i > 0 && clip[i - 1] == 0 { i - 1 } else { i }).collect();
    starts.push(clip.len());
    let (mut out, mut from) = (Vec::new(), 0);
    for w in starts.windows(2) {
        let nal = clip[w[0] + if clip[w[0]] == 0 && clip[w[0] + 1] == 0 && clip[w[0] + 2] == 0 { 4 } else { 3 }] & 0x1F;
        if nal == 1 || nal == 5 {
            out.push((nal == 5, clip[from..w[1]].to_vec()));
            from = w[1];
        }
    }
    out
}

/// The clip as the host would send it: one frame per FEC block set, P = 1392, at most 212 data packets per block, 20 %
/// parity but at least 2 packets (SPEC video 5), frame indexes from 1, sequence numbers from 0. Made by our own encoder.
pub fn clip_datagrams(clip: &[u8]) -> Vec<Vec<u8>> {
    let mut seq = 0u16;
    clip_frames(clip)
        .iter()
        .enumerate()
        .flat_map(|(i, (idr, bytes))| {
            let parity = ((bytes.len() + 8).div_ceil(1392 - 16) * 20).div_ceil(100).max(2);
            let f = synth_frame(seq, i as u32 + 1, if *idr { 2 } else { 1 }, bytes, 1392, 212, parity);
            seq = seq.wrapping_add(f.len() as u16);
            f
        })
        .collect()
}

/// A frame as the host puts it on the wire (SPEC video 5): `psize` is the negotiated packet size P, blocks hold
/// at most `k_max` data packets, each gets `parity` parity packets. Sequence numbers start at `seq0`.
pub fn synth_frame(seq0: u16, index: u32, frame_type: u8, stream: &[u8], psize: usize, k_max: usize, parity: usize) -> Vec<Vec<u8>> {
    let (plen, b) = (psize - 16, psize + 16);
    let mut bytes = vec![1, 0, 0, frame_type, 0, 0, 0, 0];
    bytes.extend(stream);
    let n = bytes.len().div_ceil(plen);
    let last = bytes.len() - (n - 1) * plen;
    bytes[4..6].copy_from_slice(&(last as u16).to_le_bytes());
    bytes.resize(n * plen, 0);
    let chunks: Vec<&[u8]> = bytes.chunks(plen * k_max).collect();
    let (mut out, mut seq) = (Vec::new(), seq0);
    for (blk, chunk) in chunks.iter().enumerate() {
        let k = chunk.len() / plen;
        let data: Vec<Vec<u8>> = chunk
            .chunks(plen)
            .enumerate()
            .map(|(i, payload)| {
                let mut s = vec![0u8; b];
                s[16..20].copy_from_slice(&((seq.wrapping_add(i as u16) as u32) << 8).to_le_bytes());
                s[20..24].copy_from_slice(&index.to_le_bytes());
                s[24] = 1 | if i == 0 { 4 } else { 0 } | if i == k - 1 { 2 } else { 0 };
                s[26] = 0x10;
                s[32..].copy_from_slice(payload);
                s
            })
            .collect();
        let par = solclient::fec::encode(parity, &data);
        let pct = (100 * parity / k) as u32;
        let mut all: Vec<Vec<u8>> = data.into_iter().chain(par).collect();
        for (i, s) in all.iter_mut().enumerate() {
            s[0] = 0x90;
            s[2..4].copy_from_slice(&seq.wrapping_add(i as u16).to_be_bytes());
            s[4..8].copy_from_slice(&(index * 1500).to_be_bytes());
            s[20..24].copy_from_slice(&index.to_le_bytes());
            s[27] = (blk as u8) << 4 | ((chunks.len() - 1) as u8) << 6;
            s[28..32].copy_from_slice(&((k as u32) << 22 | (i as u32) << 12 | pct << 4).to_le_bytes());
        }
        seq = seq.wrapping_add((k + parity) as u16);
        out.extend(all);
    }
    out
}

fn frames_of(d: &mut Depacketizer, dgs: impl IntoIterator<Item = Vec<u8>>) -> Vec<Frame> {
    dgs.into_iter().flat_map(|p| d.push(&p)).filter_map(|e| if let Event::Frame(f) = e { Some(f) } else { None }).collect()
}

/// Real datagrams, parity included: the frames they complete must come out byte for byte the same when up to P data
/// packets of every block are dropped (the first P, then the last P) and rebuilt from the host's parity.
/// Returns (frames checked, data packets rebuilt).
pub fn fec_cross_check(datagrams: &[Vec<u8>]) -> (usize, usize) {
    let frame_of = |d: &[u8]| u32::from_le_bytes(d[20..24].try_into().unwrap());
    let mut d = Depacketizer::new(datagrams[0].len() - 16);
    let reference = frames_of(&mut d, datagrams.iter().cloned());
    assert!(reference.first().is_some_and(|f| f.is_idr()), "no complete IDR frame among the datagrams");
    // A frame cut off by the end of the capture is not in the reference: leave its packets out.
    let whole: Vec<Vec<u8>> = datagrams.iter().filter(|p| reference.iter().any(|f| f.index == frame_of(p))).cloned().collect();
    let mut rebuilt = 0;
    for last in [false, true] {
        let mut dropped = 0;
        let kept: Vec<Vec<u8>> = whole
            .iter()
            .filter(|p| {
                let info = u32::from_le_bytes(p[28..32].try_into().unwrap());
                let (k, idx, pct) = ((info >> 22) as usize, ((info >> 12) & 0x3ff) as usize, (info >> 4) & 0xff);
                let parity = (k * pct as usize).div_ceil(100);
                let n = parity.min(k);
                let hit = idx < k && if last { idx >= k - n } else { idx < n };
                dropped += hit as usize;
                !hit
            })
            .cloned()
            .collect();
        let mut d = Depacketizer::new(datagrams[0].len() - 16);
        let got = frames_of(&mut d, kept);
        for (a, b) in got.iter().zip(&reference) {
            assert!(a == b, "frame {} rebuilt from parity differs from the received one (drop {}): {} vs {} bytes, first difference at {:?}, rebuilt {} frames of {}", b.index, if last { "last" } else { "first" }, a.data.len(), b.data.len(), a.data.iter().zip(&b.data).position(|(x, y)| x != y), got.len(), reference.len());
        }
        assert_eq!(got.len(), reference.len(), "frames lost when parity was needed (drop {})", if last { "last" } else { "first" });
        assert_eq!(d.stats.recovered as usize, dropped);
        rebuilt += dropped;
    }
    (reference.len(), rebuilt)
}

pub fn audio_fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio")
}

/// Audio datagrams are stored like video ones; `key` (hex) and `keyid` (decimal) are the session's stream key and key id.
pub fn write_audio(dir: &std::path::Path, datagrams: &[Vec<u8>], key: &[u8; 16], key_id: u32) {
    write_video(dir, datagrams);
    std::fs::write(dir.join("key"), hex::encode(key)).unwrap();
    std::fs::write(dir.join("keyid"), key_id.to_string()).unwrap();
}

pub fn read_audio_crypt(dir: &std::path::Path) -> ([u8; 16], u32) {
    (read_control(dir, "key").try_into().unwrap(), std::fs::read_to_string(dir.join("keyid")).unwrap().trim().parse().unwrap())
}

/// (block base, shard 0..4 data, 4..6 parity) of an audio datagram.
pub fn audio_shard(d: &[u8]) -> (u16, usize) {
    if d[1] == 0x7F {
        (u16::from_be_bytes([d[14], d[15]]), 4 + d[12] as usize)
    } else {
        let seq = u16::from_be_bytes([d[2], d[3]]);
        (seq & !3, (seq & 3) as usize)
    }
}

pub fn audio_packets(q: &mut AudioQueue, dgs: impl IntoIterator<Item = Vec<u8>>) -> Vec<AudioPacket> {
    dgs.into_iter().flat_map(|d| q.push(&d)).collect()
}

/// Real datagrams, parity included: with 1 or 2 data packets of every block dropped (all but the first block, which
/// starts the stream), the queue must give the very packets the undamaged blocks give, rebuilt from the host's parity.
/// Returns (blocks, data packets rebuilt).
pub fn audio_fec_cross_check(datagrams: &[Vec<u8>], crypt: Option<([u8; 16], u32)>) -> (usize, usize) {
    let mut shards: std::collections::BTreeMap<u16, std::collections::BTreeSet<usize>> = Default::default();
    datagrams.iter().for_each(|d| {
        let (b, i) = audio_shard(d);
        shards.entry(b).or_default().insert(i);
    });
    let whole: Vec<Vec<u8>> = datagrams.iter().filter(|d| shards[&audio_shard(d).0].len() == 6).cloned().collect();
    let first = audio_shard(&whole[0]).0;
    let blocks = whole.len() / 6;
    let reference = audio_packets(&mut AudioQueue::new(5, crypt), whole.clone());
    assert!(reference.iter().filter(|p| !p.is_gap()).count() >= 4 * (blocks - 1), "reference gave {} packets of {blocks} blocks", reference.len());
    let mut rebuilt = 0;
    for drop in [&[1][..], &[2], &[0, 3], &[0, 1], &[2, 3]] {
        let kept: Vec<Vec<u8>> = whole.iter().filter(|d| {
            let (b, i) = audio_shard(d);
            b == first || !drop.contains(&i)
        }).cloned().collect();
        let mut q = AudioQueue::new(5, crypt);
        let got = audio_packets(&mut q, kept);
        assert!(got == reference, "packets rebuilt from parity differ from the received ones (dropping shards {drop:?})");
        assert_eq!(q.stats.recovered as usize, (blocks - 1) * drop.len());
        rebuilt += q.stats.recovered as usize;
    }
    (blocks, rebuilt)
}

/// Annex B looking bytes of `len` that never form a start code after the first one.
pub fn bitstream(len: usize, seed: u8) -> Vec<u8> {
    let mut v = vec![0, 0, 0, 1];
    v.extend((0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed) | 0x80));
    v
}

/// Host-to-client packet damage, seeded so a run repeats: a packet is dropped with probability `drop`, else held back
/// with probability `reorder` and let out after `hold` later packets. Counts what it did.
pub struct Impair {
    rng: rand_chacha::ChaCha8Rng,
    drop: f64,
    reorder: f64,
    hold: usize,
    held: Vec<(usize, Vec<u8>)>,
    pub forwarded: u64,
    pub dropped: u64,
    pub reordered: u64,
    /// While true nothing passes, in either direction (a network that is away); share one between the relays of a stream.
    pub blackout: Arc<AtomicBool>,
}

impl Impair {
    pub fn new(seed: u64, drop: f64, reorder: f64, hold: usize) -> Impair {
        Impair { rng: rand_chacha::ChaCha8Rng::seed_from_u64(seed), drop, reorder, hold, held: Vec::new(), forwarded: 0, dropped: 0, reordered: 0, blackout: Arc::default() }
    }

    /// What comes out when `pkt` goes in: the packet itself, then the held ones whose wait is over.
    pub fn push(&mut self, pkt: Vec<u8>) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        self.held.iter_mut().for_each(|h| h.0 -= 1);
        let due: Vec<_> = self.held.extract_if(.., |h| h.0 == 0).map(|h| h.1).collect();
        if self.blackout.load(Ordering::Relaxed) || self.rng.gen_bool(self.drop) {
            self.dropped += 1;
        } else if self.hold > 0 && self.rng.gen_bool(self.reorder) {
            self.reordered += 1;
            self.held.push((self.hold, pkt));
        } else {
            out.push(pkt);
        }
        out.extend(due);
        self.forwarded += out.len() as u64;
        out
    }

    /// The end of the stream (or a quiet moment): nothing is waiting any longer.
    pub fn flush(&mut self) -> Vec<Vec<u8>> {
        self.forwarded += self.held.len() as u64;
        self.held.drain(..).map(|h| h.1).collect()
    }
}

/// A one-way network path on a virtual clock (microseconds), seeded so a run repeats: a datagram sent at `t` is lost with
/// probability `loss`, else it arrives `delay` plus a uniform 0..=`jitter` later. With `fifo` it never arrives before one
/// sent earlier (queueing jitter, the usual internet case); without it packets overtake each other (reordering).
pub struct Path {
    rng: rand_chacha::ChaCha8Rng,
    pub delay: u64,
    pub jitter: u64,
    pub loss: f64,
    pub fifo: bool,
    last: u64,
}

impl Path {
    pub fn new(seed: u64, delay_ms: u64, jitter_ms: u64, loss: f64, fifo: bool) -> Path {
        Path { rng: rand_chacha::ChaCha8Rng::seed_from_u64(seed), delay: delay_ms * 1000, jitter: jitter_ms * 1000, loss, fifo, last: 0 }
    }

    /// When the datagram sent at `t` arrives; None when it is lost.
    pub fn arrival(&mut self, t: u64) -> Option<u64> {
        if self.rng.gen_bool(self.loss) {
            return None;
        }
        let due = t + self.delay + self.rng.gen_range(0..=self.jitter);
        if self.fifo {
            self.last = self.last.max(due);
        }
        Some(if self.fifo { self.last } else { due })
    }
}

/// A loopback UDP relay for one flow. The client talks to `addr`; its datagrams go to the host unchanged and the
/// host's come back through `Impair`, each `delay` late.
pub struct Relay {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    threads: Option<([std::thread::JoinHandle<()>; 2], std::thread::JoinHandle<Impair>)>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Relay {
    pub fn start(host: SocketAddr, mut impair: Impair, delay: Duration) -> Relay {
        let (down, up) = (UdpSocket::bind("127.0.0.1:0").unwrap(), UdpSocket::bind("127.0.0.1:0").unwrap());
        let tick = Some(Duration::from_millis(50));
        down.set_read_timeout(tick).unwrap();
        up.set_read_timeout(tick).unwrap();
        let (addr, client, stop) = (down.local_addr().unwrap(), Arc::new(Mutex::new(None::<SocketAddr>)), Arc::new(AtomicBool::new(false)));
        let (down2, up2, client2, stop2, stop3) = (down.try_clone().unwrap(), up.try_clone().unwrap(), client.clone(), stop.clone(), stop.clone());
        let blackout = impair.blackout.clone();
        let to_host = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while !stop2.load(Ordering::Relaxed) {
                if let Ok((n, from)) = down2.recv_from(&mut buf) {
                    *client2.lock().unwrap() = Some(from);
                    if !blackout.load(Ordering::Relaxed) {
                        let _ = up2.send_to(&buf[..n], host);
                    }
                }
            }
        });
        // Packets wait in the channel for their due time, so a delay never slows the receiving down.
        let (tx, rx) = std::sync::mpsc::channel::<(Instant, Vec<u8>)>();
        let to_client = std::thread::spawn(move || {
            for (due, p) in rx {
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                if let Some(c) = *client.lock().unwrap() {
                    let _ = down.send_to(&p, c);
                }
            }
        });
        let damage = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while !stop3.load(Ordering::Relaxed) {
                let out = match up.recv_from(&mut buf) {
                    Ok((n, _)) => impair.push(buf[..n].to_vec()),
                    Err(_) => impair.flush(), // quiet: held packets must not wait for ever
                };
                out.into_iter().for_each(|p| tx.send((Instant::now() + delay, p)).unwrap());
            }
            impair
        });
        Relay { addr, stop, threads: Some(([to_host, to_client], damage)) }
    }

    /// Stops the relay; what it did.
    pub fn finish(mut self) -> Impair {
        self.stop.store(true, Ordering::Relaxed);
        let (helpers, damage) = self.threads.take().unwrap();
        let impair = damage.join().unwrap(); // its channel closes, which ends the sender
        helpers.into_iter().for_each(|h| h.join().unwrap());
        impair
    }
}

pub mod livehost;
pub mod shaped;
