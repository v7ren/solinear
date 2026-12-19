mod common;
use common::*;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use solclient::video::{Depacketizer, Event, Frame};

const P: usize = 64; // small packets keep the tests quick: 48 payload bytes each

fn rng() -> rand_chacha::ChaCha8Rng {
    rand_chacha::ChaCha8Rng::seed_from_u64(7)
}

fn feed(d: &mut Depacketizer, pkts: &[Vec<u8>]) -> Vec<Event> {
    pkts.iter().flat_map(|p| d.push(p)).collect()
}

fn frames(ev: &[Event]) -> Vec<&Frame> {
    ev.iter().filter_map(|e| if let Event::Frame(f) = e { Some(f) } else { None }).collect()
}

fn idrs(ev: &[Event]) -> usize {
    ev.iter().filter(|e| **e == Event::NeedIdr).count()
}

/// Frames 1..=3: one packet, ten packets, and a four-block frame; sequence numbers run on.
fn stream() -> (Vec<Vec<u8>>, Vec<Vec<Vec<u8>>>) {
    let bs = [bitstream(20, 1), bitstream(400, 2), bitstream(900, 3)];
    let (mut seq, mut out) = (65_530u16, Vec::new()); // the sequence number wraps inside the stream
    for (i, b) in bs.iter().enumerate() {
        let f = synth_frame(seq, i as u32 + 1, if i == 0 { 2 } else { 1 }, b, P, if i == 2 { 6 } else { 20 }, 2);
        seq = seq.wrapping_add(f.len() as u16);
        out.push(f);
    }
    (bs.to_vec(), out)
}

fn check(ev: &[Event], bs: &[Vec<u8>], from: usize) {
    let got = frames(ev);
    assert_eq!(got.len(), bs.len() - from);
    for (f, (i, b)) in got.iter().zip(bs.iter().enumerate().skip(from)) {
        assert_eq!((f.index, f.is_idr(), &f.data), (i as u32 + 1, i == 0, b), "frame {i}");
    }
}

#[test]
fn frames_come_out_in_order() {
    let (bs, fr) = stream();
    assert!(fr[2].len() > 20, "the last frame has several blocks");
    let mut d = Depacketizer::new(P);
    let ev = feed(&mut d, &fr.concat());
    check(&ev, &bs, 0);
    assert_eq!((idrs(&ev), d.stats.frames, d.stats.dropped, d.stats.recovered), (0, 3, 0, 0));
}

#[test]
fn shuffled_datagrams_within_a_frame() {
    let (bs, fr) = stream();
    let mut d = Depacketizer::new(P);
    let mut ev = Vec::new();
    for mut f in fr {
        f.shuffle(&mut rng());
        ev.extend(feed(&mut d, &f));
    }
    check(&ev, &bs, 0);
}

#[test]
fn lost_data_packets_are_rebuilt_from_parity() {
    let (bs, fr) = stream();
    let mut d = Depacketizer::new(P);
    let mut ev = Vec::new();
    for (i, f) in fr.iter().enumerate() {
        // Frame 2 (one block of 10 + 2): two data packets. Frame 3 (three blocks of 6 + 2, one of 1 + 2): two data
        // packets from each full block, the single one from the last.
        let drop: Vec<usize> = match i {
            1 => vec![3, 8],
            2 => vec![0, 5, 8, 13, 16, 21, 24],
            _ => vec![],
        };
        let kept: Vec<Vec<u8>> = f.iter().enumerate().filter(|(j, _)| !drop.contains(j)).map(|(_, p)| p.clone()).collect();
        ev.extend(feed(&mut d, &kept));
    }
    check(&ev, &bs, 0);
    assert_eq!((d.stats.dropped, d.stats.recovered), (0, 2 + 2 * 3 + 1));
    assert_eq!(idrs(&ev), 0);
    assert_eq!(frames(&ev).iter().map(|f| f.fec).collect::<Vec<_>>(), [false, true, true], "fec is set on the frames that had a packet rebuilt");
}

fn stamps_in_order(ev: &[Event]) {
    for f in frames(ev) {
        assert!(f.t_first <= f.t_last && f.t_last <= f.t_done && f.t_done <= f.t_taken, "frame {}", f.index);
    }
}

#[test]
fn stage_stamps_are_in_order_and_a_frame_that_waited_is_held() {
    let (bs, fr) = stream();
    let mut d = Depacketizer::new(P);
    let mut ev = feed(&mut d, &fr[0]);
    ev.extend(feed(&mut d, &fr[2])); // frame 3 is whole, frame 2 has not started
    assert!(d.holding());
    ev.extend(feed(&mut d, &fr[1]));
    check(&ev, &bs, 0);
    let got = frames(&ev);
    assert_eq!(got.iter().map(|f| f.held).collect::<Vec<_>>(), [false, false, true]);
    stamps_in_order(&ev);
    // Parity first: the frame completes on a rebuild, and its stamps still run first <= last <= done.
    let mut d = Depacketizer::new(P);
    feed(&mut d, &fr[0]);
    let rev: Vec<Vec<u8>> = fr[1].iter().rev().cloned().collect();
    let ev = feed(&mut d, &rev);
    assert!(frames(&ev)[0].fec);
    stamps_in_order(&ev);
}

