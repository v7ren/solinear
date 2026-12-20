use rand::{rngs::OsRng, Rng};
use solclient::http::{Net, Transport};
use solclient::identity::{self, Identity};
use solclient::ogg::OggOpus;
use solclient::session::{self, StreamConfig};
use solclient::stream::Output;
use std::io::Write;
use solclient::{apps, mdns, pair::pair, rtsp, serverinfo, stream, wake, Result};

const USAGE: &str = "usage: solclient info|apps <host[:port]> | solclient quit <host[:port]> [--app <title or id>] (without --app it ends whatever runs on the host, for a person who wants that; with --app only that app, and nothing is sent when the host runs nothing or another app) | solclient pair <host[:port]> [--otp <4-digit PIN> <passphrase>] (without --otp a PIN is shown for you to type on the host; with it the pairing needs no one at the host: the PIN and passphrase come from the host administrator's one-time password, Apollo only, valid 180 s; note the passphrase is visible to other programs in the command line) (an IPv6 address with a port needs brackets, [::1]:57989) | solclient discover [seconds] (hosts on this network by mDNS, default 3 s: name, address, port) | solclient wake <mac|host> [broadcast address] (Wake-on-LAN, UDP port 9, default 255.255.255.255; a host name or IPv4 address works after info or pair has seen that host once) | solclient boxart <host[:port]> <app title or id> <out.png> (never overwrites) | solclient launch|handshake <host[:port]> <app title or id> | solclient record <host[:port]> <app> <seconds> <out.h264> (also writes <out>.opus) | solclient play <host[:port]> <app> [--seconds N] [--shot <file.bmp>] [--mute] [--send-input] [--no-gamepad] [--no-rumble] [--system-keys] [--clipboard (Apollo: syncs clipboard TEXT with the host when the window gains or loses the focus, only when the host grants this client the clipboard permission; sends this PC's clipboard text to the host, so off by default; the first focus pushes what was copied BEFORE the stream started; text marked private by its program (password managers) is not sent; texts over 1 MiB are not sent or taken; the text is never printed)] [--codec h264|hevc|av1|auto] [--size WxH] [--fps N] [--packet-size N (multiple of 16, 512 to 1392, default 1392)] [--bitrate kbit/s (1000 to 150000, default from size and fps) | --bitrate auto (off by default: the bitrate follows the loss, down on loss that lasts and up again after a long clean stretch, never above the figure given or the default and not below 2000; each step reopens the stream, a short hitch, not measured yet; without --reconnect a step whose reopen fails ends the stream)] [--reconnect (Windows and macOS; off by default until it has run against a host; --no-reconnect says the same as leaving it out: a stream whose network goes away, nothing from the host for 6 s, keeps its window and last picture, says so, and resumes the app when the host answers again, for up to 30 s; never when the host ended the session itself or no longer runs the app, and not a sixth time in 5 minutes)] [--rfi: ask the host to repair a loss from an older good picture instead of a full new one (not yet run against a host; off by default)] [--loss-log (every IDR or invalidation request prints a line with its reason to stderr)] [--range limited|full (colour range asked of the host and shown, default full: 0-255; limited is 16-235; 8-bit only, --10bit stays limited)] [--10bit (10-bit SDR: HEVC Main10 asked of the host and decoded as P010, shown in the 8-bit SDR window; HEVC only; refused when this PC cannot decode Main10 or the host does not offer it; off by default)] [--vsync] [--no-tearing] [--no-waitable] [--capture-mouse] [--mouse relative|absolute] [--reverse-scroll] [--swap-mouse-buttons] [--stats] [--overlay (the stats overlay is on from the start; the same as setting the environment variable SOLCLIENT_OVERLAY=1; on macOS --stats only prints the end-of-run lines and --overlay is the on-screen text: resolution and codec, fps in / decoded / shown, round trip (ENet's, whole ms), host time, decode, present, receive to present, lost/dropped, bitrate; updated about once a second; toggle with Ctrl+Option+Shift+S (Mac) or Ctrl+left Alt+Shift+S (Windows), never sent to the host)] [--monitor secondary|primary] [--volume 0..1 (--mute overrides it)] [--audio stereo|5.1|7.1 (default stereo; normal quality; a device with fewer channels is mixed down by Windows)] [--fullscreen] [--bench [--desktop WxH] [--csv file] [--display-stats]] (Windows; Ctrl+Alt+G captures the mouse: the cursor is confined to the window and hidden, motion goes to the host as relative moves (only with --send-input; otherwise it is only counted); the same key or losing focus, minimising or closing releases it; Ctrl+Alt+S (or --stats at the start) shows the stats overlay: stream size and codec, fps presented, decode and present time, first packet to present, lost/dropped, FEC recoveries, host time; --capture-mouse starts captured when the window first gets focus; --mouse absolute is the remote desktop mouse: nothing is captured or hidden, every move over the picture goes to the host as an absolute position (outside the picture clamped to its edge; Ctrl+Alt+G and --capture-mouse then do nothing); --reverse-scroll flips the vertical wheel; --swap-mouse-buttons exchanges left and right; without --send-input input is only counted; the keys still work; in the window Ctrl+Alt+Shift+Q leaves the stream, +S stats overlay, +X fullscreen, +Z mouse capture, +M relative or absolute mouse (relative captures), +D minimise: handled here, never sent to the host; --monitor secondary centres the window on the first non-primary monitor; --volume sets this program's audio session volume, default 1, the old level is put back at the end; --bench reads the examples/bench_pattern.rs barcode from every decoded frame and prints latency numbers, --desktop is the host screen size, default 1920x1080; --vsync presents with sync interval 1 (default 0; on macOS the system already shows a window's pictures in step with the display, so --vsync changes nothing there); latency options: --no-tearing presents without ALLOW_TEARING (play uses it by default where the system supports it, when V-sync is off), --no-waitable turns off the waitable swap chain with frame latency 1 that play uses by default, --fullscreen starts borderless fullscreen (with --bench it covers the pattern: the desktop-composed rows are then left out), --display-stats (with --bench) reads the swap chain frame statistics and GPU queries and reports first packet to displayed; env SOLCLIENT_RX_OPT=timeout,rcvbuf,prio|all switches on receive path changes (all off by default; an unknown word is an error); --send-input sends your keyboard, mouse and controllers (XInput, and Sony DualSense / DualShock 4 through Windows.Gaming.Input; read while the window is in front, one neutral state when it is not) to the host, off by default: input is then only counted, --no-gamepad does not read controllers at all; the host's rumble drives the pad's motors only with --send-input (the host rumbles only pads it was told about), stops when the window loses the front, the pad goes or the stream ends, --no-rumble does not claim rumble; the Guide button is sent only for the Sony pads (PS button), rumble works for XInput pads only; with --system-keys, while the mouse is captured, Win, Alt+Tab, Alt+Esc and Ctrl+Esc go to the host (--system-keys, off by default: a low-level keyboard hook, installed only during the capture, never for Ctrl+Alt+G / Ctrl+Alt+S, Ctrl+Shift+Esc or injected keys); default auto: HEVC when this PC and the host both can, else H.264; hevc and av1 fail instead of falling back; av1 is asked of the host only when you say so, never by auto, needs the Microsoft AV1 Video Extension on this PC, is 8-bit only and refuses --10bit)";

