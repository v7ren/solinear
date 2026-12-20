//! Live tests of the reconnect and the automatic bitrate against the portable lab Apollo (E:\solinear-lab-host). SECONDARY monitor, view-only
//! (no input permission, nothing sent), muted. One at a time, and never while `--test lab` runs (same host, same scratch folder):
//! The lab conf needs its `output_name` line (the host captures the secondary). `--release` for both: test 3 looks for bench_pattern.exe beside its own profile.
//!   cargo build --offline --release --examples
//!   cargo test --offline --release --test reconnect reconnects_after_a_blackout -- --ignored --nocapture
//!   cargo test --offline --release --test reconnect a_host_side_quit_ends_the_stream_without_a_reconnect -- --ignored --nocapture
//!   cargo test --offline --release --test reconnect bitrate_auto_steps_down_under_loss -- --ignored --nocapture
#![cfg(windows)]
mod common;
use common::*;
use rand::SeedableRng;
use solclient::http::Net;
use solclient::identity::Identity;
use solclient::serverinfo::{self, ServerInfo};
use solclient::stream::{Flow, Via};
use solclient::win::play::tries;
use solclient::{pair::pair, slot};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// The lab helpers below are copies of the ones in tests/lab.rs (others are editing that file; move both to tests/common when it is quiet).

const UI: &str = "https://127.0.0.1:63990";
/// The live tests share one host and one scratch folder: one at a time, so `--ignored` may run them all.
static LIVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
const TMP: &str = "E:/solinear-build/tmp/solclient-lab";

fn host_cmd(cmd: &str) -> Command {
    let mut c = Command::new("powershell");
    c.args(["-NoProfile", "-File", r"E:\solinear-lab-host\run.ps1", cmd]);
    c
}

fn host_script(cmd: &str) {
    host_cmd(cmd).output().unwrap();
}

fn curl_cmd(jar_flag: &str, path: &str, json: &str) -> Command {
    let mut c = Command::new("curl.exe");
    c.args(["-sk", jar_flag, &format!("{TMP}/jar"), "-H", "Content-Type: application/json", "-d", json, &format!("{UI}{path}")]);
    c
}

fn curl(jar_flag: &str, path: &str, json: &str) -> String {
    String::from_utf8_lossy(&curl_cmd(jar_flag, path, json).output().unwrap().stdout).into_owned()
}

/// Stops the host and leaves it with no paired clients, however the test ends.
struct Lab;
impl Drop for Lab {
    fn drop(&mut self) {
        // Nothing in here may panic: a step that fails must not skip the stop (and a panic while a failed test unwinds aborts the process).
        if std::path::Path::new(&format!("{TMP}/jar")).exists() {
            let _ = curl_cmd("-b", "/api/apps/close", "{}").output(); // a kept host must not be left streaming
            common::livehost::unpair_own(&format!("{TMP}/jar"));
        }
        if std::env::var_os("SOLCLIENT_LAB_KEEP").is_none() {
            let _ = host_cmd("stop").output();
        }
        let _ = std::fs::remove_dir_all(TMP);
    }
}

