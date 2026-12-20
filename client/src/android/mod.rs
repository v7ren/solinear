//! The Android app's Rust side. `jni` is the only door from Java; this file is the session thread: it owns the `Stream`, and everything from Java reaches it
//! as an `Input` through a channel (so nothing from the UI thread touches the sockets). All decisions live in the plain modules (androidopts, androidkeys, androidpads, touch).
pub mod audio;
pub mod decode;
mod jni;

use crate::androidkeys::Keyboard;
use crate::androidopts::{parse_host, Motion, Options};
use crate::androidpads::{Axes, Pads};
use crate::http::Net;
use crate::session::{self, StreamConfig};
use crate::stream::Output;
use crate::touch::{Phase, Pointer, Tool, Touch};
use crate::{apps, identity, serverinfo, stream, Result};
use ndk::native_window::NativeWindow;
use rand::rngs::OsRng;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What Java sends while a stream runs.
pub enum Input {
    /// `from_pad`: the event's source is a gamepad or joystick (else a keyboard's arrows would be a dpad).
    Key { device: i32, code: i32, down: bool, from_pad: bool },
    /// The app goes to the background: everything held is let go.
    Release,
    /// action: 0 down, 1 up, 2 move, 3 cancel (all pointers); x and y in pixels of the video view, which is exactly the picture.
    Touch { id: u32, action: i32, x: f32, y: f32, pressure: f32, size: (i32, i32) },
    Axes { device: i32, axes: Axes },
    PadGone(i32),
    Motion { sensor: u8, v: [f32; 3] },
}

struct Running {
    stop: Arc<AtomicBool>,
    tx: Sender<Input>,
    thread: std::thread::JoinHandle<()>,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
/// "starting", "playing", "ended" or "error: ...", for the Java side to poll.
static STATUS: Mutex<String> = Mutex::new(String::new());
static STATS: Mutex<String> = Mutex::new(String::new());

fn set(m: &Mutex<String>, s: impl Into<String>) {
    *m.lock().unwrap_or_else(|e| e.into_inner()) = s.into();
}

fn get(m: &Mutex<String>) -> String {
    m.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn status() -> String {
    get(&STATUS)
}

pub fn stats() -> String {
    get(&STATS)
}

/// Shows a PIN prompt's worth of work: pairs with the host (blocks until the PIN is typed there). Returns the host's name.
pub fn pair(dir: &str, host: &str, pin: &str) -> Result<String> {
    let (host, port) = parse_host(host)?;
    let dir = Path::new(dir);
    let mut net = Net::new(&host, port, 0);
    let id = identity::Identity::load_or_create(dir)?;
    let info = serverinfo::fetch(&mut net, false, &id.uniqueid, &mut OsRng)?;
    net.https_port = info.https_port;
    net.identity = Some(id.clone());
    let cert = crate::pair::pair(&mut net, &id, pin, &mut OsRng)?;
    identity::save_host_cert(dir, &info.uniqueid, &cert)?;
    Ok(info.hostname)
}

/// "id<TAB>title" lines.
pub fn app_list(dir: &str, host: &str) -> Result<String> {
    let (host, port) = parse_host(host)?;
    let (mut net, uid) = Net::paired(&host, port, Path::new(dir))?;
    Ok(apps::list(&mut net, &uid, &mut OsRng)?.iter().map(|a| format!("{}\t{}\n", a.id, a.title)).collect())
}

/// Starts the session thread; returns at once, `status` tells how it goes. A running one is stopped first.
pub fn start(window: NativeWindow, dir: &str, host: &str, app_id: u32, options: &str) -> Result<()> {
    stop();
    let (host, port) = parse_host(host)?;
    let opts = Options::parse(options)?;
    let (dir, stop_flag) = (dir.to_string(), Arc::new(AtomicBool::new(false)));
    let (tx, rx) = channel();
    set(&STATUS, "starting");
    set(&STATS, "");
    let flag = stop_flag.clone();
    let thread = std::thread::spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&window, &dir, &host, port, app_id, &opts, &flag, rx)))
            .unwrap_or_else(|p| Err(format!("internal error: {}", panic_text(&p)).into()));
        set(&STATUS, match r {
            Ok(()) => "ended".to_string(),
            Err(e) => format!("error: {e}"),
        });
    });
    *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) = Some(Running { stop: stop_flag, tx, thread });
    Ok(())
}

/// Stops the stream and waits for the thread (it quits the host's app on its way out).
pub fn stop() {
    let r = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(r) = r {
        r.stop.store(true, Ordering::SeqCst);
        let _ = r.thread.join();
    }
}

pub(crate) fn panic_text(p: &Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "panic".into())
}

pub fn send(i: Input) {
    if let Some(r) = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = r.tx.send(i);
    }
}

