//! Head to head: solclient against Moonlight (the bench copy) on the SECONDARY monitor, muted, no input, every number from
//! the same meter (examples/bench_grab.rs --monitor secondary) reading the same pattern (examples/bench_pattern.rs --monitor
//! secondary). Everything live is `#[ignore]`d; results are printed and appended to E:/solinear-build/tmp/h2h-results.txt.
//! Build first:  cargo build --release --examples --bin solclient
//! Run one at a time (one lab host):  cargo test --release --test h2h h2h_loopback -- --ignored --nocapture
//! See client/H2H.md for what each test measures and how the numbers are called better, same or worse.
mod common;
use common::livehost::*;
use common::shaped::*;
use common::*;
use solclient::bench::{grab_stats, Grab};
use solclient::netsim::{self, Profile};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RESULTS: &str = "E:/solinear-build/tmp/h2h-results.txt";
const FPS: u32 = 60;
const KBPS: u32 = 20_000;
const HOST: &str = "127.0.0.1:63989";

// ---------------------------------------------------------------- pure analysis (unit-tested below)

/// The meter's `S <composed us> <real stamp> <echo stamp or 0>` lines.
fn parse_series(text: &str) -> Vec<(u64, u64, u64)> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.strip_prefix("S ")?.split_whitespace().map(|x| x.parse::<u64>().ok());
            Some((w.next()??, w.next()??, w.next()??))
        })
        .collect()
}

/// `key=value` of the meter's `ECHO reads=.. bad=.. contrast=..` line.
fn echo_field(text: &str, key: &str) -> f64 {
    let line = text.lines().rfind(|l| l.starts_with("ECHO ")).unwrap_or("");
    line.split_whitespace().find_map(|w| w.strip_prefix(&format!("{key}="))).and_then(|v| v.parse().ok()).unwrap_or(f64::NAN)
}

/// The meter's first-echo QPC time (us), 0 when it never read one.
fn first_qpc(text: &str) -> u64 {
    text.lines().rfind(|l| l.starts_with("FIRST_QPC_US ")).and_then(|l| l[13..].trim().parse().ok()).unwrap_or(0)
}

/// Every new echo picture: (composed us, its pattern stamp us). The first readable echo is not counted (no predecessor).
fn fresh(series: &[(u64, u64, u64)]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut last = 0;
    for &(at, _, echo) in series {
        if echo != 0 {
            if last != 0 && echo != last {
                out.push((at, echo));
            }
            last = echo;
        }
    }
    out
}

/// Pictures really never shown: the pattern stamp jumped by 1.5 periods or more between two readable echoes that are
/// NEIGHBOURS in the series (no unreadable read between them: pictures shown but not read are not skipped) and are no more
/// than 1.5 periods apart (a longer gap is a freeze or a missed meter sample, which says nothing about what was shown).
fn skipped_count(series: &[(u64, u64, u64)], p_ms: f64) -> f64 {
    let mut n = 0.0;
    for w in series.windows(2) {
        let ((at0, _, e0), (at1, _, e1)) = (w[0], w[1]);
        let (dt, ds) = ((at1 - at0) as f64 / 1000.0, (e1 as f64 - e0 as f64) / 1000.0);
        if e0 != 0 && e1 != 0 && e1 != e0 && dt < 1.5 * p_ms && ds >= 1.5 * p_ms {
            n += (ds / p_ms).round() - 1.0;
        }
    }
    n
}

/// Time to display for EVERY host frame (ms), skipped frames included: a host frame is a distinct real stamp (counted from the first
/// readable echo on); its time runs from the first composition that showed it to the first composition whose echo stamp is
/// that frame or a LATER one, so a frame that was skipped is censored at the next frame that was shown (it counts as late, it
/// does not vanish from the figure).
fn all_frames(series: &[(u64, u64, u64)]) -> Vec<f64> {
    let mut pending = std::collections::VecDeque::<(u64, u64)>::new();
    let (mut out, mut started, mut last_real) = (Vec::new(), false, 0u64);
    for &(at, real, echo) in series {
        if started && real > last_real {
            pending.push_back((real, at));
        }
        if real != 0 {
            last_real = last_real.max(real);
        }
        if echo != 0 {
            started = true;
            while pending.front().is_some_and(|f| f.0 <= echo) {
                let (_, shown_at) = pending.pop_front().unwrap();
                out.push(at.saturating_sub(shown_at) as f64 / 1000.0);
            }
        }
    }
    out
}

/// The q-quantile (0..1) of `v`, NaN when empty.
fn quantile(v: &[f64], q: f64) -> f64 {
    let mut v: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if v.is_empty() {
        f64::NAN
    } else {
        v[((v.len() - 1) as f64 * q).round() as usize]
    }
}

#[derive(Default, Debug, Clone)]
struct M {
    /// Time to display over every host frame, skipped ones censored at the next shown frame (ms).
    lat_all: Vec<f64>,
    secs: f64,
    fresh: usize,
    /// First-appearance latencies (ms), as in the phase D tables.
    lat: Vec<f64>,
    /// Gaps over 100 ms between new pictures (ms), the tail after the last picture included.
    freezes: Vec<f64>,
    skipped_1000: f64,
    repeated_1000: f64,
    interval_sd: f64,
    bad_share: f64,
    contrast: f64,
}

impl M {
    fn longest(&self) -> f64 {
        self.freezes.iter().copied().fold(0.0, f64::max)
    }
    fn frozen_share(&self) -> f64 {
        self.freezes.iter().sum::<f64>() / 1000.0 / self.secs.max(1e-9)
    }
    fn all_p50(&self) -> f64 {
        quantile(&self.lat_all, 0.5)
    }
    fn all_p90(&self) -> f64 {
        quantile(&self.lat_all, 0.9)
    }
    fn lat_mean(&self) -> f64 {
        mean(&self.lat)
    }
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

/// The numbers of one session from the meter's text. `fps` is the stream's frame rate. A picture is "skipped" by `skipped_count`
/// (the pattern time jumps between two neighbouring readable pictures), "repeated"
/// when it did not jump but the new picture came 1.5 periods or more after the one before (the old one stayed on screen).
fn metrics(text: &str, fps: u32) -> Option<M> {
    let series = parse_series(text);
    let (first, last) = (series.first()?, series.last()?);
    let secs = (last.0 - first.0) as f64 / 1e6;
    let grabs: Vec<Grab> = series.iter().map(|&(at, t_real, e)| Grab { t_real, t_echo: (e != 0).then_some(e), at }).collect();
    let lat = grab_stats(&grabs, secs, fps).first;
    let f = fresh(&series);
    let p = 1000.0 / f64::from(fps);
    let (mut freezes, mut gaps, skipped, mut repeated) = (Vec::new(), Vec::new(), skipped_count(&series, p), 0.0f64);
    for w in f.windows(2) {
        let dt = (w[1].0 - w[0].0) as f64 / 1000.0;
        let ds = (w[1].1 as f64 - w[0].1 as f64) / 1000.0;
        if dt > 100.0 {
            freezes.push(dt); // counted as a freeze only, not also as skipped or repeated pictures
            continue;
        }
        gaps.push(dt);
        if ds < 1.5 * p && dt >= 1.5 * p {
            repeated += (dt / p).round() - 1.0;
        }
    }
    if let Some(l) = f.last() {
        let tail = (last.0 - l.0) as f64 / 1000.0;
        if tail > 100.0 {
            freezes.push(tail);
        }
    }
    let m = mean(&gaps);
    let expected = secs * f64::from(fps);
    let reads = echo_field(text, "reads");
    Some(M {
        lat_all: all_frames(&series),
        secs,
        fresh: f.len(),
        lat,
        freezes,
        skipped_1000: skipped / expected * 1000.0,
        repeated_1000: repeated / expected * 1000.0,
        interval_sd: (gaps.iter().map(|g| (g - m).powi(2)).sum::<f64>() / gaps.len().max(1) as f64).sqrt(),
        bad_share: if reads > 0.0 { echo_field(text, "bad") / reads } else { f64::NAN },
        contrast: echo_field(text, "contrast"),
    })
}

/// Time (ms) from `t_end` (QPC us) to the first new picture composed after it; None if there never was one.
fn recovery_ms(text: &str, t_end: u64) -> Option<f64> {
    fresh(&parse_series(text)).into_iter().find(|f| f.0 >= t_end).map(|f| (f.0 - t_end) as f64 / 1000.0)
}

/// n, mean, half-width of the 95% interval (t(n-1) x s / sqrt(n); the unit is the session).
fn summ(v: &[f64]) -> (usize, f64, f64) {
    let v: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    let n = v.len();
    if n < 2 {
        return (n, mean(&v), f64::NAN);
    }
    let m = mean(&v);
    let sd = (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt();
    let t = [12.71, 4.30, 3.18, 2.78, 2.57, 2.45, 2.36, 2.31, 2.26, 2.23].get(n - 2).copied().unwrap_or(2.1);
    (n, m, t * sd / (n as f64).sqrt())
}

/// The rule: both arms need n >= 5; "better" only when the two 95% intervals do not overlap (lower is better).
fn verdict(sol: &[f64], ml: &[f64]) -> &'static str {
    let (a, b) = (summ(sol), summ(ml));
    if a.0 < 5 || b.0 < 5 {
        return "not shown (n < 5 for an arm)";
    }
    if a.1 + a.2 < b.1 - b.2 {
        "solclient better"
    } else if b.1 + b.2 < a.1 - a.2 {
        "solclient worse"
    } else {
        "same (intervals overlap)"
    }
}

fn cell(v: &[f64], unit: &str) -> String {
    let (n, m, h) = summ(v);
    if n == 0 {
        return "n=0 (not run)".into();
    }
    let mut f: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    f.sort_by(f64::total_cmp);
    let med = if n % 2 == 1 { f[n / 2] } else { (f[n / 2 - 1] + f[n / 2]) / 2.0 };
    format!("n={n} median {med:.2} {unit}, range [{:.2}, {:.2}]; mean {m:.2} +-{h:.2}", f[0], f[n - 1])
}

fn say(s: &str) {
    eprintln!("{s}");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(RESULTS) {
        let _ = writeln!(f, "{s}");
    }
}

#[test]
fn the_load_check_reads_the_cpu_and_never_flags_this_test_or_its_parents() {
    let (idle, total) = cpu_times();
    assert!(idle <= total && total > 0, "cpu times: idle {idle} total {total}");
    let me = format!("(pid {})", std::process::id());
    assert!(load_procs().iter().all(|p| !p.contains(&me)), "the load check flagged the test process itself");
    let w = CpuWatch::start();
    std::thread::sleep(Duration::from_millis(1500));
    let (mean, max5) = w.stop();
    assert!((0.0..=100.0).contains(&mean) && (0.0..=100.0).contains(&max5), "cpu mean {mean} max5 {max5}");
}

#[test]
fn skipped_counts_only_pictures_never_shown() {
    let p = 16_667u64;
    let s = |v: &[(u64, u64)]| v.iter().map(|&(i, e)| (1_000_000 + i * p, 0, if e == 0 { 0 } else { 5_000_000 + e * p })).collect::<Vec<_>>();
    // stamps 1 2 4 5: picture 3 was never shown
    assert_eq!(skipped_count(&s(&[(0, 1), (1, 2), (2, 4), (3, 5)]), 16.667), 1.0);
    // 1 2 [unreadable] 4: the read failed, picture 3 may well have been shown
    assert_eq!(skipped_count(&s(&[(0, 1), (1, 2), (2, 0), (3, 4)]), 16.667), 0.0);
    // 1 2 then 4 two periods later (a missed meter sample): says nothing about what was shown
    assert_eq!(skipped_count(&s(&[(0, 1), (1, 2), (3, 4)]), 16.667), 0.0);
}

#[test]
fn the_series_numbers_are_what_a_known_series_has() {
    // 60 fps pattern and stream, 120 pictures: one shown a refresh late (picture 40: repeated), the pattern jumping two
    // periods (picture 70: skipped), a 300 ms freeze before picture 90.
    let p = 16_667u64;
    let mut text = String::new();
    let (mut shift, mut idx) = (0u64, 0u64);
    for i in 0..120u64 {
        if i == 40 {
            shift += p;
        }
        if i == 90 {
            shift += 300_000;
        }
        idx += if i == 70 { 3 } else { 1 };
        let at = 1_000_000 + i * p + shift;
        text += &format!("S {at} {} {}\n", 5_000_000 + i * p, 5_000_000 + idx * p);
    }
    text += "ECHO reads=120 bad=6 contrast=200.0\n";
    let m = metrics(&text, 60).unwrap();
    assert_eq!(m.freezes.len(), 1, "{m:?}");
    assert!((m.freezes[0] - 316.7).abs() < 1.0, "{:?}", m.freezes);
    let expected = m.secs * 60.0; // 2 pictures skipped, 1 repeated
    assert!((m.skipped_1000 - 2000.0 / expected).abs() < 0.01 && (m.repeated_1000 - 1000.0 / expected).abs() < 0.01, "{m:?}");
    assert!((m.bad_share - 0.05).abs() < 1e-9);
    assert!(recovery_ms(&text, 1_000_000 + 91 * p + 300_000 - 50_000).is_some());
    assert!(recovery_ms(&text, 99_000_000).is_none());
    // every host frame (us): the echo starts at frame 1; frame 2 shows at 40 ms (30 ms after it appeared); frame 3 is skipped and
    // censored at frame 4, which shows at 50 ms
    let series = [(0, 1, 1), (10_000, 2, 1), (20_000, 3, 1), (30_000, 4, 1), (40_000, 5, 2), (50_000, 6, 4)];
    assert_eq!(all_frames(&series), vec![30.0, 30.0, 20.0]);
    assert!((quantile(&[1.0, 2.0, 3.0, 4.0, 5.0], 0.5) - 3.0).abs() < 1e-9);
    let (lo, hi) = ([1.0, 1.1, 0.9, 1.0, 1.0], [2.0, 2.1, 1.9, 2.0, 2.0]);
    assert_eq!(verdict(&lo, &hi), "solclient better");
    assert_eq!(verdict(&hi, &lo), "solclient worse");
    assert_eq!(verdict(&[1.0, 2.0, 3.0, 4.0, 5.0], &[1.5, 2.5, 3.5, 4.5, 5.5]), "same (intervals overlap)");
    assert!(verdict(&lo[..4], &hi).starts_with("not shown"), "n = 4 is not enough");
}

// ---------------------------------------------------------------- live harness

/// Every session's own files (client stdout and stderr, the meter's text), deleted at the end of the campaign; no frames.
const FILES: &str = "E:/solinear-build/tmp/h2h";
static SESSION_NO: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// QPC us of the first picture the meter read in the session now running (0 before it): blackouts are timed from it.
static FIRST_PIC: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Sessions that gave no data, per arm (solclient, Moonlight): never dropped quietly.
static FAILS: [std::sync::atomic::AtomicU32; 2] = [std::sync::atomic::AtomicU32::new(0), std::sync::atomic::AtomicU32::new(0)];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Arm {
    Sol,
    /// solclient with `--reconnect`.
    SolReconnect,
    Ml,
}

impl Arm {
    fn name(self) -> &'static str {
        match self {
            Arm::Sol => "solclient",
            Arm::SolReconnect => "solclient --reconnect",
            Arm::Ml => "Moonlight",
        }
    }
    fn idx(self) -> usize {
        usize::from(self == Arm::Ml)
    }
}

