mod common;
use common::*;
use solclient::control::{open, seal, HostMessage};
use solclient::rtsp::{self, Negotiated};
use solclient::session::StreamConfig;

const URL: &str = "rtsp://127.0.0.1:64010";

fn key() -> [u8; 16] {
    read_control(&control_fixtures(), "key").try_into().unwrap()
}

#[test]
fn replayed_handshake_sends_the_recorded_requests_and_learns_the_recorded_values() {
    let mut r = RtspReplay { exchanges: read_rtsp(&rtsp_fixtures()), next: 0 };
    assert_eq!(r.exchanges.len(), 7);
    // Per-launch random values, taken from the recording so a re-record needs no edit here.
    let recorded = |i: usize, name: &str| {
        let text = String::from_utf8_lossy(&r.exchanges[i].1).into_owned();
        let at = text.find(&format!("{name}: ")).unwrap() + name.len() + 2;
        text[at..].lines().next().unwrap().to_string()
    };
    let ping: [u8; 16] = recorded(2, "X-SS-Ping-Payload").as_bytes().try_into().unwrap();
    let connect_data: u32 = recorded(4, "X-SS-Connect-Data").parse().unwrap();
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    let n = rtsp::handshake(&mut r, URL, &cfg).unwrap();
    assert_eq!(r.next, 7);
    assert_eq!(
        n,
        Negotiated {
            audio_port: 64000,
            video_port: 63998,
            control_port: 63999,
            audio_ping: ping,
            video_ping: ping,
            control_connect_data: connect_data,
            host_features: 3,
            encryption_supported: 5,
            encryption_requested: 1,
            encryption_enabled: 5,
            ref_invalidation: true,
            rfi: None,
            hevc: true,
            av1: true,
            codec: solclient::video::Codec::H264,
            layout: solclient::surround::Layout::stereo(),
        }
    );
}

#[test]
fn a_non_200_aborts_the_handshake() {
    let mut ex = read_rtsp(&rtsp_fixtures());
    ex[4].1 = b"RTSP/1.0 404 NOT FOUND\r\nCSeq: 5\r\n\r\n".to_vec();
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    let e = rtsp::handshake(&mut RtspReplay { exchanges: ex, next: 0 }, URL, &cfg).unwrap_err();
    assert!(e.to_string().contains("404"), "{e}");
}

#[test]
fn sealing_reproduces_the_recorded_client_envelopes() {
    let dir = control_fixtures();
    // Start A (an IDR request on the wire) at sequence 0, start B at 1, pings after.
    assert_eq!(seal(&key(), 0, 0x0302, &[0, 0]).unwrap(), read_control(&dir, "0.send"));
    assert_eq!(seal(&key(), 1, 0x0307, &[0]).unwrap(), read_control(&dir, "1.send"));
    assert_eq!(seal(&key(), 2, 0x0200, &[4, 0, 0, 0, 0, 0, 0, 0]).unwrap(), read_control(&dir, "2.send"));
}

#[test]
fn a_recorded_host_envelope_opens_and_a_tampered_one_does_not() {
    let pkt = read_control(&control_fixtures(), "0.recv");
    let (seq, m) = open(&key(), &pkt).unwrap();
    assert_eq!(seq, 0);
    assert!(matches!(m, HostMessage::HdrMode { .. }), "{m:?}");
    let mut bad = pkt.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(open(&key(), &bad).is_err());
    bad = pkt;
    bad[10] ^= 1; // inside the tag
    assert!(open(&key(), &bad).is_err());
}

/// Answers with the recorded responses and keeps what was sent, whatever it is.
struct Capture(Vec<(Vec<u8>, Vec<u8>)>, Vec<String>);

impl solclient::rtsp::RtspLink for Capture {
    fn roundtrip(&mut self, request: &[u8]) -> solclient::Result<Vec<u8>> {
        self.1.push(String::from_utf8_lossy(request).into_owned());
        Ok(self.0.get(self.1.len() - 1).ok_or("more requests than recorded")?.1.clone())
    }
}

