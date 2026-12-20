//! Network impairment model for the lab (pure: no sockets, no clock). A `Shaper` says, for each packet that enters a
//! one-way path, whether it is lost and when it comes out. The test relay (tests/common/shaped.rs) runs one per direction
//! of every UDP flow, with the same seeds for both clients, so both see the same path.
use rand::{rngs::StdRng, Rng, SeedableRng};

/// How packets are lost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Loss {
    None,
    /// Each packet on its own with probability `p`.
    Random(f64),
    /// Gilbert-Elliott with a lossless good state and a state that loses everything: `rate` is the long-run share lost,
    /// `mean_len` the mean number of packets lost in a row.
    Burst { rate: f64, mean_len: f64 },
}

/// One named path, each way: `delay_ms` fixed, `jitter_ms` a uniform extra 0..=jitter. With `fifo` a packet never leaves before the
/// one that entered earlier (queueing jitter: the usual internet case); without it packets may overtake each other (reordering).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Profile {
    pub name: &'static str,
    pub delay_ms: f64,
    pub jitter_ms: f64,
    pub loss: Loss,
    pub fifo: bool,
}

/// The profiles of H2H.md. The delay is added in both directions, so the round trip grows by twice it.
pub const PROFILES: [Profile; 4] = [
    Profile { name: "good internet", delay_ms: 40.0, jitter_ms: 5.0, loss: Loss::Random(0.001), fifo: true },
    Profile { name: "average", delay_ms: 60.0, jitter_ms: 15.0, loss: Loss::Random(0.01), fifo: true },
    Profile { name: "bad Wi-Fi", delay_ms: 80.0, jitter_ms: 30.0, loss: Loss::Burst { rate: 0.04, mean_len: 4.0 }, fifo: true },
    Profile { name: "loopback", delay_ms: 0.0, jitter_ms: 0.0, loss: Loss::None, fifo: true },
];

impl Profile {
    /// The same path with jitter that may reorder.
    pub fn reordering(self) -> Profile {
        Profile { fifo: false, ..self }
    }
}

/// A profile by (part of its) name.
pub fn profile(name: &str) -> Option<Profile> {
    PROFILES.iter().copied().find(|p| p.name.contains(name))
}

pub struct Shaper {
    p: Profile,
    rng: StdRng,
    bad: bool,
    last_due: u64,
    /// A bottleneck before the path: (bytes per us, longest queue in us) and when the link is free again.
    cap: Option<(f64, u64)>,
    link_free: u64,
}

impl Shaper {
    pub fn new(p: Profile, seed: u64) -> Shaper {
        Shaper { p, rng: StdRng::seed_from_u64(seed), bad: false, last_due: 0, cap: None, link_free: 0 }
    }

    /// Packets first pass a `kbps` link with a `queue_ms` queue; one that would wait longer is dropped (tail drop).
    pub fn with_cap(self, kbps: f64, queue_ms: f64) -> Shaper {
        Shaper { cap: Some((kbps / 8000.0, (queue_ms * 1000.0) as u64)), ..self }
    }

    /// The packet that arrives at `now_us`: None when it is lost (a blackout loses everything), else when it comes out (us).
    pub fn verdict(&mut self, now_us: u64, blackout: bool) -> Option<u64> {
        self.verdict_sized(now_us, blackout, 0)
    }

    /// `verdict` for a packet of `len` bytes: with a cap it leaves the bottleneck first, then takes the path.
    pub fn verdict_sized(&mut self, now_us: u64, blackout: bool, len: usize) -> Option<u64> {
        let mut now_us = now_us;
        if let Some((bytes_per_us, queue_us)) = self.cap {
            let start = self.link_free.max(now_us);
            if start - now_us > queue_us {
                return None;
            }
            self.link_free = start + (len as f64 / bytes_per_us) as u64;
            now_us = self.link_free;
        }
        let lost = match self.p.loss {
            Loss::None => false,
            Loss::Random(p) => self.rng.gen_bool(p),
            Loss::Burst { rate, mean_len } => {
                // leave the bad state with 1/mean_len; enter it so that the bad share is `rate`
                let (leave, enter) = (1.0 / mean_len.max(1.0), (1.0 / mean_len.max(1.0)) * rate / (1.0 - rate));
                self.bad = if self.bad { !self.rng.gen_bool(leave.min(1.0)) } else { self.rng.gen_bool(enter.min(1.0)) };
                self.bad
            }
        };
        if blackout || lost {
            return None;
        }
        let jitter = if self.p.jitter_ms > 0.0 { self.rng.gen_range(0.0..=self.p.jitter_ms) } else { 0.0 };
        let mut due = now_us + ((self.p.delay_ms + jitter) * 1000.0) as u64;
        if self.p.fifo {
            due = due.max(self.last_due);
            self.last_due = due;
        }
        Some(due)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: Profile, n: u64, gap_us: u64) -> (Vec<Option<u64>>, Shaper) {
        let mut s = Shaper::new(p, 7);
        ((0..n).map(|i| s.verdict(i * gap_us, false)).collect(), s)
    }