struct Env {
    state_dir: std::path::PathBuf,
    grab_exe: std::path::PathBuf,
    // drop order = field order: the pattern first, the host next
    _pattern: Pattern,
    _lab: Lab,
    guard: MuteGuard,
}

/// The host answers on its TCP port and its process is the one in the lab folder (UDP ports exist only while it streams:
/// `health` looks at them then).
fn assert_host_listens() {
    let pid = std::fs::read_to_string(host_pid_path()).unwrap_or_default().trim().to_string();
    let net = Command::new("netstat").args(["-ano", "-p", "TCP"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    assert!(!pid.is_empty() && net.lines().any(|l| l.contains("LISTENING") && l.contains(":63989") && l.trim_end().ends_with(&pid)), "the lab host (pid {pid}) does not listen on TCP 63989");
}

/// The UDP ports the lab host holds right now.
fn host_udp_ports() -> Vec<u16> {
    let pid = std::fs::read_to_string(host_pid_path()).unwrap_or_default().trim().to_string();
    let net = Command::new("netstat").args(["-ano", "-p", "UDP"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    net.lines().filter(|l| !pid.is_empty() && l.trim_end().ends_with(&pid)).filter_map(|l| l.split_whitespace().nth(1)?.rsplit(':').next()?.parse().ok()).collect()
}

fn setup(ml: bool) -> Env {
    let guard = MuteGuard::engage(); // before the host starts and before any Moonlight exists
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    std::fs::create_dir_all(FILES).unwrap();
    guard_monitor(true);
    let lab = Lab;
    let ex = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples");
    let (pattern_exe, grab_exe) = (ex.join("bench_pattern.exe"), ex.join("bench_grab.exe"));
    assert!(pattern_exe.exists() && grab_exe.exists() && std::path::Path::new(MOONLIGHT).exists(), "build the examples first (cargo build --release --examples --bin solclient)");
    let mon = solclient::win::present::secondary_monitor().unwrap_or_else(|e| panic!("{e}"));
    say(&format!("secondary monitor {}x{} at {},{}, refresh {} Hz (EnumDisplaySettings): the latency measure moves in steps of about {:.1} ms", mon.full.right - mon.full.left, mon.full.bottom - mon.full.top, mon.full.left, mon.full.top, mon.refresh_hz, 1000.0 / f64::from(mon.refresh_hz.max(1))));
    if ml {
        moonlight_preflight();
    }
    let mut tries = 1;
    let (info, host_cert) = loop {
        let (_rec, _id, info, cert, _rng) = pair_with_retry();
        match if ml { moonlight_pair_muted(&guard) } else { Ok(()) } {
            Ok(()) => break (info, cert),
            Err(e) if tries < 4 => {
                eprintln!("Moonlight's pairing failed ({e}; host alive {}): starting the host again", host_alive());
                tries += 1;
            }
            Err(e) => panic!("{e}"),
        }
    };
    assert_host_listens();
    let state_dir = std::path::Path::new(TMP).join("identity");
    solclient::identity::save_host_cert(&state_dir, &info.uniqueid, &host_cert).unwrap();
    restrict_clients(&if ml { vec!["solclient-test", "moonlight-bench"] } else { vec!["solclient-test"] });
    let pattern = Pattern::spawn_with(&pattern_exe, 3000, &["--monitor", "secondary"]);
    std::thread::sleep(Duration::from_millis(1500));
    Env { state_dir, grab_exe, _pattern: pattern, _lab: lab, guard }
}

/// What one session left behind.
#[derive(Default)]
struct Out {
    meter: String,
    /// Why the client ended before the meter was done.
    ended: Option<String>,
    spawn_qpc: u64,
    /// QPC us when the client process was seen gone (None: it ran to the end).
    client_exit_us: Option<u64>,
    flows: Vec<FlowStats>,
    /// (start, end) of each blackout, QPC us.
    blackouts: Vec<(u64, u64)>,
    /// (seconds since start, working set KB) of the client process.
    mem: Vec<(u64, u64)>,
    files: String,
    /// solclient's own end-of-run lines from its stdout (frames received, dropped, decoded, presented; FEC recovered).
    counters: String,
    /// Empty: the PC was quiet for the whole session. Otherwise why not (a build, test or gate process alive, or CPU above the limit).
    loaded: String,
}

impl Out {
    fn connect_ms(&self) -> f64 {
        let f = first_qpc(&self.meter);
        if f == 0 {
            f64::NAN
        } else {
            (f - self.spawn_qpc) as f64 / 1000.0
        }
    }
    /// Delays (ms) the relay really added to each delivered VIDEO datagram (flow 0), host to client; empty without a relay.
    fn delays_ms(&self) -> Vec<f64> {
        self.flows.first().map_or(Vec::new(), |f| f.delays_down_us.iter().map(|&d| f64::from(d) / 1000.0).collect())
    }
    fn added_ms(&self) -> f64 {
        let d = self.delays_ms();
        if d.is_empty() {
            0.0
        } else {
            mean(&d)
        }
    }
}

fn mem_kb(pid: u32) -> u64 {
    let out = match Command::new("tasklist").args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {pid}")]).output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
        Err(_) => return 0,
    };
    out.trim().trim_end_matches('"').rsplit(',').next().map(|f| f.trim_matches(['"', ' ', 'K']).replace(['.', ','], "")).and_then(|n| n.trim().parse().ok()).unwrap_or(0)
}

/// The meter, started BEFORE the client (it reads the client's pid from the returned file once it appears). Its lines are read
/// as they come: the first-picture time is published at once (the blackouts are timed from it), and whatever it printed
/// before the end is kept even if it is killed or fails.
fn start_meter(env: &Env, secs: u64, tag: &str) -> (Kill, Arc<AtomicBool>, std::thread::JoinHandle<String>, String) {
    let pid_file = format!("{TMP}/client.pid");
    let _ = std::fs::remove_file(&pid_file);
    let mut child = Command::new(&env.grab_exe)
        .args(["--monitor", "secondary", "--series", "--mute", "--seconds", &secs.to_string(), "--fps", &FPS.to_string(), "--wait", "40", "--pid-file", &pid_file])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    job_assign(&child);
    let (out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let done = Arc::new(AtomicBool::new(false));
    let (d, file) = (done.clone(), format!("{FILES}/{tag}.meter"));
    let reader = std::thread::spawn(move || {
        use std::io::{BufRead, Write};
        let mut t = String::new();
        let mut f = std::fs::File::create(&file).ok();
        for l in std::io::BufReader::new(out).lines().map_while(std::result::Result::ok) {
            if let Some(v) = l.strip_prefix("FIRST_QPC_US ").and_then(|v| v.trim().parse::<u64>().ok()).filter(|v| *v != 0) {
                FIRST_PIC.store(v, Ordering::Relaxed);
            }
            if let Some(f) = f.as_mut() {
                let _ = writeln!(f, "{l}");
            }
            t += &l;
            t.push('\n');
        }
        let mut e = String::new();
        let _ = std::io::Read::read_to_string(&mut err, &mut e);
        d.store(true, Ordering::Relaxed);
        t + &e
    });
    std::thread::sleep(Duration::from_millis(800)); // desktop duplication up
    (Kill(child), done, reader, pid_file)
}

/// Copies the lab host's log (read only; the host writes it) next to the session's files, for the causes the host log can tell.
fn keep_log(tag: &str) {
    match std::fs::copy(r"E:\solinear-lab-host\apollo.log", format!("{FILES}/{tag}.host.log")) {
        Ok(_) => {}
        Err(e) => eprintln!("host log not kept: {e}"),
    }
}

fn host_close() {
    curl("-b", "/api/apps/close", "{}");
    std::thread::sleep(Duration::from_secs(2)); // the host tears its session down
}

/// Load check. A session is LOADED, and is thrown out and run again for both clients of its pair, when a build, test or gate
/// process is alive at its start or end, or the whole PC's CPU use averaged over any 5 s window of it is above `LOAD_CPU_PCT`.
/// The limit is 50 %: the two clients, the meter and the host's encoder together use well under half of this PC (the quiet
/// figures are printed as "cpu mean/max5" on every session line, so the limit can be checked against them), while a cargo
/// build or a gate run takes most cores. H2H_LOAD_CPU_PCT changes it, and the process check cannot be switched off.
const LOAD_CPU_PCT: f64 = 50.0;
// python is not listed: two idle python processes (a tool server, 0 s of CPU in hours) made every session "loaded" on the first
// campaign try; a python gate run is caught by its command line (gate.py) and by the CPU limit.
const LOAD_PROCS: [&str; 10] = ["cargo", "rustc", "cl", "link", "ninja", "cmake", "msbuild", "go", "clippy-driver", "rustdoc"];

fn cpu_times() -> (u64, u64) {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetSystemTimes;
    let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)).expect("GetSystemTimes") };
    let v = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    (v(i), v(k) + v(u)) // (idle, busy+idle): the kernel time already includes the idle time
}

/// Build/test/gate processes alive now, apart from this test and its parents (the cargo that started it).
fn load_procs() -> Vec<String> {
    let ps = "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId),$($_.ParentProcessId),$($_.Name),$($_.CommandLine)\" }";
    let out = Command::new("pwsh").args(["-NoProfile", "-Command", ps]).output().expect("pwsh for the load check");
    assert!(out.status.success(), "the load check's process list failed");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let rows: Vec<(u32, u32, String, String)> = text.lines().filter_map(|l| {
        let mut p = l.splitn(4, ',');
        Some((p.next()?.parse().ok()?, p.next()?.parse().ok()?, p.next()?.trim_end_matches(".exe").to_lowercase(), p.next().unwrap_or("").to_string()))
    }).collect();
    let mut mine = vec![std::process::id()];
    while let Some(parent) = rows.iter().find(|r| r.0 == *mine.last().unwrap()).map(|r| r.1) {
        if mine.contains(&parent) {
            break;
        }
        mine.push(parent);
    }
    rows.iter().filter(|r| !mine.contains(&r.0) && (LOAD_PROCS.contains(&r.2.as_str()) || r.3.contains("gate.py"))).map(|r| format!("{} (pid {})", r.2, r.0)).collect()
}

/// Samples the PC's CPU once a second while a session runs; `stop` gives (mean %, highest 5 s average %).
struct CpuWatch(Arc<AtomicBool>, std::thread::JoinHandle<(f64, f64)>);

impl CpuWatch {
    fn start() -> CpuWatch {
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let h = std::thread::spawn(move || {
            let (first, mut prev) = (cpu_times(), cpu_times());
            let mut pct: Vec<f64> = Vec::new();
            while !s2.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(1));
                let now = cpu_times();
                let (di, dt) = (now.0 - prev.0, now.1 - prev.1);
                pct.push(if dt == 0 { 0.0 } else { 100.0 * (1.0 - di as f64 / dt as f64) });
                prev = now;
            }
            let (di, dt) = (prev.0 - first.0, prev.1 - first.1);
            let mean = if dt == 0 { 0.0 } else { 100.0 * (1.0 - di as f64 / dt as f64) };
            let max5 = (0..pct.len().saturating_sub(4).max(1)).map(|i| pct[i..(i + 5).min(pct.len())].iter().sum::<f64>() / pct[i..(i + 5).min(pct.len())].len().max(1) as f64).fold(0.0, f64::max);
            (mean, max5)
        });
        CpuWatch(stop, h)
    }
    fn stop(self) -> (f64, f64) {
        self.0.store(true, Ordering::Relaxed);
        self.1.join().expect("cpu watch")
    }
}

