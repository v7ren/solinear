//! AV1 OBU headers (AV1 bitstream specification, section 5.3 and 4.10.5): just enough to find the OBUs of a frame.
use std::ops::Range;

pub const SEQUENCE_HEADER: u8 = 1;
pub const TEMPORAL_DELIMITER: u8 = 2;

/// The OBUs of `data` as (obu_type, byte range of the whole OBU). Stops at the first one that is cut off, has a forbidden bit or a
/// bad size: what came before it is still returned. An OBU without a size field runs to the end of `data`.
pub fn obus(data: &[u8]) -> Vec<(u8, Range<usize>)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let h = data[at];
        let header = 1 + usize::from(h & 4 != 0); // extension byte
        if h & 0x80 != 0 || at + header > data.len() {
            break;
        }
        let end = if h & 2 != 0 {
            let Some((size, n)) = leb128(&data[at + header..]) else { break };
            match (at + header + n).checked_add(size as usize).filter(|&e| e <= data.len()) {
                Some(e) => e,
                None => break,
            }
        } else {
            data.len()
        };
        out.push(((h >> 3) & 15, at..end));
        at = end;
    }
    out
}

/// leb128 (at most 8 bytes, value below 2^32 as the specification has it): the value and the bytes it took.
fn leb128(b: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for (i, &x) in b.iter().take(8).enumerate() {
        v |= u64::from(x & 0x7f) << (7 * i);
        if x & 0x80 == 0 {
            return (v <= u64::from(u32::MAX)).then_some((v, i + 1));
        }
    }
    None
}

/// A key frame starts with a sequence header OBU (the decoder needs it to start).
pub fn is_key_start(data: &[u8]) -> bool {
    obus(data).iter().any(|(t, _)| *t == SEQUENCE_HEADER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_obu_types_and_sizes() {
        // temporal delimiter (size 0), sequence header (size 2), frame (type 6, size 3)
        let d = [0x12, 0x00, 0x0a, 0x02, 0xaa, 0xbb, 0x32, 0x03, 1, 2, 3];
        assert_eq!(obus(&d), vec![(2, 0..2), (1, 2..6), (6, 6..11)]);
        assert!(is_key_start(&d));
        assert!(!is_key_start(&d[6..]));
    }

    #[test]
    fn extension_byte_and_multi_byte_sizes() {
        // type 6 with extension, size 130 as leb128 0x82 0x01
        let mut d = vec![0x36, 0x20, 0x82, 0x01];
        d.extend([7u8; 130]);
        assert_eq!(obus(&d), vec![(6, 0..134)]);
        // a seven-bit-clean 2-byte size of 128 followed by a sequence header
        let mut e = vec![0x32, 0x80, 0x01];
        e.extend([0u8; 128]);
        e.extend([0x0a, 0x00]);
        assert_eq!(obus(&e), vec![(6, 0..131), (1, 131..133)]);
    }

    #[test]
    fn no_size_field_runs_to_the_end() {
        assert_eq!(obus(&[0x08, 9, 9, 9]), vec![(1, 0..4)]);
    }

    #[test]
    fn truncated_or_bad_input_never_panics() {
        assert!(obus(&[]).is_empty());
        assert!(obus(&[0x0a]).is_empty(), "size field missing");
        assert!(obus(&[0x0a, 0x05, 1]).is_empty(), "payload cut short");
        assert!(obus(&[0x0e]).is_empty(), "extension byte missing");
        assert!(obus(&[0x0a, 0x80]).is_empty(), "leb128 cut short");
        assert!(obus(&[0x0a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]).is_empty(), "leb128 too long");
        assert!(obus(&[0x8a, 0x00]).is_empty(), "forbidden bit");
        assert!(obus(&[0x0a, 0xff, 0xff, 0xff, 0xff, 0x0f]).is_empty(), "size beyond the data");
        assert_eq!(obus(&[0x12, 0x00, 0x0a, 0x05]), vec![(2, 0..2)], "what came before the cut is kept");
        assert!(!is_key_start(&[0x12, 0x00, 0x0a]));
        for n in 0..16 {
            let _ = obus(&[0xff; 16][..n]);
        }
    }
}
