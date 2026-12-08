//! Why a connection failed: the client's pre-check of a host, the host's view of refused connections (from the
//! helper's `/status` events), and the "Copy diagnostics" text.
use crate::apollo::{AGENT_PORT, BASE_PORT};
use crate::commands::App;
use serde_json::Value;
use std::collections::VecDeque;
use std::net::{SocketAddr, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
struct State {
    attempts: VecDeque<String>,
    stage: String,
    events: Vec<Value>,
    last_at: u64,
    toasted: Vec<(String, Instant)>,
    restarted: Option<Instant>,
    polled: Option<Instant>,
    primed: bool, // the first poll's events are history, not news
}

static S: Mutex<State> = Mutex::new(State { attempts: VecDeque::new(), stage: String::new(), events: Vec::new(), last_at: 0,
                                           toasted: Vec::new(), restarted: None, polled: None, primed: false });

fn st() -> std::sync::MutexGuard<'static, State> {
    S.lock().unwrap_or_else(|e| e.into_inner())
}

/// Does something listen on this local port? (the streaming server's `/info` flag and diagnostics)
pub fn tcp_up(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(300)).is_ok()
}

pub fn stream_up() -> bool {
    tcp_up(BASE_PORT)
}

/// The error for a host's `/info` answer, or None to carry on. `code` 0 = unreachable (or the helper's 502),
/// with the transport error in `body["error"]`: refused = nothing listens (hosting off), anything else = network.
pub fn precheck(code: u16, body: &Value, name: &str, shared: bool) -> Option<String> {
    match code {
        0 | 502 if body["error"].as_str().is_some_and(|e| e.contains("refused")) =>
            Some(format!("{name} isn't hosting right now. Turn on hosting there, or open Solinear on it.")),
        0 | 502 => Some(format!("Couldn't reach {name} over the network. Check it's on and online, then try again.")),
        403 if shared => Some(format!("Your guest access to {name} has ended.")),
        403 => Some(format!("This account isn't allowed to use {name}.")),
        200 if body["stream"] == 0 => Some(format!("{name}'s streaming server isn't running. Open Solinear on {name} to restart it.")),
        _ => None,
    }
}

pub fn note_stage(text: &str) {
    st().stage = text.to_string();
}

/// The raw error behind a plain on-screen message; it rides on the stage in the connect log only.
pub fn note_detail(e: &str) {
    let mut s = st();
    s.stage = format!("{} [{}]", s.stage, e);
}

pub fn begin() {
    st().stage = "Starting".into();
}

/// Remember a connect attempt (the last 10) with the stage it reached.
pub fn record(name: &str, outcome: &str) {
    let mut s = st();
    let line = format!("{} {} | stage: {} | {}", unix(), name, s.stage, outcome);
    s.attempts.push_back(line);
    while s.attempts.len() > 10 {
        s.attempts.pop_front();
    }
}

fn unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Keys that must never reach a pasted report; whole lines containing them are dropped.
const SECRET_WORDS: [&str; 6] = ["pin", "cert", "key", "token", "secret", "password"];

/// Drop lines that may hold secrets, and replace runs of 32+ hex/base64 characters with "…".
pub fn redact(text: &str) -> String {
    text.lines().filter(|l| { let l = l.to_lowercase(); !SECRET_WORDS.iter().any(|w| l.contains(w)) })
        .map(|l| {
            let mut out = String::new();
            let mut run = String::new();
            let flush = |run: &mut String, out: &mut String| {
                out.push_str(if run.chars().count() >= 32 { "…" } else { run });
                run.clear();
            };
            for c in l.chars() {
                if c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-') {
                    run.push(c);
                } else {
                    flush(&mut run, &mut out);
                    out.push(c);
                }
            }
            flush(&mut run, &mut out);
            out
        }).collect::<Vec<_>>().join("\n")
}

/// Last `n` lines of the streaming server's log, redacted (the 80 are taken before dropping lines).
fn log_tail(n: usize) -> String {
    let text = std::fs::read(crate::apollo::home().join("apollo.log")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    redact(&lines[lines.len().saturating_sub(n)..].join("\n"))
}

/// Streaming ports of the host (not its agent port).
fn is_stream_port(p: u64) -> bool {
    p != AGENT_PORT as u64 && (BASE_PORT as u64 - 5..=BASE_PORT as u64 + 30).contains(&p)
}

fn who(e: &Value) -> String {
    ["device", "login"].iter().filter_map(|k| e[k].as_str().filter(|s| !s.is_empty())).next().unwrap_or("A device").to_string()
}

/// Events newer than `last` (they come oldest first).
pub fn fresh(events: &[Value], last: u64) -> Vec<&Value> {
    events.iter().filter(|e| e["at"].as_u64().unwrap_or(0) > last).collect()
}

/// While hosting (called from presence::watch's loop): look at the helper's new refusals every few seconds.
pub fn poll(app: &App) {
    {
        let mut s = st();
        if s.polled.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return;
        }
        s.polled = Some(Instant::now());
    }
    let events: Vec<Value> = app.net_ref().raw_status().and_then(|v| v["events"].as_array().cloned()).unwrap_or_default();
    let (new, first) = {
        let mut s = st();
        let first = !s.primed;
        s.primed = true;
        let new: Vec<Value> = fresh(&events, s.last_at).into_iter().cloned().collect();
        if let Some(at) = events.iter().filter_map(|e| e["at"].as_u64()).max() {
            s.last_at = s.last_at.max(at);
        }
        s.events = events;
        (new, first)
    };
    if first { return; } // history from before this run isn't news
    if new.is_empty() { return; }
    app.emit("host-events", new.clone());
    for e in &new {
        let kind = e["kind"].as_str().unwrap_or("");
        let msg = match kind {
            "dial_failed" if e["port"].as_u64().is_some_and(is_stream_port) && !stream_up() => {
                let can = st().restarted.is_none_or(|t| t.elapsed() >= Duration::from_secs(120));
                if can {
                    st().restarted = Some(Instant::now());
                    let a = app.server_ref();
                    std::thread::spawn(move || { let _ = a.restart(); });
                }
                format!("{} tried to connect, but the streaming server isn't running. Restarting it.", who(e))
            }
            "denied" => format!("{} tried to connect but isn't allowed (not the owner, or guest access ended).", who(e)),
            _ => continue,
        };
        let ok = {
            let mut s = st();
            let due = s.toasted.iter().find(|(k, _)| k == kind).is_none_or(|(_, t)| t.elapsed() >= Duration::from_secs(60));
            if due {
                s.toasted.retain(|(k, _)| k != kind);
                s.toasted.push((kind.into(), Instant::now()));
            }
            due
        };
        if ok {
            app.toast(&msg);
            crate::presence::popup(app, &msg);
        }
    }
}

