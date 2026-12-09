//! "Always reachable" on Windows (docs/plan-always-reachable.md): `solinear-net --service` runs as the SolinearNet
//! service, so this PC is on the tailnet before anyone signs in. `solinear always-reachable on|off|status` from an
//! administrator prompt registers or removes it; the app then attaches to it (net.rs).
use crate::apollo::{self, sc, service_state};
use crate::store::{self, MAC};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub const SERVICE: &str = "SolinearNet";
const ACCOUNT: &str = r"NT SERVICE\SolinearNet"; // virtual service account: network and its own folder, nothing else

pub fn root() -> PathBuf {
    PathBuf::from(std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into())).join(SERVICE)
}

pub fn attach_file() -> PathBuf {
    root().join("attach").join("attach.json")
}

/// The service's state number ("4" = running), "" when not registered.
pub fn state() -> String {
    if MAC { String::new() } else { service_state(SERVICE) }
}

pub fn installed() -> bool {
    !state().is_empty()
}

/// The service's command line. Refuses values that could break out of their quotes.
fn bin_path(helper: &Path, root: &Path, host: &str, login_server: Option<&str>) -> Result<String, String> {
    let mut s = format!("\"{}\" --service \"{}\" --hostname \"{host}\"", helper.display(), root.display());
    let url = login_server.filter(|u| u.starts_with("https://"));
    if host.contains(['"', '\\']) || url.is_some_and(|u| u.contains(['"', ' ', '\\'])) {
        return Err("The computer name or login server has characters a service can't take.".into());
    }
    if let Some(u) = url {
        s += &format!(" --login-server \"{u}\"");
    }
    Ok(s)
}

/// A service must not run an exe a normal user can replace.
fn under(exe: &Path, dir: &str) -> bool {
    !dir.is_empty() && exe.to_string_lossy().to_lowercase().starts_with(&format!("{}\\", dir.to_lowercase()))
}

/// `whoami /user /fo csv /nh` prints "domain\name","S-1-5-…".
fn parse_sid(out: &str) -> Option<String> {
    let sid = out.trim().rsplit(',').next()?.trim_matches('"');
    (sid.starts_with("S-1-") && sid[4..].bytes().all(|b| b.is_ascii_digit() || b == b'-')).then(|| sid.to_string())
}

/// icacls arguments: SYSTEM, Administrators and the service only; nothing inherited from ProgramData.
fn lock_args(root: &str) -> Vec<String> {
    [root, "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", &format!("{ACCOUNT}:(OI)(CI)M")]
        .map(String::from).to_vec()
}

/// icacls arguments: the one user may read where the control API is.
fn share_args(attach: &str, sid: &str) -> Vec<String> {
    vec![attach.into(), "/grant:r".into(), format!("*{sid}:(OI)(CI)R")]
}

/// Copies the tailnet identity (not the service's own host.json and log).
fn copy_state(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (name, kind) = (e.file_name(), e.file_type()?);
        if kind.is_dir() {
            copy_state(&e.path(), &to.join(name))?;
        } else if kind.is_file() && name != "host.json" && name != "net.log" {
            std::fs::copy(e.path(), to.join(name))?;
        }
    }
    Ok(())
}

fn run(program: &str, args: &[String]) -> Result<String, String> {
    let o = store::quiet(Command::new(program).args(args)).output().map_err(|e| e.to_string())?;
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    if o.status.success() { Ok(out) } else { Err(format!("{program} failed: {} {}", out.trim(), String::from_utf8_lossy(&o.stderr).trim())) }
}

fn checks() -> Result<(), String> {
    if MAC {
        return Err("Windows only.".into());
    }
    if !crate::admin::is_admin() {
        return Err("Run this from an administrator prompt.".into());
    }
    if crate::instance::ask_running_to_show() {
        return Err("Quit Solinear first (tray icon, Quit).".into()); // two nodes on one identity fight
    }
    Ok(())
}