fn announce_lines(sent: &str) -> Vec<String> {
    sent.lines().filter(|l| l.starts_with("a=")).map(String::from).collect()
}

/// The ANNOUNCE with RFI and full range on differs from the recorded one in exactly the reference frame count and the colour mode line, and with the host's attribute absent
/// (the recorded DESCRIBE has it) the reference frame count stays 1: byte for byte what was sent before.
#[test]
fn rfi_and_full_range_change_exactly_their_announce_lines_and_rfi_only_with_the_host_attribute() {
    let off = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: true, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    let on = StreamConfig { rfi: true, full_range: true, ..off };
    let run = |cfg: &StreamConfig, without_attr: bool| {
        let mut ex = read_rtsp(&rtsp_fixtures());
        if without_attr {
            ex[1].1 = String::from_utf8_lossy(&ex[1].1).replace("refPicInvalidation", "xxxPicInvalidation").into_bytes();
        }
        let mut c = Capture(ex, Vec::new());
        let n = rtsp::handshake(&mut c, URL, cfg).unwrap();
        (n.rfi, c.1)
    };
    let diff = |a: &[String], b: &[String]| -> Vec<(String, String)> { a.iter().zip(b).filter(|(x, y)| x != y).map(|(x, y)| (x.clone(), y.clone())).collect() };
    let pair = |x: &str, y: &str| (format!("a=x-nv-video[0].{x} "), format!("a=x-nv-video[0].{y} "));
    let (n, base) = run(&off, false);
    assert_eq!(n, None);
    let (n, full) = run(&on, false);
    assert_eq!(n, Some(5), "H.264 and HEVC: the host keeps 5 reference frames when 0 is announced");
    assert_eq!(diff(&announce_lines(&base[5]), &announce_lines(&full[5])), [pair("maxNumReferenceFrames:1", "maxNumReferenceFrames:0"), pair("encoderCscMode:2", "encoderCscMode:3")]);
    for i in (0..7).filter(|&i| i != 5) {
        assert_eq!(base[i], full[i], "request {i}: only the ANNOUNCE may differ");
    }
    let (n, no_host) = run(&on, true);
    assert_eq!(n, None);
    assert_eq!(diff(&announce_lines(&base[5]), &announce_lines(&no_host[5])), [pair("encoderCscMode:2", "encoderCscMode:3")], "without the host's attribute only the range changes");
    let (n, same) = run(&StreamConfig { rfi: true, ..off }, true);
    assert_eq!((n, &same), (None, &base), "RFI allowed but not offered by the host: byte for byte the old requests");
    assert_eq!(run(&StreamConfig { av1: true, ..on }, false).0, None, "never for AV1");
    // 10-bit stays BT.2020 limited whatever the range option says.
    let (_, ten) = run(&StreamConfig { ten_bit: true, ..on }, false);
    assert!(ten[5].contains("a=x-nv-video[0].encoderCscMode:4 \r\n"), "{}", ten[5]);
}

#[test]
fn ten_bit_off_is_the_recorded_announce_and_on_changes_exactly_the_two_spec_lines() {
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: true, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    let run = |cfg: &StreamConfig| {
        let mut c = Capture(read_rtsp(&rtsp_fixtures()), Vec::new());
        let n = rtsp::handshake(&mut c, URL, cfg).unwrap();
        (n.codec, c.1)
    };
    let (codec, off) = run(&cfg);
    assert_eq!(codec, solclient::video::Codec::Hevc);
    let (_, on) = run(&StreamConfig { ten_bit: true, ..cfg });
    assert_eq!(off.len(), 7);
    for i in (0..7).filter(|&i| i != 5) {
        assert_eq!(off[i], on[i], "request {i}: only the ANNOUNCE may differ");
    }
    let (a, b): (Vec<_>, Vec<_>) = (announce_lines(&off[5]), announce_lines(&on[5]));
    let diff: Vec<_> = a.iter().zip(&b).filter(|(x, y)| x != y).map(|(x, y)| (x.as_str(), y.as_str())).collect();
    assert_eq!(a.len(), b.len());
    assert_eq!(diff, [("a=x-nv-video[0].encoderCscMode:2 ", "a=x-nv-video[0].encoderCscMode:4 "), ("a=x-nv-video[0].dynamicRangeMode:0 ", "a=x-nv-video[0].dynamicRangeMode:1 ")]);
}

