mod common;
use common::*;
use rand::SeedableRng;
use solclient::apps::App;
use solclient::identity::Identity;
use solclient::serverinfo::HostError;
use solclient::session::{self, StreamConfig};

fn recorded() -> Replay {
    Replay { exchanges: read_exchanges(&apps_fixtures()), next: 0, pinned: None }
}

fn uniqueid() -> String {
    Identity::load(&fixtures()).unwrap().uniqueid
}

#[test]
fn replayed_launch_and_quit_match_byte_for_byte() {
    let mut r = recorded();
    assert_eq!(r.exchanges.len(), 6);
    let out = apps_scenario(&mut r, &uniqueid()).unwrap();
    assert_eq!(r.next, 6);
    assert_eq!(out.apps.len(), 1);
    assert_eq!(out.apps[0].title, "Desktop");
    assert_eq!(out.session.rtsp_url, "rtsp://127.0.0.1:64010");
    assert!(!out.session.resumed, "a launch reply is not a resume");
    // The key handed to RTSP is the one the host was sent.
    let sent = format!("&rikey={}&rikeyid={}&", hex::encode_upper(out.session.key), out.session.key_id);
    assert!(r.exchanges[2].1.contains(&sent), "{sent} not in {}", r.exchanges[2].1);
    assert_eq!((out.during.current_game, out.after.current_game), (881448767, 0));
}

/// No recorded resume exchange exists: the reply is synthetic (the launch reply's shape with the `resume` field SPEC names), the serverinfo is the recorded one while Desktop runs.
#[test]
fn a_session_started_while_the_same_app_runs_is_a_resume() {
    let running = read_exchanges(&apps_fixtures()).remove(3).2;
    let reply = br#"<root status_code="200"><sessionUrl0>rtsp://127.0.0.1:64010</sessionUrl0><resume>1</resume></root>"#.to_vec();
    assert!(start_with(vec![running, reply], 881448767).unwrap().resumed);
}

/// Answers each request, whatever its path, with the next body.
struct Canned(Vec<Vec<u8>>, Option<&'static str>);
impl solclient::http::Transport for Canned {
    fn get(&mut self, _: bool, _: &str) -> solclient::Result<Vec<u8>> {
        Ok(self.0.remove(0))
    }
    fn host(&self) -> Option<&str> {
        self.1
    }
    fn pin_host_cert(&mut self, _: &[u8]) -> solclient::Result<()> {
        Ok(())
    }
}

fn start_with(replies: Vec<Vec<u8>>, app_id: u32) -> solclient::Result<session::Session> {
    start_on(None, replies, app_id)
}

fn start_on(host: Option<&'static str>, replies: Vec<Vec<u8>>, app_id: u32) -> solclient::Result<session::Session> {
    let app = App { id: app_id, title: "x".into(), hdr: false, uuid: None };
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    session::start(&mut Canned(replies, host), "ID", &app, &cfg, &mut rand_chacha::ChaCha8Rng::seed_from_u64(SEED))
}

fn host_error(e: solclient::Error) -> HostError {
    *e.downcast::<HostError>().unwrap()
}

/// The launch answer names 127.0.0.1 (the host's own view); the session goes to the host the requests went to.
#[test]
fn the_session_url_follows_the_host_we_dialled_not_the_one_in_the_answer() {
    let free = std::fs::read(fixtures().parent().unwrap().join("serverinfo.xml")).unwrap();
    let launch = read_exchanges(&apps_fixtures()).remove(2).2;
    assert!(String::from_utf8_lossy(&launch).contains("rtsp://127.0.0.1:64010"));
    for (host, want) in [("::1", "rtsp://[::1]:64010"), ("192.168.1.9", "rtsp://192.168.1.9:64010"), ("pc.lan", "rtsp://pc.lan:64010")] {
        assert_eq!(start_on(Some(host), vec![free.clone(), launch.clone()], 7).unwrap().rtsp_url, want);
    }
    assert_eq!(start_on(None, vec![free, launch], 7).unwrap().rtsp_url, "rtsp://127.0.0.1:64010", "a transport without a host keeps the answer");
}

#[test]
fn another_running_app_is_busy_and_host_errors_are_mapped() {
    let running = read_exchanges(&apps_fixtures()).remove(3).2; // serverinfo while Desktop runs
    let free = std::fs::read(fixtures().parent().unwrap().join("serverinfo.xml")).unwrap();
    // Busy is decided from serverinfo: nothing is sent to /launch.
    assert_eq!(host_error(start_with(vec![running], 7).err().unwrap()), HostError::Busy);
    let denied = br#"<root status_code="401" status_message="The client is not authorized."/>"#.to_vec();
    assert_eq!(host_error(start_with(vec![free.clone(), denied], 7).err().unwrap()), HostError::NotPaired);
    let enc = br#"<root status_code="503" status_message="Failed to initialize video capture/encoding."/>"#.to_vec();
    let e = host_error(start_with(vec![free, enc], 7).err().unwrap());
    assert!(matches!(e, HostError::Other { status: 503, .. }));
}

/// Like `Canned`, and keeps the request paths.
struct Paths(Vec<Vec<u8>>, Vec<String>);
impl solclient::http::Transport for Paths {
    fn get(&mut self, _: bool, p: &str) -> solclient::Result<Vec<u8>> {
        self.1.push(p.to_string());
        Ok(self.0.remove(0))
    }
    fn pin_host_cert(&mut self, _: &[u8]) -> solclient::Result<()> {
        Ok(())
    }
}

fn paths_of(ten_bit: bool, serverinfo: Vec<u8>, launch: Vec<u8>) -> (solclient::Result<session::Session>, Vec<String>) {
    let app = App { id: 7, title: "x".into(), hdr: false, uuid: None };
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: true, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit, surround: Default::default(), rfi: false, full_range: false };
    let mut t = Paths(vec![serverinfo, launch], Vec::new());
    let r = session::start(&mut t, "ID", &app, &cfg, &mut rand_chacha::ChaCha8Rng::seed_from_u64(SEED));
    (r, t.1)
}

