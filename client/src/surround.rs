//! Surround audio (SPEC audio 4 and 9): the channel layouts we ask for, the Opus multistream layout the host's DESCRIBE
//! advertises, and the placing of the decoded channels into the device's channel order.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Surround {
    #[default]
    Stereo,
    S51,
    S71,
}

impl Surround {
    pub fn parse(s: &str) -> Option<Surround> {
        match s {
            "stereo" => Some(Surround::Stereo),
            "5.1" => Some(Surround::S51),
            "7.1" => Some(Surround::S71),
            _ => None,
        }
    }

    pub fn from_channels(n: usize) -> Surround {
        match n {
            6 => Surround::S51,
            8 => Surround::S71,
            _ => Surround::Stereo,
        }
    }

    pub fn channels(self) -> usize {
        match self {
            Surround::Stereo => 2,
            Surround::S51 => 6,
            Surround::S71 => 8,
        }
    }

    /// Speaker mask: FL FR (FC LFE BL BR (SL SR)), the bits of WAVEFORMATEXTENSIBLE.dwChannelMask, which is also the order of the samples.
    pub fn mask(self) -> u32 {
        match self {
            Surround::Stereo => 0x3,
            Surround::S51 => 0x3F,
            Surround::S71 => 0x63F,
        }
    }

    /// The launch's `surroundAudioInfo`: mask in the high 16 bits, channel count in the low 16.
    pub fn info(self) -> u32 {
        self.mask() << 16 | self.channels() as u32
    }
}

/// How the host's Opus streams map to our channels: `streams` Opus streams, the first `coupled` of them stereo, the rest mono;
/// output channel i is decoded channel `mapping[i]` (decoded channels: the coupled streams' two each, then the mono ones).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub channels: usize,
    pub streams: usize,
    pub coupled: usize,
    pub mapping: Vec<u8>,
}

const PREFIX: &str = "a=fmtp:97 surround-params=";

impl Layout {
    pub fn stereo() -> Layout {
        Layout { channels: 2, streams: 1, coupled: 1, mapping: vec![0, 1] }
    }

    /// What the host advertises for normal quality (SPEC audio 4), for use before DESCRIBE has been read.
    pub fn default_for(s: Surround) -> Layout {
        let (streams, coupled) = match s {
            Surround::Stereo => return Layout::stereo(),
            Surround::S51 => (4, 2),
            Surround::S71 => (5, 3),
        };
        Layout { channels: s.channels(), streams, coupled, mapping: (0..s.channels() as u8).collect() }
    }

    /// SPEC audio 4: stereo is fixed; for 6 or 8 channels the first DESCRIBE line that starts with that channel digit (the normal-quality one).
    /// No line: the fixed 5.1 layout, and an error for 7.1.
    /// The counts come from the line. The mapping is the identity, not the line's digits: the host's normal-quality digits are rotated for the
    /// reference client's compensating swap (SPEC audio 4), and SPEC advises a client that only talks to Apollo to use the identity for every mode.
    pub fn from_describe(body: &str, want: Surround) -> Result<Layout, String> {
        let ch = want.channels();
        if ch == 2 {
            return Ok(Layout::stereo());
        }
        let digit = char::from_digit(ch as u32, 10).unwrap();
        let line = body.lines().filter_map(|l| l.trim().strip_prefix(PREFIX)).find(|v| v.starts_with(digit));
        let Some(v) = line else {
            // SPEC: a host that sends no 6-channel line gets the fixed 5.1 of the reference client; there is no such fallback for 8 channels.
            return if ch == 6 { Ok(Layout { channels: 6, streams: 4, coupled: 2, mapping: vec![0, 4, 1, 5, 2, 3] }) } else { Err("the host advertises no 7.1 layout".into()) };
        };
        let d: Vec<usize> = v.chars().map_while(|c| c.to_digit(10)).map(|d| d as usize).collect();
        let (streams, coupled) = (d.get(1).copied().unwrap_or(0), d.get(2).copied().unwrap_or(0));
        let mapping_ok = d.len() == 3 + ch && d[3..].iter().all(|&m| m < ch);
        if !mapping_ok || coupled > streams || streams + coupled != ch {
            return Err(format!("the host's surround layout {v:?} is not usable for {ch} channels"));
        }
        Ok(Layout { channels: ch, streams, coupled, mapping: (0..ch as u8).collect() })
    }

    /// Channels the Opus decoder of stream `i` makes.
    pub fn stream_channels(&self, i: usize) -> usize {
        if i < self.coupled {
            2
        } else {
            1
        }
    }

