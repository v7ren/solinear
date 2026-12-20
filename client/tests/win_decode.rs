#![cfg(windows)]
mod common;
use common::*;
use solclient::video::{Codec, Depacketizer, Event};
use solclient::win::decode::Decoder;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_FORMAT_P010};

/// The synthetic 320x180 test-pattern clip (an IDR and seven P frames, as our packetizer sends it) through the hardware
/// decoder; the colours of the test pattern must come out at a few known pixels. Machines without a D3D11
/// hardware device or decoder (CI) print why and pass.
#[test]
fn clip_frames_decode_to_nv12_textures() {
    let mut d = Depacketizer::new(1392);
    let frames: Vec<_> = read_video(&video_fixtures()).iter().flat_map(|p| d.push(p)).filter_map(|e| if let Event::Frame(f) = e { Some(f) } else { None }).collect();
    assert_eq!(frames.len(), 8);
    let mut dec = match Decoder::new(Codec::H264, 320, 180) {
        Ok(d) => d,
        Err(e) if std::env::var_os("SOLCLIENT_REQUIRE_HW").is_none() => return eprintln!("skipped, no hardware decode here: {e}"),
        Err(e) => panic!("SOLCLIENT_REQUIRE_HW is set but hardware decode failed: {e}"),
    };
    let pics: Vec<_> = frames.iter().flat_map(|f| dec.decode(&f.data).unwrap()).collect();
    assert!(!pics.is_empty(), "no picture came out");
    let p = &pics[0];
    let mut desc = Default::default();
    unsafe { p.texture.GetDesc(&mut desc) };
    eprintln!("path: hardware (D3D11 texture {}x{}, format {:?}, slice {}), visible {}x{}, {} pictures", desc.Width, desc.Height, desc.Format, p.index, p.width, p.height, pics.len());
    assert_eq!((p.width, p.height), (320, 180));
    assert_eq!((desc.Format, p.bit_depth), (DXGI_FORMAT_NV12, 8), "an 8-bit decoder is unchanged: NV12");
    assert!(desc.Width >= 320 && desc.Height >= 180);
    assert_eq!(pics.len(), 8, "one picture per frame");
    // Pixel values of the IDR frame as ffmpeg decodes the clip: (x, y, Y, U, V); the decoders agree within a few levels.
    let (y_plane, uv_plane, pitch) = read_nv12(&dec.device, p, desc.Height as usize);
    for (x, y, yy, u, v) in [(8, 8, 39, 116, 151), (40, 100, 81, 90, 240), (100, 40, 145, 51, 47), (280, 20, 170, 166, 16)] {
        let got = [y_plane[y * pitch + x], uv_plane[(y / 2) * pitch + x / 2 * 2], uv_plane[(y / 2) * pitch + x / 2 * 2 + 1]];
        for (g, w) in got.iter().zip([yy, u, v]) {
            assert!(g.abs_diff(w) <= 8, "pixel ({x},{y}): Y U V {got:?}, expected about {:?}", [yy, u, v]);
        }
    }
}

