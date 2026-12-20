//! The experimental client: our own `solclient` (a separate process) instead of Moonlight, on Windows and the Mac.
//! Turned on by the setting `experimental_solclient` (Settings); the hidden key `experimental_client` only says where
//! the binary is. Per Play it falls back to Moonlight (`Session::own` in commands.rs, which says why in a toast).
use crate::moonlight::{self, Ctl, OnLine, Opts};
use crate::net::Net;
use crate::store::{self, Cfg, MAC};
use serde_json::{json, Value};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The setting `experimental_solclient` is on (default off).
pub fn on(cfg: &Cfg) -> bool {
    cfg.get("experimental_solclient").and_then(Value::as_bool) == Some(true)
}

/// The solclient to use: Some when the setting is on and the file exists. Asked once per Play: the answer is kept in
/// the session (`Session::own`), so a fallback of one connection never touches another.
pub fn exe(cfg: &Cfg) -> Option<PathBuf> {
    exe_in(cfg, MAC, &std::env::current_exe().unwrap_or_default(), &store::bin())
}

/// The binary exists, whatever the setting says (for the Settings note).
pub fn found(cfg: &Cfg) -> bool {
    file_in(cfg, MAC, &std::env::current_exe().unwrap_or_default(), &store::bin()).is_some()
}

/// Windows: `bin/solclient/solclient.exe`. Mac: next to the app's own executable (Solinear.app/Contents/MacOS).
/// `mac` is a parameter, not a cfg, so the Windows gate tests the Mac branch.
fn bundled(mac: bool, me: &Path, bin: &Path) -> PathBuf {
    if mac { me.with_file_name("solclient") } else { bin.join("solclient").join("solclient.exe") }
}

fn exe_in(cfg: &Cfg, mac: bool, me: &Path, bin: &Path) -> Option<PathBuf> {
    on(cfg).then(|| file_in(cfg, mac, me, bin)).flatten()
}

/// `experimental_client` (a path) overrides where the binary is; empty or `bundled` means the bundled one.
fn file_in(cfg: &Cfg, mac: bool, me: &Path, bin: &Path) -> Option<PathBuf> {
    let p = match cfg.get("experimental_client").and_then(Value::as_str).filter(|s| !s.is_empty() && *s != "bundled") {
        Some(v) => PathBuf::from(v),
        None => bundled(mac, me, bin),
    };
    p.is_file().then_some(p)
}

/// The name the host lists this client under. Not the plain host name: the host un-pairs an older device with the
/// same name, and Moonlight (another identity) is paired under the plain one.
pub fn pairing_name(host: &str) -> String {
    format!("{host}{}", crate::guests::SOLCLIENT_SUFFIX)
}

/// The toast when a Play goes back to Moonlight.
pub fn fallback_message(reason: &str) -> String {
    format!("Solinear's own client could not start ({}). Using Moonlight instead.", reason.trim().trim_end_matches('.'))
}

/// A stream that never showed a picture: it exited with an error, or is still not up after 45 s. `exit`: None while it
/// runs, else whether it succeeded. Exit 0 before a picture is the user closing the window.
pub fn gave_up(streamed: bool, exit: Option<bool>, waited: Duration) -> bool {
    !streamed && match exit {
        Some(ok) => !ok,
        None => waited > Duration::from_secs(45),
    }
}

/// What the pairing loop does with a pairing result.
#[derive(Debug, PartialEq)]
pub enum AfterPairing {
    Go,
    FallBack,
    Fail,
}

/// `own`: the try used solclient. A failure with solclient goes to Moonlight, except the host's final "different account".
pub fn after_pairing(own: bool, res: &Result<bool, String>) -> AfterPairing {
    match res {
        Ok(true) => AfterPairing::Go,
        Err(e) if e == moonlight::DIFFERENT_ACCOUNT => AfterPairing::Fail,
        _ if own => AfterPairing::FallBack,
        _ => AfterPairing::Fail,
    }
}

/// What the session watcher does on its turn.
#[derive(Debug, PartialEq)]
pub enum Watch {
    Wait,
    FallBack,
    /// the child has exited: the usual reconnect or end
    Exited,
}

pub fn watch(own: bool, streamed: bool, exit: Option<bool>, waited: Duration) -> Watch {
    if own && gave_up(streamed, exit, waited) {
        Watch::FallBack
    } else if exit.is_none() {
        Watch::Wait
    } else {
        Watch::Exited
    }
}

/// Which client a Play uses, decided once: (use solclient, the toast to show). The setting on but no binary: Moonlight.
pub fn choose(cfg: &Cfg) -> (bool, Option<String>) {
    let own = exe(cfg).is_some();
    (own, (on(cfg) && !own).then(|| fallback_message("it is not in this build")))
}

/// How long a client or a `quit` may take to end the host's session: the host needs ~11 s and the client waits 15 s for it.
/// This runs off the UI's path (a background thread, or the watcher's fallback).
pub const QUIT_LIMIT: Duration = Duration::from_secs(16);

/// Ends the host's session (a killed solclient leaves it running); waits QUIT_LIMIT at most, then kills it.
pub fn quit(exe: &Path, target: &str) {
    quit_within(exe, target, QUIT_LIMIT, &home());
}

fn quit_within(exe: &Path, target: &str, limit: Duration, home: &Path) {
    let Ok(c) = command_in(exe, &["quit".into(), target.into(), "--app".into(), APP.into()], home).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return };
    reap(c, limit);
}

/// Waits `limit` at most for the child to exit on its own, then kills it.
pub fn reap(mut c: Child, limit: Duration) {
    let end = Instant::now() + limit;
    while Instant::now() < end && matches!(c.try_wait(), Ok(None)) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = c.kill();
    let _ = c.wait();
}

