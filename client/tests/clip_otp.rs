//! Live test against the portable lab Apollo (E:\solinear-lab-host): one-time-password pairing and the clipboard permission the host gives the client.
//! It never starts or stops the host (starting it would kill the host that holds the OTP): start the lab host first (`run.ps1 start`), make the OTP by
//! hand in its web UI (https://127.0.0.1:63990, OTP tab; SPEC 6.4 does not give the API path), then within 180 s (the OTP is good for one pairing) run:
//!   SOLCLIENT_LAB_OTP_PIN=1234 SOLCLIENT_LAB_OTP_PASS=<passphrase> cargo test --test clip_otp -- --ignored
//! With no running host, or no variables, it prints SKIPPED. The host is left running (and unpaired). No stream, no window, no sound, no input: it only pairs and reads serverinfo. The real Windows clipboard is never touched.
#![cfg(windows)]
mod common;
use rand::rngs::OsRng;
use solclient::clip::{allowed, ClipSync};
use solclient::http::Net;
use solclient::identity::Identity;
use solclient::pair::pair_otp;
use solclient::serverinfo;
use std::process::Command;
use std::time::{Duration, Instant};

const UI: &str = "https://127.0.0.1:63990";
const TMP: &str = "E:/solinear-build/tmp/solclient-clip-otp";

fn curl(jar_flag: &str, path: &str, json: &str) -> String {
    let out = Command::new("curl.exe").args(["-sk", jar_flag, &format!("{TMP}/jar"), "-H", "Content-Type: application/json", "-d", json, &format!("{UI}{path}")]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The lab host's pid file names a live sunshine.exe (unlike lab.rs, an unknown pid is not "alive": this test must not guess).
fn host_alive() -> bool {
    let pid = std::fs::read_to_string(r"E:\solinear-lab-host\pid").unwrap_or_default();
    if pid.trim().is_empty() {
        return false;
    }
    let out = Command::new("tasklist").args(["/NH", "/FI", &format!("PID eq {}", pid.trim())]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains("sunshine.exe")
}

/// Leaves the host with no paired clients, however the test ends. The host is not stopped.
struct Lab;
impl Drop for Lab {
    fn drop(&mut self) {
        if std::path::Path::new(&format!("{TMP}/jar")).exists() {
            common::livehost::unpair_own(&format!("{TMP}/jar"));
        }
        let _ = std::fs::remove_dir_all(TMP);
    }
}

#[test]
#[ignore]
fn otp_pairing_and_clipboard_permission_with_lab_host() {
    let (Ok(pin), Ok(pass)) = (std::env::var("SOLCLIENT_LAB_OTP_PIN"), std::env::var("SOLCLIENT_LAB_OTP_PASS")) else {
        eprintln!("SKIPPED: set SOLCLIENT_LAB_OTP_PIN and SOLCLIENT_LAB_OTP_PASS (an OTP made in the lab host's web UI, valid 180 s)");
        return;
    };
    if !host_alive() {
        eprintln!("SKIPPED: the lab host is not running (start it with E:\\solinear-lab-host\\run.ps1 start, then make the OTP)");
        return;
    }
    let _ = std::fs::remove_dir_all(TMP);
    std::fs::create_dir_all(TMP).unwrap();
    let _lab = Lab;
    let mut net = Net::new("127.0.0.1", 63989, 63984);
    let t0 = Instant::now();
    let info = loop {
        match serverinfo::fetch(&mut net, false, "0123456789ABCDEF", &mut OsRng) {
            Ok(i) => break i,
            Err(e) if t0.elapsed() > Duration::from_secs(10) => panic!("lab host does not answer: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    };
    let id = Identity::load_or_create(&std::path::Path::new(TMP).join("identity")).unwrap();
    net.identity = Some(id.clone());
    // With no paired client the host gives a new one every permission (SPEC 6.5 / permissions): the clipboard bits are then set.
    curl("-c", "/api/login", r#"{"username":"lab","password":"labpass123"}"#);
    common::livehost::unpair_own(&format!("{TMP}/jar"));
    let before = common::livehost::listed_uuids(&format!("{TMP}/jar"));

    // Nobody types a PIN: pair_otp must return without the web UI's PIN tab.
    let cert = pair_otp(&mut net, &id, &pin, &pass, &mut OsRng).unwrap_or_else(|e| panic!("OTP pairing failed: {e} (a phase 4 reset is the known Apollo crash, SPEC 6.3; the OTP is spent, make another)"));
    common::livehost::record_own(&format!("{TMP}/jar"), &before); // so Lab::drop unpairs this client, and only it
    assert!(!cert.is_empty());
    assert_eq!(info.https_port, 63984);

    let after = serverinfo::fetch(&mut net, true, &id.uniqueid, &mut OsRng).unwrap();
    assert!(after.paired, "the host does not report us as paired over HTTPS");
    eprintln!("permission mask {:#x}, clipboard (push, pull) {:?}", after.permission, allowed(after.permission));
    assert_eq!(allowed(after.permission), (true, true), "a first client gets every permission");
    assert!(ClipSync::new(after.permission).is_ok());
}
