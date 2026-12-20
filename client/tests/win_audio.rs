#![cfg(windows)]
mod common;
use common::*;
use solclient::audio::AudioQueue;
use solclient::surround::{Layout, Surround};
use solclient::win::{audio_out::AudioOut, opus::{Multi, OpusDecoder}, wav};

/// Scratch folder: SOLCLIENT_TEST_TMP when set, else the system temp folder (the local gate points that at E:).
fn tmp() -> std::path::PathBuf {
    std::env::var_os("SOLCLIENT_TEST_TMP").map_or_else(std::env::temp_dir, Into::into)
}

/// The fixture's 12 Opus packets through the OS decoder, one result per packet. None where this machine has no Opus
/// decoder (printed why), unless SOLCLIENT_REQUIRE_HW is set.
fn decoded() -> Option<Vec<Vec<i16>>> {
    let dir = audio_fixtures();
    let mut q = AudioQueue::new(5, Some(read_audio_crypt(&dir)));
    let packets = audio_packets(&mut q, read_video(&dir));
    assert_eq!(packets.len(), 12);
    let mut d = decoder()?;
    Some(packets.iter().map(|p| d.decode(&p.data).unwrap()).collect())
}

/// The OS Opus decoder; None where this machine has none (printed why), unless SOLCLIENT_REQUIRE_HW is set.
fn decoder() -> Option<OpusDecoder> {
    decoder_of(2)
}

/// `decoder` for a mono (1) or stereo (2) stream.
fn decoder_of(channels: usize) -> Option<OpusDecoder> {
    match OpusDecoder::with_channels(channels) {
        Ok(d) => Some(d),
        Err(e) if std::env::var_os("SOLCLIENT_REQUIRE_HW").is_none() => {
            eprintln!("skipped, no Opus decoder here: {e}");
            None
        }
        Err(e) => panic!("SOLCLIENT_REQUIRE_HW is set but the Opus decoder failed: {e}"),
    }
}

/// Share of the signal's power that is at `hz`, by the Goertzel filter (1.0 = a pure tone).
fn tone_share(x: &[f64], hz: f64, rate: f64) -> f64 {
    let c = 2.0 * (2.0 * std::f64::consts::PI * hz / rate).cos();
    let (mut s1, mut s2) = (0.0, 0.0);
    for &v in x {
        (s1, s2) = (v + c * s1 - s2, s1);
    }
    let power_at = s1 * s1 + s2 * s2 - c * s1 * s2;
    2.0 * power_at / (x.len() as f64 * x.iter().map(|v| v * v).sum::<f64>())
}

#[test]
fn the_fixture_decodes_to_its_440_hz_tone_and_a_wav_file() {
    let Some(frames) = decoded() else { return };
    let counts: Vec<_> = frames.iter().map(|f| f.len() / 2).collect();
    eprintln!("frames per packet: {counts:?}");
    let pcm: Vec<i16> = frames.concat();
    // The decoder may hold back or drop a little at the start (pre-skip), never more than a packet in total.
    assert!(pcm.len() / 2 >= 11 * 240 && pcm.len() / 2 <= 12 * 240, "{} frames", pcm.len() / 2);
    assert!(counts[1..].iter().all(|&n| n == 240));
    let left: Vec<f64> = pcm.chunks_exact(2).skip(480).map(|f| f64::from(f[0])).collect();
    let share = tone_share(&left, 440.0, 48_000.0);
    eprintln!("440 Hz share of the power after the first 10 ms: {share:.4}");
    assert!(share > 0.8, "the decoded signal is not the 440 Hz tone: {share}");

    std::fs::create_dir_all(tmp()).unwrap();
    let path = tmp().join("solclient-fixture.wav");
    wav::write(&mut std::fs::File::create(&path).unwrap(), 2, 48_000, &pcm).unwrap();
    let f = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!((&f[..4], &f[8..12], f.len()), (&b"RIFF"[..], &b"WAVE"[..], 44 + pcm.len() * 2));
    assert_eq!(&f[44..48], &[pcm[0].to_le_bytes(), pcm[1].to_le_bytes()].concat()[..]);
}

#[test]
fn a_gap_decodes_to_five_ms_of_silence() {
    let Some(mut d) = decoder() else { return };
    assert_eq!(d.decode(&[]).unwrap(), vec![0; 480]);
}

