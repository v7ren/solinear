//! `solclient play` on macOS: one thread, the main one (AppKit insists), pumps the window's events, steps the stream, decodes every frame and shows every picture as soon as it is decoded, as `win::play` does.
use super::audio_out::AudioOut;
use super::capture;
use super::decode::{self, Decoder};
use super::opus::OpusDecoder;
use super::pads::GcPads;
use super::present::Window;
use crate::macinput::{Capture, Ev};
use crate::overlay::{self, Rolls};
use crate::pads::Poller;
use crate::playargs::{self, Args, Choice};
use crate::reconnect::{self, Event, Heard, Machine, Over, Poll, Reopen, Tries};
use crate::session::{self, Session, StreamConfig};
use crate::stream::{self, Output, Stream};
use crate::video::Codec;
use crate::{apps, rtsp, Result};
use objc2::MainThreadMarker;
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
use rand::rngs::OsRng;
use std::sync::atomic::AtomicBool;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Played {
    /// The totals of the streams a reconnect replaced (`Video` adds the last stream's), and of the reconnects themselves.
    earlier: crate::video::Stats,
    link: reconnect::Totals,
    /// The run ended while the stream was lost (window closed or time up during an outage): the last stream is dead, its end says nothing (`reconnect::totals_at_end`).
    dead: bool,
    codec: Codec,
    decoded: u64,
    presented: u64,
    avg_decode_ms: f64,
    audio: Option<crate::audio::PaceStats>,
    captured: u64,
    /// Per presented picture: its frame's host processing (0.1 ms units) and first packet to handed to the display layer (us).
    lat: Vec<(u16, u32)>,
    /// The window line, sampled about 1 s after the first picture.
    win: Option<String>,
}

/// `play <query> [options]`: opens a window, plays until it is closed, Esc is pressed (without `--send-input`), Ctrl+Option+Shift+Q is pressed or `--seconds` have passed, and quits the session on every way out.
pub fn command(host: &str, port: u16, query: &str, opts: &[&str], dir: &std::path::Path) -> Result<()> {
    objc2::rc::autoreleasepool(|_| command_in_pool(host, port, query, opts, dir))
}

fn command_in_pool(host: &str, port: u16, query: &str, opts: &[&str], dir: &std::path::Path) -> Result<()> {
    let args = playargs::parse(opts)?;
    crate::stream::set_loss_log(args.loss_log);
    crate::rxopt::from_env()?; // a misspelt SOLCLIENT_RX_OPT stops here, before anything starts
    let mtm = MainThreadMarker::new().ok_or("play must run on the main thread")?;
    let hevc = decode::supported(Codec::Hevc);
    if args.codec == Choice::Hevc && !hevc {
        return Err("--codec hevc: this Mac has no hardware HEVC decoder".into());
    }
    let (mut net, uid) = crate::http::Net::paired(host, port, dir)?;
    let list = apps::list(&mut net, &uid, &mut OsRng)?;
    let app = apps::find(&list, query).ok_or_else(|| format!("no app {query:?} on the host"))?;
    let sc = StreamConfig { width: args.size.0, height: args.size.1, fps: args.fps, bitrate_kbps: playargs::bitrate(&args), audio_encryption: true, hevc: args.codec != Choice::H264 && hevc, packet_size: args.packet_size, ten_bit: false, av1: false, surround: Default::default(), rfi: args.rfi, full_range: args.full_range };
    let mut window = Window::new(mtm, args.size, args.secondary, args.fullscreen)?;
    if args.send_input {
        println!("{}", crate::shortcuts::LEAVE_HINT_MAC);
    }
    let session = session::start(&mut net, &uid, app, &sc, &mut OsRng)?;
    eprintln!("{}", stream::STARTED_LINE); // Solinear reads this line
    // `net` is copied: a reopen try runs on a thread of its own, while this one keeps pumping the window.
    let reopen = args.reconnect.then(|| reconnect::reopener(net.clone(), uid.clone(), app.clone(), sc, None));
    let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(&args, &mut window, &session, &sc, reopen.as_ref()))).unwrap_or_else(|_| Err("the play loop panicked".into()));
    window.close();
    drop(window); // before the blocking quit
    if got.is_ok() {
        eprintln!("{}", stream::ENDED_LINE); // Solinear reads this line; a failed run is not announced: Solinear retries it
    }
    session::quit_at_end(&mut net, &uid, app.id, got.as_ref().err(), &mut OsRng, session::QUIT_TIMEOUT, session::QUIT_END_TIMEOUT);
    let (p, v) = got?;
    let audio = p.audio.map_or("no audio".into(), |a| format!("audio played {}, dropped late {}, found empty {}", a.played, a.dropped, a.found_empty));
    let more = Some(reconnect::summary(&p.link, None)).filter(|s| !s.is_empty()).map_or(String::new(), |s| format!(", {s}"));
    println!("{:?}: frames received {}, dropped {}, decoded {}, presented {}, average decode {:.2} ms, {audio}, input packets captured {} (sending {}){more}", p.codec, v.frames, v.dropped, p.decoded, p.presented, p.avg_decode_ms, p.captured, if args.send_input { "on" } else { "off" });
    if args.stats {
        println!("stats: {:.1} pictures handed to the display layer per second (the screen shows the last one of each refresh), {} packets recovered by FEC, {} bytes of video received", p.presented as f64 / v.seconds.max(0.001), v.recovered, v.bytes);
        println!("{}", crate::bench::latency_line(&p.lat));
        println!("{}", p.win.as_deref().unwrap_or("window: no picture was presented, not sampled"));
    }
    Ok(())
}

