//! Launch, resume and quit, SPEC.md sections 9 and 10.
use crate::apps::App;
use crate::http::{common_query, Transport};
use crate::serverinfo::{self, HostError, Reply};
use crate::Result;
use rand::RngCore;

#[derive(Clone, Copy)]
pub struct StreamConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Not part of the HTTP request: RTSP ANNOUNCE carries it (a later slice).
    pub bitrate_kbps: u32,
    /// Encrypt audio when the host can (SPEC audio 7); it carries what the user hears. A host that demands it gets it either way.
    pub audio_encryption: bool,
    /// The client can decode HEVC: ANNOUNCE asks for it when the host's DESCRIBE offers it.
    pub hevc: bool,
    /// The video packet size announced to the host (RTSP): a multiple of 16 in `PACKET_SIZES`; `DEFAULT_PACKET_SIZE` as the reference client.
    pub packet_size: usize,
    /// Ask for AV1 (`--codec av1`): `start` and the handshake fail when the host does not offer it. Never set with `hevc`.
    pub av1: bool,
    /// Ask for a 10-bit stream (SPEC rtsp: dynamicRangeMode 1, BT.2020 limited). HEVC only: `start` and the handshake refuse H.264. OFF by default.
    pub ten_bit: bool,
    /// The channel layout asked for in the launch and the ANNOUNCE; Stereo is what the client always did.
    pub surround: crate::surround::Surround,
    /// The player can take reference frame invalidation (SPEC video 8.8): with a host that offers it the ANNOUNCE asks for 0 reference frames (the host's own larger buffer)
    /// and a lost frame is repaired by an invalidation request instead of an IDR frame. Off: 1 reference frame, IDR requests only, as before.
    pub rfi: bool,
    /// Full range (0-255) colour in the ANNOUNCE (`play --range full`, the default); off asks for limited range (16-235). 8-bit only: the 10-bit announce stays limited.
    pub full_range: bool,
}

pub const DEFAULT_PACKET_SIZE: usize = 1392;
pub const TEN_BIT_NEEDS_HEVC: &str = "10-bit video needs HEVC (H.264 is 8-bit only here): use HEVC, or leave 10-bit off";
/// What `play --packet-size` and the slot accept. SPEC rtsp: a multiple of 16 (the reference client rounds down, we refuse instead); above 1392 a
/// datagram (size + 16, +32 encrypted, +28 IP/UDP) no longer fits a 1500-byte path; below 512 the packet count per frame (and FEC overhead) grows for no gain.
pub const PACKET_SIZES: std::ops::RangeInclusive<usize> = 512..=1392;

pub fn check_packet_size(n: usize) -> Result<()> {
    if PACKET_SIZES.contains(&n) && n.is_multiple_of(16) {
        Ok(())
    } else {
        Err(format!("packet size {n}: must be a multiple of 16 from {} to {}", PACKET_SIZES.start(), PACKET_SIZES.end()).into())
    }
}

/// What `play --bitrate` and the slot accept, kbit/s: Solinear's own bounds (app/src-tauri/src/quality.rs: its user override `adv_bitrate` takes 1 to
/// 150 Mbit/s; its automatic figure is clamped to 2 to 150). The host takes any
/// nonzero figure (SPEC rtsp: it clamps to its own maximum and subtracts FEC, audio and overhead itself); 0 means "none sent" there, so it is refused.
pub const BITRATES: std::ops::RangeInclusive<u32> = 1_000..=150_000;

pub fn check_bitrate(kbps: u32) -> Result<()> {
    if BITRATES.contains(&kbps) {
        Ok(())
    } else {
        Err(format!("bitrate {kbps} kbit/s: must be from {} to {}", BITRATES.start(), BITRATES.end()).into())
    }
}

