//! The Tauri commands (see CONTRACT.md) and the app state they share. Everything network-dependent goes
//! through `net::Net`.
use crate::admin;
use crate::approve::{Approvals, Approver};
use crate::autostart;
use crate::clipboard;
use crate::files;
use crate::control;
use crate::agent::{self, Agent, Hooks};
use crate::apollo;
use crate::guests::{self, Guest, Perms};
use crate::moonlight::{self, Opts};
use crate::paircode::{self, Outcome};
use crate::net::{Net, Status};
use crate::screens::{self, Screen};
use crate::store::{self, Cfg, MAC};
use crate::quality;
use crate::solclient;
use serde_json::{json, Value};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::Emitter;

struct Session {
    id: u64,
    ip: String,
    /// Where Moonlight connects (the helper's local forwarder to `ip`).
    addr: String,
    name: String,
    os: String,
    screens: Vec<Screen>,
    current_screen: String,
    opts: Opts,
    child: Child,
    /// Patched Moonlight's control channel; None for the Mac's stock Moonlight.app.
    ctl: Option<moonlight::Ctl>,
    /// what a starting stream is doing (patched Moonlight's stage lines); None once video flows
    stage: Option<String>,
    /// gaming mode (captured mouse), as the patched Moonlight reports it
    gaming: bool,
    /// moonlight printed an `error` line: the stream is retried when it ends (moonlight::reconnect_delay)
    errored: bool,
    tries: u32,
    /// video flowed at least once
    streamed: bool,
    /// a PC shared into this account by someone else: no power actions, no screen switching
    shared: bool,
    /// the stream was stopped on purpose and is about to be started again: the watcher leaves it alone
    busy: bool,
    /// the watcher killed a still-running solclient and its host session is not yet ended: a Disconnect landing in
    /// that gap must send the quit (the child already looks exited)
    quit_pending: bool,
    /// solclient said "stream ended": its window is closed and the stream stopped, it only finishes the host's quit now
    ended: bool,
    /// solclient said "session started": the host runs our session, so a client we kill must be followed by a quit
    launched: bool,
    /// this connection uses solclient. Decided once per Play; a fallback to Moonlight clears it, for this session only
    own: bool,
}

/// Moonlight is paired, or pairs now (the watcher's fallback).
fn moonlight_pairing(net: &dyn Net, ip: &str, addr: &str) -> Result<bool, String> {
    if moonlight::is_paired(addr, false) { Ok(true) } else { moonlight::pair(net, ip, addr, false) }
}

/// solclient's own quit of the host's session (nothing when it is not set up).
fn quit_own(target: &str) {
    if let Some(e) = solclient::exe(&store::load()) {
        solclient::quit(&e, target);
    }
}

const DISCONNECT_FIRST: &str = "Disconnect first.";

/// The client choice (the Settings switch) must not flip under a stream, or while a Play is choosing it.
fn switch_blocked(session: bool, connecting: u64) -> bool {
    session || connecting > 0
}

fn moonlight_failed(reason: &str) -> String {
    format!("Couldn't start Moonlight either: {reason}")
}

/// One running Play in `App::connecting`.
struct Busy<'a>(&'a AtomicU64);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct App {
    cfg: Mutex<Cfg>,
    net: Arc<dyn Net>,
    server: Arc<apollo::Server>,
    agent: Mutex<Option<agent::Running>>,
    session: Mutex<Option<Session>>,
    /// The toolbar process, and the loopback endpoint (port, token) it talks to.
    overlay: Mutex<Option<Child>>,
    ctl: OnceLock<(u16, String)>,
    next_id: AtomicU64,
    /// bumped by Disconnect: a play() that started before it opens nothing
    cancels: AtomicU64,
    /// highest connect attempt the window cancelled: holds even if that Cancel runs before its play()
    cancelled_run: AtomicU64,
    pub handle: OnceLock<tauri::AppHandle>,
    /// The tray menu's switches (tray.rs), kept in step with the window.
    pub tray: OnceLock<crate::tray::Switches>,
    /// files other devices are sending here (files.rs)
    receiver: files::Receiver,
    /// who is streaming this host, and what its client asked for (presence.rs)
    pub presence: crate::presence::Presence,
    /// "Ask my phone first" (approve.rs); changed only by the commands below
    approvals: Arc<Approvals>,
    /// guests waiting to be let in, and who is admitted (guests.rs)
    gate: guests::Gate,
    /// wrong tries at this PC's pairing code (paircode.rs)
    pair_tries: Mutex<paircode::Tries>,
    /// the waker's last `state` answer and when it was asked (hosts() only reads it; a background thread refreshes it)
    waker_cache: Mutex<(Option<Instant>, std::collections::HashMap<String, (String, u64)>)>,
    waker_busy: AtomicBool,
    /// a thread is fetching own PCs' wallpapers (wallpaper.rs)
    wallpaper_busy: AtomicBool,
    /// the streaming server was started and net.host has not succeeded since: a retry must not start a second server
    server_started: AtomicBool,
    /// offline peers probed in vain: (failures in a row, when last) — hosts() asks them less and less often
    probes: Mutex<std::collections::HashMap<String, (u32, Instant)>>,
    /// held by Disconnect from the first kill to the last net.disconnect: a Play waits for it before it connects, so
    /// the end of the old stream (a solclient quit takes up to 5 s) never tears down the new one's forwarder
    ending: Mutex<()>,
    /// solclient: the hosts whose last session is still being ended in the background; only a Play to one of them waits
    ending_hosts: Arc<solclient::Ending>,
    /// Plays running right now: the client switch (set_experimental_client) is refused meanwhile
    connecting: AtomicU64,
}

/// Tailnet name prefix of a Solinear Waker (waker/), the ESP32 that sends Wake-on-LAN at home.
pub const WAKER: &str = "solinear-waker";

type R = Result<Value, String>;

fn err(e: impl ToString) -> String {
    e.to_string()
}

fn open_url(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    let _ = if MAC {
        Command::new("open").arg(url).spawn()
    } else {
        store::quiet(Command::new("rundll32").args(["url.dll,FileProtocolHandler", url])).spawn()
    };
}

/// The flag that opens a private window in this browser, from its exe path; None for a browser we don't know.
fn private_flag(exe: &str) -> Option<&'static str> {
    let e = exe.to_ascii_lowercase();
    let name = e.rsplit(['\\', '/']).next().unwrap_or("");
    if name.starts_with("msedge") { Some("--inprivate") }
    else if ["firefox", "zen", "librewolf", "waterfox", "floorp"].iter().any(|b| name.starts_with(b)) { Some("-private-window") }
    else if e.contains("opera") { Some("--private") }
    else if ["chrome", "brave", "vivaldi", "chromium", "thorium"].iter().any(|b| name.starts_with(b)) { Some("--incognito") }
    else { None }
}

/// Open a sign-in in a private window of the default browser, so a Tailscale account already signed in there
/// can't take over (switching to an account with no tailnet yet fails with Tailscale's "Error 400").
/// Falls back to a normal window.
fn open_private(url: &str) {
    #[cfg(windows)]
    {
        let reg = |key: &str, val: &[&str]| -> Option<String> {
            let out = store::quiet(Command::new("reg").arg("query").arg(key).args(val)).output().ok()?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.lines().find_map(|l| l.split_once("REG_SZ").map(|(_, v)| v.trim().to_string()))
        };
        let prog = reg(r"HKCU\Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice", &["/v", "ProgId"]);
        let cmd = prog.and_then(|p| reg(&format!(r"HKCR\{p}\shell\open\command"), &["/ve"]));
        let exe = cmd.and_then(|c| c.strip_prefix('"').and_then(|c| c.split('"').next()).map(String::from));
        if url.starts_with("https://") {
            if let Some((exe, flag)) = exe.as_deref().and_then(|e| private_flag(e).map(|f| (e, f))) {
                if store::quiet(Command::new(exe).args([flag, url])).spawn().is_ok() {
                    return;
                }
            }
        }
    }
    open_url(url); // shortcut: the Mac opens a normal window; add per-browser `open -na` if Mac users hit this
}

/// A link the phone may have this PC open: a plain web address, nothing the shell could read another way.
fn web_link(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && url.len() <= 2048
        && !url.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"')
}

/// Open `url` in the default browser, as the signed-in user: we may be elevated, and the running Explorer isn't.
// shortcut: relies on Explorer handing the URL to the browser; use the shell's COM ShellExecute if that fails
fn open_as_user(url: &str) -> bool {
    let mut c = Command::new(if MAC { "open" } else { "explorer.exe" });
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(&mut c, format!("\"{url}\"")); // quoted, or "?a=b,c" opens a folder
    #[cfg(not(windows))]
    c.arg(url);
    c.spawn().is_ok()
}

fn size_text((w, h): (u32, u32)) -> String {
    format!("{w}x{h}")
}

fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// `/info` as the network service gives it while nobody is signed in: nothing that needs the app is offered.
fn standby_info(mut v: Value) -> Value {
    if let Some(m) = v.as_object_mut() {
        // absent, as on an older host: clients already hide what isn't announced
        m.retain(|k, _| !["ai_control", "share", "input", "sleep", "update", "approve", "agents"].contains(&k.as_str()));
    }
    v
}

/// What the host agent does on this PC, on the owner's request.
struct HostHooks {
    app: Arc<App>,
    name: String,
    /// when the "an AI agent is using this computer" notice last showed
    ai_noticed: Mutex<Option<std::time::Instant>>,
}

impl HostHooks {
    /// Run a config change on a copy so the server restart doesn't happen under the config lock.
    fn reconfigure(&self, f: impl FnOnce(&mut Cfg) -> std::io::Result<bool>) -> bool {
        let mut cfg = self.app.cfg.lock().unwrap().clone();
        let Ok(changed) = f(&mut cfg) else { return false };
        if changed {
            let _ = store::save(&cfg);
            *self.app.cfg.lock().unwrap() = cfg;
            let _ = self.app.server.restart();
        }
        changed
    }
}

impl Hooks for HostHooks {
    fn info(&self) -> Value {
        let mut v = json!({"name": self.name, "solinear": 1, "os": if MAC { "mac" } else { "windows" }, "screens": screens::list(),
               "ai_control": self.ai_allowed().0, "share": 1, "input": 1, "macs": apollo::macs(), "sleep": 1, "session": 1,
               "build": crate::updater::current(), "update": 1, "approve": self.app.approvals.ask() as u8});
        let up = crate::diag::stream_up();
        v["stream"] = (up as u8).into();
        if self.app.is_host() {
            crate::diag::heal(&self.app, up);
        }
        if self.agent_allowed() {
            v["agents"] = crate::acp::detect().iter().map(|a| json!({"id": a.id, "label": a.label})).collect();
        }
        v
    }
    fn agent_allowed(&self) -> bool {
        self.app.cfg_bool("agent_mode", false)
    }
    fn agent(&self, op: &str, body: &Value, peer: &str) -> (u16, Value) {
        let exe = std::env::current_exe().unwrap_or_default();
        let mcp = crate::acp::conn::Spawn { program: exe, args: vec!["mcp".into(), "--self".into()], env: vec![] };
        let (code, v) = crate::acp::task::global().call(op, body, &crate::acp::detect(), mcp, peer);
        if op == "start" && code == 200 {
            let who = body["device"].as_str().filter(|d| !d.is_empty()).unwrap_or(peer);
            crate::activity::log("agent", who, "started a task");
            self.app.toast(&format!("Now running a task for {who} (This PC → Agent mode)."));
            crate::presence::popup(&self.app, &format!("Now running a task for {who}"));
        }
        (code, v)
    }
    fn submit(&self, pin: &str, name: &str, ip: &str) -> bool {
        let cfg = self.app.cfg.lock().unwrap().clone(); // not held over the web API call
        apollo::submit_pin(&cfg, pin, name, ip)
    }
    fn paired(&self, name: &str) {
        self.app.emit("toast", format!("New device paired: {name}"));
    }
    fn guest(&self, login: &str) -> Option<Guest> {
        guests::live(&guests::list(&self.app.cfg.lock().unwrap()), login, guests::now())
    }
    fn guest_admitted(&self, g: &Guest) -> bool {
        self.app.gate.admit_until(&g.login, guests::now()) > 0
    }
    fn guest_ask(&self, g: &Guest, device: &str) -> bool {
        let now = guests::now();
        let until = (now + guests::ADMIT_SECS).min(g.expires.unwrap_or(u64::MAX));
        if !g.ask {
            self.app.gate.admit(&g.login, until);
        } else {
            let app = self.app.clone();
            let (login, dev) = (g.login.clone(), device.to_string());
            let ok = self.app.gate.ask(&g.login, device, guests::ASK_WAIT, now, move |id| app.guest_request(id, &login, &dev));
            self.app.emit("guests-changed", ());
            crate::activity::log(if ok { "guest_allow" } else { "guest_deny" }, &g.login, device);
            if !ok {
                return false;
            }
        }
        self.app.push_guests(); // the helper opens the streaming ports for them before they get the answer
        true
    }
    fn guest_session(&self, g: &Guest, client: &str) {
        let cfg = self.app.cfg.lock().unwrap().clone();
        apollo::grant_all_perms(&cfg); // their picks, on a certificate that was just paired
        self.app.presence.request_guest(client, &g.login);
    }
    fn pair_code(&self, login: &str, device: &str, code: &str, password: Option<&str>) -> Outcome {
        let s = self.app.pair_settings();
        let mut out = paircode::attempt(&s, &mut self.app.pair_tries.lock().unwrap(), code, password, guests::now());
        if out == Outcome::Ask {
            // the same prompt as a guest's connect (Gate); the tries are not locked while the owner thinks
            let (app, who, dev) = (self.app.clone(), login.to_lowercase(), device.to_string());
            let ok = self.app.gate.ask(login, device, guests::ASK_WAIT, guests::now(), move |id| app.guest_request(id, &who, &dev));
            self.app.emit("guests-changed", ());
            out = if ok { Outcome::Joined } else { Outcome::Denied };
            if !ok {
                crate::activity::log("pair_deny", login, device);
                if let Outcome::Locked { .. } = paircode::failed(&mut self.app.pair_tries.lock().unwrap(), guests::now()) {
                    crate::activity::log("pair_lock", login, device);
                }
            }
        }
        match out {
            Outcome::Joined => {
                let login = login.to_lowercase();
                let mut list = guests::list(&self.app.cfg.lock().unwrap());
                let name = list.iter().find(|g| g.login == login).map_or(login.clone(), |g| g.name.clone());
                list.retain(|g| g.login != login);
                list.push(Guest { name, login: login.clone(), perms: if MAC { Perms::FULL } else { s.perms.clone() },
                                  // asked: the Allow admitted them for this connection, later ones ask again
                                  expires: s.expires_in.map(|e| guests::now() + e), ask: s.ask });
                self.app.save_guests(&list); // the helper has them before they get the answer: their next call must pass its gate
                crate::activity::log("pair_ok", &login, device);
            }
            // never a wrong code or a repeat while locked: a stranger could fill the log with those
            Outcome::Wrong { .. } => crate::activity::log("pair_fail", login, device),
            Outcome::Locked { fresh: true, .. } => crate::activity::log("pair_lock", login, device),
            _ => {}
        }
        out
    }
    fn guest_cancel(&self) {
        if !MAC && self.app.presence.streaming().is_none() && self.app.server.restart().is_ok() {
            moonlight::wait_for_server("127.0.0.1", Duration::from_secs(20));
        }
    }
    fn cancel(&self, ip: &str) {
        if MAC {
            let cfg = self.app.cfg.lock().unwrap().clone();
            apollo::cancel_pending(&cfg, ip);
        } else if self.app.presence.streaming().is_none() && self.app.server.restart().is_ok() { // a restart would drop whoever streams
            // Apollo keys pairing sessions by uniqueid, which every Moonlight shares: a half-done one fails all later tries
            moonlight::wait_for_server("127.0.0.1", Duration::from_secs(20));
        }
    }
    fn action(&self, name: &str) -> bool {
        crate::presence::bye(&self.app, name); // the waker learns "asleep" / "off" before the PC goes quiet
        apollo::run_action(name)
    }
    fn update(&self) -> Result<(), String> {
        self.app.update_guard()?;
        if crate::updater::check()["available"].is_null() {
            return Err("Already up to date.".into());
        }
        let app = self.app.clone();
        std::thread::spawn(move || {
            if let Err(e) = app.update_install() {
                app.emit("toast", format!("Update failed: {e}"));
            }
        });
        Ok(())
    }
    fn session(&self, blackout: bool, lock: bool, client: &str) {
        self.app.presence.request(blackout, lock, client);
    }
    // shortcut: a restart drops any other stream running on this host at that moment (rare for one owner)
    fn keys(&self, client_os: &str) -> bool {
        // called before every stream, so a device paired since the last one gets full permissions before it launches
        apollo::wake_display();
        let mut cfg = self.app.cfg.lock().unwrap().clone();
        apollo::grant_all_perms(&cfg);
        let Ok(true) = apollo::set_keys(&apollo::home(), &mut cfg, client_os, MAC) else { return false };
        let _ = store::save(&cfg);
        *self.app.cfg.lock().unwrap() = cfg.clone();
        if apollo::apply_keys_live(&cfg) {
            return false; // patched Apollo took it live: a stream already running keeps going
        }
        let _ = self.app.server.restart(); // older Apollo reads the key map only at startup
        true
    }
    fn screen(&self, id: &str) -> bool {
        self.reconfigure(|c| apollo::set_screen(&apollo::home(), c, id, MAC))
    }
    fn activity(&self, since: u64, limit: usize) -> (u16, Value) {
        (200, crate::activity::recent(since, limit))
    }
    fn wallpaper(&self) -> Option<Option<crate::wallpaper::Pic>> {
        crate::wallpaper::current()
    }
    fn peek(&self, device: &str) -> (u16, Value) {
        static LAST: Mutex<Option<Instant>> = Mutex::new(None);
        if notice_due(&mut LAST.lock().unwrap(), Instant::now()) {
            crate::activity::log("peek", device, "");
            crate::presence::popup(&self.app, &format!("{device} took a still picture of this screen"));
        }
        let out = self.app.cfg.lock().unwrap().get("output_name").and_then(Value::as_str).map(String::from);
        match control::peek(&control::target(out.as_deref())) {
            Ok(v) => (200, v),
            Err(e) if e.starts_with("locked") => (409, json!({"error": "locked", "detail": e})),
            Err(e) => (500, json!({"error": e})),
        }
    }
    fn share(&self, op: &str, body: &Value) -> (u16, Value) {
        match op {
            "clip/get" => {
                let text = clipboard::get().filter(|t| t.len() <= clipboard::MAX).unwrap_or_default();
                (200, json!({"text": text}))
            }
            "clip/set" => match body["text"].as_str() {
                Some(t) if t.len() <= clipboard::MAX => (200, json!({"ok": clipboard::set(t)})),
                _ => (400, json!({"error": "bad text"})),
            },
            "open" => match body["url"].as_str().filter(|u| web_link(u)) {
                Some(u) => {
                    let opened = self.app.cfg_bool("open_links", false) && open_as_user(u);
                    crate::activity::log("link", "another device", &format!("{}{}", link_host(u), if opened { "" } else { " (not opened: setting off)" })); // scheme + host only: the rest may hold secrets
                    (200, json!({"opened": opened}))
                }
                None => (400, json!({"error": "bad link"})),
            },
            _ => {
                let inbox = files::inbox(&self.app.cfg.lock().unwrap());
                match self.app.receiver.put(&inbox, body) {
                    Ok(v) => {
                        if let Some(n) = body["batch_done"].as_u64() {
                            let from = body["from"].as_str().unwrap_or("another device");
                            let what = if n == 1 { "a file".to_string() } else { format!("{n} files") };
                            self.app.toast(&format!("Received {what} from {from} → {}", inbox.display()));
                            crate::presence::popup(&self.app, &format!("Received {what} from {from}"));
                            crate::activity::log("file", from, &what);
                        }
                        (200, v)
                    }
                    Err(e) => (400, json!({"error": e})),
                }
            }
        }
    }
    fn ai_allowed(&self) -> (bool, bool) {
        let c = self.app.cfg.lock().unwrap();
        let b = |k| c.get(k).and_then(Value::as_bool).unwrap_or(false);
        (b("ai_control"), b("ai_control") && b("ai_shell"))
    }
    fn input(&self, body: &Value) -> (u16, Value) {
        crate::input::handle(crate::input::global(), body)
    }
    fn asked(&self, summary: &str) {
        self.app.toast(&format!("An AI agent asks to: {summary}. Allow or deny it on your phone or in Solinear's settings."));
    }
    fn ai(&self, op: &str, body: &Value) -> (u16, Value) {
        if !["screenshot", "zoom", "ui/tree", "ui/find", "job/poll"].contains(&op) {
            crate::activity::log("ai", body["from"].as_str().unwrap_or("AI agent"), op); // never the command text
        }
        {
            let mut seen = self.ai_noticed.lock().unwrap();
            if seen.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
                *seen = Some(std::time::Instant::now());
                self.app.toast("An AI agent on your other device is using this computer (This PC → AI control).");
            }
        }
        self.app.ai_local(op, body)
    }
}

