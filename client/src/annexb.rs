//! Annex B access units to what VideoToolbox wants: the parameter sets on their own and the rest as 4-byte length prefixed NAL units. Pure.
use crate::video::Codec;

/// The NAL units of `data` (start codes of 3 or 4 bytes), without start codes and without the zero bytes before the next one.
pub fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new(); // (index of the start code's 00 00 01, index after it)
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &(_, begin)) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(data.len(), |s| s.0);
        while end > begin && data[end - 1] == 0 {
            end -= 1; // the leading zero of a 4-byte start code, or trailing_zero_8bits
        }
        if end > begin {
            out.push(&data[begin..end]);
        }
    }
    out
}

fn kind(codec: Codec, nal: &[u8]) -> u8 {
    match codec {
        Codec::H264 => nal[0] & 0x1F,
        Codec::Hevc => nal[0] >> 1 & 0x3F,
        // AV1 is not Annex B; no caller asks for it here, and 0 matches no parameter set.
        Codec::Av1 => 0,
    }
}

/// One access unit, split. A parameter set is None when the unit carries none.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Split {
    pub vps: Option<Vec<u8>>,
    pub sps: Option<Vec<u8>>,
    pub pps: Option<Vec<u8>>,
    /// The other NAL units (slices, SEI), each behind its 4-byte big-endian length; access unit delimiters are dropped.
    pub sample: Vec<u8>,
}

impl Split {
    /// The parameter sets, when the unit carries all the codec needs (H.264: SPS and PPS; HEVC: VPS too).
    pub fn sets(&self, codec: Codec) -> Option<Sets> {
        match (&self.vps, &self.sps, &self.pps, codec) {
            (_, Some(sps), Some(pps), Codec::H264) => Some(Sets { vps: None, sps: sps.clone(), pps: pps.clone() }),
            (Some(vps), Some(sps), Some(pps), Codec::Hevc) => Some(Sets { vps: Some(vps.clone()), sps: sps.clone(), pps: pps.clone() }),
            _ => None,
        }
    }
}

/// What a decode session was made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sets {
    pub vps: Option<Vec<u8>>,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// New (or first) parameter sets: make the format description and the session again, then submit the sample if there is one.
    Rebuild(Sets),
    /// No parameter sets seen yet: nothing can be decoded, the frame is skipped.
    NeedSets,
    /// Nothing to decode in this unit.
    Empty,
    Submit,
}

/// What to do with a unit, given the sets the running session was made from.
pub fn plan(codec: Codec, current: Option<&Sets>, s: &Split) -> Step {
    match s.sets(codec) {
        Some(n) if current != Some(&n) => Step::Rebuild(n),
        _ if current.is_none() => Step::NeedSets,
        _ if s.sample.is_empty() => Step::Empty,
        _ => Step::Submit,
    }
}