#[test]
fn surround_reads_the_recorded_describe_lines_and_changes_exactly_the_three_announce_lines() {
    use solclient::surround::Surround;
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: true, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    let run = |cfg: &StreamConfig| {
        let mut c = Capture(read_rtsp(&rtsp_fixtures()), Vec::new());
        let n = rtsp::handshake(&mut c, URL, cfg).unwrap();
        (n.layout, c.1)
    };
    let (stereo, base) = run(&cfg);
    assert_eq!(stereo, solclient::surround::Layout::stereo());
    for (s, want, lines) in [
        (Surround::S51, (6, 4, 2, (0..6).collect::<Vec<u8>>()), ["numChannels:6", "channelMask:63", "enable:1"]),
        (Surround::S71, (8, 5, 3, (0..8).collect::<Vec<u8>>()), ["numChannels:8", "channelMask:1599", "enable:1"]),
    ] {
        let (l, sent) = run(&StreamConfig { surround: s, ..cfg });
        assert_eq!((l.channels, l.streams, l.coupled, l.mapping), want, "{s:?}");
        for i in (0..7).filter(|&i| i != 5) {
            assert_eq!(base[i], sent[i], "request {i}: only the ANNOUNCE may differ");
        }
        let (a, b) = (announce_lines(&base[5]), announce_lines(&sent[5]));
        assert_eq!(a.len(), b.len());
        let diff: Vec<_> = a.iter().zip(&b).filter(|(x, y)| x != y).map(|(_, y)| y.clone()).collect();
        let want: Vec<_> = lines.iter().map(|l| format!("a=x-nv-audio.surround.{l} ")).collect();
        assert_eq!(diff, want, "{s:?}");
    }
}

#[test]
fn ten_bit_with_h264_is_refused_before_the_announce() {
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: true, surround: Default::default(), rfi: false, full_range: false };
    let mut c = Capture(read_rtsp(&rtsp_fixtures()), Vec::new());
    let e = rtsp::handshake(&mut c, URL, &cfg).unwrap_err();
    assert!(e.to_string().contains("needs HEVC"), "{e}");
    assert_eq!(c.1.len(), 5, "OPTIONS, DESCRIBE and three SETUPs were sent, no ANNOUNCE");
}

#[test]
fn av1_changes_only_the_bitstream_format_line_and_needs_the_hosts_marker() {
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    let run = |cfg: &StreamConfig, ex: Vec<(Vec<u8>, Vec<u8>)>| {
        let mut c = Capture(ex, Vec::new());
        (rtsp::handshake(&mut c, URL, cfg), c.1)
    };
    let (off, sent_off) = run(&cfg, read_rtsp(&rtsp_fixtures()));
    let (on, sent_on) = run(&StreamConfig { av1: true, ..cfg }, read_rtsp(&rtsp_fixtures()));
    assert_eq!((off.unwrap().codec, on.unwrap().codec), (solclient::video::Codec::H264, solclient::video::Codec::Av1));
    let (a, b): (Vec<_>, Vec<_>) = (announce_lines(&sent_off[5]), announce_lines(&sent_on[5]));
    let diff: Vec<_> = a.iter().zip(&b).filter(|(x, y)| x != y).map(|(x, y)| (x.as_str(), y.as_str())).collect();
    assert_eq!(diff, [("a=x-nv-vqos[0].bitStreamFormat:0 ", "a=x-nv-vqos[0].bitStreamFormat:2 ")]);
    let mut ex = read_rtsp(&rtsp_fixtures());
    ex[1].1 = String::from_utf8_lossy(&ex[1].1).replace("AV1/90000", "XXX/90000").into_bytes();
    let (e, sent) = run(&StreamConfig { av1: true, ..cfg }, ex);
    assert!(e.unwrap_err().to_string().contains("does not offer AV1"));
    assert_eq!(sent.len(), 2, "OPTIONS and DESCRIBE only");
}
