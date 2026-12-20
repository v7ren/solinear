//! Packet loss and reordering without a host: our own encoder's packets go through the same `Impair` the live relay
//! uses (seeded, so every run is the same) into the depacketizer and the audio queue.
mod common;
use common::*;
use solclient::audio::{self, AudioPacket, AudioQueue};
use solclient::fec;
use solclient::video::{Depacketizer, Event, Frame, REORDER_WAIT};

const P: usize = 256;
/// Data packets per frame: a P frame of a still desktop, a normal one, a big one, and an IDR-sized one (at 20% parity).
/// One datagram arrives per millisecond; a hold that lasts `REORDER_WAIT` ends in `flush`, as in the receive threads.
const MS: u128 = 1;
const SIZES: [usize; 4] = [1, 10, 60, 200];

struct Video {
    delivered: Vec<Frame>,
    frames: usize,
    idrs: usize,
    dep: Depacketizer,
}

/// The host sends `frames` frames of `SIZES` in turn; after an IDR request its next frame is an IDR frame.
fn video(imp: &mut Impair, frames: usize, sizes: &[usize]) -> (Video, Vec<Vec<u8>>) {
    let (mut dep, mut seq, mut want_idr) = (Depacketizer::new(P), 0u16, true);
    let (mut t, mut hold) = (0u128, None::<u128>);
    let (mut delivered, mut idrs, mut sent) = (Vec::new(), 0, Vec::new());
    for f in 0..frames {
        let n = sizes[f % sizes.len()];
        let data = bitstream(n * (P - 16) - 20, f as u8);
        let pkts = synth_frame(seq, f as u32, if want_idr { 2 } else { 1 }, &data, P, n, (n * 20).div_ceil(100));
        (seq, want_idr) = (seq.wrapping_add(pkts.len() as u16), false);
        sent.push(data);
        let mut dgs: Vec<Vec<u8>> = pkts.into_iter().flat_map(|p| imp.push(p)).collect();
        if f == frames - 1 {
            dgs.extend(imp.flush());
        }
        let mut ev = Vec::new();
        for p in dgs {
            t += MS;
            let got = dep.push(&p);
            hold = if dep.holding() { hold.filter(|_| got.is_empty()).or(Some(t)) } else { None };
            ev.extend(got);
            if hold.is_some_and(|h| t - h >= REORDER_WAIT.as_millis()) {
                hold = None;
                ev.extend(dep.flush());
            }
        }
        if f == frames - 1 {
            ev.extend(dep.flush());
        }
        for e in ev {
            match e {
                Event::Frame(fr) => delivered.push(fr),
                Event::NeedIdr => (idrs, want_idr) = (idrs + 1, true),
                Event::Invalidate { .. } => unreachable!("invalidation is off here"),
                Event::Loss(_) => {}
            }
        }
    }
    (Video { delivered, frames, idrs, dep }, sent)
}

/// What a decoder needs: only true frames, in order, each either an IDR frame or the one right after the last.
fn check_video(v: &Video, sent: &[Vec<u8>]) {
    for w in v.delivered.windows(2) {
        assert!(w[1].index > w[0].index, "frames out of order");
        assert!(w[1].is_idr() || w[1].index == w[0].index + 1, "frame {} follows {} with no IDR frame between", w[1].index, w[0].index);
    }
    assert!(v.delivered.iter().all(|f| f.data == sent[f.index as usize]), "a frame came out damaged");
    assert_eq!(v.dep.stats.frames as usize, v.delivered.len());
    assert!(v.delivered.iter().all(|f| f.t_first <= f.t_last && f.t_last <= f.t_done && f.t_done <= f.t_taken));
}

#[test]
fn reordering_alone_loses_no_frame() {
    // The last row is a still desktop: frames of 1 to 3 packets, so a held-back packet is overtaken by whole frames.
    let mut held = false;
    for (reorder, hold, sizes) in [(0.1, 3, &SIZES[..]), (0.3, 8, &SIZES[..]), (0.3, 3, &[1, 2, 3, 1][..])] {
        let mut imp = Impair::new(1, 0.0, reorder, hold);
        let n = 40 * 5;
        let (v, sent) = video(&mut imp, n, sizes);
        check_video(&v, &sent);
        assert!(imp.reordered > 50, "only {} packets were held back", imp.reordered);
        held |= v.delivered.iter().any(|f| f.held);
        assert_eq!((v.delivered.len(), v.dep.stats.dropped, v.idrs), (n, 0, 0), "reorder {reorder} hold {hold} sizes {sizes:?}");
    }
    assert!(held, "no frame that waited for an older one was marked as held");
}