/// "https://host" of a link: no userinfo, port, path or query.
fn link_host(u: &str) -> String {
    let (scheme, rest) = u.split_once("://").unwrap_or(("", u));
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    format!("{scheme}://{}", auth.rsplit('@').next().unwrap_or(""))
}

/// True at most once per 30 s (a Peek's refreshes shouldn't pop up each time).
fn notice_due(last: &mut Option<Instant>, now: Instant) -> bool {
    let due = last.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(30));
    if due {
        *last = Some(now);
    }
    due
}

impl App {
    pub fn new(net: Arc<dyn Net>) -> Arc<App> {
        Self::with_cfg(net, store::load())
    }

    /// `new` with the settings given (tests never read or write the owner's real config).
    fn with_cfg(net: Arc<dyn Net>, cfg: Cfg) -> Arc<App> {
        let approver = cfg.get("approver").and_then(|a| Some(Approver { pubkey: a["pubkey"].as_str()?.into(), device: a["device"].as_str()?.into() }));
        let approvals = Arc::new(Approvals::new(cfg.get("approve_ask").and_then(Value::as_bool).unwrap_or(false), approver));
        Arc::new(App {
            cfg: Mutex::new(cfg),
            net,
            server: Arc::default(),
            agent: Mutex::new(None),
            session: Mutex::new(None),
            overlay: Mutex::new(None),
            ctl: OnceLock::new(),
            next_id: AtomicU64::new(1),
            cancels: AtomicU64::new(0),
            cancelled_run: AtomicU64::new(0),
            handle: OnceLock::new(),
            tray: OnceLock::new(),
            receiver: files::Receiver::default(),
            presence: Default::default(),
            approvals,
            gate: Default::default(),
            pair_tries: Default::default(),
            waker_cache: Default::default(),
            waker_busy: AtomicBool::new(false),
            wallpaper_busy: AtomicBool::new(false),
            server_started: AtomicBool::new(false),
            probes: Default::default(),
            ending: Default::default(),
            ending_hosts: Default::default(),
            connecting: Default::default(),
        })
    }

    // --- guests (guests.rs) ---
    /// Tell the helper who from other accounts may reach this host now.
    pub fn push_guests(&self) {
        let list = guests::helper_list(&guests::list(&self.cfg.lock().unwrap()), &self.gate, guests::now());
        let _ = self.net.guests(&list);
    }

    /// A guest wants to stream: the dialog on the host, the window up front, a system notification.
    fn guest_request(&self, id: u64, login: &str, device: &str) {
        self.emit("guest-request", json!({"id": id, "login": login, "device": device}));
        let text = format!("{login} wants to stream this {}", if MAC { "Mac" } else { "PC" });
        if let Some(h) = self.handle.get() {
            use tauri_plugin_notification::NotificationExt;
            let _ = h.notification().builder().title("Solinear").body(&text).show(); // not switchable: it needs an answer
            crate::tray::show_window(h);
        }
        self.toast(&text);
    }

    /// The pending requests, the guests and who streams now (for the host page).
    /// The last 50 entries of this PC's activity log, newest first (This PC page).
    pub fn activity(self: &Arc<Self>) -> R {
        Ok(crate::activity::recent(0, 50))
    }

    pub fn guests(self: &Arc<Self>) -> R {
        let (list, now) = (guests::list(&self.cfg.lock().unwrap()), guests::now());
        let pair = self.pair_settings();
        let streaming = self.presence.guest();
        Ok(json!({
            "mac": MAC, // Sunshine has no per-device limits: a Mac guest always has full control
            "guests": list.iter().map(|g| {
                let mut v = g.to_json();
                v["admitted"] = (self.gate.admit_until(&g.login, now) > 0).into();
                v["streaming"] = streaming.as_ref().is_some_and(|(l, _)| *l == g.login).into();
                v
            }).collect::<Vec<_>>(),
            "pending": self.gate.pending().into_iter().map(|(id, login, device)| json!({"id": id, "login": login, "device": device})).collect::<Vec<_>>(),
            "streaming": streaming.map(|(login, client)| json!({"login": login, "client": client})),
            // never the salt or the hash
            "pair": {"on": pair.on, "ask": pair.ask, "code": pair.code, "link": pair.link, "has_password": pair.has_password(), "expires_in": pair.expires_in,
                     "perms": {"input": pair.perms.input, "clipboard": pair.perms.clipboard, "files": pair.perms.files}},
        }))
    }

    // --- pairing code (paircode.rs) ---
    fn pair_settings(&self) -> paircode::Settings {
        let mut s = paircode::Settings::from_json(self.cfg.lock().unwrap().get("pair_code").unwrap_or(&Value::Null));
        if s.code.is_empty() { // first use, or an old 6-digit code blanked on load: codes keep working after an upgrade
            s.code = paircode::new_code();
            self.save_pair(&s);
        }
        s
    }

    fn save_pair(&self, s: &paircode::Settings) {
        self.save_cfg(|c| {
            c.insert("pair_code".into(), s.to_json());
        });
    }

    /// The switch, the mode (`ask`: "Ask me each time", else the password) and what someone who joins with the code
    /// gets. Password mode with no password yet: it stays off.
    pub fn pair_code_set(self: &Arc<Self>, on: bool, ask: bool, input: bool, clipboard: bool, files: bool, expires_in: Option<u64>) -> R {
        let mut s = self.pair_settings();
        (s.on, s.ask, s.perms, s.expires_in) = (on && (ask || s.has_password()), ask, Perms { input, clipboard, files }, expires_in.filter(|e| *e > 0));
        self.save_pair(&s);
        self.guests()
    }

    pub fn pair_code_password(self: &Arc<Self>, password: String) -> R {
        let mut s = self.pair_settings();
        s.set_password(&password)?;
        self.save_pair(&s);
        self.guests()
    }

    /// A new code: the old one stops working (guests who joined with it stay), wrong tries start over.
    pub fn pair_code_new(self: &Arc<Self>) -> R {
        let mut s = self.pair_settings();
        s.code = paircode::new_code();
        self.save_pair(&s);
        *self.pair_tries.lock().unwrap() = Default::default();
        self.guests()
    }

    /// The owner's reusable Tailscale share link, put into the invite message ("" = none).
    pub fn pair_code_link(self: &Arc<Self>, link: String) -> R {
        let link = link.trim();
        if !link.is_empty() && paircode::invite_link(link).is_none() {
            return Err("That isn't a Tailscale share link.".into());
        }
        let mut s = self.pair_settings();
        s.link = link.into();
        self.save_pair(&s);
        self.guests()
    }

    /// Guest side: `{code, link}` (each may be null) found in a pasted invite; with no `text`, in the clipboard.
    pub fn pair_invite(self: &Arc<Self>, text: Option<String>) -> R {
        let (code, link) = paircode::parse_invite(&text.or_else(crate::clipboard::get).unwrap_or_default());
        Ok(json!({"code": code, "link": link}))
    }

    /// Guest side: find the PC shared with this account that has `code` and join it with `password`.
    /// `{ok: true, ip, name}`, or `{ok: false, error: digits | none | closed | password | wrong | denied | locked | wait, n}`
    /// (the UI words it). A PC in "Ask me each time" mode needs no password: its owner answers, up to a minute.
    /// `skip`: the `no` of an earlier answer for this code, when the UI asks again while the user accepts a share:
    /// PCs that already said "no match" are not asked twice (every wrong code counts against their code).
    pub fn pair_connect(self: &Arc<Self>, code: String, password: String, skip: Vec<String>) -> R {
        let no = |error: &str, n: &Value| Ok(json!({"ok": false, "error": error, "n": n}));
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        if code.len() != paircode::CODE_LEN || !code.bytes().all(|b| b.is_ascii_digit()) {
            return no("digits", &Value::Null);
        }
        // only other accounts' machines shared into this one, never the user's own tailnet
        let peers: Vec<_> = self.net.peers()?.into_iter().filter(|p| p.shared && p.online && !p.name.starts_with(WAKER)).collect();
        let (nobody, mut said_no) = (peers.is_empty(), skip);
        // shortcut: one PC after another, up to 10 s each if it doesn't answer; ask them in parallel if people have many shared PCs
        for p in peers {
            if said_no.contains(&p.ip) {
                continue;
            }
            let ask = |body: Value, secs| self.net.agent("POST", &p.ip, "/pair-code", Some(body), Duration::from_secs(secs));
            // first the code alone: the password goes only to the PC whose code it is, and not at all if its owner is asked
            let r = match ask(json!({"code": code}), 10) {
                Ok((200, v)) if v["match"] == true && v["ask"] == true => ask(json!({"code": code, "password": ""}), 75),
                Ok((200, v)) if v["match"] == true && password.is_empty() => return no("password", &Value::Null),
                Ok((200, v)) if v["match"] == true => ask(json!({"code": code, "password": password}), 10),
                r => r,
            };
            match r {
                Ok((200, v)) if v["status"] == true => {
                    self.probes.lock().unwrap().remove(&p.ip); // it answers us from now on: no backing off
                    return Ok(json!({"ok": true, "ip": p.ip, "name": p.name}));
                }
                Ok((401, v)) => return no("wrong", &v["left"]),
                Ok((403, v)) if v["error"] == "denied" => return no("denied", &Value::Null),
                Ok((429, v)) => return no(if v["fresh"] == true { "locked" } else { "wait" }, &v["minutes"]),
                Ok((404, v)) if v["error"] == "no match" => said_no.push(p.ip),
                _ => {} // an older Solinear, nobody signed in there, or unreachable
            }
        }
        Ok(json!({"ok": false, "error": if nobody || !said_no.is_empty() { "none" } else { "closed" }, "no": said_no}))
    }

    fn save_guests(&self, list: &[Guest]) {
        self.save_cfg(|c| {
            c.insert("guests".into(), Value::Array(list.iter().map(Guest::to_json).collect()));
        });
        self.push_guests();
        self.emit("guests-changed", ());
    }