/// `host`, `host:port`, `[v6]`, `[v6]:port` (a bare `::1` is a host too: it has more than one colon). The host comes back without brackets.
fn parse_host(arg: &str) -> Result<(String, u16)> {
    let (host, port) = if let Some(rest) = arg.strip_prefix('[') {
        let (h, tail) = rest.split_once(']').ok_or("no closing ] in the host")?;
        match tail {
            "" => (h, 47989),
            t => (h, t.strip_prefix(':').ok_or("junk after the ] in the host")?.parse()?),
        }
    } else {
        match arg.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h, p.parse()?),
            _ => (arg, 47989),
        }
    };
    if host.is_empty() || port == 0 {
        return Err(format!("{arg:?}: an empty host or port 0").into());
    }
    Ok((host.into(), port))
}

/// Asks the local network for `_nvstream._tcp` hosts and lists what answers within `secs`.
fn discover(secs: u64) -> Result<()> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0")?; // not 5353: answers come back unicast (the query asks for it)
    sock.send_to(&mdns::query(), "224.0.0.251:5353")?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    let (mut recs, mut buf) = (Vec::new(), [0u8; 9000]);
    while let Some(left) = end.checked_duration_since(std::time::Instant::now()).filter(|d| !d.is_zero()) {
        sock.set_read_timeout(Some(left))?;
        match sock.recv_from(&mut buf) {
            Ok((n, from)) if from.port() == 5353 && recs.len() < 4096 => recs.extend(mdns::parse(&buf[..n]).unwrap_or_default()),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => break,
            Err(_) => {} // e.g. Windows reports an ICMP "port unreachable" for our own query; the deadline ends the loop
        }
    }
    for h in mdns::hosts(&recs) {
        for a in &h.addrs {
            println!("{}\t{a}\t{}", h.name.escape_debug(), h.port);
        }
        if h.addrs.is_empty() {
            println!("{}\t-\t{}", h.name.escape_debug(), h.port);
        }
    }
    Ok(())
}

