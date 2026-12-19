//! macOS only, built and run in CI on a Mac: no screen, no host, no sound, no audio device. Checks what only a real Mac can: the hand-written struct layouts
//! of `mac::sys`, VideoToolbox and CoreMedia calls on the committed clips, the Opus AudioConverter on the recorded audio, the GameController class.
#![cfg(target_os = "macos")]
mod common;
use common::*;
use solclient::audio::AudioQueue;
use solclient::mac::decode::{Decoder, Picture};
use solclient::mac::opus::OpusDecoder;
use solclient::mac::sys::*;
use solclient::video::{Codec, Depacketizer, Event};
use std::mem::{align_of, size_of};

#[test]
fn struct_layouts_match_the_headers() {
    assert_eq!((size_of::<CMTime>(), align_of::<CMTime>()), (24, 4));
    assert_eq!((size_of::<CMSampleTimingInfo>(), align_of::<CMSampleTimingInfo>()), (72, 4));
    assert_eq!((size_of::<AudioStreamBasicDescription>(), align_of::<AudioStreamBasicDescription>()), (40, 8));
    assert_eq!((size_of::<AudioBuffer>(), size_of::<AudioBufferList>()), (16, 24));
    assert_eq!((size_of::<AudioStreamPacketDescription>(), align_of::<AudioStreamPacketDescription>()), (16, 8));
    assert_eq!(size_of::<AudioQueueBuffer>(), 56);
    assert_eq!(size_of::<VTDecompressionOutputCallbackRecord>(), 16);
}

fn h264_units() -> Vec<Vec<u8>> {
    let mut d = Depacketizer::new(1392);
    let frames: Vec<_> = read_video(&video_fixtures()).iter().flat_map(|p| d.push(p)).filter_map(|e| if let Event::Frame(f) = e { Some(f) } else { None }).collect();
    assert_eq!(frames.len(), 8);
    frames.into_iter().map(|f| f.data).collect()
}

/// The HEVC Annex B stream split into access units, as tests/win_decode.rs does.
fn hevc_units() -> Vec<Vec<u8>> {
    let bs = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/testsrc2-main8.h265")).unwrap();
    let starts: Vec<usize> = (0..bs.len().saturating_sub(3)).filter(|&i| bs[i..i + 3] == [0, 0, 1]).collect();
    let mut units: Vec<Vec<u8>> = Vec::new();
    let mut last_vcl = false;
    for (k, &s) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map_or(bs.len(), |&n| n - usize::from(bs[n - 1] == 0));
        let (ty, first_slice) = ((bs[s + 3] >> 1) & 0x3f, bs[s + 5] & 0x80 != 0);
        let vcl = ty < 32;
        if units.is_empty() || (vcl && first_slice && last_vcl) || (!vcl && last_vcl && matches!(ty, 32..=35 | 39)) {
            units.push(Vec::new());
        }
        units.last_mut().unwrap().extend_from_slice(&[0, 0, 0, 1]);
        units.last_mut().unwrap().extend_from_slice(&bs[s + 3..end]);
        last_vcl = vcl;
    }
    units
}

/// Hardware decode first; where that is not there (a CI virtual machine) it says so loudly and decodes without requiring hardware, which still proves the calls.
fn decode_all(codec: Codec, units: &[Vec<u8>]) -> Vec<Picture> {
    let attempt = |mut d: Decoder| -> solclient::Result<Vec<Picture>> {
        let mut pics = Vec::new();
        for u in units {
            pics.extend(d.decode(u)?);
        }
        Ok(pics)
    };
    match Decoder::new(codec, false).and_then(attempt) {
        Ok(p) => {
            eprintln!("path: HARDWARE decode, {codec:?}, {} pictures from {} units", p.len(), units.len());
            p
        }
        Err(e) => {
            eprintln!("***** SKIPPED THE HARDWARE PATH ({codec:?}): {e}; decoding again without requiring hardware *****");
            let p = attempt(Decoder::without_hardware(codec)).expect("software decode failed too");
            eprintln!("path: NOT hardware, {codec:?}, {} pictures from {} units", p.len(), units.len());
            p
        }
    }
}

#[test]
fn the_h264_clip_decodes_to_320x180_pictures() {
    let pics = decode_all(Codec::H264, &h264_units());
    assert!(!pics.is_empty(), "no picture came out");
    assert!(pics.iter().all(|p| (p.width, p.height, p.bit_depth) == (320, 180, 8)));
    assert!(pics.iter().all(|p| !p.surface().is_null()), "IOSurface backed");
}

#[test]
fn the_hevc_clip_decodes_to_320x180_pictures() {
    let pics = decode_all(Codec::Hevc, &hevc_units());
    assert!(!pics.is_empty(), "no picture came out");
    assert!(pics.iter().all(|p| (p.width, p.height) == (320, 180)));
    assert!(pics.iter().all(|p| !p.surface().is_null()), "IOSurface backed");
}

#[test]
fn format_description_block_buffer_and_sample_buffer_are_made() {
    let s = solclient::annexb::split(Codec::H264, &h264_units()[0]);
    let sets = s.sets(Codec::H264).expect("the IDR frame carries the sets");
    let (pointers, sizes) = ([sets.sps.as_ptr(), sets.pps.as_ptr()], [sets.sps.len(), sets.pps.len()]);
    unsafe {
        let mut format = std::ptr::null();
        assert_eq!(CMVideoFormatDescriptionCreateFromH264ParameterSets(std::ptr::null(), 2, pointers.as_ptr(), sizes.as_ptr(), 4, &mut format), 0);
        let mut block = std::ptr::null();
        assert_eq!(CMBlockBufferCreateWithMemoryBlock(std::ptr::null(), std::ptr::null_mut(), s.sample.len(), std::ptr::null(), std::ptr::null(), 0, s.sample.len(), kCMBlockBufferAssureMemoryNowFlag, &mut block), 0);
        assert_eq!(CMBlockBufferReplaceDataBytes(s.sample.as_ptr().cast(), block, 0, s.sample.len()), 0);
        let time = |value| CMTime { value, timescale: 60, flags: kCMTimeFlags_Valid, epoch: 0 };
        let timing = CMSampleTimingInfo { duration: time(1), presentationTimeStamp: time(0), decodeTimeStamp: CMTime { value: 0, timescale: 0, flags: 0, epoch: 0 } };
        let mut buffer = std::ptr::null();
        assert_eq!(CMSampleBufferCreateReady(std::ptr::null(), block, format, 1, 1, &timing, 1, &s.sample.len(), &mut buffer), 0);
        [buffer, block, format].iter().for_each(|o| CFRelease(*o));
    }
}

#[test]
fn the_recorded_opus_packets_decode_to_240_frames_each() {
    let dir = audio_fixtures();
    let crypt = read_audio_crypt(&dir);
    let mut q = AudioQueue::new(5, Some(crypt));
    let packets = audio_packets(&mut q, read_video(&dir));
    assert_eq!(packets.len(), 12);
    let mut d = OpusDecoder::new().expect("AudioConverterNew for Opus");
    let counts: Vec<usize> = packets.iter().map(|p| d.decode(&p.data).expect("decode").len()).collect();
    eprintln!("samples per packet: {counts:?}");
    // The first packet comes out short: the decoder trims its start-up samples (the first real run gave 240, then 480 each), as on Windows.
    assert!(counts[0] <= 480 && counts[1..].iter().all(|&n| n == 480), "240 frames of stereo per 5 ms packet after the first: {counts:?}");
}

#[test]
fn the_game_controller_class_is_found() {
    assert!(objc2::runtime::AnyClass::get(c"GCController").is_some());
}