fn enable() -> Result<(), String> {
    checks()?;
    if installed() {
        return Err("Already on.".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if !["ProgramFiles", "ProgramW6432"].iter().any(|v| under(&exe, &std::env::var(v).unwrap_or_default())) {
        return Err("Install Solinear with the .msi first: a service can't run from a folder anyone can change.".into());
    }
    let helper = exe.with_file_name("solinear-net.exe");
    if !helper.exists() {
        return Err("solinear-net.exe is missing. Reinstall Solinear.".into());
    }
    let cfg = store::load();
    let identity = store::data_dir().join("net");
    if cfg.get("host").and_then(|v| v.as_bool()) != Some(true) || !identity.join("tailscaled.state").exists() {
        return Err("Sign in and turn hosting on in Solinear first.".into());
    }
    let sid = parse_sid(&run("whoami", &["/user", "/fo", "csv", "/nh"].map(String::from))?).ok_or("Couldn't read your user id.")?;
    let bin = bin_path(&helper, &root(), &crate::moonlight::hostname(), cfg.get("login_server").and_then(|v| v.as_str()))?;
    sc(&["create", SERVICE, "binPath=", &bin, "start=", "auto", "obj=", ACCOUNT, "DisplayName=", "Solinear network"]);
    if !installed() {
        return Err("Windows didn't register the service.".into());
    }
    set_up(&identity, &sid).map_err(|why| {
        undo(why, stop(), || {
            sc(&["delete", SERVICE]);
            let _ = std::fs::remove_dir_all(root());
        })
    })
}

/// After a failed `on`: remove what it made, but only once the node is stopped (deleting a running service leaves it
/// running, now with nothing to turn it off by).
fn undo(why: String, stopped: Result<(), String>, remove: impl FnOnce()) -> String {
    match stopped {
        Ok(()) => {
            remove();
            why
        }
        Err(e) => format!("{why} {e} Left in place: the {SERVICE} service and {}. Restart the PC, then run: solinear always-reachable off", root().display()),
    }
}

fn set_up(identity: &Path, sid: &str) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    sc(&["failure", SERVICE, "reset=", "86400", "actions=", "restart/5000/restart/5000/restart/60000"]);
    sc(&["failureflag", SERVICE, "1"]); // also when it reports a failed start, not only when it crashes
    let root = root();
    // ProgramData lets any user create folders: whatever is there is not trusted
    if root.symlink_metadata().is_ok() {
        std::fs::remove_dir_all(&root).map_err(io)?;
    }
    std::fs::create_dir(&root).map_err(io)?; // fails if someone made it again just now
    let path = root.to_string_lossy().into_owned();
    run("icacls", &[path.clone(), "/setowner".into(), "*S-1-5-32-544".into()])?;
    run("icacls", &lock_args(&path))?;
    let attach = root.join("attach");
    std::fs::create_dir(&attach).map_err(io)?;
    std::fs::create_dir(root.join("state")).map_err(io)?; // also fails on one planted before the lock
    run("icacls", &share_args(&attach.to_string_lossy(), sid))?;
    copy_state(identity, &root.join("state")).map_err(io)?;
    sc(&["start", SERVICE]);
    let end = Instant::now() + Duration::from_secs(30);
    while state() != "4" || !attach_file().exists() {
        if Instant::now() > end {
            return Err("The service didn't start.".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    apollo::stream_start_type("auto");
    Ok(())
}

fn stop() -> Result<(), String> {
    sc(&["stop", SERVICE]);
    let end = Instant::now() + Duration::from_secs(20);
    while state() != "1" {
        if Instant::now() > end {
            return Err("The service didn't stop.".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(())
}

fn disable() -> Result<(), String> {
    checks()?;
    if !installed() {
        return Err("Already off.".into());
    }
    stop()?;
    // the service's identity is the newer one (key renewals, account switches)
    let identity = root().join("state");
    if identity.join("tailscaled.state").exists() {
        copy_state(&identity, &store::data_dir().join("net")).map_err(|e| e.to_string())?;
    }
    sc(&["delete", SERVICE]);
    apollo::stream_start_type("demand");
    std::fs::remove_dir_all(root()).map_err(|e| e.to_string())
}

/// `solinear always-reachable on|off|status`. A GUI exe: pipe it (`| Out-Host`) to wait and see the answer.
pub fn cli(args: &[String]) -> i32 {
    let done = match args.first().map(String::as_str) {
        Some("on") => enable().map(|_| "Always reachable is on.".to_string()),
        Some("off") => disable().map(|_| "Always reachable is off.".to_string()),
        Some("status") => Ok(match state().as_str() { "" => "off".into(), "4" => "on, running".into(), n => format!("on, service state {n}") }),
        _ => Err("usage: solinear always-reachable on|off|status".into()),
    };
    match done {
        Ok(m) => {
            println!("{m}");
            0
        }
        Err(e) => {
            println!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_command_line_is_quoted_and_rejects_injection() {
        let h = Path::new(r"C:\Program Files\Solinear\solinear-net.exe");
        let r = Path::new(r"C:\ProgramData\SolinearNet");
        assert_eq!(bin_path(h, r, "pc", None).unwrap(), r#""C:\Program Files\Solinear\solinear-net.exe" --service "C:\ProgramData\SolinearNet" --hostname "pc""#);
        assert!(bin_path(h, r, "pc", Some("https://hs.example")).unwrap().ends_with(r#"--login-server "https://hs.example""#));
        assert!(bin_path(h, r, "pc", Some("http://plain")).unwrap().ends_with(r#"--hostname "pc""#));
        assert!(bin_path(h, r, r#"a" --service "x"#, None).is_err());
        assert!(bin_path(h, r, "pc", Some(r#"https://x" --token y"#)).is_err());
    }

    #[test]
    fn only_program_files_installs_may_become_a_service() {
        assert!(under(Path::new(r"C:\Program Files\Solinear\solinear.exe"), r"c:\program files"));
        assert!(!under(Path::new(r"C:\Program Files Evil\solinear.exe"), r"C:\Program Files"));
        assert!(!under(Path::new(r"E:\build\solinear.exe"), r"C:\Program Files"));
        assert!(!under(Path::new(r"C:\x\solinear.exe"), ""));
    }

    #[test]
    fn folder_is_closed_to_other_users() {
        assert_eq!(parse_sid("\"pc\\ren\",\"S-1-5-21-1-2-3-1001\"\r\n").as_deref(), Some("S-1-5-21-1-2-3-1001"));
        assert_eq!(parse_sid("\"a\",\"S-1-5-21:(F)\""), None);
        let a = lock_args("r");
        assert!(a.contains(&"/inheritance:r".to_string()) && !a.iter().any(|x| x.contains("S-1-5-32-545") || x.contains("S-1-1-0")));
        assert_eq!(share_args("a", "S-1-5-21-9"), ["a", "/grant:r", "*S-1-5-21-9:(OI)(CI)R"]);
    }

    #[test]
    fn a_service_that_will_not_stop_is_left_in_place_and_reported() {
        let mut removed = false;
        assert_eq!(undo("x".into(), Ok(()), || removed = true), "x");
        assert!(removed);
        let m = undo("x".into(), Err("stuck".into()), || panic!("removed a running service"));
        assert!(m.contains("stuck") && m.contains("Left in place") && m.contains(SERVICE));
    }

    #[test]
    fn identity_is_copied_without_the_services_own_files() {
        let d = std::env::temp_dir().join(format!("solinear-test-{}", uuid::Uuid::new_v4()));
        let (from, to) = (d.join("from"), d.join("to"));
        std::fs::create_dir_all(from.join("sub")).unwrap();
        for f in ["tailscaled.state", "host.json", "net.log", "sub/k"] {
            std::fs::write(from.join(f), f).unwrap();
        }
        copy_state(&from, &to).unwrap();
        assert!(to.join("tailscaled.state").exists() && to.join("sub/k").exists());
        assert!(!to.join("host.json").exists() && !to.join("net.log").exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}
