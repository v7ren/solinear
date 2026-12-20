//! A minimal Ogg Opus writer (RFC 3533 pages, RFC 7845 headers): stereo, 48 kHz, one audio packet per page.
use std::io::{Result, Write};

/// libopus's lookahead in its restricted low-delay mode (2.5 ms); a player drops this many samples at the start.
const PRE_SKIP: u16 = 120;
const BOS: u8 = 2;
const EOS: u8 = 4;

/// Ogg's CRC-32: polynomial 0x04C11DB7, not reflected, start value 0, no final xor.
const CRC: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut r = (i as u32) << 24;
        let mut b = 0;
        while b < 8 {
            r = if r & 0x8000_0000 != 0 { r << 1 ^ 0x04C1_1DB7 } else { r << 1 };
            b += 1;
        }
        t[i] = r;
        i += 1;
    }
    t
};

pub fn crc(data: &[u8]) -> u32 {
    data.iter().fold(0, |c, &b| c << 8 ^ CRC[(c >> 24) as usize ^ b as usize])
}

/// The OpusHead identification header: stereo, 48 kHz.
pub fn opus_head() -> Vec<u8> {
    opus_head_for(2)
}

/// `opus_head` for 1 or 2 channels (mapping family 0 allows no more).
pub fn opus_head_for(channels: u8) -> Vec<u8> {
    let mut head = b"OpusHead".to_vec();
    head.extend([1, channels]); // version, channels
    head.extend(PRE_SKIP.to_le_bytes());
    head.extend(48_000u32.to_le_bytes());
    head.extend([0, 0, 0]); // output gain, channel mapping family 0 (mono or stereo)
    head
}

pub struct OggOpus<W: Write> {
    w: W,
    serial: u32,
    page: u32,
    /// Samples (48 kHz) up to the end of the last packet given, gaps included.
    granule: u64,
    /// The newest packet and its granule position: held back until the next one shows it is not the last (EOS).
    held: Option<(Vec<u8>, u64)>,
}

impl<W: Write> OggOpus<W> {
    /// Writes the two header pages.
    pub fn new(w: W, serial: u32) -> Result<OggOpus<W>> {
        let mut o = OggOpus { w, serial, page: 0, granule: 0, held: None };
        o.page(BOS, 0, &opus_head())?;
        let mut tags = b"OpusTags".to_vec();
        tags.extend(9u32.to_le_bytes());
        tags.extend(b"solclient");
        tags.extend(0u32.to_le_bytes()); // no comments
        o.page(0, 0, &tags)?;
        Ok(o)
    }

    /// One Opus packet of `samples` samples per channel at 48 kHz (240 for 5 ms).
    pub fn packet(&mut self, data: &[u8], samples: u64) -> Result<()> {
        if let Some((d, g)) = self.held.take() {
            self.page(0, g, &d)?;
        }
        self.granule += samples;
        self.held = Some((data.to_vec(), self.granule));
        Ok(())
    }

    /// A gap of `samples`: nothing is written, the timeline just jumps, so a player, which plays the packets back to
    /// back, hears the packets after the gap early by that much. It does not conceal the gap.
    pub fn skip(&mut self, samples: u64) {
        self.granule += samples;
    }

    /// Writes the last page with the end-of-stream flag.
    pub fn finish(mut self) -> Result<W> {
        let (d, g) = self.held.take().unwrap_or((Vec::new(), self.granule));
        self.page(EOS, g, &d)?;
        Ok(self.w)
    }