struct Video {
    frames: u64,
    dropped: u64,
    recovered: u64,
    bytes: u64,
    seconds: f64,
}

/// `reopen`: with `--reconnect`, how a lost stream is opened again (`run`).
fn play(args: &Args, window: &mut Window, session: &Session, sc: &StreamConfig, reopen: Option<&Reopen>) -> Result<(Played, Video)> {
    let mut s = stream::open(&mut rtsp::Tcp::new(&session.rtsp_url)?, session, sc)?;
    let t0 = Instant::now();
    let played = run(args, window, &mut s, reopen.map(|r| (r, sc.bitrate_kbps)));
    let seconds = t0.elapsed().as_secs_f64();
    let seen = s.video.stats();
    let st = s.finish().map(|(v, _)| v);
    played.and_then(|p| {
        let v = reconnect::totals_at_end(st, seen, p.dead)? + p.earlier;
        Ok((p, Video { frames: v.frames, dropped: v.dropped, recovered: v.recovered, bytes: v.bytes, seconds }))
    })
}

/// The Opus decoder and the output queue; muted: neither is made, so no sound can come out. None (and a line on stderr) when either fails.
fn open_audio(args: &Args) -> Option<(OpusDecoder, AudioOut)> {
    (!args.muted).then(|| OpusDecoder::new().and_then(|d| Ok((d, AudioOut::new(false, args.volume)?)))).and_then(|r| r.map_err(|e| eprintln!("no audio: {e}")).ok())
}

/// How an outage ended.
enum Outage {
    /// The window was closed, a key or the time ended it.
    Closed,
    /// The old stream was heard again before a new one opened; what was held when the outage began (to send).
    Old(Vec<Vec<u8>>),
    New(Box<Stream>),
}