/// A launch or resume that is not answered in this long fails (a forwarder that accepts connections for a dead host would otherwise hang it).
pub const LAUNCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// `quit` gives up waiting for the answer after this long: the request was sent and the host tears down on its own.
pub const QUIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);
/// The wait for the host's answer to the `/cancel` that ends everything (the end of our own stream, `solclient quit --app`): the host answers only once the app is
/// really gone: measured on the lab host (two Apollo builds, 10 stream ends each) 11.2 to 11.4 s, so 15 s. Running out of it only prints a line.
pub const QUIT_END_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// What RTSP and the encrypted streams need. No Debug: it holds the stream key.
pub struct Session {
    pub rtsp_url: String,
    pub key: [u8; 16],
    pub key_id: u32,
    /// The host was already running the app and took our `/resume`, not a `/launch`.
    pub resumed: bool,
}

/// Launches `app`, or resumes it when the host is already running exactly that app.
pub fn start(t: &mut dyn Transport, uniqueid: &str, app: &App, cfg: &StreamConfig, rng: &mut (impl RngCore + rand::CryptoRng)) -> Result<Session> {
    if cfg.ten_bit && !cfg.hevc {
        return Err(TEN_BIT_NEEDS_HEVC.into());
    }
    let info = serverinfo::fetch(t, true, uniqueid, rng)?;
    if cfg.av1 && info.codec_support & serverinfo::AV1_MAIN8 == 0 {
        return Err(format!("--codec av1: the host does not offer AV1 (codec support {:#x} lacks {:#x})", info.codec_support, serverinfo::AV1_MAIN8).into());
    }
    if cfg.ten_bit && info.codec_support & serverinfo::HEVC_MAIN10 == 0 {
        return Err(format!("10-bit: the host does not offer HEVC Main10 (codec support {:#x} lacks {:#x})", info.codec_support, serverinfo::HEVC_MAIN10).into());
    }
    let (verb, ok_field) = match info.current_game {
        0 => ("launch", "gamesession"),
        g if g == app.id => ("resume", "resume"),
        _ => return Err(HostError::Busy.into()),
    };
    request(t, uniqueid, app, cfg, rng, (verb, ok_field), None)
}

/// A resume is answered in well under a second; a reconnect try must not hang on a link that is half back.
pub const RESUME_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// For a reconnect: resumes `app` only while the host still runs it. Ok(None): it runs nothing, or something else (the app was quit
/// there): nothing is launched. Unlike `start`, an answer that does not come in time never sends a quit: that would end the user's game.
pub fn resume(t: &mut dyn Transport, uniqueid: &str, app: &App, cfg: &StreamConfig, rng: &mut (impl RngCore + rand::CryptoRng)) -> Result<Option<Session>> {
    if running(t, uniqueid, rng, RESUME_TIMEOUT)? != app.id {
        return Ok(None);
    }
    request(t, uniqueid, app, cfg, rng, ("resume", "resume"), Some(RESUME_TIMEOUT)).map(Some)
}

/// The id of the app the host runs now (0: none), asked with a read timeout (`serverinfo::fetch` has none).
fn running(t: &mut dyn Transport, uniqueid: &str, rng: &mut impl RngCore, wait: std::time::Duration) -> Result<u32> {
    let q = common_query(uniqueid, rng);
    Ok(serverinfo::ServerInfo::parse(&t.get_within(true, &format!("/serverinfo?{q}"), wait)?)?.current_game)
}

