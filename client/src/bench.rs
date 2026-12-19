//! Latency benchmark, the pure part: a barcode that carries a timestamp (drawn by `examples/bench_pattern.rs`, read back
//! from decoded frames by `play --bench`) and the numbers computed from many readings. No Windows types.
//!
//! Layout, left to right, one row of black/white cells (white = 1): 6 start guard cells 101010, 40 bits of time in
//! microseconds (most significant first, wraps every 2^40 us = 12.7 days), 8 check bits, 6 stop guard cells 010101.
//! The check is the XOR of the five time bytes with 0xA5, so any single flipped cell is caught.

use crate::video::Frame;
use std::time::Instant;

pub const CELLS: usize = 60;
/// Cell and bar size in physical pixels on the host's desktop: at least 16 px so cells survive a 1080p to 720p scale.
pub const CELL_PX: u32 = 16;
pub const BAR_W: u32 = CELLS as u32 * CELL_PX;
pub const BAR_H: u32 = 48;
const GUARD: usize = 6;
const MASK: u64 = (1 << 40) - 1;
/// The darkest and lightest guard cell must differ by this much (of 255), else this is no barcode (blank, grey, mush).
const MIN_CONTRAST: i32 = 64;

fn guard(i: usize) -> bool {
    i.is_multiple_of(2) // 101010; the stop guard is its inverse
}

fn check(v: u64) -> u8 {
    v.to_le_bytes()[..5].iter().fold(0xA5, |a, b| a ^ b)
}

/// The cells for `value` (its low 40 bits).
pub fn encode(value: u64) -> [bool; CELLS] {
    let v = value & MASK;
    let word = v << 8 | u64::from(check(v));
    let mut cells = [false; CELLS];
    for (i, c) in cells.iter_mut().enumerate() {
        *c = match i {
            i if i < GUARD => guard(i),
            i if i >= CELLS - GUARD => !guard(i - (CELLS - GUARD)),
            i => word >> (47 - (i - GUARD)) & 1 == 1,
        };
    }
    cells
}

/// The time in a row of luma samples taken at the cell centres. None when there is no barcode: too little contrast
/// between the guards, a guard or data cell that is not clearly black or white (blended, scaled to mush), or a bad check.
pub fn decode(luma: &[u8]) -> Option<u64> {
    if luma.len() != CELLS {
        return None;
    }
    let is_guard = |i: usize| !(GUARD..CELLS - GUARD).contains(&i);
    let g = || luma.iter().enumerate().filter(|(i, _)| is_guard(*i)).map(|(_, v)| i32::from(*v));
    let (lo, hi) = (g().min()?, g().max()?);
    if hi - lo < MIN_CONTRAST {
        return None;
    }
    let q = (hi - lo) / 4;
    let cell = |v: u8| match i32::from(v) {
        v if v <= lo + q => Some(false),
        v if v >= hi - q => Some(true),
        _ => None,
    };
    let want = encode(0);
    let mut word = 0u64;
    for (i, v) in luma.iter().enumerate() {
        let bit = cell(*v)?;
        match i {
            i if is_guard(i) => (bit == want[i]).then_some(())?,
            _ => word = word << 1 | u64::from(bit),
        }
    }
    (word & 0xFF == u64::from(check(word >> 8))).then_some(word >> 8)
}

/// `later - earlier` in microseconds for two 40-bit clock readings that may have wrapped in between (the shorter way round).
pub fn diff_us(later: u64, earlier: u64) -> i64 {
    let d = later.wrapping_sub(earlier) & MASK;
    if d >= 1 << 39 {
        d as i64 - (1 << 40)
    } else {
        d as i64
    }
}

#[derive(Debug, PartialEq)]
pub struct Pct {
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub mean: f64,
    pub max: f64,
}

