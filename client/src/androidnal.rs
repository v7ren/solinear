//! Annex B frames for MediaCodec, without Android in it: the leading parameter sets (H.264 SPS and PPS, HEVC VPS, SPS and PPS) and whether the frame is a key frame.
//! Many phone decoders want the parameter sets as a separate codec-config buffer before the first key frame, not only inside it.

/// What `split` found: `params` is every parameter-set NAL unit of the frame, start codes kept, in order (empty if none); `key` is whether it holds an IDR (H.264 type 5)
/// or an IRAP slice (HEVC types 16 to 21).
#[derive(Debug, PartialEq, Eq)]
pub struct Split {
    pub params: Vec<u8>,
    pub key: bool,
}

/// (start of the start code, start of the NAL header) for each NAL unit; a 4-byte start code (00 00 00 01) counts whole.
fn nals(d: &[u8]) -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    let mut i = 0;
    while i + 3 <= d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            v.push((if i > 0 && d[i - 1] == 0 { i - 1 } else { i }, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    v
}

pub fn split(d: &[u8], hevc: bool) -> Split {
    let list = nals(d);
    let mut out = Split { params: Vec::new(), key: false };
    for (n, &(from, head)) in list.iter().enumerate() {
        let Some(&b) = d.get(head) else { continue };
        let end = list.get(n + 1).map_or(d.len(), |&(next, _)| next);
        let (is_param, is_key) = if hevc {
            let t = (b >> 1) & 0x3F;
            ((32..=34).contains(&t), (16..=21).contains(&t))
        } else {
            let t = b & 0x1F;
            (t == 7 || t == 8, t == 5)
        };
        if is_param {
            out.params.extend_from_slice(&d[from..end]);
        }
        out.key |= is_key;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h264_with_three_and_four_byte_start_codes() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9, 9];
        let s = split(&d, false);
        assert_eq!(s.params, [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3]);
        assert!(s.key);
        let p = split(&[0, 0, 1, 0x41, 5, 5], false);
        assert_eq!((p.params.len(), p.key), (0, false), "a P frame has neither");
    }

    #[test]
    fn hevc_vps_sps_pps_and_irap() {
        // NAL header byte = type << 1
        let d = [0, 0, 0, 1, 32 << 1, 1, 0, 0, 0, 1, 33 << 1, 1, 0, 0, 1, 34 << 1, 1, 0, 0, 0, 1, 39 << 1, 1, 0, 0, 1, 19 << 1, 1, 7];
        let s = split(&d, true);
        assert_eq!(s.params, [0, 0, 0, 1, 64, 1, 0, 0, 0, 1, 66, 1, 0, 0, 1, 68, 1]);
        assert!(s.key);
        assert!(!split(&[0, 0, 1, 1 << 1, 1, 5], true).key, "TRAIL_R is not a key frame");
    }

    #[test]
    fn the_committed_fixtures() {
        let h264 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/testsrc2.h264")).unwrap();
        let s = split(&h264, false);
        assert!(s.key && s.params.starts_with(&[0, 0, 0, 1, 0x67]) && s.params.windows(5).any(|w| w == [0, 0, 0, 1, 0x68]));
        for f in ["testsrc2-main8.h265", "testsrc2-main10.h265"] {
            let h = std::fs::read(format!("{}/tests/fixtures/{f}", env!("CARGO_MANIFEST_DIR"))).unwrap();
            let s = split(&h, true);
            assert!(s.key && !s.params.is_empty(), "{f}");
            assert!(nals(&s.params).len() >= 3, "{f}: VPS, SPS and PPS");
        }
    }
}