/// The launch or resume request. `reconnect`: wait this long and send no quit when no answer comes; None: `start`'s rule.
fn request(t: &mut dyn Transport, uniqueid: &str, app: &App, cfg: &StreamConfig, rng: &mut (impl RngCore + rand::CryptoRng), (verb, ok_field): (&str, &str), reconnect: Option<std::time::Duration>) -> Result<Session> {
    let mut key = [0u8; 16];
    rng.fill_bytes(&mut key);
    let key_id = rng.next_u32();
    let q = common_query(uniqueid, rng);
    let (w, h, fps) = (cfg.width, cfg.height, cfg.fps);
    // Host audio muted. corever is left out: the plain rtsp:// scheme (RTSP encryption is a later slice).
    let path = format!(
        "/{verb}?{q}&appid={}&mode={w}x{h}x{fps}&rikey={}&rikeyid={key_id}&localAudioPlayMode=0&surroundAudioInfo={}",
        app.id,
        hex::encode_upper(key),
        cfg.surround.info()
    );
    let body = match reconnect {
        Some(wait) => t.get_within(true, &path, wait)?,
        None => t.get_within(true, &path, LAUNCH_TIMEOUT).map_err(|e| launch_failed(t, uniqueid, app.id, rng, verb, e))?,
    };
    let r = Reply::parse_ok(&body)?;
    if r.fields.get(ok_field).map(String::as_str) == Some("0") {
        return Err(format!("host refused the {verb}: {}", r.message).into());
    }
    // shortcut: very old hosts omit sessionUrl0 (SPEC: assume port 48010); not supported, add if one shows up
    let rtsp_url = r.fields.get("sessionUrl0").filter(|u| !u.is_empty()).ok_or("reply lacks sessionUrl0")?;
    let rtsp_url = match t.host() {
        Some(host) => rebase_session_url(rtsp_url, host)?,
        None => rtsp_url.clone(),
    };
    Ok(Session { rtsp_url, key, key_id, resumed: verb == "resume" })
}

/// OUR client rule (SPEC.md): the address inside `sessionUrl0` is the host's own view of this connection and is not used. Only its scheme, port and
/// any path are kept; the host is the one the HTTP requests went to (bracketed when IPv6). Through a local forwarder the host sees 127.0.0.1, which
/// from here is this PC, not the forwarder.
fn rebase_session_url(url: &str, host: &str) -> Result<String> {
    let (scheme, rest) = url.split_once("://").ok_or("sessionUrl0 has no scheme")?;
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    // No port: SPEC's fallback, 48010 (an Err here would leave a launched host streaming to nobody).
    let port = authority.rsplit_once(':').map(|(_, p)| p).filter(|p| p.parse::<u16>().is_ok()).unwrap_or("48010");
    Ok(format!("{scheme}://{}:{port}{path}", crate::http::host_header(host)))
}

/// A launch or resume that was written but not answered in `LAUNCH_TIMEOUT` may still finish on a slow host and stream to nobody: one best-effort
/// quit is sent before the Err. A refusal or any other failure comes back fast and is not a timeout, so this cannot cancel someone else's
/// session in the normal refused case (a host busy with another app answers "busy" at once).
fn launch_failed(t: &mut dyn Transport, uniqueid: &str, app_id: u32, rng: &mut impl RngCore, verb: &str, e: crate::Error) -> crate::Error {
    if !crate::http::is_timeout(&e) {
        return e;
    }
    // A resume found the app already running, maybe another device's: never quit it. A launch is quit only while the host runs our app.
    if verb != "resume" {
        let _ = quit_ours(t, uniqueid, app_id, rng, QUIT_TIMEOUT, QUIT_TIMEOUT);
    }
    format!("the host did not answer the {verb} within {} s", LAUNCH_TIMEOUT.as_secs()).into()
}

/// Ends the app on the host; waits for the answer (HTTP read timeouts: none).
pub fn quit(t: &mut dyn Transport, uniqueid: &str, rng: &mut impl RngCore) -> Result<()> {
    let q = common_query(uniqueid, rng);
    quit_reply(&t.get(true, &format!("/cancel?{q}"))?)
}

const NOT_QUIT: &str = "host did not quit the app";

fn quit_reply(body: &[u8]) -> Result<()> {
    let r = Reply::parse_ok(body)?;
    if r.fields.get("cancel").map(String::as_str) == Some("0") {
        return Err(NOT_QUIT.into());
    }
    Ok(())
}

