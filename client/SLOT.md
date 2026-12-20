# The Solinear slot (`solclient::slot`)

Windows only. One call starts a stream (launch or resume, RTSP, window, loop, quit) and one call ends it, in place of spawning
Moonlight. It is the `play` path of the command line: `solclient play` and the slot both call `slot::play_session`, the bench
options are its `Extras`. There is one copy of the code.

## API

- `slot::Config` (fields only for things `play` has; `Default` = `play` with no options, `host` left empty): `host`, `port` (47989),
  `app` ("Desktop"), `state_dir` (client identity and pinned host certificate; None = the folder `solclient pair` uses), `size`
  (1280x720), `fps` (60), `codec` (`Auto`, `H264`, `Hevc`, `Av1`: asked of the host only when set, never by `Auto`; an error from `start` when this PC has no AV1 decoder (install the Microsoft AV1 Video Extension) or the host does not offer AV1 Main 8-bit; 8-bit only, `check` refuses `ten_bit` with it), `vsync`, `muted`, `volume` (0..1, None = leave), `secondary` (open on
  the first non-primary monitor), `fullscreen` (borderless), `send_input` (false: input is only counted), `capture_mouse`, `stats`, `rumble` (default true; needs `gamepads` and `send_input`),
  `packet_size` (video packet size announced to the host: a multiple of 16 from 512 to 1392, default 1392; 1184 fits a 1280-byte path with the host's 32-byte headers), `bitrate_kbps` (None = from size and fps; or 1000 to 150000 kbit/s, Solinear's own bounds), `quit_on_stop` (default true; false: NO way out of the stream quits (stop, error, panic) and the app keeps running on the host; the next `start` resumes it, and a caller that gives up must send `session::quit` itself, through `http::Net::paired`), `seconds` (None = until stopped), `clipboard` (default false; true syncs clipboard TEXT with the host at the stream window's focus changes, only if the host gives this client the clipboard permission, up to 1 MiB each way, never logged; the first focus pushes what was copied BEFORE the stream started: NOTES "Clipboard and one-step pairing"; it sends the PC's clipboard text to the host, so the app must ask the user), `ten_bit` (default false; OFF the stream is byte-identical to before: 10-bit SDR, see NOTES "10-bit and HDR": the host is asked for HEVC Main10, decoded as P010 and converted into the 8-bit SDR window. HEVC only: `check` refuses `CodecChoice::H264`, and `start` fails with a clear error when this PC cannot decode Main10 or the host's `codec_support` lacks the Main10 bit 0x200. It is not HDR: the window stays SDR. In a 10-bit session every picture, also an 8-bit one the host sent after all, goes through the stream colour space calls. `solclient play` prints the host's HDR message (0x010e) and the picture depth in its last line when the host sent one; the slot's `Stats` does not carry it). With `bitrate_kbps` None the bitrate follows from size and fps, 10 Mbit/s per 720p60 of pixel rate. The volume is reset on every start (None = 1.0, the session volume is left alone), so an earlier stream's volume does not carry over.
  `reconnect` (default FALSE until its live tests have passed; `play --reconnect`, and `--no-reconnect` is still accepted): when the network goes away (nothing from the host on video and control for 6 s, or the control connection dies) the stream is not over: the window stays with its last picture and one line of text, input is released and dropped, and the app is RESUMED as soon as the host answers again (tries after 0, 0.25, 0.5, 1, 2, 2, ... s). 30 s after the loss was noticed it gives up (a try still running or not) and `wait` returns the Err; so does the sixth loss within 5 minutes of five reconnects. It never reconnects when the host ended the session itself (its termination message: the app exited or was quit there), and it never launches: a host that no longer runs the app ends the stream, and no `/cancel` is sent then. The quit at the end of every stream (`quit_on_stop`) now asks `/serverinfo` first and sends `/cancel` only while the host still runs OUR app. `stop()`, Esc and `seconds` work during a reconnect as always. `bitrate_auto` (default FALSE; `play --bitrate auto`): the bitrate follows the loss, never above `bitrate_kbps` (or the size-and-fps figure) and not below 2000; the protocol cannot change it in a running stream, so each step reopens the stream the same way (a short hitch, not measured yet; the mouse capture stays, held keys are let go on the host); with `reconnect` off a step whose reopen fails ends the stream with that error. NOTES "Reconnect and automatic bitrate"; neither has run against a host yet.
- `slot::start(Config) -> Result<Handle>`: runs everything on one new thread (the window lives there) and returns when the stream is up:
  launched or resumed, RTSP done, window open, loop about to run. Every failure up to there (bad config, not paired, host unreachable,
  no such app, `Hevc` asked but not available, window failed, **a stream already running**) is the Err of `start`; nothing is left running, and no quit is sent unless the launch or resume succeeded (it would end someone else's session). The waits are bounded: HTTP connecting 5 s, the launch or resume answer 30 s, other HTTP requests 7 s, then RTSP (connect 10 s with retries while the port is not open yet, 15 s read per request). A launch or resume that is written but not answered in 30 s gets one best-effort quit before its Err (a slow host may still finish it); a refusal is fast and sends none. `start` takes seconds (the host starts the app): never call it on a UI thread.
  Failures after that (host gone, decode error, a panic inside `run`) are the Err of `Handle::wait`; a panic's message is in the text, and the session is still quit.
- `Handle::stop()`: sets one atomic that the loop reads each turn; returns at once; calling it again is harmless. The loop ends as on
  Esc: stream finished, window closed, cursor clip and hidden cursor given back, then the session is quit on the host (unless `quit_on_stop` is off). The quit waits at most 4 s for the host's answer, then logs one line and counts as done: the request was written and the host tears down on its own (a host that cannot be reached, or a TLS handshake that fails, is an Err, not "done"). Only the slot and `play` use this 4 s; `session::quit` itself still waits for the answer. Measured here: the host did not answer `/cancel` in 4 s (it takes about 11 s), so every stop gave up and returned Stats; the host is still tearing down for those seconds, and a `start` inside that window can fail with a connect timeout (retry, or use `quit_on_stop: false`, which resumes). So a clean run is never an Err only because the host was slow to answer; a quit that fails for another reason (refused, connection error) is.
- `Handle::wait(self) -> Result<Stats>`: joins (does not stop); returns within about 4 s plus the loop's turn after `stop`, normally well under 6 s (measured in the live check). Do not call it on a UI thread. `Stats`: codec, frames received/dropped, FEC recovered, decoded, presented,
  input packets captured, `avg_decode_ms`, `resumed` (the host took our `/resume`, not a `/launch`), `link` (`reconnect::Totals`: `reconnects` and `lost_ms`, `steps` and `step_ms` for bitrate steps; each time runs from the last picture before to the first picture after; the frame counts are sums over all the streams of the run), `auto_kbps` (with `bitrate_auto`: the bitrate it ended on). `Handle::is_running()` (stays true during the quit). Dropping a Handle stops it and joins, with the same bounds. A panic inside the window procedure aborts the whole process (`catch_unwind` never sees it): that is the one failure the slot cannot turn into an Err.
- `Handle::hwnd() -> Option<isize>`: the stream window's raw HWND value; Some from when `start` returns until the window is dropped (Esc, `stop`, the end
  of the stream), None from then on, which is before the quit, while `is_running()` is still true. A small race remains (the window can close between your read and your
  use): use it promptly; a stale value fails harmlessly (`IsWindow` false) unless Windows reused the value. The window belongs to the stream thread: read its rect,
  position your own windows relative to it or bring it forward, but never destroy or subclass it.
- Run-time toggles, `Handle::set_fullscreen(bool)`, `set_stats(bool)`, `stats() -> bool`, `set_mouse_capture(bool)` (each setter Err once the window is gone; `stats()` never fails): they call the code the keys use
  (Alt+Enter's toggle, the Ctrl+Alt+S flag, Ctrl+Alt+G's capture), set to a state, and do nothing when it already is so. Fullscreen is borderless on the monitor the
  window is on, taken by the stream thread at its next turn (a few ms); stats and fullscreen are atomics read by that thread, the mouse capture is a private window
  message (WM_APP + 1, obeyed only with its two magic values, never forwarded to the host as input) because clip and hide belong to the window's thread.
  `set_mouse_capture(true)` captures at once only when the window HAS the focus, else it ARMS the capture (as `--capture-mouse`): it starts at the window's next focus, however late (`set_mouse_capture(false)` cancels it), nothing is
  clipped or hidden while another app has the focus, and the focus is never taken. Solinear's toolbar brings the Moonlight window forward before it sends a combo: do the same
  (`SetForegroundWindow(hwnd)`) before `set_mouse_capture(true)` if the grab should be immediate. `set_mouse_capture(false)` always releases (and cancels an arming).
- Mouse options (all off by default, unit-tested only): `absolute_mouse` (`play --mouse absolute`: pointer free, never captured, absolute positions over the picture, clamped to its edge; `set_mouse_capture(true)` and `capture_mouse` then do nothing), `reverse_scroll` (`--reverse-scroll`, vertical wheel only), `swap_mouse_buttons` (`--swap-mouse-buttons`). In-stream keys, handled by the client and never sent to the host: Ctrl+Alt+Shift+Q leave, +S stats, +X fullscreen, +Z capture, +M relative or absolute, +D minimise (NOTES "Mouse options and in-stream shortcuts").
- Host address: `Config::host` may be a name, an IPv4 address or an IPv6 address (`::1` or `[::1]`; `play` takes `[::1]:57989` too). The streaming session always dials the host you gave, never the address in the host's launch answer (which, behind Solinear's forwarder, would be 127.0.0.1 = this PC).
- `Handle::first_frame() -> bool` (never blocks) and `Handle::wait_first_frame(timeout) -> bool`: true once the first picture has been PRESENTED (set by the
  play loop right after that Present; one mutex and condvar, no polling thread); false on timeout, or at once when the stream ended without a frame. A blocking wait
  with a timeout, not a callback, because that is how Solinear's `wait_until_streaming(since, timeout) -> bool` is consumed today.