/// `wake <mac|host> [broadcast]`
fn wake(args: &[&str]) -> Result<()> {
    let [target, bcast @ ..] = args else { return Err(USAGE.into()) };
    let to: std::net::Ipv4Addr = match bcast {
        [] => std::net::Ipv4Addr::BROADCAST,
        [a] => a.parse().map_err(|e| format!("broadcast address {a:?}: {e}"))?,
        _ => return Err(USAGE.into()),
    };
    let mac = match wake::parse_mac(target) {
        Ok(m) => m,
        Err(_) => identity::load_host_mac(&identity::home()?, target)?
            .ok_or_else(|| format!("{target:?} is not a MAC address and no MAC is stored for a host of that name (run solclient info {target} while it is up)"))?,
    };
    let sock = std::net::UdpSocket::bind("0.0.0.0:0")?;
    sock.set_broadcast(true)?;
    sock.send_to(&wake::magic_packet(&mac), (to, wake::PORT))?;
    println!("magic packet sent to {to}:{}", wake::PORT);
    Ok(())
}

/// Keeps the MAC a host reported, for `wake <host>`; a host without one (all zeros) leaves nothing.
fn remember_mac(dir: &std::path::Path, host: &str, reported: &str) {
    if let Ok(mac) = wake::parse_mac(reported) {
        if let Err(e) = identity::save_host_mac(dir, host, &mac) {
            eprintln!("solclient: not keeping the host's MAC: {e}");
        }
    }
}

/// The MAC is only in the HTTPS server info (plain HTTP reports zeros). An IPv6 host name has no file name to keep it under.
fn remember_https_mac(dir: &std::path::Path, host: &str, net: &mut Net, uid: &str) {
    if host.contains(':') {
        return;
    }
    match serverinfo::fetch(net, true, uid, &mut OsRng) {
        Ok(info) => remember_mac(dir, host, &info.mac),
        Err(e) => eprintln!("solclient: not keeping the host's MAC: {e}"),
    }
}

/// Steps the stream for `secs` seconds, handing every frame and audio packet to `on_output`.
fn run(s: &mut stream::Stream, secs: u64, mut on_output: impl FnMut(Output) -> Result<()>) -> Result<()> {
    let t0 = std::time::Instant::now();
    let mut failed = Ok(());
    while t0.elapsed() < std::time::Duration::from_secs(secs) && failed.is_ok() {
        s.step(|o| {
            if failed.is_ok() {
                failed = on_output(o);
            }
        })?;
    }
    failed
}