/// `quit` that waits `wait` for the answer. Only a read timeout AFTER the request was written is "no answer": one line is logged and it counts as
/// done (the host tears down on its own). Not connecting, a failed TLS handshake and every other error stay Errs.
pub fn quit_within(t: &mut dyn Transport, uniqueid: &str, rng: &mut impl RngCore, wait: std::time::Duration) -> Result<()> {
    let q = common_query(uniqueid, rng);
    let body = match t.get_within(true, &format!("/cancel?{q}"), wait) {
        Err(e) if crate::http::is_timeout(&e) => {
            eprintln!("quit: sent; the host had not confirmed after {:.0} s (it ends the app on its own)", wait.as_secs_f64());
            return Ok(());
        }
        r => r?,
    };
    quit_reply(&body)
}

/// `quit_within`, but only while the host still runs `app_id`: after a reconnect that failed the host may run nothing, or another client's
/// app, and `/cancel` ends whatever runs. Asked first, for at most `wait` (the host does not answer that: nothing is cancelled, Err); the quit then gets its own `quit_wait`.
pub fn quit_ours(t: &mut dyn Transport, uniqueid: &str, app_id: u32, rng: &mut impl RngCore, wait: std::time::Duration, quit_wait: std::time::Duration) -> Result<()> {
    match running(t, uniqueid, rng, wait).map_err(|e| format!("no quit sent, the host did not say what it runs: {e}"))? {
        g if g == app_id => match quit_within(t, uniqueid, rng, quit_wait) {
            // A host that answers 599 or cancel 0 says we own nothing there: nothing of ours is left to quit, not a failure.
            Err(e) if e.to_string() == NOT_QUIT || matches!(e.downcast_ref(), Some(serverinfo::HostError::Other { status: 599, .. })) => {
                eprintln!("quit: the host says nothing of ours is running ({e}): nothing to quit");
                Ok(())
            }
            r => r,
        },
        g => {
            eprintln!("quit: the host no longer runs our app (it runs {g}, 0 = nothing): no quit sent");
            Ok(())
        }
    }
}

/// The quit at the end of our own stream. `ended_with` is how the stream ended (None: fine). The host cannot tell sessions apart, so a quit must never end
/// another device's session: nothing is sent when the host itself ended the stream (its termination message, or our app gone at a reconnect: whatever runs
/// now is not ours), else `quit_ours` cancels only while the host still runs `app_id`.
/// A quit that fails only prints a `quit: ` line: it never turns a good run into an error or hides the run's own error.
pub fn quit_at_end(t: &mut dyn Transport, uniqueid: &str, app_id: u32, ended_with: Option<&crate::Error>, rng: &mut impl RngCore, wait: std::time::Duration, quit_wait: std::time::Duration) {
    if ended_with.is_some_and(host_ended) {
        return;
    }
    if let Err(e) = quit_ours(t, uniqueid, app_id, rng, wait, quit_wait) {
        eprintln!("quit: {e}");
    }
}