/// SPEC video 5.4: a frame needing more than 4 FEC blocks goes out with 4 blocks and no parity, so a block may hold
/// more than 255 data packets. It must reassemble, and one missing packet is a lost frame (nothing can rebuild it).
#[test]
fn a_frame_sent_without_fec_for_its_size_reassembles_and_loses_to_one_missing_packet() {
    let big = bitstream(1100 * 48 - 8 - 4, 5); // 1100 data packets in 4 blocks of 300, 300, 300, 200
    let idr = synth_frame(0, 1, 2, &bitstream(100, 1), P, 20, 2);
    let f2 = synth_frame(100, 2, 1, &big, P, 300, 0);
    assert_eq!(f2.len(), 1100);
    let mut d = Depacketizer::new(P);
    let mut ev = feed(&mut d, &idr);
    ev.extend(feed(&mut d, &f2));
    let got = frames(&ev);
    assert_eq!((got.len(), idrs(&ev)), (2, 0));
    assert_eq!(got[1].data, big);
    // One packet short: the next frame waits, the wait ends, frame 2 is lost and an IDR is asked for.
    let mut d = Depacketizer::new(P);
    let mut ev = feed(&mut d, &idr);
    ev.extend(feed(&mut d, &f2[..500]));
    ev.extend(feed(&mut d, &f2[501..]));
    ev.extend(feed(&mut d, &synth_frame(2000, 3, 1, &bitstream(100, 3), P, 20, 2)));
    ev.extend(d.flush());
    assert_eq!((frames(&ev).len(), idrs(&ev), d.stats.dropped), (1, 1, 2));
}

#[test]
fn too_many_losses_drop_the_frame_ask_for_an_idr_and_skip_to_the_next_one() {
    let bs: Vec<Vec<u8>> = (0..5).map(|i| bitstream(300, i)).collect();
    let ft = [2, 1, 1, 1, 2]; // frames 1..=5: IDR, P, P, P, IDR
    let fr: Vec<Vec<Vec<u8>>> = bs.iter().enumerate().map(|(i, b)| synth_frame(i as u16 * 100, i as u32 + 1, ft[i], b, P, 20, 2)).collect();
    let mut d = Depacketizer::new(P);
    let mut ev = feed(&mut d, &fr[0]);
    ev.extend(feed(&mut d, &fr[1][3..])); // frame 2 loses 3 packets with 2 parity: gone
    assert_eq!((frames(&ev).len(), idrs(&ev)), (1, 0), "nothing is known to be lost until a later frame completes");
    ev.extend(feed(&mut d, &fr[2]));
    assert_eq!((frames(&ev).len(), idrs(&ev)), (1, 0), "frame 3 waits for frame 2 (it may only be late)");
    ev.extend(d.flush()); // the stream pauses
    assert_eq!((frames(&ev).len(), idrs(&ev)), (1, 1), "frame 2 dropped, IDR asked once, P frame 3 discarded");
    ev.extend(feed(&mut d, &fr[3]));
    assert_eq!((frames(&ev).len(), idrs(&ev)), (1, 1));
    ev.extend(feed(&mut d, &fr[4]));
    let got = frames(&ev);
    assert_eq!(got.iter().map(|f| f.index).collect::<Vec<_>>(), [1, 5]);
    assert_eq!(got[1].data, bs[4]);
    assert_eq!((d.stats.frames, d.stats.dropped), (2, 3));
    // And the stream goes on normally after the IDR frame.
    let ev = feed(&mut d, &synth_frame(900, 6, 1, &bs[0], P, 20, 2));
    assert_eq!(frames(&ev).len(), 1);
}

#[test]
fn a_frame_that_never_arrived_counts_as_dropped() {
    let a = synth_frame(0, 1, 2, &bitstream(100, 1), P, 20, 2);
    let c = synth_frame(50, 3, 1, &bitstream(100, 3), P, 20, 2);
    let mut d = Depacketizer::new(P);
    let mut ev = feed(&mut d, &[a, c].concat());
    ev.extend(d.flush());
    assert_eq!((frames(&ev).len(), idrs(&ev), d.stats.dropped), (1, 1, 2)); // frame 2 lost, frame 3 discarded
}

#[test]
fn a_stream_that_starts_with_a_p_frame_asks_for_an_idr() {
    let mut d = Depacketizer::new(P);
    let ev = feed(&mut d, &synth_frame(0, 9, 1, &bitstream(100, 1), P, 20, 2));
    assert_eq!((frames(&ev).len(), idrs(&ev)), (0, 1));
}