/// The stream is gone: the window stays with its last picture and a "reconnecting" line, and `reopen` is tried (rules: `reconnect`) while it is pumped. New: a new, running
/// stream. Old: the old one is back. Closed: the window was closed, Esc or the leave chord was pressed or the seconds ran out meanwhile. Err: given up, or the host no longer runs the app.
fn outage(args: &Args, window: &mut Window, capture: &mut Capture, s: &mut Stream, heard: &mut Heard, machine: &mut Machine, reopen: (&Reopen, u32, &Arc<AtomicBool>), (t0, shown_ms, why): (Instant, u64, String)) -> Result<Outage> {
    let now = || t0.elapsed().as_millis() as u64;
    // Nothing stays held and the mouse is free. The host lets go of held keys itself when the old session ends (SPEC input 1.6); the new session starts with nothing down.
    // The releases are kept: if the old stream comes back, the host still holds those keys and gets them then (`Outage::Old`).
    capture.event(Ev::Focus(false));
    let mut held = capture.take();
    capture::apply(capture.mouse_actions());
    eprintln!("connection lost ({why}): reconnecting");
    // Nothing is sent to the host: the old stream stays as it is, in case it comes back (below); else the host's own 10 s timeout ends it.
    let down = Event::Down { since_ms: shown_ms };
    let (reopen, kbps, cancel) = reopen;
    let mut tries = Tries::begin(machine, now(), down, down, why, cancel);
    let mut drawn = None::<Instant>;
    loop {
        // One pool per turn, as in `run`: the window's events and the overlay autorelease objects that would otherwise pile up for the whole outage.
        let turn = objc2::rc::autoreleasepool(|_| -> Result<ControlFlow<Outage>> {
            tries.check(machine, now())?;
            let open = window.pump(|e| {
                if let Some(ev) = capture::convert(e) {
                    capture.event(ev);
                }
            });
            if !open || capture.close || args.seconds.is_some_and(|n| t0.elapsed() >= Duration::from_secs(n)) {
                tries.late();
                return Ok(ControlFlow::Break(Outage::Closed));
            }
            // What is pressed or moved now never reaches the host; Esc and the leave chord still end the player (`capture.close`).
            capture.release_all();
            drop(capture.take());
            capture::apply(capture.mouse_actions());
            let mut opened = match tries.poll(machine, now(), reopen, kbps, true)? {
                Poll::Open(new) => Some(new),
                _ => None,
            };
            if opened.is_none() && heard.back(s) {
                // The old stream is heard again before a try gave a new one: no reconnect, carry on with it (unless a new one just arrived).
                opened = tries.abandon(machine, now());
                if opened.is_none() {
                    eprintln!("the old stream is back: no reconnect");
                    return Ok(ControlFlow::Break(Outage::Old(std::mem::take(&mut held))));
                }
            }
            if let Some(new) = opened {
                return Ok(ControlFlow::Break(Outage::New(new)));
            }
            if drawn.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) {
                drawn = Some(Instant::now());
                window.set_overlay(Some(&reconnect::status(None, machine.progress(now()))));
            }
            Ok(ControlFlow::Continue(()))
        })?;
        if let ControlFlow::Break(done) = turn {
            return Ok(done);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// `reopen`: the way to open the stream again and the bitrate to ask for; None: a lost stream ends the player, as it always did.
fn run(args: &Args, window: &mut Window, s: &mut Stream, reopen: Option<(&Reopen, u32)>) -> Result<Played> {
    let mut codec = s.negotiated.codec;
    if args.codec == Choice::Hevc && codec != Codec::Hevc {
        return Err("--codec hevc: the host does not offer HEVC".into());
    }
    let up = Instant::now(); // the stream is up: the first-frame line counts from here, as on Windows
    let mut decoder = Decoder::new(codec, false)?.full_range(args.full_range);
    // Muted: no decoder and no queue are made, so no sound can come out.
    let mut audio = open_audio(args);
    let mut capture = Capture::new(window.client(), args.size);
    capture.esc_closes = crate::shortcuts::esc_closes(args.send_input);
    capture.overlay = args.overlay || overlay::env_on(std::env::var("SOLCLIENT_OVERLAY").ok().as_deref());
    // The on-screen stats: the rolling windows are fed only while it is on; its text is made and set about once a second.
    let (mut ov_on, mut ov_at, mut rolls) = (false, Instant::now(), Rolls::new());
    if args.capture_mouse {
        capture.arm_mouse();
    }
    let mut pads = args.gamepads.then(|| {
        let mut p = Poller::new();
        p.rumble = false; // not built: the arrival must not claim it
        (p, GcPads::default())
    });
    let (t0, mut was_front) = (Instant::now(), false);
    let (mut decoded, mut presented, mut decode_time, mut captured) = (0u64, 0u64, Duration::ZERO, 0u64);
    let (mut lat, mut win, mut first_shown) = (Vec::new(), None, None::<Instant>);
    let (mut open, mut dead) = (true, false); // dead: the loop ended with the stream lost, so nothing can be sent on it
    let (mut occ_at, mut occ) = (Instant::now(), (0u32, 0u32));
    // Reconnect (`--reconnect`): the rules and totals of `reconnect`, what the replaced streams and audio outputs counted, when the last picture was shown (ms since `t0`), and when the host was last heard.
    let (mut machine, mut earlier_video, mut earlier_pace) = (Machine::default(), crate::video::Stats::default(), crate::audio::PaceStats::default());
    let (mut shown_ms, mut heard) = (0u64, Heard::now());
    let cancel = Arc::new(AtomicBool::new(false));
    let _over = Over(cancel.clone()); // set when this ends, on any way out: reopen tries still running then end what they open
    // No App Nap or timer coalescing for the loop while it streams.
    let proc = NSProcessInfo::processInfo();
    let activity = proc.beginActivityWithOptions_reason(NSActivityOptions::UserInitiated | NSActivityOptions::LatencyCritical, &NSString::from_str("streaming"));
    // A panic in the loop must still release keys and the mouse: it is caught, cleaned up after, and resumed.
    let looped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
        while open && !capture.close && args.seconds.is_none_or(|n| t0.elapsed() < Duration::from_secs(n)) {
            // One pool per turn: AppKit and the pad calls autorelease objects that would otherwise pile up for the whole session.
            objc2::rc::autoreleasepool(|_| -> Result<()> {
                open = window.pump(|e| {
                    if let Some(ev) = capture::convert(e) {
                        capture.event(ev);
                    }
                });
                capture.client = window.client();
                if occ_at.elapsed() >= Duration::from_secs(1) {
                    occ = (occ.0 + u32::from(window.occluded()), occ.1 + 1);
                    occ_at = Instant::now();
                }
                if capture.overlay != ov_on {
                    ov_on = capture.overlay;
                    (rolls, ov_at) = (Rolls::new(), Instant::now() - Duration::from_secs(1)); // show at once
                    if !ov_on {
                        window.set_overlay(None);
                    }
                }
                let front = window.foreground();
                if front != was_front {
                    was_front = front;
                    capture.event(Ev::Focus(front));
                }
                capture::apply(capture.mouse_actions());
                let mut packets = capture.take();
                if let Some((poller, gc)) = &mut pads {
                    gc.refresh();
                    poller.send_input = args.send_input;
                    packets.extend(poller.turn(t0.elapsed().as_millis() as u64, front, gc));
                    s.take_rumble();
                }
                let sent = crate::pads::deliver(packets, &mut captured, args.send_input, |p| s.control.send_input(p));
                // A send only fails on a dead control connection: with a reconnect to come, `step` reports that below.
                if let (Err(e), None) = (sent, reopen) {
                    return Err(e);
                }

                let mut failed: Result<()> = Ok(());
                let stepped = s.step_for(Duration::from_millis(5), |o| match o {
                    Output::Audio(a) => {
                        if let Some((d, out)) = &mut audio {
                            match d.decode(&a.data) {
                                Ok(pcm) => out.write(&pcm),
                                Err(e) => {
                                    eprintln!("audio stopped: {e}");
                                    audio = None;
                                }
                            }
                        }
                    }
                    Output::Frame(f) if failed.is_ok() => {
                        let t = Instant::now();
                        match decoder.decode(&f.data) {
                            Ok(pics) => {
                                let took = t.elapsed();
                                decode_time += took;
                                decoded += pics.len() as u64;
                                // Every picture is shown as soon as it is decoded, in order: none is replaced. After a long stall up to 128 queued frames are decoded and shown one after another (about 0.2 s of fast catch-up).
                                for p in pics {
                                    let shown_at = ov_on.then(Instant::now);
                                    window.show(p);
                                    presented += 1;
                                    shown_ms = t0.elapsed().as_millis() as u64;
                                    machine.on(shown_ms, Event::Picture);
                                    if first_shown.is_none() {
                                        eprintln!("{}", stream::first_frame_line(up.elapsed().as_millis())); // Solinear reads this line
                                        first_shown = Some(Instant::now());
                                    }
                                    lat.push((f.host_100us, f.t_first.elapsed().as_micros().min(u128::from(u32::MAX)) as u32));
                                    if let Some(shown_at) = shown_at {
                                        let now = t0.elapsed().as_secs_f64();
                                        rolls.decode.push(now, took.as_secs_f64() * 1000.0);
                                        rolls.present.push(now, shown_at.elapsed().as_secs_f64() * 1000.0);
                                        rolls.packet.push(now, f.t_first.elapsed().as_secs_f64() * 1000.0);
                                        if f.host_100us > 0 {
                                            rolls.host.push(now, f64::from(f.host_100us) / 10.0);
                                        }
                                    }
                                }
                            }
                            Err(e) => failed = Err(e),
                        }
                    }
                    Output::Frame(_) => {}
                });
                // The stream is gone for a network reason, or the host is silent: reopen it, keeping the window and its picture. Not when the host ended it (it said so, or the app is gone), nor ours (decode, window).
                let away = match stepped {
                    Err(e) if reconnect::starts_outage(reopen.is_some(), &e) => Some(e.to_string()),
                    Err(e) => return Err(e),
                    Ok(()) => None,
                };
                failed?;
                if let Some(why) = away.or_else(|| reopen.and_then(|_| heard.silent(s))) {
                    // Leaving in the turn the stream was lost: no outage, the stream is dead.
                    if !open || capture.close || args.seconds.is_some_and(|n| t0.elapsed() >= Duration::from_secs(n)) {
                        (dead, open) = (true, false);
                        return Ok(());
                    }
                    let Some((reopen, kbps)) = reopen else { return Err("no way to reopen the stream".into()) };
                    // The sound is off meanwhile and starts again with the new stream (a new decoder and queue).
                    let had_audio = audio.is_some();
                    if let Some((_, out)) = audio.take() {
                        earlier_pace = earlier_pace + out.stats();
                    }
                    capture.hold_mouse_off(true); // nothing captures the mouse while the stream is away
                    let got = outage(args, window, &mut capture, s, &mut heard, &mut machine, (reopen, kbps, &cancel), (t0, shown_ms, why));
                    capture.hold_mouse_off(false);
                    let old_back = matches!(got, Ok(Outage::Old(_)));
                    match got {
                        Ok(Outage::New(new)) => {
                            let mut old = std::mem::replace(s, *new);
                            old.control.forget(); // the host has replaced that session: a disconnect now would end the new one
                            let seen = old.video.stats();
                            earlier_video = earlier_video + old.video.finish().unwrap_or(seen);
                            let _ = old.audio.finish();
                            codec = s.negotiated.codec;
                            if codec != decoder.codec {
                                decoder = Decoder::new(codec, false)?.full_range(args.full_range);
                            }
                        }
                        Ok(Outage::Old(held)) => reconnect::held_to_host(held, args.send_input, |p| s.control.send_input(p))?,
                        other => {
                            (dead, open) = (true, false); // closed, or given up: the old stream is dead
                            return other.map(|_| ());
                        }
                    }
                    if had_audio {
                        audio = open_audio(args);
                    }
                    if let (Some((p, _)), false) = (&mut pads, old_back) {
                        *p = Poller::new(); // the new session knows no pad: each one arrives again
                        p.rumble = false;
                    }
                    // What was pressed while the stream was away never reached the host: forget it. The next turn tells the focus again.
                    capture.event(Ev::Focus(false));
                    drop(capture.take());
                    capture::apply(capture.mouse_actions());
                    was_front = false;
                    (heard, rolls, ov_at) = (Heard::now(), Rolls::new(), Instant::now() - Duration::from_secs(1));
                    if !ov_on {
                        window.set_overlay(None);
                    }
                    machine.on(t0.elapsed().as_millis() as u64, Event::Opened);
                    return Ok(());
                }
                if ov_on && ov_at.elapsed() >= Duration::from_secs(1) {
                    ov_at = Instant::now();
                    let more = reconnect::summary(&machine.totals, None);
                    let text = rolls.text(t0.elapsed().as_secs_f64(), args.size, &format!("{codec:?}"), &(s.video.stats() + earlier_video), s.control.rtt_ms(), false);
                    window.set_overlay(Some(&if more.is_empty() { text } else { format!("{text}\n{more}") }));
                }
                if decoder.take_lost() {
                    s.request_idr()?; // the host sends the parameter sets only with an IDR frame: without one the picture would freeze for good
                }
                if win.is_none() && first_shown.is_some_and(|t| t.elapsed() >= Duration::from_secs(1)) {
                    let (ok, line) = window.probe();
                    if !ok {
                        eprintln!("warning: the window is covered or on another space 1 s after the first picture ({line})");
                    }
                    win = Some(line);
                }
                Ok(())
            })?;
        }
        Ok(())
    }));
    unsafe { proc.endActivity(&activity) };
    // Every way out: let go of what the host holds, give the cursor back.
    capture.release_mouse();
    capture.event(Ev::Focus(false));
    capture::apply(capture.mouse_actions());
    let last = capture.take();
    if !dead {
        let _ = crate::pads::deliver(last, &mut captured, args.send_input, |p| s.control.send_input(p));
        if let Some((poller, _)) = &mut pads {
            let _ = crate::pads::deliver(poller.turn(t0.elapsed().as_millis() as u64, false, &mut GcPads::default()), &mut captured, args.send_input, |p| s.control.send_input(p));
        }
    }
    looped.unwrap_or_else(|p| std::panic::resume_unwind(p))?;
    Ok(Played { earlier: earlier_video, link: machine.totals, dead, codec, decoded, presented, avg_decode_ms: decode_time.as_secs_f64() * 1000.0 / decoded.max(1) as f64, audio: reconnect::pace_total(earlier_pace, audio.as_ref().map(|a| a.1.stats())), captured, lat, win: win.map(|w| format!("{w}, occluded {} of {} s", occ.0, occ.1)) })
}