#[allow(clippy::too_many_arguments)]
fn run(window: &NativeWindow, dir: &str, host: &str, port: u16, app_id: u32, o: &Options, stop: &AtomicBool, rx: Receiver<Input>) -> Result<()> {
    let (mut net, uid) = Net::paired(host, port, Path::new(dir))?;
    let list = apps::list(&mut net, &uid, &mut OsRng)?;
    let app = list.iter().find(|a| a.id == app_id).ok_or("the host no longer has that app")?;
    let cfg = StreamConfig { width: o.size.0, height: o.size.1, fps: o.fps, bitrate_kbps: o.bitrate_kbps(), audio_encryption: true, hevc: o.hevc, packet_size: session::DEFAULT_PACKET_SIZE, ten_bit: false, av1: false, surround: Default::default(), rfi: o.rfi, full_range: o.full_range };
    // The session is quit whatever happens below, or the host keeps encoding.
    // Only a launch that succeeded is quit: after a refused one the host's session may be another device's.
    let launched = session::start(&mut net, &uid, app, &cfg, &mut OsRng);
    let started = launched.is_ok();
    let got = launched.and_then(|session| stream::open(&mut crate::rtsp::Tcp::new(&session.rtsp_url)?, &session, &cfg)).and_then(|s| play(s, window, o, stop, &rx));
    if started {
        session::quit_at_end(&mut net, &uid, app.id, got.as_ref().err(), &mut OsRng, session::QUIT_TIMEOUT, session::QUIT_END_TIMEOUT);
    }
    got
}

fn play(mut s: stream::Stream, window: &NativeWindow, o: &Options, stop: &AtomicBool, rx: &Receiver<Input>) -> Result<()> {
    let (mut keys, mut pads, mut touch, mut motion) = (Keyboard::default(), Pads::with_phone_motion(), Touch::new(), Motion::default());
    touch.on = s.negotiated.host_features & 1 != 0;
    let result = (|| -> Result<()> {
        let mut video = decode::Decoder::new(s.negotiated.codec, window, o.size, o.fps, o.full_range)?;
        let mut audio = if o.sound { Some(audio::AudioOut::new()?) } else { None };
        let (t0, mut last_stats) = (Instant::now(), Instant::now());
        let (mut frames, mut dropped_by_decoder) = (0u64, 0u64);
        set(&STATUS, "playing");
        while !stop.load(Ordering::SeqCst) {
            let mut packets: Vec<Vec<u8>> = Vec::new();
            while let Ok(i) = rx.try_recv() {
                match i {
                    Input::Release => packets.extend(release(&mut keys, &mut pads, &mut touch)),
                    Input::Key { device, code, down, from_pad } => {
                        let (mine, p) = pads.key(device, code, down, from_pad);
                        packets.extend(p);
                        if !mine && !from_pad {
                            packets.extend(keys.key(code, down));
                        }
                    }
                    Input::Touch { id, action, x, y, pressure, size } => {
                        if action == 3 {
                            touch.cancel_all(&mut packets);
                        } else {
                            let phase = [Phase::Down, Phase::Up, Phase::Update][action as usize % 3];
                            let p = Pointer { id, tool: Tool::Touch, phase, in_contact: true, x: x as i32, y: y as i32, pressure, contact: None, barrel: false, tilt: None, rotation: None };
                            touch.pointer(&p, (0, 0, size.0, size.1), &mut packets);
                        }
                    }
                    Input::Axes { device, axes } => packets.extend(pads.axes(device, axes)),
                    Input::PadGone(d) => packets.extend(pads.remove(d)),
                    Input::Motion { sensor, v } => packets.extend(motion.sample(sensor, v, o.rotation, t0.elapsed().as_millis() as u64)),
                }
            }
            // Input is only sent when the switch is on (the Java side also sends nothing then); the packets are still built so the counters match.
            if o.send_input {
                for p in &packets {
                    s.control.send_input(p)?;
                }
            }
            let (mut need_idr, mut broken) = (false, Ok(()));
            s.step(|out| match out {
                Output::Frame(f) => {
                    frames += 1;
                    match video.push(&f.data) {
                        Ok(true) => {}
                        Ok(false) => {
                            dropped_by_decoder += 1;
                            need_idr = true;
                        }
                        Err(e) => broken = Err(e),
                    }
                }
                Output::Audio(a) => {
                    if let (Some(au), false) = (&mut audio, a.is_gap()) {
                        if let Err(e) = au.push(&a.data) {
                            broken = Err(e);
                        }
                    }
                }
            })?;
            broken?; // a codec error ends the stream with its text
            for (c, rate, sensor) in s.take_motion() {
                motion.enable(c, rate, sensor);
            }
            if need_idr {
                s.request_idr()?;
            }
            video.drain()?;
            if last_stats.elapsed() >= Duration::from_secs(1) {
                last_stats = Instant::now();
                let a = audio.as_ref().map_or("sound off".to_string(), |a| format!("audio played {}, dropped {}", a.played, a.dropped));
                set(&STATS, format!("frames {frames}, shown {}, dropped by the decoder {dropped_by_decoder}, IDR requests {}, RFI requests {}, {}, {a}", video.presented, s.idr_requests(), s.rfi_requests(), s.loss_reasons()));
            }
        }
        Ok(())
    })();
    // Whatever the host still holds is released: pads leave, fingers lift, keys come up.
    if o.send_input {
        for p in &release(&mut keys, &mut pads, &mut touch) {
            let _ = s.control.send_input(p);
        }
    }
    let _ = s.finish();
    result
}

/// Whatever the host still holds is let go: fingers lift, keys come up, pads leave.
fn release(keys: &mut Keyboard, pads: &mut Pads, touch: &mut Touch) -> Vec<Vec<u8>> {
    let mut end = Vec::new();
    touch.cancel_all(&mut end);
    end.extend(keys.release_all());
    end.extend(pads.remove_all());
    end
}
