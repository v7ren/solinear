//! The on-screen stats (`play --stats` / `--overlay`, Ctrl+Alt+Shift+S): the rolling windows and the text. No Win32, no AppKit; `win/overlay.rs` and `mac/present.rs` draw it.
use crate::video::Stats;
use std::collections::VecDeque;

/// `SOLCLIENT_OVERLAY`: the overlay starts on when the variable is 1 (or true).
pub fn env_on(v: Option<&str>) -> bool {
    matches!(v, Some("1" | "true"))
}

/// Samples of the last `span` seconds: (time in seconds, value).
pub struct Roll {
    v: VecDeque<(f64, f64)>,
    span: f64,
}

impl Roll {
    pub fn new(span: f64) -> Roll {
        Roll { v: VecDeque::new(), span }
    }

    pub fn push(&mut self, t: f64, value: f64) {
        self.v.push_back((t, value));
        self.drop_old(t);
    }

    fn drop_old(&mut self, t: f64) {
        while self.v.front().is_some_and(|x| x.0 < t - self.span) {
            self.v.pop_front();
        }
    }

    /// Samples per second over the span (a rolling window shorter than the span at the start reads low).
    pub fn rate(&mut self, t: f64) -> f64 {
        self.drop_old(t);
        self.v.len() as f64 / self.span
    }

    /// Mean and 95th percentile (nearest rank) of the values still in the window; None when it is empty.
    pub fn mean_p95(&mut self, t: f64) -> Option<(f64, f64)> {
        self.drop_old(t);
        if self.v.is_empty() {
            return None;
        }
        let mut s: Vec<f64> = self.v.iter().map(|x| x.1).collect();
        s.sort_by(f64::total_cmp);
        Some((s.iter().sum::<f64>() / s.len() as f64, s[(s.len() * 95).div_ceil(100) - 1]))
    }
}

/// Frames and bytes received per second, from the video totals sampled at least 0.9 s apart (None until two samples).
#[derive(Default)]
pub struct Meter {
    last: Option<(f64, u64, u64)>,
    rate: Option<(f64, f64)>,
}

impl Meter {
    /// (frames per second, Mbit/s of video datagrams) over the last interval.
    pub fn sample(&mut self, t: f64, frames: u64, bytes: u64) -> Option<(f64, f64)> {
        match self.last {
            None => self.last = Some((t, frames, bytes)),
            Some((t0, f0, b0)) if t - t0 >= 0.9 => {
                let dt = t - t0;
                self.rate = Some((frames.saturating_sub(f0) as f64 / dt, bytes.saturating_sub(b0) as f64 * 8.0 / dt / 1e6));
                self.last = Some((t, frames, bytes));
            }
            Some(_) => {}
        }
        self.rate
    }
}

/// The rolling windows behind the overlay (last second): decode, present and first-packet-to-present times in ms,
/// and the host's processing time (frames that report none are not pushed).
pub struct Rolls {
    pub decode: Roll,
    pub present: Roll,
    pub packet: Roll,
    pub host: Roll,
    meter: Meter,
}

impl Rolls {
    pub fn new() -> Rolls {
        Rolls { decode: Roll::new(1.0), present: Roll::new(1.0), packet: Roll::new(1.0), host: Roll::new(1.0), meter: Meter::default() }
    }

    /// `v`: the video totals so far; `rtt_ms`: `Control::rtt_ms`.
    /// `with_dec`: say the decoded fps too (a player where it can differ from the presented one).
    pub fn text(&mut self, now: f64, size: (u32, u32), codec: &str, v: &Stats, rtt_ms: Option<u32>, with_dec: bool) -> String {
        let rx = self.meter.sample(now, v.frames, v.bytes);
        text(&Figures { size, codec: codec.into(), incoming: rx.map(|r| r.0), decoded: with_dec.then(|| self.decode.rate(now)), fps: self.present.rate(now), rtt: rtt_ms, mbps: rx.map(|r| r.1), decode: self.decode.mean_p95(now), present: self.present.mean_p95(now), packet: self.packet.mean_p95(now), dropped: v.dropped, recovered: v.recovered, host: self.host.mean_p95(now).map(|h| h.0) })
    }
}

impl Default for Rolls {
    fn default() -> Self {
        Self::new()
    }
}

