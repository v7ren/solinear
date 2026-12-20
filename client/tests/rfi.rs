//! Reference frame invalidation (SPEC video 8.8, control 1.8; the host side is SPEC video 10, Apollo): what the depacketizer asks for after a loss and which frames it lets through.
mod common;
use common::*;
use solclient::control::rfi_payload;
use solclient::video::{Depacketizer, Event, LossInfo, Why, AFTER_RFI};

const P: usize = 64;
const IDR: u8 = 2;
const P_FRAME: u8 = 1;
/// The host's reference buffer for H.264 and HEVC when 0 is announced.
const REFS: u32 = 5;

/// One frame of one data packet and two parity; the sequence number follows the frame index.
fn frame(index: u32, ty: u8) -> Vec<Vec<u8>> {
    synth_frame(index as u16 * 3, index, ty, &bitstream(20, index as u8), P, 20, 2)
}

/// The frames `(index, type)` in this order, every datagram of each; a hold on a gap is ended at once, as the receive thread does after `REORDER_WAIT`.
fn feed(d: &mut Depacketizer, frames: &[(u32, u8)]) -> Vec<Event> {
    let mut ev = Vec::new();
    for &(i, ty) in frames {
        for p in frame(i, ty) {
            ev.extend(d.push(&p));
        }
        ev.extend(d.flush());
    }
    ev
}

fn delivered(ev: &[Event]) -> Vec<(u32, u8)> {
    ev.iter().filter_map(|e| if let Event::Frame(f) = e { Some((f.index, f.frame_type)) } else { None }).collect()
}

fn count(ev: &[Event], f: impl Fn(&Event) -> bool) -> usize {
    ev.iter().filter(|e| f(e)).count()
}

fn idrs(ev: &[Event]) -> usize {
    count(ev, |e| *e == Event::NeedIdr)
}

fn rfis(ev: &[Event]) -> Vec<(u32, u32)> {
    ev.iter().filter_map(|e| if let Event::Invalidate { first, last } = e { Some((*first, *last)) } else { None }).collect()
}

fn on() -> Depacketizer {
    Depacketizer::new(P).with_rfi(REFS)
}

#[test]
fn the_invalidation_request_is_the_spec_layout() {
    let p = rfi_payload(0x0102_0304, 0x0A0B_0C0D);
    assert_eq!(p.len(), 24);
    assert_eq!(p[..4], [4, 3, 2, 1], "first lost frame, little endian");
    assert_eq!(p[4..8], [0; 4], "reserved: the host reads 64 bits at offset 0");
    assert_eq!(p[8..12], [0x0D, 0x0C, 0x0B, 0x0A], "last lost frame, little endian");
    assert_eq!(p[12..], [0; 12], "reserved, and the high half of the host's second 64-bit read");
}

#[test]
fn a_lost_frame_costs_one_invalidation_request_and_no_idr_request_and_decoding_resumes_at_the_host_answer() {
    let mut d = on();
    // Frame 4 never arrives; 5 and 6 were encoded before the host took the request; 7 is the host's first frame after it; 8 builds on 7.
    let ev = feed(&mut d, &[(1, IDR), (2, P_FRAME), (3, P_FRAME), (5, P_FRAME), (6, P_FRAME), (7, AFTER_RFI), (8, P_FRAME), (9, P_FRAME)]);
    assert_eq!(rfis(&ev), [(4, 5)], "the first lost frame to the newest one seen");
    assert_eq!(idrs(&ev), 0);
    assert_eq!(delivered(&ev), [(1, IDR), (2, P_FRAME), (3, P_FRAME), (7, AFTER_RFI), (8, P_FRAME), (9, P_FRAME)], "5 and 6 are discarded, not decoded");
    assert_eq!((d.stats.frames, d.stats.dropped), (6, 3));
}

#[test]
fn an_idr_frame_ends_the_wait_too() {
    // The host answers with an IDR frame when it cannot invalidate (its range is too long, or its encoder cannot).
    let mut d = on();
    let ev = feed(&mut d, &[(1, IDR), (3, P_FRAME), (4, P_FRAME), (5, IDR), (6, P_FRAME)]);
    assert_eq!((rfis(&ev), idrs(&ev)), (vec![(2, 3)], 0));
    assert_eq!(delivered(&ev), [(1, IDR), (5, IDR), (6, P_FRAME)]);
}