#[test]
fn video_loss_keeps_the_stream_going() {
    // (loss, least share of frames delivered); with `frames` 80 the 1-packet frames (2 datagrams) are lost 1 in 400 at 5%.
    for (loss, least) in [(0.01, 0.9), (0.05, 0.6), (0.10, 0.3)] {
        let mut imp = Impair::new(2, loss, 0.0, 0);
        let (v, sent) = video(&mut imp, 80, &SIZES);
        check_video(&v, &sent);
        let s = v.dep.stats;
        eprintln!("loss {loss}: {} of {} frames, dropped {}, recovered {}, IDR requests {}, {} datagrams dropped", s.frames, v.frames, s.dropped, s.recovered, v.idrs, imp.dropped);
        assert!(s.frames as f64 >= least * v.frames as f64, "only {} frames of {}", s.frames, v.frames);
        assert!(s.recovered > 0 && (s.dropped == 0 || v.idrs > 0));
        assert!(v.delivered.iter().any(|f| f.fec), "no frame was marked as rebuilt from parity");
        assert!(v.delivered.last().unwrap().index >= 70, "the stream stopped at frame {}", v.delivered.last().unwrap().index);
    }
}

#[test]
fn loss_and_reordering_together_do_not_break_the_chain() {
    let mut imp = Impair::new(3, 0.05, 0.1, 3);
    let (v, sent) = video(&mut imp, 80, &SIZES);
    check_video(&v, &sent);
    assert!(v.delivered.len() >= 40);
}

/// One 60 fps stream through a `Path` on a virtual clock, with the receive thread's hold rule and the host's answer to an
/// IDR request arriving a round trip later (the `video` helper above answers at once, which hides what a loss costs).
struct Net {
    frames: usize,
    /// (frame index, when it came out of the depacketizer, microseconds).
    delivered: Vec<(u32, u64)>,
    /// Fewer than K datagrams of the frame ever arrived: no client could have shown it.
    unrecoverable: usize,
    /// Enough datagrams arrived, the frame before it was delivered, and still it did not come out: the client gave it up.
    given_up: usize,
    /// Enough datagrams arrived, but the client was waiting for an IDR frame after an earlier loss.
    waited: usize,
    idrs: usize,
    /// Invalidation requests sent (each stands in for an IDR request while the host can serve it).
    rfis: usize,
    /// Datagrams the host sent: an IDR frame is many times a normal one.
    sent: usize,
}

impl Net {
    /// Frames that came out within `window` microseconds before the next one: the player shows the newest picture of a turn,
    /// so such a frame is decoded and never seen (or seen for less than `window`).
    fn overtaken(&self, window: u64) -> usize {
        self.delivered.windows(2).filter(|w| w[1].1 - w[0].1 <= window).count()
    }

    fn per_1000(&self, n: usize) -> f64 {
        n as f64 * 1000.0 / self.frames as f64
    }
}

const FRAME_US: u64 = 16_667;