/// The HEVC Annex B stream split into access units: a new one starts at a VCL NAL whose first_slice_segment_in_pic_flag is set, or at a
/// parameter set / prefix SEI that follows a VCL NAL.
fn access_units(bs: &[u8]) -> Vec<Vec<u8>> {
    let starts: Vec<usize> = (0..bs.len().saturating_sub(3)).filter(|&i| bs[i..i + 3] == [0, 0, 1]).collect();
    let mut units: Vec<Vec<u8>> = Vec::new();
    let mut last_vcl = false;
    for (k, &s) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map_or(bs.len(), |&n| n - usize::from(bs[n - 1] == 0)); // the next start code may be 4 bytes long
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

/// The synthetic 320x180 HEVC Main10 clip (an IDR and seven P frames, ffmpeg libx265, see fixtures/README.md) through the HEVC Main10 decoder:
/// P010 textures of the right size, bit depth 10, and known flat regions of the test pattern at their 10-bit values (as ffmpeg decodes the clip;
/// HEVC decoding is exact: the tolerance of 8, two 8-bit levels, only keeps a hardware decoder's odd rounding from failing it). Machines without a
/// D3D11 hardware device or a Main10 decoder print why and PASS WITHOUT TESTING anything: they prove something only where the decoder exists, so run them with
/// SOLCLIENT_REQUIRE_HW=1, which turns that skip into a failure.
#[test]
fn main10_clip_decodes_to_p010_textures() {
    let units = access_units(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/testsrc2-main10.h265")).unwrap());
    assert_eq!(units.len(), 8, "the clip is an IDR and seven P frames");
    let mut dec = match Decoder::new_with(Codec::Hevc, 320, 180, true) {
        Ok(d) => d,
        Err(e) if std::env::var_os("SOLCLIENT_REQUIRE_HW").is_none() => return eprintln!("skipped, no HEVC Main10 hardware decode here: {e}"),
        Err(e) => panic!("SOLCLIENT_REQUIRE_HW is set but Main10 decode failed: {e}"),
    };
    let pics: Vec<_> = units.iter().flat_map(|f| dec.decode(f).unwrap()).collect();
    assert_eq!(pics.len(), 8, "one picture per access unit");
    let p = &pics[0];
    let mut desc = Default::default();
    unsafe { p.texture.GetDesc(&mut desc) };
    eprintln!("path: Main10 (D3D11 texture {}x{}, format {:?}, slice {}), visible {}x{}, colour {:?}", desc.Width, desc.Height, desc.Format, p.index, p.width, p.height, p.colour);
    assert_eq!((desc.Format, p.bit_depth), (DXGI_FORMAT_P010, 10));
    assert_eq!((p.width, p.height), (320, 180));
    // The clip's VUI says BT.2020, the 10-bit transfer function (MF 13), limited range (MF 2). This decoder leaves the matrix at "not stated" (0), so it is not asserted.
    assert_eq!((p.colour.primaries, p.colour.transfer, p.colour.range), (9, 13, 2), "{:?}", p.colour);
    let (y_plane, uv_plane, pitch) = read_nv12(&dec.device, p, desc.Height as usize);
    let sample = |plane: &[u8], i: usize| u16::from_le_bytes([plane[i], plane[i + 1]]) >> 6; // 10 bits in the high end of 16
    // (x, y, Y, U, V) read from ffmpeg's yuv420p10le decode of the IDR frame; each sits in a flat region of the pattern.
    for (x, y, yy, u, v) in [(168, 8, 165, 958, 441), (8, 72, 324, 357, 959), (72, 72, 580, 218, 136), (120, 8, 842, 67, 585), (280, 112, 679, 667, 68)] {
        let got = [sample(&y_plane, y * pitch + 2 * x), sample(&uv_plane, (y / 2) * pitch + (x / 2) * 4), sample(&uv_plane, (y / 2) * pitch + (x / 2) * 4 + 2)];
        for (g, w) in got.iter().zip([yy, u, v]) {
            assert!(g.abs_diff(w) <= 8, "pixel ({x},{y}): Y U V {got:?}, expected about {:?}", [yy, u, v]);
        }
    }
    // The 8-bit decoders refuse the 10-bit setup for H.264 outright.
    assert!(Decoder::new_with(Codec::H264, 320, 180, true).err().unwrap().to_string().contains("needs HEVC"));
}

/// The synthetic 320x180 AV1 clip (libaom, see fixtures/README.md; a keyframe and seven inter frames, each temporal unit starting with a
/// temporal delimiter OBU) through the Media Foundation AV1 decoder: NV12 textures, the test pattern's colours at four pixels (as ffmpeg decodes
/// the clip). Machines without a D3D11 hardware device or the AV1 Video Extension print why and PASS WITHOUT TESTING; SOLCLIENT_REQUIRE_HW=1 makes that a failure.
#[test]
fn av1_clip_decodes_to_nv12_textures() {
    let bs = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/testsrc2.obu")).unwrap();
    let starts: Vec<usize> = solclient::av1::obus(&bs).into_iter().filter(|(t, _)| *t == solclient::av1::TEMPORAL_DELIMITER).map(|(_, r)| r.start).collect();
    let units: Vec<&[u8]> = starts.iter().zip(starts.iter().skip(1).chain([&bs.len()])).map(|(&a, &b)| &bs[a..b]).collect();
    assert_eq!(units.len(), 8, "the clip is a keyframe and seven inter frames");
    assert!(solclient::av1::is_key_start(units[0]) && !solclient::av1::is_key_start(units[1]));
    let mut dec = match Decoder::new(Codec::Av1, 320, 180) {
        Ok(d) => d,
        Err(e) if std::env::var_os("SOLCLIENT_REQUIRE_HW").is_none() => return eprintln!("skipped, no AV1 hardware decode here: {e}"),
        Err(e) => panic!("SOLCLIENT_REQUIRE_HW is set but AV1 decode failed: {e}"),
    };
    let pics: Vec<_> = units.iter().flat_map(|f| dec.decode(f).unwrap()).collect();
    let p = &pics[0];
    let mut desc = Default::default();
    unsafe { p.texture.GetDesc(&mut desc) };
    eprintln!("path: AV1 (D3D11 texture {}x{}, format {:?}, slice {}), visible {}x{}, {} pictures", desc.Width, desc.Height, desc.Format, p.index, p.width, p.height, pics.len());
    assert_eq!((p.width, p.height), (320, 180));
    assert_eq!((desc.Format, p.bit_depth), (DXGI_FORMAT_NV12, 8));
    assert_eq!(pics.len(), 8, "one picture per temporal unit");
    let (y_plane, uv_plane, pitch) = read_nv12(&dec.device, p, desc.Height as usize);
    for (x, y, yy, u, v) in [(8, 8, 37, 117, 153), (40, 100, 81, 90, 240), (100, 40, 154, 49, 48), (280, 20, 170, 166, 16)] {
        let got = [y_plane[y * pitch + x], uv_plane[(y / 2) * pitch + x / 2 * 2], uv_plane[(y / 2) * pitch + x / 2 * 2 + 1]];
        for (g, w) in got.iter().zip([yy, u, v]) {
            assert!(g.abs_diff(w) <= 8, "pixel ({x},{y}): Y U V {got:?}, expected about {:?}", [yy, u, v]);
        }
    }
    // 10-bit stays HEVC only.
    assert!(Decoder::new_with(Codec::Av1, 320, 180, true).err().unwrap().to_string().contains("needs HEVC"));
}

/// Copies one decoded picture to a CPU-readable texture: (Y plane, interleaved UV plane, row pitch in bytes).
fn read_nv12(dev: &ID3D11Device, p: &solclient::win::decode::Picture, height: usize) -> (Vec<u8>, Vec<u8>, usize) {
    unsafe {
        let mut desc = Default::default();
        p.texture.GetDesc(&mut desc);
        desc.ArraySize = 1;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut staging = None;
        dev.CreateTexture2D(&desc, None, Some(&mut staging)).unwrap();
        let staging = staging.unwrap();
        let ctx = dev.GetImmediateContext().unwrap();
        ctx.CopySubresourceRegion(&staging, 0, 0, 0, 0, &p.texture, p.index, None);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
        let pitch = m.RowPitch as usize;
        let all = std::slice::from_raw_parts(m.pData as *const u8, pitch * height * 3 / 2).to_vec();
        ctx.Unmap(&staging, 0);
        (all[..pitch * height].to_vec(), all[pitch * height..].to_vec(), pitch)
    }
}

/// A Main10-configured decoder given an 8-bit HEVC stream (a host that did not give 10-bit after all): the pictures' bit depth must match their texture
/// format (this PC's decoder re-negotiates to NV12, depth 8; the test accepts either). Skips like the Main10 test without the hardware: see there.
#[test]
fn a_ten_bit_decoder_given_an_8bit_stream_reports_nv12_and_depth_8() {
    let units = access_units(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/testsrc2-main8.h265")).unwrap());
    assert_eq!(units.len(), 8);
    let mut dec = match Decoder::new_with(Codec::Hevc, 320, 180, true) {
        Ok(d) => d,
        Err(e) if std::env::var_os("SOLCLIENT_REQUIRE_HW").is_none() => return eprintln!("skipped, no HEVC Main10 hardware decode here: {e}"),
        Err(e) => panic!("SOLCLIENT_REQUIRE_HW is set but Main10 decode failed: {e}"),
    };
    let pics: Vec<_> = units.iter().flat_map(|f| dec.decode(f).unwrap()).collect();
    assert_eq!(pics.len(), 8);
    let mut desc = Default::default();
    unsafe { pics[0].texture.GetDesc(&mut desc) };
    // Which output the decoder settles on for an 8-bit stream is its own business (NV12 expected): the depth must match the format either way.
    let want = if desc.Format == DXGI_FORMAT_P010 { 10 } else { 8 };
    assert!(desc.Format == DXGI_FORMAT_NV12 || desc.Format == DXGI_FORMAT_P010, "{:?}", desc.Format);
    assert_eq!((pics[0].bit_depth, pics[0].width, pics[0].height), (want, 320, 180));
}