/// What the overlay says; every time in milliseconds, None = not known (shown as `?`).
pub struct Figures {
    pub size: (u32, u32),
    pub codec: String,
    /// Frames per second arriving from the host, decoded, and presented.
    pub incoming: Option<f64>,
    pub decoded: Option<f64>,
    pub fps: f64,
    /// Network round trip, whole ms.
    pub rtt: Option<u32>,
    /// Video received incl. FEC, Mbit/s.
    pub mbps: Option<f64>,
    pub decode: Option<(f64, f64)>,
    pub present: Option<(f64, f64)>,
    /// First packet of a frame to its Present returning.
    pub packet: Option<(f64, f64)>,
    pub dropped: u64,
    pub recovered: u64,
    /// Host processing time, mean (frames that report none are left out).
    pub host: Option<f64>,
}

pub fn text(f: &Figures) -> String {
    let pair = |x: Option<(f64, f64)>| x.map_or("?".into(), |(m, p)| format!("{m:.2} ms (p95 {p:.2})"));
    let rtt = f.rtt.map_or("?".into(), |r| if r <= 1 { "<=1 ms".into() } else { format!("{r} ms") });
    let dec = f.decoded.map_or(String::new(), |d| format!(" / dec {d:.1}"));
    format!(
        "{}x{} {}\nfps in {}{dec} / shown {:.1}\nrtt {rtt}, host {}\ndecode {}\npresent {}\nreceive to present {}\nlost/dropped {} total, FEC recovered {} total\nreceived {}",
        f.size.0, f.size.1, f.codec, f.incoming.map_or("?".into(), |v| format!("{v:.1}")), f.fps, f.host.map_or("?".into(), |h| format!("{h:.1} ms")), pair(f.decode), pair(f.present), pair(f.packet), f.dropped, f.recovered, f.mbps.map_or("?".into(), |m| format!("{m:.1} Mbit/s (incl. FEC)"))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mean_p95_and_the_window_edge() {
        let mut r = Roll::new(1.0);
        assert_eq!(r.mean_p95(0.0), None);
        for i in 1..=20 {
            r.push(0.0 + f64::from(i) * 0.01, f64::from(i));
        }
        let (m, p) = r.mean_p95(0.2).unwrap();
        assert_eq!((m, p), (10.5, 19.0)); // nearest rank: ceil(0.95 * 20) = 19th value
        assert_eq!(r.rate(0.2), 20.0);
        // later, the old samples fall out: only the last one is left
        r.push(1.25, 100.0);
        assert_eq!(r.mean_p95(1.25), Some((100.0, 100.0)), "the samples up to 0.2 s are older than a second");
        assert_eq!(r.mean_p95(5.0), None);
    }

    #[test]
    fn the_text_has_every_figure_and_dashes_for_unknown_ones() {
        let f = Figures { size: (1920, 1080), codec: "H264".into(), incoming: Some(60.04), decoded: Some(60.0), fps: 59.84, rtt: Some(1), mbps: Some(25.34), decode: Some((0.5, 0.9)), present: None, packet: Some((5.123, 7.0)), dropped: 2, recovered: 7, host: None };
        assert_eq!(text(&f), "1920x1080 H264\nfps in 60.0 / dec 60.0 / shown 59.8\nrtt <=1 ms, host ?\ndecode 0.50 ms (p95 0.90)\npresent ?\nreceive to present 5.12 ms (p95 7.00)\nlost/dropped 2 total, FEC recovered 7 total\nreceived 25.3 Mbit/s (incl. FEC)");
        let g = text(&Figures { host: Some(2.34), rtt: Some(11), incoming: None, mbps: None, decoded: None, codec: "H264".into(), ..f });
        assert!(g.contains("fps in ? / shown") && g.contains("rtt 11 ms, host 2.3 ms") && g.ends_with("received ?"));
        assert!(text(&Figures { rtt: None, ..f }).contains("rtt ?,"));
    }

    #[test]
    fn the_meter_needs_two_samples_a_second_apart() {
        let mut m = Meter::default();
        assert_eq!(m.sample(0.0, 0, 0), None);
        assert_eq!(m.sample(0.5, 30, 100_000), None, "too soon");
        assert_eq!(m.sample(1.0, 60, 250_000), Some((60.0, 2.0)));
        assert_eq!(m.sample(1.5, 90, 400_000), Some((60.0, 2.0)), "the last rate stays until the next interval");
    }

    #[test]
    fn the_start_variable() {
        assert!(env_on(Some("1")) && env_on(Some("true")));
        assert!(!env_on(None) && !env_on(Some("0")) && !env_on(Some("")));
    }
}
