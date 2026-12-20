//! Opus multistream packets (RFC 6716 appendix B): the host sends the streams one after another, all but the last in
//! self-delimiting framing (the last frame's length is coded). `split` returns each stream as a normal Opus packet.
//! The bytes come from the network: every read is checked, the work is bounded by the input.

struct Cur<'a> {
    b: &'a [u8],
    i: usize,
}

type R<T> = Result<T, &'static str>;

impl<'a> Cur<'a> {
    fn byte(&mut self) -> R<u8> {
        let v = *self.b.get(self.i).ok_or("packet ends early")?;
        self.i += 1;
        Ok(v)
    }

    fn take(&mut self, n: usize) -> R<&'a [u8]> {
        let s = self.b.get(self.i..self.i.checked_add(n).ok_or("length overflow")?).ok_or("packet ends early")?;
        self.i += n;
        Ok(s)
    }

    /// A frame length: one byte below 252, else two (4 * second + first).
    fn len(&mut self) -> R<usize> {
        let a = self.byte()?;
        Ok(if a < 252 { a as usize } else { 4 * self.byte()? as usize + a as usize }) // at most 1275, the longest frame
    }
}

fn put_len(out: &mut Vec<u8>, n: usize) {
    if n < 252 {
        out.push(n as u8);
    } else {
        let a = 252 + n % 4;
        out.extend([a as u8, ((n - a) / 4) as u8]);
    }
}

/// One self-delimited packet to a normal one: the explicit length of the last frame is dropped (code 1 and CBR code 3 keep none at all).
fn unframe(c: &mut Cur) -> R<Vec<u8>> {
    let toc = c.byte()?;
    let mut out = vec![toc];
    match toc & 3 {
        0 => {
            let n = c.len()?;
            out.extend(c.take(n)?);
        }
        1 => {
            let n = c.len()?;
            out.extend(c.take(2 * n)?);
        }
        2 => {
            let (n1, n2) = (c.len()?, c.len()?);
            put_len(&mut out, n1);
            out.extend(c.take(n1 + n2)?);
        }
        _ => {
            let fc = c.byte()?;
            let (frames, vbr) = (fc as usize & 63, fc & 0x80 != 0);
            if frames == 0 || frames > 48 {
                return Err("bad frame count");
            }
            out.push(fc);
            let mut pad = 0;
            if fc & 0x40 != 0 {
                loop {
                    let p = c.byte()?;
                    out.push(p);
                    pad += if p == 255 { 254 } else { p as usize };
                    if p != 255 {
                        break;
                    }
                }
            }
            let mut total = 0;
            if vbr {
                for _ in 1..frames {
                    let n = c.len()?;
                    put_len(&mut out, n);
                    total += n;
                }
                total += c.len()?;
            } else {
                total = frames * c.len()?;
            }
            out.extend(c.take(total)?);
            out.extend(c.take(pad)?);
        }
    }
    Ok(out)
}