/// Nearest-rank percentiles; sorts `v`. None when empty.
pub fn pct(v: &mut [f64]) -> Option<Pct> {
    v.sort_by(f64::total_cmp);
    let at = |p: f64| v[(((p / 100.0) * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1];
    (!v.is_empty()).then(|| Pct { p50: at(50.0), p95: at(95.0), p99: at(99.0), mean: v.iter().sum::<f64>() / v.len() as f64, max: v[v.len() - 1] })
}

/// `median X.X ms (p95 X.X, max X.X, n frames)` of microsecond readings, or `no frames`.
fn us_fig(us: &[u32]) -> String {
    pct(&mut us.iter().map(|&u| f64::from(u) / 1000.0).collect::<Vec<_>>()).map_or("no frames".into(), |p| format!("median {:.1} ms (p95 {:.1}, max {:.1}, {} frames)", p.p50, p.p95, p.max, us.len()))
}

/// The `--stats` latency line of a player that keeps (host_100us, first packet to present us) per presented frame; host 0 (unknown) is left out of the host figure.
pub fn latency_line(per_frame: &[(u16, u32)]) -> String {
    let host: Vec<u32> = per_frame.iter().filter(|l| l.0 > 0).map(|l| u32::from(l.0) * 100).collect();
    let recv: Vec<u32> = per_frame.iter().map(|l| l.1).collect();
    format!("latency: host processing {}, receive (first packet) to present {}", us_fig(&host), us_fig(&recv))
}

/// Where one frame's time went inside this client, in microseconds, from the stamps on `video::Frame` and the player's own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stages {
    /// Host frame processing time (frame header); 0 = unknown.
    pub host: u32,
    /// First to last needed datagram.
    pub span: u32,
    /// Last datagram to frame complete (assembly, FEC rebuild).
    pub assemble: u32,
    /// Complete to taken from the channel (reorder hold, the hop to the session loop).
    pub hop: u32,
    /// Taken to decoder input (waiting inside the player loop).
    pub queue: u32,
    /// Frames the player had already decoded in the same loop turn when it took this one (0 = first of its turn): this
    /// frame sat in the channel behind their decode, and only the last of a turn is presented.
    pub behind: u16,
    /// Picture to the start of its draw, only on a waitable swap chain: how long it waited for a free slot.
    pub owed_wait: Option<u32>,
    /// Decoder input to its picture.
    pub decode: u32,
    /// Barcode read-back (bench mode only): runs AFTER `Present` returned, so it is not in `present`; its blocking Map
    /// waits for the GPU and holds the next loop turn.
    pub readback: u32,
    /// Picture to `Present` returned; None for a frame that was never presented.
    pub present: Option<u32>,
    pub fec: bool,
    pub held: bool,
}

fn us(later: Instant, earlier: Instant) -> u32 {
    later.saturating_duration_since(earlier).as_micros() as u32
}

impl Stages {
    /// Everything up to the decoder's picture; `present` and `readback` are filled in later.
    pub fn new(f: &Frame, t_input: Instant, t_picture: Instant) -> Stages {
        Stages {
            host: u32::from(f.host_100us) * 100,
            span: us(f.t_last, f.t_first),
            assemble: us(f.t_done, f.t_last),
            hop: us(f.t_taken, f.t_done),
            queue: us(t_input, f.t_taken),
            decode: us(t_picture, t_input),
            fec: f.fec,
            held: f.held,
            ..Default::default()
        }
    }

    /// Our part, first datagram to `Present` returned.
    pub fn ours_first(&self) -> Option<u32> {
        Some(self.ours_last()? + self.span)
    }

    /// Our part from the last needed datagram.
    pub fn ours_last(&self) -> Option<u32> {
        Some(self.assemble + self.hop + self.queue + self.decode + self.present?)
    }
}

/// One decoded frame. Times are QPC microseconds of this PC; `t_host` is what the barcode said (low 40 bits).
#[derive(Debug, Clone, Default)]
pub struct Sample {
    pub t_host: Option<u64>,
    pub t_decoded: u64,
    /// Only for a frame that was drawn and presented (a newer frame of the same decode burst replaces older ones).
    pub t_presented: Option<u64>,
    /// The vblank the swap chain's frame statistics say the frame was shown at (see `DisplayTracker`); `replaced` when a
    /// later present took its place before any vblank showed it. Both empty: not resolved (no statistics, run ended).
    pub t_displayed: Option<u64>,
    pub replaced: bool,
    /// When the GPU was seen to have finished the blit (an event query polled right after `Present` and then each loop
    /// turn): an upper bound with the polling's granularity.
    pub t_gpu: Option<u64>,
    pub st: Stages,
}

/// One reading of `IDXGISwapChain::GetFrameStatistics`, times in QPC microseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameStat {
    pub present_count: u32,
    pub present_refresh: u32,
    pub sync_refresh: u32,
    pub sync_qpc_us: u64,
}

/// Maps swap chain frame statistics back to the presents we made.
///
/// What the documentation says (Microsoft's DXGI_FRAME_STATISTICS page): `PresentCount` counts images presented to the
/// monitor and "is not necessarily the same" as the number of Present calls; `PresentRefreshCount` is the vblank count at
/// which the LAST image was presented; `SyncRefreshCount` is the vblank count when the scheduler last sampled the clock and
/// `SyncQPCTime` is that QueryPerformanceCounter sample. So `SyncQPCTime` belongs to `SyncRefreshCount`, which is not
/// always `PresentRefreshCount`: the vblank of our frame is `SyncQPCTime - (SyncRefreshCount - PresentRefreshCount)` refresh
/// periods, and the period is estimated here from two readings with different `SyncRefreshCount`.
/// NOT confirmed by the documentation, to be checked against a measurement: (1) whether `PresentCount` is numbered like
/// `GetLastPresentCount` (assumed; the run prints both ends so a mismatch shows), (2) for a composed (DWM) flip-model
/// window, whether "presented" means the vblank at which DWM's composition holding our buffer was shown (assumed) or when
/// DWM latched it, (3) for independent flip (DWM out of the way) whether it is the vblank of the flip itself, (4) with
/// tearing, which vblank counts for a flip in the middle of a scan. In no case is the panel's own delay included.
#[derive(Debug, Default)]
pub struct DisplayTracker {
    open: std::collections::VecDeque<(u32, usize)>,
    /// The previous reading, and the first one since the last disjoint (the long baseline of the period estimate).
    last: Option<FrameStat>,
    anchor: Option<FrameStat>,
    period_us: Option<f64>,
    pub disjoint: u64,
}

/// What `DisplayTracker::observe` decided for one of our presents.
#[derive(Debug, PartialEq)]
pub enum Shown {
    At(u64),
    /// A newer present took its place before any vblank showed it (no vblank was free for it).
    Replaced,
    /// The statistics skipped it but vblanks were free, or the period was unknown: no verdict. Counted as unresolved.
    NotSeen,
}

/// Presents kept waiting for a statistics reading; the oldest go first when statistics never come.
const OPEN_MAX: usize = 1024;

impl DisplayTracker {
    /// Our present number `count` (`GetLastPresentCount` after `Present`) carries `sample`.
    pub fn record(&mut self, count: u32, sample: usize) {
        if self.open.len() >= OPEN_MAX {
            self.open.pop_front();
        }
        self.open.push_back((count, sample));
    }

    /// `GetFrameStatistics` said DXGI_ERROR_FRAME_STATISTICS_DISJOINT: the clock reference was lost (mode change, display
    /// sleep), so the period estimate and the last readings cannot be combined with later ones.
    pub fn disjoint(&mut self) {
        self.disjoint += 1;
        (self.last, self.anchor, self.period_us) = (None, None, None);
    }

