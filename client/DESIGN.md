# solclient: design

Our own game-stream client, written from `SPEC.md` (our words), not from Moonlight's code. It talks to stock
Apollo and Sunshine. It starts as a standalone tool and merges into Solinear later. `solclient` is a placeholder
name.

## Shape

- **`client/` = `solclient`, a Rust library with no UI.** It owns the protocol: HTTP and pairing, RTSP, the control
  channel, video and audio receive, FEC, decryption and input encoding. It hands out decoded-ready frames (codec
  bitstream units), Opus packets and stats, and takes input events.
- **A thin CLI binary** over the library:
  - `solclient pair <ip>` prints a PIN and waits for the user to type it on the host.
  - `solclient apps <ip>` lists the host's apps.
  - `solclient play <ip> <app>` opens the stream window.
- **The stream window is native and per platform.** Windows comes first, then Mac, then Android. Each platform
  module owns decode, present, audio out and input capture, and talks to the core through one small interface.
- **Threads, not an async runtime, by default.** There is one receive thread per UDP stream, one control thread and
  one decode/present thread, joined by bounded channels. This keeps latency easy to reason about, and we add tokio
  only if a slice needs it.

## Slots: the only places with two implementations

We add a slot only where a second version is certain. Each slot is a Rust trait with one implementation now.

| Slot | Now | Later |
|---|---|---|
| Network | plain OS UDP/TCP sockets | in-process Tailscale (the Go tsnet helper, then maybe a Rust one), so Solinear streams over the tailnet without the helper's port forwards |
| Identity | our own self-signed cert and key, stored in a folder the CLI owns, paired by PIN | supplied by Solinear (its device identity, pre-authorised so no PIN) |
| Host list | an IP or name typed by the user | Solinear's device list |
| Decoder and window | Windows: Media Foundation/D3D11 hardware decode, D3D11 present | Mac: VideoToolbox + Metal; Android: MediaCodec + SurfaceView (through JNI, replacing the moonlight-android core) |
| Stats | written to the log once a second | feeding adaptive bitrate |

Everything else is concrete code: one RTSP, one control channel, one FEC.

## Where the extras plug in

Our protocol shapes the extras, so they are designed in now. None ships in slices 2 to 9.

- **Adaptive bitrate.** Stats (loss, frame time and queue depth per second) feed a policy that picks a target
  bitrate. **Needs a small Apollo patch.** The host has no message that changes the bitrate mid-stream: bitrate, resolution and fps are fixed when RTSP sends ANNOUNCE. The patch adds one control message, a new bitrate, that reconfigures the running encoder (hardware encoders can do this without a new IDR frame). Without the patch, the only fallback is to relaunch at a new bitrate, which costs about a second of black.
- **Session resume across network changes** (Wi-Fi to cellular, or a new tailnet path). The key and the session
  survive in the core, which re-binds sockets, sends fresh pings and asks for an IDR frame. **Needs a small Apollo patch.** The control channel already survives an address change, because ENet routes by peer id. Video and audio do not: the host learns their destination once, from the first ping, and never updates it. The patch re-learns the destination from any later ping that carries the session's ping payload. That payload is a per-session random value, so it acts as the proof. Until then, a network change means a fresh `/resume` plus RTSP.
- **Instant start.** We keep the HTTPS connection and the pairing check warm, launch and RTSP-negotiate in parallel
  with opening the window, and show the first IDR frame as soon as it decodes. **Client side, with no patch needed:** keep the HTTPS connection warm, run the RTSP requests back to back, bring up control and start the video and audio pings at once, and open the window while launch runs. On the host, the slow part is display setup and encoder probing inside the launch request. An optional Apollo patch would cache the probe result and skip the probe; we measure first.

## Dependencies: permissive licences only, OS decoders, no FFmpeg

Each candidate is confirmed (licence and fit) in the slice that first needs it.

| Need | Candidate | Licence | Slice |
|---|---|---|---|
| TLS with client cert, pinned host cert | `rustls` (+ `ring` or `aws-lc-rs` provider) | Apache-2.0/MIT/ISC; check the provider's notice | 2 |
| RSA keys, X.509 self-signed cert | RustCrypto `rsa`, `x509-cert`, `sha1`, `sha2` | MIT/Apache-2.0 | 2 |
| AES (pairing ECB, stream CBC/GCM) | RustCrypto `aes`, `cbc`, `aes-gcm` | MIT/Apache-2.0 | 2, 4 |
| XML for serverinfo and app list | `quick-xml` | MIT | 2 |
| HTTP/1.1 | hand-rolled GET over the TLS stream (the requests are tiny), else `ureq` | MIT/Apache-2.0 | 2 |
| ENet reliable-UDP for control | `rusty_enet` if it interoperates, else our own minimal ENet subset per SPEC | MIT | 4 |
| Reed-Solomon over GF(2^8) | our own small module, matched to SPEC's matrix (existing crates use a different matrix) | ours | 5 |
| Windows decode and present, audio out | `windows` crate: Media Foundation, D3D11, WASAPI | MIT/Apache-2.0 | 6, 7 |
| Window and events | Win32 window via the `windows` crate (no winit) | MIT/Apache-2.0 | 6 |
| Opus decode | libopus via `opus`/`audiopus` bindings | BSD-3 (libopus), MIT/Apache-2.0 bindings | 7 |
| Controllers incl. gyro and rumble | SDL3 game controller API (`sdl3` crate), else `gilrs` | zlib (SDL), MIT/Apache-2.0 | 9 |

## Slices

Each slice is one commit, with a test that replays recorded bytes (no live host needed in CI).

2. serverinfo + pair
3. app list + launch/resume/quit
4. RTSP handshake + control channel
5. video receive + FEC, written to a playable `.h264`/`.h265` file
6. Windows window + hardware decode
7. audio
8. mouse + keyboard
9. controllers

**Recorded bytes.** Fixtures are captured from a host we pair with a throwaway identity created for the capture.
We never use the user's real client keys, Moonlight.ini or pairing. Captures hold no real rikey: we either record
with a known test key or strip and re-encrypt. They are stored under `client/tests/fixtures/`. Build output goes
to `E:\solinear-build\`.

## Rules

We learn protocol facts from Moonlight, Sunshine and Apollo source, record them in `SPEC.md` in our own words, and
write code only from the spec. We never paste or line-by-line translate their code. Work happens on the
`lab/own-client` branch, and nothing ships until the user says so.