/// The lab host's pid file names a live sunshine.exe.
fn host_alive() -> bool {
    let pid = std::fs::read_to_string(r"E:\solinear-lab-host\pid").unwrap_or_default();
    if pid.trim().is_empty() {
        return true; // unknown is not "dead": no retry
    }
    let out = Command::new("tasklist").args(["/NH", "/FI", &format!("PID eq {}", pid.trim())]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains("sunshine.exe")
}

const LAB_CONF: &str = r"E:\solinear-lab-host\sunshine.conf";

/// The lab host captures the secondary monitor when the conf has an `output_name` line, else the primary. A test whose
/// own windows are on the other monitor would measure or show the wrong picture without any error, so it refuses.
/// An inline comment (`output_name = # x`) is not guessed at: it counts as a value.
fn check_output_name(conf: &str, windows_on_secondary: bool) -> Result<(), String> {
    let conf = conf.trim_start_matches('\u{feff}'); // an editor's BOM
    let set = conf.lines().any(|l| l.split_once('=').is_some_and(|(k, v)| !l.trim_start().starts_with('#') && k.trim() == "output_name" && !v.trim().is_empty()));
    match (set, windows_on_secondary) {
        (true, false) => Err(format!("the lab host captures the secondary (output_name in {LAB_CONF}) but this test puts its windows on the primary: it needs the owner's opt-in (SOLCLIENT_LAB_PRIMARY=1) and a lab conf without output_name")),
        (false, true) => Err(format!("the lab host captures the primary (no output_name in {LAB_CONF}) but this test puts its windows on the secondary: add output_name = <the secondary's device id>, see NOTES 'Demo stream on the secondary monitor'")),
        _ => Ok(()),
    }
}

/// Call before the host starts.
fn guard_monitor(windows_on_secondary: bool) {
    if !windows_on_secondary {
        assert!(std::env::var_os("SOLCLIENT_LAB_PRIMARY").is_some_and(|v| v == "1"), "this test puts windows on the PRIMARY monitor and starts Moonlight, which is not muted from its first sample; nothing runs there unless the owner asks: set SOLCLIENT_LAB_PRIMARY=1");
    }
    let conf = std::fs::read_to_string(LAB_CONF).unwrap_or_default();
    check_output_name(&conf, windows_on_secondary).unwrap_or_else(|e| panic!("{e}"));
}

type Paired = (Recorder<Net>, Identity, ServerInfo, Vec<u8>, rand_chacha::ChaCha8Rng);

/// Starts the host, waits until it answers, pairs. Err carries the reason and whether it was phase 4 that failed.
fn start_and_pair() -> Result<Paired, (String, bool)> {
    // SOLCLIENT_LAB_KEEP=1 leaves the host running after a test and lets the next one use it (stop it with run.ps1 stop).
    let pid = std::fs::read_to_string(r"E:\solinear-lab-host\pid").unwrap_or_default();
    if std::env::var_os("SOLCLIENT_LAB_KEEP").is_none() || pid.trim().is_empty() || !host_alive() {
        host_script("start");
    }
    let mut net = Net::new("127.0.0.1", 63989, 63984);
    let t0 = Instant::now();
    let info = loop {
        match serverinfo::fetch(&mut net, false, "0123456789ABCDEF", &mut rand::thread_rng()) {
            Ok(i) => break i,
            Err(e) if t0.elapsed() > Duration::from_secs(40) => return Err((format!("lab host did not come up: {e}"), false)),
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    };
    assert_eq!(info.https_port, 63984);

    let id = Identity::load_or_create(&std::path::Path::new(TMP).join("identity")).unwrap();
    net.identity = Some(id.clone());

    // Phase 1 blocks until a "person" types the PIN: here, the web API from a second thread.
    let typer = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(1500));
        curl("-c", "/api/login", r#"{"username":"lab","password":"labpass123"}"#);
        // A client left by a killed run would make ours "not the first", so it could not launch (403).
        common::livehost::unpair_own(&format!("{TMP}/jar"));
        let before = common::livehost::listed_uuids(&format!("{TMP}/jar"));
        for _ in 0..10 {
            let r = curl("-b", "/api/pin", &format!(r#"{{"pin":"{PIN}","name":"solclient-test"}}"#));
            if r.contains("true") {
                return (true, before);
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        (false, before)
    });

    let mut rec = Recorder { inner: net, log: Vec::new() };
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(SEED);
    let host_cert = pair(&mut rec, &id, PIN, &mut rng);
    let (typed, before) = typer.join().unwrap();
    common::livehost::record_own(&format!("{TMP}/jar"), &before);
    // The recorder logs answered requests only, so phase 4 failed when phase 3 is the last one logged.
    let host_cert = host_cert.map_err(|e| (e.to_string(), rec.log.last().is_some_and(|x| x.1.contains("phrase=serverchallengeresp"))))?;
    assert!(typed, "the host never accepted the PIN");
    Ok((rec, id, info, host_cert, rng))
}

/// Apollo (SPEC pairing 6.3) crashes at the end of some pairings (5 of 30 measured): phase 4 is reset and the process
/// is gone. Only that case gets another go (3 tries in all); any other failure fails the test.
fn pair_with_retry() -> Paired {
    let mut tries = 1;
    let retries: u32 = std::env::var("SOLCLIENT_LAB_RETRIES").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    loop {
        match start_and_pair() {
            Err((e, true)) if tries < retries && !host_alive() => {
                eprintln!("the lab host crashed while pairing ({e}): the known Apollo phase 4 crash, starting it again");
                tries += 1;
            }
            r => break r.map_err(|e| e.0).unwrap(),
        }
    }
}

/// `curl` with no body (GET) and the lab login cookie.
fn curl_get(path: &str) -> String {
    let out = Command::new("curl.exe").args(["-sk", "-b", &format!("{TMP}/jar"), &format!("{UI}{path}")]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// List, view and launch; none of the input bits (controller, touch, pen, mouse, keyboard = bits 8..=12). Apollo's input
/// path drops everything from a session whose client has no input bit.
const NO_INPUT: u32 = 0x0700_0000;

/// The paired clients of the host as the web API lists them: one `{...}` text per client (flat objects only).
fn clients() -> Vec<String> {
    let list = curl_get("/api/clients/list");
    let from = list.find("\"named_certs\":[").expect(&list) + 15;
    let body = &list[from..from + list[from..].find(']').unwrap()];
    assert!(!body.contains("\"do\"") && !body.contains("\"undo\""), "a client with commands: cannot echo it: {body}");
    body.split("},{").map(|o| o.trim_matches(['{', '}']).to_string()).filter(|o| !o.is_empty()).map(|o| format!("{{{o}}}")).collect()
}

/// A client's `"key":"text"` or `"key":number`.
fn field(client: &str, key: &str) -> String {
    let i = client.find(&format!("\"{key}\":")).unwrap() + key.len() + 3;
    client[i..].split([',', '}']).next().unwrap().trim_matches('"').to_string()
}

/// Takes the input bits away from every paired client (the update overwrites the fields it is given, so each client is
/// sent back as listed with only `perm` changed), reads the list again and PANICS unless every client in `names` is there
/// with exactly `NO_INPUT`: nothing may stream before this has held.
fn restrict_clients(names: &[&str]) {
    for c in clients() {
        let i = c.find("\"perm\":").unwrap() + 7;
        let j = i + c[i..].find([',', '}']).unwrap();
        let body = format!("{}{NO_INPUT}{}", &c[..i], &c[j..]);
        assert!(curl("-b", "/api/clients/update", &body).contains("true"), "update refused: {body}");
    }
    check_no_input(names);
    eprintln!("input permission off for {names:?}: every listed perm is {NO_INPUT:#x} (bits 8-12 are 0)");
}

/// PANICS unless every client the host lists (not only `names`) has exactly `NO_INPUT` and every name in `names` is listed.
fn check_no_input(names: &[&str]) {
    let after = clients();
    for n in names {
        assert!(after.iter().any(|c| field(c, "name") == *n), "{n} is not paired: {after:?}");
    }
    for c in &after {
        let perm: u32 = field(c, "perm").parse().unwrap();
        assert!(perm == NO_INPUT && perm & 0x1F00 == 0, "{}: perm {perm:#x}, input bits not off", field(c, "name"));
    }
}

/// Pairs with the lab host and returns a slot Config for the SECONDARY monitor (1920x1080 at 60, muted, no input of any kind). Call guard_monitor first.
fn lab_slot_config() -> solclient::slot::Config {
    let (rec, _, info, host_cert, _) = pair_with_retry();
    restrict_clients(&["solclient-test"]); // asserts the permissions itself
    let dir = std::path::Path::new(TMP).join("identity");
    solclient::identity::save_host_cert(&dir, &info.uniqueid, &host_cert).unwrap();
    drop(rec);
    solclient::slot::Config { host: "127.0.0.1".into(), port: 63989, state_dir: Some(dir), size: (1920, 1080), fps: 60, secondary: true, muted: true, volume: Some(0.0), send_input: false, capture_system_keys: false, ..Default::default() }
}

/// The host's own running-app field (`current_game`), None while it does not answer (it is slow while it tears a session down).
fn running_app(dir: &std::path::Path) -> Option<u32> {
    let (mut net, uid) = Net::paired("127.0.0.1", 63989, dir).ok()?;
    serverinfo::fetch(&mut net, true, &uid, &mut rand::thread_rng()).ok().map(|i| i.current_game)
}

/// Polls `running_app` until it is `want_zero` (or non-zero), at most 40 s; returns the last value seen.
fn wait_running_app(dir: &std::path::Path, want_zero: bool) -> Option<u32> {
    let t = Instant::now();
    loop {
        let g = running_app(dir);
        if g.is_some_and(|g| (g == 0) == want_zero) || t.elapsed() > Duration::from_secs(40) {
            return g;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// What the host's log said since byte `from` about the bitrate it was asked for and streams at.
fn host_bitrate_lines(from: u64) -> String {
    let log = std::fs::read(r"E:\solinear-lab-host\apollo.log").unwrap_or_default();
    let tail = String::from_utf8_lossy(&log[(from as usize).min(log.len())..]).into_owned();
    tail.lines().filter(|l| l.to_lowercase().contains("bitrate")).map(|l| l.split("]: ").last().unwrap_or(l).trim().to_string()).collect::<Vec<_>>().join(" | ")
}

/// The pattern program's noise over the SECONDARY monitor (hard to compress: frames of many packets, so lost packets cost frames); killed when dropped.
struct Noise(std::process::Child);

impl Noise {
    fn start(secs: u64) -> Noise {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples").join("bench_pattern.exe");
        assert!(exe.exists(), "build the examples first");
        Noise(Command::new(exe).args(["--seconds", &secs.to_string(), "--monitor", "secondary", "--noise"]).stdout(std::process::Stdio::null()).spawn().unwrap())
    }
}

impl Drop for Noise {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Every UDP flow of a stream (control too) through a loopback relay of its own, at the start and at each reopen; all share `blackout`.
/// `loss`: the share of video and audio datagrams dropped on the way to the client.
fn relays(blackout: &Arc<AtomicBool>, loss: f64) -> (Via, Arc<Mutex<Vec<Relay>>>) {
    let (made, blackout) = (Arc::new(Mutex::new(Vec::<Relay>::new())), blackout.clone());
    let made2 = made.clone();
    let via: Via = Arc::new(move |flow, host| {
        let mut made = made2.lock().unwrap();
        let mut impair = Impair::new(SEED + made.len() as u64, if flow == Flow::Control { 0.0 } else { loss }, 0.0, 0);
        impair.blackout = blackout.clone();
        made.push(Relay::start(host, impair, Duration::ZERO));
        made.last().unwrap().addr
    });
    (via, made)
}

/// One stream through `slot::play_session` (the one play path) on a thread of its own, its UDP flows through `via`, while `during` runs here.
/// What the stream reported, and how many reopen tries it started.
fn play(cfg: slot::Config, via: Option<Via>, during: impl FnOnce()) -> (solclient::Result<solclient::win::play::Stats>, u64) {
    let (mut net, uid) = Net::paired("127.0.0.1", 63989, cfg.state_dir.as_ref().unwrap()).unwrap();
    let before = tries();
    let stream = std::thread::spawn(move || slot::play_session(&cfg, &slot::Extras { via, ..Default::default() }, None, None, &mut net, &uid).map(|p| p.play));
    during();
    let r = stream.join().unwrap();
    (r, tries() - before)
}

fn live_start() -> std::sync::MutexGuard<'static, ()> {
    let live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    live
}

#[test]
fn reconnect_is_off_and_the_bitrate_fixed_unless_asked() {
    let cfg = slot::Config { host: "h".into(), muted: true, volume: Some(0.0), ..Default::default() };
    assert!(!cfg.reconnect && !cfg.bitrate_auto && cfg.bitrate_kbps.is_none(), "reconnect stays off until the live tests here have passed");
    assert_eq!(slot::effective_bitrate(&cfg), 10_000, "the figure a stream asks for is the one it always was");
    assert!(slot::check(&slot::Config { bitrate_auto: true, reconnect: true, ..cfg }).is_ok());
}

/// The switch test (1) rests on, without a host: while `blackout` is on nothing passes the relay in either direction, and it passes again after.
#[test]
fn a_blackout_stops_a_relay_both_ways_and_ends() {
    use std::net::UdpSocket;
    let (host, client) = (UdpSocket::bind("127.0.0.1:0").unwrap(), UdpSocket::bind("127.0.0.1:0").unwrap());
    let blackout = Arc::new(AtomicBool::new(false));
    let (via, made) = relays(&blackout, 0.0);
    let relay = via(Flow::Control, host.local_addr().unwrap());
    // What must arrive gets 5 s (a busy PC), what must not gets 300 ms.
    let recv = |s: &UdpSocket, passes: bool| {
        s.set_read_timeout(Some(Duration::from_millis(if passes { 5_000 } else { 300 }))).unwrap();
        s.recv_from(&mut [0u8; 8])
    };
    // (blackout, a datagram passes)
    for (dark, passes) in [(false, true), (true, false), (false, true)] {
        blackout.store(dark, Ordering::Relaxed);
        client.send_to(b"up", relay).unwrap();
        let up = recv(&host, passes);
        assert_eq!(up.is_ok(), passes, "client to host, blackout {dark}: {up:?}");
        if let Ok((_, from)) = up {
            host.send_to(b"down", from).unwrap();
            assert_eq!(recv(&client, true).unwrap().0, 4);
            blackout.store(true, Ordering::Relaxed);
            host.send_to(b"down", from).unwrap();
            assert!(recv(&client, false).is_err(), "host to client in a blackout");
        }
    }
    assert_eq!(made.lock().unwrap().len(), 1);
}

/// (1) A network that is away twice: 1080p60 with control, video and audio through relays that drop everything, both ways (HTTPS and RTSP stay
/// direct). A 3 s cut (second 10 to 13) is shorter than `reconnect::RESUME_AFTER_MS`: the old stream carries on, NO reconnect. A 12 s cut (second
/// 25 to 37) outlasts the old stream (10 s): the stream must come back by itself, one reconnect, counted at the first picture presented after
/// it. Prints the time to recover (last picture before to first picture after).
#[test]
#[ignore]
fn reconnects_after_a_blackout() {
    let _live = live_start();
    let _lab = Lab;
    let cfg = lab_slot_config();
    let blackout = Arc::new(AtomicBool::new(false));
    let (via, made) = relays(&blackout, 0.0);
    let (r, tries) = play(slot::Config { reconnect: true, seconds: Some(60), ..cfg }, Some(via), || {
        std::thread::sleep(Duration::from_secs(10));
        blackout.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_secs(3));
        blackout.store(false, Ordering::Relaxed);
        std::thread::sleep(Duration::from_secs(12));
        blackout.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_secs(12));
        blackout.store(false, Ordering::Relaxed);
    });
    let st = r.unwrap_or_else(|e| panic!("the stream did not survive the blackout: {e}"));
    eprintln!("BLACKOUT 3 s and 12 s: reconnects {}, time to recover {} ms (last picture before to first picture after), reopen tries {tries}, relays made {} (3 per open), presented {}, decoded {}", st.link.reconnects, st.link.lost_ms, made.lock().unwrap().len(), st.presented, st.decoded);
    assert_eq!(st.link.reconnects, 1, "the 3 s cut must cost no reconnect, the 12 s cut one: {:?}", st.link);
    assert!(tries == 1 && made.lock().unwrap().len() == 6 && st.link.lost_ms >= 11_900 && st.link.lost_ms < 30_000, "tries {tries}, relays {}, {:?}", made.lock().unwrap().len(), st.link);
    assert!(st.presented > 300, "few pictures for 45 s of stream: {}", st.presented);
}

/// (2) The app is closed ON THE HOST (its web UI's close, what a user quitting there does) 10 s into a stream: the stream must end with the
/// host's termination as its error, soon, with NO reopen try, and the host runs nothing after.
#[test]
#[ignore]
fn a_host_side_quit_ends_the_stream_without_a_reconnect() {
    let _live = live_start();
    let _lab = Lab;
    let cfg = lab_slot_config();
    let dir = cfg.state_dir.clone().unwrap();
    let quit_at = std::cell::Cell::new(Instant::now());
    let (r, tries) = play(slot::Config { reconnect: true, seconds: Some(60), ..cfg }, None, || {
        std::thread::sleep(Duration::from_secs(10));
        quit_at.set(Instant::now());
        eprintln!("HOST QUIT: the host's answer to the close: {}", curl("-b", "/api/apps/close", "{}"));
    });
    let took = quit_at.get().elapsed();
    let e = r.expect_err("the stream went on after the host closed the app").to_string();
    eprintln!("HOST QUIT: the stream ended {:.1} s after the close with: {e}; reopen tries {tries}", took.as_secs_f64());
    assert!(e.contains("host terminated the stream"), "not the host's termination: {e}");
    assert_eq!(tries, 0, "a reconnect was tried after the host ended the session");
    assert!(took < Duration::from_secs(20), "{took:?}");
    assert_eq!(wait_running_app(&dir, true), Some(0), "an app is still running on the host");
}

/// (3) Automatic bitrate on a link that loses 10% of the video and audio datagrams (control clean), with noise on the captured monitor so
/// that frames are many packets: within 60 s the bitrate must step down from 10000 at least once, the host's log must show the new figure
/// (the step really reached it), and pictures must go on after the step (a step is counted at its first picture).
#[test]
#[ignore]
fn bitrate_auto_steps_down_under_loss() {
    let _live = live_start();
    let _lab = Lab;
    let cfg = lab_slot_config();
    let _noise = Noise::start(180);
    std::thread::sleep(Duration::from_millis(1500));
    let log_at = std::fs::metadata(r"E:\solinear-lab-host\apollo.log").map(|m| m.len()).unwrap_or(0);
    let (via, _made) = relays(&Arc::default(), 0.10);
    // `reconnect` stays off: a step whose reopen fails then ends the stream with that error, and the test shows it (no 30 s of retries over it).
    let (r, tries) = play(slot::Config { bitrate_kbps: Some(10_000), bitrate_auto: true, seconds: Some(60), ..cfg }, Some(via), || {});
    let log = host_bitrate_lines(log_at);
    let st = r.unwrap_or_else(|e| panic!("the stream ended with an error: {e}; host log: [{log}]"));
    eprintln!("AUTO BITRATE at 10% loss: {:?}, ended on {:?} kbit/s, reopen tries {tries}, presented {}, decoded {}; host log: [{log}]", st.link, st.auto_kbps, st.presented, st.decoded);
    assert!(st.link.steps >= 1 && st.auto_kbps.is_some_and(|k| k < 10_000), "no step down: {:?}, {:?}", st.link, st.auto_kbps);
    assert!(log.contains("7000"), "the host's log does not show the first step's 7000 kbit/s: [{log}]");
    assert!(st.presented > 300, "few pictures for 60 s of stream: {}", st.presented);
}