    /// A reading. Returns what became known about the presents it covers (those up to `present_count`): the one numbered
    /// `present_count` was shown at a vblank; an older one the statistics skipped is `Replaced` only when the refresh
    /// counter advanced by at most one since the previous reading (the single vblank was taken by the newer frame), else
    /// `NotSeen`. The period is estimated from the first reading since the last disjoint to this one (a long baseline);
    /// with a variable refresh rate it is not constant and a vblank time derived from it is only approximate.
    pub fn observe(&mut self, s: FrameStat) -> Vec<(usize, Shown)> {
        let prev = self.last.replace(s);
        let anchor = *self.anchor.get_or_insert(s);
        let (vblanks, us) = (s.sync_refresh.wrapping_sub(anchor.sync_refresh), s.sync_qpc_us.wrapping_sub(anchor.sync_qpc_us));
        if (1..1 << 20).contains(&vblanks) && us > 0 && us < 1 << 62 {
            self.period_us = Some(us as f64 / f64::from(vblanks));
        }
        let back = s.sync_refresh.wrapping_sub(s.present_refresh) as i32;
        let at = match (back, self.period_us) {
            (0, _) => Some(s.sync_qpc_us),
            (_, Some(p)) => Some((s.sync_qpc_us as f64 - f64::from(back) * p).max(0.0) as u64),
            (_, None) => None,
        };
        // No vblank was free for a skipped present if the shown frame's vblank follows the previous one directly.
        let tight = prev.is_some_and(|p| s.present_refresh.wrapping_sub(p.present_refresh) <= 1);
        let mut out = Vec::new();
        while let Some(&(count, sample)) = self.open.front() {
            let ahead = count.wrapping_sub(s.present_count) as i32;
            if ahead > 0 {
                break;
            }
            self.open.pop_front();
            out.push((sample, match (ahead == 0, at) {
                (true, Some(t)) => Shown::At(t),
                (false, _) if tight => Shown::Replaced,
                _ => Shown::NotSeen,
            }));
        }
        out
    }
}

fn fmt(p: Option<Pct>) -> String {
    p.map_or("n/a".into(), |p| format!("p50 {:.2}  p95 {:.2}  p99 {:.2}  mean {:.2}  max {:.2}", p.p50, p.p95, p.p99, p.mean, p.max))
}

/// Gaps between consecutive times in ms, and their distance from the nominal gap.
fn jitter(times: &[u64], fps: u32) -> (Option<Pct>, Option<Pct>) {
    let gaps: Vec<f64> = times.windows(2).map(|w| diff_us(w[1], w[0]) as f64 / 1000.0).collect();
    let off: Vec<f64> = gaps.iter().map(|g| (g - 1000.0 / f64::from(fps)).abs()).collect();
    (pct(&mut gaps.clone()), pct(&mut { off }))
}

/// The summary block `play --bench` prints. `stream` describes the stream, `read` is the mean cost of one read-back (microseconds) and the number of read-back copies skipped because the ring was busy,
/// `odd_decodes` the decode calls that gave other than exactly one picture (a lagging decoder: the stages then belong to other frames).
/// The percentiles leave out the first `WARMUP_US` of the run (the stream starts slowly); their max is printed apart.
pub const WARMUP_US: i64 = 500_000;

pub fn report(samples: &[Sample], fps: u32, stream: &str, read: (f64, u64), odd_decodes: u64) -> String {
    let rate = |t: Vec<u64>| if t.len() < 2 { 0.0 } else { (t.len() - 1) as f64 * 1e6 / diff_us(t[t.len() - 1], t[0]).max(1) as f64 };
    let dec_t: Vec<u64> = samples.iter().map(|s| s.t_decoded).collect();
    let pres_t: Vec<u64> = samples.iter().filter_map(|s| s.t_presented).collect();
    let first = samples.first().map_or(0, |s| s.t_decoded);
    let warm = |s: &&Sample| diff_us(s.t_decoded, first) < WARMUP_US;
    let steady: Vec<&Sample> = samples.iter().filter(|s| !warm(s)).collect();
    let lat = |from: &[&Sample], f: fn(&Sample) -> Option<u64>| -> Vec<f64> { from.iter().filter_map(|s| Some(diff_us(f(s)?, s.t_host?) as f64 / 1000.0)).collect() };
    let start: Vec<&Sample> = samples.iter().filter(warm).collect();
    let startmax = |f: fn(&Sample) -> Option<u64>| pct(&mut lat(&start, f)).map_or("n/a".into(), |p| format!("{:.2}", p.max));
    let (dj, dd) = jitter(&steady.iter().map(|s| s.t_decoded).collect::<Vec<_>>(), fps);
    let (pj, pd) = jitter(&steady.iter().filter_map(|s| s.t_presented).collect::<Vec<_>>(), fps);
    let readable = samples.iter().filter(|s| s.t_host.is_some()).count();
    format!(
        "benchmark: {stream}\n  percentiles skip the first 0.5 s ({} frames); their max (by decode time / by present time) was {} / {} ms\n  samples {} (pictures that were presented; a decoded picture replaced before its Present has none), with a readable barcode {readable}, with a present time {}\n  rate by decode time {:.1}, by present time {:.1}\n{}  interval by decode time (ms) {}\n  |interval - {:.2}| by decode time {}\n  presented interval (ms)   {}\n  presented |interval - {:.2}| {}\n  read-back cost per frame {:.0} us (copy queued after Present, mapped later without waiting), copies skipped (ring busy) {}\n  decode calls that did not give exactly one picture: {odd_decodes}\n{}",
        start.len(),
        startmax(|s| Some(s.t_decoded)),
        startmax(|s| s.t_presented),
        samples.len(),
        pres_t.len(),
        rate(dec_t),
        rate(pres_t),
        if readable == 0 && !samples.is_empty() {
            "  desktop composed rows left out: no barcode was read (--fullscreen covers the pattern, or no pattern program ran)\n".to_string()
        } else {
            format!("  latency desktop composed to decoded (ms)   {}\n  latency desktop composed to presented (ms) {}\n", fmt(pct(&mut lat(&steady, |s| Some(s.t_decoded)))), fmt(pct(&mut lat(&steady, |s| s.t_presented))))
        },
        fmt(dj),
        1000.0 / f64::from(fps),
        fmt(dd),
        fmt(pj),
        1000.0 / f64::from(fps),
        fmt(pd),
        read.0,
        read.1,
        stage_table(&steady),
    ) + &display_block(samples, &steady)
}