/// The surround decoders of `layout`; None where the OS decoder is missing (the same rule as `decoder`).
fn multi(layout: Layout) -> Option<Multi> {
    decoder_of(1)?;
    Some(Multi::new(layout).unwrap())
}

/// No audio device is opened: decoders are made and fed the 20 ms silent packets libopus writes (CELT, fullband: f8 ff fe mono, fc ff fe stereo).
/// The first packet of a stream comes out 120 samples (the pre-skip) short of 960 frames.
#[test]
fn mono_stereo_and_a_five_one_multistream_decode_silence_to_the_exact_frame_count() {
    let (Some(mut mono), Some(mut stereo)) = (decoder_of(1), decoder_of(2)) else { return };
    assert_eq!(mono.decode(&[0xf8, 0xff, 0xfe]).unwrap(), vec![0; 840]);
    assert_eq!(stereo.decode(&[0xfc, 0xff, 0xfe]).unwrap(), vec![0; 840 * 2]);
    assert_eq!(mono.decode(&[]).unwrap(), vec![0; 240], "a gap is 5 ms of mono silence");
    // 5.1 normal quality: two coupled (stereo) streams, then two mono; all but the last self-delimited.
    let packet = [0xfc, 2, 0xff, 0xfe, 0xfc, 2, 0xff, 0xfe, 0xf8, 2, 0xff, 0xfe, 0xf8, 0xff, 0xfe];
    let Some(mut m) = multi(Layout::default_for(Surround::S51)) else { return };
    assert_eq!(m.decode(&packet).unwrap(), vec![0; 840 * 6]);
    assert_eq!(m.decode(&[]).unwrap(), vec![0; 240 * 6]);
    // A packet that does not split into the 4 streams is one gap, counted; the next good one still decodes.
    assert_eq!(m.decode(&packet[..6]).unwrap(), vec![0; 240 * 6]);
    assert_eq!(m.malformed(), 1);
    assert_eq!(m.decode(&packet).unwrap().len(), 960 * 6);
}

/// Ogg (RFC 3533) pages to packets: a lacing value of 255 continues the packet in the next segment, and over a page border.
fn ogg_packets(f: &[u8]) -> Vec<Vec<u8>> {
    let (mut i, mut out, mut cur) = (0, Vec::new(), Vec::new());
    while i < f.len() {
        assert_eq!(&f[i..i + 4], b"OggS");
        let n = f[i + 26] as usize;
        let mut at = i + 27 + n;
        for &l in &f[i + 27..i + 27 + n] {
            cur.extend(&f[at..at + l as usize]);
            at += l as usize;
            if l < 255 {
                out.push(std::mem::take(&mut cur));
            }
        }
        i = at;
    }
    out
}

/// A synthetic file, one distinct sine per channel (see tests/fixtures/README.md), through the player's own path: `Multi::decode` of every packet.
/// The file is Opus channel mapping family 1 (RFC 7845), whose channel order is Vorbis; `perm` turns it into the order Windows wants (FL FR FC LFE BL BR [SL SR]):
/// slot j takes Vorbis channel perm[j]. Every output slot must hold its own sine and none of the others (20 dB or better).
fn every_slot_holds_its_own_tone(file: &[u8], perm: &[usize]) {
    let packets = ogg_packets(file);
    let head = &packets[0];
    assert_eq!(&head[..8], b"OpusHead");
    let (n, family, streams, coupled) = (head[9] as usize, head[18], head[19] as usize, head[20] as usize);
    assert_eq!((n, family, perm.len()), (perm.len(), 1, n));
    let vorbis = &head[21..21 + n];
    let layout = Layout { channels: n, streams, coupled, mapping: perm.iter().map(|&v| vorbis[v]).collect() };
    eprintln!("{n} channels, {streams} streams, {coupled} coupled, file mapping {vorbis:?}, slot mapping {:?}, {} audio packets", layout.mapping, packets.len() - 2);
    let Some(mut m) = multi(layout) else { return };
    let pcm: Vec<i16> = packets[2..].iter().flat_map(|p| m.decode(p).unwrap()).collect();
    // FL FR FC LFE (100 Hz: libopus low-passes the LFE channel, a 900 Hz tone does not survive) BL BR SL SR
    let hz = [300.0, 500.0, 700.0, 100.0, 1100.0, 1300.0, 1500.0, 1700.0];
    let frames = pcm.len() / n;
    assert!(frames >= 20_000, "{frames} frames");
    for slot in 0..n {
        // After the first 50 ms, 12000 frames (250 ms).
        let x: Vec<f64> = pcm.chunks_exact(n).skip(2400).take(12_000).map(|f| f64::from(f[slot])).collect();
        let shares: Vec<f64> = hz[..n].iter().map(|&h| tone_share(&x, h, 48_000.0)).collect();
        eprintln!("slot {slot} (wants {} Hz): share of power per tone {:?}", hz[slot], shares.iter().map(|s| (s * 1000.0).round() / 1000.0).collect::<Vec<_>>());
        assert!(shares[slot] > 0.9, "slot {slot} does not hold {} Hz", hz[slot]);
        for (k, s) in shares.iter().enumerate().filter(|&(k, _)| k != slot) {
            assert!(*s < 0.01, "slot {slot} holds {} Hz at {s}", hz[k]);
        }
    }
}