fn run_cli() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["discover"] => return discover(3),
        ["discover", secs] => match secs.parse::<u64>() {
            Ok(s) if s <= 60 => return discover(s),
            _ => return Err(format!("seconds {secs:?}: a whole number up to 60").into()),
        },
        ["wake", rest @ ..] => return wake(rest),
        _ => {}
    }
    let [cmd, host, rest @ ..] = args.as_slice() else { return Err(USAGE.into()) };
    let (host, port) = parse_host(host)?;
    let dir = identity::home()?;
    match (*cmd, rest) {
        // The id only keys the host's pairing session; PairStatus needs the real one over HTTPS.
        ("info", []) => {
            let info = serverinfo::fetch(&mut Net::new(&host, port, 0), false, "0123456789ABCDEF", &mut OsRng)?;
            println!("{info:#?}");
            if let Ok((mut net, uid)) = Net::paired(&host, port, &dir) {
                remember_https_mac(&dir, &host, &mut net, &uid);
            }
        }
        ("pair", rest @ ([] | ["--otp", _, _])) => {
            let mut net = Net::new(&host, port, 0);
            let id = Identity::load_or_create(&dir)?;
            let info = serverinfo::fetch(&mut net, false, &id.uniqueid, &mut OsRng)?;
            net.https_port = info.https_port;
            net.identity = Some(id.clone());
            let cert = match rest {
                [_, pin, pass] => solclient::pair::pair_otp(&mut net, &id, pin, pass, &mut OsRng)?,
                _ => {
                    let pin = format!("{:04}", OsRng.gen_range(0..10000));
                    println!("PIN {pin}: enter it on the host (its web UI, Pin tab).");
                    pair(&mut net, &id, &pin, &mut OsRng)?
                }
            };
            identity::save_host_cert(&dir, &info.uniqueid, &cert)?;
            match net.pin_host_cert(&cert) {
                Ok(()) => remember_https_mac(&dir, &host, &mut net, &id.uniqueid),
                Err(e) => eprintln!("solclient: not keeping the host's MAC: {e}"),
            }
            println!("Paired with {}", info.hostname);
        }
        ("apps", []) => {
            let (mut net, uid) = Net::paired(&host, port, &dir)?;
            for a in apps::list(&mut net, &uid, &mut OsRng)? {
                println!("{}\t{}", a.id, a.title);
            }
        }
        ("boxart", [query, out]) => {
            if std::path::Path::new(out).exists() {
                return Err(format!("{out} exists: not overwriting it").into());
            }
            let (mut net, uid) = Net::paired(&host, port, &dir)?;
            let list = apps::list(&mut net, &uid, &mut OsRng)?;
            let app = apps::find(&list, query).ok_or_else(|| format!("no app {query:?} on the host"))?;
            let png = net.get(true, &apps::asset_path(&uid, app.id, &mut OsRng))?;
            apps::check_png(&png)?;
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(out)?;
            if let Err(e) = file.write_all(&png) {
                drop(file);
                let _ = std::fs::remove_file(out); // no half a picture left under the name
                return Err(e.into());
            }
            println!("{out}: {} bytes", png.len());
        }
        ("launch", [query]) => {
            let (mut net, uid) = Net::paired(&host, port, &dir)?;
            let list = apps::list(&mut net, &uid, &mut OsRng)?;
            let app = apps::find(&list, query).ok_or_else(|| format!("no app {query:?} on the host"))?;
            let cfg = StreamConfig { width: 1920, height: 1080, fps: 60, bitrate_kbps: 20_000, audio_encryption: true, hevc: false, packet_size: session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
            println!("{}", session::start(&mut net, &uid, app, &cfg, &mut OsRng)?.rtsp_url);
        }
        // Launches, negotiates RTSP, holds the control channel for 3 s, then quits.
        ("handshake", [query]) => {
            let (mut net, uid) = Net::paired(&host, port, &dir)?;
            let list = apps::list(&mut net, &uid, &mut OsRng)?;
            let app = apps::find(&list, query).ok_or_else(|| format!("no app {query:?} on the host"))?;
            let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
            let session = session::start(&mut net, &uid, app, &cfg, &mut OsRng)?;
            // The launch succeeded: the quit runs even when the RTSP open fails.
            let held = rtsp::Tcp::new(&session.rtsp_url).and_then(|mut t| stream::open(&mut t, &session, &cfg)).and_then(|mut s| {
                println!("{:#?}", s.negotiated);
                let held = run(&mut s, 3, |_| Ok(()));
                let _ = s.finish();
                held
            });
            session::quit_at_end(&mut net, &uid, app.id, held.as_ref().err(), &mut OsRng, session::QUIT_TIMEOUT, session::QUIT_END_TIMEOUT);
            held?;
        }
        // Streams 720p60 at 10 Mbit/s for N seconds, writes every frame's Annex B bytes to the file and the audio to
        // <out>.opus (Ogg Opus), then quits.
        ("record", [query, secs, out, opts @ ..]) => {
            if !matches!(opts, [] | ["--rfi"]) {
                return Err(USAGE.into());
            }
            let (mut net, uid) = Net::paired(&host, port, &dir)?;
            let list = apps::list(&mut net, &uid, &mut OsRng)?;
            let app = apps::find(&list, query).ok_or_else(|| format!("no app {query:?} on the host"))?;
            let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: !opts.is_empty(), full_range: false };
            let mut file = std::io::BufWriter::new(std::fs::File::create(out)?);
            let mut opus = OggOpus::new(std::io::BufWriter::new(std::fs::File::create(std::path::Path::new(out).with_extension("opus"))?), OsRng.gen())?;
            let samples = u64::from(rtsp::PACKET_DURATION_MS) * 48;
            // The session is quit whatever happens below, or the host keeps encoding.
            // Only a launch that succeeded is quit: after a refused one the host's session may be another device's.
            let launched = session::start(&mut net, &uid, app, &cfg, &mut OsRng);
            let started = launched.is_ok();
            let got = launched.and_then(|session| stream::open(&mut rtsp::Tcp::new(&session.rtsp_url)?, &session, &cfg)).and_then(|mut s| {
                let held = run(&mut s, secs.parse()?, |o| match o {
                    Output::Frame(f) => Ok(file.write_all(&f.data)?),
                    Output::Audio(a) if a.is_gap() => {
                        opus.skip(samples);
                        Ok(())
                    }
                    Output::Audio(a) => Ok(opus.packet(&a.data, samples)?),
                });
                let stats = s.finish();
                held.and(stats)
            });
            if started {
                session::quit_at_end(&mut net, &uid, app.id, got.as_ref().err(), &mut OsRng, session::QUIT_TIMEOUT, session::QUIT_END_TIMEOUT);
            }
            file.flush()?;
            opus.finish()?.flush()?;
            let (st, au) = got?;
            println!("frames received {}, frames dropped {}, packets recovered by FEC {}", st.frames, st.dropped, st.recovered);
            println!("audio packets received {}, recovered by FEC {}, lost {}", au.received, au.recovered, au.lost);
        }
        // Opens a window and plays 720p60 at 10 Mbit/s with hardware decode; audio unless --mute, input only counted unless --send-input. Quits the session on exit.
        #[cfg(windows)]
        ("play", [query, opts @ ..]) => {
            let mut cfg = solclient::slot::Config { host: host.clone(), port, app: query.to_string(), state_dir: Some(dir.clone()), ..Default::default() };
            let (mut shot, mut bench, mut csv, mut desktop) = (None, false, None, (1920, 1080));
            let mut extras = solclient::slot::Extras { print_first_frame: true, ..Default::default() };
            let wxh = |v: &str| -> Result<(u32, u32)> { v.split_once('x').map(|(w, h)| Ok((w.parse()?, h.parse()?))).unwrap_or_else(|| Err(USAGE.into())) };
            let mut it = opts.iter();
            while let Some(o) = it.next() {
                match *o {
                    "--mute" => cfg.muted = true,
                    "--bench" => bench = true,
                    "--vsync" => cfg.vsync = true,
                    "--send-input" => cfg.send_input = true,
                    "--no-gamepad" => cfg.gamepads = false,
                    "--no-rumble" => cfg.rumble = false,
                    "--system-keys" => cfg.capture_system_keys = true,
                    "--no-tearing" => extras.no_tearing = true,
                    "--no-waitable" => extras.no_waitable = true,
                    "--capture-mouse" => cfg.capture_mouse = true,
                    "--reverse-scroll" => cfg.reverse_scroll = true,
                    "--swap-mouse-buttons" => cfg.swap_mouse_buttons = true,
                    "--stats" | "--overlay" => cfg.stats = true,
                    "--fullscreen" => cfg.fullscreen = true,
                    "--10bit" => cfg.ten_bit = true,
                    "--rfi" => cfg.rfi = true,
                    "--loss-log" => solclient::stream::set_loss_log(true),
                    "--clipboard" => cfg.clipboard = true,
                    "--reconnect" => cfg.reconnect = true,
                    "--no-reconnect" => cfg.reconnect = false,
                    "--display-stats" => extras.display_stats = true,
                    _ => match (*o, it.next()) {
                    ("--mouse", Some(&"absolute")) => cfg.absolute_mouse = true,
                    ("--mouse", Some(&"relative")) => cfg.absolute_mouse = false,
                    ("--monitor", Some(&"secondary")) => cfg.secondary = true,
                    ("--monitor", Some(&"primary")) => cfg.secondary = false,
                    ("--volume", Some(v)) => {
                        let v: f32 = v.parse()?;
                        if !(0.0..=1.0).contains(&v) {
                            return Err(USAGE.into());
                        }
                        cfg.volume = Some(v);
                    }
                    ("--audio", Some(v)) => cfg.audio = solclient::surround::Surround::parse(v).ok_or(USAGE)?,
                    ("--seconds", Some(v)) => cfg.seconds = Some(v.parse()?),
                    ("--shot", Some(v)) => shot = Some(std::path::PathBuf::from(v)),
                    ("--size", Some(v)) => cfg.size = wxh(v)?,
                    ("--desktop", Some(v)) => desktop = wxh(v)?,
                    ("--fps", Some(v)) => cfg.fps = v.parse()?,
                    ("--packet-size", Some(v)) => cfg.packet_size = v.parse().map_err(|e| format!("--packet-size {v}: {e}"))?,
                    ("--bitrate", Some(&"auto")) => cfg.bitrate_auto = true,
                    ("--bitrate", Some(v)) => cfg.bitrate_kbps = Some(v.parse().map_err(|e| format!("--bitrate {v}: {e}"))?),
                    ("--csv", Some(v)) => csv = Some(std::path::PathBuf::from(v)),
                    ("--range", Some(&"full")) => cfg.full_range = true,
                    ("--range", Some(&"limited")) => cfg.full_range = false,
                    ("--codec", Some(&"auto")) => cfg.codec = solclient::slot::CodecChoice::Auto,
                    ("--codec", Some(&"hevc")) => cfg.codec = solclient::slot::CodecChoice::Hevc,
                    ("--codec", Some(&"h264")) => cfg.codec = solclient::slot::CodecChoice::H264,
                    ("--codec", Some(&"av1")) => cfg.codec = solclient::slot::CodecChoice::Av1,
                    _ => return Err(USAGE.into()),
                    },
                }
            }
            cfg.stats |= solclient::overlay::env_on(std::env::var("SOLCLIENT_OVERLAY").ok().as_deref());
            if extras.display_stats && !bench {
                return Err("--display-stats needs --bench".into());
            }
            let rx = solclient::rxopt::from_env()?; // a misspelt SOLCLIENT_RX_OPT stops here, before anything starts
            if csv.is_some() && !bench {
                return Err("--csv needs --bench".into());
            }
            solclient::slot::check(&cfg)?;
            if cfg.send_input {
                println!("{}", solclient::shortcuts::LEAVE_HINT);
            }
            extras.shot = shot.as_deref();
            extras.bench = bench.then_some(desktop);
            let (mut net, uid) = Net::paired(&host, port, &dir)?;
            // The one play path (the slot's too): see slot::play_session.
            let played = solclient::slot::play_session(&cfg, &extras, None, None, &mut net, &uid)?;
            let (p, st) = (played.play, played.video);
            let (size, fps, bitrate_kbps) = (cfg.size, cfg.fps, solclient::slot::effective_bitrate(&cfg));
            let audio = p.audio.map_or("no audio".into(), |a| format!("audio played {}, dropped late {}, found empty {}", a.played, a.dropped, a.found_empty));
            if let Some((samples, read)) = &p.bench {
                println!("experiments: tearing {} (granted {}), waitable {}, fullscreen {}, vsync {}, display-stats {}, receive options {rx:?}", !cfg.vsync && !extras.no_tearing, played.tearing, !extras.no_waitable, cfg.fullscreen, cfg.vsync, extras.display_stats);
                println!("{}", solclient::bench::report(samples, fps, &format!("{:?} {}x{} at {fps} fps, requested {bitrate_kbps} kbit/s", p.codec, size.0, size.1), *read, p.odd_decodes));
                if let Some(d) = &p.display {
                    println!("{d}");
                }
                if let Some(path) = &csv {
                    std::fs::write(path, solclient::bench::csv(samples))?;
                }
            }
            println!("FEC recovered {}", st.recovered);
            println!("{:?}: frames received {}, dropped {}, decoded {}, presented {}, average decode {:.2} ms, {audio}, input packets captured {} (sending {}){}", p.codec, st.frames, st.dropped, p.decoded, p.presented, p.avg_decode_ms, p.input_captured, if p.input_sent { "on" } else { "off" }, p.hdr.map_or(String::new(), |h| format!(", {} bit pictures, host HDR message {h:?}", p.bit_depth)) + &Some(solclient::reconnect::summary(&p.link, p.auto_kbps)).filter(|s| !s.is_empty()).map_or(String::new(), |s| format!(", {s}")));
        }
        // The macOS player: see mac/play.rs for the options it takes.
        #[cfg(target_os = "macos")]
        ("play", [query, opts @ ..]) => solclient::mac::play::command(&host, port, query, opts, &dir)?,
        ("quit", rest) => {
            let app = quit_app(rest)?;
            let (mut net, uid) = Net::paired(&host, port, &dir)?;
            match app {
                None => session::quit(&mut net, &uid, &mut OsRng)?,
                Some(query) => {
                    let list = apps::list(&mut net, &uid, &mut OsRng)?;
                    let app = apps::find(&list, query).ok_or_else(|| format!("no app {query:?} on the host"))?;
                    session::quit_ours(&mut net, &uid, app.id, &mut OsRng, session::QUIT_TIMEOUT, session::QUIT_END_TIMEOUT)?;
                }
            }
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

/// `quit` alone ends whatever runs; `quit --app <title or id>` only that app, and nothing when the host runs another.
fn quit_app<'a>(rest: &[&'a str]) -> Result<Option<&'a str>> {
    match rest {
        [] => Ok(None),
        ["--app", q] => Ok(Some(q)),
        _ => Err(USAGE.into()),
    }
}