#[test]
fn duplicates_and_late_packets_are_ignored() {
    let (bs, fr) = stream();
    let doubled: Vec<Vec<u8>> = fr.concat().into_iter().flat_map(|p| [p.clone(), p]).collect();
    let mut d = Depacketizer::new(P);
    let ev = feed(&mut d, &doubled);
    check(&ev, &bs, 0);
    assert_eq!((d.stats.frames, d.stats.dropped, d.stats.recovered), (3, 0, 0));
    assert!(feed(&mut d, &fr[0]).is_empty(), "frame 1 again, long delivered");
}

#[test]
fn garbage_and_runt_datagrams_are_ignored() {
    let (bs, fr) = stream();
    let mut d = Depacketizer::new(P);
    let mut g = rng();
    let mut junk: Vec<Vec<u8>> = vec![vec![], vec![0x90], vec![0x90; 31], vec![0x90; 32], vec![0; 100], vec![0xFF; 100]];
    junk.extend((0..2000).map(|_| (0..g.gen_range(0..200)).map(|_| g.gen::<u8>() | if g.gen() { 0x90 } else { 0 }).collect::<Vec<u8>>()));
    // Plausible headers with impossible fields: more shards than K+P, K of zero, a different length in a block.
    let mut bad = fr[1][0].clone();
    bad[28..32].copy_from_slice(&(0xFFFF_FFFFu32).to_le_bytes());
    junk.push(bad.clone());
    junk.push(bad[..40].to_vec());
    let mut runt = fr[1][0][..fr[1][0].len() - 1].to_vec(); // a block with a different length, in a frame of its own
    runt[20..24].copy_from_slice(&50u32.to_le_bytes());
    junk.push(runt);
    feed(&mut d, &junk);
    let ev = feed(&mut d, &fr.concat());
    check(&ev, &bs, 0);
}

#[test]
fn wrong_size_datagrams_are_ignored() {
    let (bs, fr) = stream();
    let mut d = Depacketizer::new(P);
    let mut long = fr[1][0].clone();
    long.push(0);
    assert!(feed(&mut d, &[long, fr[1][0][..P + 15].to_vec()]).is_empty());
    check(&feed(&mut d, &fr.concat()), &bs, 0);
}

#[test]
fn a_far_ahead_forged_datagram_does_not_disturb_the_stream() {
    let (bs, fr) = stream();
    let mut d = Depacketizer::new(P);
    let mut ev = feed(&mut d, &fr[0]);
    let forged = synth_frame(0, 1_000_000, 1, &bitstream(10, 9), P, 20, 0); // K=1, no parity: completes at once
    assert_eq!(forged.len(), 1);
    ev.extend(feed(&mut d, &forged));
    ev.extend(feed(&mut d, &fr[1..].concat()));
    check(&ev, &bs, 0);
}

/// The committed datagrams are packets of the synthetic clip made by OUR packetizer and FEC encoder, so this proves our
/// decoder and encoder agree (framing, flags, parity matrix both ways), not that the host does. Host parity is
/// checked on every run of the ignored live test (tests/lab.rs). The old host recording was dropped: it was the lab PC's
/// screen.
#[test]
fn clip_datagrams_depacketize_and_lost_packets_come_back_from_parity() {
    let dgs = read_video(&video_fixtures());
    let want = clip_frames(&clip());
    assert_eq!((want.len(), dgs.len() > want.len() * 2), (8, true));
    let mut d = Depacketizer::new(1392);
    let ev = feed(&mut d, &dgs);
    let got = frames(&ev);
    assert_eq!(got.len(), want.len());
    for (g, (i, (idr, bytes))) in got.iter().zip(want.iter().enumerate()) {
        assert_eq!((g.index, g.is_idr(), &g.data[..]), (i as u32 + 1, *idr, &bytes[..]), "frame {i}");
    }
    let types = |b: &[u8]| (0..b.len() - 3).filter(|&i| b[i..i + 3] == [0, 0, 1]).map(|i| b[i + 3] & 0x1F).collect::<Vec<_>>();
    assert_eq!(types(&got[0].data).iter().filter(|&&t| t == 7 || t == 8 || t == 5).count(), 3, "SPS, PPS, IDR slice");
    let (frames, rebuilt) = fec_cross_check(&dgs);
    assert_eq!(frames, 8);
    assert_eq!(rebuilt, 2 * (2 + 7), "the 3-packet IDR frame loses 2 packets, each one-packet P frame loses 1, once from the front and once from the back");
}

/// The committed datagrams are exactly what our encoder makes of the committed clip. After a change of the clip or of
/// the encoder run `cargo test --test video_replay regenerate_video_fixture -- --ignored`.
#[test]
fn committed_datagrams_are_the_ones_our_encoder_makes() {
    assert!(read_video(&video_fixtures()) == clip_datagrams(&clip()), "stale fixture: run the ignored regenerate_video_fixture test");
}

#[test]
#[ignore]
fn regenerate_video_fixture() {
    write_video(&video_fixtures(), &clip_datagrams(&clip()));
}