#[test]
fn a_frame_of_type_5_is_not_an_answer_to_an_idr_request() {
    // No IDR frame has been delivered yet: nothing to invalidate from, so the first frame of the stream being a P frame is an IDR request, and type 5 does not end it.
    let mut d = on();
    let ev = feed(&mut d, &[(1, P_FRAME), (2, AFTER_RFI), (3, P_FRAME), (4, IDR), (5, P_FRAME)]);
    assert_eq!((rfis(&ev), idrs(&ev)), (vec![], 1));
    assert_eq!(delivered(&ev), [(4, IDR), (5, P_FRAME)]);
    // Same while an IDR request is out after a fall-back: type 5 frames are discarded until the IDR frame.
    let mut d = on();
    let ev = feed(&mut d, &[(1, IDR), (2, P_FRAME), (8, P_FRAME), (9, AFTER_RFI), (10, IDR), (11, P_FRAME)]);
    assert_eq!((rfis(&ev), idrs(&ev)), (vec![], 1), "a range of 5 frames or more is more than the host can invalidate");
    assert_eq!(delivered(&ev), [(1, IDR), (2, P_FRAME), (10, IDR), (11, P_FRAME)]);
}

#[test]
fn a_range_the_host_cannot_serve_is_an_idr_request() {
    // The host refuses a range (stretched to its newest frame) as long as its reference buffer: 4 frames still go, 5 do not (AV1 keeps 8).
    for (refs, lost, rfi) in [(5, 3, true), (5, 4, false), (8, 6, true), (8, 7, false)] {
        let mut d = Depacketizer::new(P).with_rfi(refs);
        let ev = feed(&mut d, &[(1, IDR), (2, P_FRAME), (2 + lost + 1, P_FRAME)]);
        let want = if rfi { (vec![(3, 3 + lost)], 0) } else { (vec![], 1) };
        assert_eq!((rfis(&ev), idrs(&ev)), want, "{lost} frames lost, buffer {refs}");
    }
}

#[test]
fn without_the_host_attribute_the_behaviour_is_the_idr_one() {
    // Depacketizer::new alone is what every stream without RFI uses (ANNOUNCE says 1 reference frame): the same loss, an IDR request, discard until the IDR frame.
    let mut d = Depacketizer::new(P);
    let ev = feed(&mut d, &[(1, IDR), (2, P_FRAME), (4, P_FRAME), (5, AFTER_RFI), (6, IDR), (7, P_FRAME)]);
    assert_eq!((rfis(&ev), idrs(&ev)), (vec![], 1));
    assert_eq!(delivered(&ev), [(1, IDR), (2, P_FRAME), (6, IDR), (7, P_FRAME)]);
}

#[test]
fn a_loss_while_waiting_for_the_answer_falls_back_to_an_idr_request() {
    // Frame 6 is missing between the request and the next frame: it may have been the answer, and frame 7 cannot be told to be good.
    let mut d = on();
    let ev = feed(&mut d, &[(1, IDR), (2, P_FRAME), (4, P_FRAME), (5, P_FRAME), (7, P_FRAME), (8, AFTER_RFI), (9, IDR), (10, P_FRAME)]);
    assert_eq!((rfis(&ev).len(), idrs(&ev)), (1, 1));
    assert_eq!(delivered(&ev), [(1, IDR), (2, P_FRAME), (9, IDR), (10, P_FRAME)], "the frame of type 5 after the fall-back is not taken");
    // The answer itself right after a gap is fine: what was lost was encoded before the host took the request, so the answer does not use it.
    let mut d = on();
    let ev = feed(&mut d, &[(1, IDR), (2, P_FRAME), (4, P_FRAME), (5, P_FRAME), (7, AFTER_RFI), (8, P_FRAME)]);
    assert_eq!((rfis(&ev).len(), idrs(&ev)), (1, 0));
    assert_eq!(delivered(&ev), [(1, IDR), (2, P_FRAME), (7, AFTER_RFI), (8, P_FRAME)]);
}

#[test]
fn no_answer_in_time_falls_back_to_an_idr_request_once() {
    let mut d = on();
    let mut all = vec![(1, IDR), (2, P_FRAME)];
    all.extend((4..4 + 40).map(|i| (i, P_FRAME)));
    let ev = feed(&mut d, &all);
    assert_eq!((rfis(&ev).len(), idrs(&ev)), (1, 1), "one request of each, then silence");
    assert_eq!(delivered(&ev), [(1, IDR), (2, P_FRAME)]);
    // The IDR frame then ends it all, and a later loss is invalidated again.
    let ev = feed(&mut d, &[(44, IDR), (45, P_FRAME), (47, P_FRAME), (48, AFTER_RFI)]);
    assert_eq!((rfis(&ev), idrs(&ev)), (vec![(46, 47)], 0));
    assert_eq!(delivered(&ev), [(44, IDR), (45, P_FRAME), (48, AFTER_RFI)]);
}