/// Sessions still being ended in the background (a `quit`, or a client waiting for the host's confirmation). Any Play
/// waits for all of them: the helper has one forwarder for every host, so a Play to another host would re-point it
/// under the quit.
#[derive(Default)]
pub struct Ending {
    count: Mutex<u32>,
    changed: Condvar,
}

/// One session being ended; it counts as done when this is dropped, also while unwinding from a panic.
pub struct EndGuard(Arc<Ending>);

impl Ending {
    pub fn begin(self: &Arc<Self>) -> EndGuard {
        *self.count.lock().unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        EndGuard(self.clone())
    }

    pub fn pending(&self) -> bool {
        *self.count.lock().unwrap_or_else(std::sync::PoisonError::into_inner) > 0
    }

    /// Until nothing is ending, `limit` at most (a stuck thread must not block Play for ever).
    pub fn wait(&self, limit: Duration) {
        let end = Instant::now() + limit;
        let mut n = self.count.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while *n > 0 {
            let Some(left) = end.checked_duration_since(Instant::now()) else { return };
            n = self.changed.wait_timeout(n, left).unwrap_or_else(std::sync::PoisonError::into_inner).0;
        }
    }
}

impl Drop for EndGuard {
    fn drop(&mut self) {
        *self.0.count.lock().unwrap_or_else(std::sync::PoisonError::into_inner) -= 1;
        self.0.changed.notify_all();
    }
}

/// Its identity and the hosts' pinned certificates live here.
fn home() -> PathBuf {
    store::data_dir().join("solclient")
}

pub fn command(exe: &Path, args: &[String]) -> Command {
    command_in(exe, args, &home())
}

fn command_in(exe: &Path, args: &[String], home: &Path) -> Command {
    let _ = std::fs::create_dir_all(home);
    let mut c = Command::new(exe);
    c.args(args).env("SOLCLIENT_HOME", home).stdin(Stdio::null());
    store::quiet(&mut c);
    c
}

/// The app Play starts and `quit` is limited to: the host cancels only while it still runs this one.
const APP: &str = "Desktop";

/// `play` arguments. 1184 always: the tailnet's MTU, as in moonlight::only_given_addresses.
pub fn play_args(target: &str, o: &Opts, kbps: u32, cfg: &Cfg) -> Vec<String> {
    let on = |k: &str| cfg.get(k).and_then(Value::as_bool) == Some(true);
    let mut a: Vec<String> = ["play", target, APP, "--size", &format!("{}x{}", o.size.0, o.size.1), "--fps", &o.fps.to_string(),
        "--bitrate", &kbps.clamp(1000, 150_000).to_string(), "--packet-size", "1184",
        "--reconnect"].map(Into::into).into(); // measured never slower on short cuts, and the only way through a 10 s one
    if o.display_mode != "windowed" {
        a.push("--fullscreen".into());
    }
    match cfg.get("adv_codec").and_then(Value::as_str) {
        Some("H.264") => a.extend(["--codec".into(), "h264".into()]),
        Some("HEVC") => a.extend(["--codec".into(), "hevc".into()]),
        _ => {}
    }
    if on("adv_vsync") {
        a.push("--vsync".into());
    }
    if cfg.get("experimental_client_input").and_then(Value::as_bool) != Some(false) {
        a.push("--send-input".into()); // false (a hidden debug key) = a view-only check
    }
    // hidden lab hook, e.g. ["--mute", "--volume", "0", "--monitor", "secondary"] for muted test runs
    if let Some(extra) = cfg.get("experimental_client_args").and_then(Value::as_array) {
        a.extend(extra.iter().filter_map(Value::as_str).map(String::from));
    }
    a
}

pub fn stream(exe: &Path, target: &str, o: &Opts, kbps: u32, cfg: &Cfg, on_line: OnLine) -> std::io::Result<(Child, Option<Ctl>)> {
    spawn(exe, &play_args(target, o, kbps, cfg), &home(), on_line)
}

/// What solclient's stderr line means to the app: the picture is up ("connected" then "streaming", as Moonlight's
/// patched build says), or it failed (commands.rs toasts the error and retries).
fn app_lines(line: &str) -> Vec<String> {
    if line.starts_with("first frame after ") {
        vec!["connected".into(), "streaming".into()]
    } else if line == "session started" {
        vec!["launched".into()] // the host runs our session: a client we kill needs a quit
    } else if line == "stream ended" {
        vec!["ended".into()] // the window is closed and the stream stopped; the client is still finishing the host's quit
    } else if let Some(e) = line.strip_prefix("solclient: ") {
        vec![format!("error {}", e.trim())]
    } else {
        vec![]
    }
}

/// Always `Some(Ctl)`: with None, commands.rs would press Moonlight's hotkeys into the window. That Ctl has no pipe.
fn spawn(exe: &Path, args: &[String], home: &Path, on_line: OnLine) -> std::io::Result<(Child, Option<Ctl>)> {
    let mut child = command_in(exe, args, home).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let err = child.stderr.take().expect("piped");
    let connected = Arc::new((Mutex::new(false), Condvar::new()));
    let up = connected.clone();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
            let out = app_lines(&line);
            if out.iter().any(|l| l == "connected") {
                *up.0.lock().unwrap() = true;
                up.1.notify_all();
            }
            out.iter().for_each(|l| on_line(l));
        }
    });
    Ok((child, Some(Ctl { stdin: None, connected })))
}

/// The 4 digits of solclient's `PIN dddd: enter it on the host ...` line.
fn pin_of(line: &str) -> Option<String> {
    let rest = line.strip_prefix("PIN ")?;
    (rest.bytes().take_while(u8::is_ascii_digit).count() == 4).then(|| rest[..4].to_string())
}

/// moonlight::pair's flow with solclient: it chooses the PIN and prints it, we enter it on the host's agent.
pub fn pair(net: &dyn Net, ip: &str, addr: &str, exe: &Path) -> Result<bool, String> {
    pair_in(net, ip, &moonlight::addr(addr), exe, &home())
}

