//! Live test against the portable lab Apollo (E:\solinear-lab-host). Run with:
//!   SOLCLIENT_RECORD=1 cargo test --test lab -- --ignored
mod common;
use common::*;
use rand::SeedableRng;
use solclient::http::Net;
use solclient::identity::Identity;
use solclient::serverinfo::ServerInfo;
use solclient::session::{self, StreamConfig};
use solclient::audio::{self, AudioPacket, AudioQueue};
use solclient::ogg::OggOpus;
use solclient::stream::{Output, Stream};
use solclient::video::{Frame, Stats};
use solclient::{apps, pair::pair, rtsp, serverinfo, stream};
use std::net::SocketAddr;
use std::process::Command;
use std::time::{Duration, Instant};

const UI: &str = "https://127.0.0.1:63990";
/// The live tests share one host and one scratch folder: one at a time, so `--ignored` may run them all.
static LIVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
const TMP: &str = "E:/solinear-build/tmp/solclient-lab";

fn frame_of(d: &[u8]) -> u32 {
    u32::from_le_bytes(d[20..24].try_into().unwrap())
}

fn host_script(cmd: &str) {
    Command::new("powershell").args(["-NoProfile", "-File", r"E:\solinear-lab-host\run.ps1", cmd]).output().unwrap();
}