fn load_limit() -> f64 {
    std::env::var("H2H_LOAD_CPU_PCT").ok().and_then(|v| v.parse().ok()).unwrap_or(LOAD_CPU_PCT)
}

/// A client started as a program (solclient's CLI, or Moonlight): meter first, then the client; ends when the meter is done
/// (a client that exits early is noted with its exit time and the meter keeps running to its own end).
fn child_run(env: &Env, mut cmd: Command, arm: Arm, secs: u64, close_after: bool) -> Out {
    let n = SESSION_NO.fetch_add(1, Ordering::Relaxed);
    let tag = format!("{n:03}-{}", arm.name().replace([' ', '-'], ""));
    assert!(arm != Arm::Ml, "Moonlight is not run on this PC any more (owner's decision)");
    let before = load_procs();
    let cpu = CpuWatch::start();
    let (meter, done, reader, pid_file) = start_meter(env, secs, &tag);
    if arm == Arm::Ml {
        env.guard.verify();
    }
    let spawn_qpc = solclient::win::bench::qpc_us();
    let (so, se) = (std::fs::File::create(format!("{FILES}/{tag}.out")).unwrap(), std::fs::File::create(format!("{FILES}/{tag}.err")).unwrap());
    let mut child = if arm == Arm::Ml {
        ml_start(&mut cmd, ml_start_method(), so, se)
    } else {
        cmd.stdout(Stdio::from(so)).stderr(Stdio::from(se));
        let c = cmd.spawn().unwrap();
        job_assign(&c);
        Proc::Std(Kill(c))
    };
    std::fs::write(&pid_file, child.id().to_string()).unwrap();
    let t0 = Instant::now();
    let (mut ended, mut exit_us) = (None, None);
    while !done.load(Ordering::Relaxed) {
        if t0.elapsed() > Duration::from_secs(secs + 80) {
            ended = Some("timeout".into());
            break;
        }
        if arm == Arm::Ml && ml_audio_violated() {
            drop(child); // kills this Moonlight by its own handle
            panic!("the env var did not take: Moonlight created an audio session (muted by the watcher); campaign aborted");
        }
        if exit_us.is_none() {
            if let Some(st) = child.try_wait() {
                exit_us = Some(solclient::win::bench::qpc_us());
                ended = Some(format!("client exited early: {st}, {:.1} s after the start", t0.elapsed().as_secs_f64()));
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if arm != Arm::Ml {
        // solclient ends itself (its --seconds) a little after the meter: wait for it, so its end-of-run counters get printed
        let w = Instant::now();
        while w.elapsed() < Duration::from_secs(25) && child.try_wait().is_none() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    drop(child);
    if arm == Arm::Ml {
        say(&format!("{tag}: {}", ml_mute_proof()));
    }
    drop(meter);
    if close_after {
        host_close();
    }
    let meter_text = reader.join().unwrap_or_default();
    // the client's own stderr, last lines, for failures
    if ended.is_some() {
        let err = std::fs::read_to_string(format!("{FILES}/{tag}.err")).unwrap_or_else(|e| format!("(no stderr file: {e})"));
        let last: Vec<&str> = err.lines().rev().take(3).collect();
        ended = ended.map(|e| format!("{e}; stderr tail: {}", last.join(" / ")));
    }
    let counters = std::fs::read_to_string(format!("{FILES}/{tag}.out")).unwrap_or_default().lines().filter(|l| l.contains("frames received") || l.starts_with("FEC recovered")).map(|l| l.split(", average decode").next().unwrap_or(l).to_string()).collect::<Vec<_>>().join(" | ");
    let (mean, max5) = cpu.stop();
    let after = load_procs();
    let mut why: Vec<String> = Vec::new();
    if !before.is_empty() || !after.is_empty() {
        why.push(format!("processes alive: before {before:?}, after {after:?}"));
    }
    if max5 > load_limit() {
        why.push(format!("cpu above {:.0}%", load_limit()));
    }
    // the owner's rule: nothing of the lab on the primary monitor. A session of either client with a rectangle there is thrown out
    // (the pair runs again), counted and printed; a Moonlight one stops the campaign unless this is the start-method probe.
    let prim: Vec<&str> = meter_text.lines().filter(|l| l.starts_with("PRIMARY_RECT at")).collect();
    if !prim.is_empty() {
        PRIMARY_RUNS[arm.idx()].fetch_add(1, Ordering::Relaxed);
        why.push(format!("PRIMARY-MONITOR RECTANGLE: {}", prim.join(" / ")));
        if arm == Arm::Ml && !ALLOW_PRIMARY.load(Ordering::Relaxed) {
            say(&format!("{tag}: Moonlight showed a rectangle on the primary monitor with start method {}: {}", ml_start_method(), prim.join(" / ")));
            panic!("Moonlight showed a window on the primary monitor: stop and report (no further Moonlight run)");
        }
    }
    let loaded = if why.is_empty() { String::new() } else { why.join("; ") };
    let counters = format!("{counters}{}cpu mean {mean:.0}% max5 {max5:.0}%", if counters.is_empty() { "" } else { " | " });
    Out { meter: meter_text, ended, spawn_qpc, client_exit_us: exit_us, files: tag, counters, loaded, ..Default::default() }
}

fn run_arm(env: &Env, arm: Arm, host: &str, secs: u64, close_after: bool) -> Out {
    assert!(arm != Arm::Ml, "Moonlight is not run on this PC any more (owner's decision: its window shows on the primary monitor)");
    if arm == Arm::Ml {
        let (res, fps, br, ps) = ("1920x1080".to_string(), FPS.to_string(), KBPS.to_string(), solclient::session::DEFAULT_PACKET_SIZE.to_string());
        let mut c = Command::new(MOONLIGHT);
        // H2H_QTGEOM="1280x720+-1820+-359" tries Qt's own -qwindowgeometry (the probe says whether it moved anything)
        if let Ok(g) = std::env::var("H2H_QTGEOM") {
            c.args(["-qwindowgeometry", &g]);
        }
        c.args(["stream", host, "Desktop", "--resolution", &res, "--fps", &fps, "--bitrate", &br, "--packet-size", &ps, "--video-codec", "H.264", "--display-mode", "windowed", "--no-frame-pacing", "--no-vsync", "--no-absolute-mouse", "--no-game-optimization"]);
        c.args(["--capture-system-keys", "never", "--audio-config", "stereo", "--no-quit-after", "--video-decoder", "auto"]).current_dir(std::path::Path::new(MOONLIGHT).parent().unwrap());
        child_run(env, c, arm, secs, close_after)
    } else {
        let mut c = Command::new(env!("CARGO_BIN_EXE_solclient"));
        c.args(["play", host, "Desktop", "--mute", "--volume", "0", "--monitor", "secondary", "--size", "1920x1080", "--fps", &FPS.to_string(), "--bitrate", &KBPS.to_string(), "--codec", "h264", "--seconds", &std::env::var("H2H_CLIENT_SECS").unwrap_or_else(|_| (secs + 12).to_string())]).env("SOLCLIENT_HOME", &env.state_dir);
        if arm == Arm::SolReconnect {
            c.arg("--reconnect");
        }
        child_run(env, c, arm, secs, close_after)
    }
}

/// The host's three UDP ports on this lab host (video, control, audio: base 63989 + 9, 10, 11). The host holds them on the
/// wildcard address; the relays bind the same numbers on 127.0.0.2 (a more specific address wins the datagram, and Windows
/// lets it bind next to the host's wildcard socket) and forward to the same ports on 127.0.0.1. Never the other way round
/// (relays on 127.0.0.1, host reached at 127.0.0.2): there the host answered no datagram on most host starts (control connect
/// timed out, 0 datagrams back), while the same relay sending to 127.0.0.1 works (H2H.md, "Relay addresses").
const UDP_PORTS: [u16; 3] = [63998, 63999, 64000];
/// The client is pointed at 127.0.0.2: HTTP and RTSP reach the host's wildcard TCP sockets directly, the UDP ports its RTSP
/// answer names land on the relays.
const SHAPED_HOST: &str = "127.0.0.2:63989";
/// Set: `shaped` leaves the host session running after it (the next session resumes it) instead of closing the app.
static KEEP_SESSION: AtomicBool = AtomicBool::new(false);

/// One session through the impairment relay, for any arm: three relays (the host's UDP ports on 127.0.0.2, both directions
/// shaped, the SAME seed for both clients of a repetition), the client as a program, a thread that cuts the network at the
/// given (start s, length s) counted from the FIRST PICTURE the meter reads. HTTP and RTSP (TCP, once at the start) are not shaped.
fn shaped(env: &Env, arm: Arm, p: Profile, secs: u64, blackouts: &[(u64, u64)], mem_every: u64, seed: u64) -> Out {
    let (blackout, epoch) = (Arc::new(AtomicBool::new(false)), Instant::now());
    FIRST_PIC.store(0, Ordering::Relaxed);
    let relays: Vec<ShapedRelay> = UDP_PORTS
        .iter()
        .enumerate()
        .map(|(i, port)| ShapedRelay::start_on(format!("127.0.0.2:{port}").parse().unwrap(), format!("127.0.0.1:{port}").parse().unwrap(), p, seed + i as u64, blackout.clone(), epoch))
        .collect();
    let (b2, sched) = (blackout.clone(), blackouts.to_vec());
    let cutter = std::thread::spawn(move || {
        let mut done = Vec::new();
        if sched.is_empty() {
            return done;
        }
        let w = Instant::now();
        while FIRST_PIC.load(Ordering::Relaxed) == 0 {
            if w.elapsed() > Duration::from_secs(100) {
                return done; // no picture ever: no blackout to time
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let first = FIRST_PIC.load(Ordering::Relaxed);
        for (st, len) in sched {
            while solclient::win::bench::qpc_us() < first + st * 1_000_000 {
                std::thread::sleep(Duration::from_millis(2));
            }
            let a = solclient::win::bench::qpc_us();
            b2.store(true, Ordering::Relaxed);
            std::thread::sleep(Duration::from_secs(len));
            b2.store(false, Ordering::Relaxed);
            done.push((a, solclient::win::bench::qpc_us()));
        }
        done
    });
    let sampler_stop = Arc::new(AtomicBool::new(false));
    let mem = Arc::new(Mutex::new(Vec::<(u64, u64)>::new()));
    let sampler = (mem_every > 0).then(|| {
        let (stop, mem) = (sampler_stop.clone(), mem.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            let mut i = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let pid: u32 = std::fs::read_to_string(format!("{TMP}/client.pid")).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
                let kb = mem_kb(pid);
                eprintln!("SOAK minute {i}: client memory {kb} KB");
                mem.lock().unwrap().push((i * mem_every, kb));
                i += 1;
                for _ in 0..mem_every {
                    if !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }
            }
        })
    });
    let mut o = run_arm(env, arm, SHAPED_HOST, secs, !KEEP_SESSION.load(Ordering::Relaxed));
    sampler_stop.store(true, Ordering::Relaxed);
    if let Some(t) = sampler {
        let _ = t.join();
    }
    o.mem = mem.lock().unwrap().clone();
    blackout.store(false, Ordering::Relaxed);
    o.flows = relays.into_iter().map(ShapedRelay::finish).collect();
    o.blackouts = cutter.join().unwrap_or_default();
    o
}

/// H2H_ARMS=sol: solclient only; Moonlight is never started (no pairing with it either).
/// The owner's decision: no Moonlight on this PC (its window cannot be kept off the primary monitor: three start methods tried,
/// the flash was about 0 to 119 ms each). The campaign here is solclient alone; the Moonlight comparison moves to the Mac.
fn sol_only() -> bool {
    true
}

fn env_n(k: &str, d: u64) -> u64 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

fn live() -> std::sync::MutexGuard<'static, ()> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The meter's lines that tell where the client's windows were (the first rectangle of each, any visible rectangle on the primary).
fn rect_lines(meter: &str) -> String {
    let first = meter.lines().filter(|l| l.starts_with("FIRSTRECT")).collect::<Vec<_>>().join(" | ");
    let prim: Vec<&str> = meter.lines().filter(|l| l.starts_with("PRIMARY_RECT ")).collect();
    let cnt = meter.lines().find(|l| l.starts_with("PRIMARY_RECTS")).unwrap_or("PRIMARY_RECTS ?");
    format!("{first}; visible on the primary: {} ({cnt}) {}", prim.len(), prim.join(" | "))
}

fn session_line(who: &str, o: &Out, m: &Option<M>) -> String {
    let rect = rect_lines(&o.meter);
    let who = &if o.loaded.is_empty() { who.to_string() } else { format!("LOADED, discarded ({}) {who}", o.loaded) };
    match m {
        Some(m) => format!("SESSION {who} [{}]: lat first-appearance mean {:.2} ms (n {}); every frame p50 {:.2} p90 {:.2} ms (n {}); pictures {} in {:.1} s, freezes {} longest {:.0} ms, skipped {:.1} repeated {:.1} per 1000, interval sd {:.2} ms, echo bad {:.4} contrast {:.0}; ended {:?}; client counters [{}]; {rect}", o.files, m.lat_mean(), m.lat.len(), m.all_p50(), m.all_p90(), m.lat_all.len(), m.fresh, m.secs, m.freezes.len(), m.longest(), m.skipped_1000, m.repeated_1000, m.interval_sd, m.bad_share, m.contrast, o.ended, o.counters),
        None => format!("SESSION {who} [{}]: NO DATA, ended {:?}; meter: {}", o.files, o.ended, o.meter.lines().rev().take(3).collect::<Vec<_>>().join(" / ")),
    }
}

/// Counts and prints one session; the metrics when there are any. A session without data is counted as a failure of its arm.
fn record(who: &str, arm: Arm, o: &Out) -> Option<M> {
    let m = metrics(&o.meter, FPS);
    if m.is_none() {
        FAILS[arm.idx()].fetch_add(1, Ordering::Relaxed);
    }
    say(&session_line(who, o, &m));
    keep_log(&o.files);
    m
}

static ALLOW_PRIMARY: AtomicBool = AtomicBool::new(false);
static PRIMARY_RUNS: [std::sync::atomic::AtomicU32; 2] = [std::sync::atomic::AtomicU32::new(0), std::sync::atomic::AtomicU32::new(0)];
static LOADED_RUNS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn fails() -> String {
    format!("sessions without data: solclient {}, Moonlight {}; sessions thrown out as LOADED or for a primary-monitor rectangle: {} (primary-monitor rectangles: solclient {}, Moonlight {})", FAILS[0].load(Ordering::Relaxed), FAILS[1].load(Ordering::Relaxed), LOADED_RUNS.load(Ordering::Relaxed), PRIMARY_RUNS[0].load(Ordering::Relaxed), PRIMARY_RUNS[1].load(Ordering::Relaxed))
}

type Row<'a> = (&'a str, &'a dyn Fn(&(M, f64)) -> f64, &'a str);

/// The tables: every figure of every session, per arm, with the verdict rule. `ms[arm]` holds (metrics, mean added video delay ms).
fn table(label: &str, ms: &[Vec<(M, f64)>; 2]) {
    let rows: [Row; 12] = [
        ("time to display, every host frame, median (skipped frames count as late)", &|(m, a)| m.all_p50() - a, "ms"),
        ("time to display, every host frame, 90th percentile", &|(m, a)| m.all_p90() - a, "ms"),
        ("latency, first appearance only (the older figure; skipped frames do not count)", &|(m, a)| m.lat_mean() - a, "ms"),
        ("pictures skipped per 1000 (the other half of the latency trade-off)", &|(m, _)| m.skipped_1000, ""),
        ("pictures repeated (late) per 1000", &|(m, _)| m.repeated_1000, ""),
        ("freezes > 100 ms per session", &|(m, _)| m.freezes.len() as f64, ""),
        ("longest freeze", &|(m, _)| m.longest(), "ms"),
        ("share of time frozen", &|(m, _)| m.frozen_share() * 100.0, "%"),
        ("on-screen frame interval, standard deviation", &|(m, _)| m.interval_sd, "ms"),
        ("echo barcodes failing the checksum (corrupt-picture proxy, 960x48 px strip only)", &|(m, _)| m.bad_share * 100.0, "%"),
        ("pictures shown in the window (new pictures per session)", &|(m, _)| m.fresh as f64, ""),
        ("added relay delay, measured, video, mean (subtracted above)", &|(_, a)| *a, "ms"),
    ];
    say(&format!("TABLE SET {label}; {}", fails()));
    for (name, f, unit) in rows {
        let (x, y): (Vec<f64>, Vec<f64>) = (ms[0].iter().map(f).collect(), ms[1].iter().map(f).collect());
        say(&format!("TABLE {label} / {name}\n  solclient: {}\n  Moonlight: {}\n  => {}", cell(&x, unit), cell(&y, unit), verdict(&x, &y)));
    }
}

/// The relay's view of the video flow (flow 0: frames, datagrams per frame, how late the rig itself released datagrams) and the
/// control flow (flow 1) datagrams each way, pooled over the sessions of an arm.
fn relay_line(label: &str, outs: &[&Out]) -> String {
    let (mut ppf, mut late, mut frames, mut ctl_up, mut ctl_down, mut video_down) = (Vec::new(), Vec::new(), 0usize, 0u64, 0u64, 0u64);
    for o in outs {
        if let Some(f) = o.flows.first() {
            ppf.extend(f.frame_pkts.values().map(|&v| f64::from(v)));
            frames += f.frame_pkts.len();
            video_down += f.from_host;
        }
        for f in &o.flows {
            late.extend(f.release_late_us.iter().map(|&l| f64::from(l) / 1000.0));
        }
        if let Some(f) = o.flows.get(1) {
            (ctl_up, ctl_down) = (ctl_up + f.from_client, ctl_down + f.from_host);
        }
    }
    let k = outs.len().max(1) as f64;
    format!("{label}: video per session: frames {:.0}, datagrams {:.0}, datagrams per frame mean {:.2} p50 {:.0} p90 {:.0}; control datagrams per session client to host {:.0}, host to client {:.0}; rig release lateness (actual send minus due, all flows, n {}) p50 {:.2} ms p99 {:.2} ms max {:.2} ms", frames as f64 / k, video_down as f64 / k, mean(&ppf), quantile(&ppf, 0.5), quantile(&ppf, 0.9), ctl_up as f64 / k, ctl_down as f64 / k, late.len(), quantile(&late, 0.5), quantile(&late, 0.99), quantile(&late, 1.0))
}

/// The measured delay the relay added to video datagrams, pooled over the sessions of an arm: p50 and p99.
fn added_line(label: &str, outs: &[&Out]) -> String {
    let all: Vec<f64> = outs.iter().flat_map(|o| o.delays_ms()).collect();
    format!("{label}: relay's measured added delay on video datagrams (n {}): p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms", all.len(), quantile(&all, 0.5), quantile(&all, 0.99), quantile(&all, 1.0))
}

/// An unshaped solclient session of a few seconds while the host's UDP ports are read: the host streams, and holds its three UDP
/// ports. Err says what was wrong.
fn health(env: &Env) -> Result<(), String> {
    let t = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(5));
        host_udp_ports()
    });
    let o = run_arm(env, Arm::Sol, HOST, 4, true);
    let ports = t.join().unwrap_or_default();
    let m = metrics(&o.meter, FPS);
    say(&format!("HEALTH: unshaped solclient session: {} pictures, host UDP ports {ports:?}, ended {:?}", m.as_ref().map_or(0, |m| m.fresh), o.ended));
    if !UDP_PORTS.iter().all(|p| ports.contains(p)) {
        return Err(format!("the host does not hold its UDP ports {UDP_PORTS:?} while streaming (holds {ports:?})"));
    }
    if m.is_none_or(|m| m.fresh < 50) {
        return Err("the unshaped health-check session gave no (or almost no) data".into());
    }
    Ok(())
}