/// `sizes`: data packets per frame in turn, `idr_k` those of an IDR frame; parity is 20% but at least 2 (SPEC video 4, our
/// ANNOUNCE). `release` is when a datagram due at a time really reaches the client (a relay that wakes late).
/// `rfi`: the host's reference buffer when the client announced 0 and invalidates (the host rule, Apollo nvenc_base invalidate_ref_frames: a request is stretched to the newest frame
/// it encoded, ends in an IDR frame when that range is as long as the buffer, does nothing when it lies in the range served last, else the next frame is of type 5); None: IDR requests only.
fn net(path: &mut Path, frames: usize, sizes: &[usize], idr_k: usize, release: &dyn Fn(u64) -> u64, rfi: Option<u32>) -> Net {
    use std::cmp::Reverse;
    let (mut dep, mut seq, wait) = (Depacketizer::new(P).with_rfi(rfi.unwrap_or(0)), 0u16, REORDER_WAIT.as_micros() as u64);
    let (mut rfi_at, mut last_rfi, mut rfis, mut sent) = (None::<(u64, u32)>, (u32::MAX, 0u32), 0, 0);
    let mut heap = std::collections::BinaryHeap::<Reverse<(u64, u64, Vec<u8>)>>::new();
    let (mut hold, mut idr_at, mut n) = (None::<u64>, Some(0u64), 0u64);
    let (mut arrived, mut ks) = (vec![0usize; frames + 1], vec![0usize; frames + 1]);
    let (mut delivered, mut idrs) = (Vec::<(u32, u64)>::new(), 0);
    let up = path.delay + path.jitter / 2; // the request's way back to the host
    for f in 1..=frames + 1 {
        let t = if f <= frames { f as u64 * FRAME_US } else { u64::MAX };
        // Everything that reaches the client before the host sends frame `f`; a hold that ran out is flushed on time.
        loop {
            let (due, flush) = (heap.peek().map(|Reverse((due, ..))| *due), hold.map(|h| h + wait));
            let (now, ev) = match (due, flush) {
                (d, Some(fl)) if fl < t && d.is_none_or(|d| fl <= d) => (fl, dep.flush()),
                (Some(d), _) if d < t => {
                    let Reverse((_, _, p)) = heap.pop().unwrap();
                    arrived[u32::from_le_bytes(p[20..24].try_into().unwrap()) as usize] += 1;
                    (d, dep.push(&p))
                }
                _ => break,
            };
            hold = if dep.holding() { hold.filter(|_| ev.is_empty()).or(Some(now)) } else { None };
            for e in ev {
                match e {
                    Event::Frame(fr) => {
                        assert!(fr.is_idr() || fr.frame_type == 5 || delivered.last().is_some_and(|d| d.0 + 1 == fr.index), "frame {} (type {}) handed to the decoder after {:?}", fr.index, fr.frame_type, delivered.last());
                        delivered.push((fr.index, now));
                    }
                    Event::NeedIdr => {
                        idrs += 1;
                        idr_at.get_or_insert(now + up);
                    }
                    Event::Loss(_) => {}
                    Event::Invalidate { first, .. } => {
                        rfis += 1;
                        rfi_at.get_or_insert((now + up, first));
                    }
                }
            }
        }
        if f > frames {
            break;
        }
        let mut ty = 1;
        if idr_at.take_if(|a| *a <= t).is_some() {
            (ty, rfi_at) = (2, None); // the host drops pending invalidations when it services an IDR request
        } else if let Some((_, first)) = rfi_at.take_if(|r| r.0 <= t) {
            let last = f as u32 - 1;
            if !(first >= last_rfi.0 && last <= last_rfi.1) {
                last_rfi = (first, last);
                ty = if last - first + 1 >= rfi.unwrap() { 2 } else { 5 };
            }
        }
        let k = if ty == 2 { idr_k } else { sizes[f % sizes.len()] };
        ks[f] = k;
        let pkts = synth_frame(seq, f as u32, ty, &bitstream(k * (P - 16) - 20, f as u8), P, 212, (k * 20).div_ceil(100).max(2));
        seq = seq.wrapping_add(pkts.len() as u16);
        sent += pkts.len();
        for (i, p) in pkts.into_iter().enumerate() {
            if let Some(due) = path.arrival(t + i as u64 * 10) {
                n += 1;
                heap.push(Reverse((release(due), n, p)));
            }
        }
    }
    let mut r = Net { frames, delivered, unrecoverable: 0, given_up: 0, waited: 0, idrs, rfis, sent };
    let mut prev = true;
    for f in 1..=frames {
        let out = r.delivered.iter().any(|d| d.0 as usize == f);
        match (out, arrived[f] >= ks[f], prev) {
            (true, ..) => {}
            (_, false, _) => r.unrecoverable += 1,
            (_, _, true) => r.given_up += 1,
            _ => r.waited += 1,
        }
        prev = out;
    }
    assert!(r.delivered.windows(2).all(|w| w[1].0 > w[0].0), "frames out of order");
    r
}

fn say(name: &str, r: &Net) {
    eprintln!("{name}: {} frames, per 1000: delivered {:.1}, unrecoverable {:.1}, recoverable but given up {:.1}, recoverable but discarded waiting for an IDR frame {:.1}; IDR requests {}, invalidation requests {}, datagrams sent {}", r.frames, r.per_1000(r.delivered.len()), r.per_1000(r.unrecoverable), r.per_1000(r.given_up), r.per_1000(r.waited), r.idrs, r.rfis, r.sent);
}

/// The sizes the head-to-head saw (4.7 datagrams a frame) and the nominal 20 Mbit/s at 60 fps (30 data packets a frame).
const SEEN: [usize; 4] = [3, 3, 3, 2];
const NOMINAL: [usize; 1] = [30];

