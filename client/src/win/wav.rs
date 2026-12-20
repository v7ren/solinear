//! A tiny 16-bit PCM WAV writer: one canonical 44-byte header, then the samples.
use std::io::{Result, Write};

pub fn write(w: &mut impl Write, channels: u16, rate: u32, pcm: &[i16]) -> Result<()> {
    let data = pcm.len() as u32 * 2;
    w.write_all(b"RIFF")?;
    w.write_all(&(36 + data).to_le_bytes())?;
    w.write_all(b"WAVEfmt ")?;
    w.write_all(&16u32.to_le_bytes())?;
    w.write_all(&1u16.to_le_bytes())?; // PCM
    w.write_all(&channels.to_le_bytes())?;
    w.write_all(&rate.to_le_bytes())?;
    w.write_all(&(rate * u32::from(channels) * 2).to_le_bytes())?; // bytes per second
    w.write_all(&(channels * 2).to_le_bytes())?; // block align
    w.write_all(&16u16.to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&data.to_le_bytes())?;
    pcm.iter().try_for_each(|s| w.write_all(&s.to_le_bytes()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn header_fields_and_data_size() {
        let mut v = Vec::new();
        super::write(&mut v, 2, 48_000, &[1, -2, 3, 4]).unwrap();
        let u32_at = |i: usize| u32::from_le_bytes(v[i..i + 4].try_into().unwrap());
        assert_eq!((&v[..4], &v[8..16], v.len()), (&b"RIFF"[..], &b"WAVEfmt "[..], 44 + 8));
        assert_eq!((u32_at(4), u32_at(24), u32_at(28), u32_at(40)), (36 + 8, 48_000, 192_000, 8));
        assert_eq!((u16::from_le_bytes([v[22], v[23]]), u16::from_le_bytes([v[32], v[33]])), (2, 4));
        assert_eq!(&v[44..48], &[1, 0, 0xFE, 0xFF]);
    }
}