- Sidecar (`solclient play`): the first presented frame prints one stderr line, exactly `first frame after <ms> ms` (`stream::first_frame_line` formats it, for both OSes; ms since the stream was up). That line is the sidecar's first-frame signal. Run live from the built `solclient.exe` (exit 0, line seen, window on the secondary monitor): NOTES "The Solinear slot".
- One stream per process: the window class, mouse capture, stats flag and session volume are process-wide statics. A second `start`
  while one runs is refused with "a stream is already running in this process".

```rust
use solclient::slot::{self, CodecChoice, Config};
let h = slot::start(Config {
    host: "127.0.0.1".into(),       // Solinear's local forwarder for that host
    port: 57989,                     // Solinear's own hosts (BASE_PORT); 47989 is a user's own Sunshine
    app: "Desktop".into(),
    size: (1920, 1080),
    fps: 120,
    codec: CodecChoice::Auto,
    fullscreen: true,
    send_input: true,                // the app decides; the default only counts input
    ..Config::default()
})?;                                  // Err here: nothing started
// ... the app does its own things; h.is_running() says whether the stream is still up
h.stop();
let stats = h.wait()?;               // Err here: the stream died or the host refused the quit
println!("{} frames presented", stats.presented);
```

Pairing is not part of the slot; the existing functions cover it (`pair::pair_otp(net, id, pin, passphrase, rng)` pairs in one step with the one-time password the host administrator made, no PIN typed at the host): `identity::Identity::load_or_create(dir)`, `serverinfo::fetch`,
`pair::pair(net, id, pin, rng)` (blocks until the PIN is typed on the host) and `identity::save_host_cert(dir, host_uniqueid, pem)`
(see `main.rs`, command `pair`); is-paired is `http::Net::paired(host, port, dir)` succeeding; apps are `apps::list`.