fn curl(jar_flag: &str, path: &str, json: &str) -> String {
    let out = Command::new("curl.exe")
        .args(["-sk", jar_flag, &format!("{TMP}/jar"), "-H", "Content-Type: application/json", "-d", json, &format!("{UI}{path}")])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Stops the host and leaves it with no paired clients, however the test ends.
struct Lab;
impl Drop for Lab {
    fn drop(&mut self) {
        if std::path::Path::new(&format!("{TMP}/jar")).exists() {
            curl("-b", "/api/apps/close", "{}"); // a kept host must not be left streaming
            curl("-b", "/api/clients/unpair-all", "{}");
        }
        if std::env::var_os("SOLCLIENT_LAB_KEEP").is_none() {
            host_script("stop");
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

#[test]
fn the_conf_guard_reads_output_name_like_the_host() {
    let on = "min_log_level = info\noutput_name = {0a1b2c3d}\n";
    assert!(check_output_name(on, true).is_ok() && check_output_name(on, false).is_err());
    assert!(check_output_name("\u{feff}output_name = {x}", true).is_ok(), "BOM");
    assert!(check_output_name("output_name={x}", true).is_ok() && check_output_name("  output_name   =   {x}  ", true).is_ok());
    for off in ["", "min_log_level = info\n", "# output_name = {x}\n", "  # output_name = {x}", "output_name =\n", "my_output_name = {x}"] {
        assert!(check_output_name(off, false).is_ok() && check_output_name(off, true).is_err(), "{off:?}");
    }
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
        curl("-b", "/api/clients/unpair-all", "{}");
        for _ in 0..10 {
            let r = curl("-b", "/api/pin", &format!(r#"{{"pin":"{PIN}","name":"solclient-test"}}"#));
            if r.contains("true") {
                return true;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        false
    });

    let mut rec = Recorder { inner: net, log: Vec::new() };
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(SEED);
    let host_cert = pair(&mut rec, &id, PIN, &mut rng);
    let typed = typer.join().unwrap();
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

#[test]
#[ignore]
fn pair_with_lab_host() {
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    tone_enabled(); // refuses before anything starts
    guard_monitor(false); // its play phase opens a window
    let _lab = Lab;
    let (mut rec, id, info, host_cert, mut rng) = pair_with_retry();
    let id_dir = std::path::Path::new(TMP).join("identity");

    let net = &mut rec.inner;
    let after = serverinfo::fetch(net, true, &id.uniqueid, &mut rng).unwrap();
    assert!(after.paired, "host does not report us as paired over HTTPS");
    assert_eq!(after.uniqueid, info.uniqueid);

    let mut apps_rec = Recorder { inner: rec.inner, log: Vec::new() };
    let out = apps_scenario(&mut apps_rec, &id.uniqueid).unwrap();
    assert!(out.apps.iter().any(|a| a.title == "Desktop"));
    assert!(out.session.rtsp_url.starts_with("rtsp://"), "{}", out.session.rtsp_url);
    assert_ne!(out.during.current_game, 0, "no current game after launch");
    assert_eq!(out.after.current_game, 0, "app still running after quit");

    // Second session: the same seeded key as the first, then RTSP, control and video for ~3 s.
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(SEED);
    let net = &mut apps_rec.inner;
    let list = apps::list(net, &id.uniqueid, &mut rng).unwrap();
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    let session = session::start(net, &id.uniqueid, apps::find(&list, "Desktop").unwrap(), &cfg, &mut rng).unwrap();
    let mut link = RtspRecorder { inner: rtsp::Tcp::new(&session.rtsp_url).unwrap(), log: Vec::new() };
    let stream = stream::open(&mut link, &session, &cfg).unwrap();
    let n = &stream.negotiated;
    eprintln!("negotiated: ports a{} v{} c{} enc {}/{}/{}", n.audio_port, n.video_port, n.control_port, n.encryption_supported, n.encryption_requested, n.encryption_enabled);
    let secs = std::env::var("SOLCLIENT_LAB_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(4);
    let run = drive(stream, secs);
    session::quit(net, &id.uniqueid, &mut rng).unwrap();
    assert_eq!(serverinfo::fetch(net, true, &id.uniqueid, &mut rng).unwrap().current_game, 0, "app still running after quit");
    eprintln!(
        "video: {:?} in {secs} s, {} datagrams, {} bytes, first frame {} bytes, largest {}",
        run.stats,
        run.video_tap.len(),
        run.frames.iter().map(|f| f.data.len()).sum::<usize>(),
        run.frames[0].data.len(),
        run.frames.iter().map(|f| f.data.len()).max().unwrap()
    );
    check_stream(&run.frames, secs);
    if tone_enabled() {
        eprintln!("audio (encrypted): {:?}, {} datagrams", run.audio_stats, run.audio_tap.len());
        check_audio(&run.audio, "lab.opus");
        let (blocks, rebuilt) = audio_fec_cross_check(&run.audio_tap, Some((session.key, session.key_id)));
        eprintln!("audio FEC cross-check: {blocks} blocks of the live stream, {rebuilt} data packets dropped and rebuilt byte for byte from the host's parity");
        assert!(blocks >= 3 && rebuilt >= 3);
    } else {
        eprintln!("audio checks skipped: no test plays the tone (the owner's PC must stay silent); live audio is checked by the owner by hand");
    }
    // The same again with audio encryption off (the host takes both).
    let plain = StreamConfig { audio_encryption: false, ..cfg };
    let session2 = session::start(net, &id.uniqueid, apps::find(&list, "Desktop").unwrap(), &plain, &mut rng).unwrap();
    let run2 = drive(stream::open(&mut rtsp::Tcp::new(&session2.rtsp_url).unwrap(), &session2, &plain).unwrap(), 3);
    session::quit(net, &id.uniqueid, &mut rng).unwrap();
    if tone_enabled() {
        eprintln!("audio (plain): {:?}", run2.audio_stats);
        check_audio(&run2.audio, "lab-plain.opus");
        let (blocks, rebuilt) = audio_fec_cross_check(&run2.audio_tap, None);
        eprintln!("audio FEC cross-check (plain): {blocks} blocks, {rebuilt} packets rebuilt");
    }
    // The proof that our matrix is the host's: rebuild real blocks (the 720p IDR frame is ~10 data packets) from the host's parity.
    // The capture may end inside a frame, with its parity not yet received: leave that frame out.
    let last = frame_of(run.video_tap.last().unwrap());
    let (n, lost) = fec_cross_check(&run.video_tap.iter().filter(|d| frame_of(d) != last).cloned().collect::<Vec<_>>());
    eprintln!("FEC cross-check: {n} frames of the live stream rebuilt byte for byte with {lost} data packets dropped and recovered");
    assert!(n >= 1 && lost >= 1);

    #[cfg(windows)]
    play_phase(net, &id.uniqueid, &list, &cfg, &mut rng);

    if std::env::var_os("SOLCLIENT_RECORD").is_some() {
        write_exchanges(&apps_fixtures(), &apps_rec.log);
        write_rtsp(&rtsp_fixtures(), &link.log);
        write_control(&control_fixtures(), &run.control_tap, &session.key);
        // A silent host sends no audio: without the tone the committed audio fixture is kept, not overwritten.
        if tone_enabled() {
            write_audio_fixture(&run.audio_tap, &session.key, session.key_id);
        }
        let dir = fixtures();
        write_exchanges(&dir, &rec.log);
        for f in ["client.key", "client.pem", "id"] {
            std::fs::copy(id_dir.join(f), dir.join(f)).unwrap();
        }
        std::fs::write(dir.join("host.pem"), &host_cert).unwrap();
    }
}

/// The cover picture of an app over HTTPS: PNG bytes, whatever the app. No window, no sound.
#[test]
#[ignore]
fn box_art_from_lab_host() {
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    let _lab = Lab;
    let (mut rec, id, _info, _cert, mut rng) = pair_with_retry();
    let list = apps::list(&mut rec.inner, &id.uniqueid, &mut rng).unwrap();
    let app = apps::find(&list, "Desktop").unwrap();
    let png = solclient::http::Transport::get(&mut rec.inner, true, &apps::asset_path(&id.uniqueid, app.id, &mut rng)).unwrap();
    apps::check_png(&png).unwrap();
    let https = serverinfo::fetch(&mut rec.inner, true, &id.uniqueid, &mut rng).unwrap();
    // The loopback-only lab host reports zeros over HTTPS too, so the address `wake` saves is not proven here: only printed.
    eprintln!("BOX ART: {} byte PNG; MAC over HTTPS: {:?}", png.len(), solclient::wake::parse_mac(&https.mac));
}

/// Video and audio through a lossy relay (control stays direct), 5 s per setting, one host start for all. Run it alone:
///   cargo test --test lab loss_through_relay -- --ignored --nocapture
/// (it waits for the other live test, which uses the same host). No video is kept. The host sends no audio while
/// nothing plays and the tone is not allowed, so the audio columns are 0.
#[test]
#[ignore]
fn loss_through_relay() {
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    tone_enabled(); // refuses before the host starts
    let _lab = Lab;
    let (mut rec, id, _, _, mut rng) = pair_with_retry();
    let net = &mut rec.inner;
    let list = apps::list(net, &id.uniqueid, &mut rng).unwrap();
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 5_000, audio_encryption: false, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    // (name, drop, reorder, hold, delay ms)
    let runs = [("0% loss", 0.0, 0.0, 0, 0), ("1% loss", 0.01, 0.0, 0, 0), ("5% loss", 0.05, 0.0, 0, 0), ("10% loss", 0.10, 0.0, 0, 0), ("10% held back by 3", 0.0, 0.10, 3, 0), ("20 ms delay", 0.0, 0.0, 0, 20)];
    for (name, drop, reorder, hold, delay) in runs {
        let session = session::start(net, &id.uniqueid, apps::find(&list, "Desktop").unwrap(), &cfg, &mut rng).unwrap();
        let mut relays: Vec<Relay> = Vec::new();
        let opened = stream::open_with(&mut rtsp::Tcp::new(&session.rtsp_url).unwrap(), &session, &cfg, &mut |host: SocketAddr| {
            let seed = SEED + relays.len() as u64;
            relays.push(Relay::start(host, Impair::new(seed, drop, reorder, hold), Duration::from_millis(delay)));
            relays.last().unwrap().addr
        });
        let (mut frames, mut ended) = (Vec::<Instant>::new(), None);
        let mut stream = opened.map_err(|e| eprintln!("{name}: the stream did not open: {e}")).ok();
        if let Some(s) = stream.as_mut() {
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_secs(5) {
                if let Err(e) = s.step(|o| if let Output::Frame(_) = o { frames.push(Instant::now()) }) {
                    ended = Some(e.to_string());
                    break;
                }
            }
        }
        let end = Instant::now();
        let finished = stream.map(|s| ((s.idr_requests(), s.rfi_requests(), s.loss_reasons()), s.finish()));
        session::quit(net, &id.uniqueid, &mut rng).unwrap();
        let wire: Vec<(u64, u64, u64)> = relays.into_iter().map(Relay::finish).map(|i| (i.forwarded, i.dropped, i.reordered)).collect();
        let last = frames.iter().filter(|t| end - **t < Duration::from_secs(1)).count();
        match finished {
            Some(((idr, rfi, why), Ok((v, a)))) => {
                let (sent, got) = (wire[0].0 + wire[0].1, frames.len().max(1) as u64);
                eprintln!("{name}: video {v:?} idr {idr} rfi {rfi} ({why}) | frames in the last second {last} | datagrams from the host {sent}, {:.1} per frame | relay forwarded/dropped/reordered {:?} | ended {ended:?}", sent as f64 / got as f64, wire[0]);
                if tone_enabled() {
                    eprintln!("{name}: audio {a:?}, relay {:?}", wire[1]);
                }
            }
            other => eprintln!("{name}: no result ({:?}), ended {ended:?}", other.map(|o| o.1.err().map(|e| e.to_string()))),
        }
    }
}

/// The pattern program; killed when dropped, so it never outlives a failed run. Its stdout is drained by a thread (a
/// full pipe would freeze it) that keeps the last line.
#[cfg(windows)]
struct Pattern(std::process::Child, Option<std::thread::JoinHandle<String>>);

#[cfg(windows)]
impl Pattern {
    fn spawn(exe: &std::path::Path, secs: u64) -> Pattern {
        Self::spawn_with(exe, secs, &[])
    }

    fn spawn_with(exe: &std::path::Path, secs: u64, extra: &[&str]) -> Pattern {
        use std::io::BufRead;
        let mut child = Command::new(exe).args(["--seconds", &secs.to_string()]).args(extra).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let out = std::io::BufReader::new(child.stdout.take().unwrap());
        Pattern(child, Some(std::thread::spawn(move || out.lines().map_while(Result::ok).last().unwrap_or_default())))
    }

    /// Stops it and returns the last line it printed (its prediction tally).
    fn finish(mut self) -> String {
        let _ = self.0.kill();
        let _ = self.0.wait();
        self.1.take().and_then(|t| t.join().ok()).filter(|l| !l.is_empty()).unwrap_or("no output".into())
    }
}

#[cfg(windows)]
impl Drop for Pattern {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Latency benchmark, part 1: `play --bench` as a library call against the lab host, with the pattern program
/// (examples/bench_pattern.rs, top-left corner of this PC's 1920x1080 monitor, 20 s per run) on screen. Muted, no input.
/// Build the example first and run it in release mode for numbers worth keeping:
///   cargo build --release --example bench_pattern && cargo test --release --test lab bench_live -- --ignored --nocapture
/// SOLCLIENT_BENCH_RUNS=n limits it to the first n of the 6 runs (720p60, 720p120, 1080p60, 1080p120, 1080p200 H.264,
/// 1080p120 HEVC); SOLCLIENT_BENCH_SECS=s sets the seconds per run (default 20); SOLCLIENT_BENCH_CSV=dir (E:/solinear-build/tmp)
/// saves the per-frame CSV of every run there.
#[cfg(windows)]
#[test]
#[ignore]
fn bench_live() {
    use solclient::win::play::Player;
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(false);
    let _lab = Lab;
    let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples").join("bench_pattern.exe");
    assert!(exe.exists(), "build the pattern program first (see this test's doc): {}", exe.display());
    let (mut rec, id, _, _, mut rng) = pair_with_retry();
    let net = &mut rec.inner;
    let list = apps::list(net, &id.uniqueid, &mut rng).unwrap();
    let all = [("H264", 1280, 720, 60, false), ("H264", 1280, 720, 120, false), ("H264", 1920, 1080, 60, false), ("H264", 1920, 1080, 120, false), ("H264", 1920, 1080, 200, false), ("HEVC", 1920, 1080, 120, true)];
    let n = std::env::var("SOLCLIENT_BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(all.len());
    let secs: u64 = std::env::var("SOLCLIENT_BENCH_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
    let mut results = Vec::new();
    for (name, w, h, fps, hevc) in all.into_iter().take(n) {
        let mut player = Player::sized_bench(true, hevc, w, h).unwrap(); // muted: session volume 0 before the first sample
        if hevc && !player.hevc() {
            eprintln!("{name} {w}x{h}: skipped, no HEVC decoder here");
            continue;
        }
        player.bench((1920, 1080)).unwrap();
        let pattern = Pattern::spawn(&exe, secs + 30); // the extra 30 s are only the safety net
        std::thread::sleep(Duration::from_millis(1000));
        let bitrate_kbps = (10_000 * u64::from(w * h) * u64::from(fps) / (1280 * 720 * 60)) as u32;
        let cfg = StreamConfig { width: w, height: h, fps, bitrate_kbps, audio_encryption: true, hevc: player.hevc(), packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
        // Failures are collected as strings, not unwrapped, so the session is quit and the window closed (quit itself may still panic).
        let played = session::start(net, &id.uniqueid, apps::find(&list, "Desktop").unwrap(), &cfg, &mut rng).map_err(|e| e.to_string()).and_then(|session| {
            let played = rtsp::Tcp::new(&session.rtsp_url).and_then(|mut t| stream::open(&mut t, &session, &cfg)).map_err(|e| e.to_string()).and_then(|mut s| {
                let p = player.run_with(&mut s, Some(secs), |_, _| Ok(())).map_err(|e| e.to_string());
                let fin = s.finish().map(|(v, _)| v).map_err(|e| e.to_string());
                p.and_then(|p| Ok((p, fin?)))
            });
            drop(player);
            session::quit(net, &id.uniqueid, &mut rng).unwrap();
            played
        });
        let tally = pattern.finish();
        match played {
            Ok((stats, video)) => {
                let (samples, read_us) = stats.bench.unwrap_or_default();
                let stream_info = format!("{name} {w}x{h} at {fps} fps, requested {bitrate_kbps} kbit/s (negotiated {:?})", stats.codec);
                eprintln!("{}", solclient::bench::report(&samples, fps, &stream_info, read_us, stats.odd_decodes));
                eprintln!("  depacketizer: {} frames, {} dropped, {} packets rebuilt by FEC; pattern: {tally}", video.frames, video.dropped, video.recovered);
                if let Ok(dir) = std::env::var("SOLCLIENT_BENCH_CSV") {
                    // Numbers only (times and stage durations), never pixels.
                    std::fs::write(format!("{dir}/bench-{name}-{w}x{h}-{fps}.csv"), solclient::bench::csv(&samples)).unwrap();
                }
                results.push((stream_info, samples));
            }
            Err(e) => eprintln!("{name} {w}x{h} {fps}: failed: {e}"),
        }
    }
    for (info, samples) in &results {
        let readable = samples.iter().filter(|s| s.t_host.is_some()).count();
        assert!(samples.len() > 30 && readable * 10 >= samples.len() * 9, "{info}: barcode read on {readable} of {} frames", samples.len());
        let lat: Vec<i64> = samples.iter().filter_map(|s| Some(solclient::bench::diff_us(s.t_decoded, s.t_host?))).collect();
        assert!(lat.iter().all(|&l| l > 0 && l < 500_000), "{info}: latencies out of range");
    }
}

/// `curl` with no body (GET) and the lab login cookie.
fn curl_get(path: &str) -> String {
    let out = Command::new("curl.exe").args(["-sk", "-b", &format!("{TMP}/jar"), &format!("{UI}{path}")]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Kills (by the pid it was started with) and waits for a process we started, however the test ends.
struct Kill(std::process::Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// List, view and launch; none of the input bits (controller, touch, pen, mouse, keyboard = bits 8..=12). Apollo's input
/// path drops everything from a session whose client has no input bit.
const NO_INPUT: u32 = 0x0700_0000;
const MOONLIGHT: &str = "E:/solinear-build/moonlight-bench/Moonlight.exe";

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

/// Before ANY Moonlight launch: the bench copy runs portable, and its ini (the bench copy's own, never the repo's) has the
/// online features it has a setting for switched off: `mdns` (finds PCs by multicast DNS: it would find the user's
/// service), `richpresence` (Discord activity: it announced one on the first trial) and `detectnetblocking` (probes the
/// internet for blocked streaming ports). Its automatic update check (the update manifest on moonlight-stream.org) and the
/// gamepad mapping download have no setting in this build (none among the keys in its binary) and cannot be switched off
/// here; presumably both run at each start (not verified: the log lines kept are filtered). No telemetry or analytics
/// key exists in it.
fn moonlight_preflight() {
    let dir = std::path::Path::new(MOONLIGHT).parent().unwrap();
    assert!(dir.starts_with("E:/solinear-build/moonlight-bench"), "the bench copy only: {}", dir.display());
    assert!(dir.join("portable.dat").exists(), "portable.dat missing: Moonlight would use the user's settings");
    let ini = dir.join("Moonlight Game Streaming Project").join("Moonlight.ini");
    let text = std::fs::read_to_string(&ini).unwrap_or_else(|_| "[General]\n".into());
    let keys = ["mdns", "richpresence", "detectnetblocking"];
    let mut lines: Vec<String> = text.lines().filter(|l| !keys.iter().any(|k| l.starts_with(&format!("{k}=")))).map(String::from).collect();
    let at = lines.iter().position(|l| l == "[General]").expect("no [General] section") + 1;
    for k in keys {
        lines.insert(at, format!("{k}=false"));
    }
    std::fs::write(&ini, lines.join("\r\n") + "\r\n").unwrap();
    let back = std::fs::read_to_string(&ini).unwrap();
    for k in keys {
        assert!(back.lines().any(|l| l.trim_end() == format!("{k}=false")), "{k}=false not in {}", ini.display());
    }
    eprintln!("Moonlight preflight: portable.dat present, {keys:?} are false in the bench copy's ini");
}

/// Pairs the bench copy of Moonlight with the lab host (PIN typed through the web API) and checks it lists the apps.
/// The pair command may not exit on its own (it did not), so it is ended once the host lists the client. Err carries the reason.
fn moonlight_pair() -> Result<(), String> {
    let dir = std::path::Path::new(MOONLIGHT).parent().unwrap();
    let log = |n: &str| std::process::Stdio::from(std::fs::File::create(format!("{TMP}/{n}")).unwrap());
    let host = "127.0.0.1:63989";
    let pair = Kill(Command::new(MOONLIGHT).args(["pair", host, "--pin", PIN]).current_dir(dir).stdout(log("ml-pair.out")).stderr(log("ml-pair.err")).spawn().unwrap());
    std::thread::sleep(Duration::from_secs(2));
    let typed = (0..10).any(|_| {
        let r = curl("-b", "/api/pin", &format!(r#"{{"pin":"{PIN}","name":"moonlight-bench"}}"#));
        r.contains("true") || {
            std::thread::sleep(Duration::from_secs(1));
            false
        }
    });
    if !typed {
        return Err("the host never accepted Moonlight's PIN".into());
    }
    let t0 = Instant::now();
    while !clients().iter().any(|c| field(c, "name") == "moonlight-bench") {
        if t0.elapsed() > Duration::from_secs(30) {
            return Err("the host never listed moonlight-bench".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    std::thread::sleep(Duration::from_secs(3));
    drop(pair);
    let list = Kill(Command::new(MOONLIGHT).args(["list", host, "--csv"]).current_dir(dir).stdout(log("ml-list.out")).stderr(log("ml-list.err")).spawn().unwrap());
    let t0 = Instant::now();
    while !std::fs::read_to_string(format!("{TMP}/ml-list.out")).unwrap_or_default().contains("Desktop") {
        if t0.elapsed() > Duration::from_secs(25) {
            return Err("Moonlight does not list the host's apps: it is not paired".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    drop(list);
    eprintln!("Moonlight paired and lists the apps");
    Ok(())
}

/// The command line of `bench_grab` (its `RESULT` line is the last it prints).
fn grab_args(pid: u32, fps: u32, secs: u64, mute: bool) -> Vec<String> {
    let mut a: Vec<String> = ["--pid", &pid.to_string(), "--fps", &fps.to_string(), "--seconds", &secs.to_string(), "--wait", &GRAB_WAIT.to_string()].map(String::from).to_vec();
    if mute {
        a.push("--mute".into());
    }
    a
}

/// `bench_grab` waits up to this many seconds for the first readable echo, then skips 2 s, then measures.
const GRAB_WAIT: u64 = 20;

/// Our own part from the in-process samples: first packet to Present returned, desktop composed to presented (ms, p50/p95),
/// and the sampled (presented) pictures a second; the first 0.5 s left out like the report does.
fn ours(samples: &[solclient::bench::Sample]) -> String {
    use solclient::bench::{diff_us, pct, WARMUP_US};
    let first = samples.first().map_or(0, |s| s.t_decoded);
    let steady: Vec<_> = samples.iter().filter(|s| diff_us(s.t_decoded, first) >= WARMUP_US).collect();
    let p = |mut v: Vec<f64>| pct(&mut v).map_or("- -".to_string(), |p| format!("{:.2} {:.2}", p.p50, p.p95));
    let a = p(steady.iter().filter_map(|s| s.st.ours_first()).map(|u| f64::from(u) / 1000.0).collect());
    let b = p(steady.iter().filter_map(|s| Some(diff_us(s.t_presented?, s.t_host?) as f64 / 1000.0)).collect());
    let fps = (steady.len().max(1) - 1) as f64 * 1e6 / steady.last().zip(steady.first()).map_or(1, |(l, f)| diff_us(l.t_decoded, f.t_decoded).max(1)) as f64;
    let mut hosts: Vec<u64> = steady.iter().filter_map(|s| s.t_host).collect();
    hosts.sort_unstable();
    hosts.dedup();
    let secs = steady.last().zip(steady.first()).map_or(1.0, |(l, f)| diff_us(l.t_decoded, f.t_decoded).max(1) as f64 / 1e6);
    // Only presented pictures have a sample (the barcode is read after Present).
    format!("ours_first_p50_p95={a} composed_to_presented_p50_p95={b} sampled_fps={fps:.1} distinct_host_stamps_per_s={:.1}", hosts.len() as f64 / secs)
}

/// One stream of one client and what the meter said about it.
#[derive(Default)]
struct Trial {
    ok: bool,
    skipped: bool,
    /// What else is known: the pattern's miss tally, the V-sync really in effect, solclient's in-process numbers, the reason of a failure.
    note: String,
    result: std::collections::HashMap<String, String>,
    /// First-appearance latencies of the run, ms.
    first: Vec<f64>,
    text: String,
}

impl Trial {
    fn from_grab(text: String, note: String) -> Trial {
        let line = text.lines().rfind(|l| l.starts_with("RESULT")).unwrap_or("");
        let result: std::collections::HashMap<String, String> = line.split_whitespace().filter_map(|w| w.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let first = solclient::bench::unhist(result.get("hist").map_or("", |h| h));
        // INVALID: the meter itself missed compositions (see `bench_grab`); the flag is kept in the note, the run is kept too.
        let invalid = result.get("invalid").is_some_and(|v| v == "1");
        let note = if invalid { format!("INVALID-flag (meter missed compositions: accum {}, missing {}); {note}", result.get("accum").map_or("?", |v| v), result.get("missing").map_or("?", |v| v)) } else { note };
        Trial { ok: !first.is_empty(), result, first, note, text, skipped: false }
    }

    fn num(&self, k: &str) -> f64 {
        self.result.get(k).and_then(|v| v.parse().ok()).unwrap_or(f64::NAN)
    }
}

#[derive(Clone)]
struct Spec {
    w: u32,
    h: u32,
    fps: u32,
    hevc: bool,
    vsync: bool,
    kbps: u32,
    secs: u64,
    /// solclient switches under test (nowaitable, notearing, stats).
    sw: String,
    /// Leave the host session alive for the next short session (it is resumed).
    keep: bool,
}

/// solclient (the library, in this process) for one row. Its window is made after the stream is open, so it pumps from the
/// first moment; the run ends when the meter has finished.
#[cfg(windows)]
fn solclient_run(net: &mut Net, id: &Identity, rng: &mut rand_chacha::ChaCha8Rng, list: &[apps::App], exes: (&std::path::Path, &std::path::Path), sp: &Spec) -> Trial {
    let (sw, keep) = (sp.sw.as_str(), sp.keep);
    use solclient::win::play::Player;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    if sp.hevc && solclient::win::decode::Decoder::new(solclient::video::Codec::Hevc, sp.w, sp.h).is_err() {
        return Trial { skipped: true, note: "no HEVC decoder here".into(), ..Default::default() };
    }
    let pattern = Pattern::spawn(exes.0, GRAB_WAIT + 2 + sp.secs + 30);
    std::thread::sleep(Duration::from_millis(1000 + u64::from(rand::RngCore::next_u32(rng) % 51))); // a random start phase
    let cfg = StreamConfig { width: sp.w, height: sp.h, fps: sp.fps, bitrate_kbps: sp.kbps, audio_encryption: true, hevc: sp.hevc, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    let mut grab_out = None;
    let played = session::start(net, &id.uniqueid, apps::find(list, "Desktop").unwrap(), &cfg, rng).map_err(|e| e.to_string()).and_then(|session| {
        let played = rtsp::Tcp::new(&session.rtsp_url).and_then(|mut t| stream::open(&mut t, &session, &cfg)).map_err(|e| e.to_string()).and_then(|mut s| {
            // sw: solclient switches under test: nowaitable, notearing, stats
            let opts = solclient::win::present::PresentOpts { tearing: !sw.contains("notearing") && !sp.vsync, waitable: !sw.contains("nowaitable"), ..Default::default() };
            let mut player = Player::sized_bench_with(true, sp.hevc, sp.w, sp.h, opts).map_err(|e| e.to_string())?; // muted: session volume 0 before the first sample
            player.bench((1920, 1080)).map_err(|e| e.to_string())?;
            player.set_vsync(sp.vsync);
            if sw.contains("stats") {
                player.display_stats().map_err(|e| e.to_string())?;
            }
            let mut child = Command::new(exes.1).args(grab_args(std::process::id(), sp.fps, sp.secs, false)).stdout(std::process::Stdio::piped()).spawn().map_err(|e| e.to_string())?;
            let out = child.stdout.take().unwrap();
            let (done, done2) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
            let d = done2.clone();
            let reader = std::thread::spawn(move || {
                let mut t = String::new();
                let _ = std::io::Read::read_to_string(&mut { out }, &mut t);
                d.store(true, Ordering::Relaxed);
                t
            });
            let _guard = Kill(child);
            drop(done);
            // WM_CLOSE ends the run cleanly once the meter is done (the bound is only a safety net).
            let p = player.run_with(&mut s, Some(GRAB_WAIT + 2 + sp.secs + 8), |_, w| {
                if done2.load(Ordering::Relaxed) {
                    w.post_message(0x0010, 0, 0);
                }
                Ok(())
            });
            let fin = s.finish().map(|(v, _)| v).map_err(|e| e.to_string());
            drop(player);
            grab_out = reader.join().ok();
            p.map_err(|e| e.to_string()).and_then(|p| Ok((p, fin?)))
        });
        // keep: the host session stays alive for the next short session (it is resumed)
        let q = if keep { Ok(()) } else { session::quit(net, &id.uniqueid, rng).map_err(|e| e.to_string()) };
        played.and_then(|p| q.map(|()| p))
    });
    let tally = pattern.finish();
    match played {
        Ok((stats, video)) => {
            let (samples, read_us) = stats.bench.unwrap_or_default();
            if std::env::var_os("SOLCLIENT_BENCH_REPORT").is_some() {
                let mut h: Vec<f64> = samples.iter().filter(|s| s.st.host != 0).map(|s| f64::from(s.st.host) / 1000.0).collect(); // 0 = unknown
                let mean = h.iter().sum::<f64>() / h.len().max(1) as f64;
                eprintln!("client frame-header host processing: mean {mean:.2} ms, p95 {:.2} ms; video {video:?}", solclient::bench::pct(&mut h).map_or(f64::NAN, |p| p.p95));
                eprintln!("{}", solclient::bench::report(&samples, sp.fps, "lab run", read_us, stats.odd_decodes));
            }
            let note = format!("V-sync in effect: {} (Present sync interval {}); switches [{}] rx [{}]; pattern: {tally}; {}", if sp.vsync { "ON" } else { "off" }, u8::from(sp.vsync), sw, std::env::var("SOLCLIENT_RX_OPT").unwrap_or_default(), ours(&samples));
            if let Some(d) = &stats.display {
                eprintln!("display: {d}");
            }
            Trial::from_grab(grab_out.unwrap_or_default(), note)
        }
        Err(e) => Trial { note: format!("failed: {e}"), text: grab_out.unwrap_or_default(), ..Default::default() },
    }
}

/// Moonlight (the bench copy) for one row: its window is placed once by the meter, killed by pid afterwards, its host session closed.
#[cfg(windows)]
fn moonlight_run(exes: (&std::path::Path, &std::path::Path), sp: &Spec) -> Trial {
    let keep = sp.keep;
    let pattern = Pattern::spawn(exes.0, GRAB_WAIT + 2 + sp.secs + 40);
    let phase = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::from(d.subsec_nanos()) / 1000 % 51);
    std::thread::sleep(Duration::from_millis(1000 + phase)); // a random start phase
    let log = std::fs::File::create(format!("{TMP}/ml-row.err")).unwrap();
    let (res, fps_s, br_s) = (format!("{}x{}", sp.w, sp.h), sp.fps.to_string(), sp.kbps.to_string());
    let mut a = vec!["stream", "127.0.0.1:63989", "Desktop", "--resolution", &res, "--fps", &fps_s, "--bitrate", &br_s, "--video-codec", if sp.hevc { "HEVC" } else { "H.264" }, "--display-mode", "windowed", "--no-frame-pacing", "--no-absolute-mouse", "--no-game-optimization"];
    a.extend(["--capture-system-keys", "never", "--audio-config", "stereo", "--no-quit-after", "--video-decoder", "auto", if sp.vsync { "--vsync" } else { "--no-vsync" }]);
    let ml = Kill(Command::new(MOONLIGHT).args(&a).current_dir(std::path::Path::new(MOONLIGHT).parent().unwrap()).stdout(std::process::Stdio::null()).stderr(log).spawn().unwrap());
    let out = Command::new(exes.1).args(grab_args(ml.0.id(), sp.fps, sp.secs, true)).output().unwrap();
    drop(ml);
    if !keep {
        curl("-b", "/api/apps/close", "{}"); // the host's session outlives the killed client
    }
    let tally = pattern.finish();
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    let log = std::fs::read_to_string(format!("{TMP}/ml-row.err")).unwrap_or_default();
    let said = |needle: &str| log.lines().filter(|l| !l.contains("FFmpeg:") && l.contains(needle)).map(|l| l[l.find(" - ").map_or(0, |i| i + 3)..].to_string()).next_back();
    // The last V-sync line of its own log is what it ended up with (it re-creates its renderer when the window changes).
    let effective = log.lines().rfind(|l| l.contains("V-sync enabled") || l.contains("V-sync disabled")).map(|l| l.contains("V-sync enabled"));
    let mut run = Trial::from_grab(text, String::new());
    let mut note = format!("V-sync asked {}, in effect {}; {}; {}; pattern: {tally}", if sp.vsync { "ON" } else { "off" }, effective.map_or("unknown".into(), |e| if e { "ON".to_string() } else { "off".to_string() }), said("Video stream is").unwrap_or("no 'Video stream is' line".into()), said("renderer").unwrap_or_default());
    if effective != Some(sp.vsync) {
        note += " MISMATCH: the V-sync asked for is not the one in effect";
        run.ok = false;
    }
    if run.num("muted") < 1.0 {
        note += " MUTE: no audio session of Moonlight was muted";
        run.ok = false;
    }
    run.note = note;
    run
}

/// Two-sided 95% Student t for n-1 degrees of freedom (n runs, 2 to 6).
fn t95(n: usize) -> f64 {
    [12.71, 4.30, 3.18, 2.78, 2.57][n.clamp(2, 6) - 2]
}

/// A client's runs of one cell: mean of the per-run means with its 95% interval (t(n-1) x s / sqrt(n): the unit is the
/// run, because the samples within a run share its timing), the pooled percentiles, displayed fps, the per-run means and
/// solclient's in-process composed-to-presented p50/p95 of each run. Returns (mean, half-width, text).
fn pooled(runs: &[Trial]) -> Option<(f64, f64, String)> {
    let ok: Vec<&Trial> = runs.iter().filter(|r| r.ok).collect();
    let means: Vec<f64> = ok.iter().map(|r| r.first.iter().sum::<f64>() / r.first.len() as f64).collect();
    let n = means.len();
    if n < 2 {
        return None;
    }
    let (mean, sd) = (means.iter().sum::<f64>() / n as f64, (means.iter().map(|m| (m - means.iter().sum::<f64>() / n as f64).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt());
    let half = t95(n) * sd / (n as f64).sqrt();
    let mut all: Vec<f64> = ok.iter().flat_map(|r| r.first.iter().copied()).collect();
    let p = solclient::bench::pct(&mut all)?;
    let fps: Vec<String> = ok.iter().map(|r| format!("{:.1}", r.num("fps"))).collect();
    let comp: Vec<String> = ok.iter().filter_map(|r| r.note.split("composed_to_presented_p50_p95=").nth(1).and_then(|t| t.split(" sampled").next()).map(str::to_string)).collect();
    let means_s: Vec<String> = means.iter().map(|m| format!("{m:.2}")).collect();
    Some((mean, half, format!("{n} runs, {} samples: mean of run means {mean:.2} +- {half:.2} ms (95%, t({}) x s/sqrt(n)), p50/p95/p99 {:.1}/{:.1}/{:.1}, run means [{}], displayed fps [{}]{}", all.len(), n - 1, p.p50, p.p95, p.p99, means_s.join(", "), fps.join(", "), if comp.is_empty() { String::new() } else { format!(", in-process composed->presented p50 p95 per run [{}]", comp.join("; ")) })))
}

/// Client comparison from outside: solclient and Moonlight (the bench copy) against the same lab host, pattern, client
/// area and bitrate, measured by `examples/bench_grab.rs` for both. Muted, no input: every client's input permission is
/// taken away and read back before the first stream and again before every run. Both clients are paired ONCE and the host
/// is not restarted unless it died. For each row and each V-sync setting (off, then on, for both clients) it makes
/// SOLCLIENT_BENCH_REPEATS (3) runs per client, interleaved A/B, B/A, A/B (A = solclient), and prints the pooled numbers; a
/// difference is called real only when the two 95% intervals of the mean do not overlap. The 6 rows are those of
/// `bench_live` (720p60, 720p120, 1080p60, 1080p120, 1080p200 H.264, 1080p120 HEVC); SOLCLIENT_BENCH_ROWS=1,3 picks some,
/// SOLCLIENT_BENCH_VSYNC=off|on one setting, SOLCLIENT_BENCH_SECS=s measured seconds (20), SOLCLIENT_COMPARE=solclient|moonlight
/// one client, SOLCLIENT_LAB_KEEP=1 leaves the host running afterwards. The test FAILS if a run failed or none ran. Do not
/// type or click during it: Moonlight takes the focus and, when it is killed, the foreground goes to another window.
/// Full matrix: 6 rows x 2 V-sync x 2 clients x 3 runs = 72 streams of about 30 s. Build and run in release mode:
///   cargo build --release --examples && cargo test --release --test lab bench_compare -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn bench_compare() {
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(false);
    let _lab = Lab;
    let ex = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples");
    let (pattern_exe, grab_exe) = (ex.join("bench_pattern.exe"), ex.join("bench_grab.exe"));
    assert!(pattern_exe.exists() && grab_exe.exists() && std::path::Path::new(MOONLIGHT).exists(), "build the examples first; Moonlight bench copy at {MOONLIGHT}");
    let only = std::env::var("SOLCLIENT_COMPARE").unwrap_or_default();
    let (do_sol, do_ml) = (only != "moonlight", only != "solclient");
    if do_ml {
        moonlight_preflight(); // before any Moonlight launch, pairing included
    }
    // The host may crash at the end of a pairing (known): after Moonlight's too, then both are paired again on a new start (3 tries).
    let mut tries = 1;
    let (mut rec, id, mut rng) = loop {
        let (rec, id, _, _, rng) = pair_with_retry();
        match if do_ml { moonlight_pair() } else { Ok(()) } {
            Ok(()) => break (rec, id, rng),
            Err(e) if tries < 3 && !host_alive() => {
                eprintln!("the lab host crashed while pairing Moonlight ({e}): starting it again");
                tries += 1;
            }
            Err(e) => panic!("{e}"),
        }
    };
    let list = apps::list(&mut rec.inner, &id.uniqueid, &mut rng).unwrap();
    let names: Vec<&str> = if do_ml { vec!["solclient-test", "moonlight-bench"] } else { vec!["solclient-test"] };
    restrict_clients(&names);
    let all = [("H264", 1280, 720, 60, false), ("H264", 1280, 720, 120, false), ("H264", 1920, 1080, 60, false), ("H264", 1920, 1080, 120, false), ("H264", 1920, 1080, 200, false), ("HEVC", 1920, 1080, 120, true)];
    let env_n = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (secs, repeats) = (env_n("SOLCLIENT_BENCH_SECS", 20), env_n("SOLCLIENT_BENCH_REPEATS", 3));
    let pick: Vec<usize> = std::env::var("SOLCLIENT_BENCH_ROWS").map_or((1..=all.len()).collect(), |v| v.split(',').filter_map(|i| i.parse().ok()).collect());
    let vsyncs: Vec<bool> = match std::env::var("SOLCLIENT_BENCH_VSYNC").as_deref() {
        Ok("on") => vec![true],
        Ok("off") => vec![false],
        _ => vec![false, true],
    };
    let exes = (pattern_exe.as_path(), grab_exe.as_path());
    let (mut failed, mut ran) = (Vec::<String>::new(), 0);
    for (name, w, h, fps, hevc) in all.into_iter().enumerate().filter(|(i, _)| pick.contains(&(i + 1))).map(|(_, r)| r) {
        for &vsync in &vsyncs {
            let sp = Spec { w, h, fps, hevc, vsync, kbps: (10_000 * u64::from(w * h) * u64::from(fps) / (1280 * 720 * 60)) as u32, secs, sw: std::env::var("SOLCLIENT_BENCH_SWITCH").unwrap_or_default(), keep: false };
            let tag = format!("{name} {w}x{h}@{fps} {}kbps V-sync {}", sp.kbps, if vsync { "ON" } else { "off" });
            let (mut sol, mut ml) = (Vec::<Trial>::new(), Vec::<Trial>::new());
            for rep in 0..repeats {
                for sol_first in if rep % 2 == 0 { [true, false] } else { [false, true] } {
                    // sol_first is true for the solclient half of the pair: A then B on even repeats, B then A on odd ones.
                    if (sol_first && !do_sol) || (!sol_first && !do_ml) {
                        continue;
                    }
                    check_no_input(&names);
                    let run = if sol_first { solclient_run(&mut rec.inner, &id, &mut rng, &list, exes, &sp) } else { moonlight_run(exes, &sp) };
                    let who = if sol_first { "solclient" } else { "moonlight" };
                    eprintln!("ROW {who} {tag} run {} | {} | {}\n{}", rep + 1, run.text.lines().rfind(|l| l.starts_with("RESULT")).unwrap_or("no RESULT"), run.note, run.text);
                    if run.skipped {
                        continue;
                    }
                    ran += 1;
                    if !run.ok {
                        failed.push(format!("{who} {tag} run {}: {}", rep + 1, run.note));
                    }
                    if sol_first { &mut sol } else { &mut ml }.push(run);
                    if !sol_first {
                        std::thread::sleep(Duration::from_secs(2)); // the host tears its session down
                    }
                }
            }
            let (a, b) = (pooled(&sol), pooled(&ml));
            eprintln!("TABLE {tag}\n  solclient: {}\n  Moonlight: {}", a.as_ref().map_or("no data", |x| &x.2), b.as_ref().map_or("no data", |x| &x.2));
            if let (Some(a), Some(b)) = (a, b) {
                // "lower" only when the two intervals do not overlap
                let verdict = if a.0 + a.1 < b.0 - b.1 { "solclient lower" } else if b.0 + b.1 < a.0 - a.1 { "Moonlight lower" } else { "no difference shown (intervals overlap)" };
                eprintln!("  difference of the run-mean means {:+.2} ms (solclient - Moonlight): {verdict}", a.0 - b.0);
            }
        }
    }
    assert!(ran > 0, "no run happened: SOLCLIENT_BENCH_ROWS={pick:?} matches no row?");
    assert!(failed.is_empty(), "failed runs:\n{}", failed.join("\n"));
}

/// Short sessions against ONE live host session, for statistics that run means cannot give (a session sits "on time" or
/// "one refresh late", decided at its start). SOLCLIENT_SHORT_ARMS (default "sol,ml") lists the arms, e.g.
/// "sol,sol:notearing,ml" ("sol:" + solclient switches, "ml" = Moonlight); each session is SOLCLIENT_SHORT_SECS (9) measured
/// seconds, SOLCLIENT_SHORT_N (10) per arm, interleaved ABAB with a random 0-50 ms start delay, row = SOLCLIENT_BENCH_ROWS
/// (one or more, comma-separated: 3, 4 (1080p120), 5; see SOLCLIENT_HOST_LONG below), V-sync off. Each session is scored by its median first-appearance latency
/// in refresh steps (round(median / refresh period); "on time" = step 1 or less); the step histogram, the on-time count,
/// Fisher exact p of each arm against the first, and the means are printed. The host session is never quit between
/// sessions (the next launch resumes it); Lab::drop closes it at the end.
#[cfg(windows)]
#[test]
#[ignore]
fn bench_short() {
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(false);
    let _lab = Lab;
    let ex = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples");
    let (pattern_exe, grab_exe) = (ex.join("bench_pattern.exe"), ex.join("bench_grab.exe"));
    assert!(pattern_exe.exists() && grab_exe.exists(), "build the examples first");
    let arms: Vec<String> = std::env::var("SOLCLIENT_SHORT_ARMS").unwrap_or("sol,ml".into()).split(',').map(String::from).collect();
    let do_ml = arms.iter().any(|a| a == "ml");
    if do_ml {
        moonlight_preflight();
    }
    let mut tries = 1;
    let (mut rec, id, mut rng) = loop {
        let (rec, id, _, _, rng) = pair_with_retry();
        match if do_ml { moonlight_pair() } else { Ok(()) } {
            Ok(()) => break (rec, id, rng),
            Err(e) if tries < 3 && !host_alive() => {
                eprintln!("the lab host crashed while pairing Moonlight ({e}): starting it again");
                tries += 1;
            }
            Err(e) => panic!("{e}"),
        }
    };
    let list = apps::list(&mut rec.inner, &id.uniqueid, &mut rng).unwrap();
    let names: Vec<&str> = if do_ml { vec!["solclient-test", "moonlight-bench"] } else { vec!["solclient-test"] };
    restrict_clients(&names);
    let env_n = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (secs, n) = (env_n("SOLCLIENT_SHORT_SECS", 9), env_n("SOLCLIENT_SHORT_N", 10));
    // SOLCLIENT_BENCH_ROWS: one or more of 3 (1080p60), 4 (1080p120), 5 (1080p200). With SOLCLIENT_HOST_LONG=1 each row first
    // gets one ordinary session of SOLCLIENT_HOST_LONG_SECS (45) with the host log's figures printed (host config experiments).
    let rows: Vec<u64> = std::env::var("SOLCLIENT_BENCH_ROWS").map_or(vec![3], |v| v.split(',').filter_map(|i| i.parse().ok()).collect());
    let log = std::path::Path::new("E:/solinear-lab-host/apollo.log");
    for row in rows {
    let (w, h, fps) = match row {
        3 => (1920, 1080, 60),
        4 => (1920, 1080, 120),
        5 => (1920, 1080, 200),
        r => panic!("row {r}: only 3 (1080p60), 4 (1080p120) and 5 (1080p200)"),
    };
    let sp = Spec { w, h, fps, hevc: false, vsync: false, kbps: (10_000 * u64::from(w * h) * u64::from(fps) / (1280 * 720 * 60)) as u32, secs, sw: String::new(), keep: true };
    let exes = (pattern_exe.as_path(), grab_exe.as_path());
    if std::env::var_os("SOLCLIENT_HOST_LONG").is_some() {
        let from = std::fs::metadata(log).map_or(0, |m| m.len());
        check_no_input(&names);
        let long = solclient_run(&mut rec.inner, &id, &mut rng, &list, exes, &Spec { secs: env_n("SOLCLIENT_HOST_LONG_SECS", 45), ..sp.clone() });
        eprintln!("LONG {w}x{h}@{fps} | {} | {}", long.text.lines().rfind(|l| l.starts_with("RESULT")).map_or("no RESULT", |l| &l[..l.len().min(200)]), long.note);
        assert!(long.ok, "long session produced no result: {}", long.note);
        // The host's own figures, every 20 s window of this session (the later one is the decision window).
        let text = std::fs::read(log).map(|b| String::from_utf8_lossy(&b[from as usize..]).into_owned()).unwrap_or_default();
        for l in text.lines().filter(|l| ["Frame capture sleep overshoot", "Frame processing latency", "frame's overall network latency", "dropped", "duplicate"].iter().any(|k| l.contains(k))) {
            eprintln!("HOSTLOG {w}x{h}@{fps} {}", l.get(..l.len().min(200)).unwrap_or(l));
        }
        assert!(text.contains("Frame processing latency"), "no host debug lines in {log:?}: set min_log_level = debug in the lab conf");
    }
    let mut got: Vec<Vec<Trial>> = arms.iter().map(|_| Vec::new()).collect();
    for i in 0..n {
        let mut order: Vec<usize> = (0..arms.len()).collect();
        if i % 2 == 1 {
            order.reverse(); // ABAB, then BABA
        }
        for a in order {
            check_no_input(&names);
            let run = match arms[a].strip_prefix("sol") {
                Some(sw) => solclient_run(&mut rec.inner, &id, &mut rng, &list, exes, &Spec { sw: sw.trim_start_matches(':').into(), ..sp }),
                None => moonlight_run(exes, &sp),
            };
            eprintln!("SHORT {} #{i} | {} | {}", arms[a], run.text.lines().rfind(|l| l.starts_with("RESULT")).map_or("no RESULT", |l| &l[..l.len().min(160)]), run.note);
            got[a].push(run);
            std::thread::sleep(Duration::from_millis(1500));
        }
    }
    // Score: median first-appearance latency of a session, in refresh steps.
    let period = 1000.0 / got.iter().flatten().filter(|r| r.ok).map(|r| r.num("refresh")).find(|r| r.is_finite()).expect("no session produced a result");
    let mut on = Vec::new();
    for (a, runs) in got.iter().enumerate() {
        let (mut steps, mut means, mut fpss) = (std::collections::BTreeMap::<i64, u32>::new(), Vec::new(), Vec::new());
        let ok = runs.iter().filter(|r| r.ok).count() as u32;
        for r in runs.iter().filter(|r| r.ok) {
            let mut f = r.first.clone();
            f.sort_by(|x, y| x.total_cmp(y));
            *steps.entry((f[f.len() / 2] / period).round() as i64).or_default() += 1;
            means.push(f.iter().sum::<f64>() / f.len() as f64);
            fpss.push(r.num("fps"));
        }
        let on_time = steps.iter().filter(|(&s, _)| s <= 1).map(|(_, c)| c).sum::<u32>();
        on.push((on_time, ok));
        let mean = means.iter().sum::<f64>() / means.len().max(1) as f64;
        let fisher = if a == 0 { String::new() } else { format!(", Fisher p vs {}: {:.4}", arms[0], solclient::bench::fisher_exact(on[0].0, on[0].1, on_time, ok)) };
        eprintln!("SHORT-RESULT {} {w}x{h}@{fps}: {ok} sessions of {n}, refresh {:.1} ms, step histogram {steps:?}, on time {on_time}/{ok}{fisher}, mean of session means {mean:.2} ms, fps {:.1}", arms[a], period, fpss.iter().sum::<f64>() / fpss.len().max(1) as f64);
    }
    assert!(got.iter().all(|r| r.iter().all(|t| t.ok)), "a session produced no result");
    }
}

/// Demo for the owner to watch: the lab host captures the SECONDARY monitor (`output_name` = its device id from the host log, in the lab conf), the
/// barcode pattern (a changing strip at that monitor's top-left) runs on it, and
/// solclient plays the stream in a normal (not topmost) 1280x720 window on the same monitor, V-sync off, tearing on, audio muted
/// (the host captures the PC's own output, so any sound the client made would come back as a delayed echo). Frame rate: the largest of 200, 120, 60 not above the secondary's refresh rate (those are the rows
/// the lab has). No input is sent (view-only permissions asserted). Runs SOLCLIENT_DEMO_SECS (120) seconds, prints `DEMO UP`
/// when the first frame is presented and the client's figures at the end:
///   cargo build --release --examples && SOLCLIENT_DEMO_SECS=120 cargo test --release --test lab demo_secondary -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn demo_secondary() {
    use solclient::win::play::Player;
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let _lab = Lab;
    let mon = solclient::win::present::secondary_monitor().unwrap_or_else(|e| panic!("{e}"));
    let fps = [200, 120, 60].into_iter().find(|&f| f <= mon.refresh_hz).unwrap_or(60);
    eprintln!("secondary monitor at {},{}, refresh {} Hz: streaming 1080p{fps}", mon.full.left, mon.full.top, mon.refresh_hz);
    let secs = std::env::var("SOLCLIENT_DEMO_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(120u64);
    let ex = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples");
    let pattern_exe = ex.join("bench_pattern.exe");
    assert!(pattern_exe.exists(), "build the examples first");
    let (mut rec, id, _, _, mut rng) = pair_with_retry();
    let list = apps::list(&mut rec.inner, &id.uniqueid, &mut rng).unwrap();
    restrict_clients(&["solclient-test"]); // asserts the permissions itself
    let pattern = Pattern::spawn_with(&pattern_exe, secs + 30, &["--monitor", "secondary"]);
    std::thread::sleep(Duration::from_millis(1000));
    let cfg = StreamConfig { width: 1920, height: 1080, fps, bitrate_kbps: (10_000 * 1920 * 1080 * u64::from(fps) / (1280 * 720 * 60)) as u32, audio_encryption: true, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    solclient::win::audio_out::set_session_volume(0.0); // process-wide and the process ends with the test: nothing to restore
    let opts = solclient::win::present::PresentOpts { secondary: true, ..Default::default() };
    let played = (|| -> Result<_, String> {
        let mut player = Player::sized_with(true, false, 1920, 1080, opts).map_err(|e| e.to_string())?;
        let session = session::start(&mut rec.inner, &id.uniqueid, apps::find(&list, "Desktop").unwrap(), &cfg, &mut rng).map_err(|e| e.to_string())?;
        let mut s = rtsp::Tcp::new(&session.rtsp_url).and_then(|mut t| stream::open(&mut t, &session, &cfg)).map_err(|e| e.to_string())?;
        player.read_barcode((1920, 1080));
        let overlay = std::env::var("SOLCLIENT_DEMO_STATS").is_ok_and(|v| v == "1");
        if overlay {
            player.show_stats(); // the stats overlay sits at the window's top-left, inside the picture the host captures
        }
        let mut up = false;
        let p = player.run_with(&mut s, Some(secs), |_, w| {
            if !up {
                up = true;
                w.centre_client(1280, 720);
                eprintln!("DEMO UP");
            }
            Ok(())
        });
        let video = s.finish().map(|(v, _)| v).map_err(|e| e.to_string());
        let tearing = player.tearing_granted();
        drop(player);
        Ok((p.map_err(|e| e.to_string())?, video?, tearing))
    })();
    let q = session::quit(&mut rec.inner, &id.uniqueid, &mut rng);
    let tally = pattern.finish();
    let (stats, video, tearing) = played.unwrap_or_else(|e| panic!("demo failed: {e}"));
    q.unwrap();
    let (samples, _) = stats.bench.clone().unwrap_or_default();
    let barcode = samples.iter().filter(|x| x.t_host.is_some()).count();
    let mut pres: Vec<u32> = samples.iter().filter_map(|x| x.st.present).collect();
    pres.sort_unstable();
    eprintln!("DEMO END: stats overlay {}; picture to Present returned: mean {:.0} us, p95 {} us over {} frames", if std::env::var("SOLCLIENT_DEMO_STATS").is_ok_and(|v| v == "1") { "ON" } else { "off" }, pres.iter().map(|&x| f64::from(x)).sum::<f64>() / pres.len().max(1) as f64, pres.get(pres.len() * 95 / 100).copied().unwrap_or(0), pres.len());
    eprintln!("DEMO END: barcode of the pattern readable in {barcode} of {} frames (the captured picture is the one with the pattern);", samples.len());
    eprintln!("DEMO END: {} frames presented of {} decoded in {secs} s = {:.1} fps (asked {fps}); video lost/dropped {} , FEC recovered {}; tearing granted {tearing}; audio session {}; pattern: {tally}", stats.presented, stats.decoded, stats.presented as f64 / secs as f64, video.dropped, video.recovered, if stats.audio.is_some() { "opened" } else { "NOT opened" });
    assert!(stats.presented > 0 && barcode * 10 >= samples.len() * 9, "pattern not in the captured picture: is output_name the secondary's device id?");
    assert!(stats.audio.is_some(), "audio session not opened");
    assert!(tearing, "tearing not granted");
}

/// The Solinear slot (`solclient::slot`, SLOT.md) end to end on the SECONDARY monitor: start, run ~8 s, a second start is refused, stop, wait
/// returns stats with frames presented; then a second start works and is stopped again. View-only permissions asserted, no input sent,
/// muted, no focus taken. One host start.
///   cargo test --release --test lab slot_start_stop -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn slot_start_stop() {
    use solclient::slot::{self, Config};
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let _lab = Lab;
    let (rec, _, info, host_cert, _) = pair_with_retry();
    restrict_clients(&["solclient-test"]); // asserts the permissions itself
    let dir = std::path::Path::new(TMP).join("identity");
    solclient::identity::save_host_cert(&dir, &info.uniqueid, &host_cert).unwrap();
    drop(rec);
    let cfg = Config { host: "127.0.0.1".into(), port: 63989, state_dir: Some(dir), size: (1920, 1080), fps: 60, secondary: true, muted: true, volume: Some(0.0), send_input: false, capture_system_keys: false, ..Config::default() };
    // (packet size, quit on stop, seconds, pause after): round 3 stops WITHOUT quitting and round 4 starts again at once (it resumes).
    let rounds = [(1392, true, 8, 13), (1184, true, 3, 13), (1392, false, 3, 0), (1392, true, 3, 0)];
    for (n, &(packet_size, quit_on_stop, secs, pause)) in rounds.iter().enumerate() {
        let round = n + 1;
        let cfg = Config { packet_size, quit_on_stop, ..cfg.clone() };
        let t = Instant::now();
        let h = slot::start(cfg.clone()).unwrap_or_else(|e| panic!("start {round}: {e}"));
        eprintln!("SLOT round {round}: start returned after {:.2} s", t.elapsed().as_secs_f64());
        assert!(h.is_running());
        if round == 1 {
            use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONULL};
            let up = Instant::now();
            let hwnd = h.hwnd().expect("no window handle");
            let sec = solclient::win::present::secondary_monitor().unwrap();
            let mon = unsafe { MonitorFromWindow(windows::Win32::Foundation::HWND(hwnd as *mut _), MONITOR_DEFAULTTONULL) };
            let mut mi = windows::Win32::Graphics::Gdi::MONITORINFO { cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32, ..Default::default() };
            assert!(unsafe { windows::Win32::Graphics::Gdi::GetMonitorInfoW(mon, &mut mi) }.as_bool());
            assert_eq!((mi.rcMonitor.left, mi.rcMonitor.top), (sec.full.left, sec.full.top), "the stream window is not on the secondary monitor");
            assert!(h.wait_first_frame(Duration::from_secs(10)) && h.first_frame(), "no first frame in 10 s");
            eprintln!("SLOT first frame {:.0} ms after start returned (hwnd {hwnd:#x}, window on the secondary monitor)", up.elapsed().as_secs_f64() * 1000.0);
        }
        if round == 1 {
            // Run-time toggles from outside (G3): stats, fullscreen on the SECONDARY monitor and back, mouse capture while the window has no focus.
            use windows::Win32::Foundation::{HWND, RECT};
            use windows::Win32::UI::WindowsAndMessaging::*;
            let hwnd = HWND(h.hwnd().unwrap() as *mut _);
            let rect = || {
                let mut r = RECT::default();
                unsafe { GetWindowRect(hwnd, &mut r).unwrap() };
                (r.left, r.top, r.right, r.bottom)
            };
            let wait_rect = |ok: &dyn Fn((i32, i32, i32, i32)) -> bool| {
                let t = Instant::now();
                while !ok(rect()) && t.elapsed() < Duration::from_secs(3) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                assert!(ok(rect()), "window rect {:?}", rect());
            };
            // The overlay is really drawn: the draw counter is still while it is off, grows while it is on and is still again after.
            use solclient::win::overlay::frames_drawn;
            let d0 = frames_drawn();
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(frames_drawn(), d0, "the overlay drew while it was off");
            h.set_stats(true).unwrap();
            assert!(h.stats());
            let t = Instant::now();
            while frames_drawn() < d0 + 30 && t.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(20));
            }
            let on = frames_drawn() - d0;
            assert!(on >= 30, "the overlay drew only {on} frames in {:?} after set_stats(true)", t.elapsed());
            h.set_stats(false).unwrap();
            assert!(!h.stats());
            std::thread::sleep(Duration::from_millis(300)); // a turn or two to notice
            let d1 = frames_drawn();
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(frames_drawn(), d1, "the overlay kept drawing after set_stats(false)");
            eprintln!("SLOT overlay: {d0} draws before, {on} within {:.2} s after set_stats(true), none in 0.5 s after set_stats(false)", t.elapsed().as_secs_f64());
            let sec = solclient::win::present::secondary_monitor().unwrap().full;
            let windowed = rect();
            h.set_fullscreen(true).unwrap();
            h.set_fullscreen(true).unwrap(); // already so: nothing more
            wait_rect(&|r| r == (sec.left, sec.top, sec.right, sec.bottom));
            h.set_fullscreen(false).unwrap();
            wait_rect(&|r| r == windowed);
            assert!(unsafe { GetForegroundWindow() } != hwnd, "the lab window must not have the focus for this check");
            h.set_mouse_capture(true).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            let mut clip = RECT::default();
            unsafe {
                GetClipCursor(&mut clip).unwrap();
                let v = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
                assert_eq!((clip.left, clip.top, clip.right - clip.left, clip.bottom - clip.top), v, "the cursor was clipped without focus");
            }
            h.set_mouse_capture(false).unwrap();
            eprintln!("SLOT toggles: stats, fullscreen on the secondary and back, mouse capture without focus left the clip alone");
        }
        std::thread::sleep(Duration::from_secs(secs));
        assert!(h.is_running(), "the stream ended by itself");
        if round == 1 {
            let e = slot::start(cfg.clone()).err().expect("a second start while one runs must be refused");
            assert!(e.to_string().contains("already running"), "{e}");
        }
        let t = Instant::now();
        h.stop();
        h.stop(); // idempotent
        let t_none = Instant::now();
        while h.hwnd().is_some() && t_none.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(h.hwnd().is_none(), "the window handle is still given out after stop");
        let st = h.wait().unwrap_or_else(|e| panic!("wait {round}: {e}"));
        assert!(t.elapsed() < Duration::from_secs(6), "stop to wait returned took {:?}", t.elapsed());
        eprintln!("SLOT round {round} (packet size {packet_size}, quit on stop {quit_on_stop}): stopped and joined in {:.2} s; {st:?}", t.elapsed().as_secs_f64());
        assert!(st.presented > 0, "{st:?}");
        // After a quitting stop the host needs about 11 s to tear the session down (a start inside that window fails with a connect timeout).
        std::thread::sleep(Duration::from_secs(pause));
    }
    // The last stop quit the session: the host must report no app running (it takes its time, so poll).
    let (mut net, uid) = solclient::http::Net::paired("127.0.0.1", 63989, &cfg.state_dir.clone().unwrap()).unwrap();
    let t = Instant::now();
    let mut game = u32::MAX;
    while t.elapsed() < Duration::from_secs(40) && game != 0 {
        // the host answers late, or not at all, while it tears the session down: an Err is "not yet"
        if let Ok(i) = serverinfo::fetch(&mut net, true, &uid, &mut rand::thread_rng()) {
            game = i.current_game;
        }
        if game != 0 {
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    eprintln!("SLOT end: host current_game {game} after {:.1} s", t.elapsed().as_secs_f64());
    assert_eq!(game, 0, "an app is still running on the host");
}

/// A short play over IPv6: the host dialled at `[::1]:63989` (the lab Apollo needs `address_family = both`), as Solinear's forwarder will be. SECONDARY monitor,
/// view-only, no input, muted. The RTSP and UDP flows must follow the host we were given, not the address in sessionUrl0.
///   cargo test --release --test lab play_over_ipv6 -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn play_over_ipv6() {
    use solclient::slot::{self, Config};
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let _lab = Lab;
    let (rec, _, info, host_cert, _) = pair_with_retry();
    restrict_clients(&["solclient-test"]); // asserts the permissions itself
    let dir = std::path::Path::new(TMP).join("identity");
    solclient::identity::save_host_cert(&dir, &info.uniqueid, &host_cert).unwrap();
    drop(rec);
    let cfg = Config { host: "::1".into(), port: 63989, state_dir: Some(dir), size: (1920, 1080), fps: 60, secondary: true, muted: true, volume: Some(0.0), send_input: false, capture_system_keys: false, ..Config::default() };
    let h = slot::start(cfg).unwrap_or_else(|e| panic!("start over IPv6: {e}"));
    {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL};
        let sec = solclient::win::present::secondary_monitor().unwrap();
        let hwnd = windows::Win32::Foundation::HWND(h.hwnd().expect("no window") as *mut _);
        let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        assert!(unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool());
        assert_eq!((mi.rcMonitor.left, mi.rcMonitor.top), (sec.full.left, sec.full.top), "not on the secondary monitor");
    }
    assert!(h.wait_first_frame(Duration::from_secs(10)), "no first frame over IPv6");
    std::thread::sleep(Duration::from_secs(8));
    assert!(h.is_running(), "the stream ended by itself");
    h.stop();
    let st = h.wait().unwrap();
    eprintln!("IPV6: {st:?}");
    assert!(st.presented > 0 && st.frames_dropped == 0, "{st:?}");
}

/// Is a configured bitrate honoured by the host? One host session, three ~6 s rounds of 1080p60 at 5000, 50000 and 120000 kbit/s on the SECONDARY
/// monitor with the moving pattern; prints what the client received per round (the host's own figures are in its log). Quitting stops with a pause
/// (whether a resumed session takes a new bitrate is not known). View-only, no input, muted.
///   cargo test --release --test lab slot_bitrates -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn slot_bitrates() {
    use solclient::slot::{self, Config};
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let _lab = Lab;
    let pattern_exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples").join("bench_pattern.exe");
    assert!(pattern_exe.exists(), "build the examples first");
    let (rec, _, info, host_cert, _) = pair_with_retry();
    restrict_clients(&["solclient-test"]); // asserts the permissions itself
    let dir = std::path::Path::new(TMP).join("identity");
    solclient::identity::save_host_cert(&dir, &info.uniqueid, &host_cert).unwrap();
    drop(rec);
    let _pattern = Pattern::spawn_with(&pattern_exe, 200, &["--monitor", "secondary"]);
    std::thread::sleep(Duration::from_millis(1000));
    let cfg = Config { host: "127.0.0.1".into(), port: 63989, state_dir: Some(dir), size: (1920, 1080), fps: 60, secondary: true, muted: true, volume: Some(0.0), send_input: false, capture_system_keys: false, ..Config::default() };
    for kbps in [5_000, 50_000, 120_000] {
        let h = slot::start(Config { bitrate_kbps: Some(kbps), ..cfg.clone() }).unwrap_or_else(|e| panic!("start at {kbps}: {e}"));
        let t = Instant::now();
        std::thread::sleep(Duration::from_secs(6));
        h.stop();
        let secs = t.elapsed().as_secs_f64(); // the quit that follows is not part of the stream
        let st = h.wait().unwrap_or_else(|e| panic!("wait at {kbps}: {e}"));
        eprintln!("BITRATE {kbps} kbit/s: {:.0} kbit/s received over {secs:.1} s (video datagrams incl. FEC); presented {}, lost {}, FEC recovered {}; {st:?}", st.video_bytes as f64 * 8.0 / 1000.0 / secs, st.presented, st.frames_dropped, st.fec_recovered);
        if kbps != 120_000 {
            std::thread::sleep(Duration::from_secs(13)); // the host tears the session down in ~11 s
        }
    }
}

/// 5.1 surround against the lab host: a few seconds on the SECONDARY monitor, muted (session volume 0), view-only, no input. It proves the negotiation
/// (launch, ANNOUNCE and DESCRIBE layout accepted, the stream comes up and presents) and that the audio output was opened with 6 channels without an
/// error; it does NOT prove sound. The host sends no audio datagram while nothing plays on it (SPEC audio 10), so the number of audio packets played
/// is only printed. What it sounds like is for the owner to hear.
///   cargo test --release --test lab surround_live -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn surround_live() {
    use solclient::slot::{self, Config};
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let _lab = Lab;
    let cfg = lab_slot_config();
    let cfg = Config { audio: solclient::surround::Surround::S51, ..cfg };
    let h = slot::start(cfg).unwrap_or_else(|e| panic!("start: {e}"));
    std::thread::sleep(Duration::from_secs(5));
    h.stop();
    let st = h.wait().unwrap_or_else(|e| panic!("wait: {e}"));
    eprintln!("SURROUND 5.1: output opened with {} channels, audio packets played {} (zero is normal on a silent host), error {:?}; {st:?}", st.audio_channels, st.audio_played, st.audio_error);
    assert_eq!(st.audio_error, None, "the audio did not start or stopped on an error");
    assert_eq!(st.audio_channels, 6, "the output was not opened with 6 channels");
    assert!(st.presented > 0, "no picture was presented");
}

/// Read-only: which XInput slots have a controller, and which non-XInput controllers WinRT lists (no stream, no host, nothing written to a pad).
///   cargo test --release --test lab pads_listing -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn pads_listing() {
    for n in 0..solclient::pads::SLOTS {
        match solclient::win::pads::read(n) {
            Some(r) => eprintln!("PADS slot {n}: connected, packet number {}, buttons {:#06x}", r.packet, r.buttons),
            None => eprintln!("PADS slot {n}: empty"),
        }
    }
    // How slow is one read (an empty slot is the slow case): 200 calls per slot, microseconds.
    for n in 0..solclient::pads::SLOTS {
        let mut us: Vec<f64> = (0..200).map(|_| { let t = Instant::now(); let _ = solclient::win::pads::read(n); t.elapsed().as_secs_f64() * 1e6 }).collect();
        us.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!("PADS slot {n} read time: mean {:.1} us, p95 {:.1} us, max {:.1} us", us.iter().sum::<f64>() / 200.0, us[189], us[199]);
    }
    // The non-XInput list (WinRT RawGameController): empty at first in a new process, so it is asked twice, a second apart.
    for round in 0..2 {
        let all = solclient::win::rawpads::all();
        eprintln!("RAWPADS round {round}: {} listed", all.len());
        all.iter().for_each(|i| eprintln!("RAWPADS   vendor {:#06x} product {:#06x}, {} buttons, {} axes, {} switches, taken by our table: {}\nRAWPADS     at rest: {}", i.vendor, i.product, i.buttons, i.axes, i.switches, i.taken, i.at_rest));
        std::thread::sleep(Duration::from_secs(1));
    }
    // What runs on the play thread: the probe (`raw_list`, every 500 ms) and, per turn, one `raw` read of each taken pad (200 calls, microseconds).
    use solclient::pads::Source;
    let mut live = solclient::win::rawpads::Live::default();
    let stat = |what: &str, f: &mut dyn FnMut()| {
        let mut us: Vec<f64> = (0..200).map(|_| { let t = Instant::now(); f(); t.elapsed().as_secs_f64() * 1e6 }).collect();
        us.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!("RAWPADS {what}: mean {:.1} us, p95 {:.1} us, max {:.1} us", us.iter().sum::<f64>() / 200.0, us[189], us[199]);
    };
    stat("probe (raw_list)", &mut || drop(live.raw_list()));
    match live.raw_list().first() {
        Some(&(id, _)) => stat("per-turn read of a taken pad", &mut || { let _ = live.raw(id); }),
        None => eprintln!("RAWPADS no pad of our table is attached: the per-turn read was not measured"),
    }
}

/// The tone would play on the PC's speakers and the owner's PC must stay silent: no test plays it any more, and asking for it is refused.
/// Listening to sound is on the owner's checklist only.
fn tone_enabled() -> bool {
    assert!(std::env::var_os("SOLCLIENT_LAB_TONE").is_none(), "SOLCLIENT_LAB_TONE is refused: lab runs must be silent (the owner's PC plays it); sound is checked by the owner by hand");
    false
}

/// One `solclient play` as a library call in a real window (closed again on every path), driven by `each` (see
/// `Player::run_with`). Returns None when `cfg.hevc` was asked for and this PC has no HEVC decoder.
#[cfg(windows)]
fn play_once(net: &mut Net, uid: &str, list: &[apps::App], cfg: &StreamConfig, rng: &mut rand_chacha::ChaCha8Rng, secs: u64, each: impl FnMut(Duration, &mut solclient::win::present::Window) -> solclient::Result<()>) -> Option<solclient::win::play::Stats> {
    use solclient::win::play::Player;
    let mut player = Player::new(true, cfg.hevc).unwrap(); // muted: session volume 0 before the first sample
    if cfg.hevc && !player.hevc() {
        return None;
    }
    let cfg = StreamConfig { hevc: player.hevc(), ..*cfg };
    let session = session::start(net, uid, apps::find(list, "Desktop").unwrap(), &cfg, rng).unwrap();
    // The session is quit and the window closed (the player dropped) whatever happens.
    let played = stream::open(&mut rtsp::Tcp::new(&session.rtsp_url).unwrap(), &session, &cfg).and_then(|mut s| {
        let p = player.run_with(&mut s, Some(secs), each);
        let _ = s.finish();
        p
    });
    drop(player);
    session::quit(net, uid, rng).unwrap();
    Some(played.unwrap())
}

/// Width, height and distinct colours of a saved frame (BMP, bottom-up rows), and whether its first and last pixel
/// rows (bottom and top edge) are all black.
#[cfg(windows)]
fn read_shot(path: &std::path::Path) -> (u32, u32, usize, bool) {
    let f = std::fs::read(path).unwrap();
    let u32_at = |i: usize| u32::from_le_bytes(f[i..i + 4].try_into().unwrap());
    let (w, h) = (u32_at(18) as usize, u32_at(22) as usize);
    let rows: Vec<&[u8]> = f[u32_at(10) as usize..].chunks_exact((w * 3).div_ceil(4) * 4).map(|r| &r[..w * 3]).collect();
    let distinct = rows.iter().flat_map(|r| r.chunks_exact(3)).map(|p| [p[0], p[1], p[2]]).collect::<std::collections::HashSet<_>>().len();
    let black = |r: &[u8]| r.iter().all(|&b| b == 0);
    (w as u32, h as u32, distinct, black(rows[0]) && black(rows[h - 1]))
}

/// Deletes the saved frames (they show the lab PC's desktop) when dropped, unless SOLCLIENT_KEEP_SHOTS is set.
#[cfg(windows)]
struct Shots(Vec<std::path::PathBuf>);

#[cfg(windows)]
impl Drop for Shots {
    fn drop(&mut self) {
        if std::env::var_os("SOLCLIENT_KEEP_SHOTS").is_none() {
            self.0.iter().for_each(|p| drop(std::fs::remove_file(p)));
        }
    }
}

/// `solclient play` in a real window, ~5 s of H.264: a frame, then a resize (letterbox bars), Alt+Enter (borderless
/// fullscreen), Alt+Enter again (windowed again). The frames are deleted afterwards unless SOLCLIENT_KEEP_SHOTS is set
/// (they show the lab PC's desktop). Then ~3 s of HEVC with one frame, when the host offers it and this PC decodes it.
#[cfg(windows)]
fn play_phase(net: &mut Net, uid: &str, list: &[apps::App], cfg: &StreamConfig, rng: &mut rand_chacha::ChaCha8Rng) {
    let dir = std::path::Path::new("E:/solinear-build/tmp");
    let _ = std::fs::create_dir_all(dir);
    let shots = Shots(["start", "resized", "fullscreen", "restored", "hevc"].iter().map(|n| dir.join(format!("lab-shot-{n}.bmp"))).collect());
    drop(Shots(shots.0.clone())); // clear leftovers of an earlier run
    let shots_ref = &shots.0;
    let at = |s: f64| Duration::from_secs_f64(s);
    // Nothing in the closure asserts: a panic there would skip session::quit. It records, the checks come after.
    let (mut step, mut monitor, mut went_fullscreen, mut left_fullscreen) = (0, (0, 0), false, false);
    let stats = play_once(net, uid, list, cfg, rng, 5, |t, w| {
        let next = match step {
            0 if t >= at(1.0) => w.screenshot(&shots_ref[0]),
            1 if t >= at(1.4) => {
                w.set_client_size(800, 600);
                Ok(())
            }
            2 if t >= at(2.0) => w.screenshot(&shots_ref[1]),
            3 if t >= at(2.2) => {
                w.post_alt_enter();
                Ok(())
            }
            4 if t >= at(3.0) => {
                (monitor, went_fullscreen) = (w.monitor_size(), w.is_fullscreen());
                w.screenshot(&shots_ref[2])
            }
            5 if t >= at(3.2) => {
                w.post_alt_enter();
                Ok(())
            }
            6 if t >= at(4.0) => {
                left_fullscreen = !w.is_fullscreen();
                w.screenshot(&shots_ref[3])
            }
            _ => return Ok(()),
        };
        step += u32::from(next.is_ok());
        next
    })
    .unwrap();
    eprintln!("play: {stats:?}");
    // Read every frame first; the guard deletes them when the test ends, however it ends.
    let seen: Vec<_> = if step == 7 { shots.0[..4].iter().map(|p| read_shot(p)).collect() } else { Vec::new() };
    assert!(stats.presented >= 30, "only {} frames presented", stats.presented);
    assert_eq!(step, 7, "the window script did not finish");
    eprintln!("frames (w, h, distinct colours, black top and bottom rows): {seen:?}, monitor {monitor:?}");
    assert_eq!((seen[0].0, seen[0].1), (1280, 720), "the window did not open at the stream size");
    assert!(seen[0].2 > 50, "the first frame is nearly a flat colour");
    assert_eq!((seen[1].0, seen[1].1), (800, 600));
    assert!(seen[1].2 > 50 && seen[1].3, "the 4:3 frame has no black bars above and below");
    assert!(went_fullscreen, "Alt+Enter did not make the window fullscreen");
    assert_eq!((seen[2].0, seen[2].1), monitor, "the fullscreen frame is not the monitor's size");
    assert!(seen[2].2 > 50, "the fullscreen frame is nearly a flat colour");
    assert!(left_fullscreen, "the second Alt+Enter did not restore the window");
    assert_eq!((seen[3].0, seen[3].1), (800, 600), "the window did not return to its windowed size");

    let mut hevc_shot = false;
    match play_once(net, uid, list, &StreamConfig { hevc: true, ..*cfg }, rng, 3, |t, w| if !hevc_shot && t >= at(1.5) { hevc_shot = true; w.screenshot(&shots.0[4]) } else { Ok(()) }) {
        None => eprintln!("hevc: no HEVC decoder on this PC, not verified"),
        Some(h) => {
            eprintln!("hevc play: {h:?}");
            if h.codec == solclient::video::Codec::Hevc {
                assert!(h.presented >= 20, "only {} HEVC frames presented", h.presented);
                let f = read_shot(&shots.0[4]);
                eprintln!("hevc frame: {f:?}");
                assert!((f.0, f.1) == (1280, 720) && f.2 > 50);
            } else {
                eprintln!("hevc: the host does not offer HEVC, H.264 was used");
            }
        }
    }
}

struct Run {
    frames: Vec<Frame>,
    audio: Vec<AudioPacket>,
    audio_tap: Vec<Vec<u8>>,
    audio_stats: audio::Stats,
    control_tap: Vec<(bool, Vec<u8>)>,
    video_tap: Vec<Vec<u8>>,
    stats: Stats,
}

/// The frequency of the committed audio fixture's tone (a silent desktop gives no audio datagram; nothing plays a tone any more).
const TONE_HZ: f64 = 440.0;

/// Runs the session loop for `secs`, collects every frame, then stops control and video.
fn drive(mut stream: Stream, secs: u64) -> Run {
    let (mut frames, mut audio) = (Vec::new(), Vec::new());
    let t0 = Instant::now();
    // A still desktop sends few frames and the host can be slow to start: wait for 30 frames, up to 10 s.
    while t0.elapsed() < Duration::from_secs(secs) || (frames.len() < 30 && t0.elapsed() < Duration::from_secs(10)) {
        stream.step(|o| match o {
            Output::Frame(f) => frames.push(f),
            Output::Audio(a) => audio.push(a),
        })
        .expect("stream died");
    }
    let (control_tap, video_tap, audio_tap) = (std::mem::take(&mut stream.control.tap), stream.video.tap(), stream.audio.tap());
    let (stats, audio_stats) = stream.finish().unwrap();
    Run { frames, audio, audio_tap, audio_stats, control_tap, video_tap, stats }
}

/// NAL unit types of an Annex B buffer, in order.
fn nal_types(b: &[u8]) -> Vec<u8> {
    (0..b.len().saturating_sub(3)).filter(|&i| b[i..i + 3] == [0, 0, 1]).map(|i| b[i + 3] & 0x1F).collect()
}

fn check_stream(frames: &[Frame], secs: u64) {
    assert!(frames.len() >= 30, "only {} frames in {secs} s", frames.len());
    let first = &frames[0];
    assert!(first.is_idr(), "first frame has type {}", first.frame_type);
    assert!(first.data.starts_with(&[0, 0, 0, 1]) || first.data.starts_with(&[0, 0, 1]));
    let t = nal_types(&first.data);
    assert!(t.contains(&7) && t.contains(&8) && t.contains(&5), "IDR frame NAL types {t:?}: need SPS 7, PPS 8, IDR slice 5");
    assert!(frames.iter().all(|f| f.data.starts_with(&[0, 0, 0, 1]) || f.data.starts_with(&[0, 0, 1])), "a frame does not start with a start code");
    assert!(frames.windows(2).all(|w| w[0].index < w[1].index));

    let _ = std::fs::create_dir_all("E:/solinear-build/tmp");
    let path = "E:/solinear-build/tmp/lab.h264";
    std::fs::write(path, frames.iter().flat_map(|f| f.data.iter().copied()).collect::<Vec<u8>>()).unwrap();
    // Decode check when ffmpeg happens to be installed; silently skipped otherwise.
    if let Ok(o) = Command::new("ffmpeg").args(["-v", "error", "-f", "h264", "-i", path, "-f", "null", "-"]).output() {
        eprintln!("ffmpeg: {} stderr {:?}", o.status, String::from_utf8_lossy(&o.stderr));
        assert!(o.status.success() && o.stderr.is_empty(), "ffmpeg could not decode {path}: {}", String::from_utf8_lossy(&o.stderr));
        let p = Command::new("ffprobe").args(["-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=nb_read_frames,width,height", "-of", "csv=p=0", "-f", "h264", path]).output();
        if let Ok(p) = p {
            eprintln!("ffprobe (width,height,frames): {}", String::from_utf8_lossy(&p.stdout).trim());
        }
    }
}

/// Every packet arrived, in order, none lost; written as Ogg Opus and, when ffmpeg is at hand, decoded as stereo 48 kHz.
fn check_audio(packets: &[AudioPacket], name: &str) {
    assert!(packets.len() >= 100, "only {} audio packets", packets.len());
    assert!(packets.iter().all(|p| !p.is_gap()), "{} gaps on loopback", packets.iter().filter(|p| p.is_gap()).count());
    assert!(packets.windows(2).all(|w| w[1].seq == w[0].seq.wrapping_add(1) && w[1].timestamp == w[0].timestamp + 5), "audio packets out of order");
    let sizes = packets.iter().map(|p| p.data.len());
    eprintln!("{name}: {} packets, {}..{} bytes, first {:02x?}", packets.len(), sizes.clone().min().unwrap(), sizes.max().unwrap(), &packets[0].data[..16.min(packets[0].data.len())]);
    let _ = std::fs::create_dir_all("E:/solinear-build/tmp");
    let path = format!("E:/solinear-build/tmp/{name}");
    let mut o = OggOpus::new(std::io::BufWriter::new(std::fs::File::create(&path).unwrap()), 1).unwrap();
    packets.iter().for_each(|p| o.packet(&p.data, 240).unwrap());
    std::io::Write::flush(&mut o.finish().unwrap()).unwrap();
    // Silently skipped when ffmpeg is not on PATH.
    let Ok(o) = Command::new("ffmpeg").args(["-v", "error", "-i", &path, "-f", "null", "-"]).output() else { return };
    eprintln!("ffmpeg on {name}: {} stderr {:?}", o.status, String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success() && o.stderr.is_empty(), "ffmpeg could not decode {path}: {}", String::from_utf8_lossy(&o.stderr));
    let p = Command::new("ffprobe").args(["-v", "error", "-select_streams", "a:0", "-show_entries", "stream=codec_name,channels,sample_rate:format=duration", "-of", "default=nw=1", &path]).output().unwrap();
    let text = String::from_utf8_lossy(&p.stdout).into_owned();
    eprintln!("ffprobe on {name}: {}", text.replace('\n', " "));
    let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).unwrap_or_else(|| panic!("ffprobe gave no {k}: {text}")).to_string();
    assert_eq!((field("codec_name").as_str(), field("channels").as_str(), field("sample_rate").as_str()), ("opus", "2", "48000"));
    let (secs, want) = (field("duration").parse::<f64>().unwrap(), packets.len() as f64 * 0.005);
    assert!((secs - want).abs() < 0.03, "duration {secs} s for {} packets of 5 ms", packets.len());
}

/// 3 consecutive whole blocks (4 data and 2 parity datagrams) of the encrypted run, in arrival order, with the key to
/// decrypt them. They are taken from the steady part of the stream, after the first 100 ms: the tone starts from
/// silence, so the first blocks are no clean tone. Written only when they decode to our own tone: the lab PC's other
/// sounds must never reach a fixture.
fn write_audio_fixture(tap: &[Vec<u8>], key: &[u8; 16], key_id: u32) {
    let mut count = std::collections::BTreeMap::<u16, usize>::new();
    tap.iter().for_each(|d| *count.entry(audio_shard(d).0).or_default() += 1);
    let mut whole: Vec<u16> = Vec::new();
    for d in tap {
        let b = audio_shard(d).0;
        if count[&b] == 6 && !whole.contains(&b) {
            whole.push(b);
        }
    }
    let at = (20..whole.len().saturating_sub(2)).find(|&i| whole[i + 1] == whole[i].wrapping_add(4) && whole[i + 2] == whole[i].wrapping_add(8));
    let bases = &whole[at.expect("no 3 whole consecutive blocks among the datagrams")..][..3];
    let keep: Vec<Vec<u8>> = tap.iter().filter(|d| bases.contains(&audio_shard(d).0)).cloned().collect();
    let mut q = AudioQueue::new(5, Some((*key, key_id)));
    let packets = audio_packets(&mut q, keep.clone());
    assert_eq!(packets.len(), 12);
    match tone_share(&packets) {
        Some(share) if share > 0.9 => {
            write_audio(&audio_fixtures(), &keep, key, key_id);
            eprintln!("audio fixture: {} datagrams, blocks {bases:?}, {:.0}% of the decoded energy is the 440 Hz tone", keep.len(), share * 100.0);
        }
        other => eprintln!("audio fixture NOT written: tone share {other:?} (None: no ffmpeg to check with)"),
    }
}

/// Share of the decoded signal's power at 440 Hz (one Goertzel bin), by ffmpeg's decode of the packets.
fn tone_share(packets: &[AudioPacket]) -> Option<f64> {
    let path = "E:/solinear-build/tmp/fixture.opus";
    let mut o = OggOpus::new(std::fs::File::create(path).ok()?, 1).unwrap();
    packets.iter().for_each(|p| o.packet(&p.data, 240).unwrap());
    o.finish().unwrap();
    let out = Command::new("ffmpeg").args(["-v", "error", "-i", path, "-f", "f32le", "-ac", "1", "-"]).output().ok()?;
    let x: Vec<f64> = out.stdout.chunks_exact(4).skip(240).map(|b| f32::from_le_bytes(b.try_into().unwrap()) as f64).collect();
    let (mut re, mut im) = (0.0, 0.0);
    for (n, v) in x.iter().enumerate() {
        let w = std::f64::consts::TAU * TONE_HZ / 48_000.0 * n as f64;
        (re, im) = (re + v * w.cos(), im + v * w.sin());
    }
    let n = x.len() as f64;
    let amplitude = 2.0 * (re * re + im * im).sqrt() / n;
    let _ = std::fs::remove_file(path);
    Some(amplitude * amplitude / 2.0 / (x.iter().map(|v| v * v).sum::<f64>() / n).max(1e-12))
}

/// Pairs with the lab host and returns a slot Config for the SECONDARY monitor (1920x1080 at 60, muted, no input of any kind). Call guard_monitor first.
#[cfg(windows)]
fn lab_slot_config() -> solclient::slot::Config {
    let (rec, _, info, host_cert, _) = pair_with_retry();
    restrict_clients(&["solclient-test"]); // asserts the permissions itself
    let dir = std::path::Path::new(TMP).join("identity");
    solclient::identity::save_host_cert(&dir, &info.uniqueid, &host_cert).unwrap();
    drop(rec);
    solclient::slot::Config { host: "127.0.0.1".into(), port: 63989, state_dir: Some(dir), size: (1920, 1080), fps: 60, secondary: true, muted: true, volume: Some(0.0), send_input: false, capture_system_keys: false, ..Default::default() }
}

/// The host's own running-app field (`current_game`), None while it does not answer (it is slow while it tears a session down).
#[cfg(windows)]
fn running_app(dir: &std::path::Path) -> Option<u32> {
    let (mut net, uid) = Net::paired("127.0.0.1", 63989, dir).ok()?;
    serverinfo::fetch(&mut net, true, &uid, &mut rand::thread_rng()).ok().map(|i| i.current_game)
}

/// Polls `running_app` until it is `want_zero` (or non-zero), at most 40 s; returns the last value seen.
#[cfg(windows)]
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
#[cfg(windows)]
fn host_bitrate_lines(from: u64) -> String {
    let log = std::fs::read(r"E:\solinear-lab-host\apollo.log").unwrap_or_default();
    let tail = String::from_utf8_lossy(&log[(from as usize).min(log.len())..]).into_owned();
    tail.lines().filter(|l| l.to_lowercase().contains("bitrate")).map(|l| l.split("]: ").last().unwrap_or(l).trim().to_string()).collect::<Vec<_>>().join(" | ")
}

/// High bitrate on busy content: the lab host captures the SECONDARY monitor, which `bench_pattern --noise` covers with random 8x8 blocks that change
/// every frame (hard to compress). One host start, four ~15 s rounds of 1080p60 at 20000, 60000, 120000 and 150000 kbit/s with quitting stops and a pause
/// between (a resumed session might keep its old bitrate). Prints per round what was asked, what the host log says, what arrived and what was lost.
/// View-only, no input, muted.
///   cargo build --release --examples && cargo test --release --test lab bitrate_busy -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn bitrate_busy() {
    use solclient::slot;
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let _lab = Lab;
    let pattern_exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples").join("bench_pattern.exe");
    assert!(pattern_exe.exists(), "build the examples first");
    let cfg = lab_slot_config();
    let mut pattern = Pattern::spawn_with(&pattern_exe, 600, &["--monitor", "secondary", "--noise"]); // dropped (killed) at the end
    std::thread::sleep(Duration::from_millis(1500));
    let mut bad = Vec::new();
    for kbps in [20_000, 60_000, 120_000, 150_000] {
        let log_at = std::fs::metadata(r"E:\solinear-lab-host\apollo.log").map(|m| m.len()).unwrap_or(0);
        let h = match slot::start(slot::Config { bitrate_kbps: Some(kbps), ..cfg.clone() }) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("BUSY {kbps} kbit/s: start FAILED: {e}");
                bad.push(format!("{kbps}: start failed"));
                std::thread::sleep(Duration::from_secs(13));
                continue;
            }
        };
        // The byte count starts when the stream opens (inside `start`), so the clock starts as `start` returns, just before the wait for the first frame.
        let t = Instant::now();
        let first = h.wait_first_frame(Duration::from_secs(10));
        std::thread::sleep(Duration::from_secs(15).saturating_sub(t.elapsed()));
        let alive = h.is_running();
        let noise_up = pattern.0.try_wait().unwrap().is_none();
        h.stop();
        let secs = t.elapsed().as_secs_f64(); // the quit that follows is not part of the stream
        let log = host_bitrate_lines(log_at);
        match h.wait() {
            Ok(st) => {
                eprintln!("BUSY {kbps} kbit/s asked; host log: [{log}]; received {:.0} kbit/s over {secs:.1} s (video datagrams incl. FEC, clock from `start` returning); {:?}; first frame {first}, still streaming at the end {alive}, noise program running {noise_up}; frames received {}, lost/dropped {}, FEC recovered {}, decoded {}, presented {} ({:.1} fps), mean decode call {:.2} ms", st.video_bytes as f64 * 8.0 / 1000.0 / secs, st.codec, st.frames_received, st.frames_dropped, st.fec_recovered, st.decoded, st.presented, st.presented as f64 / secs, st.avg_decode_ms);
                if !(first && alive && noise_up && st.presented as f64 >= 0.9 * 60.0 * secs) {
                    bad.push(format!("{kbps}: first {first}, alive {alive}, noise up {noise_up}, presented {} of about {:.0}", st.presented, 60.0 * secs));
                }
            }
            Err(e) => {
                eprintln!("BUSY {kbps} kbit/s: the stream FAILED: {e}; host log: [{log}]; first frame {first}, still streaming at the end {alive}");
                bad.push(format!("{kbps}: stream failed"));
            }
        }
        std::thread::sleep(Duration::from_secs(13)); // the host tears the session down in ~11 s
    }
    assert!(bad.is_empty(), "rounds that did not pass: {bad:?}");
}

/// Does a stop that does not quit really leave the app running, and does the next start take the RESUME path? One host start, four rounds of ~5 s on
/// the SECONDARY monitor: (1) fresh launch, no quit; (2) start again: must resume; (3) resume again, this stop quits; the host's running-app field must
/// go back to 0; (4) fresh launch again, quitting stop, field back to 0. Prints start-to-first-frame per round. View-only, no input, muted.
///   cargo test --release --test lab slot_resume -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn slot_resume() {
    use solclient::slot;
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let _lab = Lab;
    let cfg = lab_slot_config();
    let dir = cfg.state_dir.clone().unwrap();
    // (quit on stop, must resume, the host's running app after the stop is non-zero)
    for (n, &(quit_on_stop, resume)) in [(false, false), (false, true), (true, true), (true, false)].iter().enumerate() {
        let round = n + 1;
        let t = Instant::now();
        let h = slot::start(slot::Config { quit_on_stop, ..cfg.clone() }).unwrap_or_else(|e| panic!("start {round}: {e}"));
        let started = t.elapsed();
        assert!(h.wait_first_frame(Duration::from_secs(10)), "round {round}: no first frame");
        let first = t.elapsed();
        std::thread::sleep(Duration::from_secs(5));
        h.stop();
        let st = h.wait().unwrap_or_else(|e| panic!("wait {round}: {e}"));
        eprintln!("RESUME round {round} ({}, quit on stop {quit_on_stop}): start returned after {:.2} s, first frame {:.0} ms after the start call; presented {}, resumed flag {}", if resume { "expects resume" } else { "expects fresh launch" }, started.as_secs_f64(), first.as_secs_f64() * 1000.0, st.presented, st.resumed);
        assert!(st.presented > 0, "{st:?}");
        assert_eq!(st.resumed, resume, "round {round}: {st:?}");
        if quit_on_stop {
            let g = wait_running_app(&dir, true);
            eprintln!("RESUME round {round}: after the quitting stop the host's running app became {g:?}");
            assert_eq!(g, Some(0), "an app is still running on the host");
            std::thread::sleep(Duration::from_secs(13));
        } else {
            let g = running_app(&dir);
            eprintln!("RESUME round {round}: after the stop with no quit the host's running app is {g:?}");
            assert!(g.is_some_and(|g| g != 0), "the app is not running on the host after a no-quit stop: {g:?}");
        }
    }
}

/// `solclient play` from the command line (the built exe) against the lab host: paired state folder through SOLCLIENT_HOME, SECONDARY monitor, 8 s, stats
/// overlay on, muted, no input. Exit code 0, the stderr line `first frame after <ms> ms`, and the child's window (found by its pid) on the secondary.
///   cargo test --release --test lab play_command_line -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn play_command_line() {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::*;
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let _lab = Lab;
    let cfg = lab_slot_config();
    let sec = solclient::win::present::secondary_monitor().unwrap().full;
    let mut child = Kill(Command::new(env!("CARGO_BIN_EXE_solclient"))
        .args(["play", "127.0.0.1:63989", "Desktop", "--monitor", "secondary", "--seconds", "8", "--stats", "--mute", "--volume", "0"])
        .env("SOLCLIENT_HOME", cfg.state_dir.as_ref().unwrap())
        .stderr(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap());
    let (mut err, mut out) = (child.0.stderr.take().unwrap(), child.0.stdout.take().unwrap());
    let err = std::thread::spawn(move || { let mut s = String::new(); std::io::Read::read_to_string(&mut err, &mut s).ok(); s });
    let out = std::thread::spawn(move || { let mut s = String::new(); std::io::Read::read_to_string(&mut out, &mut s).ok(); s });
    // The child's visible top-level windows, by pid, until it has one (then its rect is compared with the monitors).
    struct Find(u32, Vec<RECT>);
    unsafe extern "system" fn each(w: HWND, l: LPARAM) -> BOOL {
        let f = &mut *(l.0 as *mut Find);
        let mut pid = 0;
        GetWindowThreadProcessId(w, Some(&mut pid));
        let mut r = RECT::default();
        if pid == f.0 && IsWindowVisible(w).as_bool() && GetWindowRect(w, &mut r).is_ok() {
            f.1.push(r);
        }
        BOOL(1)
    }
    let t = Instant::now();
    let mut rects = vec![];
    while t.elapsed() < Duration::from_secs(30) && rects.is_empty() && child.0.try_wait().unwrap().is_none() {
        let mut f = Find(child.0.id(), vec![]);
        unsafe { let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize)); }
        rects = f.1;
        std::thread::sleep(Duration::from_millis(100));
    }
    let status = loop {
        if let Some(s) = child.0.try_wait().unwrap() {
            break s;
        }
        if t.elapsed() > Duration::from_secs(60) {
            let _ = child.0.kill();
            panic!("solclient play did not exit in 60 s");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let (err, out) = (err.join().unwrap(), out.join().unwrap());
    eprintln!("CLI: exit {status}; window rects {:?}; secondary {:?}\nCLI stderr:\n{err}\nCLI stdout:\n{out}", rects.iter().map(|r| (r.left, r.top, r.right, r.bottom)).collect::<Vec<_>>(), (sec.left, sec.top, sec.right, sec.bottom));
    assert!(status.success(), "exit {status}");
    let line = err.lines().find_map(|l| l.strip_prefix("first frame after ")).expect("no `first frame after <ms> ms` line on stderr");
    assert!(line.strip_suffix(" ms").and_then(|n| n.parse::<u64>().ok()).is_some(), "{line:?}");
    assert!(!rects.is_empty(), "no window of the child was seen");
    // A window is on the secondary when its centre is inside the secondary's rectangle and outside nothing else matters: the primary is another rectangle.
    assert!(rects.iter().any(|r| { let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2); cx >= sec.left && cx < sec.right && cy >= sec.top && cy < sec.bottom }), "the window is not on the secondary monitor");
}

/// 10-bit SDR end to end on the SECONDARY monitor (slice C of client/DESIGN-HDR.md), through the slot's own play path (`slot::play_session`, as `solclient play
/// --10bit` runs it): HEVC Main10 asked of the lab host (dynamicRangeMode 1, no hdrMode), decoded as P010, converted by the video processor into the 8-bit SDR
/// window, 8 s at 1080p60, muted, view-only, the window parked below the pattern (`bench_pattern --monitor secondary`, top-left corner of the secondary).
/// Asserts: the host offers Main10, first frame, HEVC and 10-bit pictures, at least 90% of the frames presented, none dropped, and the pattern's barcode read
/// back from the P010 luma (high byte) in at least 90% of the frames. NEVER RUN so far (an owner item: it is the first 10-bit session of the lab host, and
/// the host's display-HDR code runs in the session path). One host start. Build the pattern first: `cargo build --release --example bench_pattern`.
///   cargo test --release --test lab ten_bit_live -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn ten_bit_live() {
    use solclient::slot::{self, CodecChoice, Config, Extras};
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let _lab = Lab;
    let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples").join("bench_pattern.exe");
    assert!(exe.exists(), "build the pattern program first (see this test's doc): {}", exe.display());
    let cfg = lab_slot_config();
    let (mut net, uid) = Net::paired("127.0.0.1", 63989, cfg.state_dir.as_ref().unwrap()).unwrap();
    let mask = serverinfo::fetch(&mut net, true, &uid, &mut rand::thread_rng()).unwrap().codec_support;
    eprintln!("TEN-BIT host codec support {mask:#x}");
    assert!(mask & serverinfo::HEVC_MAIN10 != 0, "the lab host does not offer HEVC Main10 (codec support {mask:#x}): nothing to test");
    let (secs, fps) = (8u64, 60u32);
    let cfg = Config { fps, codec: CodecChoice::Hevc, ten_bit: true, seconds: Some(secs), ..cfg };
    let pattern = Pattern::spawn_with(&exe, secs + 30, &["--monitor", "secondary"]);
    std::thread::sleep(Duration::from_millis(1000));
    let extras = Extras { bench: Some((1920, 1080)), print_first_frame: true, ..Default::default() };
    let played = slot::play_session(&cfg, &extras, None, None, &mut net, &uid);
    let tally = pattern.finish();
    let played = played.unwrap_or_else(|e| panic!("10-bit run failed: {e}"));
    let (play, video) = (played.play, played.video);
    let (samples, _) = play.bench.clone().unwrap_or_default();
    let barcode = samples.iter().filter(|x| x.t_host.is_some()).count();
    eprintln!("TEN-BIT host HDR message (0x010e): {:?}", play.hdr);
    eprintln!("TEN-BIT {:?}, pictures {} bit; presented {} of {} decoded in {secs} s at {fps} fps, video frames {} dropped {} FEC {}, barcode readable in {barcode} of {} samples; pattern: {tally}", play.codec, play.bit_depth, play.presented, play.decoded, video.frames, video.dropped, video.recovered, samples.len());
    assert!(play.presented > 0, "no first frame");
    assert!(play.hdr.is_none_or(|h| !h.enabled), "the host says HDR is on ({:?}): this is the 10-bit SDR test, the display must be SDR", play.hdr);
    assert_eq!((play.codec, play.bit_depth), (solclient::video::Codec::Hevc, 10));
    assert!(play.presented * 10 >= u64::from(fps) * secs * 9, "presented {} of {} expected", play.presented, u64::from(fps) * secs);
    assert_eq!(video.dropped, 0, "frames dropped");
    assert!(!samples.is_empty() && barcode * 10 >= samples.len() * 9, "the pattern's barcode read from P010 luma in {barcode} of {} frames", samples.len());
}

/// AV1 live (`--codec av1`) through the slot on the SECONDARY monitor: the host must offer AV1 Main 8-bit, 1080p60 for about 6 s, muted (volume 0),
/// view-only, no input. Asserts a first frame, AV1 pictures decoded and presented, and prints the stats line. NEVER RUN by the builder: the
/// orchestrator runs it (it is the first AV1 session against the lab host). One host start.
///   cargo test --release --test lab av1_live -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn av1_live() {
    use solclient::slot::{self, CodecChoice, Config};
    let _live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    guard_monitor(true);
    let _lab = Lab;
    let cfg = lab_slot_config();
    let (mut net, uid) = Net::paired("127.0.0.1", 63989, cfg.state_dir.as_ref().unwrap()).unwrap();
    let mask = serverinfo::fetch(&mut net, true, &uid, &mut rand::thread_rng()).unwrap().codec_support;
    eprintln!("AV1 host codec support {mask:#x}");
    assert!(mask & serverinfo::AV1_MAIN8 != 0, "the lab host does not offer AV1 Main 8-bit (codec support {mask:#x}): nothing to test");
    let h = slot::start(Config { codec: CodecChoice::Av1, ..cfg }).unwrap_or_else(|e| panic!("start with AV1: {e}"));
    if !(h.wait_first_frame(Duration::from_secs(10)) && h.first_frame()) {
        h.stop();
        panic!("no first frame in 10 s; the stream's own result: {:?}", h.wait());
    }
    std::thread::sleep(Duration::from_secs(6));
    assert!(h.is_running(), "the stream ended by itself");
    h.stop();
    let st = h.wait().unwrap();
    eprintln!("AV1: {st:?}");
    assert_eq!(st.codec, solclient::video::Codec::Av1);
    assert!(st.decoded > 0 && st.presented > 0, "{st:?}");
}
