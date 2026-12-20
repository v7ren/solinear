#![cfg(any(windows, target_os = "macos"))]
//! The option lists Solinear sends to `solclient play` are accepted by this OS's parser, and an unknown option is not. Runs the real binary against an empty state folder: all options are
//! read first, then the run stops at "no client identity", before any network, window or sound.
use std::process::Command;

fn stderr_of(opts: &[&str]) -> String {
    let home = std::env::temp_dir().join(format!("solclient-no-such-home-{}", std::process::id())); // never created
    let out = Command::new(env!("CARGO_BIN_EXE_solclient")).args(["play", "[::1]:57989", "Desktop", "--mute", "--volume", "0"]).args(opts).env("SOLCLIENT_HOME", home).env_remove("SOLCLIENT_RX_OPT").output().unwrap();
    assert!(!out.status.success());
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn the_options_solinear_sends_are_accepted() {
    let base = ["--size", "1920x1080", "--fps", "60", "--bitrate", "20000", "--packet-size", "1184", "--reconnect"];
    let lists: [Vec<&str>; 5] = [
        [&base[..], &["--fullscreen", "--send-input"]].concat(),
        [&base[..], &["--codec", "h264", "--vsync", "--send-input"]].concat(),
        [&base[..], &["--codec", if cfg!(target_os = "macos") { "h264" } else { "hevc" }, "--fullscreen", "--vsync", "--send-input"]].concat(),
        vec!["--send-input", "--fullscreen"],
        vec!["--monitor", "secondary", "--seconds", "12", "--send-input"],
    ];
    for l in lists {
        let e = stderr_of(&l);
        assert!(e.contains("no client identity"), "{l:?}: {e}");
    }
    assert!(!stderr_of(&["--frobnicate"]).contains("no client identity"));
}
