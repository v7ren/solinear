//! The network layer: Solinear's own Tailscale node, run by the Go helper `solinear-net` (see CONTRACT.md).
//! Everything else talks to it through `Net`, so it can be faked in tests.
use crate::agent::Whois;
use crate::apollo::AGENT_PORT;
use crate::store;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Status {
    pub signed_in: bool,
    pub login: Option<String>,
    pub name: Option<String>,
    /// This device's tailnet IP.
    pub ip: Option<String>,
}

#[allow(dead_code)] // path fields: for the UI to come
pub struct Peer {
    pub name: String,
    pub ip: String,
    pub online: bool,
    /// Path to the peer: `direct` and the DERP relay (code, name) when relayed. Old helpers: None.
    pub direct: Option<bool>,
    pub relay: Option<String>,
    pub relay_name: Option<String>,
    /// Another account's machine, shared into this one; `owner` is that account's login.
    pub shared: bool,
    pub owner: Option<String>,
}

pub trait Net: Whois {
    fn status(&self) -> Result<Status, String>;
    fn peers(&self) -> Result<Vec<Peer>, String>;
    /// (direct path?, round trip in ms)
    fn ping(&self, ip: &str) -> Result<(bool, Option<f64>), String>;
    /// Starts a login and returns the URL the user must open.
    fn login_url(&self) -> Result<String, String>;
    fn logout(&self) -> Result<(), String>;
    /// Call a host's agent: (status code, body). Err = unreachable.
    fn agent(&self, method: &str, ip: &str, path: &str, body: Option<Value>, timeout: Duration) -> Result<(u16, Value), String>;
    /// Where our own agent listens.
    fn agent_bind(&self, my_ip: &str) -> String;
    /// Expose (or stop exposing) this PC's agent and streaming ports to the owner's devices.
    fn host(&self, enabled: bool, owner: &str, agent: &str, secret: &str) -> Result<(), String>;
    /// Make `ip`'s streaming server reachable for Moonlight; returns the address to give Moonlight.
    fn connect(&self, ip: &str) -> Result<String, String>;
    fn disconnect(&self) {}
    /// Tell the helper who from other accounts may reach this host (guests.rs `helper_list`).
    fn guests(&self, _list: &Value) -> Result<(), String> {
        Ok(())
    }
    fn stop(&self) {}
    /// The network runs as a service that outlives this app ("always reachable", always.rs).
    fn persistent(&self) -> bool {
        false
    }
    /// What the service answers `/info` with while no app is attached.
    fn standby(&self, _info: &Value) {}
    /// The helper's raw `/status` (peers, refused-connection `events`); None when it can't say.
    fn raw_status(&self) -> Option<Value> {
        None
    }
    /// One datagram to a tailnet peer, and its answer (Solinear Waker, waker/).
    fn udp(&self, _ip: &str, _port: u16, _data: &str) -> Result<String, String> {
        Err("no network helper".into())
    }
}

/// Plain HTTP to a host's agent on its tailnet IP (the Stub's path, and tests).
pub fn direct_agent(method: &str, ip: &str, path: &str, body: Option<Value>, timeout: Duration) -> Result<(u16, Value), String> {
    let a: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(timeout)).build().into();
    let url = format!("http://{ip}:{AGENT_PORT}{path}");
    let mut r = match body {
        Some(b) if method == "POST" => a.post(url).send_json(b),
        _ => a.get(url).call(),
    }.map_err(|e| e.to_string())?;
    Ok((r.status().as_u16(), r.body_mut().read_json().unwrap_or(Value::Null)))
}

/// Stand-in when the helper can't start: nothing works, nobody is the owner.
pub struct Stub(pub String);

impl Whois for Stub {
    fn whois(&self, _ip: &str) -> Option<String> {
        None
    }
}

impl Net for Stub {
    fn status(&self) -> Result<Status, String> {
        Err(self.0.clone())
    }
    fn peers(&self) -> Result<Vec<Peer>, String> {
        Err(self.0.clone())
    }
    fn ping(&self, _ip: &str) -> Result<(bool, Option<f64>), String> {
        Err(self.0.clone())
    }
    fn login_url(&self) -> Result<String, String> {
        Err(self.0.clone())
    }
    fn logout(&self) -> Result<(), String> {
        Err(self.0.clone())
    }
    fn agent(&self, method: &str, ip: &str, path: &str, body: Option<Value>, timeout: Duration) -> Result<(u16, Value), String> {
        direct_agent(method, ip, path, body, timeout)
    }
    fn agent_bind(&self, my_ip: &str) -> String {
        format!("{my_ip}:{AGENT_PORT}")
    }
    fn host(&self, _: bool, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn connect(&self, ip: &str) -> Result<String, String> {
        Ok(ip.into())
    }
}

/// Where the control API is, and what to say again after the service restarted.
struct Link {
    target: Mutex<(String, String)>, // (127.0.0.1:port, token)
    replay: Mutex<BTreeMap<&'static str, Value>>,
}

/// The running `solinear-net` and its local control API: our child, or the SolinearNet service we attached to.
pub struct Helper {
    link: Arc<Link>,
    /// attach.json when it is the service
    service: Option<PathBuf>,
    proc: Mutex<Option<(Child, ChildStdin)>>,
}

fn read_attach(file: &Path) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let addr = v["control"].as_str().filter(|a| a.starts_with("127.0.0.1:"))?;
    Some((addr.into(), v["token"].as_str().filter(|t| !t.is_empty())?.into()))
}