/// The rows that exist only when the display statistics were read (`DisplayTracker`): ms, steady-state frames.
fn display_block(all: &[Sample], steady: &[&Sample]) -> String {
    if !all.iter().any(|s| s.t_displayed.is_some() || s.replaced || s.t_gpu.is_some()) {
        return String::new();
    }
    let d = |a: Option<u64>, b: Option<u64>| Some(diff_us(a?, b?) as f64 / 1000.0);
    let row = |name: &str, f: &dyn Fn(&Sample) -> Option<f64>| format!("\n  {name:<44}{}", fmt(pct(&mut steady.iter().filter_map(|s| f(s)).collect::<Vec<_>>())));
    let behind: Vec<f64> = steady.iter().map(|s| f64::from(s.st.behind)).collect();
    let behind = pct(&mut behind.clone()).map_or("n/a".into(), |p| format!("frames in the channel behind another of the same turn: p99 {:.0}, max {:.0}, {} frames", p.p99, p.max, steady.iter().filter(|s| s.st.behind > 0).count()));
    let host = all.iter().any(|s| s.t_host.is_some());
    let mut shown: Vec<u64> = all.iter().filter_map(|s| s.t_displayed).collect();
    shown.dedup();
    let presented = all.iter().filter(|s| s.t_presented.is_some()).count();
    let n = |f: fn(&Sample) -> bool| all.iter().filter(|s| f(s)).count();
    // Both ends are the QPC clock, so the Present-returned stamp joins the Instant-based first-packet figure exactly.
    let first = |s: &Sample| Some(f64::from(s.st.ours_first()?) / 1000.0 + d(s.t_displayed, s.t_presented)?);
    format!(
        "\ndisplay (frame statistics; Present returned is the reference, the panel's own delay is not included)\n  displayed fps {:.1} (distinct vblanks showing one of our frames)\n  presented {presented}: shown {}, replaced before any vblank showed them {}, unresolved {}{}{}{}{}\n  {behind}",
        rate_of(&shown),
        n(|s| s.t_displayed.is_some()),
        n(|s| s.replaced),
        n(|s| s.t_presented.is_some() && s.t_displayed.is_none() && !s.replaced),
        row("OUR PART first packet to displayed", &first),
        if host { row("desktop composed to displayed", &|s| d(s.t_displayed, s.t_host)) } else { String::new() },
        row("Present returned to displayed", &|s| d(s.t_displayed, s.t_presented)),
        row("Present returned to GPU done (coarse: loop-turn granularity)", &|s| d(s.t_gpu, s.t_presented)),
    )
}

fn rate_of(t: &[u64]) -> f64 {
    if t.len() < 2 { 0.0 } else { (t.len() - 1) as f64 * 1e6 / diff_us(t[t.len() - 1], t[0]).max(1) as f64 }
}

/// p50 / p95 / max of the GPU time of the blit (microseconds in), as text.
pub fn gpu_note(us: &[u32]) -> String {
    let mut v: Vec<f64> = us.iter().map(|&x| f64::from(x) / 1000.0).collect();
    pct(&mut v).map_or("n/a (no finished reading)".into(), |p| format!("p50 {:.3} / p95 {:.3} / max {:.3} ms over {} blits", p.p50, p.p95, p.max, v.len()))
}

/// The per-stage table of `report`: milliseconds, steady-state frames only.
fn stage_table(steady: &[&Sample]) -> String {
    let col = |f: fn(&Stages) -> Option<u32>, skip0: bool| -> String {
        let mut v: Vec<f64> = steady.iter().filter_map(|s| f(&s.st)).filter(|&x| !(skip0 && x == 0)).map(|x| f64::from(x) / 1000.0).collect();
        pct(&mut v).map_or("n/a".into(), |p| format!("{:>8.2} {:>8.2} {:>8.2} {:>8.2}", p.p50, p.p95, p.p99, p.max))
    };
    type Col = fn(&Stages) -> Option<u32>;
    let mut rows: Vec<(&str, Col, bool)> = vec![
        ("host processing (frame header)", |s| Some(s.host), true),
        ("receive span, first to last packet", |s| Some(s.span), false),
        ("last packet to taken by player", |s| Some(s.assemble + s.hop), false),
        ("  of which last packet to complete", |s| Some(s.assemble), false),
        ("taken to decoder input", |s| Some(s.queue), false),
        ("decode, input to picture", |s| Some(s.decode), false),
        ("picture to Present returned", |s| s.present, false),
        ("draw + Present, CPU (present - slot wait; n/a without waitable)", |s| s.present.zip(s.owed_wait).map(|(p, w)| p.saturating_sub(w)), false),
        ("barcode read-back copy + poll, after Present", |s| s.present.map(|_| s.readback), false),
        ("OUR PART first packet to Present", Stages::ours_first, false),
        ("OUR PART last packet to Present", Stages::ours_last, false),
    ];
    if steady.iter().any(|s| s.st.owed_wait.is_some()) {
        rows.insert(6, ("  waited for a free swap chain slot", |s| s.owed_wait, false));
    }
    let mut out = format!("  {:<38}{:>8} {:>8} {:>8} {:>8}", "stage (ms)", "p50", "p95", "p99", "max");
    for (name, f, skip0) in rows {
        out += &format!("\n  {name:<38}{}", col(f, skip0));
    }
    let n = |f: fn(&Sample) -> bool| steady.iter().filter(|s| f(s)).count();
    out + &format!("\n  frames recovered by FEC {}, held for reordering {}, samples without a present time {} (of {})", n(|s| s.st.fec), n(|s| s.st.held), n(|s| s.st.present.is_none()), steady.len())
}

