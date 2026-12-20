//! The lab host, the pairing and the helper programs the live tests share (moved out of lab.rs unchanged except for `pub`).
use super::*;
use solclient::http::Net;
use solclient::identity::Identity;
use solclient::serverinfo::{self, ServerInfo};
pub type Paired = (Recorder<Net>, Identity, ServerInfo, Vec<u8>, rand_chacha::ChaCha8Rng);
use std::process::Command;
use std::time::{Duration, Instant};
use solclient::pair::pair;
use rand::SeedableRng;

pub const UI: &str = "https://127.0.0.1:63990";
/// The live tests share one host and one scratch folder: one at a time, so `--ignored` may run them all.
pub static LIVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub const TMP: &str = "E:/solinear-build/tmp/solclient-lab";

pub fn frame_of(d: &[u8]) -> u32 {
    u32::from_le_bytes(d[20..24].try_into().unwrap())
}

/// The script that starts and stops the lab host: LAB_HOST_SCRIPT (e.g. the fixed Apollo build's run-fixed.ps1), default the fixed Apollo build's run-fixed.ps1.
pub fn host_script_path() -> String {
    std::env::var("LAB_HOST_SCRIPT").unwrap_or_else(|_| r"E:\solinear-build\apollo-fix\run-fixed.ps1".into())
}

/// The pid file that script writes: LAB_HOST_PID, default the fixed build's own.
pub fn host_pid_path() -> String {
    std::env::var("LAB_HOST_PID").unwrap_or_else(|_| r"E:\solinear-build\apollo-fix\pid".into())
}

pub fn host_script(cmd: &str) {
    Command::new("powershell").args(["-NoProfile", "-File", &host_script_path(), cmd]).output().unwrap();
}

/// The uuids the tests paired, one per line, kept outside the per-run folder so a killed run's clients are still ours next time.
pub const LEDGER: &str = "E:/solinear-build/lab-own-uuids.txt";