    #[test]
    fn loopback_passes_everything_at_once() {
        let (v, _) = run(PROFILES[3], 1000, 100);
        assert!(v.iter().enumerate().all(|(i, d)| *d == Some(i as u64 * 100)));
    }

    #[test]
    fn fifo_jitter_never_reorders_and_keeps_the_delay_floor() {
        let p = Profile { name: "t", delay_ms: 50.0, jitter_ms: 30.0, loss: Loss::None, fifo: true };
        let (v, _) = run(p, 5000, 1000);
        assert!(v.windows(2).all(|w| w[1].unwrap() >= w[0].unwrap()), "a packet overtook another");
        assert!(v.iter().enumerate().all(|(i, d)| d.unwrap() >= i as u64 * 1000 + 50_000));
    }

    #[test]
    fn delay_and_jitter_stay_in_bounds_and_jitter_reorders() {
        let p = Profile { name: "t", delay_ms: 50.0, jitter_ms: 30.0, loss: Loss::None, fifo: false };
        let (v, _) = run(p, 5000, 1000); // a packet a millisecond: 30 ms of jitter must overtake
        for (i, d) in v.iter().enumerate() {
            let extra = d.unwrap() - i as u64 * 1000;
            assert!((50_000..=80_000).contains(&extra), "{extra}");
        }
        assert!(v.windows(2).any(|w| w[1].unwrap() < w[0].unwrap()), "no packet overtook another");
        let mean = v.iter().enumerate().map(|(i, d)| (d.unwrap() - i as u64 * 1000) as f64).sum::<f64>() / 5000.0;
        assert!((mean - 65_000.0).abs() < 1000.0, "mean added delay {mean}");
    }

    #[test]
    fn a_cap_passes_its_rate_and_tail_drops_what_overflows_the_queue() {
        // 1000-byte packets at 7 Mbps into a 3.5 Mbps link with a 50 ms queue, for 2 s.
        let lb = profile("loopback").unwrap();
        let mut s = Shaper::new(lb, 7).with_cap(3500.0, 50.0);
        let v: Vec<_> = (0..1750u64).map(|i| s.verdict_sized(i * 1143, false, 1000)).collect();
        let passed = v.iter().flatten().count();
        assert!((860..=910).contains(&passed), "about half passes at 3.5 Mbps: {passed}");
        assert!(v[..20].iter().all(Option::is_some), "the queue takes the first burst");
        let last = v.iter().flatten().max().unwrap();
        assert!(*last <= 1750 * 1143 + 50_000 + 2286, "nothing waits longer than the queue: {last}");
        // Under the cap nothing is lost and nothing waits.
        let mut s = Shaper::new(lb, 7).with_cap(3500.0, 50.0);
        assert!((0..100u64).all(|i| s.verdict_sized(i * 10_000, false, 1000) == Some(i * 10_000 + 2285)));
    }

    #[test]
    fn random_loss_has_the_asked_rate() {
        let p = Profile { name: "t", delay_ms: 0.0, jitter_ms: 0.0, loss: Loss::Random(0.05), fifo: false };
        let (v, _) = run(p, 200_000, 10);
        let lost = v.iter().filter(|d| d.is_none()).count() as f64 / 200_000.0;
        assert!((lost - 0.05).abs() < 0.005, "{lost}");
    }

    #[test]
    fn burst_loss_has_the_asked_rate_and_mean_length() {
        let p = Profile { name: "t", delay_ms: 0.0, jitter_ms: 0.0, loss: Loss::Burst { rate: 0.04, mean_len: 4.0 }, fifo: true };
        let (v, _) = run(p, 400_000, 10);
        let lost = v.iter().filter(|d| d.is_none()).count() as f64 / 400_000.0;
        assert!((lost - 0.04).abs() < 0.006, "{lost}");
        let (mut runs, mut cur, mut sum) = (0u32, 0u32, 0u32);
        for d in &v {
            if d.is_none() {
                cur += 1;
            } else if cur > 0 {
                (runs, sum, cur) = (runs + 1, sum + cur, 0);
            }
        }
        let mean = f64::from(sum) / f64::from(runs);
        assert!((mean - 4.0).abs() < 0.4, "mean burst {mean}");
    }

    #[test]
    fn the_same_seed_gives_the_same_path_and_another_does_not() {
        let p = PROFILES[2];
        let (a, _) = run(p, 2000, 500);
        let (b, _) = run(p, 2000, 500);
        assert_eq!(a, b);
        let mut s = Shaper::new(p, 8);
        assert_ne!(a, (0..2000).map(|i| s.verdict(i * 500, false)).collect::<Vec<_>>());
    }

    #[test]
    fn a_blackout_loses_everything_and_ends() {
        let mut s = Shaper::new(PROFILES[0], 1);
        assert!((0..100).all(|i| s.verdict(i, true).is_none()));
        assert!(s.verdict(1000, false).is_some() || s.verdict(1001, false).is_some());
    }
}