#[test]
fn every_recoverable_frame_comes_out_on_an_internet_like_path() {
    // (name, delay ms, jitter ms, loss, fifo): the head-to-head's "average" path as it was run (queueing jitter), the same
    // with jitter that reorders, and twice the jitter, which makes a frame's packets arrive after the next frame's.
    for (name, delay, jitter, loss, fifo) in [("average, fifo", 60, 15, 0.01, true), ("average, reordering", 60, 15, 0.01, false), ("jitter 30, fifo", 80, 30, 0.01, true), ("jitter 30, reordering", 80, 30, 0.01, false)] {
        for (sizes, what) in [(&SEEN[..], "small frames"), (&NOMINAL[..], "20 Mbit/s frames")] {
            let r = net(&mut Path::new(7, delay, jitter, loss, fifo), if sizes.len() == 1 { 1200 } else { 6000 }, sizes, 60, &|due| due, None);
            say(&format!("{name}, {what}"), &r);
            // Twice the jitter with reordering: a frame's last packet can come more than `REORDER_WAIT` after the next frame.
            assert!(r.given_up <= usize::from(jitter > 15 && !fifo), "{name}, {what}: {} frames whose packets all arrived were given up", r.given_up);
            assert_eq!(r.delivered.len() + r.unrecoverable + r.given_up + r.waited, r.frames);
        }
    }
}

/// The same stream and path with and without invalidation: a loss no longer costs an IDR frame (a whole key frame of data and a longer wait), as long as the host's buffer covers it.
/// This path model loses datagrams independently, and FEC rebuilds nearly everything at 1% (no IDR request in 6000 frames of any size here): the 1% row is printed, the
/// asserts run where the model does lose frames for good.
#[test]
fn invalidation_replaces_most_idr_requests_when_frames_are_lost_for_good() {
    for (loss, delay, jitter) in [(0.01, 60, 15), (0.10, 2, 1), (0.10, 60, 15)] {
        for (sizes, what) in [(&SEEN[..], "small frames"), (&NOMINAL[..], "20 Mbit/s frames")] {
            let frames = if sizes.len() == 1 { 1200 } else { 6000 };
            let idr = net(&mut Path::new(7, delay, jitter, loss, true), frames, sizes, 60, &|due| due, None);
            let rfi = net(&mut Path::new(7, delay, jitter, loss, true), frames, sizes, 60, &|due| due, Some(5));
            say(&format!("loss {loss}, delay {delay}, {what}, IDR requests only"), &idr);
            say(&format!("loss {loss}, delay {delay}, {what}, invalidation"), &rfi);
            // The wait for the host's answer is a round trip either way, so the pictures that come out are the same within the run's chance.
            assert!(rfi.delivered.len() + frames / 100 >= idr.delivered.len(), "loss {loss}, {what}: {} frames delivered with invalidation, {} without", rfi.delivered.len(), idr.delivered.len());
            if idr.idrs >= 20 {
                // A path whose round trip is 5 frames or more (60 ms each way at 60 fps) lets the host's range, stretched to its newest frame, reach its buffer size: it
                // answers with an IDR frame by itself (invalidation then saves the client the request, not the key frame).
                assert!(delay > 10 || rfi.sent < idr.sent, "loss {loss}, {what}: {} datagrams sent with invalidation, {} without", rfi.sent, idr.sent);
                assert!(rfi.rfis > 0 && rfi.idrs < idr.idrs, "loss {loss}, {what}: {} IDR and {} invalidation requests with invalidation, {} IDR requests without", rfi.idrs, rfi.rfis, idr.idrs);
            }
        }
    }
}

/// A relay that lets datagrams out late and in bunches (the lab relay's scheduler wakes when a datagram enters it or on
/// the 15.6 ms Windows timer tick) costs no frame and no IDR request: frames only come out together, and of those the
/// player shows the newest. Prints how many, for NOTES ("Loss and reordering"); those figures are a model of the rig.
#[test]
fn a_relay_that_wakes_late_bunches_frames_but_loses_none() {
    let up = |due: u64, grid: u64| due.div_ceil(grid) * grid;
    type Release = Box<dyn Fn(u64) -> u64>;
    let rules: [(&str, Release); 4] = [("exact", Box::new(|d| d)), ("timer tick", Box::new(move |d| up(d, 15_625))), ("timer tick or next host frame", Box::new(move |d| up(d, 15_625).min(up(d, FRAME_US)))), ("next host frame", Box::new(move |d| up(d, FRAME_US)))];
    for (name, release) in &rules {
        for (delay, jitter, loss) in [(60, 15, 0.01), (40, 5, 0.001)] {
            for sizes in [&SEEN[..], &[4, 5, 4, 5][..]] {
                let r = net(&mut Path::new(7, delay, jitter, loss, true), 6000, sizes, 60, release.as_ref(), None);
                eprintln!("{name}, jitter {jitter}, {sizes:?}: per 1000 frames out together with the next {:.1}, less than 5 ms before it {:.1}", r.per_1000(r.overtaken(0)), r.per_1000(r.overtaken(5000)));
                assert_eq!((r.delivered.len(), r.idrs), (r.frames, 0), "{name}, jitter {jitter}, {sizes:?}");
                assert!(*name != "exact" || r.overtaken(0) == 0, "frames came out together on an exact path");
            }
        }
    }
}