    /// One page holding one packet (at most 255 segments, so 65 KB; Opus packets are far smaller).
    fn page(&mut self, flags: u8, granule: u64, packet: &[u8]) -> Result<()> {
        let mut lacing = vec![255u8; packet.len() / 255];
        if !packet.is_empty() || flags & EOS == 0 {
            lacing.push((packet.len() % 255) as u8); // a multiple of 255 ends in a 0 segment
        }
        let mut p = b"OggS".to_vec();
        p.extend([0, flags]);
        p.extend(granule.to_le_bytes());
        p.extend(self.serial.to_le_bytes());
        p.extend(self.page.to_le_bytes());
        p.extend([0; 4]); // CRC, filled in below
        p.push(u8::try_from(lacing.len()).map_err(|_| std::io::Error::other("packet too big for one page"))?);
        p.extend(lacing);
        p.extend(packet);
        let c = crc(&p);
        p[22..26].copy_from_slice(&c.to_le_bytes());
        self.page += 1;
        self.w.write_all(&p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Page<'a> {
        flags: u8,
        granule: u64,
        seq: u32,
        packet: &'a [u8],
    }

    /// Splits the bytes into pages, checking capture pattern, lacing and CRC of each.
    fn pages(mut b: &[u8]) -> Vec<Page<'_>> {
        let mut v = Vec::new();
        while !b.is_empty() {
            assert_eq!(&b[..4], b"OggS");
            let n = b[26] as usize;
            let len: usize = b[27..27 + n].iter().map(|&s| s as usize).sum();
            let (page, rest) = b.split_at(27 + n + len);
            let mut zeroed = page.to_vec();
            zeroed[22..26].fill(0);
            assert_eq!(crc(&zeroed).to_le_bytes(), page[22..26], "page {} CRC", v.len());
            v.push(Page { flags: page[5], granule: u64::from_le_bytes(page[6..14].try_into().unwrap()), seq: u32::from_le_bytes(page[18..22].try_into().unwrap()), packet: &page[27 + n..] });
            b = rest;
        }
        v
    }

    #[test]
    fn crc_of_a_known_tiny_page() {
        // An empty EOS page, serial 0, sequence 0, granule 0; the value is from a bit-by-bit calculation written apart from
        // the table one. ffmpeg's Ogg demuxer verifies the CRC of every page of our recordings and refuses a flipped bit.
        let mut p = b"OggS\0\x04".to_vec();
        p.extend([0; 20]);
        assert_eq!(p.len(), 26);
        p.push(0);
        assert_eq!(crc(&p), 0x5DE8_5C00);
        // A CRC with start value 0 and no final xor: appending it big-endian makes the whole CRC 0.
        let mut q = p.clone();
        q.extend(crc(&p).to_be_bytes());
        assert_eq!(crc(&q), 0);
    }

    #[test]
    fn headers_pages_granules_and_end_of_stream() {
        let mut o = OggOpus::new(Vec::new(), 7).unwrap();
        for i in 0..5u8 {
            if i == 3 {
                o.skip(240); // a lost packet
            }
            o.packet(&[i; 300], 240).unwrap(); // 300 bytes: lacing 255 + 45
        }
        let bytes = o.finish().unwrap();
        let p = pages(&bytes);
        assert_eq!(p.len(), 2 + 5);
        assert_eq!(p[0].flags, BOS);
        assert!(p[0].packet.starts_with(b"OpusHead\x01\x02"));
        assert_eq!(&p[0].packet[12..16], &48_000u32.to_le_bytes());
        assert!(p[1].packet.starts_with(b"OpusTags"));
        assert!(p.iter().enumerate().all(|(i, q)| q.seq == i as u32 && q.packet.len() == if i < 2 { q.packet.len() } else { 300 }));
        assert_eq!(p[2..].iter().map(|q| q.granule).collect::<Vec<_>>(), [240, 480, 720, 1200, 1440]);
        assert_eq!(p.iter().map(|q| q.flags).collect::<Vec<_>>(), [BOS, 0, 0, 0, 0, 0, EOS]);
        assert_eq!(p[2].packet, [0; 300]);
    }

    #[test]
    fn a_packet_that_is_a_multiple_of_255_gets_a_zero_segment_and_an_empty_stream_still_ends() {
        let mut o = OggOpus::new(Vec::new(), 1).unwrap();
        o.packet(&[9; 255], 240).unwrap();
        let bytes = o.finish().unwrap();
        let p = pages(&bytes);
        assert_eq!(p[2].packet.len(), 255);
        let page2 = bytes.len() - (27 + 2 + 255);
        assert_eq!(&bytes[page2 + 26..page2 + 29], &[2, 255, 0]);
        let empty = OggOpus::new(Vec::new(), 1).unwrap().finish().unwrap();
        let p = pages(&empty);
        assert_eq!((p.len(), p[2].flags), (3, EOS));
    }
}