#[test]
fn an_unbuildable_frame_is_a_loss_too() {
    // Frame 3 arrives whole but is not an 8-byte-header frame (SPEC video 6): lost, so invalidated.
    let mut d = on();
    let mut bad = synth_frame(9, 3, P_FRAME, &bitstream(20, 3), P, 20, 2);
    for p in &mut bad {
        p[32] = 0x42; // the header type byte, in the first data shard only; parity shards are not looked at once the data is whole
    }
    let mut ev = feed(&mut d, &[(1, IDR), (2, P_FRAME)]);
    for p in &bad {
        ev.extend(d.push(p));
    }
    ev.extend(feed(&mut d, &[(4, AFTER_RFI)]));
    assert_eq!(idrs(&ev), 0);
    assert_eq!(rfis(&ev), [(3, 3)]);
    assert_eq!(delivered(&ev), [(1, IDR), (2, P_FRAME), (4, AFTER_RFI)]);
}

#[test]
fn a_gap_that_ends_in_an_idr_frame_is_not_invalidated() {
    let mut d = on();
    let ev = feed(&mut d, &[(1, IDR), (2, P_FRAME), (5, IDR), (6, P_FRAME)]);
    assert_eq!((rfis(&ev), idrs(&ev)), (vec![], 0));
    assert_eq!(delivered(&ev), [(1, IDR), (2, P_FRAME), (5, IDR), (6, P_FRAME)]);
}

fn losses(ev: &[Event]) -> Vec<LossInfo> {
    ev.iter().filter_map(|e| if let Event::Loss(i) = e { Some(*i) } else { None }).collect()
}

#[test]
fn the_loss_line_has_the_agreed_format_and_prints_a_question_mark_for_what_is_not_known() {
    let i = LossInfo { frame: Some(4), shards: Some((2, 4, 2)), waited_ms: Some(12), why: Why::Timer };
    assert_eq!(i.line(Some(250), "RFI"), "loss: frame 4, shards got 2 of 4 data + 2 parity (missing 4), waited 12 ms, ended by late-packet timer, 250 ms since the previous request, asked RFI");
    assert_eq!(LossInfo::new(Why::Decoder).line(None, "IDR"), "loss: frame ?, shards got ? of ? data + ? parity (missing ?), waited ? ms, ended by decoder, ? ms since the previous request, asked IDR");
    assert_eq!(Why::ALL.map(Why::name), ["late-packet timer", "next frame arrived", "decoder", "start of stream", "recovery timeout"]);
    assert_eq!(Why::ALL.map(Why::short), ["timer", "next frame", "decoder", "start", "timeout"]);
}

#[test]
fn every_request_comes_with_its_reason() {
    // Timer: frame 4 got 2 of its 4 data shards (6 datagrams with parity), frame 5 finished, the hold ran out.
    let mut d = on();
    let mut ev = feed(&mut d, &[(1, IDR), (2, P_FRAME), (3, P_FRAME)]);
    for p in synth_frame(100, 4, P_FRAME, &bitstream(150, 4), P, 20, 2).iter().take(2) {
        ev.extend(d.push(p));
    }
    ev.extend(feed(&mut d, &[(5, P_FRAME)]));
    let l = losses(&ev);
    assert_eq!((rfis(&ev), l.len()), (vec![(4, 5)], 1));
    assert_eq!((l[0].frame, l[0].shards, l[0].why), (Some(4), Some((2, 4, 2)), Why::Timer));
    assert!(l[0].waited_ms.is_some());
    // No datagram of the lost frame at all: its shards are not known.
    let mut d = on();
    let l = losses(&feed(&mut d, &[(1, IDR), (3, P_FRAME)]));
    assert_eq!((l[0].frame, l[0].shards, l[0].waited_ms), (Some(2), None, None));
    // Next frame arrived: a frame that came whole and in order but could not be built, no timer involved.
    let mut d = Depacketizer::new(P);
    let mut bad = synth_frame(3, 1, IDR, &bitstream(20, 1), P, 20, 2);
    bad[0][32] = 0x42;
    let ev: Vec<Event> = bad.iter().flat_map(|p| d.push(p)).collect();
    let l = losses(&ev);
    assert_eq!((l.len(), l[0].why, l[0].shards), (1, Why::Start, Some((1, 1, 2))), "{l:?}"); // no IDR frame yet: the start of the stream
    let mut d = on();
    let mut ev = feed(&mut d, &[(1, IDR), (2, P_FRAME)]);
    let mut bad = synth_frame(9, 3, P_FRAME, &bitstream(20, 3), P, 20, 2);
    bad[0][32] = 0x42;
    ev.extend(bad.iter().flat_map(|p| d.push(p)));
    let l = losses(&ev);
    assert_eq!((l.len(), l[0].why, l[0].frame), (1, Why::NextFrame, Some(3)));
    // Start of stream: the first frame is not an IDR frame.
    let l = losses(&feed(&mut Depacketizer::new(P), &[(1, P_FRAME), (2, P_FRAME)]));
    assert_eq!((l.len(), l[0].why), (1, Why::Start));
    // Recovery timeout: no answer to the invalidation request.
    let mut all = vec![(1, IDR), (2, P_FRAME)];
    all.extend((4..4 + 40).map(|i| (i, P_FRAME)));
    let l = losses(&feed(&mut on(), &all));
    assert_eq!(l.iter().map(|i| i.why).collect::<Vec<_>>(), [Why::Timer, Why::Timeout], "the invalidation request, then the IDR request after the wait");
    // And an IDR request that is not answered is asked again (by time, see the next test) with the same reason.
    let mut d = Depacketizer::new(P);
    let l = losses(&feed(&mut d, &[(1, IDR), (3, P_FRAME), (4, P_FRAME)]));
    let l2 = losses(&d.tick(std::time::Instant::now() + std::time::Duration::from_millis(300)));
    assert_eq!(l.iter().chain(&l2).map(|i| i.why).collect::<Vec<_>>(), [Why::Timer, Why::Timeout]);
}

