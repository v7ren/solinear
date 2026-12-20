# solclient parity with Moonlight

This file lists what Moonlight has and what solclient has, row by row. Date: 2026-12-19.
A "Beats Moonlight" column comes with the head-to-head numbers in H2H.md; it is not here because those measured numbers are not in yet.
Rule for sources: facts come only from the Moonlight wiki, moonlight-stream.org and release-note text, in our own words; no Moonlight source code was read. A fact not found there says "unverified (from memory)".

Notes on reading the tables:
- There is no column for solclient Mac or solclient Android. The macOS backend (`mac/`) is built and smoke-tested in CI on Apple silicon (hardware decode of sample clips, Opus decode, controller framework) and its binary starts on a real Mac and reaches a host over the LAN; pairing and streaming on a real Mac are untested (blocked by the lab host's crash after pairing); the Android app (`android/`) is compile-checked only, never run on a phone or emulator (see NOTES). Rows below say "Mac and Android" in the How checked cell where it matters. Every cell says "solclient Windows" unless it names them.
- "How checked" uses NOTES/OWNER-TEST words: "live on the lab host" (a real stream from the lab Apollo 0.4.6, picture on the secondary monitor, muted, no input sent), "unit tests only", "review only", "not checked". Nothing has ever been sent as real keyboard, mouse or pad input to a host (NOTES: "LIVE SENDING ... HAS NEVER BEEN TURNED ON"), so every input row is at best "unit tests only".
- Source tags: SG = Moonlight wiki Setup Guide. FAQ = Moonlight wiki Frequently Asked Questions. TS = Moonlight wiki Troubleshooting. QT = moonlight-qt release notes. AND = moonlight-android release notes. SITE = moonlight-stream.org. MEM = unverified (from memory). iOS release notes did not load (no facts taken).
- Moonlight Windows/Mac (Qt) and Android cells say "yes" only when a source above says so; otherwise the cell says "unverified (from memory)" with what we believe.

## 1. Video

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| H.264 | yes | yes | yes (Media Foundation, D3D11 hardware decode) | live on the lab host | SG, MEM |
| HEVC (H.265) | yes | yes; default on Qualcomm devices since v10.9 | yes (needs the HEVC Video Extensions package) | live on the lab host | AND v10.9, MEM |
| AV1 | yes, from v5.0.0 with Sunshine; hardware decode on Mac M3 and later since v6.2.0 | yes, experimental since v12.0 | yes, 8-bit only: `--codec av1`, never picked by `auto`, asked only when the host offers it; needs the Microsoft AV1 Video Extension (Media Foundation, same D3D11 path) | unit tests and an offline decode of a synthetic clip on this PC's GPU; the live test is written and not run yet; whether the host's key frames carry a sequence header OBU is unknown | QT 5.0.0, 6.2.0, AND 12.0 |
| HDR10 | yes (Windows 10 1703+, HDR display, HEVC Main10 GPU; Windows HDR switch on for windowed) | yes (Android 7+, Main10 decoder, HDR10 display) | no (slices D and E not started) | not checked | SG |
| 10-bit picture without HDR | unverified (from memory) | unverified (from memory) | partial: `--10bit` asks for HEVC Main10, shows it in the 8-bit window | unit tests only; decode tested offline; the live run never ran | DESIGN-HDR, MEM |
| YUV 4:4:4 | yes, experimental since v6.1.0 (Sunshine on Windows host); DXVA2 renderer too since v6.2.0 | unverified (from memory): no | no | not checked | QT 6.1.0, 6.2.0 |
| Resolutions 720p, 1080p, 4K | yes; up to 4K | yes | partial: any size, but 4K never tried (needs a virtual display on the host) | live on the lab host at 720p and 1080p; 4K not checked | SG, SITE, FAQ |
| Custom resolution | yes | yes | yes (`--size WxH`) | live on the lab host | FAQ |
| Native display resolution option | yes on Apple Silicon (notched and not) since v6.0.0 | unverified (from memory): yes, a "native" choice | no (size is typed by hand) | not checked | QT 6.0.0 |
| FPS choices up to 120 | yes (60, 90, 120 named) | yes | yes (`--fps N`) | live on the lab host | FAQ, SITE |
| Custom fps, above 120 | yes, custom fps values since v5.0.0 | yes (device native rate option since v12.0) | yes (any number; 1080p200 ran) | live on the lab host | QT 5.0.0, AND 12.0 |
| Match stream fps to display refresh | yes for native apps | yes (native frame rate option since v12.0) | no | not checked | FAQ, AND 12.0 |
| Bitrate slider and limits | slider to 150 Mbps; limit raised to 500 Mbps in v6.1.0 | unverified (from memory): slider to 150 Mbps | partial: `--bitrate` kbit/s, 1000 to 150000, no slider or default by network | live on the lab host | FAQ, QT 6.1.0 |
| Bitrate default chosen from size and fps | yes (unverified detail, from memory) | yes (from memory) | yes (computed from size and fps) | unit tests only | MEM |
| Packet size choice | unverified (from memory): automatic | unverified (from memory): automatic | yes (`--packet-size`, 512 to 1392) | live on the lab host | SLOT |
| V-sync on/off | yes; off gives lower latency | unverified (from memory): no V-sync option, frame pacing modes instead | yes (`--vsync`; off by default) | live on the lab host | SITE, FAQ |
| Frame pacing | yes (option; Wayland pacing added in v5.0.0) | yes, four modes (lowest latency, balanced, balanced with fps limit, smoothest) | no: newest picture shown at once | review only | FAQ, QT 5.0.0 |
| Variable refresh (VRR) | yes, Nvidia D3D11 since v6.2.0 | unverified (from memory) | no | not checked | QT 6.2.0 |
| Decoder choice: software / hardware / auto | yes (from memory, a choice) | unverified (from memory): automatic with some codec options | no: hardware only, no software fallback | review only | SG (hardware preferred, CPU fallback), MEM |
| Renderer choice | yes on Linux (Vulkan, KMSDRM) and Mac (Metal); D3D11 and DXVA2 on Windows | n/a (OpenGL/MediaCodec surface, from memory) | no: one D3D11 renderer | not checked | QT 6.0.0, 6.2.0 |
| Software decode with HDR | yes on Vulkan or Metal GPUs since v6.1.0 | no (from memory) | no | not checked | QT 6.1.0 |
| Full range colour option | unverified (from memory) | yes, experimental since v10.11 | yes, full range (BT.709, 0-255) by default, `--range limited` asks 16-235; the same option on Mac (`--range`, pixel format 420f against 420v) and Android (`range=`, the decoder's colour range key); 10-bit stays BT.2020 limited | unit tests only (the ANNOUNCE value, the video processor's colour space bits, the Mac pixel format, the Android key); the picture itself not looked at live yet | AND 10.11 |
| Loss handling (FEC, IDR request) | yes (from memory) | yes (from memory) | yes; IDR request, or reference frame invalidation when the host offers it (see the next row) | live on the lab host through a loopback relay | NOTES, MEM |
| Reference frame invalidation (RFI) | unverified (from memory): yes, when the host offers it | unverified (from memory): yes, when the host offers it | opt-in and unverified live: `--rfi` (Windows and Mac `play` and `record`, Android `rfi=1`), off by default. With it, and when the host's DESCRIBE has refPicInvalidation and the codec is not AV1, the ANNOUNCE says 0 reference frames and a loss of up to 3 frames is repaired with one 0x0301 request instead of an IDR request; frames are discarded until the host's first frame after it (type 5) or an IDR frame; an IDR request follows when a frame is lost meanwhile, no answer comes within 30 frames, or the range is longer. `Stream::rfi_requests` is counted next to `idr_requests`, and every request has a counted reason (`--loss-log` prints it) | unit tests and an offline loss model only; never run against a live host, so the host's side and the decoders' behaviour on a dropped-frame gap are unverified | SPEC video 8.8, 10 |
| End-to-end stream encryption | yes with Sunshine 0.22 or later (since v6.0.0) | yes since v12.1 | yes (video, audio, control encrypted as the lab host allows) | live on the lab host | QT 6.0.0, AND 12.1, SPEC |

## 2. Display

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| Fullscreen | yes; Ctrl+Alt+Shift+X toggles | yes (always) | yes, borderless only (`--fullscreen`, Alt+Enter) | live on the lab host | SG |
| Exclusive fullscreen | unverified (from memory): yes | n/a | no (design says not to build) | not checked | MEM, DESIGN-HDR |
| Borderless window | unverified (from memory): yes, a display mode | n/a | yes (same as fullscreen here) | live on the lab host | MEM |
| Windowed, resizable | yes; starts maximized if the app was (v4.3.1) | n/a (one screen) | yes, resizable, DPI aware | live on the lab host (scripted resize; no real DPI change) | QT 4.3.1 |
| Pick the monitor | unverified (from memory): follows the window | n/a | partial: primary or first secondary only (`--monitor`) | live on the lab host | MEM |
| Picture stretch or aspect | unverified (from memory): keeps aspect, bars | unverified (from memory): keeps aspect | keeps aspect with black bars; no stretch option | live on the lab host | MEM |
| Minimise from keyboard | yes; Ctrl+Alt+Shift+D | n/a | no | not checked | SG |
| Dark title bar following Windows | yes since v4.3.0 | n/a | no | not checked | QT 4.3.0 |
| Cursor hidden or shown in fullscreen | unverified (from memory) | n/a | partial: cursor not hidden in fullscreen unless captured | live on the lab host | NOTES |

## 3. Audio

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| Stereo | yes | yes | yes (Opus, WASAPI shared) | live on the lab host, muted only; never heard by a person | MEM, NOTES |
| 5.1 surround | unverified (from memory): yes | unverified (from memory): yes | built: `--audio 5.1` (multistream Opus split, one decoder per stream, 6-channel WASAPI; normal quality only) | unit tests and a silent tone-per-channel test for a KNOWN channel mapping; the host's real mapping is assumed (identity), nothing heard, live test not run yet | MEM, NOTES |
| 7.1 surround | unverified (from memory): yes | unverified (from memory): yes | built: `--audio 7.1` (same path, 8 channels) | unit tests only (the offline tone test covers it as for 5.1); nothing heard, live test not run yet | MEM, NOTES |
| 32-bit float audio decode | yes since v6.1.0 | unverified (from memory) | no (16-bit) | not checked | QT 6.1.0 |
| Play audio on host as well / mute host speakers | unverified (from memory): option "play audio on host" | unverified (from memory): same option | no: host audio always muted | review only | MEM, SLOT |
| Audio device pick | unverified (from memory): system default only | system default | no: system default only | review only | MEM |
| Volume | unverified (from memory) | system volume | yes (`--volume`, `--mute`) | live on the lab host (volume 0 only) | NOTES |
| Mute when window loses focus | unverified (from memory): yes, an option | unverified (from memory): n/a | no | not checked | MEM |
| Audio loss concealment | unverified (from memory) | unverified (from memory) | no (FEC only, gaps are silence) | unit tests only | NOTES |
| Microphone to host | no (not in any source read; unverified, from memory: no) | no (same) | no | not checked | MEM |

## 4. Mouse

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| Relative capture (games) | yes; Ctrl+Alt+Shift+M switches mode, Ctrl+Alt+Shift+Z toggles capture | yes with Android 8+ (rooted build for older) | yes, Ctrl+Alt+G; Raw Input deltas | unit tests only; Win32 side not run live | SG, FAQ, NOTES |
| Absolute / remote desktop mode | yes ("Optimize mouse for remote desktop") | yes (touch and mouse) | yes, `--mouse absolute` (cursor free; the default is relative capture); Ctrl+Alt+Shift+M switches | unit tests only; never run against a host | SG, NOTES |
| Show or hide local cursor in remote mode | yes; Ctrl+Alt+Shift+C | unverified (from memory) | no | not checked | SG |
| Lock pointer to video area | yes; Ctrl+Alt+Shift+L | unverified (from memory) | partial: only while captured | unit tests only | SG |
| Touchscreen as trackpad | yes | yes | no | not checked | SG |
| Touchscreen direct touch (tap = click) | yes | yes | no: native touch only, see section 8 | not checked | SG |
| Swap mouse buttons | unverified (from memory): yes, an option | unverified (from memory) | yes (`--swap-mouse-buttons`) | unit tests only; never run against a host | MEM, NOTES |
| Reverse scroll direction | unverified (from memory): yes, an option | unverified (from memory) | yes (`--reverse-scroll`, vertical wheel only) | unit tests only; never run against a host | MEM, NOTES |
| Extra buttons (X1, X2) | yes (from memory) | yes (from memory) | yes | unit tests only | MEM |
| Vertical wheel | yes | yes | yes | unit tests only | MEM |
| Horizontal scroll | yes since v5.0.0 (Sunshine) | yes since v11.0 | yes | unit tests only | QT 5.0.0, AND 11.0 |
| High-rate mouse (8 kHz) handled | unverified (from memory) | n/a | yes, deltas summed | unit tests only | NOTES |
| Mouse acceleration off on host | host side only (GeForce hosts change it) | cannot be disabled by apps (SHIELD workaround) | n/a | n/a | FAQ |

## 5. Keyboard

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| Send keys to host | yes | yes (external keyboard; software keyboard since v11.0 for non-ASCII) | yes | unit tests only | SG, AND 11.0 |
| System key capture (Win key, Alt+Tab) | yes (capture modes; Ctrl+Alt+Shift+K toggles the keyboard grab since v6.2.0) | yes on Samsung Android 10+ since v10.9; Android 16.1+ since v12.2 | yes, `--system-keys` hook, off by default, only while mouse captured | unit tests only; owner check T4 not done | QT 6.2.0, AND 10.9, 12.2 |
| Capture mode choices (never / fullscreen only / always) | unverified (from memory): three choices | n/a | no: one switch | review only | MEM |
| Shortcut: quit stream | Ctrl+Alt+Shift+Q (game keeps running) | back/home key; "Quit Session" from app list | yes, Ctrl+Alt+Shift+Q leaves the stream (handled here, not sent); Esc also closes the window, but only without `--send-input` (with input on Esc goes to the host); the Mac has the same chord as Ctrl+Option+Shift+Q (unverified on a real Mac) | unit tests only; keys never pressed against a live stream | SG, NOTES |
| Shortcut: toggle stats | Ctrl+Alt+Shift+S | setting in options | Ctrl+Alt+S and Ctrl+Alt+Shift+S | live on the lab host for the overlay (draw counted; nobody looked); the Shift form is unit tests only | SG, FAQ |
| Shortcut: toggle fullscreen | Ctrl+Alt+Shift+X | n/a | Alt+Enter and Ctrl+Alt+Shift+X | live on the lab host for Alt+Enter (scripted message); the Shift form is unit tests only | SG |
| Shortcut: toggle mouse capture | Ctrl+Alt+Shift+Z | Ctrl+Alt+Shift+Z in the rooted build | Ctrl+Alt+G and Ctrl+Alt+Shift+Z | unit tests only | SG |
| Shortcut: mouse mode (capture vs direct) | Ctrl+Alt+Shift+M | n/a | yes, Ctrl+Alt+Shift+M (relative or absolute; relative captures) | unit tests only | SG, NOTES |
| Shortcut: paste clipboard text as typing | Ctrl+Alt+Shift+V | unverified (from memory) | no | not checked | SG |
| Shortcut: minimise | Ctrl+Alt+Shift+D | n/a | yes, Ctrl+Alt+Shift+D | unit tests only | SG, NOTES |
| Shortcut: local cursor toggle | Ctrl+Alt+Shift+C | n/a | no | not checked | SG |
| Shortcut: lock pointer to video | Ctrl+Alt+Shift+L | n/a | no | not checked | SG |
| IME and emoji text | unverified (from memory) | software keyboard text since v11.0 | yes (IME result and VK_PACKET as text) | unit tests only | NOTES |
| Keyboard layouts | unverified (from memory) | newer keycodes (F13 to F24) since v12.2 | partial: keys sent as US layout | review only | AND 12.2 |
| Show on-screen keyboard | no (PC) | three-finger tap | n/a on Windows | n/a | SG |

## 6. Game pads

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| Number of pads | up to 4 in the wiki; up to 16 with Sunshine since v5.0.0 | up to 16 since v12.0 | 4 | unit tests only | SG, QT 5.0.0, AND 12.0 |
| Xbox pads | yes (passed as virtual Xbox 360 pads) | yes (360, One) | yes (XInput) | unit tests only; owner T5 not done | SG, FAQ |
| PlayStation pads | yes; Sunshine gets touchpad, battery, gyro, LED since v5.0.0 | yes, native PS4/PS5 since v12.0; PS3 and PS4 in the wiki | partial: DualSense, Edge, DualShock 4 buttons, sticks, triggers only | unit tests only; never tried with a pad | QT 5.0.0, AND 12.0, SG |
| Switch / Nintendo pads | yes, better support since v4.2.0 | unverified (from memory) | no | not checked | QT 4.2.0 |
| Other pads (Shield, generic) | yes, "common gamepad mappings" | yes (standard Android mapping, Shield) | no: only XInput pads and the Sony ids | not checked | SG |
| Rumble | yes (from memory) | yes; strength option for emulated rumble since v12.1 | yes, XInput motors only | unit tests only | AND 12.1, MEM |
| Trigger rumble | unverified (from memory) | unverified (from memory) | no | not checked | NOTES |
| Adaptive triggers (DualSense) | yes since v6.2.0 | unverified (from memory) | no | not checked | QT 6.2.0 |
| Gyro / motion | yes (PS4/PS5, v5.0.0) | yes; phone gyro can stand in since v12.0 | no | not checked | QT 5.0.0, AND 12.0 |
| Pad touchpad | yes (v5.0.0; second trackpad pads v6.2.0) | yes since v12.0 | partial: touchpad click only, no coordinates | unit tests only | QT 5.0.0, 6.2.0, AND 12.0 |
| LED colour | yes (v5.0.0) | yes (v12.0) | no | not checked | QT 5.0.0, AND 12.0 |
| Battery report | yes (v5.0.0) | yes (v12.0) | no | not checked | QT 5.0.0, AND 12.0 |
| Remap buttons | unverified (from memory): mapping tool exists | unverified (from memory) | no | not checked | MEM |
| Swap A/B and X/Y | unverified (from memory): yes, an option | unverified (from memory) | no | not checked | MEM |
| Pad as mouse (emulation) | unverified (from memory) | yes: hold Start; sticks move, A left click, B right click; scrolling since v12.1 | no | not checked | SG, AND 12.1 |
| Share+PS as clickpad press | yes since v5.0.0 | Select+L1 as touchpad button (v12.0.1) | no | not checked | QT 5.0.0, AND 12.0.1 |
| Missing-button combos | n/a | Start+Select = Mode, L1+Start = Select | no | not checked | SG |
| Pad input while window not in front | unverified (from memory): option "background gamepad input" | n/a | no: only when window in front | unit tests only | MEM |
| Hot plug (unplug, replug) | yes (from memory) | yes (from memory) | yes | unit tests only | MEM |
| On-screen controls | no | yes (overlay; exact version not in notes read) | n/a | n/a | MEM |
| Auto pad type detection | unverified (from memory) | yes since v12.0 | partial: kind from vendor id | unit tests only | AND 12.0 |
| Special devices (wheels, flight sticks) | not passed through | not passed through | no | n/a | FAQ |

## 7. Touch and pen

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| Native multi-touch to host | yes since v5.0.0 | unverified (from memory): yes | yes, when the host says it takes touch | unit tests only; never run with a touch screen | QT 5.0.0, NOTES |
| Touch as mouse when host has no touch | yes (trackpad and touchscreen modes) | yes | no (Windows' own promoted clicks only) | not checked | SG |
| Pen pressure | unverified (from memory): yes | yes, stylus passthrough since v12.0 | yes | unit tests only; never run with a pen | AND 12.0, NOTES |
| Pen tilt, eraser, barrel button | unverified (from memory) | unverified (from memory) | yes (tilt rounded; barrel is a guess) | unit tests only | NOTES |
| Pen hover | unverified (from memory) | unverified (from memory) | partial: hover sent, distance always 0 | unit tests only | NOTES |

## 8. Hosts

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| Auto discovery (mDNS) | yes (from memory) | yes (from memory) | partial: `solclient discover` prints hosts found by mDNS (one interface, IPv4, TXT not read); no host list screen | unit tests only (packets and parser); no packet was sent by any test, never run on a network | MEM, NOTES |
| Add host by address | yes (IP, hostname, VPN names) | yes | yes (`host`, `host:port`, `[v6]:port`) | live on the lab host | SG |
| Custom port | yes | yes since v10.10 | yes | live on the lab host | AND 10.10 |
| Pairing with PIN | yes; also while host is streaming (v4.3.0) | yes | yes (`solclient pair`) | live on the lab host | SG, QT 4.3.0 |
| Unpair / delete host | yes (from memory) | yes (from memory) | no from the client (unpair is host side) | not checked | NOTES, MEM |
| Host list screen with online state | yes | yes | no (no screen at all, command line only) | not checked | MEM |
| Wake-on-LAN | yes (same network; remote wake unreliable; command line launch can wake since v6.0.0) | yes (from memory) | yes: `solclient wake <mac|host>`; the MAC is remembered after `info` or `pair` | unit tests only (packet bytes); no packet sent, no machine woken | FAQ, QT 6.0.0, NOTES |
| IPv6 | yes | yes | yes (no link-local zone ids) | live on the lab host over loopback | SG, NOTES |
| Remote / internet play | yes (port forwarding, IPv6, VPN) | yes | partial: works if the ports are reachable; no relay or NAT help | not checked | SITE |
| Client id sent to host | yes since v6.2.0 | unverified (from memory) | no | not checked | QT 6.2.0 |
| Pairing OTP (Apollo) | no (not in notes read) | no | yes: `solclient pair <host> --otp <PIN> <passphrase>` (Apollo only) | unit tests and a replay of the recorded pairing; whether a real Apollo accepts the digest is from SPEC only; live test not run yet | SPEC, NOTES |

## 9. Apps

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| App list | yes; list from command line since v4.2.0 | yes | partial: text list (`solclient apps`) | live on the lab host | QT 4.2.0 |
| Box art | yes (from memory) | yes (from memory) | partial: `solclient boxart` saves one app's picture to a PNG file; no screen shows it | unit tests only (PNG check); never run against a host | MEM, SPEC, NOTES |
| Launch | yes | yes | yes (`play`, `launch`) | live on the lab host | SG |
| Resume running app | yes | yes | yes | live on the lab host | SLOT |
| Quit app on host | yes ("Quit App") | yes | yes (`solclient quit`; `play` quits at the end) | live on the lab host | FAQ |
| Leave stream, app keeps running | yes (Ctrl+Alt+Shift+Q) | yes (home key) | yes (`quit_on_stop` off, slot only; no command-line switch) | live on the lab host | SG, SLOT |
| Direct launch from command line | yes (stream command) | n/a | yes (`solclient play <host> <app>`) | live on the lab host | QT 4.2.0, MEM |
| Desktop / shortcut to one app | unverified (from memory): yes, shortcut creation | unverified (from memory): home shortcut | no | not checked | MEM |
| Hide apps / favourites | unverified (from memory) | unverified (from memory) | no | not checked | MEM |

## 10. Stats

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| Overlay shown by shortcut | yes (Ctrl+Alt+Shift+S) | yes, from settings | yes (Ctrl+Alt+S, `--stats`) | live on the lab host (draws counted; nobody looked at it) | SG, FAQ |
| Network latency, jitter | yes | yes | partial: the overlay line `rtt` (ENet's smoothed control round trip, whole ms); no jitter | not checked | FAQ |
| Overlay on Mac, start on, toggle | yes (Ctrl+Alt+Shift+S) | n/a | solclient Mac: `--overlay` / `SOLCLIENT_OVERLAY=1`, Ctrl+Option+Shift+S (never sent to the host); Windows has the same switch and Ctrl+left Alt+Shift+S; lines: size and codec, fps in / decoded / shown, rtt, host, decode, present, receive to present, lost/dropped, bitrate | unit tests only (text, chord, options); the Mac drawing is compiled and linted, never run on a Mac | NOTES |
| Decode time | yes | yes | yes | live on the lab host | FAQ |
| Render/present time | yes | yes | yes | live on the lab host | FAQ |
| Frames lost, FEC rebuilt | yes (dropped by network and by jitter) | yes | yes | live on the lab host | FAQ |
| Host processing time | yes since v5.0.0 | yes since v12.0 | yes | live on the lab host | QT 5.0.0, AND 12.0 |
| Packet-to-present time | unverified (from memory): no | no | yes (own extra) | live on the lab host | NOTES |
| Configurable overlay, show by default | yes since v6.0.0 | unverified (from memory) | partial: `--stats` shows from start; no config | live on the lab host | QT 6.0.0 |
| Stats shown in log after session | yes on Pi and Steam Link | n/a | partial: summary line printed | live on the lab host | FAQ |

## 11. Settings and misc

| Feature | Moonlight Windows/Mac (Qt) | Moonlight Android | solclient Windows | How checked | Source |
|---|---|---|---|---|---|
| Settings screen | yes | yes | no (command line options only) | n/a | MEM |
| Saved settings per host or per app | unverified (from memory): one global set | unverified (from memory): one global set | no | not checked | MEM |
| Language choice | unverified (from memory): yes, several | unverified (from memory): yes | no (English text only) | not checked | MEM |
| Optimise game settings (host changes resolution) | yes (option) | yes (option) | no (field not sent; host may not resize) | review only | MEM, SLOT |
| Quit app on exit | unverified (from memory): option "quit app after stream" | unverified (from memory) | yes: default; off only via the slot | live on the lab host | MEM, SLOT |
| Unlock all fps / custom fps | yes | yes | yes | live on the lab host | QT 5.0.0 |
| Low-latency options | yes (V-sync off, frame pacing off) | yes (frame pacing lowest latency) | yes (V-sync off, waitable swap chain) | live on the lab host | FAQ, NOTES |
| Power saving / disable screensaver during stream | unverified (from memory): yes | unverified (from memory) | no | not checked | MEM |
| Picture-in-picture | no | yes (from memory; not in notes read) | n/a | n/a | MEM |
| Clipboard text to host | yes (Ctrl+Alt+Shift+V types it) | unverified (from memory) | yes, a different thing: `--clipboard` syncs clipboard text both ways on focus change (Apollo only, off by default, text up to 1 MiB, private text never sent); no paste-as-typing shortcut | decision logic unit-tested with fakes; the Windows clipboard code and the host calls are compile-checked only, never run | SG, SPEC, NOTES |
| Pre-launch warnings off | yes since v6.2.0 | n/a | n/a (no warnings) | n/a | QT 6.2.0 |
| Error codes and details dialog | yes since v6.0.0 | unverified (from memory) | partial: plain error text | not checked | QT 6.0.0 |
| Logs | yes, size limited since v4.3.1 | yes (from memory) | partial: stderr only | not checked | QT 4.3.1 |
| Embeds in another app (slot) | no | no | yes (`slot`, Solinear's own) | live on the lab host | SLOT |

## solclient on Mac and Android (status only)

| Platform | What exists | How far checked |
|---|---|---|
| macOS (arm64, x86_64) | `play` with VideoToolbox decode (H.264, HEVC), layer presenter, AudioQueue sound, GameController pads, keyboard and mouse; no 10-bit, rumble, text input, system keys; stats overlay (`--overlay`) built but not run | compile-checked and linted for both Apple targets from Windows; never linked or run on a Mac; the CI smoke tests are the first real run |
| Android (experimental app) | Java shell plus Rust core through JNI: MediaCodec HEVC, AAudio sound, touch, keys, pads, phone motion; fixed 1920x1080 at 60 fps; separate app id | Java and Rust both compile; never run on a phone or emulator per NOTES; no stream has been run |

## Gaps on Windows, ranked

Ordered by how much an ordinary player would miss it. "Loopback test" = can it be tested on one PC over loopback with the picture muted and no input sent.

1. No real input ever sent (keyboard, mouse, pads, text, touch, pen, all "unit tests only"). Work: owner runs the T3 to T6 checks on a second PC, then fixes what breaks. Loopback test: no (input is the thing sent).
2. No host list screen and no settings screen (command line only); mDNS discovery now exists as `solclient discover` (unit tests only). Work: a small GUI. Loopback test: yes for discovery and list (the lab host announces itself by mDNS).
3. 5.1 and 7.1 surround audio: built, but the host's channel order is unproven and nothing was heard. Work: the owner's by-ear check (OWNER-TEST). Loopback test: partly (opening 6 channels yes; which speaker needs ears).
4. HDR10 (slices D and E). Work: HDR swap chain, display detection, `hdrMode`, tone mapping. Loopback test: no (needs an HDR screen and a real HDR session).
5. AV1: built (8-bit only, P010 path not done); the live run is not done yet. Loopback test: yes if this GPU decodes AV1 and the lab host encodes it.
6. Frame pacing and decoder or renderer choice, software decode fallback. Work: pacing queue in the present loop; a software decoder path. Loopback test: yes (measure pacing with the barcode meter).
7. Wake-on-LAN: built (`solclient wake`), never sent. Work: one real wake of a sleeping PC. Loopback test: partly (packet can be captured on loopback; waking needs a second PC).
8. Gamepad extras: gyro, touchpad coordinates, LED, battery, trigger rumble, adaptive triggers, Switch pads, other pads, remap, swap A/B and X/Y, background input, more than 4 pads. Work: read these from Windows.Gaming.Input or HID and encode the packets. Loopback test: no (needs pads; no input may be sent).
9. Pad as mouse, touchscreen as trackpad, touch fallback to mouse. Work: new input modes. Loopback test: no.
10. Mouse and keyboard options still missing: lock pointer, local cursor toggle, paste clipboard as typing, system-key capture modes (swap buttons, reverse scroll, mouse mode toggle, minimise and the Ctrl+Alt+Shift+Q/Z/X/S/M/D combos are built, unit tests only). Work: small options in the capture code. Loopback test: partly (pure logic yes; real keys no).
11. YUV 4:4:4. Work: ask for 4:4:4, a decoder that gives it, a colour path. Loopback test: yes if hardware decodes it.
12. Audio extras: play on host as well, device pick, mute on focus loss, volume control. Work: a few launch fields and WASAPI device choice. Loopback test: yes (muted).
13. App list screen, shortcuts to a single app, unpair from the client (box art to a file is built as `solclient boxart`). Work: unpair call and a screen. Loopback test: yes.
14. Resolution and fps helpers: native display size, match refresh rate, 4K proof, monitor pick beyond secondary, exclusive fullscreen. Work: size choices and monitor list. Loopback test: partly (4K needs a virtual display on the host).
15. Per-host and per-app settings, language, game optimisation field, clipboard (Apollo), pre-launch and error dialogs, stats extras (network latency, jitter, config). Work: settings store and UI. Loopback test: yes for stats and launch field.
16. Bitrate above 150 Mbit/s (Moonlight allows 500 Mbps since v6.1.0). Work: raise the cap after the host agrees. Loopback test: yes.
17. VRR. Work: allow tearing with the display's variable refresh. Loopback test: no (needs a VRR monitor).

## Not sure

- Qt Moonlight: audio 5.1/7.1, "play audio on host", mute on focus loss, swap mouse buttons, reverse scroll, swap A/B X/Y, background gamepad input, remapping, language list, per-host settings, game optimisation, quit-after-stream, power saving, mDNS, unpair, box art, app shortcuts: all from memory, no source read said so.
- The FAQ page names no codecs, surround or HDR; the Setup Guide gave HDR and shortcuts. The Troubleshooting page had no client option facts.
- Android: PiP and on-screen controls (not in the release notes read), trackpad mode start version, exact bitrate limit, Wake-on-LAN, box art: from memory.
- iOS and tvOS: release notes did not load, so nothing about them is in the tables beyond the Setup Guide text (not used in rows).
- Whether Moonlight's pen support on PC and the microphone: not found; we believe there is no microphone support.
- Whether the 16-pad limit also holds on Qt with a non-Sunshine host: not stated.
- solclient: whether `quit_on_stop` has a command-line switch (none seen in main.rs); whether 4K works (never tried); whether IME and emoji text type correctly (never run).
- Moonlight Windows/Mac cells assume the Qt build; the Mac build shares the settings but not Windows-only items (D3D11, DXVA2).