/// One line per frame, numbers only; empty where the barcode was unreadable or the frame was not presented.
pub fn csv(samples: &[Sample]) -> String {
    let n = |v: Option<u64>| v.map_or(String::new(), |v| v.to_string());
    let ms = |a: Option<u64>, b: Option<u64>| a.zip(b).map_or(String::new(), |(a, b)| format!("{:.3}", diff_us(a, b) as f64 / 1000.0));
    let o = |v: Option<u32>| v.map_or(String::new(), |v| v.to_string());
    let mut out = String::from("frame,t_host_us,t_decoded_us,t_presented_us,host_to_decoded_ms,host_to_presented_ms,host_proc_us,span_us,assemble_us,hop_us,queue_us,decode_us,readback_us,present_us,ours_first_us,ours_last_us,fec,held,t_displayed_us,t_gpu_us,replaced,behind\n");
    for (i, s) in samples.iter().enumerate() {
        let t = &s.st;
        out += &format!(
            "{i},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            n(s.t_host), s.t_decoded, n(s.t_presented), ms(Some(s.t_decoded), s.t_host), ms(s.t_presented, s.t_host),
            t.host, t.span, t.assemble, t.hop, t.queue, t.decode, t.readback, o(t.present), o(t.ours_first()), o(t.ours_last()), u8::from(t.fec), u8::from(t.held), n(s.t_displayed), n(s.t_gpu), u8::from(s.replaced), t.behind
        );
    }
    out
}

/// Where a client's picture of the host desktop lies on this PC's desktop, for `examples/bench_grab.rs`: the client area
/// `client` (x, y, w, h) shows a `desktop`-sized picture scaled to fit and centred (bars where the aspect differs).
/// Returns the picture's top-left corner and the scale (client pixels per desktop pixel).
pub fn echo_origin(client: (i32, i32, u32, u32), desktop: (u32, u32)) -> (f64, f64, f64) {
    let (cw, ch) = (f64::from(client.2), f64::from(client.3));
    let scale = (cw / f64::from(desktop.0)).min(ch / f64::from(desktop.1));
    (f64::from(client.0) + (cw - f64::from(desktop.0) * scale) / 2.0, f64::from(client.1) + (ch - f64::from(desktop.1) * scale) / 2.0, scale)
}

/// One desktop grab of `bench_grab`: the real pattern's time, the client's echo of it (None when unreadable) and when the
/// desktop image was composed (QPC us, the grab's own present time).
#[derive(Debug, Clone, Copy)]
pub struct Grab {
    pub t_real: u64,
    pub t_echo: Option<u64>,
    pub at: u64,
}

#[derive(Debug, Default, PartialEq)]
pub struct GrabStats {
    pub grabs: usize,
    pub both: usize,
    /// Headline (ms): over FIRST-APPEARANCE grabs only, the composition time where an echo is first seen minus the
    /// composition time where its real stamp was first seen (see `grab_stats`); a picture that stays on screen for several
    /// refreshes is not counted again.
    pub latency: Option<Pct>,
    /// The OLD definition (phase B), kept for comparison: over every grab with both barcodes, real STAMP minus echo STAMP.
    /// It holds the stamp's own offset to the composition (about 1 to 4 ms) and how long each picture stays on screen
    /// (one refresh per refresh held), which is why 60 fps read 15 ms and 120 fps 10 ms there.
    pub latency_all: Option<Pct>,
    /// Mean and half-width of its 95% confidence interval (normal approximation) over the first-appearance samples.
    pub mean_ci: Option<(f64, f64)>,
    /// The first-appearance samples, ms (for pooling several runs).
    pub first: Vec<f64>,
    /// Distinct echo times per second.
    pub fps: f64,
    /// Time between successive new echoes, ms, and its distance from the nominal gap.
    pub pace: Option<Pct>,
    pub off: Option<Pct>,
    /// Real pattern time minus the desktop image's own present time, ms: how far the stamp leads the real composition.
    pub lead: Option<Pct>,
    /// New echoes whose real stamp was never seen in the window (not in the latency).
    pub missing: usize,
    /// New echoes first seen in a grab whose real time repeats the grab before.
    pub in_repeat: usize,
    /// Distinct real stamps per second: below the refresh rate the pattern (or the grabs) skipped compositions.
    pub real_per_s: f64,
}

/// Two-sided Fisher exact test p-value for the 2x2 table [[a_on, a_n - a_on], [b_on, b_n - b_on]] (sum of the
/// probabilities of all tables, with the same margins, that are not more likely than the observed one).
pub fn fisher_exact(a_on: u32, a_n: u32, b_on: u32, b_n: u32) -> f64 {
    let (n, k) = (a_n + b_n, a_on + b_on);
    // ln of the hypergeometric probability that arm A has x on-time sessions
    let ln_f = |m: u32| (1..=m).map(|i| f64::from(i).ln()).sum::<f64>();
    let ln_c = |n: u32, r: u32| ln_f(n) - ln_f(r) - ln_f(n - r);
    let p = |x: u32| (ln_c(a_n, x) + ln_c(b_n, k - x) - ln_c(n, k)).exp();
    let observed = p(a_on);
    (k.saturating_sub(b_n)..=k.min(a_n)).map(p).filter(|&q| q <= observed * (1.0 + 1e-9)).sum::<f64>().min(1.0)
}

/// Mean and the half-width of the 95% confidence interval of the mean (1.96 standard errors). None under 2 samples.
pub fn mean_ci(v: &[f64]) -> Option<(f64, f64)> {
    let n = v.len() as f64;
    let mean = v.iter().sum::<f64>() / n;
    let var = v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0);
    (v.len() >= 2).then(|| (mean, 1.96 * (var / n).sqrt()))
}

/// Samples as `value:count` pairs at 0.1 ms, and back: how a run hands its samples to the program that pools runs.
pub fn hist(v: &[f64]) -> String {
    let mut m = std::collections::BTreeMap::new();
    for x in v {
        *m.entry((x * 10.0).round() as i64).or_insert(0usize) += 1;
    }
    m.iter().map(|(k, c)| format!("{}:{c}", *k as f64 / 10.0)).collect::<Vec<_>>().join(",")
}

pub fn unhist(s: &str) -> Vec<f64> {
    s.split(',').filter_map(|p| p.split_once(':')).flat_map(|(x, c)| std::iter::repeat_n(x.parse().unwrap_or(0.0), c.parse().unwrap_or(0))).collect()
}