/// The stream ended because the host said so or no longer runs our app: there is nothing of ours to quit.
pub fn host_ended(e: &crate::Error) -> bool {
    crate::reconnect::cause(e) == crate::reconnect::Cause::HostEnded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_url_keeps_scheme_and_port_but_the_host_is_the_one_we_dialled() {
        let r = rebase_session_url;
        // the host's own view of the connection (127.0.0.1 through a forwarder, or a name of its own) is dropped
        assert_eq!(r("rtsp://127.0.0.1:48010", "192.168.1.5").unwrap(), "rtsp://192.168.1.5:48010");
        assert_eq!(r("rtsp://127.0.0.1:48010", "::1").unwrap(), "rtsp://[::1]:48010");
        assert_eq!(r("rtsp://127.0.0.1:48010", "[::1]").unwrap(), "rtsp://[::1]:48010");
        assert_eq!(r("rtsp://[fe80::2]:48010/", "10.0.0.2").unwrap(), "rtsp://10.0.0.2:48010/");
        assert_eq!(r("rtsp://pc.local:57010/x", "fd00::7").unwrap(), "rtsp://[fd00::7]:57010/x");
        assert_eq!(r("rtspenc://1.2.3.4:48010", "h").unwrap(), "rtspenc://h:48010", "the scheme is kept (the encrypted one is refused later)");
        assert_eq!(r("rtsp://1.2.3.4", "h").unwrap(), "rtsp://h:48010", "no port: SPEC's 48010");
        assert_eq!(r("rtsp://[fe80::2]/x", "::1").unwrap(), "rtsp://[::1]:48010/x");
        assert!(r("1.2.3.4:48010", "h").is_err(), "no scheme");
    }
    use crate::http::Net;
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    #[test]
    fn bitrates_are_refused_outside_solinears_clamp() {
        for ok in [1_000, 22_500, 150_000] {
            assert!(check_bitrate(ok).is_ok(), "{ok}");
        }
        for bad in [0, 1, 999, 150_001, u32::MAX] {
            assert!(check_bitrate(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn packet_sizes_are_multiples_of_16_in_range() {
        for ok in [512, 1184, 1392] {
            assert!(check_packet_size(ok).is_ok(), "{ok}");
        }
        for bad in [0, 496, 1000 + 1, 1185, 1408, 4096] {
            assert!(check_packet_size(bad).is_err(), "{bad}");
        }
    }

    fn identity() -> (crate::identity::Identity, rcgen::CertifiedKey<rcgen::KeyPair>) {
        let cert = rcgen::generate_simple_self_signed(vec!["x".to_string()]).unwrap();
        (crate::identity::Identity { key_pem: cert.signing_key.serialize_pem(), cert_pem: cert.cert.pem(), uniqueid: "0123456789ABCDEF".into() }, cert)
    }

    fn net_to(port: u16, id: &crate::identity::Identity) -> Net {
        let mut net = Net::new("127.0.0.1", 1, port);
        net.identity = Some(id.clone());
        net.pin_host_cert(id.cert_pem.as_bytes()).unwrap();
        net
    }

    /// A host that completes the TLS handshake, reads the request and never answers: the quit was sent, so giving up after the wait is done.
    #[test]
    fn a_quit_sent_but_not_answered_gives_up_and_is_done() {
        use std::io::Read;
        let (id, cert) = identity();
        let key = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
        let sc = rustls::ServerConfig::builder_with_provider(crate::tls::provider()).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![cert.cert.der().clone()], key).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let host = std::thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(std::sync::Arc::new(sc)).unwrap(), tcp);
            let (mut got, mut buf) = (Vec::new(), [0u8; 512]);
            while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = tls.read(&mut buf).unwrap();
                got.extend(&buf[..n]);
            }
            std::thread::sleep(Duration::from_secs(2)); // never answers
            String::from_utf8_lossy(&got).into_owned()
        });
        let t = Instant::now();
        quit_within(&mut net_to(port, &id), &id.uniqueid, &mut rand::thread_rng(), Duration::from_millis(400)).expect("sent, no answer in time: done");
        assert!(t.elapsed() >= Duration::from_millis(350) && t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        assert!(host.join().unwrap().starts_with("GET /cancel?"), "the request really reached the host");
    }

    /// Not connecting, and a handshake that never completes, are Errs: nothing was sent.
    #[test]
    fn a_quit_that_never_reached_the_host_is_an_error() {
        let (id, _) = identity();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(); // nobody listens there now
        assert!(quit_within(&mut net_to(closed, &id), &id.uniqueid, &mut rand::thread_rng(), Duration::from_millis(300)).is_err());
        let silent = TcpListener::bind("127.0.0.1:0").unwrap(); // accepts (the OS does), never speaks TLS
        let t = Instant::now();
        let e = quit_within(&mut net_to(silent.local_addr().unwrap().port(), &id), &id.uniqueid, &mut rand::thread_rng(), Duration::from_millis(300)).unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(3) && !crate::http::is_timeout(&e), "{e}");
    }

    struct Seen(Vec<String>);
    impl Transport for Seen {
        fn get(&mut self, _: bool, path: &str) -> Result<Vec<u8>> {
            self.0.push(path.into());
            Err("no answer".into())
        }
        fn pin_host_cert(&mut self, _: &[u8]) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn only_a_launch_that_timed_out_sends_a_quit_and_only_for_our_app() {
        let timeout = || -> crate::Error { Box::new(std::io::Error::from(std::io::ErrorKind::TimedOut)) };
        let late = |game, verb, why| {
            let mut h = Host { log: vec![], game, resume_times_out: false };
            let e = launch_failed(&mut h, "id", 7, &mut rand::thread_rng(), verb, why);
            (e.to_string(), h.log)
        };
        let (e, log) = late(7, "launch", timeout());
        assert!(e.contains("did not answer the launch") && log == ["/serverinfo", "/cancel"], "{e} {log:?}");
        let (_, log) = late(8, "launch", timeout());
        assert_eq!(log, ["/serverinfo"], "a quit must never end another device's session: another app runs");
        let (e, log) = late(7, "resume", timeout());
        assert!(e.contains("did not answer the resume") && log.is_empty(), "a quit must never end another device's session: a resume found the app running, maybe another device's");
        let (e, log) = late(7, "launch", "host refused the launch".into());
        assert!(e == "host refused the launch" && log.is_empty(), "a refusal must not cancel anyone's session");
    }

    struct NotOwner(Vec<String>);
    impl Transport for NotOwner {
        fn get(&mut self, _: bool, path: &str) -> Result<Vec<u8>> {
            self.0.push(path.split('?').next().unwrap().into());
            match path.split('?').next().unwrap() {
                "/serverinfo" => Ok(br#"<root status_code="200"><appversion>7.1.431.-1</appversion><uniqueid>X</uniqueid><state>SUNSHINE_SERVER_BUSY</state><currentgame>7</currentgame></root>"#.to_vec()),
                _ => Ok(br#"<root status_code="599" status_message="not yours"><cancel>0</cancel></root>"#.to_vec()),
            }
        }
        fn pin_host_cert(&mut self, _: &[u8]) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_host_that_says_we_own_nothing_is_not_a_failed_quit() {
        let mut t = NotOwner(vec![]);
        assert!(quit_ours(&mut t, "id", 7, &mut rand::thread_rng(), Duration::from_millis(10), Duration::from_millis(10)).is_ok(), "status 599 / cancel 0: nothing of ours to quit, not an error (a quit line is printed)");
        assert_eq!(t.0, ["/serverinfo", "/cancel"]);
        quit_at_end(&mut Dead, "id", 7, None, &mut rand::thread_rng(), Duration::from_millis(10), Duration::from_millis(10)); // an unreachable host only prints a line: this returns
    }

    /// A host that runs app `game` (0: nothing): logs each path, answers /serverinfo, and /resume and /cancel as told.
    struct Host {
        log: Vec<String>,
        game: u32,
        resume_times_out: bool,
    }
    impl Transport for Host {
        fn get(&mut self, _: bool, path: &str) -> Result<Vec<u8>> {
            self.log.push(path.split('?').next().unwrap().into());
            let state = if self.game == 0 { "SUNSHINE_SERVER_FREE" } else { "SUNSHINE_SERVER_BUSY" };
            match path.split('?').next().unwrap() {
                "/serverinfo" => Ok(format!(r#"<root status_code="200"><appversion>7.1.431.-1</appversion><uniqueid>X</uniqueid><state>{state}</state><currentgame>{}</currentgame></root>"#, self.game).into_bytes()),
                "/resume" if self.resume_times_out => Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into()),
                "/resume" => Ok(br#"<root status_code="200"><resume>1</resume><sessionUrl0>rtsp://10.0.0.2:48010</sessionUrl0></root>"#.to_vec()),
                "/cancel" => Ok(br#"<root status_code="200"><cancel>1</cancel></root>"#.to_vec()),
                p => Err(format!("unexpected request {p}").into()),
            }
        }
        fn pin_host_cert(&mut self, _: &[u8]) -> Result<()> {
            Ok(())
        }
    }

    const CFG: StreamConfig = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: crate::surround::Surround::Stereo, rfi: false, full_range: false };

    fn ours() -> App {
        App { id: 7, title: "Desktop".into(), hdr: false, uuid: None }
    }

    fn resume_on(game: u32, resume_times_out: bool) -> (Result<Option<Session>>, Vec<String>) {
        let mut h = Host { log: vec![], game, resume_times_out };
        let r = resume(&mut h, "id", &ours(), &CFG, &mut rand::rngs::OsRng);
        (r, h.log)
    }

    #[test]
    fn a_reconnect_resumes_only_the_app_it_had_and_never_launches_or_quits() {
        for other in [0, 8] {
            let (r, log) = resume_on(other, false);
            assert!(matches!(r, Ok(None)) && log == ["/serverinfo"], "host runs {other}: {log:?}");
        }
        let (r, log) = resume_on(7, false);
        assert!(r.unwrap().is_some_and(|s| s.resumed && s.rtsp_url == "rtsp://10.0.0.2:48010") && log == ["/serverinfo", "/resume"], "{log:?}");
        let (r, log) = resume_on(7, true);
        assert!(r.is_err_and(|e| crate::http::is_timeout(&e)) && log == ["/serverinfo", "/resume"], "no answer in time: an Err and no /cancel, {log:?}");
        assert!(resume(&mut Dead, "id", &ours(), &CFG, &mut rand::rngs::OsRng).is_err(), "host unreachable");
    }

    #[test]
    fn the_quit_at_the_end_is_sent_only_while_the_host_still_runs_our_app() {
        let quit = |game| {
            let mut h = Host { log: vec![], game, resume_times_out: false };
            (quit_ours(&mut h, "id", 7, &mut rand::thread_rng(), Duration::from_millis(10), Duration::from_millis(10)).is_ok(), h.log)
        };
        assert_eq!(quit(7), (true, vec!["/serverinfo".to_string(), "/cancel".into()]));
        assert_eq!(quit(8), (true, vec!["/serverinfo".to_string()]), "another client's app is left alone");
        assert_eq!(quit(0), (true, vec!["/serverinfo".to_string()]));
        let mut t = Seen(vec![]);
        assert!(quit_ours(&mut t, "id", 7, &mut rand::thread_rng(), Duration::from_millis(10), Duration::from_millis(10)).is_err());
        assert!(t.0.len() == 1 && t.0[0].starts_with("/serverinfo?"), "no answer about what runs: nothing is cancelled, {:?}", t.0);
    }

    #[test]
    fn a_quit_must_never_end_another_devices_session() {
        let end = |game, why: Option<crate::Error>| {
            let mut h = Host { log: vec![], game, resume_times_out: false };
            quit_at_end(&mut h, "id", 7, why.as_ref(), &mut rand::thread_rng(), Duration::from_millis(10), Duration::from_millis(10));
            h.log
        };
        let cancels = vec!["/serverinfo".to_string(), "/cancel".into()];
        assert_eq!(end(7, None), cancels);
        assert_eq!(end(7, Some("window closed".into())), cancels, "our own error ends our own stream: the quit is ours");
        assert_eq!(end(7, Some(crate::stream::Lost::Network("x".into()).into())), cancels);
        let none = Vec::<String>::new();
        assert_eq!(end(7, Some(crate::stream::Lost::Terminated(0x8003_0023).into())), none, "a quit must never end another device's session: the host ended ours, nothing is sent");
        assert_eq!(end(7, Some(crate::stream::Lost::AppGone.into())), none, "a quit must never end another device's session");
        assert_eq!(end(8, None), vec!["/serverinfo".to_string()], "a quit must never end another device's session: another app runs");
    }

    struct Dead;
    impl Transport for Dead {
        fn get(&mut self, _: bool, _: &str) -> Result<Vec<u8>> {
            Err(std::io::Error::from(std::io::ErrorKind::ConnectionRefused).into())
        }
        fn pin_host_cert(&mut self, _: &[u8]) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_quit_that_fails_for_another_reason_is_still_an_error() {
        assert!(quit_within(&mut Dead, "id", &mut rand::thread_rng(), Duration::from_millis(10)).is_err());
    }
}