## What Solinear does with Moonlight today, and the solclient call

From `app/src-tauri/src/moonlight.rs`, `quality.rs` and `commands.rs` (the play path around line 1660 to 1900).

| Solinear (file::function) | What it does | solclient |
|---|---|---|
| `moonlight::exe` | path of the bundled `Moonlight.exe` | none in-process; sidecar: `solclient.exe` |
| `is_paired` (`moonlight list`, exit code; address `ip:BASE_PORT`, 57989) | checks the pairing | `Net::paired(host, 57989, dir)` (Err = not paired) |
| `pair` (`moonlight pair --pin`; PIN given to the host by Solinear's own agent `/pair`) | pairs | `pair::pair` + `identity::save_host_cert`; the agent call stays Solinear's |
| `wait_for_server` | polls `/serverinfo` until the host answers | `serverinfo::fetch` in a loop (or keep their ureq code) |
| `match_keys`, `agent_post /session /keys /screen /action`, `agent_info` | talk to Solinear's agent on the host | not Moonlight: unchanged, no client involved |
| `quality::fit`, `default_opts`, `quality::flags` `--resolution --fps` | size and fps | `Config::size`, `Config::fps` |
| `quality::flags` `--bitrate`, `bitrate_kbps`, `adv_bitrate`, `path_cap`, `halve`, relay cap | bitrate by size, fps, path, user pick, retry halving | `Config::bitrate_kbps` (1000 to 150000: its `adv_bitrate` override takes 1 to 150 Mbit/s). The decision stays Solinear's: its `bitrate_kbps(.., direct, quality)` with `CAP`, `path_cap` and `halve` produce the number, the app passes it as `Some(kbps)` on each `start` (a retry halves it and calls `start` again) |
| `--video-codec auto / H.264 / HEVC / AV1` (`adv_codec`) | codec | `Config::codec` Auto / H264 / Hevc / Av1 (AV1 only when chosen; Auto never picks it) |
| `--display-mode borderless / fullscreen / windowed` | window mode | `Config::fullscreen` (borderless) or windowed; **exclusive fullscreen missing** |
| `--absolute-mouse` | desktop mouse, cursor free | `Config::absolute_mouse` (`play --mouse absolute`: never captured, moves clamped to the picture); the default is relative: absolute positions until Ctrl+Alt+G captures |
| gaming mode toggle (`ctl combo mouse-mode`, Ctrl+Alt+Shift+M) | captured mouse | `Config::capture_mouse` at start; Ctrl+Alt+G live (our key) |
| `--capture-system-keys always` | Win key and Alt+Tab go to the host | `Config::capture_system_keys` (**default OFF**, `play --system-keys` turns it on; it needs one hands-on check (Alt+Tab, Win key, releasing with Ctrl+Alt+G, the lock screen) before the default can flip): while the mouse is captured and the stream window is in front, Win (left and right), Alt+Tab, Alt+Esc and Ctrl+Esc are swallowed by a low-level keyboard hook and sent to the host as ordinary keys (only with `send_input`, else counted). Never Ctrl+Alt+G / Ctrl+Alt+S, never injected keys. Solinear's Moonlight path passes `--capture-system-keys always` (quality.rs), which this matches only once switched on. Never Ctrl+Shift+Esc either; a key already held when capture starts, and a play thread that stalls for 250 ms, leave the hook inert. **Read this**: a low-level keyboard hook is what key loggers use, so security software may flag `solclient.exe`; it exists only while capture is on (own thread, removed on every release path), sees every key press system-wide meanwhile, looks only at the virtual-key code and flags of the listed keys and stores nothing. The secure desktop (UAC, lock screen) is not hooked, and an elevated foreground window may not be |
| `--reverse-scroll-direction` | scroll direction | `Config::reverse_scroll` (`play --reverse-scroll`) |
| `--hdr` | HDR | **missing** |
| `--audio-config` (stereo / 5.1 / 7.1), `--audio-on-host` | audio layout, play on host too | **missing**: stereo, host audio muted, fixed |
| `--audio-config` (stereo / 5.1 / 7.1), `--audio-on-host` | audio layout, play on host too | `Config::audio` (`play --audio stereo|5.1|7.1`, default stereo), always normal quality; `--audio-on-host` **missing** (host audio stays muted). Not heard by anyone yet: see NOTES "Surround" |
| `only_given_addresses` forces `packetsize=1184` (tailnet MTU 1280: 1184 + 32 + 28 fits) | video packet size | `Config::packet_size` = 1184 (default 1392 would fragment every video packet on that path) |
| `SOLINEAR_ALT_TAB` / `alt_tab_vk` (PC to Mac: Alt+Tab becomes Cmd+Tab, patch 0006) | key remap for a Mac host | **missing** |
| `--vsync`, `--frame-pacing` | presentation | `Config::vsync`; frame pacing **missing** (we present the newest picture at once) |
| `--game-optimization` ("Apollo only resizes its virtual display with this on") | game-optimized launch | **missing**: the launch request sends no such field (checked in `session.rs`); whether the host then still resizes is untested |
| `stream` (spawn, `SOLINEAR_CONTROL` stdin/stdout, `connected` line) | start, up signal | `slot::start` (returns when up) |
| `wait_until_streaming` (log line "Received first video packet") | waits for first video | `Handle::wait_first_frame(timeout)` / `first_frame()` (true at the first PRESENTED picture, not the first packet); sidecar: stderr line `first frame after <ms> ms` |
| status lines `stage <name>` (`stage_text`) | progress text while connecting | **missing**: `start` blocks, no stage callback |
| `error` line, `reconnect_delay`, `RECONNECTS` | restart on error | `Handle::wait` returns Err when the run failed (host gone, decode error, panic) and also when the quit itself failed after a clean run (a quit timeout is not an Err); a network loss is first retried inside the stream (`Config::reconnect`, default off for now, 30 s), so `wait`'s Err then means "not back in 30 s"; a retry after that stays in Solinear (it calls `start` again) |
| kill + respawn on a toolbar change (`respawn`, commands.rs): the host session is RESUMED | change quality, size, fps without ending the app | `quit_on_stop: false`, then `start` again resumes (measured: stop in 0.2 s, an immediate `start` returned (launch/resume answered, RTSP done, window open) in 0.4 s without the connect timeout and `Stats::resumed` is true: the client sent `/resume`, first frame 0.75 s after the call against 1.3 to 2.8 s for a fresh launch; the host's running app stays non-zero after the no-quit stop and goes to 0 after a quitting one); there is no in-place change |
| `ctl_command` `quit` | ends the stream | `Handle::stop` |
| toolbar `combo fullscreen / stats / mouse-mode / ungrab` | in-stream toggles; `ungrab` releases the captured mouse | keys in the window: Alt+Enter, Ctrl+Alt+S, Ctrl+Alt+G; `Handle::set_fullscreen(bool)`, `set_stats(bool)` (+ `stats()`), `set_mouse_capture(bool)`: the same code as the keys, "set" meaning no-op when already so; Err when the window is gone. `ungrab` is `set_mouse_capture(false)` |
| toolbar `screen N`, `/screen` | switch the host's screen live | **missing** in the client (host side agent call only) |
| `window_rect`, `stream_window(pid)` | finds the stream window to place the toolbar | `Handle::hwnd()` (Option, None once the window is gone; raw HWND; read its rect with `GetWindowRect`, do not destroy or subclass it); for a sidecar `stream_window(pid)` still works |
| `send_combo` (SendInput into the Moonlight window) | presses toolbar keys | not needed; also needs the window in front |
| controllers (Moonlight forwards gamepads) | gamepad input | XInput pads and Sony DualSense / DualSense Edge / DualShock 4 (read through Windows.Gaming.Input, `rawpads.rs`; up to 4 pads together, `Config::gamepads` default true, `play --no-gamepad`), read on the loop's thread only while the stream window is in front (one neutral state when it loses the front, the current one when it returns), packets from `gamepad.rs`; like keyboard and mouse they reach the host only with `send_input`, otherwise they are only counted. **Missing**: DualSense features (gyro, touchpad coordinates, LED, adaptive triggers, battery, rumble), the Edge's back buttons and function keys, every other non-XInput pad (third-party and generic HID pads are not taken), SDL mappings; the Sony mappings are **not checked against hardware** (NOTES "Raw pads"). The Guide button is sent only for the Sony pads (PS button) |
| host rumble | feedback to the pad | `Config::rumble` (default true; `play --no-rumble`): the arrival claims rumble and the host's rumble messages drive the XInput motors (large motor = low frequency, small = high; 0 to 0xFFFF as sent). Only with `send_input` (the host rumbles only pads whose arrival it got). Stops at once when the window loses the front (the wish is forgotten, not resumed on return: the host sends only on change, so a rumble that was on does not come back until its next message), the pad goes, or the stream ends (also by error or panic: `Player::run` and `Player`'s Drop). **Not run with a pad or a host yet** (NOTES "Rumble"). Trigger rumble (impulse triggers), LED and adaptive triggers stay **missing**; the Guide button is never sent for an XInput pad (not in XInput's documented API); Sony pads get no rumble yet |
| text input (IME, emoji panel) | typed text | IME results and VK_PACKET characters go as UTF-8 text packets, ordinary keys as keys, behind `send_input`; **never run against a host, never typed** (NOTES.md "Text input"); the 50 ms key/text ordering wait of the reference client is not done |
| touch, pen | touch | touch and pen packets (SPEC input 5), mapped over the video picture, one up or cancel per down (focus loss and the end of the stream, an error exit too (best effort), lift everything), only when the host announces pen/touch support and with `send_input`; handled pointer messages make no ghost mouse click. **Never run with a touch screen, a pen or a host** (NOTES "Touch and pen"). **Missing**: touch as mouse on a host without the pen/touch flag (Windows' own promoted mouse clicks are what such a host gets), button-only events, hover distance, two pens at once |

Also a difference to keep in mind: input permission. Without `send_input` nothing reaches the host (only counted).

## Two ways to plug in

- **In-process** (`solclient = { path = "..." }` in `app/src-tauri/Cargo.toml`, call `slot::start`). Gain: no process, no pipes, the
  Handle is the control channel, errors are typed. Cost: the window and D3D device live in the Tauri process (a stream panic or a GPU
  reset is the app's problem, caught only for panics); the crate is `UNLICENSED` and not published, and builds the whole decode path in.
- **Sidecar** (`solclient.exe play <host:port> <app> ...`, as Moonlight today). Gain: a crash or a driver hang stays out of the app; the
  existing spawn/kill/child-pid code carries over. Cost: no control channel yet (no stage lines, no `connected` signal, toggles only by
  keys), progress and errors only through exit code and stderr, and a killed `solclient.exe` skips its volume and mute restore (Windows remembers a per-app session volume).
- **Recommendation:** sidecar first, because Solinear's whole session code is built around a child process and a pid; add a small
  stdout line protocol (`stage`, `connected`, `error`) to `play`, then switch to in-process once the missing rows that matter are done.

## Licence of the dependencies

`cargo metadata` lists 134 crates besides solclient: 88 `MIT OR Apache-2.0`, 20 `Apache-2.0 OR MIT`, 10 `MIT`, 5 `MIT/Apache-2.0`, 2 `ISC`,
2 `BSD-2-Clause OR Apache-2.0 OR MIT`, one each `Apache-2.0`, `Unlicense OR MIT`, `Apache-2.0 AND ISC`, `Apache-2.0 OR ISC OR MIT`,
`BSD-3-Clause`, `(MIT OR Apache-2.0) AND Unicode-3.0` and `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT`. None is GPL or LGPL, so
nothing forces the app's own licence. Decoding is Windows' Media Foundation (system), not a bundled codec. solclient itself is
`UNLICENSED` (no licence granted yet): decide that before it ships inside the app. Moonlight (GPL-3.0) is not linked or copied;
the protocol came from SPEC.md, written in our own words.