/// The `streams` packets inside one multistream packet, each as a normal Opus packet. Err for anything malformed.
pub fn split(packet: &[u8], streams: usize) -> R<Vec<Vec<u8>>> {
    if streams == 0 {
        return Err("no streams");
    }
    let mut c = Cur { b: packet, i: 0 };
    let mut out = Vec::with_capacity(streams);
    for _ in 1..streams {
        out.push(unframe(&mut c)?);
    }
    let last = &packet[c.i..];
    if last.is_empty() {
        return Err("the last stream is missing");
    }
    out.push(last.to_vec());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (normal packet, the same in self-delimiting framing) for every TOC code, each with a different frame content.
    fn cases() -> Vec<(Vec<u8>, Vec<u8>)> {
        let f = |n: usize, v: u8| vec![v; n];
        let cat = |p: &[&[u8]]| p.concat();
        let big = f(300, 9); // a 2-byte length: 300 = 4 * 12 + 252
        vec![
            // code 0
            (cat(&[&[0x78], &f(5, 1)]), cat(&[&[0x78, 5], &f(5, 1)])),
            (cat(&[&[0x78], &big]), cat(&[&[0x78, 252, 12], &big])),
            (vec![0x78], vec![0x78, 0]),
            // code 1: two equal frames
            (cat(&[&[0x79], &f(8, 2)]), cat(&[&[0x79, 4], &f(8, 2)])),
            // code 2: N1, frame 1, frame 2 (the rest)
            (cat(&[&[0x7A, 3], &f(3, 3), &f(7, 4)]), cat(&[&[0x7A, 3, 7], &f(3, 3), &f(7, 4)])),
            (cat(&[&[0x7A, 253, 12], &f(301, 3), &f(2, 4)]), cat(&[&[0x7A, 253, 12, 2], &f(301, 3), &f(2, 4)])),
            // code 3 CBR, 3 frames, no padding
            (cat(&[&[0x7B, 3], &f(6, 5)]), cat(&[&[0x7B, 3, 2], &f(6, 5)])),
            // code 3 VBR, 3 frames
            (cat(&[&[0x7B, 0x83, 1, 2], &f(1, 6), &f(2, 7), &f(4, 8)]), cat(&[&[0x7B, 0x83, 1, 2, 4], &f(1, 6), &f(2, 7), &f(4, 8)])),
            // code 3 VBR, 1 frame
            (cat(&[&[0x7B, 0x81], &f(4, 6)]), cat(&[&[0x7B, 0x81, 4], &f(4, 6)])),
            // code 3 CBR, 2 frames, padding of 3 bytes
            (cat(&[&[0x7B, 0x42, 3], &f(4, 1), &[0, 0, 0]]), cat(&[&[0x7B, 0x42, 3, 2], &f(4, 1), &[0, 0, 0]])),
            // code 3 VBR with padding 254 + 2 = 256 bytes (a 255 byte continues)
            (cat(&[&[0x7B, 0xC2, 255, 2, 3], &f(3, 1), &f(2, 2), &f(256, 0)]), cat(&[&[0x7B, 0xC2, 255, 2, 3, 2], &f(3, 1), &f(2, 2), &f(256, 0)])),
        ]
    }

    #[test]
    fn lengths_round_trip() {
        for n in 0..=1275 {
            let mut v = Vec::new();
            put_len(&mut v, n);
            assert_eq!(Cur { b: &v, i: 0 }.len(), Ok(n), "{n}");
        }
    }

    #[test]
    fn every_toc_code_is_reframed() {
        for (normal, delimited) in cases() {
            let tail = [0x7C, 1, 2, 3]; // the last stream: taken as is
            let got = split(&[delimited.clone(), tail.to_vec()].concat(), 2).unwrap();
            assert_eq!(got, vec![normal, tail.to_vec()]);
            assert_eq!(split(&delimited, 1).unwrap(), vec![delimited], "one stream is the packet itself");
        }
    }

    #[test]
    fn two_to_eight_streams_in_any_mix_of_codes() {
        let c = cases();
        for n in 2..=8 {
            let parts: Vec<_> = (0..n - 1).map(|i| &c[(i * 3) % c.len()]).collect();
            let last = vec![0x7C, 0xAA, 0xBB];
            let packet = [parts.iter().flat_map(|p| p.1.clone()).collect::<Vec<_>>(), last.clone()].concat();
            let got = split(&packet, n).unwrap();
            let want: Vec<_> = parts.iter().map(|p| p.0.clone()).chain([last]).collect();
            assert_eq!(got, want, "{n} streams");
        }
    }

    #[test]
    fn truncation_inside_a_delimited_stream_is_refused() {
        let c = cases();
        let head: Vec<u8> = c.iter().flat_map(|p| p.1.clone()).collect();
        let packet = [head.clone(), vec![0x7C, 1]].concat();
        assert_eq!(split(&packet, c.len() + 1).unwrap().len(), c.len() + 1);
        for cut in 0..=head.len() {
            assert!(split(&packet[..cut], c.len() + 1).is_err(), "cut at {cut}");
        }
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        assert!(split(&[], 1).is_err());
        assert!(split(&[0x78, 0], 0).is_err());
        assert!(split(&[0x78, 5, 1, 2], 2).is_err(), "length past the end");
        assert!(split(&[0x78, 252, 255, 1], 2).is_err(), "length 1272 + ... past the end");
        assert!(split(&[0x7B, 0], 2).is_err(), "no frames in code 3");
        assert!(split(&[0x7B, 49, 1, 0], 2).is_err(), "49 frames");
        assert!(split(&[0x7B, 0x41, 255, 255], 2).is_err(), "padding length runs off the end");
        assert!(split(&[0x7B, 0x41, 200, 0, 9], 2).is_err(), "padding past the end");
        assert!(split(&[0x7B, 0x02, 0xFF, 0xFF], 2).is_err());
        assert!(split(&[0x78, 0], 2).is_err(), "the last stream is empty");
    }

    #[test]
    fn noise_never_panics() {
        let mut x = 0x1234_5678u32;
        for _ in 0..20_000 {
            let n = x as usize % 40;
            let v: Vec<u8> = (0..n)
                .map(|_| {
                    x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (x >> 24) as u8
                })
                .collect();
            let _ = split(&v, 1 + v.len() % 8);
        }
    }
}