/// A fresh host with a warm-up: the first streaming session after a host start (or after a failed one) can end with "control
/// connect timed out" and leave the host answering nothing, so every block starts with an unshaped health session and, if that
/// fails, with another fresh host (3 tries; each failure is said).
fn ready(ml: bool) -> Env {
    for attempt in 1..=3 {
        let env = setup(ml);
        match health(&env) {
            Ok(()) => return env,
            Err(e) => say(&format!("HEALTH FAILED (attempt {attempt}): {e}; starting the host again")),
        }
    }
    panic!("the lab host gave no healthy unshaped session in 3 fresh starts");
}

/// Interleaved sessions: sol, ml, ml, sol, ... A block stops after 2 sessions without data (said, and counted).
fn interleaved(env: &Env, label: &str, n: u64, mut one: impl FnMut(&Env, Arm, u64) -> Out) -> [Vec<(M, f64)>; 2] {
    let mut ms: [Vec<(M, f64)>; 2] = [Vec::new(), Vec::new()];
    let (mut no_data, mut outs): (u32, Vec<(Arm, Out)>) = (0, Vec::new());
    for rep in 0..n {
        // a pair with any LOADED session is thrown out and run again for BOTH clients (never more than 3 tries)
        let mut tries = 0;
        let pair = loop {
            tries += 1;
            let mut pair: Vec<(Arm, Out)> = Vec::new();
            for arm in if rep % 2 == 0 { [Arm::Sol, Arm::Ml] } else { [Arm::Ml, Arm::Sol] } {
                if sol_only() && arm == Arm::Ml {
                    continue;
                }
                pair.push((arm, one(env, arm, rep)));
            }
            if pair.iter().all(|(_, o)| o.loaded.is_empty()) || tries >= 3 {
                break pair;
            }
            for (arm, o) in &pair {
                let m = record(&format!("{label} {} #{rep} try {tries}", arm.name()), *arm, o);
                LOADED_RUNS.fetch_add(1, Ordering::Relaxed);
                drop(m);
            }
            say(&format!("PAIR {label} #{rep} try {tries} LOADED, discarded for both clients; run again"));
        };
        let pair_loaded = pair.iter().any(|(_, o)| !o.loaded.is_empty());
        for (arm, o) in pair {
            match record(&format!("{label} {} #{rep}", arm.name()), arm, &o) {
                Some(m) if !pair_loaded => ms[arm.idx()].push((m, o.added_ms())),
                Some(_) => {
                    LOADED_RUNS.fetch_add(1, Ordering::Relaxed);
                    say(&format!("PAIR {label} #{rep} still LOADED after 3 tries: not counted"));
                }
                None => no_data += 1,
            }
            outs.push((arm, o));
        }
        if let (Some(x), Some(y)) = (outs.iter().rev().find(|o| o.0 != Arm::Ml), outs.iter().rev().find(|o| o.0 == Arm::Ml)) {
            let d = cfg_diff(&cfg_of_file(&x.1.files), &cfg_of_file(&y.1.files));
            say(&format!("CONFIG DIFF {label} rep {rep} (host debug log, solclient [{}] vs Moonlight [{}]): {}", x.1.files, y.1.files, if d.is_empty() { "none: the host was asked for the same stream".into() } else { format!("\n  {}", d.join("\n  ")) }));
        } else if let Some(x) = outs.last().filter(|_| rep == 0) {
            say(&format!("CONFIG {label} (solclient [{}], host debug log): {:?}", x.1.files, cfg_of_file(&x.1.files)));
        }
        if no_data >= 2 {
            say(&format!("BLOCK {label} ABORTED after {no_data} sessions without data ({})", fails()));
            break;
        }
    }
    for arm in [Arm::Sol, Arm::Ml] {
        let v: Vec<&Out> = outs.iter().filter(|(a, _)| *a == arm).map(|(_, o)| o).collect();
        if v.iter().any(|o| !o.flows.is_empty()) {
            say(&added_line(&format!("{label} {}", arm.name()), &v));
            say(&relay_line(&format!("{label} {}", arm.name()), &v));
            let f: Vec<_> = v.iter().map(|o| o.flows.iter().map(|f| (f.from_host, f.lost_down, f.from_client, f.lost_up)).collect::<Vec<_>>()).collect();
            say(&format!("{label} {} datagrams per session, per flow video/control/audio (from host, lost down, from client, lost up): {f:?}", arm.name()));
        }
    }
    ms
}

/// Loopback, direct: solclient CLI alone (Moonlight is not run on this PC) (H2H_N sessions each, default 5; H2H_SECS measured seconds, default 20).
#[test]
#[ignore]
fn h2h_loopback() {
    let _live = live();
    let env = setup(false);
    if let Err(e) = health(&env) {
        panic!("health check failed: {e}");
    }
    let (n, secs) = (env_n("H2H_N", 5), env_n("H2H_SECS", 20));
    let ms = interleaved(&env, "loopback-direct", n, |e, arm, _| run_arm(e, arm, HOST, secs, true));
    say(&format!("H2H LOOPBACK DIRECT (no relay) 1080p{FPS} {KBPS} kbps H.264, {secs} s measured per session, secondary monitor, V-sync off, muted"));
    table("loopback direct", &ms);
}