fn main() {
    if let Err(e) = run_cli() {
        eprintln!("solclient: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_host, quit_app};

    #[test]
    fn quit_takes_nothing_or_app_and_a_name() {
        assert_eq!(quit_app(&[]).unwrap(), None);
        assert_eq!(quit_app(&["--app", "Desktop"]).unwrap(), Some("Desktop"));
        assert!(quit_app(&["--app"]).is_err() && quit_app(&["Desktop"]).is_err() && quit_app(&["--app", "a", "b"]).is_err(), "a quit must never end another device's session: only `quit` or `quit --app <app>`");
    }

    #[test]
    fn hosts_with_and_without_brackets_and_ports() {
        let p = |a| parse_host(a).unwrap();
        assert_eq!(p("pc"), ("pc".into(), 47989));
        assert_eq!(p("192.168.1.2:57989"), ("192.168.1.2".into(), 57989));
        assert_eq!(p("[::1]:57989"), ("::1".into(), 57989));
        assert_eq!(p("[::1]"), ("::1".into(), 47989));
        assert_eq!(p("::1"), ("::1".into(), 47989));
        assert_eq!(p("[fe80::1]:1"), ("fe80::1".into(), 1));
        assert!(parse_host("").is_err() && parse_host(":57989").is_err() && parse_host("pc:0").is_err() && parse_host("[]").is_err());
        assert!(parse_host("[::1").is_err() && parse_host("[::1]x").is_err() && parse_host("[::1]:x").is_err());
    }
}
