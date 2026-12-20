//! A loopback UDP relay for one flow that shapes BOTH directions with `solclient::netsim` (delay, jitter that may reorder,
//! random or bursty loss, a blackout shared by all flows). The client talks to `addr`; its datagrams reach the host after
//! the path's delay, the host's reach the client the same way.
use solclient::netsim::{Profile, Shaper};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What a flow carried. `delay_us` is the added delay really applied to the packets that were delivered, so a latency
/// figure can subtract what the path added instead of what the profile promised.
#[derive(Default, Clone, Debug)]
pub struct FlowStats {
    pub from_client: u64,
    pub from_host: u64,
    pub lost_up: u64,
    pub lost_down: u64,
    pub delivered_down: u64,
    pub delay_down_us: u64,
    /// Each delivered host datagram's real delay (arrival at the relay to the send), us.
    pub delays_down_us: Vec<u32>,
    pub bytes_down: u64,
    /// Release lateness of every released datagram, both directions: actual send time minus due time, us (the rig's own bunching).
    pub release_late_us: Vec<u32>,
    /// Datagrams per frame index as the host sent them (the video flow: RTP 12 bytes, 4 reserved, then the stream packet index (4) and the frame index at bytes 20..24; only
    /// meaningful for the video flow), data and parity shards together; counted at arrival, before any loss.
    pub frame_pkts: std::collections::HashMap<u32, u32>,
}

pub struct ShapedRelay {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    stats: Arc<Mutex<FlowStats>>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Drop for ShapedRelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl ShapedRelay {
    /// The client talks to `listen` (127.0.0.1:0 picks a port; a fixed 127.0.0.2 port takes the place of the host's own for
    /// a client pointed at 127.0.0.2), the datagrams go on to `host`.
    pub fn start_on(listen: SocketAddr, host: SocketAddr, profile: Profile, seed: u64, blackout: Arc<AtomicBool>, epoch: Instant) -> ShapedRelay {
        let (client_side, host_side) = (UdpSocket::bind(listen).unwrap(), UdpSocket::bind("127.0.0.1:0").unwrap());
        let tick = Some(Duration::from_millis(20));
        client_side.set_read_timeout(tick).unwrap();
        host_side.set_read_timeout(tick).unwrap();
        let addr = client_side.local_addr().unwrap();
        let (stop, stats, client) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(FlowStats::default())), Arc::new(Mutex::new(None::<SocketAddr>)));
        let (tx, rx) = std::sync::mpsc::channel::<(u64, bool, Vec<u8>, u64)>();
        let now = move || epoch.elapsed().as_micros() as u64;
        let mut threads = Vec::new();
        for (to_client, seed) in [(false, seed), (true, seed ^ 0x5555)] {
            let (rx_sock, stop, stats, client, tx, blackout) = (if to_client { host_side.try_clone() } else { client_side.try_clone() }.unwrap(), stop.clone(), stats.clone(), client.clone(), tx.clone(), blackout.clone());
            let mut shaper = Shaper::new(profile, seed);
            // shortcut: the cap is per flow and per direction, not one link shared by video, audio and control (video is ~97 % of
            // the bytes); share one shaper across flows if a cell ever caps audio- or control-heavy traffic.
            if let Some(kbps) = std::env::var("H2H_CAP_KBPS").ok().and_then(|v| v.parse::<f64>().ok()) {
                shaper = shaper.with_cap(kbps, 50.0);
            }
            threads.push(std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while !stop.load(Ordering::Relaxed) {
                    let Ok((n, from)) = rx_sock.recv_from(&mut buf) else { continue };
                    if !to_client {
                        *client.lock().unwrap() = Some(from);
                    }
                    let t = now();
                    let v = shaper.verdict_sized(t, blackout.load(Ordering::Relaxed), n);
                    let mut s = stats.lock().unwrap();
                    match (to_client, v) {
                        (false, v) => (s.from_client, s.lost_up) = (s.from_client + 1, s.lost_up + u64::from(v.is_none())),
                        (true, v) => {
                            if n >= 28 {
                                *s.frame_pkts.entry(u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]])).or_insert(0) += 1;
                            }
                            s.from_host += 1;
                            s.lost_down += u64::from(v.is_none());
                        }
                    }
                    drop(s);
                    if let Some(due) = v {
                        let _ = tx.send((due, to_client, buf[..n].to_vec(), t));
                    }
                }
            }));
        }
        drop(tx);
        let (stop2, client2, stats2) = (stop.clone(), client.clone(), stats.clone());
        // One scheduler holds every packet until its due time, so a packet with less jitter overtakes one with more. It waits on a
        // high-resolution waitable timer (about 0.5 ms), not on the 15 ms system tick: the delays of the profiles are what they say.
        threads.push(std::thread::spawn(move || {
            use windows::Win32::System::Threading::{CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS};
            let timer = unsafe { CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0) }.ok();
            let nap = |us: u64| match &timer {
                Some(t) => unsafe {
                    let due = -((us.max(50) * 10) as i64);
                    let _ = SetWaitableTimer(*t, &due, 0, None, None, false);
                    WaitForSingleObject(*t, 50);
                },
                None => std::thread::sleep(Duration::from_micros(us.max(200))),
            };
            let mut heap = BinaryHeap::new();
            let mut seq = 0u64;
            while !stop2.load(Ordering::Relaxed) {
                while let Ok((due, to_client, p, arrived)) = rx.try_recv() {
                    seq += 1;
                    heap.push(Reverse((due, seq, to_client, p, arrived)));
                }
                while heap.peek().is_some_and(|Reverse((due, ..))| *due <= now()) {
                    let Reverse((due, _, to_client, p, arrived)) = heap.pop().unwrap();
                    let late = now().saturating_sub(due) as u32;
                    stats2.lock().unwrap().release_late_us.push(late);
                    if to_client {
                        if let Some(c) = *client2.lock().unwrap() {
                            let _ = client_side.send_to(&p, c);
                            let mut s = stats2.lock().unwrap();
                            let d = now().saturating_sub(arrived);
                            (s.delivered_down, s.delay_down_us, s.bytes_down) = (s.delivered_down + 1, s.delay_down_us + d, s.bytes_down + p.len() as u64);
                            s.delays_down_us.push(d as u32);
                        }
                    } else {
                        let _ = host_side.send_to(&p, host);
                    }
                }
                nap(heap.peek().map_or(500, |Reverse((due, ..))| due.saturating_sub(now()).min(500)));
            }
        }));
        ShapedRelay { addr, stop, stats, threads }
    }

    /// [from_client, from_host, lost_up, lost_down, bytes_down] without cloning the per-packet vectors of `stats` (cheap enough to poll every few ms).
    pub fn totals(&self) -> [u64; 5] {
        let s = self.stats.lock().unwrap();
        [s.from_client, s.from_host, s.lost_up, s.lost_down, s.bytes_down]
    }

    pub fn stats(&self) -> FlowStats {
        self.stats.lock().unwrap().clone()
    }

    pub fn finish(mut self) -> FlowStats {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        self.stats()
    }
}
