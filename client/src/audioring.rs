//! The PCM the output pulls from: 48 kHz interleaved stereo i16, filled by the play loop, drained by the audio device's callback. Pure; the lock around it is the caller's.
use std::collections::VecDeque;

pub const RATE: u32 = 48_000;

#[derive(Default)]
pub struct Ring {
    samples: VecDeque<i16>,
}

impl Ring {
    pub fn push(&mut self, pcm: &[i16]) {
        self.samples.extend(pcm);
    }

    pub fn push_silence(&mut self, ms: u32) {
        self.samples.extend(std::iter::repeat_n(0, (ms * RATE / 1000 * 2) as usize));
    }

    /// Fills `out`; what the ring cannot give is silence. Returns the samples that were real.
    pub fn pull(&mut self, out: &mut [i16]) -> usize {
        let n = out.len().min(self.samples.len());
        for (o, s) in out.iter_mut().zip(self.samples.drain(..n)) {
            *o = s;
        }
        out[n..].fill(0);
        n
    }

    /// Whole milliseconds queued, what the `Pacer` steers by.
    pub fn queued_ms(&self) -> u32 {
        (self.samples.len() / 2) as u32 * 1000 / RATE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_time_follows_pushes_and_pulls() {
        let mut r = Ring::default();
        assert_eq!(r.queued_ms(), 0);
        r.push_silence(40);
        assert_eq!(r.queued_ms(), 40);
        r.push(&[1; 480]); // 240 frames: 5 ms
        assert_eq!(r.queued_ms(), 45);
        let mut out = [9i16; 960]; // 10 ms
        assert_eq!(r.pull(&mut out), 960);
        assert_eq!(r.queued_ms(), 35);
    }

    #[test]
    fn a_short_ring_pads_with_silence() {
        let mut r = Ring::default();
        r.push(&[5, 6, 7]);
        let mut out = [9i16; 5];
        assert_eq!(r.pull(&mut out), 3);
        assert_eq!(out, [5, 6, 7, 0, 0]);
        assert_eq!(r.pull(&mut out), 0);
        assert_eq!(out, [0; 5]);
    }
}