fn pair_in(net: &dyn Net, ip: &str, target: &str, exe: &Path, home: &Path) -> Result<bool, String> {
    let args = ["pair".to_string(), target.to_string()];
    let mut child = command_in(exe, &args, home).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    let out = child.stdout.take().expect("piped");
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(pin) = pin_of(&line) {
                let _ = tx.send(pin);
            }
        }
    });
    let said: Arc<Mutex<Option<String>>> = Arc::default();
    let err = child.stderr.take().expect("piped");
    let s = said.clone();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
            if let Some(e) = line.strip_prefix("solclient: ") {
                *s.lock().unwrap() = Some(e.trim().to_string());
            }
        }
    });
    let mut ok = false;
    let mut res = Ok(());
    let pin = rx.recv_timeout(Duration::from_secs(15)).ok();
    let read_pin = pin.is_some();
    if let Some(pin) = pin {
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end && matches!(child.try_wait(), Ok(None)) && !ok {
            std::thread::sleep(Duration::from_millis(500));
            match moonlight::agent_post(net, ip, "/pair", json!({"pin": pin, "name": pairing_name(&moonlight::hostname())})) {
                Ok((200, v)) => ok = v["status"] == true,
                Ok((403, _)) => {
                    res = Err(moonlight::DIFFERENT_ACCOUNT.to_string());
                    break;
                }
                _ => {}
            }
        }
    }
    let mut exit = None;
    if ok {
        let end = Instant::now() + Duration::from_secs(15); // success quits by itself
        while Instant::now() < end {
            match child.try_wait() {
                Ok(None) => std::thread::sleep(Duration::from_millis(200)),
                Ok(s) => {
                    exit = s;
                    break;
                }
                Err(_) => break,
            }
        }
    } else if read_pin {
        // don't leave a request that blocks the next try for 5 min; not without a PIN: /cancel restarts a Windows host's server
        let _ = moonlight::agent_post(net, ip, "/cancel", json!({}));
    }
    let _ = child.kill();
    let _ = child.wait();
    res?;
    if exit.is_some_and(|s| s.success()) {
        return Ok(true);
    }
    std::thread::sleep(Duration::from_millis(100)); // let the reader catch its last line
    let said = said.lock().unwrap().take();
    match said {
        Some(e) => Err(format!("Couldn't pair with that PC: {e}")),
        None if !ok => Err("Couldn't pair: the PC never accepted the PIN. Is Solinear open on it?".into()),
        None => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(mode: &str) -> Opts {
        Opts { quality: "auto".into(), display_mode: mode.into(), reverse_scroll: false, hdr: false, size: (1920, 1080), fps: 60, alt_tab_vk: None }
    }

    fn cfg(j: &str) -> Cfg {
        serde_json::from_str(j).unwrap()
    }

    #[test]
    fn play_arguments() {
        let a = play_args("[::1]:57989", &opts("borderless"), 20000, &Cfg::new());
        assert_eq!(a, ["play", "[::1]:57989", "Desktop", "--size", "1920x1080", "--fps", "60", "--bitrate", "20000", "--packet-size", "1184", "--reconnect", "--fullscreen", "--send-input"]);
        assert!(!play_args("1.2.3.4:57989", &opts("windowed"), 20000, &Cfg::new()).contains(&"--fullscreen".to_string()));
        assert!(play_args("x", &opts("fullscreen"), 20000, &Cfg::new()).contains(&"--fullscreen".to_string()));
    }

    #[test]
    fn play_options_from_settings() {
        let has = |c: &Cfg, f: &str| play_args("x", &opts("windowed"), 20000, c).iter().any(|a| a == f);
        let v = |c: &Cfg| play_args("x", &opts("windowed"), 20000, c);
        assert_eq!(&v(&cfg(r#"{"adv_codec":"H.264"}"#))[12..], ["--codec", "h264", "--send-input"]);
        assert_eq!(&v(&cfg(r#"{"adv_codec":"HEVC"}"#))[12..], ["--codec", "hevc", "--send-input"]);
        assert_eq!(v(&cfg(r#"{"adv_codec":"AV1"}"#)).len(), 13); // no codec flag
        assert!(has(&cfg(r#"{"adv_vsync":true}"#), "--vsync"));
        assert!(!has(&cfg(r#"{"adv_vsync":false}"#), "--vsync"));
    }

    #[test]
    fn input_is_on_unless_the_debug_key_says_false() {
        let has = |c: &Cfg| play_args("x", &opts("windowed"), 20000, c).iter().any(|a| a == "--send-input");
        assert!(has(&Cfg::new()));
        assert!(has(&cfg(r#"{"experimental_client_input":true}"#)));
        assert!(!has(&cfg(r#"{"experimental_client_input":false}"#)));
    }

    #[test]
    fn lab_args_are_appended_last() {
        let a = play_args("x", &opts("windowed"), 20000, &cfg(r#"{"experimental_client_args":["--mute","--volume","0",7]}"#));
        assert_eq!(&a[a.len() - 4..], ["--send-input", "--mute", "--volume", "0"]);
    }

    #[test]
    fn the_setting_is_off_by_default() {
        assert!(!on(&Cfg::new()));
        assert!(!on(&cfg(r#"{"experimental_solclient":"yes"}"#)));
        assert!(!on(&cfg(r#"{"experimental_client":"/x/solclient"}"#))); // the path key alone does not turn it on
        assert!(on(&cfg(r#"{"experimental_solclient":true}"#)));
    }

    #[test]
    fn pairing_name_is_not_the_plain_host_name() {
        assert_eq!(pairing_name("Example-PC"), "Example-PC solclient");
    }

    #[test]
    fn fallback_message_says_why() {
        assert_eq!(fallback_message("Couldn't pair with that PC: no."), "Solinear's own client could not start (Couldn't pair with that PC: no). Using Moonlight instead.");
    }

    #[test]
    fn giving_up_before_a_picture() {
        let s = Duration::from_secs;
        assert!(!gave_up(false, None, s(10))); // still starting
        assert!(gave_up(false, None, s(46))); // no picture in 45 s
        assert!(gave_up(false, Some(false), s(1))); // failed before a picture
        assert!(!gave_up(false, Some(true), s(1))); // the user closed the window
        assert!(!gave_up(true, Some(false), s(100))); // had a picture: the reconnect path
        assert!(!gave_up(true, None, s(100)));
    }

    #[test]
    fn pairing_outcomes() {
        let (ok, no, err) = (Ok(true), Ok(false), Err("Couldn't pair with that PC: x".to_string()));
        assert_eq!(after_pairing(true, &ok), AfterPairing::Go);
        assert_eq!(after_pairing(false, &ok), AfterPairing::Go);
        assert_eq!(after_pairing(true, &no), AfterPairing::FallBack);
        assert_eq!(after_pairing(true, &err), AfterPairing::FallBack);
        assert_eq!(after_pairing(false, &no), AfterPairing::Fail);
        assert_eq!(after_pairing(false, &err), AfterPairing::Fail);
        let other = Err(moonlight::DIFFERENT_ACCOUNT.to_string());
        assert_eq!(after_pairing(true, &other), AfterPairing::Fail); // a 403 is final
    }

    #[test]
    fn watcher_decisions() {
        let s = Duration::from_secs;
        assert_eq!(watch(true, false, None, s(5)), Watch::Wait);
        assert_eq!(watch(true, false, None, s(46)), Watch::FallBack);
        assert_eq!(watch(true, false, Some(false), s(2)), Watch::FallBack);
        assert_eq!(watch(true, false, Some(true), s(2)), Watch::Exited); // the user closed the window
        assert_eq!(watch(true, true, Some(false), s(99)), Watch::Exited); // had a picture: reconnect path
        assert_eq!(watch(true, true, None, s(99)), Watch::Wait);
        assert_eq!(watch(false, false, None, s(99)), Watch::Wait); // Moonlight: never
        assert_eq!(watch(false, false, Some(false), s(2)), Watch::Exited);
    }

    #[test]
    fn choose_uses_solclient_only_with_the_switch_on_and_the_binary_there() {
        let d = tmp("choose");
        let file = d.join("s.exe");
        std::fs::write(&file, "").unwrap();
        let with = |on_: bool, path: &Path| {
            let mut c = if on_ { cfg(r#"{"experimental_solclient":true}"#) } else { Cfg::new() };
            c.insert("experimental_client".into(), path.to_str().unwrap().into());
            choose(&c)
        };
        assert_eq!(with(true, &file), (true, None));
        assert_eq!(with(false, &file), (false, None)); // switch off: Moonlight, no message
        let (own, note) = with(true, &d.join("missing.exe"));
        assert!(!own);
        assert_eq!(note.as_deref(), Some("Solinear's own client could not start (it is not in this build). Using Moonlight instead."));
    }

    /// The flags play_args can emit are the ones client/tests/play_options.rs runs through the real parser on this OS.
    #[test]
    fn every_play_flag_is_one_the_client_test_accepts() {
        let theirs = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("client").join("tests").join("play_options.rs")).unwrap();
        let all = cfg(r#"{"adv_codec":"HEVC","adv_vsync":true}"#);
        let args = play_args("[::1]:57989", &opts("fullscreen"), 20000, &all);
        let flags: Vec<&String> = args.iter().filter(|a| a.starts_with("--")).collect();
        assert!(flags.len() >= 7, "{args:?}");
        for f in flags {
            assert!(theirs.contains(&format!("\"{f}\"")), "{f} is not in client/tests/play_options.rs: add it there or stop sending it");
        }
        for v in ["h264", "hevc"] {
            assert!(theirs.contains(&format!("\"{v}\"")), "{v}");
        }
    }

    fn read(rel: &str) -> String {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join(rel)).unwrap().replace('\r', "")
    }

    #[test]
    fn a_lab_branch_can_never_publish_or_update() {
        let y = read(".github/workflows/mac.yml");
        // the `if:` line of a step, found by the step's name
        let cond = |step: &str| {
            let at = y.find(&format!("- name: {step}")).unwrap_or_else(|| panic!("no step {step}"));
            let l = y[at..].lines().skip(1).take(3).find(|l| l.trim_start().starts_with("if:")).unwrap_or_else(|| panic!("{step} needs an if"));
            l.split(" # ").next().unwrap().trim().to_string()
        };
        assert_eq!(cond("Publish for the app's updater"), "if: github.event_name == 'push' && !startsWith(github.ref, 'refs/heads/lab/')");
        assert_eq!(cond("Sign the update file"), r#"if: "!startsWith(github.ref, 'refs/heads/lab/')""#);
        // a lab build carries no build number, so it never updates itself
        let line = r#"if [[ "$GITHUB_REF" == refs/heads/lab/* ]]; then echo "SOLINEAR_BUILD=" >> "$GITHUB_ENV"; else echo "SOLINEAR_BUILD=$GITHUB_RUN_NUMBER" >> "$GITHUB_ENV"; fi"#;
        assert_eq!(y.lines().filter(|l| l.trim() == line).count(), 1, "the one line that empties SOLINEAR_BUILD on lab refs");
    }

    #[test]
    fn the_windows_stage_script_takes_solclient_only_from_its_variable() {
        let s = read("app/stage-windows.ps1");
        let lines: Vec<&str> = s.lines().filter(|l| !l.trim_start().starts_with('#') && l.to_lowercase().contains("solclient")).collect();
        assert_eq!(lines, [
            r#". "$PSScriptRoot\stage-solclient.ps1""#,
            "Add-Solclient $env:SOLINEAR_STAGE_SOLCLIENT $stage",
            r#"if ($env:SOLINEAR_STAGE_SOLCLIENT) { "staged solclient from $env:SOLINEAR_STAGE_SOLCLIENT" }"#,
        ]);
        let f = read("app/stage-solclient.ps1");
        assert_eq!(f.matches("solclient.exe").count(), 1, "one place stages the binary"); // Add-Solclient
        assert!(f.contains("if (-not $src) { return }"), "unset variable: nothing staged");
    }

    #[test]
    fn bitrate_is_clamped() {
        let b = |k| play_args("x", &opts("windowed"), k, &Cfg::new())[8].clone();
        assert_eq!((b(500).as_str(), b(20000).as_str(), b(900_000).as_str()), ("1000", "20000", "150000"));
    }

    #[test]
    fn only_the_host_still_ending_makes_a_play_wait() {
        let e = Arc::new(Ending::default());
        let (a, b) = (e.begin(), e.begin());
        assert!(e.pending());
        let e2 = e.clone();
        let waiter = std::thread::spawn(move || {
            let t = Instant::now();
            e2.wait(Duration::from_secs(10));
            t.elapsed()
        });
        std::thread::sleep(Duration::from_millis(200));
        drop(a);
        assert!(e.pending(), "one end is still running");
        drop(b);
        assert!(!e.pending());
        let waited = waiter.join().unwrap();
        assert!(waited >= Duration::from_millis(150) && waited < Duration::from_secs(5), "{waited:?}");
        let _stuck = e.begin();
        let t = Instant::now();
        e.wait(Duration::from_millis(100));
        assert!(t.elapsed() < Duration::from_secs(2), "a stuck end is waited for at most the limit");
    }

    #[test]
    fn a_panicking_job_still_ends() {
        let e = Arc::new(Ending::default());
        let g = e.begin();
        let r = std::thread::spawn(move || {
            let _g = g;
            panic!("the job failed");
        })
        .join();
        assert!(r.is_err() && !e.pending());
    }

    #[test]
    fn stderr_lines_become_app_lines() {
        assert_eq!(app_lines("first frame after 812 ms"), ["connected", "streaming"]);
        assert_eq!(app_lines("solclient: connection lost "), ["error connection lost"]);
        assert!(app_lines("decoder: h264, 1280x720").is_empty());
        assert!(app_lines("").is_empty());
        assert_eq!(app_lines("stream ended"), ["ended"]);
        assert_eq!(app_lines("session started"), ["launched"]);
        assert!(app_lines("stream ended badly").is_empty());
        assert!(app_lines("quit: no session").is_empty()); // only `solclient: ` lines are errors
    }

    #[test]
    fn pin_line() {
        assert_eq!(pin_of("PIN 0420: enter it on the host ...").as_deref(), Some("0420"));
        assert_eq!(pin_of("PIN 1234").as_deref(), Some("1234"));
        assert_eq!(pin_of("PIN 123: enter"), None);
        assert_eq!(pin_of("PIN 12345: enter"), None);
        assert_eq!(pin_of("PIN abcd: enter"), None);
        assert_eq!(pin_of("pairing with host"), None);
    }

    /// A fresh temp folder, removed when dropped (also when an assert fails).
    struct Tmp(PathBuf);

    impl std::ops::Deref for Tmp {
        type Target = PathBuf;
        fn deref(&self) -> &PathBuf {
            &self.0
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp(tag: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("solclient-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }

    #[test]
    fn exe_is_found_per_os() {
        let d = tmp("os");
        let (me, bin) = (d.join("Solinear.app").join("Contents").join("MacOS").join("solinear"), d.join("bin"));
        let (mac_exe, win_exe) = (me.with_file_name("solclient"), bin.join("solclient").join("solclient.exe"));
        let on_ = cfg(r#"{"experimental_solclient":true}"#);
        assert_eq!(bundled(true, &me, &bin), mac_exe);
        assert_eq!(bundled(false, &me, &bin), win_exe);
        // not staged: None, and the setting off: None even when staged
        assert_eq!(exe_in(&on_, true, &me, &bin), None);
        assert_eq!(exe_in(&on_, false, &me, &bin), None);
        std::fs::create_dir_all(mac_exe.parent().unwrap()).unwrap();
        std::fs::create_dir_all(win_exe.parent().unwrap()).unwrap();
        std::fs::write(&mac_exe, "").unwrap();
        std::fs::write(&win_exe, "").unwrap();
        assert_eq!(exe_in(&on_, true, &me, &bin), Some(mac_exe.clone()));
        assert_eq!(exe_in(&on_, false, &me, &bin), Some(win_exe.clone()));
        assert_eq!(exe_in(&Cfg::new(), true, &me, &bin), None);
        assert_eq!(exe_in(&cfg(r#"{"experimental_solclient":false}"#), false, &me, &bin), None);
        assert_eq!(file_in(&Cfg::new(), false, &me, &bin), Some(win_exe)); // `found` ignores the setting
    }

    #[test]
    fn the_path_key_only_moves_the_binary() {
        let d = tmp("path");
        let (me, bin, own) = (d.join("solinear"), d.join("bin"), d.join("mine.exe"));
        std::fs::write(&own, "").unwrap();
        let mut c = cfg(r#"{"experimental_solclient":true}"#);
        c.insert("experimental_client".into(), own.to_str().unwrap().into());
        assert_eq!(exe_in(&c, true, &me, &bin), Some(own.clone())); // a plain path ignores the bundled place
        for v in ["", "bundled"] {
            c.insert("experimental_client".into(), v.into());
            assert_eq!(exe_in(&c, true, &me, &bin), None, "{v:?} means the bundled one, which is missing");
        }
        for v in [r#"7"#, r#""Z:/nope/solclient.exe""#] {
            c.insert("experimental_client".into(), serde_json::from_str(v).unwrap());
            assert_eq!(exe_in(&c, false, &me, &bin), None);
        }
    }

    /// Runs `body` in Windows PowerShell 5.1 with app/stage-solclient.ps1 loaded; (exit code, stdout + stderr).
    #[cfg(windows)]
    fn q(p: &Path) -> String {
        format!("'{}'", p.display().to_string().replace('\'', "''"))
    }

    #[cfg(windows)]
    fn ps(body: &str) -> (i32, String) {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("stage-solclient.ps1");
        // the raw message on stderr: 5.1 would format (and wrap) a bare throw
        let cmd = format!("$ErrorActionPreference='Stop'; try {{ . {}; {body} }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}", q(&script));
        let o = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &cmd]).output().unwrap();
        (o.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }

    #[cfg(windows)]
    #[test]
    fn staging_script_steps() {
        let t = std::env::temp_dir().join(format!("solclient-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("stage").join("bin")).unwrap();
        let (stage, real, folder) = (t.join("stage"), t.join("solclient.exe"), t.join("stage").join("bin").join("solclient"));
        std::fs::write(&real, "x").unwrap();
        let add = |src: &str| ps(&format!("Add-Solclient {src} {}", q(&stage)));
        assert_eq!(add("$null").0, 0); // variable unset
        assert!(!folder.exists());
        let (code, out) = add(&q(&t.join("missing.exe")));
        assert!(code != 0 && out.contains("SOLINEAR_STAGE_SOLCLIENT is not a file"), "{out}");
        assert!(!folder.exists());
        assert_eq!(add(&q(&real)).0, 0);
        let files: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(files, ["solclient.exe"]);
        let _ = std::fs::remove_dir_all(&t);

        // the release guard: set without the switch is refused (with both fixes named), with the switch or unset it passes
        let (code, out) = ps("$env:SOLINEAR_STAGE_SOLCLIENT='x'; Assert-SolclientReleaseOk $false");
        assert!(code != 0 && out.contains("Remove-Item Env:SOLINEAR_STAGE_SOLCLIENT") && out.contains("-WithExperimentalClient"), "{out}");
        assert_eq!(ps("$env:SOLINEAR_STAGE_SOLCLIENT='x'; Assert-SolclientReleaseOk $true").0, 0);
        assert_eq!(ps("Remove-Item Env:SOLINEAR_STAGE_SOLCLIENT -ErrorAction SilentlyContinue; Assert-SolclientReleaseOk $false").0, 0);
    }

    /// A stand-in for solclient: a batch file (Windows). No host, window or sound.
    #[cfg(windows)]
    fn stub(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, format!("@echo off\r\n{}\r\n", body.replace('\n', "\r\n"))).unwrap();
        p
    }

    /// A host's agent that answers /pair as told and notes every call.
    #[cfg(windows)]
    struct FakeHost {
        pair: (u16, Value),
        calls: Mutex<Vec<(String, Value)>>,
    }

    #[cfg(windows)]
    impl crate::agent::Whois for FakeHost {
        fn whois(&self, _ip: &str) -> Option<String> {
            None
        }
    }

    #[cfg(windows)]
    impl Net for FakeHost {
        fn status(&self) -> Result<crate::net::Status, String> { Err("fake".into()) }
        fn peers(&self) -> Result<Vec<crate::net::Peer>, String> { Err("fake".into()) }
        fn ping(&self, _ip: &str) -> Result<(bool, Option<f64>), String> { Err("fake".into()) }
        fn login_url(&self) -> Result<String, String> { Err("fake".into()) }
        fn logout(&self) -> Result<(), String> { Err("fake".into()) }
        fn agent_bind(&self, _my_ip: &str) -> String { String::new() }
        fn host(&self, _enabled: bool, _owner: &str, _agent: &str, _secret: &str) -> Result<(), String> { Ok(()) }
        fn connect(&self, _ip: &str) -> Result<String, String> { Err("fake".into()) }
        fn agent(&self, _method: &str, _ip: &str, path: &str, body: Option<Value>, _timeout: Duration) -> Result<(u16, Value), String> {
            self.calls.lock().unwrap().push((path.to_string(), body.unwrap_or_default()));
            Ok(if path == "/pair" { self.pair.clone() } else { (200, json!({})) })
        }
    }

    /// Runs pair_in against a stub; (result, the agent's calls).
    #[cfg(windows)]
    fn pair_with(tag: &str, script: &str, answer: (u16, Value)) -> (Result<bool, String>, Vec<(String, Value)>) {
        let d = tmp(tag);
        let exe = stub(&d, "solclient.cmd", script);
        let host = FakeHost { pair: answer, calls: Mutex::default() };
        let res = pair_in(&host, "100.1.1.1", "[::1]:57989", &exe, &d.join("home"));
        let calls = host.calls.lock().unwrap().clone();
        (res, calls)
    }

    #[cfg(windows)]
    #[test]
    fn a_refused_pairing_goes_to_moonlight() {
        let (res, calls) = pair_with("refused", "echo PIN 0420: enter it on the host\necho solclient: the host refused 1>&2\nexit /b 1", (200, json!({"status": false})));
        let e = res.clone().unwrap_err();
        assert!(e.starts_with("Couldn't pair with that PC: the host refused"), "{e}");
        assert_eq!(calls.iter().filter(|c| c.0 == "/cancel").count(), 1, "a PIN was shown: the host's request is cancelled once");
        assert_eq!(after_pairing(true, &res), AfterPairing::FallBack);
    }

    #[cfg(windows)]
    #[test]
    fn a_different_account_answer_is_final_and_the_name_is_solclients() {
        let (res, calls) = pair_with("403", "echo PIN 0420: enter it on the host\n:w\ngoto w", (403, json!({})));
        assert_eq!(res, Err(moonlight::DIFFERENT_ACCOUNT.to_string()));
        assert_eq!(after_pairing(true, &res), AfterPairing::Fail); // shown to the user, Moonlight is not tried
        let pair = calls.iter().find(|c| c.0 == "/pair").expect("the PIN was posted");
        assert_eq!(pair.1["pin"], "0420");
        assert_eq!(pair.1["name"], pairing_name(&moonlight::hostname()).as_str());
    }

    #[cfg(windows)]
    #[test]
    fn no_pin_means_no_cancel() {
        let (res, calls) = pair_with("nopin", "echo solclient: cannot reach the host 1>&2\nexit /b 1", (200, json!({"status": false})));
        assert!(res.is_err() && after_pairing(true, &res) == AfterPairing::FallBack);
        assert!(calls.iter().all(|c| c.0 != "/cancel"), "/cancel restarts a Windows host's server: {calls:?}");
    }

    #[cfg(windows)]
    #[test]
    fn quit_runs_with_the_target_and_is_bounded() {
        let d = tmp("quit");
        let out = d.join("args.txt");
        let exe = stub(&d, "solclient.cmd", &format!("echo %* > \"{}\"\n:w\ngoto w", out.display()));
        let t0 = Instant::now();
        quit_within(&exe, "[::1]:57989", Duration::from_secs(1), &d.join("home"));
        assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed()); // the stub never ends by itself
        assert_eq!(std::fs::read_to_string(&out).unwrap().replace('"', "").trim(), "quit [::1]:57989 --app Desktop"); // a batch file gets its argument quoted
    }

    /// Needs a lab host (see the env vars) and two monitors; run by hand: `cargo test live_against_lab_host -- --ignored`.
    /// The stream opens muted (volume 0) on the secondary monitor and no input is sent: `silent` makes every live spawn muted AND view-only.
    /// A bare Apollo gives a second paired client no launch permission (on a real host Solinear's agent grants it after
    /// /pair), so the test does the agent's part itself as VIEW-ONLY (perm 0x07000000: view, list, launch; no input bits),
    /// and unpairs its own client (that uuid only) at the end, also on failure.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn live_against_lab_host() {
        use crate::agent::Whois;
        use crate::net::{Peer, Status};
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS, SM_CXSCREEN, SM_CYSCREEN};

        struct Lab { web: String, auth: String }
        impl Lab {
            /// The lab host's web API with a fresh login cookie: GET without a body, POST with one.
            fn req(&self, api: &str, body: Option<Value>) -> Result<Value, String> {
                let jar = std::env::temp_dir().join("solinear-lab-jar");
                let (user, pass) = self.auth.split_once(':').ok_or("user:pass")?;
                let curl = |args: Vec<String>| {
                    let out = Command::new("curl.exe").args(["-sk", "-m", "20"]).args(args).output().map_err(|e| e.to_string())?;
                    Ok::<Value, String>(serde_json::from_slice(&out.stdout).unwrap_or(Value::Null))
                };
                let s = |x: &str| x.to_string();
                let jar = jar.to_string_lossy().to_string();
                curl(vec![s("-c"), jar.clone(), s("-H"), s("Content-Type: application/json"), s("-d"),
                          json!({"username": user, "password": pass}).to_string(), format!("{}/api/login", self.web)])?;
                let mut a = vec![s("-b"), jar, s("-H"), s("Content-Type: application/json")];
                if let Some(b) = body {
                    a.extend([s("-d"), b.to_string()]);
                }
                a.push(format!("{}{api}", self.web));
                curl(a)
            }
        }
        impl Whois for Lab {
            fn whois(&self, _ip: &str) -> Option<String> {
                None
            }
        }
        impl Net for Lab {
            fn status(&self) -> Result<Status, String> { Err("lab".into()) }
            fn peers(&self) -> Result<Vec<Peer>, String> { Err("lab".into()) }
            fn ping(&self, _ip: &str) -> Result<(bool, Option<f64>), String> { Err("lab".into()) }
            fn login_url(&self) -> Result<String, String> { Err("lab".into()) }
            fn logout(&self) -> Result<(), String> { Err("lab".into()) }
            fn agent_bind(&self, _my_ip: &str) -> String { String::new() }
            fn host(&self, _enabled: bool, _owner: &str, _agent: &str, _secret: &str) -> Result<(), String> { Ok(()) }
            fn connect(&self, _ip: &str) -> Result<String, String> { Err("lab".into()) }
            /// /pair goes to the lab host's own web API through curl.exe (it wants a login cookie, not basic auth, and a
            /// self-signed certificate is fine with -k); /cancel is a no-op.
            fn agent(&self, _method: &str, _ip: &str, path: &str, body: Option<Value>, _timeout: Duration) -> Result<(u16, Value), String> {
                if path != "/pair" {
                    return Ok((200, json!({})));
                }
                let jar = std::env::temp_dir().join("solinear-lab-jar");
                let curl = |flag: &str, api: &str, json: String| {
                    let out = Command::new("curl.exe").args(["-sk", "-m", "20", flag]).arg(&jar)
                        .args(["-H", "Content-Type: application/json", "-d", &json, &format!("{}{api}", self.web)]).output().map_err(|e| e.to_string())?;
                    Ok::<Value, String>(serde_json::from_slice(&out.stdout).unwrap_or(Value::Null))
                };
                let (user, pass) = self.auth.split_once(':').ok_or("user:pass")?;
                curl("-c", "/api/login", json!({"username": user, "password": pass}).to_string())?;
                Ok((200, curl("-b", "/api/pin", body.unwrap_or_default().to_string())?))
            }
        }

        let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
        let (exe, target, home) = (PathBuf::from(env("SOLINEAR_TEST_SOLCLIENT")), env("SOLINEAR_TEST_TARGET"), PathBuf::from(env("SOLINEAR_TEST_HOME")));
        let (px, py) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        assert!(unsafe { GetSystemMetrics(SM_CMONITORS) } >= 2, "needs 2 monitors: the stream must open on the secondary");
        let paired = || command_in(&exe, &["apps".into(), target.clone()], &home).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap().success();
        assert!(!paired(), "SOLINEAR_TEST_HOME must be a fresh folder");
        let net = Lab { web: env("SOLINEAR_TEST_WEB"), auth: env("SOLINEAR_TEST_WEB_AUTH") };
        assert_eq!(pair_in(&net, "lab", &target, &exe, &home), Ok(true));
        assert!(paired());

        let name = pairing_name(&moonlight::hostname());
        let mut uuid = None;
        let granted = (|| -> Result<(), String> {
            let list = net.req("/api/clients/list", None)?;
            let c = list["named_certs"].as_array().and_then(|a| a.iter().find(|c| c["name"] == name.as_str()))
                .ok_or(format!("the lab host does not list a client named {name:?}: {list}"))?;
            uuid = c["uuid"].as_str().map(String::from);
            if let Some(body) = crate::apollo::perm_body(c, 0x0700_0000) {
                let r = net.req("/api/clients/update", Some(body))?;
                if r.is_null() || r["status"] == false {
                    return Err(format!("the lab host refused the permission update: {r}"));
                }
            }
            Ok(())
        })();
        let unpair = || {
            if let Some(u) = &uuid {
                let _ = net.req("/api/clients/unpair", Some(json!({"uuid": u}))); // this client only, never every client
            }
        };
        if let Err(e) = granted {
            unpair();
            panic!("{e}");
        }

        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        let l = lines.clone();
        fn silent(mut a: Vec<String>) -> Vec<String> {
            a.retain(|x| x != "--send-input"); // the lab host is this PC
            a.extend(["--mute", "--volume", "0"].map(String::from));
            a
        }
        let mut args = play_args(&target, &Opts { size: (1280, 720), fps: 60, ..opts("windowed") }, 10000, &Cfg::new());
        args.extend(["--monitor", "secondary", "--seconds", "12"].map(String::from));
        let (mut child, ctl) = spawn(&exe, &silent(args), &home, Arc::new(move |s: &str| l.lock().unwrap().push(s.to_string()))).unwrap();
        let wait_for = |what: &mut dyn FnMut() -> bool| {
            let end = Instant::now() + Duration::from_secs(30);
            while Instant::now() < end && !what() {
                std::thread::sleep(Duration::from_millis(200));
            }
            what()
        };
        let has = |s: &str| lines.lock().unwrap().iter().any(|l| l == s);
        let t0 = Instant::now();
        let result = (|| -> Result<(), String> {
            if !moonlight::wait_connected(&ctl.unwrap().connected(), Duration::from_secs(30)) || !wait_for(&mut || has("streaming")) {
                return Err(format!("no picture: {:?}", lines.lock().unwrap()));
            }
            eprintln!("connected after {:?}", t0.elapsed());
            let mut rect = None;
            wait_for(&mut || { rect = moonlight::window_rect(child.id()); rect.is_some() });
            let [x, y, w, h] = rect.ok_or("no stream window")?;
            eprintln!("window {x},{y} {w}x{h}; primary 0,0 {px}x{py}");
            let on_primary = x < px as f64 && x + w > 0.0 && y < py as f64 && y + h > 0.0;
            if on_primary {
                return Err(format!("window {x},{y} {w}x{h} touches the primary monitor {px}x{py}"));
            }
            let mut code = None;
            wait_for(&mut || { code = child.try_wait().unwrap(); code.is_some() });
            eprintln!("exit {code:?} after {:?}; lines {:?}", t0.elapsed(), lines.lock().unwrap());
            if code.map(|c| c.success()) != Some(true) {
                return Err(format!("exit {code:?}"));
            }
            if lines.lock().unwrap().iter().any(|l| l.starts_with("error ")) {
                return Err(format!("error line: {:?}", lines.lock().unwrap()));
            }
            Ok(())
        })();
        let _ = child.kill();
        let _ = child.wait();
        unpair();
        result.unwrap();
    }

    /// No host at the target: solclient must exit non-zero without a picture, and the app must give up on it.
    /// Run by hand: `cargo test live_no_host_gives_up -- --ignored`; SOLINEAR_TEST_SOLCLIENT names the binary. Muted, no input.
    #[test]
    #[ignore]
    fn live_no_host_gives_up() {
        fn silent(mut a: Vec<String>) -> Vec<String> {
            a.retain(|x| x != "--send-input");
            a.extend(["--mute", "--volume", "0"].map(String::from));
            a
        }
        let exe = PathBuf::from(std::env::var("SOLINEAR_TEST_SOLCLIENT").expect("set SOLINEAR_TEST_SOLCLIENT"));
        let home = std::env::temp_dir().join(format!("solclient-nohost-{}", std::process::id()));
        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        let l = lines.clone();
        let args = play_args("[::1]:9", &Opts { size: (1280, 720), fps: 60, ..opts("windowed") }, 10000, &Cfg::new());
        let t0 = Instant::now();
        let (mut child, _ctl) = spawn(&exe, &silent(args), &home, Arc::new(move |s: &str| l.lock().unwrap().push(s.to_string()))).unwrap();
        let mut code = None;
        while t0.elapsed() < Duration::from_secs(60) && code.is_none() {
            std::thread::sleep(Duration::from_millis(200));
            code = child.try_wait().unwrap();
        }
        let _ = child.kill();
        let _ = child.wait();
        std::thread::sleep(Duration::from_millis(200)); // the reader's last line
        let ok = code.map(|c| c.success());
        assert_eq!(ok, Some(false), "exit {code:?}");
        assert!(!lines.lock().unwrap().iter().any(|l| l == "connected"), "{:?}", lines.lock().unwrap());
        assert!(gave_up(false, ok, t0.elapsed()));
        let _ = std::fs::remove_dir_all(home);
    }
}