fn client(timeout: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).timeout_connect(Some(Duration::from_secs(2))).timeout_global(timeout).build().into()
}

/// Holds `GET /attach` open for as long as we live: that is how the service knows to send requests to us.
fn lease(link: Arc<Link>, file: PathBuf) {
    std::thread::spawn(move || loop {
        let (addr, token) = read_attach(&file).unwrap_or_else(|| link.target.lock().unwrap().clone());
        let auth = format!("Bearer {token}");
        if let Ok(mut r) = client(None).get(format!("http://{addr}/attach")).header("Authorization", &auth).call() {
            if r.status() == 200 {
                *link.target.lock().unwrap() = (addr.clone(), token);
                let again = link.replay.lock().unwrap().clone(); // empty at first; after a restart: hosting and guests
                for (path, body) in again {
                    let _ = client(Some(Duration::from_secs(20))).post(format!("http://{addr}{path}")).header("Authorization", &auth).send_json(body);
                }
                let _ = std::io::copy(&mut r.body_mut().as_reader(), &mut std::io::sink()); // until the service goes
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    });
}

#[derive(Debug, PartialEq)]
enum Next {
    Attach,
    Own,
    Wait,
}

/// Registered means the service owns this PC's identity: our own helper would be a second node on the same key, and
/// the two fight over every connection. Only a Windows user who may not read attach.json (not the one who turned it
/// on, so with an identity of their own) gets their own helper then.
fn next(state: &str, denied: bool) -> Next {
    match state {
        "" => Next::Own,
        _ if denied => Next::Own,
        "4" => Next::Attach,
        _ => Next::Wait,
    }
}

/// None: no service for us, start our own helper. Err: there is one but it doesn't answer.
fn service_helper() -> Result<Option<Helper>, String> {
    let file = crate::always::attach_file();
    let end = Instant::now() + Duration::from_secs(30); // covers a boot-time start and a restart after a crash
    loop {
        let state = crate::always::state();
        let denied = std::fs::File::open(&file).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
        match next(&state, denied) {
            Next::Own => return Ok(None),
            Next::Attach => {
                if let Some(h) = Helper::attach(file.clone()) {
                    return Ok(Some(h));
                }
            }
            Next::Wait if state == "1" => {
                crate::apollo::sc(&["start", crate::always::SERVICE]); // works when we are admin
            }
            Next::Wait => {}
        }
        if Instant::now() > end {
            return Err("Solinear's network service isn't answering. Restart the PC, or turn it off from an administrator prompt: solinear always-reachable off".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn helper_exe() -> Option<PathBuf> {
    let name = if store::MAC { "solinear-net" } else { "solinear-net.exe" };
    let exe = std::env::current_exe().ok()?;
    // installed: next to the app; dev: app/helper/ above target/debug
    exe.ancestors().skip(1).flat_map(|d| [d.join(name), d.join("helper").join(name)]).find(|p| p.exists())
}

impl Helper {
    /// `ping` plus the relay (code, name) when the path is relayed; old helpers send none.
    #[allow(dead_code)] // for the UI to come
    pub fn ping_relay(&self, ip: &str) -> Result<(Option<String>, Option<String>), String> {
        let v = self.ok("GET", &format!("/ping?ip={ip}"), None)?;
        Ok((v["relay"].as_str().map(Into::into), v["relay_name"].as_str().map(Into::into)))
    }
    /// Use a service's helper, if its attach.json is readable and it answers.
    fn attach(file: PathBuf) -> Option<Helper> {
        let (addr, token) = read_attach(&file)?;
        let r = client(Some(Duration::from_secs(5))).get(format!("http://{addr}/status")).header("Authorization", format!("Bearer {token}")).call().ok()?;
        if r.status() != 200 {
            return None;
        }
        let link = Arc::new(Link { target: Mutex::new((addr, token)), replay: Mutex::default() });
        lease(link.clone(), file.clone());
        Some(Helper { link, service: Some(file), proc: Mutex::new(None) })
    }

    /// The service's helper when it is registered, else our own child.
    pub fn start(login_server: Option<&str>) -> Result<Helper, String> {
        if let Some(h) = service_helper()? {
            return Ok(h);
        }
        let exe = helper_exe().ok_or("The network helper (solinear-net) is missing. Reinstall Solinear.")?;
        let dir = store::data_dir();
        std::fs::create_dir_all(dir.join("net")).map_err(|e| e.to_string())?;
        // shortcut: the port is free when picked but could be taken before the helper binds it (then status() errors)
        let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let log = std::fs::File::create(dir.join("net.log")).map_err(|e| e.to_string())?; // tsnet is chatty; never an undrained pipe
        let host = crate::moonlight::hostname();
        let mut c = Command::new(exe);
        c.args(["--state", &dir.join("net").to_string_lossy(), "--token", &token, "--hostname", &host,
                "--control", &format!("127.0.0.1:{port}"), "--port", "0"]); // 0: never clash with another tailscaled
        if let Some(url) = login_server.filter(|u| u.starts_with("https://")) {
            c.args(["--login-server", url]);
        }
        let mut child = store::quiet(&mut c).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(log).spawn().map_err(|e| e.to_string())?;
        let stdin = child.stdin.take().expect("piped"); // the helper exits when this closes, i.e. when we die
        let link = Arc::new(Link { target: Mutex::new((format!("127.0.0.1:{port}"), token)), replay: Mutex::default() });
        Ok(Helper { link, service: None, proc: Mutex::new(Some((child, stdin))) })
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>, timeout: Duration) -> Result<(u16, Value), String> {
        let a: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(timeout)).build().into();
        let end = Instant::now() + Duration::from_secs(5); // just started: the control API takes a moment to listen
        loop {
            let (addr, token) = self.link.target.lock().unwrap().clone();
            let (url, auth) = (format!("http://{addr}{path}"), format!("Bearer {token}"));
            let r = if method == "POST" {
                a.post(&url).header("Authorization", &auth).send_json(body.clone().unwrap_or(json!({})))
            } else {
                a.get(&url).header("Authorization", &auth).call()
            };
            match r {
                Ok(mut r) => return Ok((r.status().as_u16(), r.body_mut().read_json().unwrap_or(Value::Null))),
                Err(ureq::Error::ConnectionFailed | ureq::Error::Io(_)) if Instant::now() < end => {
                    // a restarted service has a new port and token
                    if let Some(t) = self.service.as_deref().and_then(read_attach) {
                        *self.link.target.lock().unwrap() = t;
                    }
                    std::thread::sleep(Duration::from_millis(200))
                }
                Err(e) => return Err(format!("Network helper not answering: {e}")),
            }
        }
    }

    fn ok(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        match self.call(method, path, body, Duration::from_secs(20))? {
            (200, v) => Ok(v),
            (_, v) => Err(v["error"].as_str().unwrap_or("network helper error").into()),
        }
    }
}

impl Whois for Helper {
    fn whois(&self, ip: &str) -> Option<String> {
        self.ok("GET", &format!("/whois?ip={ip}"), None).ok()?["login"].as_str().map(String::from)
    }
}

impl Net for Helper {
    fn status(&self) -> Result<Status, String> {
        let end = Instant::now() + Duration::from_secs(8); // with a saved login it goes Starting -> Running by itself
        let v = loop {
            let v = self.ok("GET", "/status", None)?;
            if !matches!(v["state"].as_str(), Some("NoState" | "Starting")) || Instant::now() > end {
                break v;
            }
            std::thread::sleep(Duration::from_millis(300));
        };
        let me = &v["self"];
        let s = |k: &str| me[k].as_str().map(String::from);
        Ok(Status { signed_in: v["state"] == "Running" && me.is_object(), login: s("login"), name: s("name"), ip: s("ip") })
    }
    fn raw_status(&self) -> Option<Value> {
        self.ok("GET", "/status", None).ok()
    }
    fn peers(&self) -> Result<Vec<Peer>, String> {
        let v = self.ok("GET", "/status", None)?;
        Ok(v["peers"].as_array().into_iter().flatten().filter_map(|p| Some(Peer {
            name: p["name"].as_str()?.into(), ip: p["ip"].as_str()?.into(), online: p["online"] == true,
            direct: p["direct"].as_bool(), relay: p["relay"].as_str().map(Into::into), relay_name: p["relay_name"].as_str().map(Into::into),
            shared: p["shared"] == true, owner: p["owner"].as_str().map(Into::into),
        })).collect())
    }
    fn ping(&self, ip: &str) -> Result<(bool, Option<f64>), String> {
        let v = self.ok("GET", &format!("/ping?ip={ip}"), None)?;
        Ok((v["direct"] == true, v["ms"].as_f64()))
    }
    fn login_url(&self) -> Result<String, String> {
        let v = self.ok("POST", "/login", Some(json!({})))?;
        v["auth_url"].as_str().map(String::from).ok_or("Already signed in.".into())
    }
    fn logout(&self) -> Result<(), String> {
        self.link.replay.lock().unwrap().clear();
        self.ok("POST", "/logout", Some(json!({}))).map(|_| ())
    }
    fn agent(&self, method: &str, ip: &str, path: &str, body: Option<Value>, timeout: Duration) -> Result<(u16, Value), String> {
        let (code, v) = self.call(method, &format!("/peer/{ip}/agent{path}"), body, timeout)?;
        if code == 502 {
            return Err(v["error"].as_str().unwrap_or("host unreachable").into());
        }
        Ok((code, v))
    }
    fn agent_bind(&self, _my_ip: &str) -> String {
        format!("127.0.0.1:{AGENT_PORT}") // only the helper's tailnet proxy reaches it
    }
    fn host(&self, enabled: bool, owner: &str, agent: &str, secret: &str) -> Result<(), String> {
        let body = json!({"enabled": enabled, "owner": owner, "agent": agent, "secret": secret});
        if !enabled {
            self.link.replay.lock().unwrap().remove("/standby");
        }
        self.link.replay.lock().unwrap().insert("/host", body.clone());
        self.ok("POST", "/host", Some(body)).map(|_| ())
    }
    fn connect(&self, ip: &str) -> Result<String, String> {
        // shortcut: every host is "::1" to Moonlight, which tells hosts apart by their server id; fine for a few hosts
        self.ok("POST", "/connect", Some(json!({"ip": ip}))).map(|_| "::1".into())
    }
    fn disconnect(&self) {
        let _ = self.ok("POST", "/disconnect", Some(json!({})));
    }
    fn guests(&self, list: &Value) -> Result<(), String> {
        let body = json!({"guests": list});
        self.link.replay.lock().unwrap().insert("/guests", body.clone());
        self.ok("POST", "/guests", Some(body)).map(|_| ())
    }
    fn udp(&self, ip: &str, port: u16, data: &str) -> Result<String, String> {
        // the helper retries for up to ~18 s (a relayed path to a microcontroller is slow)
        match self.call("POST", "/udp", Some(json!({"ip": ip, "port": port, "data": data})), Duration::from_secs(30))? {
            (200, v) => v["reply"].as_str().map(String::from).ok_or("no answer".into()),
            (_, v) => Err(v["error"].as_str().unwrap_or("no answer").into()),
        }
    }
    fn persistent(&self) -> bool {
        self.service.is_some()
    }
    fn standby(&self, info: &Value) {
        let body = json!({"info": info});
        self.link.replay.lock().unwrap().insert("/standby", body.clone());
        let _ = self.ok("POST", "/standby", Some(body));
    }
    fn stop(&self) {
        if let Some((mut child, mut stdin)) = self.proc.lock().unwrap().take() {
            let _ = stdin.flush();
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait(); // its UDP port and state dir must be free before an elevated copy starts its own
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn attach_json(control: &str) -> PathBuf {
        let f = std::env::temp_dir().join(format!("solinear-attach-{}.json", uuid::Uuid::new_v4()));
        std::fs::write(&f, json!({"control": control, "token": "t"}).to_string()).unwrap();
        f
    }

    #[test]
    fn own_helper_only_without_a_service_of_ours() {
        assert_eq!(next("", false), Next::Own);
        assert_eq!(next("4", false), Next::Attach);
        for stopped_or_changing in ["1", "2", "3"] {
            assert_eq!(next(stopped_or_changing, false), Next::Wait); // never a second node on the same key
        }
        assert_eq!(next("4", true), Next::Own); // another Windows user
    }

    #[test]
    fn no_service_means_no_attach() {
        assert!(Helper::attach(PathBuf::from("no/such/attach.json")).is_none());
        assert!(Helper::attach(attach_json("127.0.0.1:1")).is_none()); // stale file: nothing listens
        assert!(read_attach(&attach_json("10.0.0.1:80")).is_none()); // only ever loopback
    }

    #[test]
    fn attaches_to_a_service_holds_the_lease_and_sends_it_hosting() {
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
        let port = server.server_addr().to_ip().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                assert!(r.headers().iter().any(|h| h.value.as_str() == "Bearer t"));
                tx.send(r.url().to_string()).unwrap();
                let _ = r.respond(tiny_http::Response::from_string("{}"));
            }
        });
        let h = Helper::attach(attach_json(&format!("127.0.0.1:{port}"))).expect("attached");
        assert!(h.persistent());
        h.host(true, "me@x.com", "127.0.0.1:57980", "s").unwrap();
        h.stop(); // not our process: nothing to kill
        let seen: Vec<String> = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(1500)).ok()).take(8).collect();
        for want in ["/status", "/attach", "/host"] {
            assert!(seen.iter().any(|u| u == want), "{want} missing in {seen:?}");
        }
    }
}