/// Connect time, process start to the first picture readable in the window: fresh (no host session) and a launch right after
/// a quit (the first client quits at its end; the host session is left running). That is not a resume of a cut stream.
/// H2H_N sessions each (default 5).
#[test]
#[ignore]
fn h2h_connect() {
    let _live = live();
    let env = setup(false);
    let n = env_n("H2H_N", 5);
    let (mut fresh_t, mut resume_t) = ([Vec::new(), Vec::new()], [Vec::new(), Vec::new()]);
    for rep in 0..n {
        let mut tries = 0;
        loop {
            tries += 1;
            let (mut f, mut r, mut loaded) = ([f64::NAN; 2], [f64::NAN; 2], false);
            for arm in std::iter::once(Arm::Sol) {
                let i = arm.idx();
                host_close();
                let o = run_arm(&env, arm, HOST, 1, false); // fresh; the session stays on the host
                say(&format!("CONNECT fresh {} [{}]: {:.0} ms ended {:?}{}", arm.name(), o.files, o.connect_ms(), o.ended, if o.loaded.is_empty() { String::new() } else { format!(" LOADED, discarded ({})", o.loaded) }));
                loaded |= !o.loaded.is_empty();
                f[i] = o.connect_ms();
                let o = run_arm(&env, arm, HOST, 1, true); // a launch right after the first one quit (it is not a resume of a cut stream)
                say(&format!("CONNECT launch right after a quit {} [{}]: {:.0} ms ended {:?}{}", arm.name(), o.files, o.connect_ms(), o.ended, if o.loaded.is_empty() { String::new() } else { format!(" LOADED, discarded ({})", o.loaded) }));
                loaded |= !o.loaded.is_empty();
                r[i] = o.connect_ms();
            }
            if loaded {
                LOADED_RUNS.fetch_add(1, Ordering::Relaxed);
                if tries < 3 {
                    say(&format!("PAIR connect #{rep} try {tries} LOADED, discarded for both clients; run again"));
                    continue;
                }
                say(&format!("PAIR connect #{rep} still LOADED after 3 tries: not counted"));
                break;
            }
            for i in 0..1 {
                // only solclient runs here; its slot is 0
                if f[i].is_nan() || r[i].is_nan() {
                    FAILS[i].fetch_add(1, Ordering::Relaxed);
                }
                fresh_t[i].push(f[i]);
                resume_t[i].push(r[i]);
            }
            break;
        }
    }
    for (name, t) in [("fresh launch", &fresh_t), ("launch right after a quit", &resume_t)] {
        say(&format!("TABLE connect time, {name} (process start to first picture readable in the window; the meter polls windows every 2 ms and frames at the monitor rate); {}\n  solclient: {}\n  Moonlight: {}\n  => {}", fails(), cell(&t[0], "ms"), cell(&t[1], "ms"), verdict(&t[0], &t[1])));
    }
}

/// BOTH clients through each impairment profile (the relay under all three UDP flows, both directions), interleaved, a FRESH
/// lab host per profile and an unshaped health check before it. H2H_N sessions per profile and client (default 5), H2H_SECS
/// (default 20), H2H_PROFILES=part,of,names to pick some, H2H_REORDER=1 for jitter that may reorder (default: FIFO jitter).
#[test]
#[ignore]
fn h2h_profiles() {
    let _live = live();
    let (n, secs) = (env_n("H2H_N", 5), env_n("H2H_SECS", 20));
    let only = std::env::var("H2H_PROFILES").unwrap_or_default();
    let reorder = std::env::var("H2H_REORDER").is_ok_and(|v| v == "1");
    for p in netsim::PROFILES.iter().filter(|p| only.is_empty() || only.split(',').any(|o| p.name.contains(o))) {
        let p = if reorder { p.reordering() } else { *p };
        let env = ready(false); // a fresh, warmed-up host for every block
        let ms = interleaved(&env, p.name, n, |e, arm, rep| shaped(e, arm, p, secs, &[], 0, SEED + rep * 1000));
        say(&format!("H2H PROFILE {} (delay {} ms each way, jitter 0..{} ms {}, loss {:?}), {secs} s measured per session, n sessions per client {n}, seeds vary per repetition and are equal for both clients within one", p.name, p.delay_ms, p.jitter_ms, if p.fifo { "FIFO (no reordering)" } else { "may reorder" }, p.loss));
        table(p.name, &ms);
    }
}

/// Blackouts of 3 s and 10 s (timed from the first picture: 8 s and 25 s) through one profile (H2H_PROFILE, default "average"),
/// per arm: Moonlight, solclient with --reconnect, and (H2H_N_PLAIN, default n) solclient without. A fresh host per session.
#[test]
#[ignore]
fn h2h_blackouts() {
    let _live = live();
    let name = std::env::var("H2H_PROFILE").unwrap_or_else(|_| "average".into());
    let p = netsim::profile(&name).unwrap_or_else(|| panic!("no profile {name}"));
    let n = env_n("H2H_N", 5);
    let plain = env_n("H2H_N_PLAIN", n); // with and without --reconnect, n each
    // H2H_CUTS=1,3,5,10: those cut lengths (s) in one session, the first at 8 s, each next 15 s after the one before ends; default 3 and 10 at 8 s and 25 s of 45 s
    let cuts: Vec<u64> = std::env::var("H2H_CUTS").ok().map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect()).filter(|v: &Vec<u64>| !v.is_empty()).unwrap_or_else(|| vec![3, 10]);
    let (sched, session_s) = if cuts == [3, 10] {
        (vec![(8, 3), (25, 10)], 45)
    } else {
        let (mut at, mut sched) = (8, Vec::new());
        for &len in &cuts {
            sched.push((at, len));
            at += len + 15;
        }
        (sched, at + 5)
    };
    let mut plan: Vec<(Arm, u64)> = Vec::new();
    for rep in 0..n {
        let order = if rep % 2 == 0 { [Arm::SolReconnect, Arm::Ml] } else { [Arm::Ml, Arm::SolReconnect] };
        plan.extend(order.into_iter().filter(|a| !(sol_only() && *a == Arm::Ml)).map(|a| (a, rep)));
        if rep < plain {
            plan.push((Arm::Sol, rep));
        }
    }
    // a rep's sessions that came out LOADED are thrown out together (their recovery figures are removed) and the rep runs again
    let mut plan: std::collections::VecDeque<(Arm, u64)> = plan.into();
    let mut rep_tries: std::collections::BTreeMap<u64, u32> = Default::default();
    let mut rep_done: std::collections::BTreeMap<u64, Vec<(&'static str, Vec<Option<f64>>)>> = Default::default();
    let mut rep_loaded: std::collections::BTreeSet<u64> = Default::default();
    let mut rec: std::collections::BTreeMap<(&str, u64), Vec<Option<f64>>> = Default::default();
    let mut no_data = 0;
    while let Some((arm, rep)) = plan.pop_front() {
        // a session that never got a picture (the host's capture did not start: "Not getting current display in time" in its log)
        // is run again on a fresh host, up to 3 tries; every try is said, so none is dropped silently
        let mut attempt = 0;
        let (_env, o) = loop {
            attempt += 1;
            let env = ready(arm == Arm::Ml);
            let o = shaped(&env, arm, p, session_s, &sched, 0, SEED + rep * 1000);
            if first_qpc(&o.meter) != 0 || attempt >= 3 {
                break (env, o);
            }
            say(&format!("RETRY blackout {} #{rep}: attempt {attempt} had no picture ({:?}); fresh host", arm.name(), o.ended));
            keep_log(&format!("retry{attempt}-{}", o.files));
        };
        let m = record(&format!("blackout {} {}", p.name, arm.name()), arm, &o);
        no_data += u32::from(m.is_none());
        let r: Vec<Option<f64>> = o.blackouts.iter().map(|&(_, e)| recovery_ms(&o.meter, e)).collect();
        let longest = m.as_ref().map_or(f64::NAN, M::longest);
        let exit = o.client_exit_us.map_or("none".into(), |x| format!("{:.1} s after the first picture", (x as f64 - first_qpc(&o.meter) as f64) / 1e6));
        say(&format!("BLACKOUT {} {} #{rep} [{}]: blackouts recorded {} ({}); first new picture after return (ms, None = never): {r:?}; longest freeze {longest:.0} ms; client exit {exit}; ended {:?}", arm.name(), p.name, o.files, o.blackouts.len(), o.blackouts.iter().map(|&(s, e)| format!("{:.1} s", (e - s) as f64 / 1e6)).collect::<Vec<_>>().join(", "), o.ended));
        rep_done.entry(rep).or_default().push((arm.name(), r.clone()));
        if !o.loaded.is_empty() {
            rep_loaded.insert(rep);
        }
        if plan.front().is_none_or(|f| f.1 != rep) {
            // the rep is complete
            let tries = rep_tries.entry(rep).or_default();
            *tries += 1;
            let sessions = rep_done.remove(&rep).unwrap_or_default();
            if rep_loaded.remove(&rep) {
                LOADED_RUNS.fetch_add(1, Ordering::Relaxed);
                if *tries >= 3 {
                    say(&format!("BLACKOUT rep {rep} still LOADED after 3 tries: not counted"));
                    continue;
                }
                say(&format!("BLACKOUT rep {rep} try {tries} had a LOADED session: LOADED, discarded for every client of the rep; run again"));
                let order = if rep % 2 == 0 { [Arm::SolReconnect, Arm::Ml] } else { [Arm::Ml, Arm::SolReconnect] };
                let order: Vec<Arm> = order.into_iter().filter(|a| !(sol_only() && *a == Arm::Ml)).collect();
                for a in order.iter().rev() {
                    plan.push_front((*a, rep));
                }
                if rep < plain {
                    plan.insert(order.len(), (Arm::Sol, rep));
                }
                continue;
            }
            for (name, r) in sessions {
                for (i, v) in r.iter().enumerate() {
                    rec.entry((name, i as u64)).or_default().push(*v);
                }
            }
        }
        if no_data >= 4 {
            say("BLACKOUT BLOCK ABORTED after 4 sessions without data");
            break;
        }
    }
    for ((arm, i), v) in &rec {
        let ok: Vec<f64> = v.iter().flatten().copied().collect();
        say(&format!("BLACKOUT SUMMARY {arm} {} s blackout: recovered {} of {} sessions; time to first new picture {}", cuts[*i as usize], ok.len(), v.len(), cell(&ok, "ms")));
    }
    say(&fails());
}

/// A soak: one client (H2H_ARM=sol|ml) for H2H_MINUTES (default 3) through the profile H2H_PROFILE (default "average").
/// Prints the client process memory every minute and a per-minute table at the end.
#[test]
#[ignore]
fn h2h_soak() {
    let _live = live();
    let arm = Arm::SolReconnect;
    let minutes = env_n("H2H_MINUTES", 3);
    let env = ready(arm == Arm::Ml);
    let name = std::env::var("H2H_PROFILE").unwrap_or_else(|_| "average".into());
    let p = netsim::profile(&name).unwrap_or_else(|| panic!("no profile {name}"));
    let out = shaped(&env, arm, p, minutes * 60, &[], 60, SEED);
    let series = parse_series(&out.meter);
    let t0 = series.first().map_or(0, |s| s.0);
    say(&format!("SOAK arm {} through {name}, {minutes} min, ended {:?}", arm.name(), out.ended));
    say("minute | new pictures | freezes >100ms | longest freeze ms | client memory KB (sampled at that minute of the process)");
    for min in 0..minutes {
        let part: Vec<(u64, u64, u64)> = series.iter().copied().filter(|s| (s.0 - t0) / 60_000_000 == min).collect();
        let f = fresh(&part);
        let gaps: Vec<f64> = f.windows(2).map(|w| (w[1].0 - w[0].0) as f64 / 1000.0).filter(|g| *g > 100.0).collect();
        say(&format!("{min:>6} | {:>12} | {:>13} | {:>17.0} | {}", f.len(), gaps.len(), gaps.iter().copied().fold(0.0, f64::max), out.mem.iter().find(|m| m.0 / 60 == min).map_or(0, |m| m.1)));
    }
    record(arm.name(), arm, &out);
}

// ---------------------------------------------------------------- the Mac run (h2h_lan)

/// Per-slot relay figures of the Mac run (a different file from `RESULTS`: nothing else writes to it).
const LAN_RESULTS: &str = "E:/solinear-build/tmp/h2h-lan-results.txt";

/// One line of the Mac script's plan.csv: slot,start_epoch,pre_s,fresh,client,cell,profile,cut_at,cut_len,secs,seed,counted.
#[derive(Debug, Clone, PartialEq)]
struct PlanRow {
    slot: u32,
    /// Unix seconds the client starts (the Mac script's clock; the PC's must agree within about 2 s).
    start: u64,
    pre_s: u64,
    fresh: bool,
    client: String,
    cell: String,
    profile: Profile,
    cut_at: u64,
    cut_len: u64,
    secs: u64,
    seed: u64,
    counted: bool,
}