#[test]
fn a_lost_idr_frame_is_asked_again_every_100_ms_then_every_second_by_time_not_frames() {
    use std::time::{Duration, Instant};
    let ms = Duration::from_millis;
    let mut d = Depacketizer::new(P);
    assert_eq!(idrs(&d.tick(Instant::now() + ms(5000))), 0, "nothing asked before the stream has started");
    let t = Instant::now(); // before the request, so `t + 40 ms` is surely under 100 ms after it
    assert_eq!(idrs(&feed(&mut d, &[(1, IDR), (3, P_FRAME)])), 1, "the loss asks once");
    assert_eq!(idrs(&d.tick(t + ms(40))), 0, "not before 100 ms");
    // No frame arrives during the stall: the clock alone asks again, at most once per 100 ms.
    let mut at = t + ms(150);
    for n in 0..8 {
        assert_eq!(idrs(&d.tick(at)), 1, "re-ask {n}");
        assert_eq!(idrs(&d.tick(at + ms(50))), 0, "one request in flight per 100 ms");
        assert_eq!(idrs(&feed(&mut d, &[(4 + n, P_FRAME)])), 0, "a frame discarded right after a request adds none");
        at += ms(110);
    }
    assert_eq!(idrs(&d.tick(at)), 0, "after 8 unanswered re-asks, only every second");
    assert_eq!(idrs(&d.tick(at - ms(110) + ms(1000))), 1);
    // The IDR frame comes: decodable again, and nothing more is asked.
    let ev = feed(&mut d, &[(20, IDR)]);
    assert_eq!((idrs(&ev), delivered(&ev)), (0, vec![(20, IDR)]));
    assert_eq!(idrs(&d.tick(Instant::now() + ms(5000))), 0, "nothing asked once the IDR frame came");
    // The next loss starts again at 100 ms.
    assert_eq!(idrs(&feed(&mut d, &[(22, P_FRAME)])), 1);
    assert_eq!(idrs(&d.tick(Instant::now() + ms(150))), 1, "the fast re-asks start over after an IDR frame");
}

#[test]
fn a_new_loss_while_waiting_asks_again_but_not_within_100_ms() {
    let mut d = Depacketizer::new(P);
    assert_eq!(idrs(&feed(&mut d, &[(1, IDR), (3, P_FRAME)])), 1);
    let l = losses(&feed(&mut d, &[(5, P_FRAME)]));
    assert!(l.is_empty(), "a loss right after the request adds none: {l:?}");
    std::thread::sleep(std::time::Duration::from_millis(120));
    let l = losses(&feed(&mut d, &[(7, P_FRAME)]));
    assert_eq!(l.len(), 1, "a new loss 100 ms on asks again: {l:?}");
    assert_eq!((l[0].why, l[0].frame), (Why::Timer, Some(6)), "with its own reason");
    assert_eq!(idrs(&feed(&mut d, &[(9, P_FRAME)])), 0, "and the next one waits another 100 ms");
}