/// 4 data and 2 parity datagrams per block (SPEC audio 5), plain Opus-sized payloads, packet n has sequence number n.
fn audio_stream(blocks: usize) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let (mut dgs, mut plain) = (Vec::new(), Vec::new());
    for b in 0..blocks {
        let base = 4 * b as u16;
        let pts: Vec<Vec<u8>> = (0..4).map(|i| (0..40 + b % 30).map(|x| (x * 7 + b + i) as u8).collect()).collect();
        let parity = fec::encode_with(2, &pts, &|i, j| audio::PARITY[j][i]);
        let ts = |i: usize| ((4 * b + i) * 5) as u32;
        dgs.extend(pts.iter().enumerate().map(|(i, p)| [&[0x80, 0x61][..], &base.wrapping_add(i as u16).to_be_bytes(), &ts(i).to_be_bytes(), &[0; 4], p].concat()));
        dgs.extend(parity.iter().enumerate().map(|(j, p)| [&[0x80, 0x7F][..], &base.wrapping_add(4 + j as u16).to_be_bytes(), &[0; 8], &[j as u8, 0x61], &base.to_be_bytes(), &ts(0).to_be_bytes(), &[0; 4], p].concat()));
        plain.extend(pts);
    }
    (dgs, plain)
}

/// 3 s of audio through `imp`: (packets out, stats lost).
fn audio(imp: &mut Impair) -> (Vec<AudioPacket>, u64, Vec<Vec<u8>>) {
    let (dgs, plain) = audio_stream(150);
    let mut q = AudioQueue::new(5, None);
    let mut dgs: Vec<Vec<u8>> = dgs.into_iter().flat_map(|d| imp.push(d)).collect();
    dgs.extend(imp.flush());
    let (mut out, mut hold) = (Vec::new(), None::<u128>);
    for (t, d) in dgs.iter().enumerate() {
        let t = t as u128 * MS;
        let got = q.push(d);
        hold = if q.holding() { hold.filter(|_| got.is_empty()).or(Some(t)) } else { None };
        out.extend(got);
        if hold.is_some_and(|h| t - h >= REORDER_WAIT.as_millis()) {
            hold = None;
            out.extend(q.flush());
        }
    }
    out.extend(q.flush());
    // Same as the video: every packet that comes out is the right one, in order, one per sequence number.
    let first = out[0].seq as usize; // the queue starts at the first whole block it sees
    assert!(first <= 4 && out.iter().enumerate().all(|(n, p)| p.seq as usize == first + n && (p.is_gap() || p.data == plain[first + n])), "audio packets out of order or damaged, gaps at {:?}", out.iter().filter(|p| p.is_gap()).map(|p| p.seq).collect::<Vec<_>>());
    (out, q.stats.lost, plain)
}

#[test]
fn reordering_alone_loses_no_audio_packet() {
    for (reorder, hold) in [(0.1, 3), (0.3, 5)] {
        let (out, lost, _) = audio(&mut Impair::new(4, 0.0, reorder, hold));
        // The queue starts at the first whole block it sees (SPEC audio 6.2), so a held-back first packet may skip block 0.
        assert!(out[0].seq <= 4 && out.len() == 600 - out[0].seq as usize && lost == 0 && out.iter().all(|p| !p.is_gap()), "{} packets from {}, {lost} lost (reorder {reorder} hold {hold})", out.len(), out[0].seq);
    }
}

#[test]
fn audio_loss_is_mostly_rebuilt() {
    // (loss, most packets lost of 600): a block is lost whole only when 3 of its 6 datagrams are.
    for (loss, most) in [(0.01, 2), (0.05, 12), (0.10, 36)] {
        let mut imp = Impair::new(5, loss, 0.0, 0);
        let (out, lost, _) = audio(&mut imp);
        eprintln!("audio loss {loss}: {} of 600 packets out, {lost} lost, {} datagrams dropped", out.len(), imp.dropped);
        assert!(lost <= most && out.len() >= 600 - 8, "lost {lost}");
    }
}