    /// Add (or change) a guest. `expires_in`: seconds from now, None = no limit.
    pub fn guest_add(self: &Arc<Self>, login: String, name: String, input: bool, clipboard: bool, files: bool,
                     expires_in: Option<u64>, ask: bool) -> R {
        let login = login.trim().to_lowercase();
        if login.len() < 3 || login.len() > 120 || login.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("Type the guest's Tailscale login (usually their email address).".into());
        }
        if self.net.status().ok().and_then(|s| s.login).is_some_and(|me| me.eq_ignore_ascii_case(&login)) {
            return Err("That is your own account: your devices need no guest access.".into());
        }
        let perms = if MAC { Perms::FULL } else { Perms { input, clipboard, files } };
        let name = name.trim().chars().take(64).collect::<String>();
        let g = Guest { name: if name.is_empty() { login.clone() } else { name }, login: login.clone(), perms,
                        expires: expires_in.filter(|s| *s > 0).map(|s| guests::now() + s), ask };
        let mut list = guests::list(&self.cfg.lock().unwrap());
        list.retain(|x| x.login != login);
        list.push(g);
        self.save_guests(&list);
        self.guests()
    }

    /// Remove a guest: out of the helper's list, their stream ended, their certificate forgotten.
    pub fn guest_remove(self: &Arc<Self>, login: String) -> R {
        let login = login.to_lowercase();
        let mut list = guests::list(&self.cfg.lock().unwrap());
        list.retain(|x| x.login != login);
        self.gate.forget(&login);
        self.save_guests(&list);
        self.end_guests(Some(login), true);
        self.guests()
    }

    /// The host's answer to a pending "wants to stream this PC".
    pub fn guest_answer(self: &Arc<Self>, id: u64, allow: bool) -> R {
        let now = guests::now();
        let list = guests::list(&self.cfg.lock().unwrap());
        let until = |login: &str| (now + guests::ADMIT_SECS).min(guests::live(&list, login, now).and_then(|g| g.expires).unwrap_or(u64::MAX));
        let login = self.gate.pending().into_iter().find(|p| p.0 == id).map(|p| p.1);
        self.gate.answer(id, allow, login.as_deref().map_or(now, until));
        self.emit("guests-changed", ());
        self.guests()
    }

    /// End the guest stream that is running now (they ask again to come back).
    pub fn guest_end(self: &Arc<Self>) -> R {
        if let Some((login, _)) = self.presence.guest() {
            self.gate.forget(&login);
            self.push_guests();
            crate::activity::log("guest_end", &login, "ended by the owner");
            self.end_guests(Some(login), false);
        }
        self.guests()
    }

    fn end_guests(&self, only: Option<String>, unpair: bool) {
        if !self.is_host() {
            return;
        }
        let cfg = self.cfg.lock().unwrap().clone();
        std::thread::spawn(move || apollo::end_guests(&cfg, only.as_deref(), unpair));
    }

    /// A stream ended: guests must ask again, and the host page drops its End button.
    pub fn guest_stream_ended(&self) {
        self.gate.revoke_all();
        self.push_guests();
        self.emit("guest-stream", Value::Null);
    }

    /// Every couple of seconds while hosting: guests whose time is up are removed and disconnected.
    pub fn guests_tick(&self) {
        let now = guests::now();
        let list = guests::list(&self.cfg.lock().unwrap());
        let (gone, keep): (Vec<Guest>, Vec<Guest>) = list.into_iter().partition(|g| g.expired(now));
        if gone.is_empty() {
            return;
        }
        for g in &gone {
            self.gate.forget(&g.login);
            self.end_guests(Some(g.login.clone()), true);
        }
        self.save_guests(&keep);
    }

    pub fn cfg_bool(&self, key: &str, default: bool) -> bool {
        self.cfg.lock().unwrap().get(key).and_then(Value::as_bool).unwrap_or(default)
    }

    pub fn net_ref(&self) -> Arc<dyn Net> {
        self.net.clone()
    }

    pub fn toast(&self, msg: &str) {
        self.emit("toast", msg.to_string());
    }

    pub fn is_host(&self) -> bool {
        self.cfg.lock().unwrap().get("host").and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn emit(&self, event: &str, payload: impl serde::Serialize + Clone) {
        if let Some(h) = self.handle.get() {
            let _ = h.emit(event, payload);
        }
    }

    pub fn shutdown(&self) {
        if let Some(mut s) = self.session.lock().unwrap().take() {
            let _ = s.child.kill();
        }
        if let Some(mut o) = self.overlay.lock().unwrap().take() {
            let _ = o.kill();
        }
        // "always reachable": the streaming service stays up for the sign-in screen
        // (also while our own helper stands in for the network service: installed() rather than net.persistent())
        if !(crate::always::installed() && apollo::service_mode()) {
            self.server.stop();
        }
        self.net.stop();
    }

    /// Loopback endpoint the toolbar process forwards its commands to (see overlay.rs). Started on first use.
    fn ctl_start(self: &Arc<Self>) -> (u16, String) {
        self.ctl.get_or_init(|| {
            // not in the streaming server's port range (a free port there would be taken from it)
            let server = (0..20).find_map(|_| tiny_http::Server::http("127.0.0.1:0").ok()
                .filter(|s| !(apollo::AGENT_PORT..=58010).contains(&s.server_addr().to_ip().map_or(0, |a| a.port())))).expect("no free port");
            let port = server.server_addr().to_ip().map_or(0, |a| a.port());
            let token = uuid::Uuid::new_v4().simple().to_string();
            let (app, tok) = (self.clone(), token.clone());
            std::thread::spawn(move || {
                for mut req in server.incoming_requests() {
                    let (app, tok) = (app.clone(), tok.clone());
                    std::thread::spawn(move || {
                        let mut body = String::new();
                        let _ = std::io::Read::read_to_string(&mut std::io::Read::take(req.as_reader(), agent::MAX_BODY as u64), &mut body);
                        let authed = req.headers().iter().any(|h| h.field.equiv("X-Token") && h.value.as_str() == tok);
                        let (code, v) = if !authed {
                            (403, json!({"error": "bad token"}))
                        } else {
                            let args = serde_json::from_str(&body).unwrap_or(Value::Null);
                            match app.toolbar_call(req.url().trim_start_matches('/'), &args) {
                                Ok(v) => (200, v),
                                Err(e) => (400, json!({"error": e})),
                            }
                        };
                        let h = tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap();
                        let _ = req.respond(tiny_http::Response::from_string(v.to_string()).with_status_code(code).with_header(h));
                    });
                }
            });
            (port, token)
        }).clone()
    }

    /// What a patched Moonlight reports about stream `id` (moonlight-patches/README.md).
    fn line_handler(self: &Arc<Self>, id: u64) -> moonlight::OnLine {
        let app = self.clone();
        Arc::new(move |line: &str| app.on_stream_line(id, line))
    }

    fn on_stream_line(self: &Arc<Self>, id: u64, line: &str) {
        if let Some(e) = line.strip_prefix("error ") {
            if let Some(s) = self.session.lock().unwrap().as_mut().filter(|s| s.id == id) {
                s.errored = true;
            }
            return self.toast(&format!("Stream error: {e}")); // Moonlight's own message, otherwise never seen
        }
        if line == "toolbar more" {
            return self.spawn_overlay(true); // the full menu (quality, resolution, host actions)
        }
        let mut g = self.session.lock().unwrap();
        let Some(s) = g.as_mut().filter(|s| s.id == id) else { return };
        if line == "ended" {
            s.ended = true; // the watcher takes it from here (watch_session)
            return;
        }
        if line == "launched" {
            s.launched = true;
            return;
        }
        if let Some(stage) = line.strip_prefix("stage ") {
            let text = moonlight::stage_text(stage);
            s.stage = Some(if s.tries > 0 { format!("Reconnecting ({}/{}) · {text}", s.tries, moonlight::RECONNECTS) } else { text.into() });
            drop(g);
            return self.emit("session-changed", ());
        }
        if line == "streaming" {
            s.stage = None;
            s.tries = 0;
            let first = !std::mem::replace(&mut s.streamed, true);
            drop(g);
            if first {
                self.emit("streamed", ()); // the UI counts these for its star card
            }
            return self.emit("session-changed", ());
        }
        if let Some(on) = line.strip_prefix("game ").or_else(|| line.strip_prefix("toolbar game ")) {
            let was = std::mem::replace(&mut s.gaming, on == "on"); // the floating toolbar picks it up from toolbar_info
            if s.os == "mac" && was != s.gaming {
                // a captured pointer in a corner fires the Mac's hot corners: off for gaming mode only
                let (app, ip, act) = (self.clone(), s.ip.clone(), if s.gaming { "hotcorners-off" } else { "hotcorners-on" });
                std::thread::spawn(move || { let _ = moonlight::agent_post(&*app.net, &ip, "/action", json!({"action": act})); });
            }
            return;
        }
        // Windows: the floating toolbar window (draggable, see-through). Mac: Moonlight's in-stream one, as nothing
        // else can draw over a full-screen or maximized Moonlight there.
        if line == "connected" && MAC {
            let cur = s.screens.iter().position(|x| x.id == s.current_screen).map_or(1, |n| n + 1);
            let cmd = format!("toolbar {} {cur}", s.screens.len().min(12));
            let _ = s.ctl.as_mut().map(|c| c.send(&cmd));
        } else if let Some(n) = line.strip_prefix("toolbar screen ").and_then(|n| n.parse::<usize>().ok()) {
            if let Some(x) = n.checked_sub(1).and_then(|i| s.screens.get(i)) {
                s.current_screen = x.id.clone(); // switched from the in-stream toolbar
            }
        }
    }

    fn spawn_overlay(self: &Arc<Self>, menu_only: bool) {
        let (port, token) = self.ctl_start();
        let Ok(exe) = std::env::current_exe() else { return };
        let mut slot = self.overlay.lock().unwrap();
        if let Some(mut old) = slot.take() {
            let _ = old.kill(); // a new stream: the toolbar must show the new session
        }
        let mut c = Command::new(exe);
        c.arg("--overlay").env(crate::overlay::ENV, format!("{port}:{token}"));
        if menu_only {
            c.env(crate::overlay::MENU_ENV, "1");
        }
        *slot = c.spawn().ok();
    }

    /// One AI op on this computer (control.rs), for the agent endpoint (other devices) and Agent mode's own MCP.
    pub fn ai_local(&self, op: &str, body: &Value) -> (u16, Value) {
        let out = self.cfg.lock().unwrap().get("output_name").and_then(Value::as_str).map(String::from);
        let screen = control::target(out.as_deref());
        let res = match op {
            "screenshot" => control::screenshot(&screen).inspect(|_| {
                // Agent mode: a small copy of what the agent sees goes to the phone's chat
                if crate::acp::task::global().running() {
                    if let Some((data, w, h)) = control::thumb(&screen) {
                        crate::acp::task::global().screenshot("image/png", &data, w, h);
                    }
                }
            }),
            "zoom" => control::zoom(&screen, body),
            "ui/tree" => control::ui_tree(body, &screen),
            "ui/find" => control::ui_find(body, &screen),
            "ui/click" => control::ui_click(body, &screen, None),
            "ui/type" => body["text"].as_str().ok_or("text missing".to_string()).and_then(|t| control::ui_click(body, &screen, Some(t))),
            "job/start" => control::job_start(body["command"].as_str().unwrap_or(""), body["timeout_s"].as_u64().unwrap_or(600)),
            "job/poll" => Ok(control::job_poll(body["id"].as_str().unwrap_or(""))),
            "act" => control::compile(body["actions"].as_array().map_or(&[][..], |v| v), &screen)
                .and_then(|ev| control::act(&ev)).map(|_| json!({"ok": true})),
            _ => {
                let secs = body["timeout_sec"].as_u64().unwrap_or(20).clamp(1, 25); // under the helper's 30 s
                match body["command"].as_str() {
                    Some(cmd) if !cmd.trim().is_empty() => Ok(control::run(cmd, Duration::from_secs(secs))),
                    _ => Err("command missing".into()),
                }
            }
        };
        match res {
            Ok(v) => (200, v),
            Err(e) => (400, json!({"error": e})),
        }
    }

    /// The toolbar's commands (CONTRACT.md), by name, as forwarded from the toolbar process.
    pub fn toolbar_call(self: &Arc<Self>, name: &str, a: &Value) -> R {
        let s = |k: &str| a[k].as_str().map(String::from).ok_or(format!("missing {k}"));
        match name {
            "toolbar_info" => self.toolbar_info(),
            "toolbar_combo" => self.toolbar_combo(s("key")?),
            "toolbar_switch_screen" => self.toolbar_switch_screen(s("id")?),
            "toolbar_reconnect" => self.toolbar_reconnect(s("quality").ok(), s("size").ok(), a["fps"].as_u64().map(|n| n as u32),
                                                          a["hdr"].as_bool(), s("display_mode").ok(), a["reverse_scroll"].as_bool()),
            "toolbar_action" => self.toolbar_action(s("name")?),
            "toolbar_end" => self.toolbar_end(),
            "toolbar_drag_end" => self.toolbar_drag_end(a["x"].as_f64().ok_or("missing x")?, a["y"].as_f64().ok_or("missing y")?),
            "toolbar_pos" => Ok(self.cfg.lock().unwrap().get("toolbar_pos").cloned().unwrap_or(Value::Null)),
            "toolbar_send" => {
                let (ip, name) = self.session.lock().unwrap().as_ref().map(|s| (s.ip.clone(), s.name.clone())).ok_or("No stream.")?;
                let (app, folder) = (self.clone(), a["folder"] == true);
                std::thread::spawn(move || app.pick_and_send(ip, name, folder)); // the menu closes; the picker stays
                Ok(json!({"ok": true}))
            }
            "ai_hosts" => self.ai_hosts(),
            "activity" => match (s("ip")?.as_str(), a["since"].as_u64().unwrap_or(0)) {
                ("self", since) => Ok(crate::activity::recent(since, 500)),
                (ip, since) => match self.net.agent("GET", ip, &format!("/activity?since={since}&limit=500"), None, Duration::from_secs(15))? {
                    (200, v) => Ok(v),
                    (_, v) => Err(v["error"].as_str().unwrap_or("failed").to_string()),
                },
            },
            "ai_call" => self.ai_call(&s("ip")?, &s("op")?, &a["body"]),
            "approve_status" => self.approve_status(&s("ip")?, &s("id")?),
            _ => Err("unknown command".into()),
        }
    }

    /// Tell local helpers (`solinear mcp`, run by an AI agent here) where the control endpoint is. The file sits in
    /// this user's own app-data folder; the endpoint is loopback only and needs the token in it.
    pub fn publish_control(self: &Arc<Self>) {
        let (port, token) = self.ctl_start();
        let _ = std::fs::create_dir_all(store::data_dir());
        let _ = std::fs::write(store::data_dir().join("control.json"), json!({"port": port, "token": token}).to_string());
    }

    /// Hosts an AI agent here knows of (mcp.rs), whether each is online and allows it; the AI lists the rest as skipped.
    fn ai_hosts(self: &Arc<Self>) -> R {
        let all = self.hosts()?;
        Ok(Value::Array(all.as_array().into_iter().flatten().map(|h| json!({
            "name": h["name"], "ip": h["ip"], "os": h["os"], "online": h["online"] == true, "ai_control": h["ai_control"].as_bool().unwrap_or(false),
        })).collect()))
    }

    /// One AI request to a host's agent (control.rs there).
    fn ai_call(self: &Arc<Self>, ip: &str, op: &str, body: &Value) -> R {
        if !agent::AI_OPS.contains(&op) {
            return Err("unknown op".into());
        }
        let mut body = if body.is_object() { body.clone() } else { json!({}) };
        body["from"] = self.net.status().ok().and_then(|m| m.name).unwrap_or_default().into(); // shown on the phone
        if ip == "self" {
            // Agent mode's own MCP (`mcp --self`): this computer, no network. Needs Agent mode; commands also need AI control + commands.
            let (control, shell) = (self.cfg_bool("ai_control", false), self.cfg_bool("ai_control", false) && self.cfg_bool("ai_shell", false));
            if !self.cfg_bool("agent_mode", false) {
                return Err("Agent mode is off on this computer.".into());
            }
            if agent::SHELL_OPS.contains(&op) && !shell {
                return Err(if control { "Commands are off on this computer (This PC → AI control)." } else { "Commands are off on this computer (This PC → AI control → run commands)." }.into());
            }
            // same phone-approval gate as the agent endpoint: 202-style {pending} that mcp.rs polls (approve_status "self")
            return match self.approvals.gate(op, &body, Instant::now()) {
                Ok(None) => match self.ai_local(op, &body) {
                    (200, v) => Ok(v),
                    (_, v) => Err(v["error"].as_str().unwrap_or("failed").to_string()),
                },
                Ok(Some((id, summary))) => {
                    self.toast(&format!("An AI agent asks to: {summary}. Allow or deny it on your phone or in Solinear's settings."));
                    Ok(json!({"pending": id}))
                }
                Err(()) => Err("Waiting for approval: no clicks or typing until it is answered (or too many requests are waiting).".into()),
            };
        }
        match self.net.agent("POST", ip, &format!("/ai/{op}"), Some(body), Duration::from_secs(40))? {
            (200 | 202, v) => Ok(v), // 202 {pending}: waiting for the owner's phone (mcp.rs polls approve_status)
            (404, _) => Err("That device's Solinear is too old for AI control: update it.".into()),
            (code, v) => Err(v["error"].as_str().map_or(format!("error {code}"), String::from)),
        }
    }

    /// Where a request waiting for approval stands, asked by the AI that made it (mcp.rs).
    fn approve_status(self: &Arc<Self>, ip: &str, id: &str) -> R {
        if ip == "self" {
            return Ok(self.approvals.status(id, Instant::now()).1);
        }
        match self.net.agent("POST", ip, "/approve/status", Some(json!({"id": id})), Duration::from_secs(10))? {
            (200, v) => Ok(v),
            (_, v) => Err(v["error"].as_str().unwrap_or("failed").to_string()),
        }
    }

    fn save_cfg(&self, f: impl FnOnce(&mut Cfg)) {
        let mut c = self.cfg.lock().unwrap();
        f(&mut c);
        let _ = store::save(&c);
    }

    // --- hosting ---
    /// Tell the network service what `/info` should say while nobody is signed in. Called on presence.rs's heartbeat,
    /// so renames and new screens get there, and so does a service that took over after hosting started.
    pub fn refresh_standby(self: &Arc<Self>) {
        if !self.net.persistent() {
            return;
        }
        let Ok(Status { name: Some(name), .. }) = self.net.status() else { return };
        let hooks = HostHooks { app: self.clone(), name, ai_noticed: Mutex::new(None) };
        self.net.standby(&standby_info(hooks.info()));
    }

    fn start_hosting(self: &Arc<Self>, me: &Status) -> Result<(), String> {
        let mut slot = self.agent.lock().unwrap();
        if slot.is_some() {
            return Ok(());
        }
        let (Some(login), Some(ip)) = (me.login.clone(), me.ip.clone()) else { return Err("Not signed in.".into()) };
        let hooks = HostHooks { app: self.clone(), name: me.name.clone().unwrap_or_default(), ai_noticed: Mutex::new(None) };
        let secret = uuid::Uuid::new_v4().simple().to_string();
        let bind = self.net.agent_bind(&ip);
        let agent = Arc::new(Agent { owner: login.clone(), whois: self.net.clone(), hooks: Arc::new(hooks), secret: Some(secret.clone()), approvals: self.approvals.clone() });
        // raises if the port is taken (another copy is hosting); the server isn't started then
        *slot = Some(agent::serve(&bind, agent).map_err(err)?);
        let mut cfg = self.cfg.lock().unwrap().clone(); // self-heal: rewrite config and login before each start
        let retry = self.server_started.load(Ordering::SeqCst); // only net.host failed last time: the server stays up
        // (and keeps the login it started with: setup would rewrite its files under it)
        let up = if retry { Ok(()) } else { apollo::setup(&mut cfg).and_then(|_| self.server.start()).map_err(err) }
            .and_then(|_| {
                self.server_started.store(true, Ordering::SeqCst);
                self.net.host(true, &login, &bind, &secret)
            });
        match up {
            Ok(()) => {
                self.server_started.store(false, Ordering::SeqCst);
                let c = cfg.clone();
                std::thread::spawn(move || {
                    // tidy pairings left from before (duplicates of re-paired devices) once the server is up
                    moonlight::wait_for_server("127.0.0.1", Duration::from_secs(30));
                    apollo::grant_all_perms(&c);
                });
                *self.cfg.lock().unwrap() = cfg;
                self.push_guests();
                let host = me.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(moonlight::hostname);
                crate::presence::watch(self, login, host);
            }
            Err(e) => {
                *slot = None; // the next poll serves again and retries net.host
                if self.server_started.load(Ordering::SeqCst) {
                    *self.cfg.lock().unwrap() = cfg; // what the running server was set up with
                } else {
                    self.server.stop();
                }
                return Err(format!("Couldn't start hosting: {e}"));
            }
        }
        Ok(())
    }

    pub fn state(self: &Arc<Self>) -> R {
        let st = self.net.status();
        let is_host = self.cfg.lock().unwrap().get("host").and_then(Value::as_bool).unwrap_or(false);
        let can_host = apollo::server_exe().is_some_and(|p| p.exists());
        let mut error = st.as_ref().err().cloned();
        if let Ok(me) = &st {
            if me.signed_in && is_host && can_host {
                error = self.start_hosting(me).err(); // host mode waits until we're signed in
            }
        }
        let me = st.ok();
        let missing: Vec<&str> = if moonlight::exe().exists() { vec![] } else { vec!["Moonlight"] };
        let (screen_ok, input_ok) = crate::perms::status();
        Ok(json!({
            "signed_in": me.as_ref().is_some_and(|m| m.signed_in),
            "account": me.as_ref().and_then(|m| m.login.clone()),
            "device_name": me.as_ref().and_then(|m| m.name.clone()),
            "is_host": is_host, "can_host": can_host, "mac": MAC, "missing": missing, "error": error,
            "start_at_login": self.sync_tray(is_host),
            "perms": {"screen": screen_ok, "input": input_ok},
        }))
    }

    /// Keep the tray's switches showing what's true; returns whether Solinear starts at login.
    fn sync_tray(&self, is_host: bool) -> bool {
        let login = autostart::enabled();
        if let Some(t) = self.tray.get() {
            let _ = t.host.set_checked(is_host);
            let _ = t.login.set_checked(login);
        }
        login
    }

    /// A Mac permission ("screen" or "input"): macOS's prompt and its settings page.
    pub fn allow(self: &Arc<Self>, kind: String) -> R {
        crate::perms::request(&kind);
        Ok(json!({"ok": true}))
    }

    pub fn set_autostart(self: &Arc<Self>, enabled: bool) -> R {
        autostart::set(enabled)?;
        self.state()
    }

    pub fn sign_in(self: &Arc<Self>) -> R {
        let url = match self.net.login_url() {
            Err(e) if e == crate::net::SIGNED_IN => return Ok(json!({"url": null})), // the page refreshes into the app
            r => r?,
        };
        open_url(&url);
        Ok(json!({"url": url}))
    }

    pub fn switch_account(self: &Arc<Self>) -> R {
        self.net.logout()?;
        *self.agent.lock().unwrap() = None; // the old account's devices must not keep pairing
        let url = self.net.login_url()?;
        open_private(&url);
        Ok(json!({"url": url}))
    }

    pub fn set_hosting(self: &Arc<Self>, enabled: bool) -> R {
        if enabled {
            // a Mac host without both would stream a black screen or ignore clicks and keys
            if cfg!(target_os = "macos") && crate::perms::status() != (true, true) {
                return Err("Allow Screen Recording and Accessibility for Solinear first.".into());
            }
            if !admin::is_admin() {
                self.save_cfg(|c| {
                    c.insert("host".into(), true.into()); // the elevated copy starts hosting by itself
                });
                if admin::relaunch_elevated() {
                    self.shutdown(); // our server must go before the elevated copy starts its own
                    std::process::exit(0);
                } // UAC declined: host without admin
            }
            let me = self.net.status()?;
            let mut cfg = self.cfg.lock().unwrap().clone();
            apollo::setup(&mut cfg).map_err(err)?;
            *self.cfg.lock().unwrap() = cfg;
            self.start_hosting(&me)?;
        } else {
            let _ = self.net.host(false, "", "", "");
            *self.agent.lock().unwrap() = None;
            self.server_started.store(false, Ordering::SeqCst);
            self.server.remove();
            self.save_cfg(|c| {
                c.insert("host".into(), false.into());
            });
        }
        self.emit("state-changed", ());
        self.state()
    }

    // --- playing ---
    pub fn hosts(self: &Arc<Self>) -> R {
        let all = self.net.peers()?;
        // a host seen before is asked even while Tailscale still calls it offline: after a wake Tailscale can take a
        // minute or more to notice, but the host answers within seconds
        let known = self.cfg.lock().unwrap().get("wake").cloned().unwrap_or_default();
        // ...but an offline one is asked less and less often, and from the start again once it is online or woken
        let now = Instant::now();
        let mut tried = self.probes.lock().unwrap();
        let peers: Vec<_> = all.iter().filter(|p| !p.name.starts_with(WAKER) && (p.online || known.get(&p.ip).is_some())).filter(|p| {
            if p.online {
                tried.remove(&p.ip);
            }
            p.online || tried.get(&p.ip).is_none_or(|(n, at)| now.duration_since(*at) >= probe_gap(*n))
        }).collect();
        drop(tried);
        // shortcut: matched by computer name, so another PC with the same name would be marked too; rare for one owner
        let me = moonlight::tailnet_name(&moonlight::hostname());
        let me = me.as_str(); // &str: copied into each thread below
        let found: Vec<Value> = std::thread::scope(|s| {
            let jobs: Vec<_> = peers.iter().map(|p| s.spawn(move || {
                let Some(mut info) = peer_info(&*self.net, &p.ip, p.online) else {
                    if !p.online {
                        let mut t = self.probes.lock().unwrap();
                        let n = t.get(&p.ip).map_or(0, |e| e.0);
                        t.insert(p.ip.clone(), (n + 1, Instant::now()));
                    }
                    return None;
                };
                self.probes.lock().unwrap().remove(&p.ip);
                info["screens"] = json!(screens::from_info(&info)); // every screen gets an id the UI can pick
                let (direct, ms) = self.net.ping(&p.ip).unwrap_or((false, None));
                let direct = p.direct.unwrap_or(direct); // /status knows the path; ping is for the ms
                info["ip"] = p.ip.clone().into();
                info["online"] = true.into();
                info["direct"] = direct.into();
                info["path"] = moonlight::path_text(direct, p.relay_name.as_deref(), ms.map(|m| m.round())).into();
                info["ms"] = ms.map(|m| m.round()).into();
                if info["name"].is_null() {
                    info["name"] = p.name.clone().into();
                }
                // this PC's own installed Tailscale (our helper is a separate node, e.g. "ren-1")
                info["this_device"] = (p.name == me).into();
                if p.shared {
                    // someone else's PC shared with this account: AI agents and the controller never use it
                    info["shared"] = true.into();
                    info["owner"] = p.owner.clone().into();
                    info["ai_control"] = false.into();
                }
                Some(info)
            })).collect();
            jobs.into_iter().filter_map(|j| j.join().ok().flatten()).collect()
        });
        let mut found = found;
        // remember each host's network cards, so it can be woken once it sleeps (wake below)
        let saved = {
            let mut c = self.cfg.lock().unwrap();
            let mut w = c.get("wake").cloned().unwrap_or(json!({}));
            let before = w.clone();
            for h in found.iter().filter(|h| h["macs"].as_array().is_some_and(|m| !m.is_empty())) {
                w[h["ip"].as_str().unwrap_or_default()] = json!({"name": h["name"], "os": h["os"], "macs": h["macs"]});
            }
            if w != before {
                c.insert("wake".into(), w.clone());
                let _ = store::save(&c);
            }
            w
        };
        let waker_peer = all.iter().find(|p| p.online && p.name.starts_with(WAKER));
        let waker = waker_peer.is_some();
        let mut asleep: Vec<Value> = all.iter().filter(|p| !p.shared && !found.iter().any(|h| h["ip"] == p.ip.as_str()))
            .filter_map(|p| saved.get(&p.ip).map(|s| json!({"name": s["name"], "os": s["os"], "ip": p.ip, "online": false, "wakeable": waker})))
            .collect();
        if let (Some(w), false) = (waker_peer, asleep.is_empty()) {
            let states = self.waker_states_cached(&w.ip);
            for a in &mut asleep {
                a["state_text"] = states.get(a["ip"].as_str().unwrap_or_default()).and_then(|(st, secs)| waker_line(st, *secs)).into();
            }
        }
        found.extend(asleep);
        self.wallpapers(&mut found);
        Ok(Value::Array(found))
    }

    /// Each own PC's `wallpaper` becomes the id of the copy kept here (the card shows that one, also while the PC
    /// sleeps); a PC whose picture changed is fetched in the background and the list sent again. Never for a PC
    /// shared with this account.
    fn wallpapers(self: &Arc<Self>, hosts: &mut [Value]) {
        use crate::wallpaper::{self as wp, Todo};
        let dir = wp::dir();
        let mut fetch = vec![];
        for h in hosts.iter_mut() {
            let theirs = h["wallpaper"].as_str().map(String::from);
            let Some(ip) = h["ip"].as_str().map(String::from).filter(|_| h["shared"] != true) else {
                h["wallpaper"] = Value::Null;
                continue;
            };
            let kept = wp::kept_id(&dir, &ip);
            let todo = wp::todo(theirs.as_deref(), kept.as_deref());
            h["wallpaper"] = kept.filter(|_| todo != Todo::Forget).into();
            match todo {
                Todo::Fetch => fetch.push(ip),
                Todo::Forget => wp::forget(&dir, &ip),
                Todo::Nothing => {}
            }
        }
        if fetch.is_empty() || self.wallpaper_busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let app = self.clone();
        std::thread::spawn(move || {
            let got = fetch.iter().filter(|ip| matches!(app.net.wallpaper(ip, Duration::from_secs(10)), Ok(Some((jpeg, id))) if wp::keep(&dir, ip, &jpeg, &id).is_ok())).count();
            app.wallpaper_busy.store(false, Ordering::SeqCst);
            if got > 0 {
                app.emit("hosts-changed", ());
            }
        });
    }

    /// The copy kept of an own PC's wallpaper, for its card: `{id, url (data:)}`, null if there is none.
    pub fn wallpaper(self: &Arc<Self>, ip: String) -> R {
        use base64::Engine;
        Ok(crate::wallpaper::kept(&crate::wallpaper::dir(), &ip)
            .map_or(Value::Null, |(jpeg, id)| json!({"id": id, "url": format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpeg))})))
    }

    /// The waker's states as last heard; never waits on it. Older than 30 s: one background refresh (same as Android:
    /// a waker answering `ping` with version 2+ also answers `state`).
    fn waker_states_cached(self: &Arc<Self>, ip: &str) -> std::collections::HashMap<String, (String, u64)> {
        let (at, states) = self.waker_cache.lock().unwrap().clone();
        if at.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) && !self.waker_busy.swap(true, Ordering::SeqCst) {
            let (app, ip) = (self.clone(), ip.to_string());
            std::thread::spawn(move || {
                struct Free(Arc<App>); // frees the single-flight flag even if this thread panics
                impl Drop for Free {
                    fn drop(&mut self) {
                        self.0.waker_busy.store(false, Ordering::SeqCst);
                    }
                }
                let _free = Free(app.clone());
                let v2 = app.net.udp(&ip, 9, "ping").ok().and_then(|r| r.strip_prefix(WAKER)?.trim().parse::<u32>().ok()) >= Some(2);
                let fresh = if v2 { waker_states(&app.net.udp(&ip, 9, "state").unwrap_or_default()) } else { Default::default() };
                let text = |m: &std::collections::HashMap<String, (String, u64)>| -> std::collections::BTreeMap<String, Option<String>> {
                    m.iter().map(|(ip, (st, secs))| (ip.clone(), waker_line(st, *secs))).collect()
                };
                let changed = text(&fresh) != text(&app.waker_cache.lock().unwrap().1); // the wording, not the ticking age
                *app.waker_cache.lock().unwrap() = (Some(Instant::now()), fresh);
                drop(_free);
                if changed {
                    app.emit("hosts-changed", ()); // shortcut: the UI may not listen yet; it then picks the states up on its next refresh
                }
            });
        }
        states
    }

    /// Open one of the pages the UI links to (never any other address).
    pub fn open_link(self: &Arc<Self>, url: String) -> R {
        // or a share link out of an invite: checked here again, whatever the page sent
        if !["https://login.tailscale.com/admin/machines", "https://github.com/v7ren/solinear"].contains(&url.as_str()) && paircode::invite_link(&url).is_none() {
            return Err("Not allowed.".into());
        }
        open_url(&url);
        Ok(json!({"ok": true}))
    }

    /// Wake a sleeping host: every waker on the tailnet broadcasts its Wake-on-LAN packet (waker/), then wait
    /// (up to 2 min) for the host to come back online.
    pub fn wake(self: &Arc<Self>, ip: String) -> R {
        let saved = self.cfg.lock().unwrap().get("wake").map(|w| w[&ip].clone()).unwrap_or_default();
        let macs: Vec<String> = saved["macs"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(String::from)).collect();
        let name = saved["name"].as_str().unwrap_or_default().to_string(); // shown on the waker's screen
        crate::activity::log("wake", &name, &ip);
        self.probes.lock().unwrap().remove(&ip); // the host is about to answer: stop backing off
        if macs.is_empty() {
            return Err("Solinear doesn't know this PC's network card yet: connect to it once while it's on.".into());
        }
        let wakers: Vec<_> = self.net.peers()?.into_iter().filter(|p| p.online && p.name.starts_with(WAKER)).collect();
        if wakers.is_empty() {
            return Err("No Solinear Waker is online.".into());
        }
        let sent = wakers.iter().flat_map(|w| macs.iter().map(move |m| (w, m)))
            .filter(|(w, m)| matches!(self.net.udp(&w.ip, 9, format!("wake {m} {name}").trim_end()).as_deref(), Ok("ok" | "busy")))
            .count();
        if sent == 0 {
            return Err("The waker didn't answer.".into());
        }
        let end = Instant::now() + Duration::from_secs(120);
        while Instant::now() < end {
            std::thread::sleep(Duration::from_secs(3));
            if moonlight::agent_info(&*self.net, &ip).is_some() {
                self.probes.lock().unwrap().remove(&ip); // hosts() may have failed on it meanwhile
                return Ok(json!({"ok": true}));
            }
        }
        Err("Sent the wake signal, but the PC didn't come online. Is Wake-on-LAN on, and the PC on a network cable?".into())
    }

    pub fn settings(self: &Arc<Self>) -> R {
        let c = self.cfg.lock().unwrap();
        let s = |k, d: &str| c.get(k).and_then(Value::as_str).unwrap_or(d).to_string();
        let b = |k, d| c.get(k).and_then(Value::as_bool).unwrap_or(d);
        Ok(json!({"quality": s("quality", "auto"), "display_mode": s("display_mode", moonlight::DEFAULT_DISPLAY_MODE),
                  "reverse_scroll": b("reverse_scroll", false), "match_keys": b("match_keys", true),
                  "ai_control": b("ai_control", false), "ai_shell": b("ai_shell", false), "agent_mode": b("agent_mode", false),
                  "agents": crate::acp::detect().iter().map(|a| a.label).collect::<Vec<_>>(),
                  "privacy_blackout": b("privacy_blackout", false), "privacy_lock": b("privacy_lock", false),
                  "notify_connect": b("notify_connect", true), "language": s("language", ""), "theme": s("theme", ""), "open_links": b("open_links", false),
                  "beta_updates": b("beta_updates", false),
                  "experimental_solclient": solclient::on(&c),
                  "inbox": files::inbox(&c).to_string_lossy()}))
    }

    /// The UI's language: "en", "zh-TW", or "" for the system's.
    pub fn set_language(self: &Arc<Self>, lang: String) -> R {
        if !["", "en", "zh-TW"].contains(&lang.as_str()) {
            return Err("Unknown language.".into());
        }
        self.save_cfg(|c| {
            c.insert("language".into(), lang.into());
        });
        self.settings()
    }

    /// The window's look: "light", "dark", or "" to follow the system.
    pub fn set_theme(self: &Arc<Self>, theme: String) -> R {
        if !["", "light", "dark"].contains(&theme.as_str()) {
            return Err("Unknown theme.".into());
        }
        self.save_cfg(|c| {
            c.insert("theme".into(), theme.into());
        });
        self.settings()
    }

    /// "Open links sent from my phone" (off unless turned on).
    pub fn set_open_links(self: &Arc<Self>, enabled: bool) -> R {
        self.save_cfg(|c| {
            c.insert("open_links".into(), enabled.into());
        });
        self.settings()
    }

    /// "Beta updates": updater.rs then also reads the beta release.
    pub fn set_beta_updates(self: &Arc<Self>, enabled: bool) -> R {
        self.save_cfg(|c| {
            c.insert("beta_updates".into(), enabled.into());
        });
        self.settings()
    }

    /// "Experimental: use Solinear's own client (solclient) instead of Moonlight". Not while a stream runs.
    pub fn set_experimental_client(self: &Arc<Self>, on: bool) -> R {
        if switch_blocked(self.session.lock().unwrap().is_some(), self.connecting.load(Ordering::SeqCst)) {
            return Err(DISCONNECT_FIRST.into());
        }
        self.save_cfg(|c| {
            c.insert("experimental_solclient".into(), on.into());
        });
        self.settings()
    }

    /// Pick the folder files from other devices are saved to.
    pub fn choose_inbox(self: &Arc<Self>) -> R {
        if let Some(dir) = files::pick(true).into_iter().next() {
            self.save_cfg(|c| {
                c.insert("inbox".into(), dir.into());
            });
        }
        self.settings()
    }

    /// Send files/folders to the device at `ip` (in the background; toasts say how it went).
    pub fn send_files(self: &Arc<Self>, ip: String, name: String, paths: Vec<String>) -> R {
        let list = files::walk(&paths);
        if list.is_empty() {
            return Err("Nothing to send there.".into());
        }
        let (app, count) = (self.clone(), list.len());
        std::thread::spawn(move || {
            let n = list.len();
            let what = if n == 1 { list[0].1.clone() } else { format!("{n} files") };
            app.toast(&format!("Sending {what} to {name}…"));
            let post = |b: Value| match app.net.agent("POST", &ip, "/file/put", Some(b), Duration::from_secs(60))? {
                (200, v) => Ok(v),
                (404, _) => Err(format!("{name}'s Solinear is too old to receive files: update it.")),
                (_, v) => Err(v["error"].as_str().unwrap_or("refused").to_string()),
            };
            let last = Mutex::new(std::time::Instant::now());
            let progress = |done: u64, total: u64| {
                let mut t = last.lock().unwrap();
                if t.elapsed() > Duration::from_millis(300) || done == total {
                    *t = std::time::Instant::now();
                    app.emit("transfer", json!({"ip": ip, "done": done, "total": total}));
                }
            };
            match files::send(&list, &moonlight::hostname(), &post, &progress) {
                Ok(_) => app.toast(&format!("Sent {what} to {name}")),
                Err(e) => app.toast(&format!("Couldn't send to {name}: {e}")),
            }
            app.emit("transfer", json!({"ip": ip, "done": 0, "total": 0}));
        });
        Ok(json!({"ok": true, "files": count}))
    }

    /// The picker, then send_files. `folder`: pick one folder instead of files.
    pub fn pick_and_send(self: &Arc<Self>, ip: String, name: String, folder: bool) -> R {
        let paths = files::pick(folder);
        if paths.is_empty() {
            return Ok(json!({"ok": false})); // cancelled
        }
        self.send_files(ip, name, paths)
    }

    /// While streaming: keep this device's clipboard text and the host's the same, both ways. Stops with the
    /// stream, or at once if the host's Solinear can't (an older version).
    fn clip_loop(self: &Arc<Self>, id: u64, ip: String) {
        let app = self.clone();
        std::thread::spawn(move || {
            let remote = |app: &Arc<App>| match app.net.agent("POST", &ip, "/clip/get", Some(json!({})), Duration::from_secs(5)) {
                Ok((200, v)) => Ok(v["text"].as_str().map(clipboard::norm)),
                Ok((404 | 403, _)) => Err(()), // an older host, or a guest who may not use its clipboard
                _ => Ok(None),           // a hiccup: try again next round
            };
            let mut last_local = clipboard::get().map(|t| clipboard::norm(&t));
            let Ok(mut last_remote) = remote(&app) else { return };
            loop {
                std::thread::sleep(Duration::from_millis(700));
                if !app.session.lock().unwrap().as_ref().is_some_and(|s| s.id == id) {
                    return;
                }
                let local = clipboard::get().map(|t| clipboard::norm(&t));
                if local.is_some() && local != last_local {
                    last_local = local.clone();
                    let text = local.unwrap_or_default();
                    if Some(&text) != last_remote.as_ref() && text.len() <= clipboard::MAX {
                        let _ = app.net.agent("POST", &ip, "/clip/set", Some(json!({"text": text})), Duration::from_secs(5));
                        last_remote = Some(text);
                    }
                }
                let Ok(r) = remote(&app) else { return };
                if r.is_some() && r != last_remote {
                    last_remote = r.clone();
                    let text = r.unwrap_or_default();
                    if Some(&text) != last_local.as_ref() && clipboard::set(&text) {
                        last_local = Some(text);
                    }
                }
            }
        });
    }

    /// Whether AI agents on the owner's other devices may use this computer (control.rs); commands need both.
    pub fn set_ai(self: &Arc<Self>, control: bool, shell: bool) -> R {
        self.save_cfg(|c| {
            c.insert("ai_control".into(), control.into());
            c.insert("ai_shell".into(), (control && shell).into());
        });
        self.settings()
    }

    /// How AI apps on this computer connect to Solinear (mcp.rs): the block to paste, and whether Claude Code is here.
    pub fn ai_setup(self: &Arc<Self>) -> R {
        let exe = std::env::current_exe().map_err(err)?;
        Ok(json!({"claude": crate::acp::which("claude").is_some(), "config": crate::mcp::setup_json(&exe.to_string_lossy())}))
    }

    /// Add Solinear to this user's Claude Code; `new` false = it was there already.
    pub fn ai_add_claude(self: &Arc<Self>) -> R {
        let claude = crate::acp::which("claude").ok_or("Claude Code isn't installed on this computer.")?;
        let exe = std::env::current_exe().map_err(err)?;
        let mut c = Command::new(claude);
        c.args(crate::mcp::claude_args(&exe.to_string_lossy())).stdin(std::process::Stdio::null());
        let out = store::quiet(&mut c).output().map_err(err)?;
        let said = [out.stderr, out.stdout].map(|b| String::from_utf8_lossy(&b).into_owned()).join("\n");
        Ok(json!({"new": crate::mcp::claude_added(out.status.success(), &said)?}))
    }

    // --- "Ask my phone first" (item 20): the host's own UI only ---
    fn save_approvals(&self) {
        let (ask, ap) = (self.approvals.ask(), self.approvals.approver());
        self.save_cfg(|c| {
            c.insert("approve_ask".into(), ask.into());
            match ap {
                Some(a) => c.insert("approver".into(), json!({"pubkey": a.pubkey, "device": a.device})),
                None => c.remove("approver"),
            };
        });
    }

    pub fn approve_state(self: &Arc<Self>) -> R {
        Ok(self.approvals.view(Instant::now()))
    }

    pub fn approve_set(self: &Arc<Self>, ask: bool) -> R {
        self.approvals.set_ask(ask);
        self.save_approvals();
        self.approve_state()
    }

    /// The person at this PC accepts or refuses the phone that asked to become the approver.
    pub fn approve_enrol(self: &Arc<Self>, accept: bool) -> R {
        self.approvals.confirm_enrol(accept, Instant::now());
        self.save_approvals();
        self.approve_state()
    }

    pub fn approve_remove(self: &Arc<Self>) -> R {
        self.approvals.remove_approver();
        self.save_approvals();
        self.approve_state()
    }

    /// Allow or deny a waiting request from this PC (no signature: the person is here).
    pub fn approve_decide(self: &Arc<Self>, id: String, allow: bool) -> R {
        let hooks = HostHooks { app: self.clone(), name: String::new(), ai_noticed: Mutex::new(Some(Instant::now())) };
        self.approvals.answer(&id, allow, None, Instant::now(), Arc::new(hooks)).map_err(|(_, e)| e.to_string())?;
        self.approve_state()
    }

    /// Agent mode (acp/): the owner's phone may hand this computer a task for an AI agent already installed here.
    /// Only this window can change it (not `save_settings`, not the agent endpoint). Switching off stops a running task.
    pub fn set_agent_mode(self: &Arc<Self>, enabled: bool) -> R {
        self.save_cfg(|c| {
            c.insert("agent_mode".into(), enabled.into());
        });
        if !enabled {
            crate::acp::task::global().stop();
        }
        self.settings()
    }

    /// The Advanced page's picks: only the keys the user set (see quality::ADV_KEYS).
    pub fn advanced(self: &Arc<Self>) -> R {
        let c = self.cfg.lock().unwrap();
        Ok(Value::Object(quality::ADV_KEYS.iter().filter_map(|k| Some((k.to_string(), c.get(*k)?.clone()))).collect()))
    }

    /// Replace the picks with `adv` (unknown keys and nulls dropped); `{}` is "Reset to defaults".
    pub fn save_advanced(self: &Arc<Self>, adv: Value) -> R {
        self.save_cfg(|c| {
            for k in quality::ADV_KEYS {
                match adv.get(k).filter(|v| !v.is_null()) {
                    Some(v) => c.insert(k.into(), v.clone()),
                    None => c.remove(k),
                };
            }
        });
        self.advanced()
    }

    pub fn save_settings(self: &Arc<Self>, quality: String, display_mode: String, reverse_scroll: bool, match_keys: bool,
                         privacy_blackout: bool, privacy_lock: bool, notify_connect: bool) -> R {
        self.save_cfg(|c| {
            c.insert("privacy_blackout".into(), privacy_blackout.into());
            c.insert("privacy_lock".into(), privacy_lock.into());
            c.insert("notify_connect".into(), notify_connect.into());
            c.insert("quality".into(), quality.into());
            c.insert("display_mode".into(), display_mode.into());
            c.insert("reverse_scroll".into(), reverse_scroll.into());
            c.insert("match_keys".into(), match_keys.into());
        });
        self.settings()
    }

    fn fail(msg: &str) -> R {
        Ok(json!({"ok": false, "error": msg}))
    }

    fn cancelled() -> R {
        Ok(json!({"ok": false, "cancelled": true, "error": "Cancelled."}))
    }

    fn cancelled_since(&self, cancels: u64, run: Option<u64>) -> bool {
        self.cancels.load(Ordering::SeqCst) != cancels || run.is_some_and(|r| r <= self.cancelled_run.load(Ordering::SeqCst))
    }

    /// What a starting stream is doing, for the card that started it ("play-stage": {ip, text, run}).
    fn stage(&self, ip: &str, run: Option<u64>, text: &str) {
        crate::diag::note_stage(text);
        self.emit("play-stage", json!({"ip": ip, "text": text, "run": run}));
    }

    pub fn diagnostics(self: &Arc<Self>) -> R {
        Ok(Value::String(crate::diag::text(self)))
    }

    pub fn server_ref(&self) -> Arc<apollo::Server> {
        self.server.clone()
    }

    pub fn play(self: &Arc<Self>, ip: String, name: String, screen: Option<String>, run: Option<u64>) -> R {
        crate::diag::begin();
        drop(self.ending.lock().unwrap_or_else(std::sync::PoisonError::into_inner)); // a Disconnect still ending the old stream finishes first
        if self.ending_hosts.pending() {
            self.stage(&ip, run, "Ending the previous session…"); // solclient's quit takes ~11 s; one forwarder serves every host, so all Plays wait
            self.ending_hosts.wait(solclient::QUIT_LIMIT + Duration::from_secs(4));
        }
        self.connecting.fetch_add(1, Ordering::SeqCst);
        let _busy = Busy(&self.connecting); // counts down even if play_inner panics
        let r = self.play_inner(ip, &name, screen, run);
        crate::diag::record(&name, &match &r {
            Ok(v) if v["ok"] == false => v["error"].as_str().unwrap_or("failed").to_string(),
            Ok(_) => "ok".into(),
            Err(e) => e.clone(),
        });
        r
    }

    fn play_inner(self: &Arc<Self>, ip: String, name: &str, screen: Option<String>, run: Option<u64>) -> R {
        let net = &*self.net;
        let cancels = self.cancels.load(Ordering::SeqCst);
        let cancelled = || self.cancelled_since(cancels, run);
        // solclient or Moonlight for this one connection; a fallback clears it for this connection only
        let mut own = {
            let (own, note) = solclient::choose(&self.cfg.lock().unwrap());
            if let Some(m) = note {
                self.toast(&m);
            }
            own
        };
        let shared = net.peers().ok().and_then(|ps| ps.into_iter().find(|p| p.ip == ip)).is_some_and(|p| p.shared);
        self.stage(&ip, run, "Checking the PC is hosting");
        // 15 s: a cold relayed path can take several seconds to its first answer
        // a transport error (the helper's 502 too) is tried again; any answer, a 403 as well, is final
        let (code, body) = retry(3, Duration::from_secs(2), || net.agent("GET", &ip, "/info", None, Duration::from_secs(15)))
            .unwrap_or_else(|e| (0, json!({"error": e})));
        if let Some(e) = crate::diag::precheck(code, &body, name, shared) {
            return Self::fail(&e);
        }
        let screen = screen.filter(|_| !shared); // a guest can't make the host switch screens
        if shared {
            // before anything reaches the host's streaming server: its owner is asked, up to a minute
            self.stage(&ip, run, "Waiting for the owner to let you in");
            match net.agent("POST", &ip, "/session", Some(json!({"client": moonlight::hostname()})), Duration::from_secs(75)) {
                Ok((200, _)) => {}
                Ok((404, _)) => return Self::fail("That PC's Solinear is too old for guests."),
                Ok((_, v)) => return Self::fail(v["error"].as_str().unwrap_or("The owner didn't let you in.")),
                Err(e) => { crate::diag::note_detail(&e); return Self::fail("Couldn't reach that PC. Check that it's on and signed in to Tailscale, then try again."); }
            }
        }
        if cancelled() {
            return Self::cancelled();
        }
        // one forwarder serves one host: pointing it at this one would black out a stream running on another
        let other = self.session.lock().unwrap().take_if(|s| s.ip != ip);
        if let Some(mut old) = other {
            let _ = old.child.kill();
            self.emit("session-changed", ());
        }
        self.stage(&ip, run, "Reaching the PC");
        let addr = match retry(3, Duration::from_secs(2), || net.connect(&ip)) {
            Ok(a) => a,
            Err(e) => { crate::diag::note_detail(&e); return Self::fail(&format!("Couldn't reach that PC: {e}")); }
        };
        self.stage(&ip, run, "Waiting for the PC's streaming server");
        if !moonlight::wait_for_server(&addr, Duration::from_secs(20)) {
            return Self::fail("That PC's streaming server isn't answering. Is Solinear open on it?");
        }
        if cancelled() {
            return Self::cancelled();
        }
        // twice at most: solclient that cannot pair hands this one connection to Moonlight (the second turn)
        for _ in 0..2 {
            self.stage(&ip, run, "Checking this device is paired");
            let asked = Instant::now();
            // once more after a quick no: a hiccup is not "unpaired"
            if moonlight::is_paired(&addr, own) || (asked.elapsed() <= Duration::from_secs(15) && moonlight::is_paired(&addr, own)) {
                break;
            }
            if cancelled() {
                return Self::cancelled();
            }
            self.stage(&ip, run, "Pairing with the PC");
            let res = moonlight::pair(net, &ip, &addr, own);
            match solclient::after_pairing(own, &res) {
                solclient::AfterPairing::Go => break,
                solclient::AfterPairing::Fail => {
                    return match res {
                        Err(e) => Self::fail(&e),
                        _ => Self::fail("Couldn't pair with that PC. Is Solinear open on it?"),
                    };
                }
                solclient::AfterPairing::FallBack => {}
            }
            own = false;
            self.toast(&solclient::fallback_message(&res.err().unwrap_or_else(|| "it could not pair".into())));
            // the failed pairing's /cancel may have restarted the host's server
            std::thread::sleep(Duration::from_secs(1));
            if !moonlight::wait_for_server(&addr, Duration::from_secs(20)) {
                return Self::fail("That PC's streaming server isn't answering. Is Solinear open on it?");
            }
        }
        if cancelled() {
            return Self::cancelled();
        }
        let cfg = self.cfg.lock().unwrap().clone();
        self.stage(&ip, run, "Setting up the keyboard");
        moonlight::match_keys(net, &ip, &addr, cfg.get("match_keys").and_then(Value::as_bool).unwrap_or(true), shared);
        let info = moonlight::agent_info(net, &ip).unwrap_or(Value::Null);
        let screens = screens::from_info(&info);
        let chosen = screen.as_ref().and_then(|id| screens.iter().find(|s| &s.id == id))
            .or_else(|| screens.iter().find(|s| s.primary)).or(screens.first()).cloned();
        // an older host can only switch live, once the stream is up (see below)
        let live = chosen.as_ref().filter(|c| screen.is_some() && screens::live_only(&c.id) && !c.primary)
            .and_then(|c| screens.iter().position(|s| s.id == c.id)).filter(|n| *n < 12);
        if let (Some(_), Some(c)) = (&screen, chosen.as_ref().filter(|c| !screens::live_only(&c.id))) {
            self.stage(&ip, run, "Switching screens");
            // a POST that failed or timed out may still have restarted the host: wait for a real answer in every case
            let settled = matches!(moonlight::agent_post(net, &ip, "/screen", json!({"id": c.id})), Ok((200, v)) if v["restarted"] != true);
            if !settled {
                std::thread::sleep(Duration::from_secs(1));
            }
            if !settled && !moonlight::wait_for_serverinfo(&addr, Duration::from_secs(30), &cancelled) {
                if cancelled() {
                    return Self::cancelled();
                }
                return Self::fail("That PC's streaming server isn't answering after the screen switch. Try again in a moment.");
            }
        }
        let mut opts = moonlight::default_opts(&cfg, chosen.as_ref());
        opts.alt_tab_vk = moonlight::alt_tab_vk(info["os"].as_str().unwrap_or("windows"),
                                                cfg.get("match_keys").and_then(Value::as_bool).unwrap_or(true));
        // never more frames than the host's screen makes: past that a Mac's encoder falls behind and ignores
        // keyframe requests ("Encoder did not produce IDR frame"), so the picture flashes. The toolbar's fps overrides.
        match chosen.as_ref().map_or(0, |c| c.hz) {
            0 if info["os"] == "mac" => opts.fps = opts.fps.min(120), // an older Mac host that doesn't say
            0 => {}
            hz => opts.fps = opts.fps.min(hz),
        }
        let (direct, ms) = self.path_of(&ip);
        let cap = quality::path_cap(direct, ms);
        quality::set_cap(cap); // a fresh Play starts at full, up to what this path carried
        if cap > 0 && opts.quality == "sharper" {
            opts.quality = "auto".into(); // most fatal drops in the logs were "sharper" streams on a slow path
        }
        let mut slot = self.session.lock().unwrap();
        if cancelled() {
            return Self::cancelled(); // checked under the lock: Disconnect can't slip in between here and the stream
        }
        if let Some(mut old) = slot.take() {
            let _ = old.child.kill();
        }
        self.stage(&ip, run, "Opening the stream");
        let started = std::time::SystemTime::now();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (child, ctl) = moonlight::stream(&addr, &opts, direct, own, self.line_handler(id)).map_err(err)?;
        let in_stream_toolbar = ctl.is_some();
        *slot = Some(Session {
            id, ip, addr, name: name.to_string(), os: info["os"].as_str().unwrap_or("windows").into(), screens,
            current_screen: chosen.map(|c| c.id).unwrap_or_default(), opts, child, ctl,
            stage: in_stream_toolbar.then(|| "Opening the stream".to_string()),
            gaming: false, errored: false, tries: 0, streamed: false, shared, busy: false, quit_pending: false, ended: false, launched: false, own,
        });
        drop(slot);
        if let Some(n) = live {
            // shortcut: position n in the host's list is assumed to be its server's F<n+1> display (true for
            // Windows' usual monitor order); upgrade the host to the new app for exact ids
            let app = self.clone();
            std::thread::spawn(move || {
                let up = match app.session.lock().unwrap().as_ref() {
                    Some(s) if s.id == id => s.ctl.as_ref().map(|c| c.connected()),
                    _ => return,
                };
                if let Some(up) = up {
                    // straight into the stream once it's up: no key presses, no window focus
                    if moonlight::wait_connected(&up, Duration::from_secs(60)) {
                        if let Some(s) = app.session.lock().unwrap().as_mut().filter(|s| s.id == id) {
                            let _ = s.ctl.as_mut().map(|c| c.send(&format!("screen {}", n + 1)));
                        }
                    }
                    return;
                }
                // keys pressed before the video arrives are lost: wait for it (about 5s, longer while pairing)
                if !moonlight::wait_until_streaming(started, Duration::from_secs(60)) {
                    return;
                }
                for _ in 0..5 {
                    std::thread::sleep(Duration::from_secs(1));
                    let pid = match app.session.lock().unwrap().as_ref() {
                        Some(s) if s.id == id => s.child.id(),
                        _ => return,
                    };
                    if moonlight::send_combo(pid, &format!("f{}", n + 1)).is_ok() {
                        return;
                    }
                }
            });
        }
        // solclient has no in-stream toolbar on the Mac: it gets the floating one
        let in_stream = MAC && self.session.lock().unwrap().as_ref().is_some_and(|s| s.id == id && s.ctl.as_ref().is_some_and(|c| c.piped()));
        if !in_stream {
            self.spawn_overlay(false); // the floating toolbar window (and a stock Moonlight's only one)
        }
        let ip_now = self.session.lock().unwrap().as_ref().filter(|s| s.id == id).map(|s| s.ip.clone());
        if let Some(ip) = ip_now {
            self.clip_loop(id, ip);
        }
        let app = self.clone();
        let opened = Instant::now();
        std::thread::spawn(move || {
            let a = app.clone();
            app.watch_session(id, opened, &moonlight_pairing, &quit_own, &|s, path| a.respawn(s, path, false));
        });
        self.emit("session-changed", ());
        self.sync_tray_session();
        Ok(json!({"ok": true, "error": null}))
    }

    /// Watches stream `id` once a second until the session ends: a solclient that never shows a picture hands the
    /// connection to Moonlight (`pair` makes sure Moonlight is paired); a stream that ended is reconnected or the session closed.
    /// `quit` ends solclient's host session first (killing it leaves that running); `start` starts Moonlight's stream.
    fn watch_session(self: &Arc<Self>, id: u64, opened: Instant, pair: &dyn Fn(&dyn Net, &str, &str) -> Result<bool, String>,
                     quit: &dyn Fn(&str), start: &dyn Fn(&mut Session, (bool, Option<f64>)) -> Result<(), String>) {
        let app = self;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let mut g = app.session.lock().unwrap();
            let Some(s) = g.as_mut().filter(|s| s.id == id) else { break };
            if s.busy {
                continue;
            }
            if s.own && s.ended {
                // the window is closed and the stream stopped: back to the device list now; the client finishes the host's quit by itself
                let Some(old) = g.take() else { break };
                app.end_in_background(move || solclient::reap(old.child, solclient::QUIT_LIMIT));
                drop(g);
                app.session_over();
                break;
            }
            let exit = s.child.try_wait().ok().flatten();
            if solclient::watch(s.own, s.streamed, exit.map(|e| e.success()), opened.elapsed()) == solclient::Watch::FallBack {
                // solclient never showed a picture: this connection goes to Moonlight
                let was_running = exit.is_none() && s.launched; // a client that never started the host's session leaves nothing to quit
                s.quit_pending = was_running;
                let _ = s.child.kill();
                let _ = s.child.wait();
                s.busy = true; // like toolbar_switch_screen: the lock is free while Moonlight pairs
                s.errored = false;
                let (ip, addr) = (s.ip.clone(), s.addr.clone());
                drop(g);
                app.toast(&solclient::fallback_message("it showed no picture"));
                if was_running {
                    // only a client we killed: one that exited by itself has already ended its host session (it quits on every way out)
                    {
                        let _ending = app.ending_hosts.begin(); // a Play the user starts meanwhile waits; Moonlight starts below, after the quit
                        if app.session_is(id) {
                            app.toast("Ending the previous session…"); // the host takes ~11 s: say why nothing happens yet
                            quit(&moonlight::addr(&addr)); // bounded; its error is of no use here
                        }
                        if let Some(s) = app.session.lock().unwrap().as_mut().filter(|s| s.id == id) {
                            s.quit_pending = false; // done: a Disconnect after this must not quit again
                        }
                    }
                    if !app.session_is(id) {
                        break; // Disconnect came meanwhile
                    }
                }
                let paired = pair(&*app.net, &ip, &addr);
                let path = if matches!(paired, Ok(true)) { app.path_of(&ip) } else { (false, None) };
                g = app.session.lock().unwrap();
                let Some(s) = g.as_mut().filter(|s| s.id == id) else { break };
                s.busy = false;
                s.own = false;
                let started = match paired {
                    Ok(true) => start(s, path),
                    Ok(false) => Err("couldn't pair with that PC".to_string()),
                    Err(e) => Err(e),
                };
                if started.is_ok() {
                    if s.ctl.is_none() {
                        s.stage = None; // stock Moonlight reports no stages: nothing else would clear it
                    }
                    let bundled = s.ctl.as_ref().is_some_and(|c| c.piped());
                    drop(g);
                    if MAC && bundled {
                        if let Some(mut o) = app.overlay.lock().unwrap().take() {
                            let _ = o.kill(); // the bundled Moonlight draws its own toolbar
                        }
                    }
                    continue;
                }
                if let Err(e) = started {
                    app.toast(&moonlight_failed(&e));
                }
                app.end_session(g);
                break;
            }
            if exit.is_none() {
                continue;
            }
            if s.own && s.launched && !s.ended && !s.errored {
                // the client's stderr reader can lag behind its exit: let a last "error" or "ended" line arrive before deciding it was killed
                drop(g);
                std::thread::sleep(Duration::from_millis(200));
                g = app.session.lock().unwrap();
            }
            let Some(s) = g.as_mut().filter(|s| s.id == id) else { break };
            if s.busy || s.child.try_wait().ok().flatten().is_none() {
                continue; // a reconnect or screen switch took over during the pause: this exit is not the stream's end (the pause runs once per exit)
            }
            let killed = !s.errored; // before the respawn below resets it: a client that errored has done its own quit (and sends none when the host ended the stream)
            if let Some(wait) = moonlight::reconnect_delay(s.errored, s.tries) {
                s.tries += 1;
                s.errored = false;
                s.stage = Some(format!("Reconnecting ({}/{})", s.tries, moonlight::RECONNECTS));
                let (ip, addr) = (s.ip.clone(), s.addr.clone());
                drop(g);
                app.emit("session-changed", ());
                std::thread::sleep(wait);
                // after a helper restart the forwarding is gone: rebuild it, then wait for the host's server to answer
                if !app.session_is(id) {
                    break;
                }
                let _ = app.net.connect(&ip);
                for _ in 0..10 {
                    if !app.session_is(id) || moonlight::wait_for_server(&addr, Duration::from_secs(3)) {
                        break;
                    }
                }
                let path = app.path_of(&ip);
                g = app.session.lock().unwrap();
                let Some(s) = g.as_mut().filter(|s| s.id == id) else { break }; // the user ended or replaced it meanwhile
                if app.respawn(s, path, true).is_ok() {
                    continue;
                }
            }
            // a client that started the host's session and was killed (no "stream ended", no "error") never quit it: do that now, as End does
            if killed && g.as_ref().is_some_and(|s| s.own && s.launched && !s.ended) {
                let addr = moonlight::addr(&g.as_ref().map(|s| s.addr.clone()).unwrap_or_default());
                let _ending = app.ending_hosts.begin(); // held until the quit is done: a Play started meanwhile waits
                *g = None;
                drop(g);
                app.session_over(); // back to the device list at once
                quit(&addr);
                app.disconnect_if_idle();
                break;
            }
            app.end_session(g);
            break;
        }
    }

    /// The stream is over: drop the session and tell the UI.
    fn end_session(self: &Arc<Self>, mut g: std::sync::MutexGuard<'_, Option<Session>>) {
        *g = None;
        drop(g);
        self.net.disconnect();
        self.session_over();
    }

    /// The session is already out of the slot: tell the UI.
    fn session_over(self: &Arc<Self>) {
        self.emit("stream-ended", ()); // the toolbar window closes itself on this
        self.emit("session-changed", ());
        self.sync_tray_session();
    }

    // --- toolbar ---
    fn with_session<T>(&self, f: impl FnOnce(&mut Session) -> Result<T, String>) -> Result<T, String> {
        f(self.session.lock().unwrap().as_mut().ok_or("No stream is running.")?)
    }

    fn info_of(s: &Session) -> Value {
        json!({"name": s.name, "ip": s.ip, "os": s.os, "shared": s.shared, "screens": s.screens, "current_screen": s.current_screen, "gaming": s.gaming,
               "rect": moonlight::window_rect(s.child.id()),
               "opts": {"quality": s.opts.quality, "size": size_text(s.opts.size), "fps": s.opts.fps,
                        "hdr": s.opts.hdr, "display_mode": s.opts.display_mode, "reverse_scroll": s.opts.reverse_scroll}})
    }

    pub fn toolbar_info(self: &Arc<Self>) -> R {
        self.with_session(|s| Ok(Self::info_of(s)))
    }

    pub fn toolbar_combo(self: &Arc<Self>, key: String) -> R {
        self.with_session(|s| match s.ctl.as_mut() {
            Some(c) => c.send(&moonlight::ctl_command(&key).ok_or("unknown key")?),
            None => moonlight::send_combo(s.child.id(), &key),
        })?;
        Ok(json!({"ok": true}))
    }

    fn session_is(&self, id: u64) -> bool {
        self.session.lock().unwrap().as_ref().is_some_and(|s| s.id == id)
    }

    /// The path to `ip` (direct?, round trip ms): slow, so never asked under the session lock.
    fn path_of(&self, ip: &str) -> (bool, Option<f64>) {
        quality::settle(|| self.net.ping(ip), Duration::from_secs(1))
    }

    /// Restart the stream with the session's (already updated) options, on `path` (see path_of). `retry`: the
    /// stream dropped on an error, so it asks for less (half per try); any other restart starts at full again.
    fn respawn(self: &Arc<Self>, s: &mut Session, path: (bool, Option<f64>), retry: bool) -> Result<(), String> {
        let _ = s.child.kill();
        let _ = s.child.wait();
        let (direct, ms) = path;
        quality::set_cap(quality::path_cap(direct, ms));
        if retry { // halved once per try in a row; `tries` starts over once a stream is healthy
            let full = quality::bitrate_kbps(s.opts.size.0, s.opts.size.1, s.opts.fps, direct, &s.opts.quality);
            quality::set_cap((0..s.tries).fold(full, |k, _| quality::halve(k)));
        }
        (s.child, s.ctl) = moonlight::stream(&s.addr, &s.opts, direct, s.own, self.line_handler(s.id)).map_err(err)?;
        s.ended = false;
        s.launched = false; // the new client says it again
        Ok(())
    }

    pub fn toolbar_reconnect(self: &Arc<Self>, quality: Option<String>, size: Option<String>, fps: Option<u32>,
                             hdr: Option<bool>, display_mode: Option<String>, reverse_scroll: Option<bool>) -> R {
        if let Some(r) = reverse_scroll {
            self.save_cfg(|c| {
                c.insert("reverse_scroll".into(), r.into()); // also the default for later streams from here
            });
        }
        let ip = self.with_session(|s| Ok(s.ip.clone()))?;
        let path = self.path_of(&ip);
        let mut g = self.session.lock().unwrap();
        let s = g.as_mut().filter(|s| s.ip == ip).ok_or("No stream is running.")?;
        let o = &mut s.opts;
        o.quality = quality.unwrap_or(o.quality.clone());
        o.size = size.as_deref().and_then(parse_size).unwrap_or(o.size);
        o.fps = fps.unwrap_or(o.fps);
        o.hdr = hdr.unwrap_or(o.hdr);
        o.display_mode = display_mode.unwrap_or(o.display_mode.clone());
        o.reverse_scroll = reverse_scroll.unwrap_or(o.reverse_scroll);
        self.respawn(s, path, false)?;
        Ok(Self::info_of(s))
    }

    pub fn toolbar_switch_screen(self: &Arc<Self>, id: String) -> R {
        // held throughout, so the session watcher doesn't see the old stream die and end the session
        let mut g = self.session.lock().unwrap();
        let s = g.as_mut().ok_or("No stream is running.")?;
        if s.shared {
            return Err("Guests can't switch screens.".into());
        }
        let screen = s.screens.iter().find(|x| x.id == id).ok_or("Unknown screen.")?.clone();
        if s.current_screen == id {
            return Ok(Self::info_of(s)); // already showing: never restart the stream for nothing
        }
        // Same size as the screen being streamed: the host's server switches live on Ctrl+Alt+Shift+F<n>, no restart.
        // shortcut: n = position in the host's list, assumed to match its DXGI order (see screens::list)
        let cur = s.screens.iter().find(|x| x.id == s.current_screen);
        let slot = s.screens.iter().position(|x| x.id == id).filter(|n| *n < 12);
        if let (Some(cur), Some(n)) = (cur, slot) {
            // older hosts (no /screen) can only switch live, whatever the size
            // solclient has no live switch: same-size screens restart it through /screen like the others
            if cur.id != id && !s.own && ((cur.w, cur.h) == (screen.w, screen.h) || screens::live_only(&id)) {
                match s.ctl.as_mut() {
                    Some(c) => c.send(&format!("screen {}", n + 1))?,
                    None => moonlight::send_combo(s.child.id(), &format!("f{}", n + 1))?,
                }
                s.current_screen = id;
                return Ok(Self::info_of(s));
            }
        }
        if screens::live_only(&id) {
            return Err("That PC can switch only its first 12 screens.".into()); // older host: no /screen to fall back to
        }
        let _ = s.child.kill(); // the host's server restarts on a screen change and would drop it anyway
        s.busy = true; // the watcher must not take the dead child for a drop while the lock is free
        let (sid, ip, addr) = (s.id, s.ip.clone(), s.addr.clone());
        drop(g);
        let moved = (|| -> Result<(bool, Option<f64>), String> {
            let (code, v) = moonlight::agent_post(&*self.net, &ip, "/screen", json!({"id": id}))?;
            if code != 200 {
                return Err(v["error"].as_str().unwrap_or("The host refused.").to_string());
            }
            if v["restarted"] == true {
                std::thread::sleep(Duration::from_secs(1));
                moonlight::wait_for_server(&addr, Duration::from_secs(20));
            }
            Ok(self.path_of(&ip))
        })();
        let mut g = self.session.lock().unwrap();
        let s = g.as_mut().filter(|s| s.id == sid).ok_or("The stream ended.")?; // the user ended it meanwhile
        s.busy = false;
        let path = moved?;
        let (cw, ch, _) = quality::screen();
        s.opts.size = quality::fit(screen.w, screen.h, cw, ch);
        s.current_screen = id;
        self.respawn(s, path, false)?;
        Ok(Self::info_of(s))
    }

    pub fn toolbar_action(self: &Arc<Self>, name: String) -> R {
        let ip = self.with_session(|s| if s.shared { Err("Not available on a PC shared with you.".to_string()) } else { Ok(s.ip.clone()) })?;
        let (code, v) = moonlight::agent_post(&*self.net, &ip, "/action", json!({"action": name}))?;
        if code != 200 {
            return Err(v["error"].as_str().unwrap_or("The host refused.").into());
        }
        Ok(v)
    }

    /// A device card's menu: restart, shut down or sleep a host, no stream needed.
    pub fn host_action(self: &Arc<Self>, ip: String, name: String) -> R {
        if self.net.peers().ok().and_then(|ps| ps.into_iter().find(|p| p.ip == ip)).is_some_and(|p| p.shared) {
            return Err("Not available on a PC shared with you.".into());
        }
        let (code, v) = moonlight::agent_post(&*self.net, &ip, "/action", json!({"action": name}))?;
        if code != 200 {
            return Err(v["error"].as_str().unwrap_or("The host refused.").into());
        }
        Ok(v)
    }

    /// "Do it for me": one /agent/<op> call to an owned PC's agent (start, events, reply, permission, cancel).
    /// Permission questions come back as events to whoever polls them, so the desktop gets them like the phone does.
    pub fn agent_call(self: &Arc<Self>, ip: String, op: String, body: Value) -> R {
        let mut body = agent_body(&op, &body)?;
        agent_target(self.net.peers(), &ip)?;
        if op == "start" {
            body["device"] = moonlight::hostname().into();
        }
        // events is a long poll (the host waits up to 25 s)
        let (code, v) = self.net.agent("POST", &ip, &format!("/agent/{op}"), Some(body), Duration::from_secs(32))?;
        match code {
            200 => Ok(v),
            403 | 404 | 409 => Err(format!("{code}:{}", v["error"].as_str().unwrap_or("The host refused."))),
            _ => Err(v["error"].as_str().unwrap_or("The host refused.").into()),
        }
    }

    pub fn toolbar_end(self: &Arc<Self>) -> R {
        self.end_with(Arc::new(quit_own))
    }

    /// `quit` ends a solclient session on the host (called with the target address, only for a session that uses it).
    fn end_with(self: &Arc<Self>, quit: Arc<dyn Fn(&str) + Send + Sync>) -> R {
        self.cancels.fetch_add(1, Ordering::SeqCst);
        let mut ending = Some(self.ending.lock().unwrap_or_else(std::sync::PoisonError::into_inner)); // a Play started meanwhile waits (see play)
        let mut g = self.session.lock().unwrap();
        let old = g.take();
        match old {
            Some(mut s) if s.own => {
                // a client that already exited ended its own host session; only one we kill gets a quit
                // a child that looks gone but never said "stream ended" or "error" was killed (the watcher has not noticed yet): its host session runs
                let running = s.child.try_wait().ok().flatten().is_none() || s.quit_pending || (s.launched && !s.ended && !s.errored);
                let _ = s.child.kill();
                drop(g);
                ending = None; // the quit (up to QUIT_LIMIT) runs in the background: any Play waits for it (one forwarder serves every host)
                if running {
                    let addr = moonlight::addr(&s.addr);
                    self.end_in_background(move || quit(&addr));
                } else {
                    self.net.disconnect();
                }
            }
            Some(mut s) => {
                // Moonlight: the session lock stays held through net.disconnect, as it always did
                let _ = s.child.kill();
                self.net.disconnect();
                drop(g);
            }
            None => drop(g),
        }
        drop(ending);
        self.emit("session-changed", ());
        self.sync_tray_session();
        Ok(json!({"ok": true}))
    }

    /// Runs `work` (a solclient quit or waiting for its client) for the session that just left the UI, then closes the
    /// forwarding unless something else uses it by then. Every Play waits for all of this (see play): the helper has one
    /// forwarder for all hosts. The guard is dropped after the disconnect, and also if `work` panics.
    fn end_in_background(self: &Arc<Self>, work: impl FnOnce() + Send + 'static) {
        let done = self.ending_hosts.begin();
        let app = self.clone();
        std::thread::spawn(move || {
            let _done = done;
            work();
            app.disconnect_if_idle();
        });
    }

    /// Closes the forwarding unless a session or a Play uses it.
    fn disconnect_if_idle(&self) {
        if self.session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_none() && self.connecting.load(Ordering::SeqCst) == 0 {
            self.net.disconnect();
        }
    }

    /// The stream this device is playing right now, if any: {ip, name, screen (1-based)}.
    pub fn session(self: &Arc<Self>) -> R {
        Ok(match self.session.lock().unwrap().as_ref() {
            Some(s) => {
                let screen = s.screens.iter().position(|x| x.id == s.current_screen).map(|n| n + 1);
                json!({"ip": s.ip, "name": s.name, "screen": screen, "screens": s.screens.len(), "stage": s.stage})
            }
            None => Value::Null,
        })
    }

    pub fn update_check(self: &Arc<Self>) -> R {
        Ok(crate::updater::check())
    }

    pub fn update_progress(self: &Arc<Self>) -> R {
        Ok(crate::updater::progress())
    }

    /// An update never lands mid-stream: not while this device plays one, nor while someone streams this host.
    fn update_guard(&self) -> Result<(), String> {
        if self.session.lock().unwrap().is_some() {
            return Err("You're streaming right now. Update after you disconnect.".into());
        }
        if self.presence.streaming().is_some() {
            return Err(format!("Someone is streaming this {}. Update after they disconnect.", if MAC { "Mac" } else { "PC" }));
        }
        Ok(())
    }

    /// Download and verify the newer build, then quit: an installer script takes over and reopens Solinear.
    /// The streaming server stops first (on Windows that includes the SolinearStream service); the new app starts it.
    pub fn update_install(self: &Arc<Self>) -> R {
        crate::updater::install(|| {
            self.update_guard()?; // again: a stream may have started during the download
            self.server.stop();
            Ok(())
        })?;
        if let Some(h) = self.handle.get() {
            h.exit(0);
        }
        Ok(json!({"ok": true}))
    }

    pub fn disconnect(self: &Arc<Self>, run: Option<u64>) -> R {
        self.cancelled_run.fetch_max(run.unwrap_or(0), Ordering::SeqCst);
        self.toolbar_end()
    }

    /// The tray's "Disconnect from …" item follows the stream.
    pub fn sync_tray_session(&self) {
        let name = self.session.lock().unwrap().as_ref().map(|s| s.name.clone());
        if let Some(t) = self.tray.get() {
            let _ = t.disconnect.set_text(match &name {
                Some(n) => format!("Disconnect from {n}"),
                None => "Not streaming".into(),
            });
            let _ = t.disconnect.set_enabled(name.is_some());
        }
    }

    pub fn toolbar_drag_end(self: &Arc<Self>, x: f64, y: f64) -> R {
        self.save_cfg(|c| {
            c.insert("toolbar_pos".into(), json!({"x": x, "y": y}));
        });
        Ok(json!({"ok": true}))
    }
}