    /// Interleaves the decoded streams (each interleaved with its own 1 or 2 channels) into `channels` output channels in the device's order.
    /// Err when `parts` is not one per stream or the streams do not all have the same number of frames (nothing is cut to fit).
    pub fn mix(&self, parts: &[Vec<i16>]) -> Result<Vec<i16>, String> {
        if parts.len() != self.streams {
            return Err(format!("{} decoded streams for a layout of {}", parts.len(), self.streams));
        }
        let frames = parts[0].len() / self.stream_channels(0);
        if parts.iter().enumerate().any(|(i, p)| p.len() != frames * self.stream_channels(i)) {
            return Err(format!("the streams decoded to different lengths: {:?}", parts.iter().map(Vec::len).collect::<Vec<_>>()));
        }
        let mut out = Vec::with_capacity(frames * self.channels);
        for f in 0..frames {
            for &m in &self.mapping {
                let m = m as usize;
                out.push(if m < 2 * self.coupled { parts[m / 2][f * 2 + m % 2] } else { parts[m - self.coupled][f] });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_info_and_masks_follow_spec() {
        assert_eq!(Surround::Stereo.info(), 196_610);
        assert_eq!((Surround::S51.mask(), Surround::S51.channels(), Surround::S51.info()), (0x3F, 6, 0x3F_0006));
        assert_eq!((Surround::S71.mask(), Surround::S71.channels(), Surround::S71.info()), (0x63F, 8, 0x63F_0008));
        assert_eq!([Surround::parse("stereo"), Surround::parse("5.1"), Surround::parse("7.1"), Surround::parse("6")], [Some(Surround::Stereo), Some(Surround::S51), Some(Surround::S71), None]);
    }

    const DESCRIBE: &str = "a=fmtp:97 surround-params=21101\r\na=fmtp:97 surround-params=21101\r\na=fmtp:97 surround-params=642012453\r\na=fmtp:97 surround-params=660012345\r\na=fmtp:97 surround-params=85301245367\r\na=fmtp:97 surround-params=88001234567\r\n";

    #[test]
    fn the_normal_quality_line_of_the_wanted_channel_count_is_used() {
        assert_eq!(Layout::from_describe(DESCRIBE, Surround::Stereo).unwrap(), Layout::stereo());
        let l = Layout::from_describe(DESCRIBE, Surround::S51).unwrap();
        assert_eq!((l.channels, l.streams, l.coupled, l.mapping), (6, 4, 2, vec![0, 1, 2, 3, 4, 5]));
        let l = Layout::from_describe(DESCRIBE, Surround::S71).unwrap();
        assert_eq!((l.channels, l.streams, l.coupled, l.mapping), (8, 5, 3, vec![0, 1, 2, 3, 4, 5, 6, 7]));
    }

    #[test]
    fn no_line_is_the_fixed_51_and_an_error_for_71() {
        let l = Layout::from_describe("a=x:1\r\n", Surround::S51).unwrap();
        assert_eq!((l.streams, l.coupled, l.mapping), (4, 2, vec![0, 4, 1, 5, 2, 3]));
        assert!(Layout::from_describe("", Surround::S71).is_err());
    }

    #[test]
    fn a_bad_line_is_refused() {
        for bad in ["6420", "64201245", "642012456", "6620123456", "624012345", "6"] {
            let d = format!("{PREFIX}{bad}\r\n");
            assert!(Layout::from_describe(&d, Surround::S51).is_err(), "{bad}");
        }
    }

    #[test]
    fn channels_are_placed_by_the_mapping() {
        // 5.1: two stereo streams (decoded channels 0,1 and 2,3) and two mono (4 and 5), 2 frames.
        let parts = vec![vec![10, 11, 20, 21], vec![12, 13, 22, 23], vec![14, 24], vec![15, 25]];
        let l = Layout { channels: 6, streams: 4, coupled: 2, mapping: vec![0, 1, 2, 3, 4, 5] };
        assert_eq!(l.mix(&parts).unwrap(), vec![10, 11, 12, 13, 14, 15, 20, 21, 22, 23, 24, 25]);
        let l = Layout { mapping: vec![0, 4, 1, 5, 2, 3], ..l };
        assert_eq!(l.mix(&parts).unwrap(), vec![10, 14, 11, 15, 12, 13, 20, 24, 21, 25, 22, 23]);
        // Different lengths and a wrong stream count are errors, nothing is cut.
        assert!(l.mix(&[vec![1, 2], vec![3, 4, 5, 6], vec![7, 8], vec![9, 9]]).is_err());
        assert!(l.mix(&[vec![1, 2], vec![3, 4], vec![7, 8], vec![9, 9, 9]]).is_err());
        assert!(l.mix(&[]).is_err());
    }

    #[test]
    fn stereo_passes_through() {
        assert_eq!(Layout::stereo().mix(&[vec![1, 2, 3, 4]]).unwrap(), vec![1, 2, 3, 4]);
    }
}