#[test]
fn ten_bit_leaves_the_launch_request_alone_and_needs_the_hosts_main10_bit() {
    let free = std::fs::read(fixtures().parent().unwrap().join("serverinfo.xml")).unwrap();
    let launch = read_exchanges(&apps_fixtures()).remove(2).2;
    let (off, off_paths) = paths_of(false, free.clone(), launch.clone());
    let (on, on_paths) = paths_of(true, free.clone(), launch.clone());
    assert!(off.is_ok() && on.is_ok());
    assert_eq!(off_paths, on_paths, "10-bit is announced in the RTSP ANNOUNCE; the launch is the same (no hdrMode)");
    assert!(!on_paths[1].contains("hdrMode"));
    // A host whose mask lacks 0x200 (the recorded one has it) is refused before any launch is sent.
    let text = String::from_utf8(free).unwrap();
    let mask = text.split("<ServerCodecModeSupport>").nth(1).unwrap().split('<').next().unwrap().to_string();
    let lacking = text.replace(&mask, &(mask.parse::<u32>().unwrap() & !solclient::serverinfo::HEVC_MAIN10).to_string());
    let (e, paths) = paths_of(true, lacking.clone().into_bytes(), launch.clone());
    assert!(e.err().unwrap().to_string().contains("HEVC Main10"));
    assert_eq!(paths.len(), 1, "only the serverinfo request went out");
    assert!(paths_of(false, lacking.into_bytes(), launch).0.is_ok(), "8-bit does not care");
}

#[test]
fn ten_bit_with_h264_is_refused_before_any_request() {
    let app = App { id: 7, title: "x".into(), hdr: false, uuid: None };
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: false, ten_bit: true, surround: Default::default(), rfi: false, full_range: false };
    let mut t = Paths(vec![], Vec::new());
    let e = session::start(&mut t, "ID", &app, &cfg, &mut rand_chacha::ChaCha8Rng::seed_from_u64(SEED)).err().unwrap();
    assert!(e.to_string().contains("needs HEVC") && t.1.is_empty(), "{e}");
}

#[test]
fn av1_needs_the_hosts_av1_bit_before_any_launch() {
    let free = std::fs::read(fixtures().parent().unwrap().join("serverinfo.xml")).unwrap();
    let launch = read_exchanges(&apps_fixtures()).remove(2).2;
    let app = App { id: 7, title: "x".into(), hdr: false, uuid: None };
    let cfg = StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10_000, audio_encryption: true, hevc: false, packet_size: solclient::session::DEFAULT_PACKET_SIZE, av1: true, ten_bit: false, surround: Default::default(), rfi: false, full_range: false };
    let run = |info: Vec<u8>| {
        let mut t = Paths(vec![info, launch.clone()], Vec::new());
        (session::start(&mut t, "ID", &app, &cfg, &mut rand_chacha::ChaCha8Rng::seed_from_u64(SEED)), t.1)
    };
    assert!(run(free.clone()).0.is_ok(), "the recorded host offers AV1");
    let text = String::from_utf8(free).unwrap();
    let mask = text.split("<ServerCodecModeSupport>").nth(1).unwrap().split('<').next().unwrap().to_string();
    let lacking = text.replace(&mask, &(mask.parse::<u32>().unwrap() & !solclient::serverinfo::AV1_MAIN8).to_string());
    let (e, paths) = run(lacking.into_bytes());
    assert!(e.err().unwrap().to_string().contains("does not offer AV1"));
    assert_eq!(paths.len(), 1, "only the serverinfo request went out");
}