/// Only the fields each /agent op needs, from the UI's body.
fn agent_body(op: &str, body: &Value) -> Result<Value, String> {
    let (Some(o), Some(keys)) = (body.as_object(), ["start", "events", "reply", "permission", "cancel"].iter().position(|k| *k == op).map(|i| {
        [&["agent", "prompt"][..], &["id", "since", "wait_s"], &["id", "prompt"], &["id", "request_id", "allow"], &["id"]][i]
    })) else {
        return Err("Unknown agent call.".into());
    };
    Ok(Value::Object(o.iter().filter(|(k, _)| keys.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()))
}

/// Fails closed: `ip` must be an address of a peer we know and own.
fn agent_target(peers: Result<Vec<crate::net::Peer>, String>, ip: &str) -> Result<(), String> {
    ip.parse::<std::net::IpAddr>().map_err(|_| "Bad address.".to_string())?;
    match peers?.iter().find(|p| p.ip == ip) {
        None => Err("That PC isn't on your network.".into()),
        Some(p) if p.shared => Err("Not available on a PC shared with you.".into()),
        Some(_) => Ok(()),
    }
}

/// `#[tauri::command]` wrappers: each runs the App method on a blocking thread (they wait on processes and HTTP).
macro_rules! commands {
    ($($name:ident($($arg:ident: $ty:ty),*);)*) => {$(
        #[tauri::command(rename_all = "snake_case")]
        pub async fn $name(app: tauri::State<'_, Arc<App>>, $($arg: $ty),*) -> R {
            let app = app.inner().clone();
            tauri::async_runtime::spawn_blocking(move || app.$name($($arg),*)).await.map_err(err)?
        }
    )*};
}

commands! {
    state();
    sign_in();
    switch_account();
    set_hosting(enabled: bool);
    hosts();
    wake(ip: String);
    host_action(ip: String, name: String);
    agent_call(ip: String, op: String, body: Value);
    settings();
    save_settings(quality: String, display_mode: String, reverse_scroll: bool, match_keys: bool,
                  privacy_blackout: bool, privacy_lock: bool, notify_connect: bool);
    advanced();
    save_advanced(adv: Value);
    play(ip: String, name: String, screen: Option<String>, run: Option<u64>);
    diagnostics();
    set_autostart(enabled: bool);
    session();
    disconnect(run: Option<u64>);
    update_check();
    update_install();
    update_progress();
    set_ai(control: bool, shell: bool);
    ai_setup();
    ai_add_claude();
    approve_state();
    approve_set(ask: bool);
    approve_enrol(accept: bool);
    approve_remove();
    approve_decide(id: String, allow: bool);
    set_agent_mode(enabled: bool);
    choose_inbox();
    set_open_links(enabled: bool);
    set_beta_updates(enabled: bool);
    set_experimental_client(on: bool);
    set_language(lang: String);
    set_theme(theme: String);
    wallpaper(ip: String);
    allow(kind: String);
    open_link(url: String);
    guests();
    activity();
    guest_add(login: String, name: String, input: bool, clipboard: bool, files: bool, expires_in: Option<u64>, ask: bool);
    guest_remove(login: String);
    guest_answer(id: u64, allow: bool);
    guest_end();
    pair_code_set(on: bool, ask: bool, input: bool, clipboard: bool, files: bool, expires_in: Option<u64>);
    pair_code_password(password: String);
    pair_code_new();
    pair_code_link(link: String);
    pair_invite(text: Option<String>);
    pair_connect(code: String, password: String, skip: Vec<String>);
    send_files(ip: String, name: String, paths: Vec<String>);
    pick_and_send(ip: String, name: String, folder: bool);
}

/// How long an offline peer is left alone after `fails` unanswered probes in a row: none for the first, then 30 s,
/// 60 s, up to 2 min (the cap keeps a host Tailscale still calls offline after a wake findable).
fn probe_gap(fails: u32) -> Duration {
    Duration::from_secs(if fails == 0 { 0 } else { 30 << (fails - 1).min(2) })
}

/// A host's `/info`: 3 s, and for a peer Tailscale calls online one more try with longer, so a cold relayed path
/// doesn't show it as offline.
fn peer_info(net: &dyn Net, ip: &str, online: bool) -> Option<Value> {
    patient(online, |secs| match net.agent("GET", ip, "/info", None, Duration::from_secs(secs)) {
        Ok((200, v)) if v.is_object() => Some(v),
        _ => None,
    })
}

fn patient(online: bool, get: impl Fn(u64) -> Option<Value>) -> Option<Value> {
    get(3).or_else(|| if online { get(8) } else { None })
}

/// Up to `n` tries, `gap` apart, while `f` fails quickly: one that used up its own long timeout is not asked again,
/// so a PC that is off is reported about as soon as before.
fn retry<T>(n: u32, gap: Duration, mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    let start = Instant::now();
    let mut r = f();
    for _ in 1..n {
        if r.is_ok() || start.elapsed() > Duration::from_secs(10) {
            break;
        }
        std::thread::sleep(gap);
        r = f();
    }
    r
}

/// The waker's `state` reply: one `<tailnet-ip> <on|sleep|off|quiet|gone> <seconds> [arp=..]` line per host.
fn waker_states(reply: &str) -> std::collections::HashMap<String, (String, u64)> {
    reply.lines().filter_map(|l| {
        let mut t = l.split_whitespace();
        Some((t.next()?.to_string(), (t.next()?.to_string(), t.next()?.parse().ok()?)))
    }).collect()
}

/// What an offline PC's card says, from the waker's view of it (same wording as Android).
fn waker_line(state: &str, secs: u64) -> Option<String> {
    let age = if secs < 3600 { format!("{} min", (secs / 60).max(1)) } else if secs < 86400 { format!("{} h", secs / 3600) } else { format!("{} d", secs / 86400) };
    Some(match state {
        "sleep" => format!("Asleep · {age}"),
        "off" => "Shut down".into(),
        "on" | "quiet" => "On, Solinear not answering".into(),
        "gone" => "Unplugged or off the network".into(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn private_flags() {
        assert_eq!(super::private_flag(r"C:\Users\a\AppData\Local\Programs\Opera GX\opera.exe"), Some("--private"));
        assert_eq!(super::private_flag(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"), Some("--inprivate"));
        assert_eq!(super::private_flag(r"C:\Program Files\Google\Chrome\Application\chrome.exe"), Some("--incognito"));
        assert_eq!(super::private_flag(r"C:\Program Files\Mozilla Firefox\firefox.exe"), Some("-private-window"));
        assert_eq!(super::private_flag(r"C:\Program Files\Zen Browser\zen.exe"), Some("-private-window"));
        assert_eq!(super::private_flag(r"C:\Program Files\Some\other.exe"), None);
    }
    struct SlowUdp;
    impl crate::agent::Whois for SlowUdp {
        fn whois(&self, _: &str) -> Option<String> {
            None
        }
    }
    impl crate::net::Net for SlowUdp {
        fn status(&self) -> Result<crate::net::Status, String> { Err("x".into()) }
        fn peers(&self) -> Result<Vec<crate::net::Peer>, String> { Err("x".into()) }
        fn ping(&self, _: &str) -> Result<(bool, Option<f64>), String> { Err("x".into()) }
        fn login_url(&self) -> Result<String, String> { Err("x".into()) }
        fn logout(&self) -> Result<(), String> { Err("x".into()) }
        fn agent(&self, _: &str, _: &str, _: &str, _: Option<serde_json::Value>, _: std::time::Duration) -> Result<(u16, serde_json::Value), String> { Err("x".into()) }
        fn agent_bind(&self, a: &str) -> String { a.into() }
        fn host(&self, _: bool, _: &str, _: &str, _: &str) -> Result<(), String> { Ok(()) }
        fn connect(&self, ip: &str) -> Result<String, String> { Ok(ip.into()) }
        fn udp(&self, _: &str, _: u16, _: &str) -> Result<String, String> {
            std::thread::sleep(std::time::Duration::from_secs(3));
            Err("slow".into())
        }
    }

    /// A session whose client is a stand-in process (Windows: no host, window or sound).
    #[cfg(windows)]
    fn fake_session(id: u64, own: bool, streamed: bool, child: &[&str]) -> Session {
        let child = Command::new(child[0]).args(&child[1..]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
        let opts = Opts { quality: "auto".into(), display_mode: "windowed".into(), reverse_scroll: false, hdr: false, size: (1280, 720), fps: 60, alt_tab_vk: None };
        Session {
            id, ip: "100.1.1.1".into(), addr: "[::1]".into(), name: "pc".into(), os: "windows".into(), screens: vec![], current_screen: String::new(), opts, child,
            ctl: Some(moonlight::Ctl { stdin: None, connected: Arc::default() }), stage: None, gaming: false, errored: false, tries: 0, streamed,
            shared: false, busy: false, quit_pending: false, ended: false, launched: true, own,
        }
    }

    #[cfg(windows)]
    const EXIT_1: [&str; 3] = ["cmd", "/C", "exit 1"];
    #[cfg(windows)]
    const EXIT_0: [&str; 3] = ["cmd", "/C", "exit 0"];
    #[cfg(windows)]
    const RUNS_LONG: [&str; 4] = ["ping", "-n", "20", "127.0.0.1"];

    /// An App with no saved settings: tests never read or write the owner's real config (`App::new` would load it).
    fn test_app() -> Arc<App> {
        App::with_cfg(Arc::new(crate::net::Stub("no helper".into())), Cfg::new())
    }

    /// Empties the session and stops its stand-in process when dropped, also when an assert fails.
    #[cfg(windows)]
    struct Reap(Arc<App>);

    #[cfg(windows)]
    impl Drop for Reap {
        fn drop(&mut self) {
            let old = self.0.session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            if let Some(mut s) = old {
                let _ = s.child.kill();
                let _ = s.child.wait();
            }
        }
    }

    #[cfg(windows)]
    type Log = Arc<Mutex<Vec<String>>>;

    #[cfg(windows)]
    fn say(log: &Log, what: impl Into<String>) {
        log.lock().unwrap().push(what.into());
    }

    #[cfg(windows)]
    fn quit_line() -> String {
        format!("quit {}", moonlight::addr("[::1]"))
    }

    /// Runs the watcher until it ends the session, Moonlight's pairing answering `pair` and its start failing.
    /// What it called, in order, and whether the session was ended.
    #[cfg(windows)]
    fn watched(own: bool, streamed: bool, child: &[&str], age: u64, pair: Result<bool, String>) -> (Vec<String>, bool) {
        let app = test_app();
        let _reap = Reap(app.clone());
        *app.session.lock().unwrap() = Some(fake_session(1, own, streamed, child));
        let log: Log = Arc::default();
        let opened = Instant::now().checked_sub(Duration::from_secs(age)).unwrap();
        app.watch_session(1, opened,
            &|_net, _ip, _addr| { say(&log, "pair"); pair.clone() },
            &|target| say(&log, format!("quit {target}")),
            &|_s, _path| { say(&log, "start"); Err("boom".into()) });
        let ended = app.session.lock().unwrap().is_none();
        let calls = log.lock().unwrap().clone();
        (calls, ended)
    }

    #[cfg(windows)]
    #[test]
    fn solclient_that_exits_before_a_picture_falls_back_once() {
        // it ended its host session itself: no quit. Moonlight is paired; it cannot be here, so the session ends: never a second try
        assert_eq!(watched(true, false, &EXIT_1, 0, Ok(false)), (["pair".to_string()].to_vec(), true));
    }

    #[cfg(windows)]
    #[test]
    fn solclient_with_no_picture_in_time_falls_back() {
        assert_eq!(watched(true, false, &RUNS_LONG, 46, Err("x".into())), ([quit_line(), "pair".into()].to_vec(), true));
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_moonlight_start_ends_the_session() {
        assert_eq!(watched(true, false, &EXIT_1, 0, Ok(true)), (["pair".to_string(), "start".into()].to_vec(), true));
        assert_eq!(moonlight_failed("boom"), "Couldn't start Moonlight either: boom");
    }

    #[cfg(windows)]
    #[test]
    fn a_client_gone_without_stream_ended_ends_the_session_with_a_quit_but_no_moonlight() {
        // launched (fake_session) and no "stream ended" line: it died before quitting, so the host's session is quit here
        assert_eq!(watched(true, true, &EXIT_0, 100, Ok(true)), ([quit_line()].to_vec(), true));
        assert_eq!(watched(true, false, &EXIT_0, 1, Ok(true)), ([quit_line()].to_vec(), true)); // no fallback
        assert_eq!(watched(false, false, &EXIT_1, 1, Ok(true)), (vec![], true)); // a Moonlight stream never takes this path
    }

    #[cfg(windows)]
    #[test]
    fn a_gone_client_that_never_launched_is_not_quit_and_the_quit_holds_every_play() {
        let app = test_app();
        let _reap = Reap(app.clone());
        let mut s = fake_session(1, true, true, &EXIT_0);
        s.launched = false;
        *app.session.lock().unwrap() = Some(s);
        app.watch_session(1, Instant::now(), &|_, _, _| Ok(false), &|_| panic!("no session was started on the host"), &|_, _| Err("no".into()));
        assert!(app.session.lock().unwrap().is_none());
        // an "error" line before the exit (reconnects used up): the client did its own quit, the app sends none
        let mut s = fake_session(3, true, true, &EXIT_1);
        s.errored = true;
        s.tries = moonlight::RECONNECTS;
        *app.session.lock().unwrap() = Some(s);
        app.watch_session(3, Instant::now(), &|_, _, _| Ok(false), &|_| panic!("the client ended with an error: it quit by itself"), &|_, _| Err("no".into()));
        assert!(app.session.lock().unwrap().is_none());
        *app.session.lock().unwrap() = Some(fake_session(2, true, true, &EXIT_0));
        app.watch_session(2, Instant::now(), &|_, _, _| Ok(false), &|_| {
            assert!(app.session.lock().unwrap().is_none(), "the UI is released before the quit runs");
            assert!(app.ending_hosts.pending(), "a Play must wait while the quit runs");
        }, &|_, _| Err("no".into()));
        assert!(!app.ending_hosts.pending(), "free after the quit");
    }

    #[cfg(windows)]
    #[test]
    fn the_quit_holds_ending_and_a_disconnect_during_it_stops_the_fallback() {
        for end_during_quit in [false, true] {
            let app = test_app();
            let _reap = Reap(app.clone());
            *app.session.lock().unwrap() = Some(fake_session(1, true, false, &RUNS_LONG));
            let log: Log = Arc::default();
            let opened = Instant::now().checked_sub(Duration::from_secs(46)).unwrap();
            app.watch_session(1, opened,
                &|_net, _ip, _addr| { say(&log, "pair"); Ok(false) },
                &|_target| {
                    say(&log, "quit");
                    assert!(app.ending_hosts.pending(), "a Play must wait while the quit runs");
                    if end_during_quit {
                        let old = app.session.lock().unwrap().take(); // Disconnect
                        let _ = old.map(|mut s| s.child.kill());
                    }
                },
                &|_s, _path| { say(&log, "start"); Err("boom".into()) });
            assert!(!app.ending_hosts.pending(), "free after the quit");
            let want: &[&str] = if end_during_quit { &["quit"] } else { &["quit", "pair"] };
            assert_eq!(*log.lock().unwrap(), want, "end_during_quit {end_during_quit}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_working_fallback_keeps_the_session_on_moonlight() {
        let app = test_app();
        let _reap = Reap(app.clone());
        let mut s = fake_session(1, true, false, &RUNS_LONG);
        s.stage = Some("Opening the stream".into());
        *app.session.lock().unwrap() = Some(s);
        let log: Log = Arc::default();
        let (a, l) = (app.clone(), log.clone());
        let watcher = std::thread::spawn(move || {
            let opened = Instant::now().checked_sub(Duration::from_secs(46)).unwrap();
            a.watch_session(1, opened,
                &|_net, _ip, _addr| { say(&l, "pair"); Ok(true) },
                &|target| say(&l, format!("quit {target}")),
                &|s, _path| {
                    say(&l, "start");
                    s.child = Command::new("ping").args(["-n", "20", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
                    s.ctl = None; // like a stock Moonlight, which reports no stages
                    Ok(())
                });
        });
        let end = Instant::now() + Duration::from_secs(10);
        while !log.lock().unwrap().iter().any(|l| l == "start") && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        {
            let g = app.session.lock().unwrap(); // the watcher holds it while it starts Moonlight
            let s = g.as_ref().expect("the session goes on");
            assert!(!s.own && !s.busy && s.stage.is_none(), "own {} busy {} stage {:?}", s.own, s.busy, s.stage);
        }
        assert_eq!(*log.lock().unwrap(), [quit_line(), "pair".into(), "start".into()]); // each once
        drop(_reap); // ends the session: the watcher stops on its next turn
        watcher.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn disconnect_quits_solclients_host_session_only_for_a_running_solclient() {
        let run = |own: bool, child: &[&str], exited: bool, pending: bool, ended: bool, errored: bool| {
            let app = test_app();
            let _reap = Reap(app.clone());
            let mut s = fake_session(1, own, true, child);
            if exited {
                s.child.wait().unwrap();
            }
            s.quit_pending = pending;
            s.ended = ended; // a client that left by itself said "stream ended" (or "error") first; one that was killed did not
            s.errored = errored;
            *app.session.lock().unwrap() = Some(s);
            let asked: Arc<Mutex<Vec<String>>> = Arc::default();
            let a = asked.clone();
            app.end_with(Arc::new(move |t| a.lock().unwrap().push(t.to_string()))).unwrap();
            assert!(app.session.lock().unwrap().is_none());
            assert!(app.ending.try_lock().is_ok(), "released at once: a Play waits for the background quit, not for this lock");
            app.ending_hosts.wait(Duration::from_secs(10)); // the quit runs on a thread
            let asked = asked.lock().unwrap().clone();
            asked
        };
        assert_eq!(run(true, &RUNS_LONG, false, false, false, false), [moonlight::addr("[::1]")]); // one quit for the client we killed
        assert!(run(true, &EXIT_1, true, false, true, false).is_empty()); // it had already ended its own session ("stream ended")
        assert!(run(true, &EXIT_1, true, false, false, true).is_empty()); // it exited after an "error" line: it did its own quit
        assert_eq!(run(true, &EXIT_1, true, true, false, false), [moonlight::addr("[::1]")]); // the watcher killed it a moment ago: its host session still runs
        assert_eq!(run(true, &EXIT_1, true, false, false, false), [moonlight::addr("[::1]")]); // End within a second of an outside kill: the watcher has not seen it
        assert!(run(false, &RUNS_LONG, false, true, false, false).is_empty()); // Moonlight
    }

    #[cfg(windows)]
    #[test]
    fn a_fallback_quits_only_a_session_the_client_started_and_waits_for_that_quit() {
        for launched in [false, true] {
            let app = test_app();
            let _reap = Reap(app.clone());
            let mut s = fake_session(1, true, false, &RUNS_LONG);
            s.launched = launched;
            *app.session.lock().unwrap() = Some(s);
            let log: Log = Arc::default();
            let l = log.clone();
            let opened = Instant::now().checked_sub(Duration::from_secs(46)).unwrap();
            let t = Instant::now();
            app.watch_session(1, opened,
                &|_net, _ip, _addr| { say(&log, "pair"); Ok(false) },
                &|_target| { say(&l, "quit"); std::thread::sleep(Duration::from_secs(1)); say(&l, "quit done") },
                &|_s, _path| Err("boom".into()));
            let want: &[&str] = if launched { &["quit", "quit done", "pair"] } else { &["pair"] }; // Moonlight starts after the quit, never beside it
            assert_eq!(*log.lock().unwrap(), want, "launched {launched}");
            assert!(launched || t.elapsed() < Duration::from_secs(3), "no session on the host: no quit, no wait");
        }
    }

    #[cfg(windows)]
    #[test]
    fn end_and_the_clients_ended_line_return_to_the_list_at_once_and_every_play_waits() {
        let app = test_app();
        let _reap = Reap(app.clone());
        // End: the quit takes 2 s in the background
        *app.session.lock().unwrap() = Some(fake_session(1, true, true, &RUNS_LONG));
        let t = Instant::now();
        app.end_with(Arc::new(|_| std::thread::sleep(Duration::from_secs(2)))).unwrap();
        assert!(t.elapsed() < Duration::from_secs(1) && app.session.lock().unwrap().is_none(), "End must not wait for the quit");
        assert!(app.ending_hosts.pending(), "a Play (to any host: one forwarder) waits while the quit runs");
        app.ending_hosts.wait(Duration::from_secs(10));
        assert!(!app.ending_hosts.pending());
        // the client's "stream ended" line: the watcher lets go while the client (2 s more) is still running
        let mut s = fake_session(2, true, true, &["ping", "-n", "3", "127.0.0.1"]);
        s.ended = true;
        *app.session.lock().unwrap() = Some(s);
        let t = Instant::now();
        app.watch_session(2, Instant::now(), &|_, _, _| Ok(false), &|_| panic!("the client finishes its own quit"), &|_, _| Err("no".into()));
        assert!(t.elapsed() < Duration::from_secs(3) && app.session.lock().unwrap().is_none(), "back to the list at once");
        assert!(app.ending_hosts.pending(), "a Play waits for the client to finish");
        app.ending_hosts.wait(Duration::from_secs(10));
        assert!(!app.ending_hosts.pending());
    }

    #[test]
    fn the_client_cannot_be_switched_during_a_stream_or_a_play() {
        // pure: nothing here can reach the settings file
        assert!(!switch_blocked(false, 0));
        assert!(switch_blocked(true, 0) && switch_blocked(false, 1) && switch_blocked(true, 2));
        assert_eq!(DISCONNECT_FIRST, "Disconnect first.");
    }

    #[test]
    fn a_play_is_counted_even_when_it_panics() {
        let n = AtomicU64::new(0);
        n.fetch_add(1, Ordering::SeqCst);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _busy = Busy(&n);
            panic!("play failed");
        }));
        assert!(r.is_err());
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn waker_states_never_block_hosts() {
        let app = App::with_cfg(Arc::new(SlowUdp), Cfg::new());
        let t = Instant::now();
        assert!(app.waker_states_cached("100.1.1.9").is_empty());
        assert!(app.waker_states_cached("100.1.1.9").is_empty()); // single-flight: the second call doesn't wait either
        assert!(t.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn waker_state_wording() {
        let m = super::waker_states("100.1.1.1 sleep 7300 arp=0
100.1.1.2 gone 5
bad line
100.1.1.3 off x");
        assert_eq!(m.len(), 2);
        let (st, secs) = &m["100.1.1.1"];
        assert_eq!(super::waker_line(st, *secs).as_deref(), Some("Asleep · 2 h"));
        assert_eq!(super::waker_line("sleep", 10).as_deref(), Some("Asleep · 1 min"));
        assert_eq!(super::waker_line("off", 0).as_deref(), Some("Shut down"));
        assert_eq!(super::waker_line("quiet", 0).as_deref(), Some("On, Solinear not answering"));
        assert_eq!(super::waker_line("gone", 0).as_deref(), Some("Unplugged or off the network"));
        assert_eq!(super::waker_line("?", 0), None);
    }

    #[test]
    fn peek_notice_once_per_30_seconds() {
        let (mut last, t0) = (None, Instant::now());
        assert!(super::notice_due(&mut last, t0));
        assert!(!super::notice_due(&mut last, t0 + Duration::from_secs(29)));
        assert!(super::notice_due(&mut last, t0 + Duration::from_secs(30)));
    }

    use super::*;

    #[test]
    fn only_plain_web_links_are_opened() {
        assert!(super::web_link("https://example.com/a?b=1&c=2,3#d"));
        assert!(super::web_link("http://192.168.1.1/"));
        for bad in ["", "file:///C:/x.exe", r"C:\Windows\notepad.exe", "ms-settings:", "javascript:alert(1)", "https://a b", "https://a\" --x", "https://a\n"] {
            assert!(!super::web_link(bad), "{bad:?}");
        }
        assert!(!super::web_link(&format!("https://{}", "a".repeat(2048))));
    }

    #[test]
    fn agent_mode_self_calls_go_through_phone_approvals() {
        let app = test_app();
        {
            let mut c = app.cfg.lock().unwrap(); // in memory only, never saved
            for k in ["agent_mode", "ai_control", "ai_shell"] {
                c.insert(k.into(), true.into());
            }
        }
        app.approvals.set_ask(true);
        let pending = app.ai_call("self", "run", &json!({"command": "echo hi"})).unwrap();
        let id = pending["pending"].as_str().expect("a command must wait for the phone").to_string();
        assert_eq!(app.approve_status("self", &id).unwrap()["state"], "pending");
        // while it waits, the agent may not click or type (it could press Allow on this PC)
        assert!(app.ai_call("self", "act", &json!({"actions": []})).unwrap_err().contains("Waiting for approval"));
        assert!(app.ai_call("self", "ui/click", &json!({})).is_err());
        // a denied request never runs
        app.approve_decide(id.clone(), false).unwrap();
        assert_eq!(app.approve_status("self", &id).unwrap()["state"], "denied");
        // with the switch off the same call is not held back
        app.approvals.set_ask(false);
        assert_eq!(app.ai_call("self", "run", &json!({"command": ""})).unwrap_err(), "command missing");
    }

    #[test]
    fn cancel_holds_even_when_it_lands_before_its_connect() {
        let app = test_app();
        app.disconnect(Some(5)).unwrap();
        let start = app.cancels.load(Ordering::SeqCst); // play 5 reads its baseline only now
        assert!(app.cancelled_since(start, Some(5)));
        assert!(!app.cancelled_since(start, Some(6)));
        app.disconnect(None).unwrap(); // tray or toolbar: whatever is on its way
        assert!(app.cancelled_since(start, Some(6)));
    }

    #[test]
    fn standby_info_offers_nothing_that_needs_the_app() {
        let v = standby_info(json!({"name": "pc", "macs": ["a"], "ai_control": true, "input": 1, "agents": [1]}));
        assert_eq!(v, json!({"name": "pc", "macs": ["a"]}));
    }

    #[test]
    fn toolbar_endpoint_needs_its_token_and_reports_no_stream() {
        let app = test_app();
        let (port, token) = app.ctl_start();
        let post = |tok: &str, path: &str| {
            let a: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
            let mut r = a.post(format!("http://127.0.0.1:{port}/{path}")).header("X-Token", tok).send_json(json!({})).unwrap();
            (r.status().as_u16(), r.body_mut().read_json::<Value>().unwrap())
        };
        assert_eq!(post("wrong", "toolbar_info").0, 403);
        assert_eq!(post(&token, "toolbar_info"), (400, json!({"error": "No stream is running."})));
        assert_eq!(post(&token, "nope").0, 400);
        assert!(!(57980..=58010).contains(&port));
    }

    #[test]
    fn agent_call_guards() {
        let peer = |ip: &str, shared| crate::net::Peer { name: "pc".into(), ip: ip.into(), online: true, direct: None, relay: None, relay_name: None, shared, owner: None };
        let ps = || Ok(vec![peer("100.1.1.1", false), peer("100.1.1.2", true)]);
        assert!(agent_target(ps(), "100.1.1.1").is_ok());
        assert!(agent_target(ps(), "evil.example").is_err());
        assert!(agent_target(ps(), "100.9.9.9").is_err());
        assert!(agent_target(ps(), "100.1.1.2").is_err());
        assert!(agent_target(Err("down".into()), "100.1.1.1").is_err());
        assert_eq!(agent_body("start", &json!({"agent": "a", "prompt": "p", "device": "x", "junk": 1})).unwrap(), json!({"agent": "a", "prompt": "p"}));
        assert!(agent_body("start", &json!("s")).is_err() && agent_body("format", &json!({})).is_err());
    }

    #[test]
    fn offline_peers_are_asked_less_and_less_often() {
        let gaps: Vec<u64> = (0..6).map(|n| probe_gap(n).as_secs()).collect();
        assert_eq!(gaps, [0, 30, 60, 120, 120, 120]);
    }

    #[test]
    fn an_online_peer_gets_one_longer_try() {
        let calls = Mutex::new(vec![]);
        let cold = |secs: u64| { calls.lock().unwrap().push(secs); (secs >= 8).then(|| json!({"name": "pc"})) };
        assert!(patient(true, cold).is_some());
        assert_eq!(*calls.lock().unwrap(), [3, 8]);
        calls.lock().unwrap().clear();
        assert!(patient(false, |s| { calls.lock().unwrap().push(s); None }).is_none()); // reported offline: one quick probe
        assert_eq!(*calls.lock().unwrap(), [3]);
    }

    #[test]
    fn retry_stops_on_the_first_answer_and_returns_the_last_error() {
        let mut n = 0;
        assert_eq!(retry(3, Duration::ZERO, || { n += 1; if n < 3 { Err("down".to_string()) } else { Ok(n) } }), Ok(3));
        let mut n = 0;
        assert_eq!(retry(3, Duration::ZERO, || { n += 1; Err::<u32, _>(format!("e{n}")) }), Err("e3".to_string()));
        let mut n = 0;
        assert_eq!(retry(3, Duration::ZERO, || { n += 1; Ok::<_, String>((403u16, n)) }), Ok((403, 1))); // an answer is final
    }
}