/// Numbers from grabs in time order (EVERY grab is kept, also one whose real time repeats the one before), over `secs`
/// seconds; `fps` is the nominal frame rate. Headline latency: for each echo time first seen in a grab, that grab's
/// composition time minus the composition time of the grab where the same time was first seen as the REAL pattern (the
/// stamp's own prediction is not used); an echo whose real stamp was never seen in the measured window is counted in
/// `missing`, not guessed.
pub fn grab_stats(grabs: &[Grab], secs: f64, fps: u32) -> GrabStats {
    let ms = |a: u64, b: u64| diff_us(a, b) as f64 / 1000.0;
    let mut real_first = std::collections::HashMap::new();
    let mut real_repeat = Vec::with_capacity(grabs.len());
    for (i, g) in grabs.iter().enumerate() {
        real_repeat.push(i > 0 && grabs[i - 1].t_real == g.t_real);
        real_first.entry(g.t_real).or_insert(g.at);
    }
    let both: Vec<(usize, &Grab)> = grabs.iter().enumerate().filter(|(_, g)| g.t_echo.is_some()).collect();
    // A new echo is a different time than the last readable one; it was first seen on screen at that grab.
    let fresh: Vec<(usize, &Grab)> = both.iter().enumerate().filter(|(k, (_, g))| *k > 0 && g.t_echo != both[k - 1].1.t_echo).map(|(_, x)| *x).collect();
    let (mut first, mut missing, mut in_repeat) = (Vec::new(), 0, 0);
    for (i, g) in &fresh {
        in_repeat += usize::from(real_repeat[*i]);
        match real_first.get(&g.t_echo.unwrap()) {
            Some(at) => first.push(ms(g.at, *at)),
            None => missing += 1,
        }
    }
    let gaps: Vec<f64> = fresh.windows(2).map(|w| ms(w[1].1.at, w[0].1.at)).collect();
    let off: Vec<f64> = gaps.iter().map(|g| (g - 1000.0 / f64::from(fps)).abs()).collect();
    let mut lead: Vec<f64> = grabs.iter().map(|g| ms(g.t_real, g.at)).collect();
    GrabStats {
        grabs: grabs.len(),
        both: both.len(),
        mean_ci: mean_ci(&first),
        first: first.clone(),
        latency: pct(&mut first),
        latency_all: pct(&mut both.iter().map(|(_, g)| ms(g.t_real, g.t_echo.unwrap())).collect::<Vec<_>>()),
        fps: fresh.len() as f64 / secs,
        pace: pct(&mut gaps.clone()),
        off: pct(&mut { off }),
        lead: pct(&mut lead),
        missing,
        in_repeat,
        real_per_s: real_first.len() as f64 / secs,
    }
}