/// The report the user pastes to a developer. Never holds keys, pairings, state files or MAC addresses.
pub fn text(app: &App) -> String {
    let raw = app.net_ref().raw_status();
    let h = |p: &str| raw.as_ref().map_or("n/a".to_string(), |v| v[p].as_str().unwrap_or("n/a").to_string());
    let mut o = vec![
        format!("Solinear build {}", crate::updater::current().map_or("dev".into(), |b| b.to_string())),
        format!("OS: {} ({})", std::env::consts::OS, std::env::consts::ARCH),
        format!("Hosting: {}", if app.is_host() { "on" } else { "off" }),
        format!("Streaming server port {BASE_PORT}: {}", if stream_up() { "answering" } else { "not answering" }),
        format!("Streaming service: {}", crate::apollo::service_info()),
        format!("Helper: state {}", h("state")),
    ];
    if let Some(v) = &raw {
        for p in v["peers"].as_array().into_iter().flatten() {
            o.push(format!("  peer {}: online {}, {}", p["name"].as_str().unwrap_or("?"), p["online"],
                match p["direct"].as_bool() { Some(true) => "direct".into(), Some(false) => format!("relay {}", p["relay"].as_str().unwrap_or("?")), None => "path unknown".into() }));
        }
    }
    o.push("Helper events (refused connections):".into());
    let s = st();
    o.extend(s.events.iter().map(|e| format!("  {} {} {} {} {}:{} {}", e["at"], e["kind"].as_str().unwrap_or("?"), e["login"].as_str().unwrap_or(""),
        e["device"].as_str().unwrap_or(""), e["ip"].as_str().unwrap_or(""), e["port"], e["error"].as_str().unwrap_or(""))));
    o.push("Last connect attempts:".into());
    o.extend(s.attempts.iter().map(|a| format!("  {a}")));
    drop(s);
    o.push("Streaming server log (last 80 lines, filtered):".into());
    o.push(log_tail(80));
    o.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redacts_secret_lines_and_long_runs() {
        let hex = "a".repeat(40);
        let t = redact(&format!("ok line\nPairing PIN 1234\nx {hex} y\nuses Certificate\nshort abc123\nAPI_KEY=1"));
        assert_eq!(t, "ok line\nx … y\nshort abc123");
    }

    #[test]
    fn stream_flag_follows_the_port() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(tcp_up(port));
        drop(l);
        assert!(!tcp_up(port));
    }

    #[test]
    fn precheck_maps_outcomes() {
        let ok = json!({"solinear": 1});
        let refused = json!({"error": "dial tcp 100.1.2.3:57980: connect: connection refused"});
        assert!(precheck(0, &refused, "Den", false).unwrap().contains("isn't hosting"));
        assert!(precheck(502, &refused, "Den", false).unwrap().contains("isn't hosting"));
        assert!(precheck(0, &json!({"error": "context deadline exceeded"}), "Den", false).unwrap().contains("Couldn't reach"));
        assert!(precheck(0, &Value::Null, "Den", false).unwrap().contains("Couldn't reach"));
        assert_eq!(precheck(403, &ok, "Den", true).unwrap(), "Your guest access to Den has ended.");
        assert_eq!(precheck(403, &ok, "Den", false).unwrap(), "This account isn't allowed to use Den.");
        assert!(precheck(200, &json!({"stream": 0}), "Den", false).unwrap().contains("streaming server isn't running"));
        assert_eq!(precheck(200, &json!({"stream": 1}), "Den", false), None);
        assert_eq!(precheck(200, &ok, "Den", false), None); // an older host
        assert_eq!(precheck(404, &ok, "Den", false), None);
    }

    #[test]
    fn only_newer_events_are_fresh_and_ports_are_classified() {
        let ev = [json!({"at": 5}), json!({"at": 9})];
        assert_eq!(fresh(&ev, 5).len(), 1);
        assert_eq!(fresh(&[], 0).len(), 0);
        assert!(is_stream_port(BASE_PORT as u64) && !is_stream_port(AGENT_PORT as u64));
    }
}