/// A curl call with the given cookie jar that never panics: any failure is an empty answer.
pub fn curl_with(jar: &str, jar_flag: &str, path: &str, json: &str) -> String {
    let mut args = vec!["-sk", jar_flag, jar];
    if !json.is_empty() {
        args.extend(["-H", "Content-Type: application/json", "-d", json]);
    }
    let url = format!("{UI}{path}");
    args.push(&url);
    Command::new("curl.exe").args(&args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// The uuids in the host's client list (never panics). None when the reply is not a client list (curl failed, login lost):
/// that is different from a host with no clients.
pub fn listed_uuids(jar: &str) -> Option<Vec<String>> {
    let list = curl_with(jar, "-b", "/api/clients/list", "");
    if !list.contains("\"named_certs\"") {
        return None;
    }
    Some(list.split("\"uuid\":\"").skip(1).filter_map(|r| r.split('"').next()).map(String::from).collect())
}

/// The recorded uuids that the host still lists: the only ones `unpair_own` may touch (names are never used).
pub fn own_to_unpair(recorded: &[String], listed: &[String]) -> Vec<String> {
    recorded.iter().filter(|u| !u.is_empty() && listed.contains(u)).cloned().collect()
}

/// The uuid to record as ours: only when both reads worked and exactly ONE client appeared (never 0, never 2 or more: a
/// second one may be the owner pairing at the same moment).
pub fn own_to_record(before: Option<&[String]>, after: Option<&[String]>) -> Option<String> {
    let (before, after) = (before?, after?);
    let mut new = after.iter().filter(|u| !before.contains(u));
    match (new.next(), new.next()) {
        (Some(u), None) => Some(u.clone()),
        _ => None,
    }
}

/// Records the client that appeared since `before` (taken with `listed_uuids` before pairing) as ours.
pub fn record_own(jar: &str, before: &Option<Vec<String>>) {
    let Some(u) = own_to_record(before.as_deref(), listed_uuids(jar).as_deref()) else {
        eprintln!("record_own: a list was unreadable or not exactly one new client appeared, nothing recorded");
        return;
    };
    let mut all = std::fs::read_to_string(LEDGER).unwrap_or_default();
    all.push_str(&u);
    all.push('\n');
    if let Err(e) = std::fs::write(LEDGER, all) {
        eprintln!("record_own: cannot write {LEDGER}: {e}");
    }
}

/// Unpairs only the uuids the tests recorded when they paired (the owner's clients stay, even with the same name; nothing
/// here ever unpairs everything). `jar` is the cookie jar of the login the caller made. Never panics: failures are logged.
pub fn unpair_own(jar: &str) {
    let recorded: Vec<String> = std::fs::read_to_string(LEDGER).unwrap_or_default().lines().map(|l| l.trim().to_string()).collect();
    let mut left = recorded.clone();
    let Some(listed_now) = listed_uuids(jar) else {
        eprintln!("unpair_own: the client list cannot be read, nothing unpaired, ledger kept");
        return;
    };
    for u in own_to_unpair(&recorded, &listed_now) {
        let r = curl_with(jar, "-b", "/api/clients/unpair", &format!(r#"{{"uuid":"{u}"}}"#));
        if r.contains("true") {
            left.retain(|x| x != &u);
        } else {
            eprintln!("unpair_own: the host did not unpair {u}: {r}");
        }
    }
    // A recorded uuid the host no longer lists is gone: forget it too.
    let Some(listed) = listed_uuids(jar) else {
        eprintln!("unpair_own: the client list cannot be read after unpairing, ledger kept as it was");
        return;
    };
    left.retain(|u| !u.is_empty() && listed.contains(u));
    if let Err(e) = std::fs::write(LEDGER, left.join("\n")) {
        eprintln!("unpair_own: cannot write {LEDGER}: {e}");
    }
}

pub fn curl(jar_flag: &str, path: &str, json: &str) -> String {
    let out = Command::new("curl.exe")
        .args(["-sk", jar_flag, &format!("{TMP}/jar"), "-H", "Content-Type: application/json", "-d", json, &format!("{UI}{path}")])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Stops the host and leaves it with no paired clients, however the test ends.
pub struct Lab;
impl Drop for Lab {
    fn drop(&mut self) {
        if std::path::Path::new(&format!("{TMP}/jar")).exists() {
            curl("-b", "/api/apps/close", "{}"); // a kept host must not be left streaming
            unpair_own(&format!("{TMP}/jar"));
        }
        if std::env::var_os("SOLCLIENT_LAB_KEEP").is_none() {
            host_script("stop");
        }
        let _ = std::fs::remove_dir_all(TMP);
    }
}

/// The lab host's pid file names a live sunshine.exe.
pub fn host_alive() -> bool {
    let pid = std::fs::read_to_string(host_pid_path()).unwrap_or_default();
    if pid.trim().is_empty() {
        return true; // unknown is not "dead": no retry
    }
    let out = Command::new("tasklist").args(["/NH", "/FI", &format!("PID eq {}", pid.trim())]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains("sunshine.exe")
}

pub const LAB_CONF: &str = r"E:\solinear-lab-host\sunshine.conf";

/// The lab host captures the secondary monitor when the conf has an `output_name` line, else the primary. A test whose
/// own windows are on the other monitor would measure or show the wrong picture without any error, so it refuses.
/// An inline comment (`output_name = # x`) is not guessed at: it counts as a value.
pub fn check_output_name(conf: &str, windows_on_secondary: bool) -> std::result::Result<(), String> {
    let conf = conf.trim_start_matches('\u{feff}'); // an editor's BOM
    let set = conf.lines().any(|l| l.split_once('=').is_some_and(|(k, v)| !l.trim_start().starts_with('#') && k.trim() == "output_name" && !v.trim().is_empty()));
    match (set, windows_on_secondary) {
        (true, false) => Err(format!("the lab host captures the secondary (output_name in {LAB_CONF}) but this test puts its windows on the primary: it needs the owner's opt-in (SOLCLIENT_LAB_PRIMARY=1) and a lab conf without output_name")),
        (false, true) => Err(format!("the lab host captures the primary (no output_name in {LAB_CONF}) but this test puts its windows on the secondary: add output_name = <the secondary's device id>, see NOTES 'Demo stream on the secondary monitor'")),
        _ => Ok(()),
    }
}

/// Call before the host starts.
pub fn guard_monitor(windows_on_secondary: bool) {
    if !windows_on_secondary {
        assert!(std::env::var_os("SOLCLIENT_LAB_PRIMARY").is_some_and(|v| v == "1"), "this test puts windows on the PRIMARY monitor and starts Moonlight, which is not muted from its first sample; nothing runs there unless the owner asks: set SOLCLIENT_LAB_PRIMARY=1");
    }
    let conf = std::fs::read_to_string(LAB_CONF).unwrap_or_default();
    check_output_name(&conf, windows_on_secondary).unwrap_or_else(|e| panic!("{e}"));
}


/// Starts the host, waits until it answers, pairs. Err carries the reason and whether it was phase 4 that failed.
pub fn start_and_pair() -> std::result::Result<Paired, (String, bool)> {
    // SOLCLIENT_LAB_KEEP=1 leaves the host running after a test and lets the next one use it (stop it with run.ps1 stop).
    let pid = std::fs::read_to_string(host_pid_path()).unwrap_or_default();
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
        unpair_own(&format!("{TMP}/jar"));
        let before = listed_uuids(&format!("{TMP}/jar"));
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
    record_own(&format!("{TMP}/jar"), &before);
    // The recorder logs answered requests only, so phase 4 failed when phase 3 is the last one logged.
    let host_cert = host_cert.map_err(|e| (e.to_string(), rec.log.last().is_some_and(|x| x.1.contains("phrase=serverchallengeresp"))))?;
    assert!(typed, "the host never accepted the PIN");
    Ok((rec, id, info, host_cert, rng))
}

/// Apollo (SPEC pairing 6.3) crashes at the end of some pairings (5 of 30 measured): phase 4 is reset and the process
/// is gone. Only that case gets another go (3 tries in all); any other failure fails the test.
pub fn pair_with_retry() -> Paired {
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

/// The pattern program; killed when dropped, so it never outlives a failed run. Its stdout is drained by a thread (a
/// full pipe would freeze it) that keeps the last line.
#[cfg(windows)]
pub struct Pattern(pub std::process::Child, pub Option<std::thread::JoinHandle<String>>);

#[cfg(windows)]
impl Pattern {
    pub fn spawn(exe: &std::path::Path, secs: u64) -> Pattern {
        Self::spawn_with(exe, secs, &[])
    }

    pub fn spawn_with(exe: &std::path::Path, secs: u64, extra: &[&str]) -> Pattern {
        use std::io::BufRead;
        let mut child = Command::new(exe).args(["--seconds", &secs.to_string()]).args(extra).stdout(std::process::Stdio::piped()).spawn().unwrap();
        job_assign(&child);
        let out = std::io::BufReader::new(child.stdout.take().unwrap());
        Pattern(child, Some(std::thread::spawn(move || out.lines().map_while(std::result::Result::ok).last().unwrap_or_default())))
    }

    /// Stops it and returns the last line it printed (its prediction tally).
    pub fn finish(mut self) -> String {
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


/// `curl` with no body (GET) and the lab login cookie.
pub fn curl_get(path: &str) -> String {
    let out = Command::new("curl.exe").args(["-sk", "-b", &format!("{TMP}/jar"), &format!("{UI}{path}")]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Kills (by the pid it was started with) and waits for a process we started, however the test ends.
pub struct Kill(pub std::process::Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// List, view and launch; none of the input bits (controller, touch, pen, mouse, keyboard = bits 8..=12). Apollo's input
/// path drops everything from a session whose client has no input bit.
pub const NO_INPUT: u32 = 0x0700_0000;
pub const MOONLIGHT: &str = "E:/solinear-build/moonlight-bench/Moonlight.exe";

/// The paired clients of the host as the web API lists them: one `{...}` text per client (flat objects only).
pub fn clients() -> Vec<String> {
    let list = curl_get("/api/clients/list");
    let from = list.find("\"named_certs\":[").expect(&list) + 15;
    let body = &list[from..from + list[from..].find(']').unwrap()];
    body.split("},{").map(|o| o.trim_matches(['{', '}']).to_string()).filter(|o| !o.is_empty()).map(|o| format!("{{{o}}}")).collect()
}

/// A client's `"key":"text"` or `"key":number`.
pub fn field(client: &str, key: &str) -> String {
    let i = client.find(&format!("\"{key}\":")).unwrap() + key.len() + 3;
    client[i..].split([',', '}']).next().unwrap().trim_matches('"').to_string()
}

/// Takes the input bits away from every paired client (the update overwrites the fields it is given, so each client is
/// sent back as listed with only `perm` changed), reads the list again and PANICS unless every client in `names` is there
/// with exactly `NO_INPUT`: nothing may stream before this has held.
pub fn restrict_clients(names: &[&str]) {
    for c in clients().into_iter().filter(|c| names.contains(&field(c, "name").as_str())) {
        assert!(!c.contains("\"do\"") && !c.contains("\"undo\""), "a client with commands: cannot echo it: {c}");
        let i = c.find("\"perm\":").unwrap() + 7;
        let j = i + c[i..].find([',', '}']).unwrap();
        let body = format!("{}{NO_INPUT}{}", &c[..i], &c[j..]);
        assert!(curl("-b", "/api/clients/update", &body).contains("true"), "update refused: {body}");
    }
    check_no_input(names);
    eprintln!("input permission off for {names:?}: every listed perm is {NO_INPUT:#x} (bits 8-12 are 0)");
}

/// PANICS unless every client in `names` has exactly `NO_INPUT` and every name in `names` is listed.
pub fn check_no_input(names: &[&str]) {
    let after = clients();
    for n in names {
        assert!(after.iter().any(|c| field(c, "name") == *n), "{n} is not paired: {after:?}");
    }
    for c in after.iter().filter(|c| names.contains(&field(c, "name").as_str())) {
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
pub fn moonlight_preflight() {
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
pub fn moonlight_pair() -> std::result::Result<(), String> {
    let dir = std::path::Path::new(MOONLIGHT).parent().unwrap();
    let log = |n: &str| std::process::Stdio::from(std::fs::File::create(format!("{TMP}/{n}")).unwrap());
    let host = "127.0.0.1:63989";
    let before = listed_uuids(&format!("{TMP}/jar"));
    let pair = ml_spawn(Command::new(MOONLIGHT).args(["pair", host, "--pin", PIN]).current_dir(dir).stdout(log("ml-pair.out")).stderr(log("ml-pair.err")), false);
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
    record_own(&format!("{TMP}/jar"), &before);
    std::thread::sleep(Duration::from_secs(3));
    drop(pair);
    let list = ml_spawn(Command::new(MOONLIGHT).args(["list", host, "--csv"]).current_dir(dir).stdout(log("ml-list.out")).stderr(log("ml-list.err")), false);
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
pub fn grab_args(pid: u32, fps: u32, secs: u64, mute: bool) -> Vec<String> {
    let mut a: Vec<String> = ["--pid", &pid.to_string(), "--fps", &fps.to_string(), "--seconds", &secs.to_string(), "--wait", &GRAB_WAIT.to_string()].map(String::from).to_vec();
    if mute {
        a.push("--mute".into());
    }
    a
}

/// `bench_grab` waits up to this many seconds for the first readable echo, then skips 2 s, then measures.
pub const GRAB_WAIT: u64 = 20;


// ---------------------------------------------------------------- jobs and Moonlight's audio

/// One job object for every program the live tests start (Moonlight, solclient, the meter, the pattern): when the test
/// process ends however it ends, Windows kills them (JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE).
#[cfg(windows)]
pub fn job_assign(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    job_assign_raw(child.as_raw_handle() as isize);
}

pub fn job_assign_raw(process: isize) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::*;
    static JOB: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let j = CreateJobObjectW(None, None).expect("no job object");
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(j, JobObjectExtendedLimitInformation, &info as *const _ as *const _, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32).expect("job limits");
        j.0 as isize
    });
    unsafe {
        if let Err(e) = AssignProcessToJobObject(HANDLE(job as *mut _), HANDLE(process as *mut _)) {
            eprintln!("job object: {e} (the program is not covered by the kill-on-close job)");
        }
    }
}

/// What the mute watcher saw of Moonlight's audio sessions.
#[derive(Default)]
pub struct MuteStats {
    /// Distinct audio sessions of a registered pid, seen.
    pub sessions: std::sync::atomic::AtomicU32,
    /// Of those, already muted when first seen (Windows remembered the per-app mute).
    pub already_muted: std::sync::atomic::AtomicU32,
    /// Times a session read back as muted after the watcher set it.
    pub set_ok: std::sync::atomic::AtomicU32,
    /// Times a session read back NOT muted after the watcher set it.
    pub set_failed: std::sync::atomic::AtomicU32,
}

#[cfg(windows)]
pub struct MuteWatch {
    pids: std::sync::Mutex<Vec<u32>>,
    pub stats: MuteStats,
    /// Set the moment ANY Moonlight audio session shows up on any endpoint (it should have none: SDL's dummy audio driver).
    pub violated: std::sync::atomic::AtomicBool,
}

/// The watcher that mutes the audio SESSIONS of every registered process on every active render endpoint, polled every
/// millisecond from the moment the process is registered, so a session that appears later is muted at once. Nothing
/// system-wide is touched: the owner's output device is never muted or unmuted.
#[cfg(windows)]
pub fn mute_watch() -> &'static MuteWatch {
    use std::sync::atomic::Ordering;
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{eRender, Endpoints::IAudioEndpointVolume, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
    static W: std::sync::OnceLock<&'static MuteWatch> = std::sync::OnceLock::new();
    W.get_or_init(|| {
        // One-time safety net for the old design that muted the owner's device: if its file exists, leave the device as it is
        // (muted now: say so) and delete the file. Never written again.
        let old = "E:/solinear-build/tmp/mute-original.txt";
        if std::path::Path::new(old).exists() {
            let muted = unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let e: std::result::Result<IMMDeviceEnumerator, windows::core::Error> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL);
                e.ok().and_then(|e| e.GetDefaultAudioEndpoint(eRender, windows::Win32::Media::Audio::eConsole).ok()).and_then(|d| d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()).and_then(|v| v.GetMute().ok()).map(|m| m.as_bool())
            };
            eprintln!("NOTE: an old mute-original.txt existed; the default output reads muted: {muted:?}. Left as it is (nothing here touches the device any more); the file is deleted.");
            let _ = std::fs::remove_file(old);
        }
        let w: &'static MuteWatch = Box::leak(Box::new(MuteWatch { pids: std::sync::Mutex::new(Vec::new()), stats: MuteStats::default(), violated: std::sync::atomic::AtomicBool::new(false) }));
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut seen = std::collections::HashSet::<String>::new();
            let (mut mgrs, mut last) = (Vec::<IAudioSessionManager2>::new(), None::<Instant>);
            loop {
                if last.is_none_or(|l| l.elapsed() > Duration::from_secs(2)) {
                    last = Some(Instant::now());
                    mgrs.clear();
                    if let Ok(e) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                        if let Ok(devs) = e.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
                            for i in 0..devs.GetCount().unwrap_or(0) {
                                if let Some(m) = devs.Item(i).ok().and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None).ok()) {
                                    mgrs.push(m);
                                }
                            }
                        }
                    }
                }
                let pids = w.pids.lock().unwrap().clone();
                if !pids.is_empty() {
                    for m in &mgrs {
                        let Ok(list) = m.GetSessionEnumerator() else { continue };
                        for i in 0..list.GetCount().unwrap_or(0) {
                            let Ok(sess) = list.GetSession(i) else { continue };
                            let (Ok(c2), Ok(vol)) = (sess.cast::<IAudioSessionControl2>(), sess.cast::<ISimpleAudioVolume>()) else { continue };
                            if !pids.contains(&c2.GetProcessId().unwrap_or(0)) {
                                continue;
                            }
                            let id = c2.GetSessionInstanceIdentifier().ok().and_then(|p| p.to_string().ok()).unwrap_or_default();
                            let was = vol.GetMute().is_ok_and(|m| m.as_bool());
                            if seen.insert(id) {
                                w.violated.store(true, Ordering::Relaxed);
                                w.stats.sessions.fetch_add(1, Ordering::Relaxed);
                                w.stats.already_muted.fetch_add(u32::from(was), Ordering::Relaxed);
                            }
                            if !was {
                                let _ = vol.SetMute(true, std::ptr::null());
                                let (ok, _) = (vol.GetMute().is_ok_and(|m| m.as_bool()), 0);
                                (if ok { &w.stats.set_ok } else { &w.stats.set_failed }).fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        w
    })
}

/// The environment every Moonlight gets: SDL's dummy audio driver (SDL2 and SDL3 names), in that child's environment only.
/// Moonlight still opens, decodes and consumes the audio stream, but nothing reaches any Windows audio endpoint.
pub const ML_AUDIO_ENV: [(&str, &str); 2] = [("SDL_AUDIODRIVER", "dummy"), ("SDL_AUDIO_DRIVER", "dummy")];

/// Starts a Moonlight (any action: pair, list, stream) with the dummy audio driver, in the kill-on-close job, its pid registered
/// with the mute watcher, which is the second layer: Moonlight must create NO audio session; if one appears the watcher mutes
/// it at once and sets `violated`, and `MuteGuard::verify` / `ml_mute_proof` PANIC (the caller drops the child, which kills it).
#[cfg(windows)]
pub fn ml_spawn(cmd: &mut Command, stream: bool) -> Kill {
    ml_pre(stream);
    cmd.envs(ML_AUDIO_ENV);
    let child = cmd.spawn().unwrap();
    ml_post(child.id());
    job_assign(&child);
    Kill(child)
}

/// How Moonlight's process is started so that no window of it shows on the primary monitor (the owner's rule). Moonlight only;
/// the settings of the process are its own, nothing system-wide. 1: SDL's window-position environment variable (next to the
/// dummy-audio one). 2: STARTUPINFO STARTF_USESHOWWINDOW + SW_SHOWMINNOACTIVE (the placer then moves and shows the window on the
/// secondary). 3: STARTUPINFO STARTF_USEPOSITION with a point on the secondary.
pub fn ml_start_method() -> u32 {
    match std::env::var("H2H_ML_START").ok().and_then(|v| v.parse::<u32>().ok()) {
        Some(m @ 1..=3) => m,
        _ => panic!("H2H_ML_START must be 1 (SDL_VIDEO_WINDOW_POS), 2 (STARTUPINFO SW_SHOWMINNOACTIVE) or 3 (STARTUPINFO position): Moonlight is never started without one"),
    }
}

/// A started program that is either a std child or one made with CreateProcessW (to set STARTUPINFO); killed when dropped.
pub enum Proc {
    Std(Kill),
    Raw(RawProc),
}

pub struct RawProc {
    handle: isize,
    pid: u32,
}

impl Drop for RawProc {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};
        unsafe {
            let h = HANDLE(self.handle as *mut _);
            let _ = TerminateProcess(h, 1);
            WaitForSingleObject(h, 5000);
            let _ = CloseHandle(h);
        }
    }
}

impl Proc {
    pub fn id(&self) -> u32 {
        match self {
            Proc::Std(k) => k.0.id(),
            Proc::Raw(r) => r.pid,
        }
    }
    /// None while it runs; else how it ended.
    pub fn try_wait(&mut self) -> Option<String> {
        match self {
            Proc::Std(k) => k.0.try_wait().ok().flatten().map(|s| s.to_string()),
            Proc::Raw(r) => unsafe {
                use windows::Win32::Foundation::HANDLE;
                use windows::Win32::System::Threading::GetExitCodeProcess;
                let mut code = 0u32;
                GetExitCodeProcess(HANDLE(r.handle as *mut _), &mut code).ok().filter(|_| code != 259).map(|_| format!("exit code {code}"))
            },
        }
    }
}

/// Starts Moonlight (`cmd` has its program, arguments and working directory) by `method`, stdout and stderr to the files.
pub fn ml_start(cmd: &mut Command, method: u32, out: std::fs::File, err: std::fs::File) -> Proc {
    let (x, y) = { let r = solclient::win::present::secondary_monitor().expect("no secondary monitor").full; (r.left + 100, r.top + 100) };
    if method == 1 {
        cmd.env("SDL_VIDEO_WINDOW_POS", format!("{x},{y}")).stdout(std::process::Stdio::from(out)).stderr(std::process::Stdio::from(err));
        return Proc::Std(ml_spawn(cmd, true));
    }
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{SetHandleInformation, CloseHandle, HANDLE, HANDLE_FLAG_INHERIT};
    use windows::Win32::System::Threading::*;
    ml_pre(true);
    let q = |a: &std::ffi::OsStr| { let t = a.to_string_lossy().to_string(); if t.is_empty() || t.contains(' ') { format!("\"{t}\"") } else { t } };
    let line: String = std::iter::once(q(cmd.get_program())).chain(cmd.get_args().map(q)).collect::<Vec<_>>().join(" ");
    let mut line_w: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
    let mut envs: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    for (k, v) in ML_AUDIO_ENV {
        envs.insert(k.into(), v.into());
    }
    let mut block: Vec<u16> = Vec::new();
    for (k, v) in &envs {
        block.extend(format!("{k}={v}").encode_utf16());
        block.push(0);
    }
    block.push(0);
    let cwd: Vec<u16> = cmd.get_current_dir().map(|d| d.as_os_str().encode_wide().chain(std::iter::once(0)).collect()).unwrap_or_default();
    let (ho, he) = (HANDLE(out.as_raw_handle()), HANDLE(err.as_raw_handle()));
    let mut si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, dwFlags: STARTF_USESTDHANDLES, hStdOutput: ho, hStdError: he, ..Default::default() };
    if method == 2 {
        si.dwFlags |= STARTF_USESHOWWINDOW;
        si.wShowWindow = 7; // SW_SHOWMINNOACTIVE
    } else {
        si.dwFlags |= STARTF_USEPOSITION;
        si.dwX = x as u32;
        si.dwY = y as u32;
    }
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        for h in [ho, he] {
            SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT).expect("handle inherit");
        }
        CreateProcessW(PCWSTR::null(), Some(PWSTR(line_w.as_mut_ptr())), None, None, true, CREATE_UNICODE_ENVIRONMENT, Some(block.as_ptr() as *const _), if cwd.is_empty() { PCWSTR::null() } else { PCWSTR(cwd.as_ptr()) }, &si, &mut pi).expect("CreateProcessW for Moonlight");
        let _ = CloseHandle(pi.hThread);
    }
    ml_post(pi.dwProcessId);
    job_assign_raw(pi.hProcess.0 as isize);
    drop((out, err));
    Proc::Raw(RawProc { handle: pi.hProcess.0 as isize, pid: pi.dwProcessId })
}

fn ml_pre(stream: bool) {
    let w = mute_watch();
    assert!(!w.violated.load(std::sync::atomic::Ordering::Relaxed), "a Moonlight audio session appeared earlier: the SDL_AUDIODRIVER=dummy environment did not take; campaign aborted");
    if stream {
        use std::sync::atomic::Ordering::Relaxed;
        let st = &w.stats;
        for c in [&st.sessions, &st.already_muted, &st.set_ok, &st.set_failed] {
            c.store(0, Relaxed); // per launch
        }
    }
}

fn ml_post(pid: u32) {
    mute_watch().pids.lock().unwrap().push(pid);
}

/// True once a Moonlight audio session has been seen (the environment did not take).
#[cfg(windows)]
pub fn ml_audio_violated() -> bool {
    mute_watch().violated.load(std::sync::atomic::Ordering::Relaxed)
}

/// After a Moonlight session: the raw line for it (the two env vars as set, sessions seen); PANICS when sessions seen > 0.
#[cfg(windows)]
pub fn ml_mute_proof() -> String {
    use std::sync::atomic::Ordering::Relaxed;
    let s = &mute_watch().stats;
    let (n, ok, bad) = (s.sessions.load(Relaxed), s.set_ok.load(Relaxed), s.set_failed.load(Relaxed));
    let line = format!("Moonlight env SDL_AUDIODRIVER=dummy SDL_AUDIO_DRIVER=dummy as set; audio sessions seen on any endpoint = {n} (muted by the watcher {ok}, still unmuted {bad})");
    assert!(n == 0 && !ml_audio_violated(), "the env var did not take: {line}");
    line
}

/// Held by a test for its whole run: starts the watcher (and the one-time cleanup of the old state file) and says what it did.
#[cfg(windows)]
pub struct MuteGuard;

#[cfg(windows)]
impl MuteGuard {
    pub fn engage() -> MuteGuard {
        mute_watch();
        eprintln!("audio: the owner's default output is NOT touched; Moonlight's own audio sessions are muted per process (watcher, 1 ms)");
        MuteGuard
    }

    /// PANICS when any Moonlight audio session has been seen.
    pub fn verify(&self) {
        assert!(!ml_audio_violated(), "the env var did not take: a Moonlight audio session appeared");
    }
}

/// `moonlight_pair` (no stream, no audio session).
#[cfg(windows)]
pub fn moonlight_pair_muted(_g: &MuteGuard) -> std::result::Result<(), String> {
    moonlight_pair()
}

#[cfg(test)]
mod tests {
    use super::{own_to_record, own_to_unpair};
    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn only_one_new_uuid_from_two_good_reads_is_recorded() {
        let (b, a1, a2) = (v(&["o"]), v(&["o", "n"]), v(&["o", "n", "x"]));
        assert_eq!(own_to_record(None, Some(&a1)), None);
        assert_eq!(own_to_record(Some(&b), None), None);
        assert_eq!(own_to_record(Some(&b), Some(&a2)), None);
        assert_eq!(own_to_record(Some(&b), Some(&b)), None);
        assert_eq!(own_to_record(Some(&b), Some(&a1)), Some("n".to_string()));
    }
    #[test]
    fn unpair_own_selects_only_recorded_uuids_the_host_lists() {
        // the owner's "u-owner" has our name but was never recorded; "u-gone" is recorded but no longer listed
        assert_eq!(own_to_unpair(&v(&["u1", "u-gone", ""]), &v(&["u-owner", "u1"])), v(&["u1"]));
        assert!(own_to_unpair(&[], &v(&["u-owner"])).is_empty());
    }
}