#[test]
fn a_five_one_file_puts_each_tone_in_its_own_slot() {
    every_slot_holds_its_own_tone(include_bytes!("fixtures/surround/51.opus"), &[0, 2, 1, 5, 3, 4]); // Vorbis FL FC FR BL BR LFE
}

#[test]
fn a_seven_one_file_puts_each_tone_in_its_own_slot() {
    every_slot_holds_its_own_tone(include_bytes!("fixtures/surround/71.opus"), &[0, 2, 1, 7, 5, 6, 3, 4]); // Vorbis FL FC FR SL SR BL BR LFE
}

/// Only ever a muted output: the session volume is read back as 0 before the first sample is written.
#[test]
fn a_muted_output_reads_volume_zero_before_writing_and_consumes_frames() {
    let Some(frames) = decoded() else { return };
    let mut out = match AudioOut::new(true) {
        Ok(o) => o,
        Err(e) => return eprintln!("skipped, no usable audio output here (nothing was written): {e}"),
    };
    let (volume, mute) = out.volume().unwrap();
    eprintln!("session volume read back before writing: {volume}, mute {mute}");
    assert!(volume == 0.0 && mute, "not muted, writing nothing");
    let pcm: Vec<i16> = frames.concat();
    let mut peak = 0;
    for chunk in pcm.chunks(480).cycle().take(40) {
        out.write(chunk).unwrap(); // 40 x 5 ms
        peak = peak.max(out.queued().unwrap());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let left = out.queued().unwrap();
    eprintln!("peak queued frames {peak}, queued at the end {left}");
    assert!(peak > 0, "nothing reached the device buffer");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(out.queued().unwrap(), 0, "the device did not consume the frames");
}

/// Muted, like the test above: the fixture's audio pushed at twice real time for 2 s must not pile up in the device.
#[test]
fn audio_fed_at_twice_real_time_stays_bounded_and_drops_late_packets() {
    use solclient::audio::{HIGH_QUEUE_MS, TARGET_QUEUE_MS};
    use std::time::{Duration, Instant};
    let Some(frames) = decoded() else { return };
    let mut out = match AudioOut::new(true) {
        Ok(o) => o,
        Err(e) => return eprintln!("skipped, no usable audio output here (nothing was written): {e}"),
    };
    assert_eq!(out.volume().unwrap(), (0.0, true), "not muted, writing nothing");
    let pcm: Vec<i16> = frames.concat();
    let (start, mut sent, mut max_ms) = (Instant::now(), 0u32, 0u32);
    while start.elapsed() < Duration::from_secs(2) {
        // Packet n of 5 ms is due at n * 2.5 ms; the OS sleep is coarse, so send whatever is due.
        while Duration::from_micros(2500) * sent <= start.elapsed() {
            out.write(pcm.chunks(480).cycle().nth(sent as usize).unwrap()).unwrap();
            sent += 1;
            max_ms = max_ms.max(out.queued().unwrap() * 1000 / 48_000);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let s = out.stats();
    eprintln!("sent {sent}, played {}, dropped {}, found empty {}, max queued {max_ms} ms (target {TARGET_QUEUE_MS}, high {HIGH_QUEUE_MS})", s.played, s.dropped, s.found_empty);
    assert_eq!(s.played + s.dropped, u64::from(sent));
    assert!(s.dropped > 0, "twice real time must be cut back");
    assert!(max_ms <= HIGH_QUEUE_MS + 10, "queue grew to {max_ms} ms");
}