impl GrabStats {
    /// One line of numbers for a program to read back: `key=value` pairs, `-` where there are none.
    pub fn line(&self) -> String {
        let p = |name: &str, v: &Option<Pct>| match v {
            Some(v) => format!("{name}_p50={:.2} {name}_p95={:.2} {name}_p99={:.2} {name}_mean={:.2} {name}_max={:.2}", v.p50, v.p95, v.p99, v.mean, v.max),
            None => format!("{name}_p50=- {name}_p95=- {name}_p99=- {name}_mean=- {name}_max=-"),
        };
        let ci = self.mean_ci.map_or("ci95=-".to_string(), |(_, h)| format!("ci95={h:.3}"));
        format!("RESULT grabs={} both={} fps={:.1} {} {} {} {} {} {} {ci} missing={} in_repeat={} real_per_s={:.1} hist={}", self.grabs, self.both, self.fps, p("lat", &self.latency), p("latall", &self.latency_all), p("pace", &self.pace), p("off", &self.off), p("lead", &self.lead), format_args!("first_n={}", self.first.len()), self.missing, self.in_repeat, self.real_per_s, hist(&self.first))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latency_line_leaves_out_unknown_host_time() {
        assert_eq!(latency_line(&[(0, 1000), (20, 3000), (40, 2000)]), "latency: host processing median 2.0 ms (p95 4.0, max 4.0, 2 frames), receive (first packet) to present median 2.0 ms (p95 3.0, max 3.0, 3 frames)");
        assert!(latency_line(&[]).contains("no frames"));
    }

    fn luma(cells: &[bool; CELLS]) -> Vec<u8> {
        cells.iter().map(|&c| if c { 235 } else { 16 }).collect()
    }

    #[test]
    fn round_trip() {
        for v in [0, 1, 0x0012_3456_789A, MASK, 0x00DE_ADBE_EF00] {
            assert_eq!(decode(&luma(&encode(v))), Some(v));
        }
        assert_eq!(decode(&luma(&encode(MASK + 5))), Some(4), "only the low 40 bits count");
    }

    #[test]
    fn every_single_flipped_cell_is_rejected() {
        for v in [0, MASK, 0x55_AA55_AA55] {
            for i in 0..CELLS {
                let mut c = encode(v);
                c[i] = !c[i];
                assert_eq!(decode(&luma(&c)), None, "cell {i} of {v:x}");
            }
        }
    }

    #[test]
    fn grey_or_blurred_input_is_no_barcode() {
        assert_eq!(decode(&[128; CELLS]), None);
        assert_eq!(decode(&[0; CELLS]), None);
        assert_eq!(decode(&[16; 59]), None, "wrong length");
        let sharp = luma(&encode(0x0012_3456_7890));
        let blend: Vec<u8> = sharp.iter().map(|&v| (v as u32 / 5 + 100) as u8).collect(); // low contrast
        assert_eq!(decode(&blend), None);
        // A 3-cell box blur turns the alternating guards and data runs into mush.
        let blur: Vec<u8> = (0..CELLS).map(|i| ((i.saturating_sub(1)..=(i + 1).min(CELLS - 1)).map(|j| u32::from(sharp[j])).sum::<u32>() / 3) as u8).collect();
        assert_eq!(decode(&blur), None);
    }

    #[test]
    fn a_clock_that_wrapped_still_gives_the_short_difference() {
        assert_eq!(diff_us(5, MASK - 4), 10);
        assert_eq!(diff_us(MASK - 4, 5), -10);
        assert_eq!(diff_us(1_000, 400), 600);
    }

    #[test]
    fn percentiles() {
        let mut v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(pct(&mut v), Some(Pct { p50: 50.0, p95: 95.0, p99: 99.0, mean: 50.5, max: 100.0 }));
        assert_eq!(pct(&mut []), None);
    }

    #[test]
    fn report_and_csv_cope_with_unreadable_frames() {
        let s: Vec<Sample> = (0..10).map(|i| Sample { t_host: (i % 2 == 0).then_some(1_000_000 + i * 100_000), t_decoded: 1_005_000 + i * 100_000, t_presented: Some(1_006_000 + i * 100_000), st: Stages::default(), ..Default::default() }).collect();
        let r = report(&s, 60, "test", (50.0, 0), 0);
        assert!(r.contains("readable barcode 5") && r.contains("p50 5.00") && r.contains("p50 6.00"), "{r}");
        assert_eq!(csv(&s).lines().count(), 11);
    }

    #[test]
    fn the_first_half_second_is_reported_apart() {
        // 60 frames 16.7 ms apart (1 s); the first 30 have a 100 ms latency, the rest 5 ms.
        let s: Vec<Sample> = (0..60).map(|i| Sample { t_host: Some(1_000_000 + i * 16_667 - if i < 30 { 100_000 } else { 5_000 }), t_decoded: 1_000_000 + i * 16_667, t_presented: None, st: Stages::default(), ..Default::default() }).collect();
        let r = report(&s, 60, "t", (0.0, 0), 0);
        assert!(r.contains("skip the first 0.5 s (30 frames)") && r.contains("was 100.00 / n/a ms"), "{r}");
        assert!(r.contains("p50 5.00  p95 5.00  p99 5.00  mean 5.00  max 5.00"), "{r}");
        assert!(report(&[], 60, "none", (0.0, 0), 0).contains("n/a"));
    }

    #[test]
    fn stages_add_up_and_the_report_lists_them() {
        let t0 = Instant::now();
        let at = |us: u64| t0 + std::time::Duration::from_micros(us);
        let f = Frame { index: 1, frame_type: 1, data: vec![], host_100us: 25, fec: true, held: false, t_first: at(0), t_last: at(300), t_done: at(450), t_taken: at(700) };
        let mut st = Stages::new(&f, at(750), at(2_750));
        assert_eq!((st.host, st.span, st.assemble, st.hop, st.queue, st.decode), (2500, 300, 150, 250, 50, 2000));
        assert_eq!(st.ours_first(), None, "not presented");
        st.present = Some(400);
        st.readback = 100;
        assert_eq!((st.ours_last(), st.ours_first()), (Some(2850), Some(3150)));
        let s: Vec<Sample> = (0..10).map(|i| Sample { t_host: None, t_decoded: 1_000_000 + i * 100_000, t_presented: Some(1_000_500 + i * 100_000), st: st.clone(), ..Default::default() }).collect();
        let r = report(&s, 60, "t", (0.0, 0), 0);
        assert!(r.contains("OUR PART first packet to Present") && r.contains("3.15") && r.contains("recovered by FEC 5, held for reordering 0, samples without a present time 0 (of 5)"), "{r}");
        assert!(csv(&s).lines().nth(1).unwrap().ends_with(",2500,300,150,250,50,2000,100,400,3150,2850,1,0,,,0,0"));
    }

    fn stat(count: u32, present_refresh: u32, sync_refresh: u32, qpc: u64) -> FrameStat {
        FrameStat { present_count: count, present_refresh, sync_refresh, sync_qpc_us: qpc }
    }

    #[test]
    fn frame_statistics_map_presents_to_vblanks() {
        let mut t = DisplayTracker::default();
        for (c, i) in [(10, 0), (11, 1), (12, 2), (13, 3)] {
            t.record(c, i);
        }
        // First reading: shown at the sampled vblank itself, so no period is needed.
        assert_eq!(t.observe(stat(10, 100, 100, 1_000_000)), vec![(0, Shown::At(1_000_000))]);
        // Present 11 was skipped and the refresh counter advanced by one: its vblank went to 12, so it was replaced.
        // 12 was shown 2 vblanks (period 5000 us, from the first reading) before the sample.
        assert_eq!(t.observe(stat(12, 101, 103, 1_015_000)), vec![(1, Shown::Replaced), (2, Shown::At(1_005_000))]);
        assert!(t.observe(stat(12, 101, 104, 1_020_000)).is_empty(), "nothing new: present 13 still waits");
        assert_eq!(t.observe(stat(13, 105, 105, 1_025_000)), vec![(3, Shown::At(1_025_000))]);
    }

    #[test]
    fn a_skipped_present_with_a_free_vblank_is_not_seen_not_replaced() {
        let mut t = DisplayTracker::default();
        for (c, i) in [(1, 0), (2, 1), (3, 2)] {
            t.record(c, i);
        }
        assert_eq!(t.observe(stat(1, 10, 10, 100_000)), vec![(0, Shown::At(100_000))]);
        // Both refresh counters advanced by 2: a vblank passed that nobody explains; present 2 gets no verdict.
        assert_eq!(t.observe(stat(3, 12, 12, 110_000)), vec![(1, Shown::NotSeen), (2, Shown::At(110_000))]);
    }

    #[test]
    fn with_an_unknown_period_entries_are_unresolved_at_once_and_disjoint_forgets_the_period() {
        let mut t = DisplayTracker::default();
        t.record(1, 0);
        t.record(2, 1);
        assert_eq!(t.observe(stat(1, 10, 12, 500_000)), vec![(0, Shown::NotSeen)], "two vblanks back and no period yet");
        assert_eq!(t.observe(stat(2, 12, 13, 505_000)), vec![(1, Shown::At(500_000))], "period 5000 from the anchor at sync 12");
        t.disjoint();
        t.record(3, 2);
        assert_eq!(t.disjoint, 1);
        assert_eq!(t.observe(stat(3, 20, 21, 900_000)), vec![(2, Shown::NotSeen)], "the period is unknown again");
        // The counters wrap: 2^32 - 1 then 0.
        let mut w = DisplayTracker::default();
        w.record(u32::MAX, 7);
        assert_eq!(w.observe(stat(u32::MAX, u32::MAX, u32::MAX, 5)), vec![(7, Shown::At(5))]);
    }

    #[test]
    fn the_display_rows_appear_only_with_statistics_and_count_replaced_frames() {
        let base = |i: u64| Sample { t_host: Some(1_000_000 + i * 100_000), t_decoded: 1_001_000 + i * 100_000, t_presented: Some(1_002_000 + i * 100_000), st: Stages { present: Some(1000), ..Default::default() }, ..Default::default() };
        let plain: Vec<Sample> = (0..10).map(base).collect();
        assert!(!report(&plain, 60, "t", (0.0, 0), 0).contains("display (frame statistics"));
        let shown: Vec<Sample> = (0..10).map(|i| Sample { t_displayed: (i != 7).then_some(1_004_000 + i * 100_000), replaced: i == 7, t_gpu: Some(1_002_300 + i * 100_000), ..base(i) }).collect();
        let r = report(&shown, 60, "t", (0.0, 0), 0);
        assert!(r.contains("shown 9, replaced before any vblank showed them 1, unresolved 0"), "{r}");
        assert!(r.contains("Present returned to displayed") && r.contains("p50 2.00") && r.contains("p50 0.30"), "{r}");
        assert!(r.contains("desktop composed to displayed") && r.contains("p50 4.00"), "{r}");
    }

    #[test]
    fn echo_sits_where_the_client_draws_the_desktop() {
        let (x, y, s) = echo_origin((100, 140, 1280, 720), (1920, 1080));
        assert!((x - 100.0).abs() < 1e-9 && (y - 140.0).abs() < 1e-9 && (s - 2.0 / 3.0).abs() < 1e-9, "{x} {y} {s}");
        let (x, y, s) = echo_origin((0, 0, 1280, 800), (1920, 1080)); // taller: bars above and below
        assert!(x.abs() < 1e-9 && (y - 40.0).abs() < 1e-9 && (s - 2.0 / 3.0).abs() < 1e-9, "{x} {y} {s}");
        let (x, y, _) = echo_origin((0, 0, 1600, 720), (1920, 1080)); // wider: bars left and right
        assert!((x - 160.0).abs() < 1e-9 && y.abs() < 1e-9, "{x} {y}");
    }

    #[test]
    fn grab_numbers_from_pairs() {
        // 100 grabs 5 ms apart; the echo is the real stamp of the grab 20 ms earlier and changes every 2nd grab (a 100 fps stream).
        let g: Vec<Grab> = (0..100u64).map(|i| Grab { t_real: 1_000_000 + i * 5_000, t_echo: (i != 3).then(|| 1_000_000 + (i / 2) * 10_000 - 20_000), at: 2_000_000 + i * 5_000 }).collect();
        let s = grab_stats(&g, 0.5, 100);
        assert_eq!((s.grabs, s.both), (100, 99));
        let (l, a, p) = (s.latency.as_ref().unwrap(), s.latency_all.as_ref().unwrap(), s.pace.as_ref().unwrap());
        assert!((l.p50 - 20.0).abs() < 1e-9 && (l.max - 20.0).abs() < 1e-9, "first appearance only: {l:?}");
        assert!(a.max > 24.9 && a.mean > l.mean, "every grab also holds the time a picture stays: {a:?}");
        assert!((p.p50 - 10.0).abs() < 1e-9 && s.off.as_ref().unwrap().p50 < 1e-9, "{p:?}");
        assert!(s.fps > 90.0 && s.line().starts_with("RESULT grabs=100 both=99 fps="), "{}", s.line());
        assert_eq!((s.first.len(), s.missing, s.in_repeat), (48, 1, 0), "echoes of stamps before the window are missing, not guessed");
        assert!((s.real_per_s - 200.0).abs() < 1e-9);
        assert_eq!(grab_stats(&[], 1.0, 60), GrabStats { fps: 0.0, ..Default::default() });
    }

    #[test]
    fn echo_first_seen_in_a_repeated_real_grab_still_counts() {
        // Stamp 100 is on screen in grabs 0 and 1 (at 0 and 5 ms); its echo shows up in grab 3 (at 15 ms, real time 200
        // repeated from grab 2), grab 2 still shows echo 0.
        let g = |t_real, t_echo, at| Grab { t_real, t_echo: Some(t_echo), at };
        let grabs = [g(100, 1, 0), g(100, 1, 5_000), g(200, 1, 10_000), g(200, 100, 15_000), g(300, 100, 20_000)];
        let s = grab_stats(&grabs, 1.0, 60);
        assert_eq!((s.in_repeat, s.missing, s.first.len()), (1, 0, 1));
        assert!((s.first[0] - 15.0).abs() < 1e-9, "{:?}", s.first);
    }

    #[test]
    fn fisher_exact_matches_known_tables() {
        // the tea-tasting table: 3 of 4 against 1 of 4, two-sided p = 34/70
        assert!((fisher_exact(3, 4, 1, 4) - 34.0 / 70.0).abs() < 1e-9);
        assert!((fisher_exact(10, 10, 0, 10) - 2.0 / 184756.0).abs() < 1e-12);
        assert!((fisher_exact(5, 10, 5, 10) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn confidence_interval_and_samples_round_trip() {
        let (m, h) = mean_ci(&[1.0, 2.0, 3.0, 4.0, 5.0]).unwrap();
        assert!((m - 3.0).abs() < 1e-9 && (h - 1.96 * (2.5f64 / 5.0).sqrt()).abs() < 1e-9, "{m} {h}");
        assert_eq!(mean_ci(&[1.0]), None);
        let v = [5.0, 5.0, 10.0, 12.5];
        assert_eq!(hist(&v), "5:2,10:1,12.5:1");
        assert_eq!(unhist(&hist(&v)), v);
        assert!(unhist("-").is_empty());
    }
}