/// The plan as the Mac script prints it (lines starting with # and empty lines are skipped).
fn parse_plan(text: &str) -> Result<Vec<PlanRow>, String> {
    let mut rows: Vec<PlanRow> = Vec::new();
    for (n, line) in text.lines().enumerate().map(|(i, l)| (i + 1, l.trim())).filter(|(_, l)| !l.is_empty() && !l.starts_with('#')) {
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        let err = |m: String| format!("plan line {n}: {m}");
        if f.len() != 12 {
            return Err(err(format!("{} fields, want 12 (slot,start_epoch,pre_s,fresh,client,cell,profile,cut_at,cut_len,secs,seed,counted)", f.len())));
        }
        let num = |i: usize, name: &str| f[i].parse::<u64>().map_err(|_| err(format!("{name} \"{}\" is not a whole number", f[i])));
        let flag = |i: usize, name: &str| match f[i] {
            "0" => Ok(false),
            "1" => Ok(true),
            v => Err(err(format!("{name} must be 0 or 1, not \"{v}\""))),
        };
        if f[4] != "sol" && f[4] != "ml" {
            return Err(err(format!("client must be sol or ml, not \"{}\"", f[4])));
        }
        let row = PlanRow {
            slot: num(0, "slot")? as u32,
            start: num(1, "start_epoch")?,
            pre_s: num(2, "pre_s")?,
            fresh: flag(3, "fresh")?,
            client: f[4].to_string(),
            cell: f[5].to_string(),
            profile: netsim::profile(f[6]).ok_or_else(|| err(format!("no profile \"{}\" (loopback, good, average, bad)", f[6])))?,
            cut_at: num(7, "cut_at")?,
            cut_len: num(8, "cut_len")?,
            secs: num(9, "secs")?,
            seed: num(10, "seed")?,
            counted: flag(11, "counted")?,
        };
        if row.secs == 0 || row.pre_s < 4 {
            return Err(err("secs must be above 0 and pre_s at least 4 (the relays come up 3 s before the start)".into()));
        }
        if row.cut_len > 0 && row.cut_at + row.cut_len > row.secs {
            return Err(err(format!("the cut ({} s at {} s) ends after the stream ({} s)", row.cut_len, row.cut_at, row.secs)));
        }
        if rows.last().is_some_and(|p| row.start <= p.start) {
            return Err(err("starts no later than the slot above".into()));
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Err("the plan has no rows".into());
    }
    Ok(rows)
}

/// Unix seconds at which the driver acts for a slot: (prepare: fresh host and app close, relays up, relays finished).
fn slot_times(r: &PlanRow) -> (u64, u64, u64) {
    (r.start.saturating_sub(r.pre_s), r.start.saturating_sub(3), r.start + r.secs + 20)
}

/// A slot may not start preparing before the one above has finished (the Mac script leaves 25 s after a stream, the driver needs 20).
fn check_schedule(rows: &[PlanRow]) -> Result<(), String> {
    for w in rows.windows(2) {
        let (end, prep) = (slot_times(&w[0]).2, slot_times(&w[1]).0);
        if prep < end {
            return Err(format!("slot {} prepares at {prep} but slot {} runs until {end}", w[1].slot, w[0].slot));
        }
    }
    Ok(())
}

/// The blackout of a row in unix ms, timed from the first host video datagram the relay saw (never across machines).
fn cut_window(first_ms: u64, r: &PlanRow) -> Option<(u64, u64)> {
    (r.cut_len > 0).then(|| (first_ms + r.cut_at * 1000, first_ms + (r.cut_at + r.cut_len) * 1000))
}

/// The schedule as text, seconds relative to `now` (unix seconds): what H2H_LAN_DRY=1 prints.
fn describe(rows: &[PlanRow], now: u64) -> Vec<String> {
    let rel = |t: u64| t as i64 - now as i64;
    let mut v = vec![format!("{} slots; the first starts in {} s, the last is done in {} s", rows.len(), rel(rows[0].start), rel(slot_times(&rows[rows.len() - 1]).2))];
    for r in rows {
        let (prep, up, end) = slot_times(r);
        let cut = if r.cut_len > 0 { format!(", blackout {} s at first video + {} s", r.cut_len, r.cut_at) } else { String::new() };
        v.push(format!("slot {:>3} {:<3} {:<12} {:<13} secs {:>3} seed {:>5}: {} {:+} s, relays up {:+} s, client starts {:+} s, relays done {:+} s{cut}", r.slot, r.client, r.cell, r.profile.name, r.secs, r.seed, if r.fresh { "fresh host at" } else { "close app at" }, rel(prep), rel(up), rel(r.start), rel(end)));
    }
    v
}

/// The relays listen on 127.0.0.2 only (next to the host's wildcard UDP sockets, sending to the host at 127.0.0.1: the proven layout). The
/// LAN side is the forwarder's job, never this test's.
fn relay_bind(s: &str) -> Result<std::net::Ipv4Addr, String> {
    match s.trim().parse::<std::net::Ipv4Addr>() {
        Ok(ip) if ip == std::net::Ipv4Addr::new(127, 0, 0, 2) => Ok(ip),
        _ => Err(format!("H2H_LAN_BIND \"{s}\": the relays listen on 127.0.0.2 only (the forwarder is the LAN listener, and 127.0.0.1 is the layout that fails)")),
    }
}

/// The loopback try's client target (H2H_LAN_LOCAL=1: 127.0.0.2, the relays; or a 127.x address of the forwarder in front of them).
fn local_target(s: &str) -> Result<std::net::Ipv4Addr, String> {
    match s.trim() {
        "1" => Ok(std::net::Ipv4Addr::new(127, 0, 0, 2)),
        v => v.parse::<std::net::Ipv4Addr>().ok().filter(|ip| ip.is_loopback() && *ip != std::net::Ipv4Addr::new(127, 0, 0, 1)).ok_or_else(|| format!("H2H_LAN_LOCAL \"{s}\": 1 or a 127.x address other than 127.0.0.1")),
    }
}

/// Counted window of every slot: from the first host-to-client video datagram (the stand-in for the first picture) for this many seconds,
/// the same for both clients. H2H_LAN_WINDOW_S changes it. A slot with fewer stream seconds is counted for its stream length.
const LAN_WINDOW_S: u64 = 40;

/// The counted seconds of a row: the window, but 2 s less than `secs` (solclient's timer starts a moment before the first video datagram,
/// so with `secs` it would stop a fraction of a second inside the window).
fn window_s(r: &PlanRow, w: u64) -> u64 {
    w.min(r.secs.saturating_sub(2))
}

/// The cut must lie inside the counted window.
fn check_window(rows: &[PlanRow], w: u64) -> Result<(), String> {
    match rows.iter().find(|r| r.cut_len > 0 && r.cut_at + r.cut_len > window_s(r, w)) {
        Some(r) => Err(format!("slot {}: the cut ends {} s after the first video but the counted window is {} s (H2H_LAN_WINDOW_S)", r.slot, r.cut_at + r.cut_len, window_s(r, w))),
        None => Ok(()),
    }
}

/// One flow's cumulative relay counts: from_client, from_host, lost_up, lost_down, bytes_down.
type Totals = [u64; 5];

/// Per-second figures of one flow over a window.
#[derive(Debug, PartialEq)]
struct Rates {
    span_s: f64,
    up_per_s: f64,
    down_per_s: f64,
    loss_up_pct: f64,
    loss_down_pct: f64,
    bytes_down_per_s: f64,
}

/// `samples` are (unix ms, cumulative counts of the three flows), oldest first. The window runs from the last sample at or before
/// `first_ms` to the last sample at or before `first_ms + window_s`, and the rates divide by `window_s` itself. None without a sample at or before `first_ms` or without
/// one within 300 ms of the window's end.
fn window_rates(samples: &[(u64, [Totals; 3])], flow: usize, first_ms: u64, window_s: u64) -> Option<Rates> {
    let base = samples.iter().rev().find(|s| s.0 <= first_ms)?;
    let end = samples.iter().rev().find(|s| s.0 <= first_ms + window_s * 1000)?;
    // the window comes from the plan, never from how long the stream ran: no sample near its end means no figure; the rates divide by the
    // time really between the two samples (the end sample can be up to ~250 ms early)
    if end.0 + 300 < first_ms + window_s * 1000 || window_s == 0 || end.0 <= base.0 {
        return None;
    }
    let span_s = (end.0 - base.0) as f64 / 1000.0;
    let d = |i: usize| (end.1[flow][i] - base.1[flow][i]) as f64;
    let pct = |lost: f64, all: f64| if all > 0.0 { 100.0 * lost / all } else { 0.0 };
    Some(Rates { span_s, up_per_s: d(0) / span_s, down_per_s: d(1) / span_s, loss_up_pct: pct(d(2), d(0)), loss_down_pct: pct(d(3), d(1)), bytes_down_per_s: d(4) / span_s })
}

fn rates_text(name: &str, r: &Option<Rates>) -> String {
    match r {
        Some(r) => format!("{name}[up {:.1}/s down {:.1}/s loss up {:.2}% down {:.2}% bytes down {:.0}/s]", r.up_per_s, r.down_per_s, r.loss_up_pct, r.loss_down_pct, r.bytes_down_per_s),
        None => format!("{name}[no window]"),
    }
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

fn sleep_until_s(t: u64) {
    loop {
        let n = epoch_ms();
        if n >= t * 1000 {
            return;
        }
        std::thread::sleep(Duration::from_millis((t * 1000 - n).min(500)));
    }
}

fn lan_say(s: &str) {
    eprintln!("{s}");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(LAN_RESULTS) {
        let _ = writeln!(f, "{s}");
    }
}

fn flow_text(name: &str, f: &FlowStats) -> String {
    format!("{name}[from_client {} from_host {} lost_up {} lost_down {} delivered_down {} bytes_down {}]", f.from_client, f.from_host, f.lost_up, f.lost_down, f.delivered_down, f.bytes_down)
}

/// The host answers on TCP 63989 again after a start.
fn restart_host() {
    host_script("stop");
    host_script("start");
    let t = Instant::now();
    while std::net::TcpStream::connect_timeout(&"127.0.0.1:63989".parse().unwrap(), Duration::from_millis(500)).is_err() {
        assert!(t.elapsed() < Duration::from_secs(45), "the lab host does not answer on TCP 63989 45 s after a start");
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Log in to the host's web UI and close the app (a session left over would be resumed by the next client).
fn lan_close() {
    curl("-c", "/api/login", r#"{"username":"lab","password":"labpass123"}"#);
    host_close();
}

/// Loopback try only (H2H_LAN_LOCAL=1): start the lab host and pair a view-only solclient-test, like `setup` without the meter. The `Lab`
/// stops the host and unpairs our own client when it drops.
fn lan_local_setup() -> (Lab, std::path::PathBuf) {
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let lab = Lab;
    let (_rec, _id, info, cert, _rng) = pair_with_retry();
    assert_host_listens();
    let state_dir = std::path::Path::new(TMP).join("identity");
    solclient::identity::save_host_cert(&state_dir, &info.uniqueid, &cert).unwrap();
    restrict_clients(&["solclient-test"]);
    (lab, state_dir)
}

/// The Mac run, PC side. Reads the plan the Mac script prints with `--dry-run` (H2H_LAN_PLAN=<file>) and, slot by slot, on the shared
/// unix clock: restarts the host when the row is `fresh`, closes the app, starts the three UDP relays (the host's ports, listening on
/// 127.0.0.2, forwarding to the host at 127.0.0.1) with the row's profile and seed, cuts the path when the row says (timed from the first
/// host video datagram), and writes two lines per slot to LAN_RESULTS: `LAN WINDOW` (per-second rates over the counted window from the
/// first host video datagram, the figure to compare clients by) and `LAN TOTALS` (the whole slot, not comparable between clients). The
/// LAN listener is the Python forwarder (`lanfwd.py <bind ip> <peer ip> 127.0.0.2`): UDP to these relays, TCP straight to the host.
/// H2H_LAN_DRY=1 only prints the schedule. H2H_LAN_WINDOW_S changes the window. H2H_LAN_LOCAL=1 (or a 127.x address, e.g. the
/// forwarder's) is the loopback try: a muted local solclient pointed there for every `sol` row, host started and stopped by this test.
#[test]
#[ignore]
fn h2h_lan() {
    let flag = |k: &str| std::env::var(k).is_ok_and(|v| v == "1");
    let win = std::env::var("H2H_LAN_WINDOW_S").ok().map_or(LAN_WINDOW_S, |v| v.parse().unwrap_or_else(|_| panic!("H2H_LAN_WINDOW_S \"{v}\" is not a whole number")));
    let path = std::env::var("H2H_LAN_PLAN").expect("H2H_LAN_PLAN=<plan.csv saved from the Mac script's --dry-run>");
    let rows = parse_plan(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap_or_else(|e| panic!("{e}"));
    check_schedule(&rows).unwrap_or_else(|e| panic!("{e}"));
    check_window(&rows, win).unwrap_or_else(|e| panic!("{e}"));
    for l in describe(&rows, epoch_ms() / 1000) {
        eprintln!("{l}");
    }
    eprintln!("counted window: {win} s from the first host video datagram (a slot with fewer than window + 2 stream seconds: secs - 2)");
    if flag("H2H_LAN_DRY") {
        return;
    }
    let local = std::env::var("H2H_LAN_LOCAL").ok().map(|s| local_target(&s).unwrap_or_else(|e| panic!("{e}")));
    let bind = relay_bind(&std::env::var("H2H_LAN_BIND").unwrap_or_else(|_| "127.0.0.2".into())).unwrap_or_else(|e| panic!("{e}"));
    // the relays' address is tried once now: a bad address or a port something holds fails before any host restart
    for port in UDP_PORTS {
        std::net::UdpSocket::bind((bind, port)).unwrap_or_else(|e| panic!("cannot listen on {bind}:{port} ({e}): a relay or forwarder of an earlier run still holds it?"));
    }
    let _live = live();
    std::fs::create_dir_all(TMP).unwrap();
    std::fs::create_dir_all(FILES).unwrap();
    let local_env = local.map(|_| lan_local_setup());
    lan_say(&format!("LAN RUN plan {path}: {} slots, relays on {bind}, window {win} s, {}", rows.len(), local.map_or("the Mac is the client".to_string(), |t| format!("LOCAL try (a muted solclient on this PC, pointed at {t})"))));
    for r in &rows {
        let (prep, up, end) = slot_times(r);
        if epoch_ms() / 1000 > r.start + 2 {
            lan_say(&format!("LAN slot={} cell={} client={} LATE, skipped (the Mac skips it too)", r.slot, r.cell, r.client));
            continue;
        }
        if epoch_ms() / 1000 < up {
            sleep_until_s(prep);
            if r.fresh {
                restart_host();
            }
            lan_close();
        }
        let before = load_procs();
        sleep_until_s(up);
        let ports = host_udp_ports();
        if !ports.is_empty() {
            lan_say(&format!("LAN slot={} WARNING the host still holds UDP ports {ports:?} (a session is left): not a clean start", r.slot));
        }
        let (blackout, epoch) = (Arc::new(AtomicBool::new(false)), Instant::now());
        let relays: Vec<ShapedRelay> = UDP_PORTS.iter().enumerate().map(|(i, port)| ShapedRelay::start_on(std::net::SocketAddr::new(bind.into(), *port), format!("127.0.0.1:{port}").parse().unwrap(), r.profile, r.seed + i as u64, blackout.clone(), epoch)).collect();
        let cpu = CpuWatch::start();
        let (mut first, mut cut_state, mut windows, mut client_end) = (None::<u64>, 0, Vec::<(u64, u64)>::new(), None::<String>);
        let (mut cut_started, mut fc_at_cut_end) = (0, None::<u64>);
        let mut samples: Vec<(u64, [Totals; 3])> = Vec::new();
        let mut child: Option<Kill> = None;
        let mut spawned = false;
        loop {
            let now = epoch_ms();
            if now >= end * 1000 {
                break;
            }
            if let (Some((_, state_dir)), false, true, "sol") = (&local_env, spawned, now >= r.start * 1000, r.client.as_str()) {
                spawned = true;
                let tag = format!("lan-{:03}", r.slot);
                let mut c = Command::new(env!("CARGO_BIN_EXE_solclient"));
                c.args(["play", &format!("{}:63989", local.unwrap()), "Desktop", "--mute", "--volume", "0", "--monitor", "secondary", "--size", "1920x1080", "--fps", &FPS.to_string(), "--bitrate", &KBPS.to_string(), "--codec", "h264", "--seconds", &r.secs.to_string()]).env("SOLCLIENT_HOME", state_dir);
                c.stdout(Stdio::from(std::fs::File::create(format!("{FILES}/{tag}.out")).unwrap())).stderr(Stdio::from(std::fs::File::create(format!("{FILES}/{tag}.err")).unwrap()));
                let ch = c.spawn().unwrap();
                job_assign(&ch);
                child = Some(Kill(ch));
            }
            if client_end.is_none() {
                client_end = child.as_mut().and_then(|k| k.0.try_wait().ok().flatten()).map(|s| format!("{s} at +{:.1} s", (now as f64 - r.start as f64 * 1000.0) / 1000.0));
            }
            let (from_client, from_host) = (relays[0].totals()[0], relays[0].totals()[1]);
            // a sample at the first host video datagram (the window's start), then one every 250 ms
            if (first.is_none() && from_host > 0) || (first.is_some() && samples.last().is_none_or(|s| now >= s.0 + 250)) {
                samples.push((now, [relays[0].totals(), relays[1].totals(), relays[2].totals()]));
            }
            if first.is_none() && from_host > 0 {
                first = Some(now);
            }
            if let Some((a, b)) = first.and_then(|f| cut_window(f, r)) {
                if cut_state == 0 && now >= a {
                    blackout.store(true, Ordering::Relaxed);
                    (cut_state, cut_started) = (1, now);
                }
                if cut_state == 1 && now >= b {
                    blackout.store(false, Ordering::Relaxed);
                    cut_state = 2;
                    windows.push((cut_started, now));
                    fc_at_cut_end = Some(from_client);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        blackout.store(false, Ordering::Relaxed);
        drop(child);
        let video_from_client_end = relays[0].totals()[0];
        let flows: Vec<FlowStats> = relays.into_iter().map(ShapedRelay::finish).collect();
        let (cpu_mean, max5) = cpu.stop();
        let after = load_procs();
        let mut loaded = Vec::new();
        if !before.is_empty() || !after.is_empty() {
            loaded.push(format!("processes alive: before {before:?}, after {after:?}"));
        }
        if max5 > load_limit() {
            loaded.push(format!("cpu above {:.0}%", load_limit()));
        }
        let (v, delays) = (&flows[0], flows[0].delays_down_us.iter().map(|&d| f64::from(d) / 1000.0).collect::<Vec<_>>());
        let w: Vec<Option<Rates>> = (0..3).map(|i| first.and_then(|f| window_rates(&samples, i, f, window_s(r, win)))).collect();
        let relay_ok = v.from_client > 0 && v.from_host > 0;
        lan_say(&format!(
            "LAN WINDOW slot={} cell={} client={} counted={} profile=\"{}\" seed={} first_video_epoch_ms={} window_s={} span_s={} | {} | {} | {} | cut_windows_epoch_ms={windows:?} | relay_ok={relay_ok} | cpu mean {cpu_mean:.0}% max5 {max5:.0}% | {}",
            r.slot, r.cell, r.client, u8::from(r.counted), r.profile.name, r.seed, first.map_or("none".into(), |f| f.to_string()), window_s(r, win),
            w[0].as_ref().map_or("n/a".into(), |x| format!("{:.2}", x.span_s)),
            rates_text("video", &w[0]), rates_text("control", &w[1]), rates_text("audio", &w[2]),
            if loaded.is_empty() { "quiet".to_string() } else { format!("LOADED: {}", loaded.join("; ")) },
        ));
        lan_say(&format!(
            "LAN TOTALS (the whole slot, not comparable between clients) slot={} cell={} client={} counted={} fresh={} profile=\"{}\" seed={} secs={} start_epoch={} first_video_epoch_ms={} cut_windows_epoch_ms={windows:?} | {} | {} | {} | video added delay mean {:.1} ms, frames seen {}, video from_client after the cut end {} | relay_ok={} | client_local={} | cpu mean {cpu_mean:.0}% max5 {max5:.0}% | {}",
            r.slot, r.cell, r.client, u8::from(r.counted), u8::from(r.fresh), r.profile.name, r.seed, r.secs, r.start,
            first.map_or("none".into(), |f| f.to_string()),
            flow_text("video", v), flow_text("control", &flows[1]), flow_text("audio", &flows[2]),
            if delays.is_empty() { 0.0 } else { mean(&delays) }, v.frame_pkts.len(),
            fc_at_cut_end.map_or("n/a".into(), |c| (video_from_client_end - c).to_string()),
            if v.from_client > 0 && v.from_host > 0 { "yes" } else { "NO (a side of the video flow saw nothing: the client bypassed the relay or never connected)" },
            if local.is_some() && r.client == "sol" { client_end.unwrap_or("ran to the slot end".into()) } else { "n/a".into() },
            if loaded.is_empty() { "quiet".to_string() } else { format!("LOADED: {}", loaded.join("; ")) },
        ));
    }
    lan_close();
    lan_say("LAN RUN done");
}

#[test]
fn the_mac_plan_parses_and_its_schedule_checks() {
    let plan = "# plan (save on the PC as plan.csv): slot,start_epoch,...\n1,1060,60,1,sol,warm-cut3,loopback,0,0,6,0,0\n\n2,1099,8,0,sol,cut3,average,15,3,35,1000,1\n3,1167,8,0,ml,cut3,average,15,3,35,1000,1\n# ends at epoch 1227\n";
    let rows = parse_plan(plan).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!((rows[0].fresh, rows[0].counted, rows[0].profile.name), (true, false, "loopback"));
    assert_eq!((rows[1].slot, rows[1].start, rows[1].client.as_str(), rows[1].cell.as_str(), rows[1].profile.name, rows[1].seed, rows[1].counted), (2, 1099, "sol", "cut3", "average", 1000, true));
    assert_eq!((rows[2].client.as_str(), rows[2].cut_at, rows[2].cut_len, rows[2].secs), ("ml", 15, 3, 35));
    check_schedule(&rows).unwrap();
    // prepare, relays up, relays done
    assert_eq!(slot_times(&rows[0]), (1000, 1057, 1086));
    assert_eq!(slot_times(&rows[1]), (1091, 1096, 1154));
    // a cut is timed from the first host video datagram
    assert_eq!(cut_window(5000, &rows[1]), Some((20_000, 23_000)));
    assert_eq!(cut_window(5000, &rows[0]), None);
    let d = describe(&rows, 1000);
    assert_eq!(d.len(), 4);
    assert!(d[2].contains("blackout 3 s at first video + 15 s") && d[2].contains("close app at +91 s"), "{}", d[2]);
}

#[test]
fn the_mac_plan_refuses_what_it_cannot_run() {
    let ok = "2,1099,8,0,sol,cut3,average,15,3,35,1000,1";
    assert!(parse_plan(ok).is_ok());
    for (bad, why) in [
        ("2,1099,8,0,sol,cut3,average,15,3,35,1000", "want 12"),
        ("2,1099,8,0,sol,cut3,fast,15,3,35,1000,1", "no profile"),
        ("2,1099,8,2,sol,cut3,average,15,3,35,1000,1", "0 or 1"),
        ("2,1099,8,0,pc,cut3,average,15,3,35,1000,1", "sol or ml"),
        ("2,1099,8,0,sol,cut3,average,34,3,35,1000,1", "ends after the stream"),
        ("2,1099,3,0,sol,cut3,average,15,3,35,1000,1", "pre_s at least 4"),
        ("2,x,8,0,sol,cut3,average,15,3,35,1000,1", "not a whole number"),
        ("", "no rows"),
        ("# only a comment\n", "no rows"),
    ] {
        let e = parse_plan(bad).unwrap_err();
        assert!(e.contains(why), "{bad:?}: {e}");
    }
    let e = parse_plan(&format!("{ok}\n3,1099,8,0,ml,cut3,average,15,3,35,1000,1")).unwrap_err();
    assert!(e.contains("starts no later"), "{e}");
    // a slot that starts preparing while the one above still runs
    let rows = parse_plan(&format!("{ok}\n3,1150,8,0,ml,cut3,average,15,3,35,1000,1")).unwrap();
    assert!(check_schedule(&rows).unwrap_err().contains("slot 3 prepares at 1142 but slot 2 runs until 1154"));
}

#[test]
fn the_relays_listen_on_127_0_0_2_only_and_the_local_client_on_a_127_address() {
    assert_eq!(relay_bind(" 127.0.0.2 ").unwrap().to_string(), "127.0.0.2");
    for bad in ["127.0.0.1", "0.0.0.0", "192.0.2.7", "pc", ""] {
        assert!(relay_bind(bad).is_err(), "{bad}");
    }
    assert_eq!(local_target("1").unwrap().to_string(), "127.0.0.2");
    assert_eq!(local_target("127.0.0.3").unwrap().to_string(), "127.0.0.3");
    for bad in ["127.0.0.1", "192.0.2.7", "0", ""] {
        assert!(local_target(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_counted_window_runs_from_the_first_video_and_holds_the_cut() {
    let t = |c, h, lu, ld, b| [[c, h, lu, ld, b], [0; 5], [0; 5]];
    // a sample before the first datagram, then every second: 100 host datagrams per second, 10 % lost down, 1000 bytes per second
    let s = vec![(500, t(0, 5, 0, 0, 0)), (1000, t(0, 10, 0, 0, 0)), (2000, t(20, 110, 0, 10, 1000)), (3000, t(40, 210, 2, 20, 2000)), (4000, t(60, 310, 4, 30, 3000))];
    let r = window_rates(&s, 0, 1000, 2).unwrap(); // 1000..3000, the sample before 1000 and the one after 3000 do not count
    assert_eq!(r, Rates { span_s: 2.0, up_per_s: 20.0, down_per_s: 100.0, loss_up_pct: 5.0, loss_down_pct: 10.0, bytes_down_per_s: 1000.0 });
    // no sample near the window's end (sampling stopped early): no figure, never a shorter span
    assert!(window_rates(&s, 0, 1000, 40).is_none());
    // no sample at or before the start, or none reaching the end: no figure
    assert!(window_rates(&s, 0, 400, 2).is_none());
    assert!(window_rates(&s[..2], 0, 1000, 2).is_none());
    // the window is the stream length for a short slot, and the cut must lie inside it
    let rows = parse_plan("2,1099,8,0,sol,cut3,average,15,3,35,1000,1\n3,1200,8,0,ml,cut10,average,25,10,45,1000,1").unwrap();
    assert_eq!((window_s(&rows[0], 40), window_s(&rows[1], 40)), (33, 40));
    // an end sample 250 ms early: the rate divides by the time really between the samples
    let early = vec![(1000, t(0, 10, 0, 0, 0)), (2750, t(0, 185, 0, 0, 0))];
    let r = window_rates(&early, 0, 1000, 2).unwrap();
    assert_eq!((r.span_s, r.down_per_s), (1.75, 100.0));
    check_window(&rows, 40).unwrap();
    assert!(check_window(&rows, 30).unwrap_err().contains("slot 3"));
}

/// The relay forwards both ways, delays by the profile (a high-resolution timer: the measured delay is within a few ms of the
/// label), loses nothing on a clean path, and its per-flow counters add up. Loopback only, no lab host.
#[test]
fn the_relay_forwards_delays_and_counts() {
    use std::net::UdpSocket;
    let echo = UdpSocket::bind("127.0.0.2:45611").unwrap();
    echo.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let t = std::thread::spawn(move || {
        let mut b = [0u8; 2048];
        while !s2.load(Ordering::Relaxed) {
            if let Ok((n, from)) = echo.recv_from(&mut b) {
                let _ = echo.send_to(&b[..n], from);
            }
        }
    });
    let p = Profile { name: "test", delay_ms: 30.0, jitter_ms: 0.0, loss: netsim::Loss::None, fifo: true };
    let relay = ShapedRelay::start_on("127.0.0.1:45612".parse().unwrap(), "127.0.0.2:45611".parse().unwrap(), p, 1, Arc::new(AtomicBool::new(false)), Instant::now());
    let c = UdpSocket::bind("127.0.0.1:0").unwrap();
    c.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut rtts = Vec::new();
    for i in 0..20u8 {
        let t0 = Instant::now();
        c.send_to(&[i; 100], "127.0.0.1:45612").unwrap();
        let mut b = [0u8; 2048];
        let (n, _) = c.recv_from(&mut b).expect("the relay returned nothing");
        assert_eq!((n, b[0]), (100, i));
        rtts.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    stop.store(true, Ordering::Relaxed);
    let _ = t.join();
    let f = relay.finish();
    assert_eq!((f.from_client, f.from_host, f.lost_up, f.lost_down, f.delivered_down), (20, 20, 0, 0, 20), "{f:?}");
    let d = f.delays_down_us.iter().map(|&d| f64::from(d) / 1000.0).collect::<Vec<_>>();
    assert!(d.iter().all(|&d| (29.0..36.0).contains(&d)), "the measured delay is not the label's 30 ms: {d:?}");
    assert!(rtts.iter().all(|&r| (58.0..80.0).contains(&r)), "round trips {rtts:?}");
}

// ---------------------------------------------------------------- what each client asked the host for (from the host's debug log)

type Cfg = std::collections::BTreeMap<String, String>;

/// The configuration of the LAST session in a lab host log (debug level): the launch query's fields (no secrets), the ANNOUNCE
/// SDP attributes, the bitrate lines the host prints after it, and the capture/encoder lines of the session start.
fn host_config(log: &str) -> Cfg {
    let lines: Vec<&str> = log.lines().collect();
    let mut c = Cfg::new();
    let launch = lines.iter().rposition(|l| l.contains("DESTINATION :: /launch") || l.contains("DESTINATION :: /resume"));
    if let Some(i) = launch {
        for l in lines.iter().skip(i + 1).take(16) {
            if let Some((k, v)) = l.split_once("Debug: ").and_then(|(_, r)| r.split_once(" -- ")) {
                if !["rikey", "rikeyid", "uuid", "uniqueid", "appid", "Host", "Connection"].contains(&k) {
                    c.insert(format!("launch {k}"), v.trim().to_string());
                }
            }
        }
    }
    let Some(ann) = lines.iter().rposition(|l| l.contains("command :: ANNOUNCE")) else { return c };
    if let Some(p) = lines[..ann].iter().rposition(|l| l.contains("payload :: v=0")) {
        for (n, l) in lines[p..ann].iter().enumerate() {
            let l = if n == 0 { l.split_once("payload :: ").map_or(*l, |x| x.1) } else { l };
            if let Some(a) = l.trim().strip_prefix("a=") {
                if let Some((k, v)) = a.split_once(':') {
                    c.insert(format!("announce {k}"), v.trim().to_string());
                }
            } else if l.starts_with("m=") || l.starts_with("o=") {
                c.insert(format!("announce {}", &l[..1]), l.split_whitespace().next().unwrap_or("").to_string() + " " + l.split_whitespace().nth(2).unwrap_or(""));
            }
        }
    }
    for l in lines.iter().skip(ann + 1) {
        let t = l.split_once("]: ").map_or(*l, |x| x.1);
        for key in ["Client Requested bitrate is", "Host Streaming bitrate is", "Client configured bitrate is", "Final adjusted video encoding bitrate is", "Requested frame rate", "Color coding:", "Color depth:", "Color range:", "Client dynamicRange:", "Desktop resolution", "Display refresh rate"] {
            if let Some(v) = t.split_once(key).map(|x| x.1) {
                c.entry(format!("host {key}")).or_insert_with(|| v.trim().to_string());
            }
        }
    }
    c
}

/// Every key the two configurations do not share or give different values, one per line.
fn cfg_diff(a: &Cfg, b: &Cfg) -> Vec<String> {
    let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter().filter(|k| a.get(*k) != b.get(*k)).map(|k| format!("{k}: solclient {:?} / Moonlight {:?}", a.get(k).map_or("(absent)", |v| v), b.get(k).map_or("(absent)", |v| v))).collect()
}

fn cfg_of_file(tag: &str) -> Cfg {
    host_config(&std::fs::read_to_string(format!("{FILES}/{tag}.host.log")).unwrap_or_default())
}

#[test]
fn the_host_config_is_read_from_a_debug_log() {
    let log = "[t]: Debug: DESTINATION :: /launch\n[t]: Debug: rikey -- SECRET\n[t]: Debug: mode -- 1920x1080x60\n[t]: Debug: localAudioPlayMode -- 0\n[t]: Debug: payload :: v=0\no=x 0 14 IN IPv4 0.0.0.0\na=x-nv-video[0].packetSize:1392 \na=x-nv-vqos[0].fec.enable:1 \nt=0 0\n[t]: Debug: command :: ANNOUNCE\n[t]: Info: Client Requested bitrate is [20000kbps]\n[t]: Debug: Final adjusted video encoding bitrate is 14988 Kbps\n";
    let a = host_config(log);
    assert_eq!(a.get("launch mode").map(String::as_str), Some("1920x1080x60"));
    assert!(!a.keys().any(|k| k.contains("rikey")));
    assert_eq!(a.get("announce x-nv-video[0].packetSize").map(String::as_str), Some("1392"));
    assert_eq!(a.get("host Final adjusted video encoding bitrate is").map(String::as_str), Some("14988 Kbps"));
    let mut b = a.clone();
    b.insert("announce x-nv-video[0].packetSize".into(), "1024".into());
    b.remove("launch mode");
    let d = cfg_diff(&a, &b);
    assert_eq!(d.len(), 2, "{d:?}");
}

/// The raw UDP socket lines (address and port) the lab host holds, for the diagnosis of a relay that gets no answer.
fn host_udp_lines() -> Vec<String> {
    let pid = std::fs::read_to_string(host_pid_path()).unwrap_or_default().trim().to_string();
    let net = Command::new("netstat").args(["-ano", "-p", "UDP"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    net.lines().filter(|l| !pid.is_empty() && l.trim_end().ends_with(&pid)).map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect()
}

/// Diagnosis (H2H_DIAG_HEALTH=0 skips the direct health session first): one shaped loopback session, the host's sockets read while it runs.
#[test]
#[ignore]
fn h2h_diag() {
    let _live = live();
    let env = setup(false);
    if std::env::var("H2H_DIAG_HEALTH").map_or(true, |v| v != "0") {
        let t = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(5));
            host_udp_lines()
        });
        let o = run_arm(&env, Arm::Sol, HOST, 4, true);
        say(&format!("DIAG direct session: ended {:?}; host sockets {:?}", o.ended, t.join().unwrap()));
        keep_log("diagdirect");
    }
    let p = netsim::profile("loopback").unwrap();
    let t = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(10));
        host_udp_lines()
    });
    let secs = env_n("H2H_DIAG_SECS", 4);
    let bl: Vec<(u64, u64)> = if std::env::var("H2H_DIAG_BLACK").is_ok() { vec![(8, 3)] } else { vec![] };
    for k in 1..env_n("H2H_DIAG_REPEAT", 1) {
        let o = shaped(&env, Arm::Sol, p, secs, &bl, 0, SEED);
        say(&format!("DIAG relayed repeat {k}: ended {:?}", o.ended));
    }
    let o = shaped(&env, Arm::Sol, p, secs, &bl, 0, SEED);
    say(&format!("DIAG relayed session: ended {:?}; host sockets {:?}; flows (from host, lost down, from client, lost up) {:?}", o.ended, t.join().unwrap(), o.flows.iter().map(|f| (f.from_host, f.lost_down, f.from_client, f.lost_up)).collect::<Vec<_>>()));
    keep_log("diag");
}

/// The relay at ZERO impairment against a direct session, 60 s each, alternating (H2H_N pairs, default 2): the numbers must match
/// within noise before any relayed figure means anything.
#[test]
#[ignore]
fn h2h_zero() {
    let _live = live();
    let env = ready(false);
    let p = netsim::profile("loopback").unwrap();
    let (n, secs) = (env_n("H2H_N", 2), env_n("H2H_SECS", 60));
    let mut ms: [Vec<(M, f64)>; 2] = [Vec::new(), Vec::new()];
    for rep in 0..n {
        let o = run_arm(&env, Arm::Sol, HOST, secs, true);
        if let Some(m) = record(&format!("zero-impairment DIRECT #{rep}"), Arm::Sol, &o) {
            say(&format!("DIRECT #{rep} client counters [{}]", o.counters));
            ms[0].push((m, 0.0));
        }
        let o = shaped(&env, Arm::Sol, p, secs, &[], 0, SEED + rep * 1000);
        if let Some(m) = record(&format!("zero-impairment RELAYED #{rep}"), Arm::Sol, &o) {
            ms[1].push((m, o.added_ms()));
        }
        say(&relay_line("zero-impairment RELAYED", &[&o]));
    }
    say("ZERO-IMPAIRMENT PROOF: 'solclient' column = direct, 'Moonlight' column = relayed (same client, solclient, both)");
    table("zero impairment, direct vs relayed (same client)", &ms);
}

/// The relay at zero impairment, 5 sessions in a row through `shaped`: a fresh launch, two resumes, a fresh launch, a resume. A
/// session is left running for the next one to resume by killing its client (`play` always quits at its end). Every one must
/// show pictures. Before each, the host's HTTPS serverinfo is timed and says what runs (non-zero: the client resumes); after each,
/// the connect time and the host's log lines from the request to the client connected. H2H_SECS measured seconds each (default 10).
#[test]
#[ignore]
fn h2h_relay_proof() {
    let _live = live();
    let env = setup(false);
    let p = netsim::profile("loopback").unwrap();
    let secs = env_n("H2H_SECS", 10);
    let log = || std::fs::read(r"E:\solinear-lab-host\apollo.log").unwrap_or_default();
    let mut bad = Vec::new();
    // (kill the client: no quit, the next session resumes; close the host's app after)
    for (i, (kill, close_after)) in [(true, false), (true, false), (false, true), (true, false), (false, true)].into_iter().enumerate() {
        let t = Instant::now();
        let running = solclient::http::Net::paired("127.0.0.1", 63989, &env.state_dir).and_then(|(mut n, uid)| solclient::serverinfo::fetch(&mut n, true, &uid, &mut rand::thread_rng()));
        let probe_ms = t.elapsed().as_millis();
        let kind = match &running {
            Ok(info) if info.current_game != 0 => "resume",
            Ok(_) => "fresh launch",
            Err(_) => "unknown",
        };
        if kill {
            std::env::set_var("H2H_CLIENT_SECS", (secs + 120).to_string()); // outlives run_arm's wait: killed, no quit
        } else {
            std::env::remove_var("H2H_CLIENT_SECS");
        }
        let at = log().len();
        let spawn_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
        KEEP_SESSION.store(!close_after, Ordering::Relaxed);
        let o = shaped(&env, Arm::Sol, p, secs, &[], 0, SEED + i as u64 * 1000);
        let full = log();
        let host = String::from_utf8_lossy(&full[at.min(full.len())..]).into_owned();
        say(&format!("RELAY PROOF #{i} probe: HTTPS serverinfo took {probe_ms} ms, current game {:?}", running.as_ref().map(|i| i.current_game).map_err(|e| e.to_string())));
        let m = record(&format!("relay proof #{i} ({kind})"), Arm::Sol, &o);
        let steps: Vec<&str> = host.lines().filter(|l| ["Display mode for client", "No commands configured", "New streaming session", "Session resuming", "CLIENT CONNECTED", "Ping Timeout", "Not getting current display"].iter().any(|k| l.contains(k))).collect();
        let err = std::fs::read_to_string(format!("{FILES}/{}.err", o.files)).unwrap_or_default();
        say(&format!("RELAY PROOF #{i} {kind}: pictures {}, connect {:.0} ms, spawned at unix ms {spawn_ms}; flows (from host, from client) {:?}; client stderr: {}; host: {}", m.as_ref().map_or(0, |m| m.fresh), o.connect_ms(), o.flows.iter().map(|f| (f.from_host, f.from_client)).collect::<Vec<_>>(), err.trim().replace('\n', " / "), steps.join(" / ")));
        if m.is_none_or(|m| m.fresh < 50) {
            bad.push(i);
        }
    }
    assert!(bad.is_empty(), "relayed sessions without pictures: {bad:?}");
}