pub fn split(codec: Codec, au: &[u8]) -> Split {
    let mut s = Split::default();
    for nal in nal_units(au) {
        let (vps, sps, pps, aud) = match codec {
            Codec::H264 => (u8::MAX, 7, 8, 9),
            Codec::Hevc => (32, 33, 34, 35),
            Codec::Av1 => (u8::MAX, u8::MAX, u8::MAX, u8::MAX),
        };
        match kind(codec, nal) {
            k if k == vps => s.vps = Some(nal.to_vec()),
            k if k == sps => s.sps = Some(nal.to_vec()),
            k if k == pps => s.pps = Some(nal.to_vec()),
            k if k == aud => {}
            _ => {
                s.sample.extend((nal.len() as u32).to_be_bytes());
                s.sample.extend(nal);
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_and_four_byte_start_codes_and_trailing_zeros() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 0, 1, 0x65, 4, 0];
        assert_eq!(nal_units(&d), vec![&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 4]]);
        assert!(nal_units(&[1, 2, 3]).is_empty() && nal_units(&[]).is_empty());
    }

    #[test]
    fn h264_sets_come_out_and_slices_get_length_prefixes() {
        let d = [0, 0, 0, 1, 0x09, 0xF0, 0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 9, 9, 9];
        let s = split(Codec::H264, &d);
        assert_eq!((s.sps.as_deref(), s.pps.as_deref(), s.vps), (Some(&[0x67, 1, 2][..]), Some(&[0x68, 3][..]), None));
        assert_eq!(s.sample, [0, 0, 0, 4, 0x65, 9, 9, 9]);
    }

    #[test]
    fn hevc_types_come_from_bits_6_to_1() {
        // VPS 32 = 0x40, SPS 33 = 0x42, PPS 34 = 0x44, IDR_W_RADL 19 = 0x26, AUD 35 = 0x46
        let d = [0, 0, 0, 1, 0x46, 1, 0x10, 0, 0, 0, 1, 0x40, 1, 7, 0, 0, 0, 1, 0x42, 1, 8, 0, 0, 0, 1, 0x44, 1, 9, 0, 0, 1, 0x26, 1, 5, 5];
        let s = split(Codec::Hevc, &d);
        assert_eq!((s.vps.as_deref(), s.sps.as_deref(), s.pps.as_deref()), (Some(&[0x40, 1, 7][..]), Some(&[0x42, 1, 8][..]), Some(&[0x44, 1, 9][..])));
        assert_eq!(s.sample, [0, 0, 0, 4, 0x26, 1, 5, 5]);
    }

    #[test]
    fn the_session_is_rebuilt_only_for_changed_sets() {
        let with = |sps: u8| split(Codec::H264, &[0, 0, 1, 0x67, sps, 0, 0, 1, 0x68, 1, 0, 0, 1, 0x65, 9]);
        let (a, b, bare) = (with(1), with(2), split(Codec::H264, &[0, 0, 1, 0x41, 9]));
        let sets = a.sets(Codec::H264).unwrap();
        assert!(matches!(plan(Codec::H264, None, &a), Step::Rebuild(_)));
        assert_eq!(plan(Codec::H264, None, &bare), Step::NeedSets);
        assert_eq!(plan(Codec::H264, Some(&sets), &a), Step::Submit);
        assert_eq!(plan(Codec::H264, Some(&sets), &bare), Step::Submit);
        assert!(matches!(plan(Codec::H264, Some(&sets), &b), Step::Rebuild(_)));
        assert_eq!(plan(Codec::H264, Some(&sets), &split(Codec::H264, &[0, 0, 1, 0x09, 0xF0])), Step::Empty);
        let only_sps = split(Codec::Hevc, &[0, 0, 1, 0x42, 1, 8]);
        assert_eq!(only_sps.sets(Codec::Hevc), None, "HEVC needs the VPS too");
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// The prefixes of `sample` walk it exactly, and what they frame is what `nal_units` found.
    fn prefixed_back(sample: &[u8]) -> Vec<&[u8]> {
        let (mut i, mut v) = (0, Vec::new());
        while i < sample.len() {
            let n = u32::from_be_bytes(sample[i..i + 4].try_into().unwrap()) as usize;
            v.push(&sample[i + 4..i + 4 + n]);
            i += 4 + n;
        }
        assert_eq!(i, sample.len());
        v
    }

    #[test]
    fn the_committed_streams_split_cleanly() {
        for (name, codec) in [("testsrc2.h264", Codec::H264), ("testsrc2-main8.h265", Codec::Hevc), ("testsrc2-main10.h265", Codec::Hevc)] {
            let data = fixture(name);
            let s = split(codec, &data);
            assert!(s.sps.is_some() && s.pps.is_some(), "{name}");
            assert_eq!(s.vps.is_some(), codec == Codec::Hevc, "{name}");
            let kept = prefixed_back(&s.sample);
            assert!(kept.len() > 1, "{name}");
            let all = nal_units(&data);
            let sets = all.iter().filter(|n| matches!((codec, kind(codec, n)), (Codec::H264, 7..=9) | (Codec::Hevc, 32..=35))).count();
            assert_eq!(kept.len() + sets, all.len(), "{name}");
        }
    }
}
