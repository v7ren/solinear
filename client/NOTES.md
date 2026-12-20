# solclient: open notes

Things found while building that are not fixed yet. Newest slices first.

## Latency experiments (unmeasured)
Built on branch lab/own-client-latency, merged here; nothing below has been run against a host. All are off by default.
- Switches (as of the first phase; today tearing is the default and `--no-tearing`, `--no-waitable` exist, `--view-cache` and `--waitable` are gone, and `--vsync` simply turns tearing off): `--tearing`, `--waitable`, `--fullscreen`, `--view-cache` (input views only), `--display-stats` (needs `--bench`), and env `SOLCLIENT_RX_OPT=timeout,rcvbuf,prio|all` (unknown word = error). The run prints an "experiments" line with the parsed state and whether tearing was granted. (`--tearing --vsync` was refused then.) `--fullscreen --bench` creates a plain (not topmost, not parked) window.
- `--display-stats` reads `GetFrameStatistics` and an event query per present and adds: displayed fps; shown / replaced / unresolved counts; rows first packet to displayed, desktop composed to displayed, Present returned to displayed, Present returned to GPU done (coarse, loop-turn granularity); the `behind` count; and a notes line with the probe's own cost. Without the flag the bench is unchanged.
- Vblank of a presented frame = `SyncQPCTime - (SyncRefreshCount - PresentRefreshCount) x period`, the period from the first reading since the last disjoint. A skipped present is "replaced" only when the refresh counter advanced by 1 or less (no free vblank); otherwise, or with an unknown period, it is unresolved.
- Unconfirmed in the docs: the statistics PresentCount numbering against `GetLastPresentCount` (the notes line prints both last numbers), what "presented" means under composed versus independent flip, which vblank counts with tearing; with VRR the period is not constant. The panel's delay is not included.
- `--fullscreen --bench`: the window covers the pattern, so the host-stamp rows are left out. Independent flip needs a flip-model chain, a window exactly covering the monitor, nothing above it, and a scan-out format. The window is shown without activation and may stay below the topmost taskbar, so a no-gain result is invalid until independent flip is confirmed from outside (PresentMon present mode).
- `--waitable`: when a picture is owed (no free slot) the loop blocks on the swap chain's waitable handle for at most 20 ms, drains the channel with a zero wait and presents the newest picture; the stage table shows "waited for a free swap chain slot". The handle is closed in `Drop`. If a `--waitable` run presents 0 frames, the object does not start signalled.
- Receive path (`SOLCLIENT_RX_OPT`): `timeout` sets the socket read timeout only when it changes (video and audio), `rcvbuf` asks 2 MiB for the video socket (64 KiB default is about 7 ms at 75 Mbit/s; granted size is checked), `prio` puts the video receive thread one step above normal. Keep each only if a run shows it helps.
- CSV gains `t_displayed_us,t_gpu_us,replaced,behind`.
- Newest-frame-wins already holds (the step drains the channel, decodes every frame in order, presents the newest of the turn). Open: a turn does not end if frames arrive faster than they decode.

## Benchmark (part 1: our client against the lab host)
- Pieces: `src/bench.rs` (pure: barcode encode/decode, percentiles, report, csv), `examples/bench_pattern.rs` (the pattern
  program), `play --bench` (`win/bench.rs` reads the barcode out of every decoded frame), `tests/lab.rs bench_live`
  (ignored live test, reuses `pair_with_retry`). Part 2 (external screen-grab comparison with Moonlight) can reuse
  `bench::encode` / `decode` and the pattern program unchanged: it only needs a screenshot's luma at the cell centres.
- Barcode: one row of 60 cells of 16 px (960 x 48 px at the top-left corner of the primary monitor): 6 guard cells 101010,
  40 bits of QPC microseconds (MSB first, wraps after 12.7 days; `bench::diff_us` subtracts across the wrap), 8 check bits
  (XOR of the five time bytes with 0xA5), 6 guard cells 010101. The reader takes the darkest and lightest guard cell,
  needs them 64 levels apart, and calls a cell black or white only in the outer quarters of that range: a cell in the
  middle, a wrong guard or a bad check is "no barcode" (blended, scaled to mush, torn).
- Run it: `cargo build --release --example bench_pattern`, then `solclient play <host> Desktop --mute --bench [--size WxH]
  [--fps N] [--codec ..] [--desktop WxH] [--csv f.csv]` while `bench_pattern --seconds N` runs on the host's screen (the
  host here is this PC). The lab test does it all: `cargo test --release --test lab bench_live -- --ignored --nocapture`.
  `--desktop` is the host's screen size (default 1920x1080); the pattern is assumed at its top-left, the stream the same
  aspect ratio.
- The player window covers the pattern? It must not, and also must not be read: the host captures our window too, so the
  stream holds a delayed copy of the pattern inside the player window. Reading is only at the real pattern's rectangle
  (cell centres scaled by stream size / desktop size) and `Player::bench` moves the window to y = 100 of the work area
  and shrinks it to the space below (`Window::park_below`), so the window never covers rows 0-47.
- What the numbers are (all on this PC's QPC, so a difference is exact; frames whose barcode is unreadable give no latency):
  - The stamp: the pattern program encodes the QPC time of the NEXT vblank (DWM `DwmGetCompositionTimingInfo`; the data are
    consistent with `qpcVBlank` being the upcoming vblank: it reads one period ahead right after a `DwmFlush` returns),
    i.e. the composition that is meant to put the blit on the desktop: "time the frame was composed onto the desktop",
    not scan-out (that is later by the display's own delay). After each `DwmFlush` it compares the vblank that really
    happened (`qpcVBlank` minus one period) with the prediction and prints the count of misses (> 1 ms) with the tally.
    That counter compares DWM's clock with itself: it shows the loop runs once per refresh at a stable phase, NOT that the
    blit was in the composition at the predicted vblank. If the blit lands one composition later, every end-to-end
    number here is one refresh too large (5 ms at 200 Hz). Unverified from inside. DXGI frame statistics were not used: they need a
    swap chain and D3D in the pattern program, DWM's timing is a few lines on the GDI blit we already have.
  - desktop composed to decoded: then the host's capture wait (0 to 1 desktop refresh), encode (host processing in the
    frame header is a part), the loopback socket, our receive/FEC/depacketize and decode (as far as `ProcessOutput` waits
    for the GPU). Mostly host-side. Only a run of another client against the same pattern, host and end point is
    comparable; Moonlight's own overlay statistics measure something else.
  - desktop composed to presented = the same plus our barcode read-back (and of frames decoded just before it in
    the same loop turn), the video processor blit and the `Present` call, stamped when `Present` returned. In bench
    mode the read-back `Map` has already waited for the frame's GPU decode, so `Present` returns later than in a normal
    run (in a normal run nothing waits for the GPU: the video processor blit and `Present` only queue work). The average decode time `play` prints is taken before the read-back and does not include that wait.
  - OUR PART (stage table, always stamped, reported with `--bench`; all `Instant`, this PC): `t_first` = first datagram of
    the frame arrives (receive thread, `Depacketizer::absorb`); `t_last` = the datagram that made the last block
    complete (a data packet, or the parity packet that allowed a rebuild); `t_done` = frame complete after any FEC
    rebuild (still in the receive thread); `t_taken` = `Stream::step` took it from the channel; input = just before
    `Decoder::decode`; picture = `decode` returned; present = `Window::flip` returned. Stages: host processing = 0.1 ms
    field of the frame header (0 = unknown, left out of the percentiles; what it is: see "Host processing field" below); receive span = t_first to t_last; last packet to
    taken = t_last to t_taken (assembly + FEC, reorder hold, channel hop); taken to decoder input = queueing in the player
    loop; decode = `ProcessInput` + `ProcessOutput` (CPU time only: the GPU decode runs on after it returns; in bench mode
    the read-back waits for it, so the GPU decode completion is bounded above by the read-back; the GPU time of the blit
    is not measured at all); picture to Present = draw + read-back (bench only) + flip. The report also prints how many
    decode calls gave other than exactly one picture (the stage stamps assume one; a lagging decoder would otherwise
    show a flattering decode stage). OUR PART = first datagram read by our thread (or the last needed one) to `Present`
    RETURNED, a sum of the stages, on lossless loopback, in bench mode. It is NOT the time until the frame is on screen:
    after `Present` returns there is still the GPU work, DWM's next composition (0 to 1 refresh, up to 5 ms at 200 Hz: the
    window is composed, not independent flip), scan-out and the panel. A `Present(0)` landing in the same refresh as the
    previous one replaces it, so "presented fps" counts `Present` calls, not frames shown.
    Counts: frames rebuilt by FEC, frames held (finished but waiting for an older incomplete one), decoded but never
    presented. `--csv` has every stage per frame in microseconds. This is the BEFORE state for the latency work: nothing
    in the pipeline was tuned for it.
  - The percentiles leave out the first 0.5 s of the run (stream start); the report prints that part's max apart.
  - Left out: display scan-out and the monitor after `Present` (DWM composes our window later; another refresh or more),
    any real network (loopback has none), input latency. The numbers of a debug build are worse than release: measure
    in release. The read-back is in the second number and costs `read-back cost per frame` (printed): one GPU copy of 2
    luma rows into a small staging texture and a blocking `Map`, so it also waits for the decoder's GPU work on that
    frame. The decoded stamp is taken before the read-back, so the first number does not include it.
  - Frame intervals: decoded = time between consecutive decoder outputs, presented = between consecutive `Present`
    returns, each against the nominal 1/fps (and the |difference| to it). Frames the host did not send (the encoder
    skips none with the pattern changing every refresh) cannot show up as drops here; "decoded fps" is what arrived.
  - A frame decoded but replaced by a newer one in the same loop turn is counted decoded, never presented.
- Measured on this PC: BASELINE, before any latency tuning (release build, lab Apollo 0.4.6, 200 Hz monitor, 1920x1080
  desktop, loopback, muted, no input, one host start, 20 s per run, first 0.5 s left out; ms; barcode unreadable on
  7% of the 720p120 frames only, all other runs 100%). The host accepted 1920x1080 at 200 fps and delivered 200.2 fps.
  Stage p50 / p95 / p99 (ours = first packet to Present returned, read-back included; second figure of the read-back row = Present's CPU submit time after the read-back):

  | stage                          | 720p60 | 720p120 | 1080p60 | 1080p120 | 1080p200 | 1080p120 HEVC |
  |--------------------------------|--------|---------|---------|----------|----------|---------------|
  | host processing (header)       | 2.20 / 2.80 / 2.90 | 1.80 / 2.70 / 2.90 | 2.40 / 2.90 / 3.00 | 2.00 / 3.30 / 3.50 | 2.10 / 2.50 / 2.60 | 2.00 / 2.40 / 2.50 |
  | receive span                   | 0.01 / 0.02 / 0.05 | 0.01 / 0.02 / 0.04 | 0.02 / 0.02 / 0.05 | 0.02 / 0.03 / 0.04 | 0.01 / 0.02 / 0.03 | 0.02 / 0.02 / 0.05 |
  | last packet to taken           | 0.02 / 0.02 / 0.03 | 0.02 / 0.03 / 0.03 | 0.02 / 0.03 / 0.03 | 0.02 / 0.03 / 0.04 | 0.02 / 0.03 / 0.03 | 0.03 / 0.03 / 0.04 |
  | taken to decoder input         | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 |
  | decode (input to picture)      | 0.19 / 0.27 / 0.36 | 0.17 / 0.25 / 0.32 | 0.18 / 0.24 / 0.30 | 0.16 / 0.24 / 0.29 | 0.14 / 0.19 / 0.21 | 0.16 / 0.23 / 0.28 |
  | picture to Present returned    | 0.38 / 0.50 / 0.61 | 0.38 / 0.54 / 0.69 | 0.56 / 0.70 / 0.83 | 0.56 / 0.68 / 0.80 | 0.56 / 0.61 / 0.68 | 0.63 / 0.83 / 0.91 |
  | of which read-back / CPU submit after it (p50) | 0.26 / 0.12 p50 | 0.26 / 0.11 | 0.44 / 0.12 | 0.45 / 0.11 | 0.46 / 0.09 | 0.52 / 0.11 |
  | OUR PART first packet to Present | 0.61 / 0.76 / 0.91 | 0.59 / 0.80 / 0.94 | 0.79 / 0.95 / 1.08 | 0.77 / 0.93 / 1.06 | 0.73 / 0.83 / 0.90 | 0.84 / 1.07 / 1.18 |
  | OUR PART last packet to Present  | 0.60 / 0.74 / 0.88 | 0.58 / 0.78 / 0.94 | 0.77 / 0.93 / 1.07 | 0.75 / 0.91 / 1.03 | 0.71 / 0.81 / 0.88 | 0.83 / 1.05 / 1.16 |
  | desktop composed to decoded    | 4.35 / 6.69 / 12.78 | 4.77 / 7.40 / 8.85 | 4.78 / 11.84 / 13.03 | 4.53 / 11.01 / 11.71 | 8.44 / 8.91 / 9.02 | 8.54 / 10.61 / 11.86 |
  | desktop composed to presented  | 4.74 / 7.25 / 13.18 | 5.15 / 7.79 / 9.25 | 5.44 / 12.38 / 13.62 | 5.14 / 11.52 / 12.25 | 8.99 / 9.48 / 9.60 | 9.19 / 11.37 / 12.47 |
  | decoded / presented fps        | 60.1 / 60.0 | 120.1 / 120.0 | 60.1 / 60.0 | 120.0 / 119.9 | 200.2 / 200.0 | 120.2 / 120.0 |
  | pattern predictions off > 1 ms | 0 of 6800 | 2 of 6400 (worst 10 ms) | 0 of 6400 | 0 of 6400 | 1 of 6400 (5 ms) | 0 of 6400 |

  In every run: 0 frames rebuilt by FEC, 0 held for reordering, 0 dropped, 0 decoded-but-not-presented (a few frames at
  the very start only). The tally of the pattern covers its whole life (about 30 s), not only the measured 20 s.
- Where the time goes: OUR PART as defined above (first datagram -> `Present` returned, lossless loopback, bench mode with
  the read-back inside) is 0.6 to 0.85 ms at p50 and 0.9 to 1.2 ms at p99 in every run. That is under 2 ms by that
  definition only; it says nothing yet about time to the frame being on screen (the 2 ms goal's end point is undecided
  until display time is measured, see below). FEC and reorder paths were never exercised in these runs (0 rebuilt, 0 held):
  the 10 ms reorder wait alone would break a p95 of 2 ms on a real network. No non-bench run was measured. Of OUR PART,
  receive span + assembly + channel hop are about 0.03 ms and the player queue 0.00 ms; the rest is decode (0.14 to 0.19 ms,
  CPU side of Media Foundation only) and picture to Present (0.38 to 0.63 ms), of which the read-back is 0.26 to 0.52 ms.
  The row "without the read-back" (about 0.1 ms) is only the CPU submit time after the read-back, not a normal-run
  figure. Decode and picture-to-Present together are the honest GPU-side figure (bounded above by the read-back's wait).
  The rest of the end-to-end number is not ours: the host's processing, its capture wait and encode.
- Host processing field (frame header, our words from reading the host source): it starts at the desktop present time of
  the captured image, so it INCLUDES the wait from desktop present to capture, colour conversion and encode; it ends when
  the packet is taken for sending, so it EXCLUDES FEC, packetising, send pacing and the send. The host also replaces the
  capture time by its own frame-cadence grid when within a quarter of a frame interval, so the field can be off by up to
  4.2 ms at 60 fps, 2.1 at 120 and 1.25 at 200. Treat it as indicative, not exact.
- (Host debug log and the host's other capture method were tried in phase E: see "Host config experiments" below.)
- OPEN, unexplained: end-to-end is about 4 to 5 ms higher at 1080p200 (8.4 ms p50 against 4.4 to 5.4) and at 1080p120 HEVC
  (8.5), and the p95 is bimodal in the 1080p H.264 60/120 runs (11 to 12 ms against a p50 near 5). The host field and all
  our stages are flat across the runs, so the extra time is before the host's capture timestamp or in the stamp
  itself. Its size is about one 200 Hz refresh. Hypothesis (not tested): Apollo's capture is timer-paced on a grid, and its
  phase against the composition decides whether a frame is picked up this refresh or the next. Each config was ONE
  session. Tests that would settle it: save the per-frame CSV (`SOLCLIENT_BENCH_CSV=E:/solinear-build/tmp`) and plot the
  residual over time; 3 to 5 sessions per config; the host's other capture method; the host's debug log.
- What would move the real numbers (not done): measure the display, not `Present` (PresentMon from outside, or DXGI
  `GetFrameStatistics` `SyncQPCTime` in bench mode); get out of DWM composition (borderless fullscreen for independent
  flip, tearing allowed, a waitable swap chain with maximum frame latency 1); the host's capture phase; the host's encode
  (2 to 3.5 ms); small items on our side (a `set_read_timeout` syscall per datagram, video-processor views created per frame).
- Not verified: another desktop size or aspect than 16:9 (the pattern scaling is untested for it), a monitor with a
  non-100% scale (the pattern is in physical pixels, the player assumes the desktop size you give it), a real network,
  a debug-build number (not recorded; `cargo test` runs the pure tests only), the cost when the host drops frames,
  `park_below` on a monitor that is not the primary.
- Decisions: window size/position by `park_below` (not a flag on Window::new); QPC kept as u64 microseconds
  (`win::bench::qpc_us`); the bitrate of `play` scales with pixels x fps from 10 Mbit/s at 720p60 (so 1080p60 = 22.5,
  720p120 = 20 Mbit/s) only when `--size`/`--fps` are given; GDI `StretchDIBits` + `DwmFlush` for the pattern (one blit
  per refresh, no D3D); a barcode that is torn by a mid-blit composition is simply unreadable and not counted.

### Benchmark part 2: solclient against Moonlight, measured from outside (done, 3 runs per cell, V-sync off and on)
- Pieces: `examples/bench_grab.rs` (the external meter), `bench::{echo_origin, Grab, grab_stats, GrabStats}` (pure, unit
  tested), `tests/lab.rs bench_compare` (ignored live test: pairs both clients ONCE, takes their input permission away and re-checks
  it before every run, runs the rows: per row and per V-sync setting (off, on; both clients alike) 3 runs per client in
  the order A B, B A, A B, pooled mean with 95% interval; the test fails if a run failed or none ran; the old first-look
  runs were single). Latency is now the mean/p50/p95/p99 over FIRST-APPEARANCE grabs (the grab where a new echo time is
  first seen); the all-grabs figure stays as a second column because it also holds how long a picture stays on screen
  (one refresh, 5 ms at 200 Hz, per refresh it is held: that is why 60 fps read 15 ms and 120 fps 10 ms in the table
  below). A difference is called real only when the two 95% intervals do not overlap. Before any Moonlight launch the test
  asserts the bench copy's `portable.dat` and `mdns=false`, `richpresence=false`, `detectnetblocking=false` in its own ini
  (the only online features it has settings for; its update check against moonlight-stream.org and its gamepad-mapping
  download have no setting in this build and ran at every start; no telemetry or analytics key exists in it). The user's
  private Moonlight.ini was never read. `play` has `--vsync` (Present with sync interval 1; default 0). Run: `cargo build --release --examples` then `cargo test --release --test lab bench_compare -- --ignored --nocapture`;
  `SOLCLIENT_BENCH_ROWS=1,3` picks rows (1 to 6 as in `bench_live`, 7 = extra Moonlight 1080p120 with V-sync off),
  `SOLCLIENT_COMPARE=solclient|moonlight` one client, `SOLCLIENT_LAB_KEEP=1` leaves the lab host running between runs (and
  reuses it; stop it with `run.ps1 stop`).
- The meter, identical for both clients: DXGI Desktop Duplication of the primary monitor, in memory only (nothing saved).
  In each grabbed desktop image it reads two barcodes with `bench::decode`: the real pattern at its fixed rectangle
  (0,0 960x48) and the client's echo of it inside the client's client area (mapped desktop -> client area with
  letterboxing, `echo_origin`; 3x3 mean luma at each cell centre). Latency = t_real - t_echo, both read from the SAME
  composed image, so there is no clock matching. The client is found by pid; its window is moved (SWP_NOACTIVATE, topmost)
  so its client area is 1280x720 at (100,100) for every client and stream size (echo cells 10.7 px). Displayed fps =
  distinct echo times per second; pacing = time between the composition (DD `LastPresentTime`) of successive grabs in
  which a NEW echo time appears, and its distance from 1/fps. The first 2 s after the first readable echo are skipped, then
  20 s are measured. Moonlight's audio sessions are muted by the meter (`--mute`, every 0.5 s).
- Moonlight: the repo copy (`bin/moonlight`, version 6.2.0.0; a build with Discord presence and SDL3, so not necessarily
  stock) copied without the user's `Moonlight Game Streaming Project` folder and logs to `E:\solinear-build\moonlight-bench`
  (left in place; portable.dat, its own ini and identity there). Options came from its own `--help`, `stream --help`,
  `pair --help`. `mdns=false` in its ini, verified after use: the log says
  "mDNS is disabled by user preference" and the only host in its ini is 127.0.0.1:63989 (the user's service on 47989 was
  never contacted). The `--help` runs created the ini with a fresh identity before `mdns=false` was added (help does no
  network). `richpresence=false` was added after the first stream: that run announced a Discord presence once ("Discord
  integration ready for user"), nothing else. It pairs with `pair 127.0.0.1:63989 --pin 1234` (the PIN typed through the
  web API like `tests/lab.rs`); the pair process does not exit on its own, the test ends it once the host lists the
  client and `list` shows the apps. Per row: `stream 127.0.0.1:63989 Desktop --resolution WxH --fps N --bitrate K
  --video-codec H.264|HEVC --display-mode windowed --vsync --no-frame-pacing --no-absolute-mouse --no-game-optimization
  --capture-system-keys never --audio-config stereo --no-quit-after --video-decoder auto` (`--no-vsync` for row 7). Its log:
  D3D11VA hardware decode, "Video stream is WxHxF" (mode accepted). It starts with "V-sync disabled" even with `--vsync`
  and re-creates the renderer with "V-sync enabled" when the meter moves the window: during the measurement V-sync was ON,
  no frame pacing. It prints no frame rate to its log, so "received fps" is only the displayed fps of the meter. Killed by
  pid after the row; the host session is closed through the web API (`/api/apps/close`). Windows' mixer remembers the mute
  of the bench copy's audio session.
- Where solclient differs: no V-sync wait (`Present(0)`, windowed flip, DWM composes), no frame pacing, own Media Foundation
  decoder and video-processor blit; in this test it runs in bench mode (barcode read-back inside the present path, about
  0.3 to 0.5 ms, a GPU wait that a normal run does not have; small against the 5 ms steps, but it is in solclient's
  numbers only); bitrate per row the same for both: 10 Mbit/s x pixels x fps / (720p60), i.e. 720p60 10, 720p120 20,
  1080p60 22.5, 1080p120 45 Mbit/s (1080p200 75, not run); audio session volume 0 from the start.
- No input could reach the host: both clients' permission was set to list+view+launch only (`perm` 0x07000000 through
  `/api/clients/update`, the listed fields echoed back) and read back before the first stream, every run: bits 8 to 12 (the
  input bits) were 0 for `solclient-test` and `moonlight-bench`. Moonlight additionally windowed, relative mouse, no
  system-key capture. Its window takes focus when it opens (SDL activates it); solclient's never does. Nothing was clicked
  or typed by the tests.
- Results (phase B, 69c56d7 + the creation-time-topmost fix; lab Apollo 0.4.6 on this PC, 200 Hz, 1920x1080 desktop, loopback;
  3 runs of 20 s per client per cell, interleaved A B, B A, A B (A = solclient); latency in ms, real - echo over FIRST-APPEARANCE
  grabs only, pooled over the runs; CI = 1.96 standard errors of the mean over the samples). The old first-look table (single
  runs, all-grabs latency) is replaced by this one.

  | row | V-sync | client | runs | mean +- 95% CI (ms) | p50/p95/p99 | run means | displayed fps | verdict (CI rule) | verdict (run-mean ranges) |
  |---|---|---|---|---|---|---|---|---|---|
  | H264 1280x720@60 10000k | off | solclient | 3 | 13.04 +- 0.16 | 15.0/20.0/25.0 | 17.6, 10.1, 11.5 | 60.0/60.0/60.0 | Moonlight lower | no difference shown |
  | H264 1280x720@60 10000k | off | Moonlight | 3 | 11.33 +- 0.13 | 10.0/15.0/15.0 | 11.2, 11.6, 11.1 | 60.0/60.0/60.0 |  |  |
  | H264 1280x720@120 20000k | off | solclient | 3 | 12.50 +- 0.21 | 5.0/20.0/20.0 | 12.5, 12.5, 12.5 | 80.0/80.0/80.0 | Moonlight lower | Moonlight lower |
  | H264 1280x720@120 20000k | off | Moonlight | 3 | 9.25 +- 0.14 | 10.0/20.0/20.0 | 8.9, 10.5, 8.4 | 79.8/79.3/80.4 |  |  |
  | H264 1920x1080@60 22500k | off | solclient | 3 | 19.56 +- 0.13 | 20.0/25.0/25.0 | 17.9, 20.4, 20.3 | 60.0/60.0/60.0 | Moonlight lower | Moonlight lower |
  | H264 1920x1080@60 22500k | off | Moonlight | 3 | 12.83 +- 0.11 | 15.0/15.0/15.0 | 12.6, 12.5, 13.4 | 60.0/60.0/60.0 |  |  |
  | H264 1920x1080@120 45000k | off | solclient | 3 | 11.52 +- 0.18 | 10.0/20.0/20.0 | 9.8, 12.5, 12.5 | 91.3/80.1/80.0 | Moonlight lower | no difference shown |
  | H264 1920x1080@120 45000k | off | Moonlight | 3 | 10.65 +- 0.18 | 10.0/20.0/20.0 | 10.9, 11.3, 9.7 | 81.0/80.8/80.0 |  |  |
  | H264 1920x1080@200 75000k | off | solclient | 3 | 13.34 +- 0.04 | 15.0/15.0/15.0 | 10.0, 15.0, 15.0 | 198.4/199.3/198.8 | Moonlight lower | Moonlight lower |
  | H264 1920x1080@200 75000k | off | Moonlight | 3 | 5.01 +- 0.00 | 5.0/5.0/5.0 | 5.0, 5.0, 5.0 | 197.1/198.4/196.6 |  |  |
  | HEVC 1920x1080@120 45000k | off | solclient | 3 | 12.51 +- 0.21 | 15.0/20.0/20.0 | 12.7, 12.3, 12.5 | 80.2/80.3/80.2 | Moonlight lower | Moonlight lower |
  | HEVC 1920x1080@120 45000k | off | Moonlight | 2 | 11.17 +- 0.23 | 10.0/20.0/20.0 | 11.4, 10.9 | 78.8/79.7 |  |  |
  | H264 1280x720@60 10000k | ON | solclient | 3 | 16.32 +- 0.08 | 15.0/20.0/25.0 | 15.2, 16.8, 17.0 | 60.0/60.0/60.0 | Moonlight lower | no difference shown |
  | H264 1280x720@60 10000k | ON | Moonlight | 3 | 16.01 +- 0.08 | 15.0/20.0/20.0 | 15.1, 16.3, 16.7 | 60.0/60.0/60.0 |  |  |
  | H264 1280x720@120 20000k | ON | solclient | 3 | 11.82 +- 0.19 | 10.0/20.0/20.0 | 12.5, 10.7, 12.3 | 80.0/84.2/80.5 | Moonlight lower | no difference shown |
  | H264 1280x720@120 20000k | ON | Moonlight | 3 | 10.51 +- 0.16 | 10.0/20.0/20.0 | 11.7, 8.4, 12.5 | 84.3/119.0/80.0 |  |  |
  | H264 1920x1080@60 22500k | ON | solclient | 3 | 16.34 +- 0.08 | 15.0/20.0/20.0 | 15.5, 16.7, 16.8 | 60.0/60.0/60.0 | Moonlight lower | no difference shown |
  | H264 1920x1080@60 22500k | ON | Moonlight | 3 | 15.78 +- 0.07 | 15.0/20.0/20.0 | 15.4, 15.1, 16.8 | 60.0/60.0/60.0 |  |  |
  | H264 1920x1080@120 45000k | ON | solclient | 3 | 10.32 +- 0.15 | 10.0/20.0/20.0 | 12.5, 10.9, 8.4 | 80.0/90.9/118.2 | solclient lower | no difference shown |
  | H264 1920x1080@120 45000k | ON | Moonlight | 3 | 12.00 +- 0.19 | 10.0/20.0/20.0 | 12.5, 12.5, 11.0 | 80.2/80.3/85.0 |  |  |
  | H264 1920x1080@200 75000k | ON | solclient | 3 | 15.00 +- 0.01 | 15.0/15.0/15.0 | 15.0, 15.0, 15.0 | 198.2/199.2/198.7 | Moonlight lower | Moonlight lower |
  | H264 1920x1080@200 75000k | ON | Moonlight | 3 | 8.32 +- 0.04 | 10.0/10.0/10.0 | 10.0, 10.0, 5.0 | 196.4/197.2/197.7 |  |  |
  | HEVC 1920x1080@120 45000k | ON | solclient | 3 | 12.52 +- 0.21 | 20.0/20.0/20.0 | 12.5, 12.5, 12.5 | 80.0/80.0/80.0 | no difference shown | solclient lower |
  | HEVC 1920x1080@120 45000k | ON | Moonlight | 2 | 12.61 +- 0.25 | 15.0/20.0/20.0 | 12.7, 12.6 | 80.9/80.8 |  |  |

  How to read it (corrected in phase C; the phase B verdict columns are kept only as the record). Two verdicts were given
  and they disagree in many cells: the "CI rule" (intervals of pooled means over samples) is too narrow because samples
  within a run share its timing; the "run-mean ranges" rule is coarse. Where they disagree the cell is UNDECIDED: that is
  all four V-sync ON cells (720p60, 720p120, 1080p60, 1080p120), not "no difference". Largest AGREED gaps: 1080p60 V-sync
  off (Moonlight 6.7 ms lower) and 1080p200 at both V-sync settings (Moonlight 6.7 to 8.3 ms lower); 720p120 off and HEVC
  1080p120 off also agree but are small. Differences under 5 ms are unreliable, because the phase of the whole chain locks
  per session (run means of one cell jump by whole refreshes, 15 / 10 / 15 ms at 1080p200; one session lands one refresh
  later than the next), not because of the 5 ms step of the measurement. Displayed fps: phase B printed about 80 for the
  120 fps rows. That was the old meter (it dropped grabs whose real time repeated, so echoes were counted late or lost);
  with the phase C meter displayed fps at 1080p120 is 120.0 and solclient's presented pictures carry 120.0 distinct
  pattern stamps a second. Phase B's latency column used the stamp (real - echo); phase C uses composition times (below),
  so the two tables are not numerically comparable. The phase B matrix run ended as a FAILED test because of 2 failed
  Moonlight HEVC runs (2, not 4, could be redone).
  solclient in-process (bench mode, run 1 of each cell; first packet to Present returned p50/p95; composed to presented
  p50/p95; decoded fps), V-sync off: 720p60 0.66/0.87; 5.0/13.1; 60. 720p120 0.60/0.76; 8.8/11.7; 120. 1080p60 0.82/1.00;
  5.6/13.5; 60. 1080p120 0.78/0.94; 5.5/11.9; 120. 1080p200 0.75/0.94; 6.2/6.6; 200. HEVC 1080p120 0.85/1.04; 5.9/7.9; 120.
  V-sync ON: 720p60 0.64/0.78; 5.0/7.0. 720p120 0.59/0.78; 5.8/7.7. 1080p60 0.81/0.97; 5.6/8.6. 1080p120 0.76/0.95;
  6.5/8.6. 1080p200 0.81/1.00; 10.4/10.7. HEVC 1080p120 0.82/1.00; 7.2/9.2. Not comparable with Moonlight (see below).
  The solclient decode plus present itself is under 1 ms; the 1080p60 and 1080p200 gaps (about 7 ms) are therefore not
  decode time. Not found out: where they come from (candidates: solclient presents with sync interval 0 into a windowed flip
  swap chain whose picture DWM composes one refresh later, while Moonlight in these runs asked for V-sync off and "in effect
  off" as well, so not V-sync; no frame pacing in either). Unverified.
  Each client's settings as read from its own log or code: solclient: Present sync interval 0 (off rows) or 1 (ON rows),
  Media Foundation hardware decode, windowed, created topmost, muted. Moonlight (bench copy, from its log, every counted run):
  "V-sync asked X, in effect X", `Using D3D11VA accelerated renderer`, windowed, `Video stream is WxHxF` accepted; its V-sync
  line was read per run and a mismatch failed the run (it failed one: below). Moonlight HEVC: no run mismatched except the
  failed ones.
  Meter diagnostics (all runs): every run 0 looks with the window moved or not topmost, window class solclient / SDL_app,
  not hung, topmost never seen lost, AccumulatedFrames > 1 in 0 compositions (the meter missed none), about 1400 repeated
  real times per 20 s run (70 a second: grabs of compositions caused by the client window's own updates, where the pattern
  had not changed). Readable grabs 4130 to 4550 per 20 s run, about 205 a second on the 200 Hz monitor: the meter sees every
  composition, the earlier "225 a second" was warm-up and skip included. The pattern stamp (t_real) minus the image's own
  present time: about -1 ms with V-sync off and -4.3 to -4.6 ms in some V-sync ON runs: the stamp is within 1 to 5 ms of the
  composition, not a refresh off; it cancels in the external number (same image) and is NOT in the in-process columns.
  Failed runs: Moonlight HEVC 1080p120 run 2 V-sync off (no echo readable for 20 s: the window appeared at another place and
  no 'Video stream is' line; the NVIDIA GeForce Overlay widget (CEF-OSC-WIDGET, 0,0 1919x1080, topmost) was over the screen
  at that moment) and run 1 V-sync ON (no 'Video stream is' line, and its V-sync "in effect off" with ON asked: MISMATCH),
  so those two HEVC cells have 2 Moonlight runs; not repeated (session budget). Moonlight's update check and gamepad-mapping
  download cannot be switched off in this build; presumably they run at each start (not verified); its log lines kept by the test are filtered to the V-sync, stream and
  renderer lines, so whether it contacted moonlight-stream.org is NOT shown by these runs.
- What each column includes and leaves out. External latency = host capture wait + encode + loopback + client
  receive/decode/render/present + DWM composition of the client's window + the grab's timing. It EXCLUDES scan-out and the
  monitor, any real network, input. The real pattern's time is the DWM-predicted next vblank (see part 1, unverified by one
  refresh), so the real pattern's own offset cancels in the external number (both barcodes come from the same image; it is the same for both clients) but does NOT cancel against the in-process columns. Resolution: the pattern and the grabs
  change at most once per host refresh (5 ms at 200 Hz), so latency comes in steps of about 5 ms (the numbers are
  multiples of 5) and a displayed frame rate above the refresh rate cannot be seen. The first look has these biases: Moonlight ran with V-sync ON, solclient with it off (the rerun does both settings for both); Moonlight is the foreground window (it takes focus), solclient never is; solclient ran first in every row; the meter resizes the window of a 1080p stream, which made Moonlight re-create its renderer. Do not type or click during runs: Moonlight takes focus, and when it is killed the foreground goes to another window. Everything shares one PC's CPU and GPU
  with the grabber and the host's encoder; single 20 s runs. A difference of one step (5 ms) in p50, or of 5 to 10 ms in
  p95/p99, is noise (seen between identical runs); what could show: 10 ms or more in p50 sustained over several rows, a
  frame rate that is clearly below the nominal one, or a pacing p99 of two intervals or more. The in-process columns
  (first packet to Present returned; desktop composed to presented) are solclient's own, in bench mode, and are NOT
  comparable with Moonlight's: they stop before DWM composition and before the next refresh, while the external number
  ends after it. "Pacing" counts successive NEW echo pictures seen on the composed desktop, quantised by the 5 ms refresh:
  p95 at 60 fps reads 20 ms because a 16.7 ms interval shows up as 15 or 20.
- Not measured, and why. (1) 4K rows and the Moonlight forks (see Waiting for the user). (2) The two Moonlight HEVC runs listed above. (3) Moonlight's own received fps is not in its log; only the displayed fps. (4) What the 7 ms gaps at 1080p60 off and 1080p200 are made of. (5) Early in the work  a Windows Search flyout (a shell window in a higher band, 858x890 centred) covered the
  echo bar when it sat at y=140: the client area is therefore at y=100 for both clients so the echo bar (y 100 to 132) is above
  the flyout's top (y 142); who opened the flyout during solclient runs was not found (not seen with Moonlight, which takes
  focus). 
- Anomalies: the lab host crashed at the end of a pairing at least 4 times (the known Apollo crash; `bench_compare`
  pairs again on a new start, 3 tries). About 8 lab host starts in the first phase (more than the 3 allowed), 4 or more of them forced by that crash and the rest by diagnosing (`SOLCLIENT_LAB_KEEP` was added to stop that); phase B used 2 starts (one more after the known pairing crash) and 76 stream sessions of the 80 allowed. A
  killed test leaves the host session and clients behind (cleaned by hand afterwards).
- Decisions: external meter in an example, not in the library; the client window is placed by the meter (async SetWindowPos,
  topmost), not by each client; client area 1280x720 at (100,100) because the echo bar must clear the pattern (frame top
  69 > 48) and a possible flyout; solclient keeps its bench mode in the comparison (columns wanted) and the read-back bias is
  stated rather than removed; Moonlight always windowed with V-sync requested and frame pacing off; both clients' input is made impossible on the host rather than
  trusted to the window; the bench copy of Moonlight is left in place; bitrate per row identical.
- Waiting for the user: 4K rows (a 3840x2160 desktop for the host needs a virtual display driver, an administrator install);
  the Moonlight forks (downloads need the user's OK). Also: the 4 Moonlight HEVC runs that failed or mismatched could be redone (4 sessions).

### Closing the gap to Moonlight (phase C; 1080p60 and 1080p200, V-sync off)
- HEADLINE (phase D2, last entry of this section): at refresh-step (5 ms) resolution there is no difference to Moonlight (10 sessions per arm, 1080p60 and 1080p200, V-sync off, windowed 1280x720 TOPMOST bench window, one 200 Hz display). `Present(0, ALLOW_TEARING)` in the windowed flip chain (now the
  default of `play` when V-sync is off and the system supports it) puts solclient on time in 10 of 10 short sessions at
  1080p200 and at 1080p60, the same as Moonlight (Fisher p = 1.0); before, 0 of 10 at 1080p200. Phase C text below is history.
- Meter fixes: every grab is kept; latency = composition time (DD present time) where the echo is first seen minus the
  composition time where that real stamp was first seen (the stamp's own prediction is no longer used); counters for
  "new echo first seen in a repeated-real grab" and distinct real stamps a second. The pattern's stamp repeats in some
  compositions at 60 and 120 fps client rates (122 distinct a second at 1080p120, 144 at 1080p60, 199.7 at 200 fps, for both
  clients), so the pattern repeating its stamp is reported as information only. INVALID now means the METER missed compositions
  (AccumulatedFrames > 1 in more than 1% of grabs, or more than 1% of echoes whose real stamp was never seen; at most 5 of
  about 5000 were); the first phase C version flagged pattern stalls instead, which fired on every 60 and 120 fps run, so
  runs were flagged and kept. The latency no longer depends on one stamp per composition. The bench read-back in `play` now runs AFTER Present (the stage row "picture to Present returned" therefore no
  longer contains it; it has its own row, "barcode read-back, after Present (blocks the next loop turn)"; the old row
  "without the read-back (CPU submit)" is gone, `present` is already without it; samples, "frames decoded" and "decoded fps" in
  the report are presented pictures now and are labelled so; a picture decoded but replaced
  before it was presented gets no sample). That does not remove its cost: the blocking Map waits for the GPU every frame
  (1.6 to 4.7 ms) and holds the next loop turn, so the bench read-back is NOT neutral: the in-process bench makes solclient
  slower or faster than a normal run depending on the session (see noread below). Pooled verdicts now use the per-run means
  (mean of run means +- t(n-1) s/sqrt(n), 4.30 for 3 runs, 12.71 for 2), "lower" only when the intervals do not overlap.
- Part 2 findings. (1) Phase B's per-run in-process numbers were not kept; in phase C baseline runs the 1080p200 runs of
  15 ms had composed->presented 10.2 and 8.2 ms, the 10 ms run 5.9 ms: the extra refresh is BEFORE Present (arrival to
  presented), then DWM takes the frame at the next vblank. (2) Host log (min_log_level debug, 25 s runs, 1080p200): same
  bitrate (75000 asked, 58988 final), same 200 fps; frame processing 1.84 ms avg (max 8.0) for solclient against 1.30 ms
  (max 6.7) for Moonlight; capture sleep overshoot 0.28 against 0.25 ms; network 0.08 ms both. The SDP differs only in
  the CSC mode (solclient 2, Moonlight 1) and Moonlight-only rate-control fields: nothing the host does explains 5 to 10
  ms. (3) `--display-stats` at 1080p200: Present returned to displayed 6.4 ms without the waitable chain (more than one
  refresh: frames queue), 4.75 ms with it; 1080p120 carries 120.0 distinct pattern stamps a second (the stream does not
  repeat pictures). (4) Decoder: `MF_LOW_LATENCY` is set on the MFT attributes (the call is checked; reading the value back would only read
  what was just written, so there is no check of the decoder's own state); the evidence against a one-frame delay is that
  every decode call over 5342 frames gave exactly one picture, the first call included, and composed->decoded is constant,
  so output N comes from input N; not proven picture by picture.
- Part 3 (1080p60 / 1080p200, V-sync off, mean of run means +- 95% t interval in ms; solclient "noread" = no in-process
  read-back, window parked and created topmost only, because the read-back distorts; Moonlight rerun only in (i) and the
  final check). Baseline (i), with read-back after Present, 3 runs: solclient 1080p60 9.34 +- 2.75, Moonlight 5.66 +-
  0.34; solclient 1080p200 13.33 +- 7.17 (runs 15/10/15), Moonlight 4.99 +- 0.04 (8.34 ms lower, intervals do not
  overlap). noread (6 runs pooled): 1080p60 9.10 +- 1.2 (displayed fps 60), 1080p200 23.0 +- 4.2 (runs 24.2, 24.0, 14.9, 25, 25, 25;
  fps dropped to 149 and 182 in two runs: Present never blocks and a queue builds; presumably the blocking read-back had
  been acting as back pressure). Real play has no read-back, so it corresponds to noread: the old default (no waitable chain)
  did queue frames in real play at 1080p200, 24 to 25 ms in 5 of the 6 noread runs. Switches, on top of noread (3 runs unless stated): `waitable` (6 runs pooled) 1080p60 9.14 +- 1.2 (no
  difference), 1080p200 11.27 +- 2.2 with fps 195 to 200: lower than noread (23.0 +- 4.2), intervals do not overlap.
  `SOLCLIENT_RX_OPT=all` (with waitable) 1080p60 9.26 +- 2.65, 1080p200 8.99 +- 2.19 but fps 158 in one run and 194 in
  another: no gain, left off. `--view-cache` (with waitable) 1080p60 8.51 +- 0.58, 1080p200 11.67 +- 7.17 (15/10/10): no
  gain, left off. Frame latency 2 instead of 1 (an experiment variable, since removed from the code): 1080p60
  9.97 +- 1.95, 1080p200 14.99 +- 0.03: worse, frame latency stays 1. `--fullscreen` and `--tearing` cannot be compared with this
  meter (the window would cover the pattern): not measured.
- Default: `PresentOpts::default()` has `waitable: true`, so `play`, `Player::new/sized/sized_bench` and the lab tests all use the waitable swap chain (frame latency 1); `play --no-waitable` turns it off (`--waitable` no longer exists: it was a no-op). The wait is `MsgWaitForMultipleObjectsEx` on the swap chain handle for at most 20 ms and wakes for window messages and input: the turn then runs normally (input forwarded, audio handed on, newest frame wins) and waits again, so a 120 fps stream on a 60 Hz panel does not hold input back (not run). Reason: 1080p200
  11.3 against 23.0 ms and steady 200 fps, no difference at 1080p60. Unmeasured: other rows, V-sync ON, an occluded window (the
  loop waits at most 20 ms for a slot). Final check (default waitable, noread, 2 runs each, interleaved with Moonlight): 1080p60
  solclient 8.59 +- 2.91 against Moonlight 5.65 +- 0.69; 1080p200 9.61 +- 4.97 against 5.01 +- 0.06 (n = 2: the t interval
  is too wide to call, both gaps 3 to 4.6 ms).
- Switches of the bench and the experiments (default, measured effect; V-sync off, 1080p60 / 1080p200 unless said):
  | switch | default | effect |
  |---|---|---|
  | `play --vsync` | off | Present with sync interval 1; phase B: undecided against Moonlight |
  | `play --no-waitable` | waitable ON | OFF = the old queueing default: 1080p200 23.0 +- 4.2 ms noread (11.3 +- 2.2 with it ON), no difference at 1080p60 |
  | `play --view-cache` | removed (D2) | no gain, see D2 E1 |
  | `play --no-tearing` | tearing ON (D2) | OFF = the phase C behaviour: 1080p200 0 of 8 and 0 of 10 sessions on time, one refresh late |
  | `play --fullscreen` | off | not measured (covers the pattern) |
  | `play --bench`, `--display-stats`, `--csv` | off | in-process stages; the old blocking read-back cost 1.6 to 4.7 ms per frame and was not neutral (historical; replaced in D2 E0 by a non-blocking ring) |
  | env `SOLCLIENT_RX_OPT=timeout,rcvbuf,prio\|all` | off | `all`: no gain, fps 158 and 194 in two runs |
  | lab `SOLCLIENT_BENCH_SWITCH` = `nowaitable`, `notearing`, `stats` | none | `stats`: `--display-stats` in the lab (`noread` is gone, see D2 E0) |
  | lab `SOLCLIENT_BENCH_REPORT=1` | off | prints the in-process report of each solclient run |
  | lab `SOLCLIENT_BENCH_ROWS / SECS / REPEATS / VSYNC`, `SOLCLIENT_COMPARE`, `SOLCLIENT_LAB_KEEP` | all rows, 20 s, 3, off+on, both clients, host stopped | as in the Benchmark part 2 entry |
- Untested, and why: the desktop refresh rate set equal to the stream fps (it would change the owner's real display mode);
  `--fullscreen` (see above); the new input-waking wait under a 120 fps stream on a 60 Hz panel; V-sync ON and
  the other rows with the waitable default.
- Remaining gap: 1080p200 about 5 ms (one refresh: solclient's frames are presented just after DWM's latch for the next
  vblank and show one refresh later; with the waitable chain Present returned to displayed is a flat 4.75 ms), 1080p60
  about 3 ms. Best evidence, from ONE waitable run WITH the blocking read-back (which shifts the loop phase, so it is not what real
  play does): the frame is decoded 5.1 ms after the stamp, waits 1.3 ms for the swap chain slot and then Present returns
  1.4 ms after the picture; how much of that is CPU draw is not re-derived (the old "1.0 ms CPU part" was present minus
  read-back, which is wrong now that the read-back is after Present; the CSV was not kept; two video-processor views are
  created per frame, `--view-cache` only caches the input view) before Present, i.e. it reaches Present about 6.4 ms after the stamp (4.4 ms after the real
  composition), too late for the vblank 5 ms after; Moonlight's frames are within it. Unverified: the DWM latch time; whether
  caching the output view per back buffer or an earlier Present (no slot wait) closes it; none of it was tried.

#### Phase D2: short-session statistics, the gap closed
Method. A session sits "on time" or "one refresh late" from its start, so runs of 20 s with t intervals cannot decide. The lab test
`bench_short` keeps ONE host session alive (the app is never quit between sessions, every client resumes it) and starts many short
client sessions (9 measured seconds, a random 0 to 50 ms start delay), arms interleaved ABAB / BABA. A session is scored by the
median of its first-appearance latency in refresh steps (round(median / 5 ms)): step 1 = on time, 2 = one refresh late, 3 = two.
Fisher exact test (`bench::fisher_exact`, with a unit test) on the on-time counts against the first arm. Moonlight is an arm in the
same host session: its `stream` launch resumes the running Desktop (log: `/resume`), it is killed by pid afterwards, nothing quits the
host session. Window at client area (100,100,1280,720), V-sync off, muted, no input. Sessions used: 184 short (the other 16 of the 200 were simply not run; none failed) plus 2 ordinary-length STEP 0 runs; the host was
started once (no restart needed).
- STEP 0: the new default (waitable chain, MsgWait slot path) ran live: 1080p60 60.0 fps and 1080p200 187 fps displayed, frames presented,
  the window closed normally after the meter finished (no hang); later short sessions show 197 to 200 fps.
- E0 non-blocking read-back (`win/bench.rs`): ring of 3 staging textures, `CopySubresourceRegion` after Present, `Map` with
  DO_NOT_WAIT on later turns (the rest is mapped with a waiting Map once at the end of the run). Skipped copies: 0 of about 2200 in every
  session. 1080p200, 12 + 12 sessions, external: without read-back (old `noread`) step histogram {2: 11, 3: 1}, mean 10.29 ms, fps 199.3;
  with the E0 read-back {2: 12}, mean 9.93 ms, fps 199.6, on time 0 of 12 both, Fisher p = 1.0. They agree, so `noread` and the blocking
  path are removed; the bench stage rows now run in the shipped configuration (read-back cost per frame: the first figure, about 0.2 ms, came from a counter that counted the poll twice; an upper bound, fixed in the review fixes).
- E0b honest costs (`--display-stats`, 8 sessions at 1080p200): GPU time of the video processor blit from TIMESTAMP_DISJOINT plus two
  timestamps, read later: p50 0.000 to 0.002 ms, p95 0.00 to 0.68 ms, max 5 to 18 ms. The tiny p50 may not cover the video engine's
  own work (the timestamps bracket the command, not necessarily the engine); read it as "no sign that the blit is a share of the 5 ms
  budget". CPU draw + Present (present minus slot wait, new stage row): p50 0.10 to 0.12 ms in all arms. Host processing figure from the
  frame headers (mean of per-session p50, 1080p200): 1.62 to 1.87 ms in every solclient arm (default 1.87 and 1.72, with `--display-stats`
  probe 1.64 and no change with the extra GPU queries). It does not move with our probe, so the shared-GPU explanation for 1.84 against
  Moonlight's 1.30 (host log, phase C) is not supported; it is not explained, and it is irrelevant to the latency because the gap closed
  with it unchanged (Moonlight's figure was not re-measured: the header figure is only in solclient's own reports).
- E1 view caching (input and output view per back buffer, 10 sessions each, 1080p200, host session shared with all E arms): {2: 9, 3: 1},
  on time 0/10 against 0/10 for the default (p = 1.0), means 10.60 against 10.48 ms, fps 197.7 against 199.3; CPU draw + Present 0.11 against
  0.12 ms. No gain: `--view-cache` and the cache code are removed (the picture check was not needed: not kept).
- E2 late-state escape (drop one picture after 8 waits for the slot, at most once a second, 10 + 8 sessions): consecutive-wait version
  on time 4/10, Fisher p = 0.087 against the default 0/10 (mean 7.90 ms, fps 197.0, 1 to 2 escapes a session, one with 11); the leaky-count version 3/8
  (p = 0.2, mean 8.24). Partly re-rolls the phase, never reaches Moonlight (10/10, p = 0.01 and 0.026). Removed: the tearing result below made it moot (tearing + escape 8/8, same as tearing alone).
- E3 early slot token (10 sessions): {2: 9, 3: 1}, on time 0/10, mean 10.48 against 10.48 ms. No gain, removed.
- E4 skipped: draw CPU 0.1 ms and GPU blit p50 below 0.01 ms, under the 0.3 ms bar.
- The finding (an extra arm, not in the list): `Present(0, ALLOW_TEARING)` (swap chain created with the flag where DXGI_FEATURE_PRESENT_ALLOW_TEARING
  is supported). Phase C had noted that tearing only helps where DWM does not compose a window; measured here it does: 1080p200, 8 sessions each in
  the same host session: tearing 8/8 on time (step {1: 8}, mean 5.00 ms, fps 199.8), Moonlight 8/8 (5.01), default without tearing 0/8 ({2: 7, 3: 1}, 10.55 ms; Fisher p = 0.0002 against Moonlight). It is now the
  default (`PresentOpts::tearing`, `play --no-tearing` turns it off; not used with `--vsync`, sync interval 1).
- E5 launch and SDP side by side (host debug log, solclient against Moonlight, 1080p200). Launch/resume query: solclient sends localAudioPlayMode, mode,
  rikey, rikeyid, surroundAudioInfo, appid; Moonlight also sops=0, remoteControllersBitmap=0, corever=1, gcmap=0, gcpersist=0,
  additionalStates=1. Apollo reads sops (game optimisation, not for Desktop), gcmap (controller environment variable), corever (>= 1: RTSP encryption,
  handshake only); the rest is not read. SDP: Apollo (`rtsp.cpp`) reads only the attributes of its `try_emplace` list and the ones it `at()`s;
  the Moonlight-only attributes (enableRecoveryMode, clientRefreshRateX100, framesWithInvalidRefThreshold, initialBitrateKbps, initialPeakBitrateKbps,
  rateControlMode, timeoutLengthMs, bw.minimumBitrateKbps, drc.enable, videoQualityScoreUpdateTime) are not read by it, so no effect;
  `x-ml-general.featureFlags` (3, session id v1: only the legacy PING path) and `x-ml-video.configuredBitrateKbps` (75000: solclient's
  `maximumBitrateKbps` gives the same Host Streaming bitrate) change nothing measurable. The only parameter that reaches the encoder
  and differs is encoderCscMode (solclient 2 = Rec. 709 limited, Moonlight 1 = Rec. 601 full range). Measured one at a time (10 sessions): with mode 1
  host processing 1.83 ms against 1.72 ms, on time 10/10 both, mean 5.00 ms. No effect. Not kept (the env switch was removed).
- FINAL (default solclient against Moonlight, same host session, V-sync off, 10 sessions each, interleaved):
  | row | arm | step histogram | on time | Fisher p | mean of session means | fps |
  |---|---|---|---|---|---|---|
  | 1080p200 | Moonlight | {1: 10} | 10/10 | | 5.01 ms | 199.6 |
  | 1080p200 | solclient | {1: 10} | 10/10 | 1.0 | 5.00 ms | 198.6 |
  | 1080p60 | Moonlight | {1: 10} | 10/10 | | 5.74 ms | 60.0 |
  | 1080p60 | solclient | {1: 10} | 10/10 | 1.0 | 5.91 ms | 60.0 |
  No difference shown. The 1080p60 means differ by 0.17 ms (Moonlight lower); 10 sessions cannot show a sub-step difference with the step test, the means are reported.
  Phase D2 earlier arms (before the default changed, 1080p200): default solclient 0/10, 0/8, 0/12, 0/12 on time against Moonlight 10/10 and 8/8.
- Unverified: V-sync ON (tearing is not used there), other rows (720p, 1080p120, HEVC) were not re-run with tearing, an occluded window,
  fullscreen (covers the pattern), how the window is really presented with tearing (unverified: if it took a whole refresh off, DWM most likely stopped composing it, independent flip or an overlay plane, and tearing trades possible visible tear lines for the latency; PresentMon's present-mode column would show it, not fetched; no tear lines were looked for), that the bench window is created topmost and normal `play` is not, so the gain for a normal non-topmost window is unverified, the new
  input-waking wait under a 120 fps stream on a 60 Hz panel, the GPU timestamp reading (p50 near zero looks too small to be the whole blit).

- After review fixes (live check, one host start, 4 short + 2 ordinary sessions): default solclient 1080p200 V-sync off, 4 short sessions: step {1: 4}, on time 4/4, mean 4.98 ms. Session fps 192.9, 199.9, 185.2 and 25.7: in the last one the meter saw the echo in only 301 of 1767 grabs (in-process sampled fps 174.7, latency of the seen echoes still step 1); the cause was not found (something covering the echo or a stall), so the fps of this check is not clean. `--vsync` (sync interval 1, chain without the tearing flag, via the lab's `tearing: ... && !vsync`) with `--bench`: 1080p60 presents at 60.0 fps, presented interval 16.6 ms, closes cleanly, external mean 10.59 ms; 1080p200 199.1 fps, presented interval 5.0 ms, closes cleanly, external mean 10.00 ms. The CLI "experiments" line was not run (it needs a paired CLI identity); its tearing value comes from `popts.tearing &= !vsync` right before it. Read-back cost per frame after the double-count fix: 90 to 95 us, 0 copies skipped.

## Host config experiments (phase E, lab host only; arms named "phase E, E1" etc., not D2's E1 to E5)
Method: one conf change at a time in `E:\solinear-lab-host\sunshine.conf` (debug log on), the host restarted for each arm (4 starts), conf restored
after each. Per row one ordinary solclient session of 45+ s (two 20 s host log windows; the later one is the decision window) and 4 short
sessions (`bench_short` with `SOLCLIENT_HOST_LONG=1`, which prints the host log lines of the long session). Default solclient (tearing, V-sync off).
The client header figure (b) was taken with frames whose host field is 0 (unknown) INCLUDED, so it may run low; not retaken (the lab code now leaves them out). It is the host processing field of each frame header (our own mean and p95 over the session). Frames lost and
FEC-recovered packets from the client: 0 and 0 in every session of every arm.
Rule for "helps": (a) the host's later-window Frame processing average and (b) the client header mean (mean of the 4 short sessions) both move by more than the spread
between the baseline's two windows (a: 1080p200 0.34 ms, 1080p60 1.01 ms) and between the baseline's short sessions (b: range 0.64 and 1.15 ms; their four values: 1080p200 1.93, 1.74, 1.66, 2.30; 1080p60 2.96, 2.19, 2.01, 1.81).
Host overshoot avg and Network avg were the same in every arm (0.26 to 0.29 ms and 0.08 to 0.12 ms), so they are left out of the cells.
| arm | row | (a) host processing avg, window 1 / later (later max) | (b) header mean: long, 4 shorts avg; long p95 | external (4 short): steps, mean, fps |
|---|---|---|---|---|
| E0 baseline | 1080p200 | 1.64 / 1.98 (2.60) | 1.84, 1.91; 2.20 | {1:4}, 5.00 ms, 199.9 |
| E0 baseline | 1080p60 | 2.00 / 3.01 (3.80) | 2.66, 2.24; 3.60 | {1:4}, 5.89 ms, 60.0 |
| E0 baseline | 1080p120 | 1.87 / 2.00 (3.60) | 1.91, 1.72; 3.20 | {2:4}, 9.23 ms, 119.9 |
| E1 nvenc_twopass = disabled | 1080p200 | 1.53 / 1.53 (2.20) | 1.54, 1.10; 1.80 | {1:4}, 4.95 ms, 197.4 |
| E1 | 1080p60 | 1.18 / 1.51 (2.70) | 1.49, 1.49; 2.50 | {1:4}, 5.42 ms, 60.0 |
| E2 fec_percentage = 1 | 1080p200 | 1.93 / 1.60 (3.00) | 1.79, 1.39; 2.20 | {1:4}, 5.00 ms, 199.5 |
| E2 | 1080p60 | 2.05 / 2.62 (3.30) | 2.42, 2.06; 3.00 | {1:4}, 5.73 ms, 59.9 |
| E3 capture = wgc | 1080p200 | 1.54 / 1.59 (2.40) | 1.64, 1.74; 2.30 | {1:4}, 4.90 ms, 194.8 |
| E3 | 1080p60 | 1.57 / 1.52 (2.10) | 1.53, 1.77; 1.90 | {1:2, 2:2}, 7.31 ms, 60.0 |
Verdicts (small n: one long and 4 short sessions per cell; the baseline itself moves by 0.3 to 1 ms between windows and 0.6 to 1.2 ms between sessions, and drifts across a run):
- phase E, E1 twopass off: meets the rule at 1080p200 by a small margin (a: -0.45 against a spread of 0.34; b: -0.81 against 0.64). E2 and E3 also sit below the baseline's later window, so (a) may be a high baseline; one session per cell, baseline run first, not repeated. At 1080p60 (a) moves by -1.5 but (b) by -0.75 (long session -1.2),
  under the 1.15 spread: not shown under the rule. Possibly 0.4 to 0.8 ms of host processing, invisible to the 5 ms meter (all step 1). Recommendation: worth a longer test, then set `nvenc_twopass = disabled`
  for low-latency hosts (quality cost at low bitrates unmeasured). Not left in the conf.
- phase E, E2 fec 1%: not shown under the rule (a: -0.38 at 200, -0.39 at 60, under the spread at 60; b: -0.52 under 0.64). Loopback lost nothing at the baseline either, so no host-time gain was shown; nothing was lost at baseline either.
- phase E, E3 capture = wgc: the host ran (no fallback warning, no DXGI "Capture format" line, the conf line was accepted; WGC use is inferred from those absences, no log line positively names WGC); (a) moves by about -0.4 at 200 and -1.5 at 60 but (b) does not (-0.17, -0.47), so not shown
  under the rule; the 1080p60 external result was worse in 2 of 4 sessions (step 2; Fisher p = 0.43 against 4/4, so nothing shown). Whether a capture border or indicator appeared on the owner's screen was not observed (no screen was watched). Not recommended on this evidence.
- 120 fps on the 200 Hz desktop (open anomaly): 45 s session at 119.5 external fps, 5662 frames in the stream and 0 lost; the host log of that session has no dropped or duplicated frame line (searched
  for "dropped", "duplicate"), capture sleep overshoot 0.27 ms avg (max 1.05), frame processing 1.87 / 2.00 ms avg (max 10.4 ms in the first window, 3.6 in the second), network 0.10 ms. So no sign of encoder drops at 120-on-200 in this log. The 4 short sessions were all one refresh
  late (step 2, mean 9.23 ms, 0 of 4 on time), consistent with the earlier 1080p120 rows: the 8.33 ms frame cadence does not line up with the 5 ms refresh, so a latency of one or two refreshes is expected without any drops. One paragraph, no deeper test.
- Still unexplained: the host processing figure of 1.84 ms (solclient, phase C) against 1.30 ms (Moonlight). Here the baseline alone ranges, in the table above, from 1.64 to 3.01 ms (a, windows) and 1.72 to 2.66 ms (b, per row), so 0.5 ms is inside the noise of the host itself; no difference in the launch or SDP
  parameters explains it (D2 E5) and our probe load does not move it (D2 E0b).
Apollo patches that would help (not made). Estimates, none measured:
- Debug stage timing per frame (capture, convert, encode, packetise, send) in the log or a trace: would turn the sums above into numbers; we only know averages per 20 s and the frame-header field, which excludes FEC and send and is snapped to the cadence grid (see Host processing field above).
- Event-driven capture instead of the timer loop (wake on a new composed frame): could cut up to the capture sleep overshoot (0.27 ms avg, max up to 1 ms here) and the phase lottery; known from the log lines above and the earlier hypothesis of a timer-paced capture.
- Remove the encoder-grid snap/drop rule (capture time replaced by the frame-cadence grid within a quarter interval): would make the header field exact and avoid 120-on-200 cadence effects; known from the source reading noted under "Host processing field".
- Send-path pacing and FEC off for loopback: could save part of the network row (0.08 to 0.12 ms measured) and FEC time; small, and E2 (1%) showed no gain.
- Overlapping convert and encode: the host processing of 1.5 to 2.0 ms is mostly those two; overlapping might save up to a third; not measured (E1 shows the encoder preset matters for about 0.5 ms).
Sessions used: 9 ordinary (of 10) and 36 short (of 80); 4 host starts (of 5), no Apollo crash. The conf is back to the baseline lines without `min_log_level = debug`.

## Demo stream on the secondary monitor (phase F, step 1)
- `play --monitor secondary|primary` (default: today's placement) creates the window on the first non-primary monitor (`present::secondary_monitor`, found with
  `EnumDisplayMonitors` at run time, an error when there is none) and `place` centres it there. `examples/bench_pattern.rs --monitor secondary` puts the strip at that monitor's
  top-left. The bench/meter code (`bench_grab`, `park_below`, the latency tests) still assumes the primary and is unchanged; the pattern's DWM timing is not the secondary's, so
  stamps from the secondary pattern are not for the latency meter. `play --volume V` (0..1, default 1 = untouched) sets this program's audio session volume and puts the old one back at
  the end; process-wide (one player per process). The pattern's `--tick` tone is gone (no test or example makes sound any more, see "Rules the tests enforce"). Windows remembers the per-app mixer level: a `play --volume` or `--mute` run that is killed before it puts the level back leaves solclient.exe (and bench_pattern.exe) at that level for later runs.
- AUDIO LOOP: the host captures the PC's own output, so what the client plays comes back as a quiet delayed echo of whatever is playing (the owner's sound), is captured again, and so on, at loop gain
  0.15 per round, so it decays.
- Lab host: `output_name` takes the display's `device_id` from the startup log's "Currently available display devices" list (a `{...}` id, here the secondary monitor = `\\.\DISPLAY2`), NOT `\\.\DISPLAY2`:
  that name is looked up as a device id ("Failed to find device for \\.\DISPLAY2!") and the primary is captured instead (first attempt: capture offset 1920x459, no pattern in the picture, 49 fps). With the id the log says
  `Offset : 0x0`, `Display refresh rate [199.998Hz]` and the pattern barcode is readable in every frame. While `output_name` is in the lab conf the tests that put their windows on the primary (pair_with_lab_host, bench_live, bench_compare, bench_short) refuse to run (`guard_monitor` in tests/lab.rs panics before the host starts, saying to remove the line); demo_secondary refuses the other way round, when the line is missing.
- Demo: `cargo build --release --examples && SOLCLIENT_DEMO_SECS=120 cargo test --release --test lab demo_secondary -- --ignored --nocapture` (test `demo_secondary`; rows of the lab table: the largest of 200, 120, 60 fps not above the secondary's refresh, here 1080p200).
  Normal (not topmost) 1280x720 window on the secondary, V-sync off, tearing on, muted (it was `--volume 0.15` once), view-only permissions asserted, no input. Prints `DEMO UP` at the first presented frame and `DEMO END` lines.
- 15 s check: 2830 frames presented of 2836 decoded = 188.7 fps (asked 200; the window was moved/resized once at the start), none lost, 0 FEC recoveries, tearing granted on the non-topmost window on DISPLAY2, audio session opened, barcode readable in 2830 of 2830 frames. Unverified: what it looks like
  and sounds like (not watched or listened to), whether tearing shows tear lines there, the audio echo level.

## The Solinear slot (phase F, step 4)

- `src/slot.rs` (Windows): `start(Config) -> Handle`, `Handle::stop / wait / is_running`, one stream per process; the plan for plugging it into Solinear, the table of what Solinear does with Moonlight today and what is missing are in `SLOT.md`. The stop request is one atomic (`Player::set_stop`) checked once per loop turn, the same exit as Esc.
- One copy of the play path: `slot::play_session` (app lookup, codec choice, volume reset, window, launch, loop, window gone, quit) is called by `solclient play` (main.rs now only parses options into `Config` and the bench `Extras`, and prints) and by the slot. `quit` is sent only when the launch or resume succeeded (before, `play` also quit after a failed launch, which would have ended someone else's session); a panic in the run is caught, the window dropped by the unwind, the session quit, and the panic text is the Err.
- HTTP timeouts, per request (`Transport::get_within`; replays ignore it): launch/resume answer 30 s; connect stays 5 s; everything else as before (7 s; pairing phase 1 none); `get` itself still has no read timeout for launch, resume and cancel. `session::quit` is what it was (waits for the answer); `quit_within(.., QUIT_TIMEOUT)` (4 s) is used only by `play_session`: a read timeout after the request was written logs one line and counts as done, a connect failure or a TLS handshake that fails stays an Err (connect and request-write errors are string errors, so `http::is_timeout` cannot match them). A launch or resume that timed out sends one best-effort quit before its Err (a refusal is not a timeout, so it never cancels someone else's session).
- `packet_size` is a real setting (`Config`, `play --packet-size N`): a multiple of 16 from 512 to 1392, default 1392 (the old constant). It goes into the RTSP ANNOUNCE (`StreamConfig::packet_size`, video encryption still takes 32 off) and the receiver derives its datagram size from the negotiated value; FEC shard size follows from the datagrams. 512 low end: below that the packet count per frame and the FEC overhead grow for nothing; 1392 high end: above it a datagram no longer fits 1500 bytes. A value off a multiple of 16 is refused (the reference client rounds down; we say so instead).
- `bitrate_kbps: Option<u32>` is a real setting (`Config`, `play --bitrate kbit/s`): 1000 to 150000, Solinear's own bounds (`quality.rs`, read-only: its user override `adv_bitrate` takes 1 to 150 Mbit/s, its automatic figure is clamped to 2 to 150), 0 refused (the host reads 0 as "none sent"). None keeps today's formula. It goes into `StreamConfig::bitrate_kbps` and only the RTSP ANNOUNCE uses it: `x-ml-video.configuredBitrateKbps` as is, `maximumBitrateKbps` as 80 % (integer `/10*8`) capped at 100000, the same adjustment the formula's value always got; the host does its own FEC, audio and overhead subtractions (SPEC rtsp). The launch query carries no bitrate, and nothing in the client (receive buffers, FEC) is derived from it. Not run live.
- Per SPEC the host ignores `maximumBitrateKbps` when `configuredBitrateKbps` is nonzero, so the 100000 cap on the maximum (`.min(100_000)` in `rtsp::sdp`) does not limit a configured value. Live check `slot_bitrates` (`#[ignore]`, secondary monitor, moving pattern, 1080p60 HEVC, one host session, three quitting rounds of 6 s, view-only, volume 0.15; host at `min_log_level = debug` for this run only, removed again) confirms it:

  | configured kbit/s | announced max | host "Client Requested" / "Host Streaming" | host "Final adjusted video encoding bitrate" | client received (datagrams incl. FEC) | presented / lost |
  |---|---|---|---|---|---|
  | 5000 | 4000 | 5000 / 5000 | 3140 | 2968 kbit/s | 312 / 0 |
  | 50000 | 40000 | 50000 / 50000 | 38988 | 9084 kbit/s | 317 / 0 |
  | 120000 | 96000 | 120000 / 120000 | 94988 | 9045 kbit/s | 316 / 0 |

  120000 is honoured (not capped at 100000, no host-side maximum hit; the host's final figure is 0.79 of the configured one after FEC, audio and overhead). The received rate stops at about 9 Mbit/s for 50000 and 120000: the encoder is not padded and the scene (a small moving barcode on a mostly static desktop) needs no more, so this run shows what the host is told, not that the link carries 100+ Mbit/s. Received bytes (duplicates and late datagrams too) are counted from the stream start to the stop call (`Stats::video_bytes`, datagrams with headers and parity). Whether a resumed session takes a new bitrate was not tried (quitting stops).
- Busy content (`bitrate_busy`, `#[ignore]`, lab host capturing the secondary monitor, which `examples/bench_pattern.rs --noise` covers, topmost and borderless, with flat random 8x8 blocks that change everywhere every frame; 1080p60 HEVC (`Stats::codec` printed: Hevc), one host start, four quitting rounds of 15 s with a 13 s pause, view-only, volume 0.15, loopback; the host log is at info level, so it shows "Client Requested" and "Host Streaming" only, not the final adjusted figure). Per round the test asserts: start ok, first frame, still streaming at the end, the noise program still running, presented at least 0.9 x 60 x seconds; all four rounds passed. The clock starts as `start` returns (just before the wait for the first frame) and the byte count starts when the stream opens inside `start`, so the time includes the first second before frames flow (fps read about 57, not 60, for that reason):

  | asked kbit/s | host "Client Requested" / "Host Streaming" | received kbit/s (datagrams incl. FEC, 15.0 s) | frames received / lost / FEC recovered | presented (fps over the 15 s) | mean decode call |
  |---|---|---|---|---|---|
  | 20000 | 20000 / 20000 | 24943 | 851 / 0 / 0 | 849 (56.6) | 0.28 ms |
  | 60000 | 60000 / 60000 | 52424 | 855 / 4 / 1 | 852 (56.8) | 0.34 ms |
  | 120000 | 120000 / 120000 | 103665 | 857 / 0 / 0 | 854 (56.9) | 0.44 ms |
  | 150000 | 150000 / 150000 | 130203 | 859 / 0 / 6 | 856 (57.1) | 0.48 ms |

  Result: the stream holds at 120000 and 150000 on this PC over loopback: every round presented about 57 fps over the whole 15 s (a clock that includes start-up), 0 lost at both rates, FEC recoveries 0 and 6, decode call 0.44 and 0.48 ms. The one round with lost frames was 60000 (4 dropped, 1 recovered), so the loss is not tied to the rate. The received rate tracked the ask at 0.87 to 0.88 of it from 60000 up (52.4, 103.7, 130.2 Mbit/s for 60, 120, 150; the rest is rate control landing under target), and at 20000 it was above the ask (24.9 Mbit/s, 1.25x). A first run with the clock started after the first frame read 0.91 to 0.92 and 1.33x: that run overstated the rate and is replaced by this one. Nothing stopped scaling within the range tested. Where it would stop (a real network, a slower PC) is not measured. The bitrate was not tried on a RESUMED session (the rounds quit). One run per rate.
  Limits of this measurement: the noise is flat 8x8 blocks, easier to encode than per-pixel noise, but it changes everywhere every frame and the measured rate still tracked the ask. The stream window sat UNDER the topmost full-monitor noise window, so "presented" counts Present calls of a covered window, not frames seen on screen (and there was no capture feedback loop). The noise program itself loads the PC it measures (about 8 MB filled and blitted per composition, paced by DwmFlush). Presented is 2 to 3 below received each round (probably frames in flight at the stop). `avg_decode_ms` is the wall time of the decode call; GPU work finishing later is not in it.
- G2: `Handle::hwnd()`, `first_frame()` and `wait_first_frame(timeout)` (one mutex+condvar `Signal`, set by `Player` right after the first Present, released with false when the stream thread ends); `play` prints `first frame after <ms> ms` to stderr through the same hook. A blocking wait, not an `on_first_frame` callback: Solinear's `wait_until_streaming` is a `(since, timeout) -> bool` wait. The `ready` channel now carries the HWND.
- G3: `Handle::set_fullscreen / set_stats / stats / set_mouse_capture` run the keys' own code with set semantics (stats and fullscreen through atomics the window thread reads, `pump` does Alt+Enter's toggle; mouse capture through private message WM_APP+1 with two magic values, calling the `--capture-mouse` arming: captures only with focus, else armed). No leave-fullscreen was added (Alt+Enter's toggle already leaves). Live (secondary, no focus, no input): stats flag, fullscreen rect = the secondary monitor's and back to the windowed rect, `set_mouse_capture(true)` without focus left the cursor clip untouched (GetClipCursor = the virtual screen); that the message was handled (armed, then released) is covered by the `mousecap` unit test only, no live proof (the cursor-hidden state is per thread and was not observed). A fullscreen wish waits while the window is minimised and is cleared when a window is created. Unverified: the cursor hide state, capture from outside WITH focus (never focused in the lab), a junk message from another process, fullscreen while the owner moves the window.
- G4: controller capture through XInput (`pads.rs` pure: slots, probe schedule, packets; `win/pads.rs`: `XInputGetState` (rumble was added later: see the Rumble section)). Polled once per loop turn on the loop's thread (no new thread: turns are 5 to 20 ms, so the 4 ms floor never binds); present pads at most every 4 ms and only when the packet number changed; ONE empty slot is probed per 500 ms by a round-robin cursor (one shared timer, so a late-starting clock or a refocus cannot bunch the probes; each of 4 empty slots every 2 s), so with no pad connected the cost is a clock compare per turn and one XInput probe every 500 ms. Measured read time on this PC, 200 calls per slot, all empty, two runs: mean 23 to 36 us, p95 33 to 47 us, max 51 to 177 us, so the probe stays on the loop thread (the rule was a p95 above 100 us moves it to a background thread). solclient.exe imports xinput1_4.dll (Windows 8 and later; the process would not start without it, `--no-gamepad` included). A transient read error on a present pad shows up as a remove followed by a re-arrive. Nothing is read while the window is not in front (one neutral state per present pad first). Arrival: Xbox type, analog-triggers capability (plus rumble since the Rumble section, unless `--no-rumble`), buttons 0xF3FF. Sticks and triggers are raw (SPEC has no client dead zone), Y positive up as XInput. Tests: pure, fake states and a fake clock. Live: `pads_listing` (read-only) found no controller connected (all 4 slots empty). Unverified: never run against a host, no real pad state seen, unplug and replug on a real pad, `--no-gamepad` run.
- G5: Win and Alt+Tab capture. Pure `syskeys.rs` (`Filter::decide(vk, down, Ctx{active, injected, alt, ctrl})` -> Swallow or Pass; `Lifecycle` install/remove with no double install, off = never) and `win/syskeys.rs` (thin Win32: a WH_KEYBOARD_LL hook on its own thread with its own message loop, installed from the same Hide/Show pairing that registers raw input, removed by Show (every end of a capture: toggle, focus or activation loss, minimise, close, the outside setter) and by the window's Drop (panic guard); PostThreadMessage WM_QUIT plus a join bounded at 1 s). Hook procedure: atomics, `GetForegroundWindow`, two `try_lock`s (busy: the key passes), the decision, an mpsc `send` (never blocks); the play thread drains the channel in `Window::take_input` into the ordinary key path (`Capture::message` as a system key), so `send_input` stays the only gate. Swallowed: Win L/R, Tab with Alt, Esc with Alt or Ctrl; the up of a swallowed down is swallowed too (an up alone could open Start). Never: Ctrl+Alt+G/S, injected events (LLKHF_INJECTED: other software's keys are left alone), anything when capture is off or the window is not in front (checked inside the hook per event). Alt held then capture on then Tab: Windows saw Alt, the hook swallows Tab, the host gets Tab with Alt (also forwarded by the window). Capture off while Win is physically held: the later up reaches Windows without a down, which should be harmless (unverified). Every capture end also lets go of the keys the stream holds (`Action::Show` calls `release_all`). OWNER DECISION: default OFF (`Config::capture_system_keys` false, `play --system-keys` opts in, `LIFE` starts disabled, so no path that does not ask has a hook; the lab Configs set it false explicitly). It must be turned on, and needs one hands-on check (Alt+Tab, Win key, release with Ctrl+Alt+G, lock screen) before the default flips. Moonlight's path passes `--capture-system-keys always` (quality.rs:88). Unverified: the hook was never installed in any test or run; real Alt+Tab/Win behaviour; the secure desktop and lock screen (hooks do not see them); elevated foreground windows; security software flagging solclient.exe. Review fixes: the install answer is a rendezvous (a late answer makes the hook thread unhook itself), the hook thread creates its message queue before answering, a failed PostThreadMessage is logged, the hook is installed only when raw mouse registration worked; a key Windows already holds when capture starts (GetAsyncKeyState in the hook) keeps its repeats and up; the hook is inert when the play thread has not drained the queue for 250 ms, and never takes Esc with Shift (Ctrl+Shift+Esc); hook keys are fed into the capture before each window key message (Win+E order) and in `take_input`; LIFE is held across install and remove. shortcut: install can block the window procedure for up to 2 s and remove for up to 1 s. What Windows does with a lone Win up after capture ended while Win was held is unverified. No test reaches `SetWindowsHookExW`: it is only in `install`, which only `capture_started` calls, which needs `Lifecycle.enabled`, set only by `set_enabled(cfg.capture_system_keys)` in `play_session` (default false; no test sets it true).
- IPv6 (for Solinear's forwarder, which listens on [::1] only and which the host sees as 127.0.0.1): wrong before: `parse_host` took neither `[::1]:57989` nor `[::1]`; RTSP, video, audio and control were dialled at the host NAMED IN sessionUrl0 (127.0.0.1 through the forwarder = this PC). Now: `parse_host` accepts `[v6]:port`, `[v6]`, bare `::1` (unbracketed result; `Net::new` also trims brackets); `session::start` rebases sessionUrl0 onto the host the HTTP requests went to (`Transport::host()`, SPEC.md our-client rule) in ONE place, so RTSP connect, its Host header and the UDP targets follow. Read and found fine: HTTP connect (`(host, port).to_socket_addrs()`), the HTTP Host header (now bracketed for v6, `http::host_header`), TLS (pinned certificate, the server name is ignored), UDP binds (`0.0.0.0` or `[::]` by the target's family in video, audio and control), `stream.rs`'s `rsplit_once(':')` (works on the bracketed authority). The SDP origin line says `IN IPv4 0.0.0.0` whatever the transport: the host does not read it (unverified beyond the live run below). Link-local zone ids (`fe80::1%12`) are not supported. LIVE RESULT (lab Apollo with `address_family = both`, kept in the lab conf; the lab helper's pairing always goes to 127.0.0.1; the identity and pinned certificate are per state folder and host uniqueid, not per address): `play_over_ipv6` (pair over 127.0.0.1, play at `[::1]:63989`, secondary monitor) passed on one attempt: 483 frames received, 482 presented, 0 dropped, HEVC. That proves: Apollo serves HTTP, RTSP, UDP video, audio and control over ::1 with that option, and our bracketed authority works for the RTSP connect, its Host header, the request targets and the UDP targets. It does NOT prove the rebase: the host almost certainly answered with [::1] in sessionUrl0, so the rebase replaced like with like. A host that reports a DIFFERENT address than the one dialled is covered by unit tests only (`rebase_session_url`, and `session::start` through a replay double with a host in `apps_replay.rs`). Unverified: pairing over IPv6 (never done; the lab pairs over v4); the real forwarder, which must carry the RTSP port and the UDP ports from SETUP at the same numbers; whether a host accepts an RTSP target and Host naming an address it does not consider its own. Also: the first IPv6 attempt (4 starts) and the first v4 `slot_start_stop` with the option on died in the known Apollo pairing crash (os error 10054, no trace in apollo.log), the second v4 run passed; the crash is intermittent and whether the option makes it more frequent is not known (3 of 6 starts, a small sample). The lab helper takes `SOLCLIENT_LAB_RETRIES` (default 3) for the restarts after a pairing crash. A sessionUrl0 without a port gets SPEC's 48010.
- `quit_on_stop: false` leaves the host session running so the next `start` resumes it (Solinear's respawn path does that today).
- Live check (`slot_start_stop`, secondary monitor, view-only permissions asserted, no input sent, volume 0.15): passed on the second of two runs on one host start (the first run's only failure was the test's own end check, a serverinfo fetch that timed out while the host tore down; the stream part of it passed too). Four rounds: (1) 1392, 8 s, a second `start` refused, 420 presented of 421 decoded, 0 lost; (2) packet size 1184, 3 s, 137 presented, 0 lost, 0 FEC recoveries (the 1184 announce works against this host); (3) `quit_on_stop: false`, 3 s, stop joined in 0.18 s with no quit sent; (4) `start` again at once, with no pause: it came up in 0.46 s with no connect timeout (that this was a real RESUME is proved by the `slot_resume` test, below), 156 presented, 0 lost, then a normal quitting stop. Rounds 1, 2 and 4: `stop()` to `wait()` took 4.2 to 4.3 s: the host's `/cancel` does not answer within 4 s here (it needs about 11 s), so the quit gave up, logged its one line, and the run returned Ok with its Stats. After a quitting stop the host is still tearing down, and a `start` inside that window can fail with a connect timeout (seen in an earlier run), so the test pauses 13 s after rounds 1 and 2. At the end the host reported `current_game` 0 after 9 s: nothing left running. `demo_secondary` was not run again: it calls `session::quit` and the lab's own player calls, both unchanged by this step.
- Resume proved (`slot_resume`, `#[ignore]`, one host start, four rounds of 5 s on the secondary, view-only; `Stats::resumed` and `Session::resumed` say which request the client sent, `/resume` or `/launch`): (1) fresh launch, no quit: `resumed` false, first frame 2779 ms after the `start` call (start returned after 1.85 s); the host's `/serverinfo` running app (`currentgame`) right after the stop: 881448767 (non-zero: the app keeps running); (2) `start` again at once: `resumed` true, first frame 747 ms (start returned 0.34 s), app still non-zero; (3) resume again, this stop quits: `resumed` true, first frame 770 ms, running app back to 0 (polled until 0); (4) fresh launch after that: `resumed` false, first frame 1271 ms, quitting stop, running app 0 again. So a no-quit stop does leave the app running, the next `start` takes the RESUME path, and a resume gets its first frame in 0.75 to 0.77 s against 1.27 to 2.78 s for a fresh launch (2 samples each; the 2.78 s was the first launch of a host start). `slot_start_stop` round 4 (after the no-quit round 3) also reports `resumed` true.
- Unit tests: Config defaults, bad Config and packet size refused, one at a time, quit decision (nothing launched = no quit; launched = quit on error and panic; quit error wins), quit timeout against a listener that never answers (a 0.4 s wait, over TLS), packet size in the SDP (default unchanged byte for byte), bitrate maths.
- `solclient play` from the command line after the refactor, run live (`play_command_line`, `#[ignore]`: the built exe through `CARGO_BIN_EXE_solclient`, `play 127.0.0.1:63989 Desktop --monitor secondary --seconds 8 --stats --volume 0.15`, SOLCLIENT_HOME = a state folder the lab paired into, as the other tests): exit code 0, stderr `first frame after 785 ms`, the child's window found by pid (rect (-1608,-323,-312,436), centre inside the secondary's (-1920,-459,0,621)), stdout `Hevc: frames received 438, dropped 0, decoded 437, presented 435`, no audio played (the host sends none while nothing plays). One run; one host start went to the known pairing crash and the helper restarted it.
- Unverified: a forced panic on the stream thread (the decision is unit-tested, no live panic); in-process use inside the Tauri process; `start` with a Solinear forwarder address; a launch that really hangs 30 s.

## Rumble (host rumble to XInput motors; unit-tested only)

- Not run with a pad, not run against a host, no live test: everything below is pure-logic tests with a fake sink plus reading. The Win32 call is one function, `win::pads::set_vibration` (`XInputSetState(slot, {low, high})`: left motor = the host's low-frequency motor, right = high-frequency; the host's 0 to 0xFFFF is XInput's range, passed through).
- Message (SPEC control 0x010b, 10 bytes after the 4-byte filler: controller LE16, low LE16, high LE16) was already decoded in `control.rs`; `Stream::step_for` now keeps it (`Stream::take_rumble`, oldest first) instead of dropping it; the play loop hands each one to `Poller::rumble` in `Player::forward_input`, then `Poller::turn`, then `Poller::flush(set_vibration)`. The controller number is our slot number (arrivals use the slot as the controller number). Not handled: trigger rumble 0x5500 (no impulse triggers on XInput), LED, adaptive triggers, motion enable.
- Pure rules (`pads.rs`, `Poller`, actions `Vibe {slot, low, high}`, (0, 0) = stop): a message sets the wanted speeds only for a slot that holds a pad now; an unknown or empty slot, a controller number of 4 or more, `rumble` off or no `send_input` is ignored. Identical repeated values make no action (the state kept is what was last set on the pad). Window not in front: every motor that is on gets one stop, and the wishes are FORGOTTEN (a message that arrives while away is dropped, nothing is resumed on return): an unplug and replug while away could otherwise buzz another pad, and "never left buzzing" beats resuming a long rumble. The host sends only on change, so a rumble that was on when the user left does not come back until the host's next message. Pad gone (read fails): one stop and the wish is forgotten (a replugged pad does not buzz). `stop_all` (end of the loop, and `Player`'s Drop, which also runs on a panic's unwind and on every error exit) stops every motor that is on, once. The state kept per slot is what was last set, or unknown after a failed call (then the next stop is sent whatever, and the same value is tried again by the next message). `Poller::turn` runs before the turn's rumble messages are applied, so no on-then-off pulse at a focus loss. `Stream` keeps only the latest rumble message per controller (4 slots, fixed size, nothing grows when nobody takes them, e.g. `--no-gamepad`). `Player::run` stops the motors on every exit including an error (before the caller's `finish`, which can take seconds); `Drop` covers direct `run_with` callers and unwinding. Two ways a pad can still buzz: the host dies mid-rumble (until the control channel notices, a second or two), and a game that leaves the motors on without sending a stop (until focus is lost or the stream ends). Gamepads off (`--no-gamepad`): there is no `Poller`, so nothing can start.
- Gating decision: rumble is output to the user's own pad, but the host rumbles only pads it was told about by an arrival, and the arrival is sent only with `send_input`. So it is made true by construction: `Poller::send_input` (copied from the Player each turn) must be on, else every rumble message is ignored. Without `--send-input` the pad is read and counted but never rumbles.
- Capability: the arrival claims rumble (SPEC capability bit 0x02, next to analog triggers 0x01) only when `Config::rumble` is on (default true; `play --no-rumble`); with it off the packet is byte-identical to before (test). Whether Apollo sends rumble at all without the claim was not tried; SPEC says it sends it regardless once a controller exists.
- Tests: arrival bytes with the bit on and off (one byte differs); the rule list above one by one; a failed set; the rumble parse including 0xFFFF and a payload longer than 10 bytes; a test that reads every `.rs` file in the crate and asserts only `src/win/pads.rs` names the vibration function (so the pure code, tests included, cannot call it; no test calls any XInput function).
- Guide button: XInput's documented `XInputGetState` does not report it, and the only way is an undocumented export, which is NOT used. The Guide bit stays unsent (it is masked in `pads.rs`); it is sent only for Sony pads, see "Raw pads".
- Unverified (for the owner, by hand with a pad: `solclient play <host> Desktop --send-input` on a host game that rumbles, or any app that vibrates): rumble starts; it stops when you Alt+Tab away and does NOT come back when you return (until the host's next rumble message); it stops when the stream ends (Esc, `--seconds`, closing the window, killing the host); it stops when the pad is unplugged and does not start again when replugged until the host asks. Also unverified: that the left/right motor mapping feels right, that a pad killed with the process (`taskkill`, a panic inside the window procedure which aborts) stops buzzing (Windows may keep the last vibration for a dead process), what the host does when it sees the claim, pads on the owner's Xbox-wireless adapters and third-party XInput wrappers.

## Raw pads (Sony DualSense, DualSense Edge, DualShock 4 through Windows.Gaming.Input; unit-tested only)

- NOT CHECKED AGAINST HARDWARE. No Sony pad was connected when this was written. Where each part of the mapping (`src/rawpads.rs`) comes from:
  - Matches SDL's zlib gamecontrollerdb, Windows entries for 054C:05C4, 09CC, 0CE6, 0DF2 (https://raw.githubusercontent.com/mdqinc/SDL_GameControllerDB/master/gamecontrollerdb.txt): button indexes 0-5 and 8-14 (Square, Cross, Circle, Triangle, L1, R1, Share/Create, Options, L3, R3, PS, touchpad click, Mute), the axis order (0 left X, 1 left Y, 2 right X, 3 L2, 4 R2, 5 right Y), hat 0 as the D-pad, DualSense = DualShock 4 plus Mute. Inference, stated honestly: the db's entries tagged for SDL's Windows.Gaming.Input backend carry the same numbers as its plain Windows entries, and that backend passes the indices through; the db does not say which backend produced the plain entries. (Only these facts were used; no SDL or Moonlight source was read.)
  - Documented by Microsoft (https://learn.microsoft.com/en-us/uwp/api/windows.gaming.input.gamecontrollerswitchposition, https://learn.microsoft.com/en-us/windows/uwp/gaming/raw-game-controller): the hat positions 0 (centre) to 8, axes in 0..1 with about 0.5 at the centre of a stick. Microsoft documents no Sony layout.
  - Our own code: the scaling (`(a*2-1)*32767`, triggers `a*255`, clamping, NaN and short arrays = released or centred), the state the Poller compares (see below), Guide = PS button, Back = Create/Share, Start = Options, TOUCHPAD, MISC = Mute.
  - Still unverified: the stick Y direction (we assume HID's 1 = down and negate it); Bluetooth (the db has no Windows Bluetooth entry, and Windows uses a different report in a pad's enhanced Bluetooth mode); L2/R2 as digital buttons 6 and 7 (ignored anyway: the triggers come from the axes); the DualSense Edge on this API and its extra buttons; the button, axis and switch counts per device; whether PS, touchpad and Mute appear as buttons at all.
  - A pad that lists fewer than 6 axes, fewer than 13 buttons or no hat switch is NOT taken (`rawpads::layout_ok`: never guess a layout); Mute is read only when the pad lists 15 buttons.
  - Change detection: the pad's own reading timestamp changes on every report (a DualSense sends about 250 a second), which would send a state every turn, so a raw pad's `Raw` has packet 0 and the Poller keeps the last SENT `Raw` per slot and compares it with `==` (exact, no collision). XInput slots still use XInput's packet number.
- Which pad: `rawpads::kind_of(vendor, product)` is a table of Sony 0x054C: DualSense 0x0CE6, DualSense Edge 0x0DF2, DualShock 4 0x05C4 and 0x09CC. Nothing else is taken, so an Xbox pad (which `RawGameControllers()` also lists) is never reported twice and a wheel or flight stick is never a gamepad. Third-party pads: nothing happens; they work only if XInput shows them, else they are unseen. Add an id only with a mapping checked on the pad.
- Mapping (pure `rawpads::map(kind, buttons, axes, switches) -> pads::Raw`): buttons by index 0 Square=X, 1 Cross=A, 2 Circle=B, 3 Triangle=Y, 4 L1, 5 R1, 6 L2 and 7 R2 (digital, no bit: the triggers come from the axes), 8 Create/Share=Back, 9 Options=Start, 10 L3, 11 R3, 12 PS=Guide (the only place Guide is sent), 13 touchpad click=TOUCHPAD (0x100000, SPEC "Sony-style"), 14 Mute=MISC (DualSense only). Hat switch 0 = D-pad (diagonals set two bits). Axes 0 LX, 1 LY, 2 RX, 3 L2, 4 R2, 5 RY, each 0..1: sticks `(a*2-1)*32767` (0.5 = 0; Y negated so positive = up, as SPEC), triggers `a*255`. A short or empty array, or a NaN, reads as released or centred; values are clamped; nothing panics. Sticks are sent raw: an 8-bit stick at rest reads 128/255, about +64 of 32767: the host's dead zone deals with it.
- Not mapped (missing): gyro and accelerometer, touchpad coordinates, LED, adaptive triggers, battery, rumble (and the DualSense Edge's back buttons and function keys: their place in the list is unknown).
- Slots: `Poller` still has 4. A slot has a source (`Src::Xinput` or `Src::Raw {id, kind}`); XInput keeps index == slot, a raw pad takes the HIGHEST free slot (so XInput's low indexes stay free). On the 500 ms probe tick one empty slot is read through XInput first, then the raw list is looked at: new listed pads take free slots (arrival `kind` PLAYSTATION, capability analog triggers only: NO rumble claim, no touchpad claim, supported buttons = the table's), pads already in a slot are skipped, a fifth pad is ignored until a slot frees (with four slots full, a freed slot is probed up to 500 ms later). A raw pad that is not in the list any more (found at the next probe, at most 500 ms later: until then the last reading stays) or whose read fails goes the XInput way: one state whose mask lacks it, slot freed. A rumble message for a raw pad's slot is ignored (`Poller::rumble`), so no motor call ever names a raw pad. Reads follow the same rules as XInput: only while the window is in front, one neutral state on losing it, the current one on return, sent only with `send_input`, else counted. Limit: with DS4Windows, DSX or a similar wrapper (no HidHide) a Sony pad shows twice, as a virtual Xbox pad through XInput and as the real one: hide the real one or use `--no-gamepad`. Limit: an XInput pad whose index is already taken by a raw pad is not seen until that slot frees (only with 4 pads, or a pad on index 3).
- Glue `win/rawpads.rs` (`Live`, not unit-tested): `RawGameController::RawGameControllers()` on each probe (a rebuilt list; empty at first in a process, the system fills it asynchronously, so the next probe finds the pads), the id is a hash of `NonRoamableId`, `GetCurrentReading` into per-pad arrays allocated once; no event handlers. `--no-gamepad` / `Config::gamepads` false: no `Poller`, so no WinRT call at all. Thread: the play thread has COM in the multithreaded apartment from Media Foundation's start, and WinRT works from there; on a thread with no COM set up (the listing test) the windows crate is believed to join the MTA itself (the test ran, the only evidence).
- Cost (listing test, no pad attached, release): XInput probe of an empty slot mean 21 to 23 us, p95 22 to 30 us, max up to 60 us (as before; one per 500 ms). The WinRT probe (`raw_list`) with an EMPTY list: mean 0.3 us, p95 0.2 us, max 15 us. NOT measured: the probe with a pad attached (it builds one entry per pad, a few WinRT property calls) and the per-turn `GetCurrentReading` of a pad, because none was connected; the rule is p95 of what runs on the play thread per turn above 100 us means moving it to a thread (proposed, not built: a reader thread that publishes the latest reading under a mutex, as the Poller only needs the newest one). Re-run `pads_listing` with a pad connected and write the figures here; it also prints one reading at rest per listed controller, to read the index order directly.
- Tests (all pure): the id table (known taken; Xbox, other Sony ids, a wheel, swapped and zero ids refused), every button bit of both kinds, the hat (all nine positions, out of range, with buttons), stick and trigger scaling at min, mid and max with Y up, short, empty, NaN and out-of-range input; slot sharing (XInput pad in slot 0 plus a raw one in slot 3, arrival bytes, no rumble claim, Guide only for the raw pad), a pad listed late, a raw pad changing, going (unlisted, and read failing), four pads with a fifth ignored until a slot frees, the foreground rule and the send gate, no rumble message reaches a raw slot.
- By hand with a real pad (owner): `solclient play <host> Desktop --send-input` on a host with a gamepad tester open. (1) Each button lights the right control: Cross/Circle/Square/Triangle = A/B/X/Y, L1/R1, L3/R3, Create=Back/Select, Options=Start, d-pad four ways and the diagonals, touchpad click, Mute (DualSense). (2) PS button = Guide/Home on the host. (3) Both sticks reach full range in all four directions and Y up is up; both triggers go 0 to full. (4) Unplug the pad: the host's pad disappears within about a second; replug: it comes back. (5) With an Xbox pad connected as well (and with a DS4Windows-style wrapper running: expect the pad twice, see above): it shows once (not twice), and the two do not swap slots when one is replugged. (6) Alt+Tab away: all released; back: current state. (7) Bluetooth versus USB: the button and axis order may differ, which is unknown: try both; if a button is wrong, the table in `rawpads.rs` is the one place to fix. (8) DualSense Edge and the second DualShock 4 id (0x09CC) were never seen at all.

## Stats overlay (phase F, step 3)

- Off by default. Ctrl+Alt+S toggles it in the `play` window (same mechanism as Ctrl+Alt+G in `mousecap`: left Alt only, never forwarded, modifier ups sent); `play --stats` starts with it on.
- Lines (refreshed every 0.5 s, mean and p95 over the last second): stream size and codec; fps presented; decode (decoder input to picture); present (picture out of the decoder to Present returned); packet to present (first datagram of the frame to Present RETURNED, not to it being displayed, the same clock as the bench stages); lost/dropped and FEC recovered (running totals from the receive thread: `Video::stats`, new: the receive thread takes a small lock only when a frame is dropped or a packet recovered, not per frame); host processing time (frame header, mean, frames that report 0 are left out; "-" when none do).
- Drawing: Direct2D (`CreateDxgiSurfaceRenderTarget` on the swap chain's back buffer) and DirectWrite (Consolas 15), a few lines at the top-left on a 60 % black box, drawn after the picture and before Present. The decode device already has D3D11_CREATE_DEVICE_BGRA_SUPPORT, so nothing about the device changed. The D2D/DWrite objects are made on the first show and dropped when it is turned off; the text layout is rebuilt only when the text changes; the render target is released before `ResizeBuffers` and made again when the back buffer object changes. A failure turns the overlay off with a message, never the stream.
- Off: no D2D objects and no extra work per frame except one `Option` check in `draw`, one atomic load per loop turn and the receive thread's compare of two counters per loop; the rolling windows are only fed while it is on. The logic (rolling windows, text) is `src/overlay.rs`, unit-tested.
- Cost, measured live with `demo_secondary` (1080p200 on the secondary monitor, 15 s each, overlay off then on): fps presented 188.7 off, 188.3 on (2830 and 2825 frames, 0 lost either way; both below the 198.6 of the 2-minute run because 15 s includes the start-up); picture to Present returned (includes the overlay draw) mean 111 us / p95 145 us off, 278 us / 378 us on, so about 0.17 ms per frame for the overlay; the barcode was still readable in all frames, audio and tearing asserts passed. One run each: the fps difference is within noise.
- The overlay's render target is fixed at 96 dpi (not scaled on a monitor above 100 %). When it is turned off the last presented frame keeps the overlay until a new picture arrives. The cost figures above were taken with the barcode probe on (`demo_secondary`), so they include its read-back around the same Present. The stamps of a decoded picture are now set whether or not the probe is on (before, plain `play --stats` measured "present" from the loop turn start); the choice is the pure helper `picture_stamps` in `play.rs`, unit-tested (a picture's stamp, not the turn start; a frame without a picture lends nothing).
- Turned on from outside, proved drawn: `win::overlay::frames_drawn()` (an atomic counted after each finished D2D draw) in `slot_start_stop`: unchanged over 0.3 s with the overlay off, 30 draws within 1.33 s of `Handle::set_stats(true)`, unchanged over 0.5 s after `set_stats(false)`. That counts draws, not that the pixels are legible or visible.
- Unverified: nobody looked at it, the text and box were not judged by eye; the first second after turning it on reads fps low (the window is not full yet); DPI scaling of the box on a non-100 % monitor.

## Mouse capture (phase F, step 2)

- Ctrl+Alt+G in the `play` window toggles it (our own choice; not forwarded to the host: the Ctrl and Alt already sent get their key ups at once, so no modifier sticks). `play --capture-mouse` starts captured when the window first gets focus (the window never takes focus for it).
- Captured: `ClipCursor` to the client rectangle (re-applied on WM_SIZE/WM_MOVE), cursor hidden (`ShowCursor`, strictly paired), motion from Raw Input (WM_INPUT, mouse, relative deltas) sent as relative mouse-move packets (SPEC input 3; a delta beyond i16 is split). Normal WM_MOUSEMOVE position packets are not made while captured. Buttons and wheel are unchanged (a press over the black bars is allowed while captured: the whole window is the pointer area). Absolute-mode raw devices (remote desktop, tablets) are ignored, not converted: their numbers are positions, not motion.
- Released by the toggle, WM_KILLFOCUS, WM_ACTIVATE inactive, WM_ACTIVATEAPP false, minimise, WM_CLOSE/WM_DESTROY and `Window` drop (also while unwinding). Release clears the clip and shows the cursor again. A focus return never re-captures; only the toggle does.
- The send gate is unchanged: without `--send-input` the deltas are only counted.
- Raw Input is registered only while captured (and removed on release); if the registration fails the capture is released at once with a message. Consecutive relative moves are summed into one packet while they fit i16 (an 8 kHz mouse would otherwise be 8000 reliable packets/s).
- `play` drops its window right after the stream ends or fails (Esc, timeout, stream error), before the blocking session quit, so the cursor comes back first.
- The toggle uses the physically held Ctrl (either) and the LEFT Alt only: AltGr (fake left Ctrl + right Alt) does not toggle. With Ctrl+Alt still held, G again toggles back.
- No re-clip on WM_ACTIVATE active: focus or activation loss always releases, so a captured window cannot be re-activated while still captured (skipped).
- Unverified: secure desktop / UAC / Win+L messages, a panic inside the window procedure (cannot unwind through it, so no release), AltGr on real keyboard layouts.
- Logic is the pure state machine `src/mousecap.rs` (unit tests); `win/capture.rs` feeds it and `win/present.rs` carries out its actions (thin).
- Not run live: needs real key presses in the window. Unverified: the Win32 side (clip, hide, WM_INPUT, release on focus change) is only reasoned about; a real run should check the cursor comes back after Alt+Tab and after closing.

## Mouse options and in-stream shortcuts (unit-tested only)

- `play --reverse-scroll` flips the sign of the vertical wheel only, the horizontal one is left (`input::wheel`, i16::MIN saturates); `--swap-mouse-buttons` exchanges left and right (`input::swap_buttons`, applied where a button message becomes a button, so the held-button bookkeeping and the release at focus loss use the swapped button). Both are `slot::Config` fields, off by default, and change nothing else.
- `play --mouse absolute` (`Config::absolute_mouse`, default relative = as before): the "remote desktop" mouse. `MouseCap` never captures (Ctrl+Alt+G, `--capture-mouse` and `set_mouse_capture(true)` do nothing; no clip, no hidden cursor), every WM_MOUSEMOVE goes out as the existing absolute-position packet (SPEC input 3, reference size = picture size minus one) over the letterboxed picture, and a position outside the picture is clamped to its edge (relative mode ignores the bars, as before). A button press in the bars is still ignored, as in relative mode. The clamp is the integer form of what `touch.rs` does with its rectangle (same letterbox rectangle, clamped to the edge); the touch code itself works on normalised floats, so it was not called.
- Ctrl+Alt+Shift+letter (`shortcuts.rs`, pure; `win/capture.rs` carries them out): Q leaves the stream like the close button (the mouse capture is released first: cursor unclipped and shown, hook removed; then the close flag), S stats overlay (same flag as Ctrl+Alt+S, which stays), X borderless fullscreen (Alt+Enter's toggle), Z mouse capture on or off, M relative or absolute mouse (to relative captures at once, to absolute lets go), D minimise. All three modifiers must be physically down (left Alt, as the capture toggle). The letter's down, repeats and up never reach the host; the modifiers that were forwarded get their key ups first (`release_all`, the path Ctrl+Alt+G uses). They work without `--send-input`; Z and M then only move the cursor. Ctrl+Alt+G is unchanged. A letter still held when focus is lost is forgotten. Before a shortcut runs, the real key state (`GetKeyState`: left Alt, Ctrl, Shift) must agree with our own modifier bits; if not, nothing runs and nothing is sent, and the stale bits are cleared. With an IME on, a shortcut may not fire (the IME can take the keys). The modifiers are pressed on the host as they come and released there (key ups) around a shortcut.
- Not run: nothing was typed or clicked. Unverified live: that Windows delivers Ctrl+Alt+Shift+letter to the window (a layout or an input method may take some of these), minimise while captured (WM_SIZE minimised already releases the capture), and the feel of the clamped pointer at the window edge (no SetCapture drag outside a button press).

## Input capture (window to packets)
- `win/capture.rs` turns window messages into slice 8 packets; the window procedure feeds it, `Window::take_input`
  hands them out, `Player::forward_input` is the sink. Captured: key down/up (system keys too; shift, ctrl and alt
  are split left/right from the scan code and the extended bit, modifiers byte from our own key state), absolute mouse
  position, left/middle/right/X1/X2 buttons, vertical and horizontal wheel (the wheel delta as is, 120 per notch).
  Position: client pixel mapped into the letterboxed picture, reference size = stream size minus one. Moves in the
  black bars are ignored (not clamped); a button press there is ignored, its release is always sent; the wheel is not
  position checked. Only the newest move of one pump is kept.
- Kept by the client, never forwarded: Esc (closes the player, only without `--send-input`), Alt+Enter (fullscreen), Alt+F4 (closes the window,
  Windows does it). A key already down makes no second down: the host repeats held keys itself (SPEC input 4). Focus
  loss (WM_KILLFOCUS) and the end of `play` send an up for every key and button still down.
- LIVE SENDING IS OFF BY DEFAULT AND HAS NEVER BEEN TURNED ON. `play` only counts the packets (the stats line says
  how many and "sending off"); `play --send-input` sends them through `Control::send_input`. Nothing here was run
  against a host, so how the host reacts to these packets from our window is unverified. Tests build the packets
  from posted messages and compare with the encoders; the window test posts to its own window only.
- The window takes mouse capture (SetCapture) while a button is down, so a release outside the window still reaches
  the host; moves outside the picture stay ignored. WM_SYSCOMMAND/SC_KEYMENU is swallowed (Alt or F10 would freeze
  the pump), which also removes Alt+Space.
- Known gaps: with both Shift keys held Windows sends no key-up for the first one released, so that Shift stays down
  on the host until focus is lost. A send error in `run_with` skips the final release (the host releases everything
  at session end).
- Missing: relative mouse and cursor capture, clip and hide (so no mouse-look in games); key repeat policy beyond
  "none"; touch and pen on a host without the pen/touch flag (see "Touch and pen"; text input: see "Text input");
  gamepads in the window (the packets exist, nothing reads a pad); keyboard layouts (VK codes go out as typed, flag
  0, the host maps them as a US layout); numpad Enter is sent as Enter (the extended bit is not forwarded); Win key
  and shortcuts the OS keeps (Win, Alt+Tab, Ctrl+Alt+Del, Alt+Space system menu) never reach us or act here too.

## Text input (IME, VK_PACKET; unit-tested only, never run against a host, never typed)
- Rule: a character goes out as a UTF-8 text packet (`input::text`, one code point per packet, so no UTF-8 sequence is ever
  split and no payload limit applies) ONLY when it did not come from a key we forwarded. Every physical key already goes as a key
  down/up and the host makes the character; sending the WM_CHAR too would type it twice. So plain WM_CHAR, dead keys (the keys
  go, the host composes) and Alt+numpad (the keys go, the host composes) make no text packet.
- Two sources, nothing else: (1) the IME result string: the window procedure takes it from WM_IME_COMPOSITION with
  GCS_RESULTSTR (`ImmGetCompositionStringW`) into `Capture::ime_result`, then still calls DefWindowProc (the IME's own
  composition window needs it); DefWindowProc turns the result into WM_IME_CHAR, which the procedure swallows, so no WM_CHAR
  is made from an IME result, and `Capture` ignores a WM_CHAR anyway unless (2) holds. One path, so double delivery cannot happen.
  (2) VK_PACKET (touch keyboard, emoji panel Win+.): the key down is not forwarded and sets a flag; the WM_CHAR right after it is
  the unit. Two such pairs make a surrogate pair; `text::Utf16` joins them, and a lone, reversed or split surrogate is dropped.
- Keys the IME consumes arrive as VK_PROCESSKEY (0xE5) and are not forwarded (`Capture::key` drops 0xE5 and 0xE7 downs). An UP that
  arrives as 0xE5 is mapped back from its scan code (`MapVirtualKeyW`, `Capture::scan_vk`) and goes through the normal "was its
  down forwarded" check, so a Shift tapped with the IME on does not stick; an up whose down was never sent makes nothing.
  Control characters (NUL, backspace, ESC, DEL, C1) are filtered out of text; Tab, CR and LF stay. A plain key down also clears a half surrogate waiting from VK_PACKET.
- Composition window: the system default (the IME draws at the window's caret, which we never set: it may appear in the
  window's corner, not where the host's caret is). The preview string is not sent; only the committed result.
- Gate: text packets are made in `Capture` like keys, so `Player::forward_input` counts them and `deliver` sends them only with
  `send_input`. A long IME result is one packet per character, no cap.
- Guaranteed (by construction, unit-tested): no character is sent both as a key and as text. Where text can be LOST (not doubled):
  an IME or text service that commits by WM_CHAR after a VK_PROCESSKEY down instead of WM_IME_COMPOSITION (possibly Korean space and
  punctuation: unverified); a VK_PACKET with Alt held (WM_SYSKEYDOWN and WM_SYSCHAR, not handled); a hook key (`--system-keys`)
  landing between a VK_PACKET down and its WM_CHAR.
- The `--system-keys` hook sees every key and swallows only Win, Alt+Tab, Alt+Esc and Ctrl+Esc (it never touches text, which
  comes by window messages). With the hook on and the mouse captured, Win is swallowed, so Win+. (emoji panel) and Win+Space go
  to the host, not to the local IME. Nothing turns the local IME off during capture: with it on, WASD becomes composition. IME on/off
  keys are forwarded as keys and may switch the host's IME too (unverified).
- Ordering limit: text and keys travel separately (own channel, separate host path), so Enter pressed right after an IME commit can
  land before the text. The reference client waits and sleeps 50 ms before text; we do not. No fix now.
- Believed, not checked: the emoji panel and touch keyboards send VK_PACKET. The window glue (WM_IME_COMPOSITION, `ime_result`) is not
  unit-tested; the rule is (tests/win_input.rs, src/text.rs).
- By-hand checklist for the owner (`play --send-input`, a text editor focused on the host): with a Japanese or Chinese IME the
  composed text appears once; the emoji panel (Win+.) inserts an emoji once; plain typing still appears once; a dead key
  (´ then e) gives é once; Alt+numpad (Alt+0233) gives one é; Korean words with spaces and punctuation arrive whole; Enter right
  after a commit lands after the text; tap Shift with the Japanese IME on, then type (no stuck Shift); CJK punctuation with the IME on.

## Window slice (resize, DPI, fullscreen, HEVC)
- The window is resizable. The swap chain follows the client area (`ResizeBuffers` when `draw` sees a new WM_SIZE
  size; the video processor is rebuilt for it) and the picture is letterboxed with the stream's aspect ratio, black
  bars, no stretch (`present::letterbox`). Process is per-monitor v2 DPI aware, set in code in `Window::new` (no
  manifest). The window opens with the client area at the stream size in physical pixels, scaled down to fit the
  work area, centred (`initial_client`). WM_DPICHANGED applies Windows' suggested rectangle. Alt+Enter toggles
  borderless fullscreen on the monitor the window is on and restores the remembered windowed placement; no exclusive
  fullscreen, no mode change.
- HEVC: `Decoder::new(Codec, ..)` takes the codec. H.264 is the built-in MFT; HEVC is the "HEVC Video Extensions"
  store package's MFT, which `CoCreateInstance` by class id does not find for a desktop program ("class not
  registered"), so it is found with `MFTEnumEx` (sync MFTs, filtered by input type). `StreamConfig::hevc` says the
  client can decode it; the handshake asks for HEVC (bitStreamFormat 1 and the legacy flag) only when the DESCRIBE
  offers it (`rtsp::choose_codec`), else H.264; `Negotiated::codec` says which. `play --codec h264|hevc|auto`
  (default auto): h264 never asks; auto asks when this PC has an HEVC decoder and the host offers it, else H.264 with a
  message; hevc fails with an error when this PC cannot decode HEVC or the host does not offer it. If the host does not offer HEVC the player swaps in an H.264 decoder on the same device. Key frames:
  the depacketizer trusts the frame header's type byte (2), which is the same for both codecs.
- Verified on this PC (a discrete NVIDIA GPU plus an integrated GPU, 1080p monitor at 100%): live test, H.264 play with a scripted resize
  (800x600 client: letterbox bars above and below), Alt+Enter to fullscreen (1920x1080 frame) and back (800x600 again);
  frames looked sharp, right colours, right aspect ratio. HEVC (Lab Apollo offers it): decoded on the D3D11 device
  (MFT is D3D11 aware and accepted the device manager, so DXVA), 0.60 ms average decode per frame vs 0.35 ms for H.264
  (debug build, 720p), 45 frames presented in 3 s (a still desktop gives few frames; H.264 gave about the same rate).
- Not verified: a real DPI change (monitor with another scale, dragging between monitors), real key presses (the test
  posts the same WM_SYSKEYDOWN to our own window), dragging the border by hand (the test calls `SetWindowPos`, which
  makes the same WM_SIZE), fullscreen on a monitor that is not 16:9 (bars on the sides are the same code path as the
  resized test), minimising, HEVC on a PC where the HEVC extension is missing (the fallback path is exercised only
  through the error message), an HEVC key frame arriving after loss. Fullscreen does not hide the cursor.
- The live test deletes its frames (they show the desktop) unless `SOLCLIENT_KEEP_SHOTS` is set.

## Loss and reordering
- The host allows at most 4 FEC blocks per frame (confirmed in its source): a frame that would need more is sent with NO
  parity (percentage 0, 4 blocks), at 20% that is a frame over about 1.19 MB (4 x 212 x 1408 bytes). Consequence: very
  large key frames at high bitrate are unprotected, one lost packet loses the frame and costs an IDR request. Our
  depacketizer handles such a frame (blocks of more than 255 data packets, no parity): `tests/video_replay.rs`.
- Tests: `tests/loss.rs` (plain `cargo test`) pushes frames of 1, 10, 60 and 200 data packets (20% parity) and 3 s of
  audio through `Impair` (seeded drop / hold-back, in `tests/common`) into the depacketizer and the audio queue. The
  live test is `cargo test --test lab loss_through_relay -- --ignored --nocapture`: video and audio go through a
  loopback `Relay` (UDP, host to client damaged, `stream::open_with` swaps the two addresses; control stays direct),
  1280x720 at 5 Mbps, 5 s per row, one host start. Measured on this PC (Apollo 0.4.6, debug build, still desktop):

  | host to client      | frames | dropped | FEC rebuilt | IDR requests | frames in last second | datagrams (forwarded / dropped / held back) |
  |---------------------|-------:|--------:|------------:|-------------:|----------------------:|---------------------------------------------|
  | 0%                  | 69     | 0       | 0           | 0            | 16                    | 311 / 0 / 0                                 |
  | 1% loss             | 69     | 0       | 1           | 0            | 15                    | 308 / 2 / 0                                 |
  | 5% loss             | 69     | 0       | 13          | 0            | 17                    | 292 / 21 / 0                                |
  | 10% loss            | 67     | 2       | 17          | 1            | 15                    | 293 / 34 / 0                                |
  | 10% held back by 3  | 69     | 0       | 17          | 0            | 16                    | 314 / 0 / 35                                |
  | 20 ms delay         | 68     | 0       | 0           | 0            | 14                    | 309 / 0 / 0                                 |

  Audio live: NOT MEASURED. The host sends no audio while nothing plays and the tone is not allowed here, so audio
  was tested offline only (3 s, 600 packets, 4+2 blocks: no loss at 1%, 5% and 10% with the seeds used, nothing lost
  when reordering alone). Every row ended with the stream still delivering. A still desktop sends about
  15 small frames a second (4.6 datagrams per frame), so large FEC blocks are exercised live only by IDR frames; the
  60 and 200 packet frames are offline only.
- Fixed: reordering was loss. A frame was delivered the moment it completed, so a frame whose last packets were
  overtaken by the next small frame was dropped and cost an IDR request (offline, 1 to 3 packet frames, 30% of packets
  held back by 3: 92 of 200 frames dropped, 15 IDR requests; now 0 and 0). Now a finished frame waits up to 10 ms
  (`REORDER_WAIT`) for an older incomplete one. The depacketizer keeps no clock: `holding()` says a frame waits, the
  receive thread times it (the clock restarts whenever something was handed out) and calls `flush()` when 10 ms are
  up; its socket read timeout is cut to the time left. Cost: a real loss is declared 10 ms late, so the IDR request goes
  out that much later. The pending-frame limit now evicts the oldest unfinished frame by index, not the oldest to arrive.
- Fixed: audio gave up a block as soon as the next block's first packet came, so a data packet overtaken by it was a
  gap (offline, 30% held back by 5: 32 lost of 600). Now a hole is given up 10 ms after it was first seen (SPEC audio
  6.5), by `AudioQueue::flush()` on the same `holding()` / timer scheme, which also releases everything held, so
  nothing sits stale in silence. Packets in order with no hole still come out at once.
- A lost frame costs an IDR frame and the stream goes on (frames that arrive before it are discarded, counted as
  dropped); seen live at 10%: 1 request, 2 frames dropped, delivering again within the second.
- Still weak, not built:
  - No reference-frame invalidation and no early loss prediction (SPEC video 8.5, 8.8): every unrecoverable frame
    costs an IDR frame, which is many packets and likely to be hit by loss again at 10% and more (offline at 10%:
    12 of 80 frames dropped, 4 IDR requests).
  - A lost IDR frame was re-asked only after 60 discarded frames (about a second at 60 fps): in the Mac head-to-head's
    "bad Wi-Fi" cell that cost 3-7 one-second stalls per 40 s and ~4 fps against Moonlight. Now re-asked by time:
    every 100 ms (`REASK_EVERY`; a new loss during the wait asks again too, as far apart), every second after 8
    unanswered re-asks (`REASK_FAST` is the count, `REASK_SLOW`). 100 ms follows what the lab host logged for the other
    client on the same link (re-asks 60-120 ms apart, 103 IDR requests per 40 s against our 63 at 250 ms).
    Still weak: the gap ignores the round trip; on a 200 ms link a big IDR frame may still be on its way when the
    next request goes out (the host then encodes a second one).
  - Both waits are 10 ms, one constant; nothing is tuned for a real network's jitter. Whole-frame reordering of
    more than 10 ms is loss.
  - The audio queue still starts at the next whole block, so a held-back first packet skips block 0 (SPEC audio 6.2).
  - Only one reorder shape was tried live (10% held back by 3 packets); duplicates and loss above 10% were not. That
    row exercises little cross-frame reordering: the relay lets held packets out after 50 ms of quiet, and a still
    desktop is quiet most of the time, so most held packets came out late as a block (they still count as FEC rebuilds
    or late duplicates). The offline tests are the real reordering proof.
  - The UDP receive buffer is the OS default (see Slice 5); loopback never overflows it.
- Skipped pictures under the head-to-head's "average" path (60 ms, jitter 0..15 ms, 1% loss; 102 per 1000 for us, 72 for
  Moonlight) are NOT lost frames. Evidence: (1) that path was run with queueing jitter (`fifo: true`), so nothing was
  reordered; (2) no session had a freeze over 100 ms, and any frame the depacketizer gives up costs an IDR round trip of
  about 150 ms there; (3) what 1% loss can do: a frame of K data and P parity packets is lost only when more than P of
  its K + P datagrams are, which is 0.01 frames per 1000 for the 3 + 2 datagram frames seen (10 x 0.01^3) and far less
  for 30 + 6 (nominal 20 Mbit/s) or an IDR frame; (4) offline, `tests/loss.rs`
  `every_recoverable_frame_comes_out_on_an_internet_like_path` (60 fps on a virtual clock, the receive thread's hold
  rule, the IDR answer a round trip late): 0 unrecoverable, 0 given up, 0 IDR requests in 6000 frames on that path, with
  queueing jitter and with reordering jitter, small and 30-packet frames; at jitter 0..30 ms with reordering 1 frame of
  6000 is given up though all its packets came (its last one more than 10 ms after the next frame), which costs 12 more.
  That one give-up is the only client defect shown offline; not changed: it is outside the measured path, and a longer
  `REORDER_WAIT` delays every real IDR request by as much (owner's call).
  What they are instead is NOT PROVEN. They are single pictures that were never seen in the window, so either decoded
  and replaced by a newer one in the same player turn (`win/play.rs`, `newest`), or shown for less than the meter can
  see. Hypothesis, partly backed: the lab relay bunches frames. Its scheduler lets datagrams out when it wakes, on a
  datagram entering it or when its `recv_timeout` ends, and that wait rounds up to the 15.6 ms Windows timer tick
  (measured here: every `recv_timeout` of 0.05 to 7 ms took 15.5 ms, `thread::sleep(3 ms)` 3.3 ms). Model
  (`a_relay_that_wakes_late_bunches_frames_but_loses_none`, 6000 frames, queueing jitter; frames out together with the
  next / less than 5 ms before it, per 1000; mean added delay, the rig measured 73.0 ms "average" and 48.2 ms "good"):

  | datagrams leave the relay     | average, 4.7 datagrams a frame | average, 6.5 | good, 4.7 | mean added, average / good |
  |-------------------------------|-------------------------------:|-------------:|----------:|---------------------------:|
  | on time                       | 0 / 3.5                        | 0 / 0.2      | 0 / 0     | 70.5 / 43.5 ms             |
  | on the timer tick             | 79.8 / 79.8                    | 48.7 / 48.7  | 11.7      | 78.3 / 51.4 ms             |
  | on the tick or the next frame | 40.8 / 88.3                    | 9.0 / 38.5   | 0 / 0     | 76.8 / 48.6 ms             |
  | on the next host frame        | 100.8 / 100.8                  | 26.5 / 26.5  | 0 / 0     | 80.5 / 50.0 ms             |

  The third row is the relay's own rule and its added delay fits "good" (48.6 against 48.2) but not "average" (76.8
  against 73.0: the relay woke more often than the model there), so the rig explains a part of the 102, at most about
  40 to 90, and not the 7 per 1000 of "good". The rest is open: our own turn rule (a picture owed to a busy swap chain
  is replaced by a newer one), the meter, or the host. On a path with exact timing the model gives 0 to 3.5.
  The gap to Moonlight: the host sent it more video datagrams in EVERY profile (9.0k to 9.4k against 6.4k to 6.9k, also
  at 0.1% loss), so that is not a reaction to loss feedback (the host has none, SPEC video 10). Bigger frames bunch
  less in the model (second column), but whether Moonlight got bigger frames, more frames or more IDR frames is not
  known. The lab host captures the display both client windows are on, so each client's own window is in the picture.
  Its control flow carried twice our datagrams from the client under delay (about 500 against 255), not on loopback:
  not explained. `Video::next` waits with `recv_timeout` too, so an idle player turn is 15.6 ms, not 5 (a frame still
  wakes it at once). Nothing in the player was changed: showing every picture of a burst costs latency (we are 4.3 ms
  ahead in that row), an owner decision.
- Review leftovers, not fixed: an audio flush gives up every held hole at once, so a second hole that just opened
  gets less than its 10 ms; on Windows the socket timeout moves in timer steps, so the real wait is 10 to 26 ms;
  the hold-clock helpers have no unit test of their own (the loss tests copy the rule).

## Slices 8-9 (input and controllers, encoding only)
- NOTHING WAS SENT: live input has not been sent to any host. The only test host is this PC, so live mouse and
  keyboard input would move the real pointer and press real keys, and controllers would need a virtual gamepad
  driver on the host, which we do not install. All of it is pure functions with golden tests (`input.rs`,
  `gamepad.rs`); `Control::send_input` exists; only `play --send-input` calls it (see "Input capture"). It sends everything reliably.
- No Win32 mouse/keyboard capture and no controller reading (SDL or other) yet.
- Control 1.9 rumble, HDR and termination stay in `control.rs`; trigger rumble, motion enable, LED and adaptive
  triggers are decoded by `gamepad::decode_feedback` from `HostMessage::Other` (kept out of control.rs on purpose).
  Adaptive trigger effect blocks stay raw: SPEC calls them opaque and "unverified beyond size".
- SPEC gaps and choices:
  - Text: SPEC says "one packet carries one code point" yet also mentions a "32-byte constant" maximum per packet
    and gives no other limit. We send one packet per code point (never above 4 bytes). The 50 ms drain before text
    is the sender's job, not encoded.
  - Key code: "the Moonlight convention puts 0x80 in the high byte (so the 16-bit value is 0x80xx)" is a convention
    the host masks off; we send it. Key flag 0x01 is exposed as `KEY_RAW`, unexercised.
  - Absolute mouse: reference size minus one (proven) versus plain size is left to the caller; the encoder passes
    what it is given and does not reject zero (the host does).
  - Channels: SPEC says the host ignores the channel; we follow the reference lanes (key 2, mouse 3, text 6,
    controller 0x10+n, motion 0x20+n). Touch and pen are not encoded, so they have no lane.
  - Motion: SDL's axis convention; the host copies the floats straight into its DS4 pad (flat at rest: 0, +g, 0).
  - Controller touch: Apollo handles only down/move/up/cancel/cancel-all, only on a DS4 pad; hover, button-only and
    hover-leave are dropped by the host (still encodable). Touchpad index (offset 11) is sent but Apollo ignores it.
  - Arrival type 0x04 (Steam) and caps 0x100 are newer-client values Apollo does not know (type 4 gets its default
    pad choice). Motion and controller touch are gated by host feature-flag bit 0x02; nothing here reads it yet.
  - Markers A-D of the state packet (0x001A, 0x0014, 0x009C, 0x0055) are unchecked by the host; sent as SPEC says.
  - Bit 31 set in the buttons word means a sign-extended 16-bit value: only the low 16 bits are sent, as the
    reference client does (review fix: it used to clear bit 31 alone, which sent every high button pressed).
    Arrival's supported-buttons word is sent unchanged.
  - Controller numbers above 15 panic (the host rejects them anyway).
  - Rumble payload sizes: SPEC lists exact lengths; decoders accept longer payloads and reject shorter ones.

## Slice 7b (Opus decode, WASAPI output, audio in `play`)
- `win/opus.rs`: the Media Foundation Opus decoder MFT (needs the OpusHead as MF_MT_USER_DATA, which `ogg::opus_head` builds)
  decodes the committed fixture to the 440 Hz tone (99.8% of the power at 440 Hz). It returns 16-bit PCM; the first
  packet gives 120 frames, not 240 (the 120-sample pre-skip), every later one 240.
- `win/audio_out.rs`: WASAPI shared mode, 48 kHz stereo i16 in, 40 ms buffer, never blocks; a full buffer drops the
  newest samples. Verified only muted: the volume reads 0 / mute on before Start and before any write; the device
  consumed the frames. `muted` puts the app's session volume back on drop (Windows remembers it per app).
- Basic A/V sync = bounded audio latency (`audio::Pacer`, used by `AudioOut::write`): before each write the device's
  queue is read (`GetCurrentPadding`). Ceiling: over 100 ms (`HIGH_QUEUE_MS`) packets are dropped until the queue is
  back at 40 ms (`TARGET_QUEUE_MS`). From empty (stream start, or after a dry spell) 40 ms of silence is written
  first (primed), so real-time input sits at 40 to 45 ms instead of 0; each packet that found the queue empty is
  counted (`found_empty`, the first one too). The device buffer is 200 ms so the queue can reach the ceiling. The
  worst-case queued audio went from about 40 ms (old 40 ms buffer, which dropped the excess) to 100 ms. The measured
  queue is the device buffer only: it excludes the audio engine / device latency and the packets still waiting in the
  player's channel (up to 64), so 40 / 100 ms are NOT the A/V offset. `play` prints audio played / dropped late /
  found empty. Numbers: simulated device, input 1% fast for 60 s: max queue 101 ms, 108 of 12120 packets dropped
  (0.89%); real-time input from empty: settles at 40-45 ms, 1 found empty; a 500 ms burst after a stall: max 100 ms,
  back to 45 ms 100 ms later; real muted device, fixture fed at 2x real time for 2 s (about, one run): 382 of 800
  dropped, max queued about 100 ms.
- NOT done for A/V sync: no video-side pacing (video is shown as soon as decoded), no measurement of the real
  lip-sync offset (timestamps are unused, the fixed 40 ms target is a guess), no concealment for dropped or lost
  packets (a gap is 5 ms of silence, the OS decoder has none), and never heard by a human. A drop is a cut in the
  sound, a click if it lands mid-tone.
- NEVER HEARD: audible playback and the live audio path through `play` (stream -> channel -> decode -> WASAPI) were not
  run; the owner has to listen once: `solclient play <host> <app>`, and `--mute` for silence. Packets are dropped,
  not queued, when the audio thread is 64 packets behind.
- Not handled: the default device changing or being unplugged (audio stops with a message, video goes on), exclusive
  mode, surround (stereo only), volume control, the host's startup backlog (see 7a; the pacer cuts it only once it
  sits in the device queue).
- Without a usable audio device `play` prints "no audio" and plays video only.

## Slice 6 (Windows window + hardware decode; `solclient play`)
- Proven on this PC (a discrete NVIDIA GPU plus an integrated GPU, D3D11 default adapter): the Microsoft H.264 decoder MFT decodes
  on the D3D11 device (DXVA, NV12 texture array slices, no system-memory copy). Live: 191 frames decoded, 185
  presented in 4 s, 0.39 ms average decode per frame (debug build). The window and screenshot were run from the
  test, not by hand from the command line (`solclient play` itself was not run by hand).
- There is no software fallback: with no hardware device or a decoder that is not D3D11 aware, `Decoder::new`
  returns an error. The replay test then prints "skipped" and passes, so a GPU-less CI is green without proving decode.
- Which adapter is used is whatever D3D11CreateDevice picks (the first); on a laptop with two GPUs this may be the weak one.
- The decoder pads the texture height to a multiple of 16 (180 -> 192); `Picture` reports the display aperture
  (320x180) and the video processor reads only that source rect.
- Not done: vsync or frame pacing (present is sync interval 0, newest picture only; windowed, DWM composes, so no tearing; no
  latency measurement); HDR and 10-bit; AV1; mouse, keyboard and controller input. The input colour space is fixed to
  BT.709 limited range, what our ANNOUNCE asks for; a host sending another matrix is not detected. Picture size
  changes mid-stream are not handled. Audio is a later slice (see above).
- A decode error ends `play` with that error; there is no reset-and-wait-for-the-next-IDR recovery.
- The window pump runs between stream steps on the same thread; a long stall of the window thread (dragging the
  title bar blocks it in Windows) stalls the stream loop too.
- SUPERSEDED (no tone is played any more, `SOLCLIENT_LAB_TONE` is refused): The live test now plays its 440 Hz tone and checks live audio only with `SOLCLIENT_LAB_TONE=1`; without it the
  audio checks are skipped with a printed note. Its play phase leaves `E:\solinear-build\tmp\lab-shot.bmp`.

## Slice 7a (audio receive, FEC, decrypt, Ogg Opus; no decode or playback)
- The live test plays a quiet 440 Hz tone on this PC's default audio device (about 12 s per run), because
  the host sends no audio while nothing plays. It does so only with `SOLCLIENT_LAB_TONE=1` (since slice 6). SUPERSEDED: no tone is played any more.
- Review notes for the playback slice: the consumer should check sequence numbers are continuous (a full
  channel drops packets with no marker); `Stream::finish` loses the video stats if the audio thread already
  ended; the audio socket starts after PLAY, which works on Apollo but SPEC says some hosts want the ping first.
- The host sends no audio datagram while nothing plays (a silent desktop gave zero in two 4 s sessions; SPEC audio
  6.10). So the live test plays its own quiet 440 Hz tone (PowerShell `Media.SoundPlayer`, started after the stream
  opens, so it goes to the host's virtual sound device) and checks nothing else. If the host did not move the default
  device to its virtual one the tone would be audible on the lab PC; it was not noticed, not measured.
- Not done on purpose, marked `shortcut:` in `audio.rs`: the host's startup backlog is not dropped (SPEC audio 6.1),
  and a hole is given up after 10 ms (SPEC audio 6.5; see "Loss and reordering"). Both matter once audio is played and the latency can be heard.
- `recovered` can count a packet that was rebuilt from parity and then also arrived late (only with datagrams
  reordered inside a block; loopback never does).
- A gap goes to the Ogg writer as a jump in the timeline, nothing is written and nothing is concealed; a player hears
  the audio after it too early by the gap. Concealment needs the Opus decoder (slice 7b).
- Ogg pre-skip is 120 samples, libopus's lookahead in restricted low-delay mode from public Opus knowledge; the
  host's encoder was not asked. ffmpeg decodes our files with no error and its Ogg demuxer verified every page CRC.
- Audio encryption is on by default (`StreamConfig::audio_encryption`) and was run live both ways. Encrypted
  video is still refused.
- The recorded fixture was re-recorded with audio encryption on, so `rtsp/` now holds `encryptionEnabled:5`
  and feature flags 167; pair and apps fixtures were re-recorded with it (the video fixture was later replaced by a synthetic one).

## Slice 5 (video + FEC)
- Twice, in the first session after a host start, no video datagram arrived at all though pings were sent; later
  the same happened once in the play phase (0 frames decoded) and once as "no video datagram for 10 seconds".
  Likely cause: in the host's debug log of one failing run both pings came "from" one port (65029). Apollo keeps the
  sender of the video and the audio ping in one shared slot, so when both first pings land together both flows go to
  one port; ours were always sent at the same instant. Now the audio ping goes out half a period after the video
  ping. Three such failures in about 75 live cycles, only one with a host log; the race is read from the Apollo
  source, not proven with a debugger. After the change 15 of 15 live cycles passed, which at that failure rate is a
  mitigation, not proof. In those 15 cycles the host crashed 3 times in pairing and the test's restart carried on.
- The UDP receive buffer is the OS default. On loopback nothing is lost. A real network at high bitrate will
  need a bigger buffer (needs `socket2` or a raw `setsockopt`).
- Loss handling is the minimum: a lost frame asks for an IDR (after a short reorder grace, see "Loss and
  reordering"). No early loss prediction and no reference-frame invalidation yet.
- FEC against the real host is proven live (ignored test, every run) for blocks of about 10 data packets, and
  only there. The video fixture is no longer a host recording: it is a synthetic test-pattern clip packetized by our
  own encoder (no screen content in files), so the committed tests prove encoder and decoder agree, not that the
  host's header bytes and parity match. Older commits on this branch (not pushed) still hold the old host
  recording, a blur of the lab PC's screen. Blocks near the 212-packet limit and multi-block frames are tested
  with our own encoder only. tests/lab.rs `SOLCLIENT_RECORD` no longer records video.
- Encrypted video is refused with a clear error. The lab host does not ask for it.
- ffprobe counts one frame fewer than we write. The file decodes with no errors; not investigated.

## Slice 4 (RTSP + control)
- Encrypted RTSP (`rtspenc://`) is not implemented; launch does not ask for it.
- Only the HDR-mode host message was seen live. Termination and rumble decoding are tested from SPEC layouts.

## Slice 2-3 (pairing, apps, launch)
- The live test's pairing step failing with a connection reset is an Apollo crash, not a client or timing fault:
  the host process dies (access violation, always the same code offset, one Windows Application Error event per
  failure, 5 events for 5 failures) when it finishes phase 4, about half a second after the request. Measured with a
  pairing-only loop: 5 of 30 cycles with the web unpair-all call, 10 of 30 without it, whatever the delay after the
  host answers. The host source erases the pending session from its map and then still uses it (`clientpairingsecret`
  in `nvhttp.cpp`), which fits an intermittent crash; not confirmed with symbols. Nothing the client sends avoids it.
  The live test now restarts the host and pairs again, up to 3 tries, only when the host process is verified dead.
- An overlapping second lab host (a killed test leaves one, the pid file only knows the last) shares the ports and
  answers in turns: that gave resets and empty answers too. `run.ps1` now stops every lab instance (found by its
  command line) on start and stop and waits for them.
- A host start takes about 13 s until plain HTTP answers (encoder probing), and the web `unpair-all` call takes
  about 11 s while a pairing request waits.
- `solclient pair`, `apps`, `launch`, `quit`, `handshake` and `record` were run only through the library calls
  in the live test, not by hand from the command line.
- Unpair is host-side only on Apollo.

## Touch and pen

NEVER RUN with a touch screen, a pen or a host: the pure part is unit-tested, the Win32 glue (`win/pointer.rs`) is not tested at all.

- Pure part `touch.rs` (`Touch::pointer`, `cancel_all`), encoders `input::touch` / `input::pen` (SPEC input 5, 36 bytes each; touch channel 5, pen channel 4 as SPEC input 1.4 says). The event codes are `gamepad`'s (shared with controller touch).
- Gate: only when the host's RTSP feature flags have bit 0x01 (`negotiated.host_features`, set on the window at the start of `Player::run`), and, like all input, only sent with `send_input` (otherwise counted). With the bit clear nothing here is handled: Windows' promoted mouse messages still arrive as before, so a touch on such a host acts as a mouse click as it did. Translating touch to mouse ourselves is NOT done (missing).
- Coordinates: 0..1 over the VIDEO PICTURE (the letterboxed rectangle, as the mouse path uses), `(v - left) / (width - 1)`. A down in the black bars is ignored with its whole stroke (moves and up make nothing); a move or up outside the picture is clamped to the edge; a pen hovering out of the picture sends a hover leave.
- One up or cancel per down, one leave per hover: `Capture::release_all` calls `cancel_all` (focus loss, mouse-capture toggle, end of the stream; also after an error exit: `Player::run` releases and sends best effort once `run_with` returned, a failed send on a dead control channel is ignored; a panic skips it, as no network send belongs in a Drop), WM_POINTERCAPTURECHANGED cancels that finger, WM_POINTERLEAVE of a held contact cancels it. Two fingers = two pointer ids. A pen has no id on the wire: two pens look like one.
- Fields: touch pressure from the pointer's 0..1024 / 1024 (0 = unknown when the mask lacks it), contact area major/minor = the larger/smaller of (width / picture width, height / picture height) (a guess: SPEC says "normalised units" only), rotation = orientation 0..359 or 0xFFFF; pen rotation likewise, tilt = the combined angle from the vertical, atan(sqrt(tan(tiltX)^2 + tan(tiltY)^2)) in degrees rounded and capped at 90 (45/45 gives 55), 0xFF when unknown, eraser = PEN_FLAG_ERASER or INVERTED, barrel button = SPEC's secondary bit 0x02 (Microsoft treats the barrel as the right-click action; a guess about what the host expects). Hover distance is sent as 0 (unknown). Button-only events (0x05) are not used: a change rides on the next move. Consecutive moves (or hovers) of the same contact are merged to the newest, as the mouse moves are; all packets go reliable (as `Control::send_input` does).
- No ghost mouse click: for touch and pen the window procedure handles WM_POINTERDOWN/UPDATE/UP/ENTER/LEAVE and returns 0 without DefWindowProc. Microsoft documents the promoted mouse messages as DefWindowProc's work, so a handled pointer message makes none; no ghost click relies on that documented behaviour, UNVERIFIED on hardware. There is deliberately no filter on mouse messages (it could only eat real mouse input from a touchpad or a tablet driver). A mouse pointer is not touched (the mouse path is unchanged). Once the host flag is set, a touch or pen message whose data cannot be read (GetPointerType / GetPointer*Info failed) is dropped, not passed on: handling some messages of a stroke and passing others is undefined.
- Unverified: all of it on hardware; rotation sends the barrel twist (Windows' rotation): if the host takes rotation as the tilt direction, the direction is lost; that handled pointer messages suppress the promotion as documented; ptPixelLocation to client pixels with DPI scaling and several monitors; the contact area, tilt and button meanings above; that the host moves its cursor for a touch it gets; the mouse-capture toggle (Ctrl+Alt+G) with a finger down (it cancels the finger).
- Owner checklist (needs a touch screen or a pen tablet on the CLIENT pc, a host with pen/touch enabled, `play --send-input`): (1) a tap is one tap on the host, no extra click and no cursor jump from a ghost mouse message. (2) A drag scrolls a page that scrolls by touch. (3) Two-finger pinch zooms (a map or photo app). (4) Pen: pressure draws a variable line in a paint app, the eraser end erases, the barrel button acts, tilt and hover show in an app that reads them. (5) Touch the black bars: nothing; drag a finger out of the picture: it stays at the edge; lift: it lifts. (6) Alt+Tab with a finger down: the host's finger lifts (also when the stream ends in an error). (7) A host without the pen/touch option: touch acts as before (mouse click). (8) With a touch-capable host, a touchpad and a mouse still move and click.

## 10-bit and HDR

Slices A to C of `DESIGN-HDR.md` (read its status block first). All OFF by default; with the flag off nothing on the wire or on screen changes (pinned: the recorded ANNOUNCE and launch request replay byte for byte, the 8-bit decode test still gets NV12 and depth 8).
- **A, announce and parse** (`StreamConfig::ten_bit`): on, the ANNOUNCE differs in exactly two lines, `x-nv-video[0].encoderCscMode` 2 to 4 (BT.2020, limited range: SPEC puts the colour space number in bit 1 and up) and `x-nv-video[0].dynamicRangeMode` 0 to 1. The launch request is the same (no `hdrMode`: that asks for HDR, which is slice D). 10-bit with H.264 is refused with "10-bit video needs HEVC" in `session::start` (before the launch), in the handshake (before the ANNOUNCE) and in `slot::check`; a host whose `ServerCodecModeSupport` lacks 0x200 is refused in `session::start` before any launch. The host's 0x010e message is parsed in full (`control::HdrInfo`: enabled flag, primaries, white point, luminances, MaxCLL, MaxFALL, max full-frame) and stored on the stream (`Stream::hdr_mode`), not acted on. Fewer than 27 bytes stay an `Other` message, no panic. Tested: unit tests and replays, hand-written bytes.
- **B, P010 decode**: `Decoder::new_with(codec, w, h, ten_bit)` sets the HEVC Main10 profile on the input type and takes P010 output (NV12 if the stream turns out to be 8-bit); without `ten_bit` it is exactly the old NV12 path. `Picture` carries `bit_depth` (8 or 10, taken from the output type the decoder settled on) and `colour` (the primaries, transfer function, matrix and range the decoder reported, Media Foundation numbers, 0 = not stated). Tested offline on this PC's GPU decoder with synthetic ffmpeg clips (`tests/fixtures/testsrc2-main10.h265`, `-main8.h265`, made with libx265 that was already installed, nothing downloaded; NOT recorded from the host, whose stream would show the screen): P010 textures of 320x180, five flat regions at the expected 10-bit values (tolerance 8), the VUI reported (primaries 9, transfer 13, range 2; this decoder reports matrix 0 = not stated), and an 8-bit HEVC stream through a Main10-configured decoder comes out as NV12, depth 8.
- **C, 10-bit SDR on screen** (`Config::ten_bit`, `play --10bit`, `PresentOpts::ten_bit`): the video processor reads P010 with `VideoProcessorSetStreamColorSpace1` from the decoder's colour attributes (`stream_colour_space`: BT.2020/709/601, studio or full range, gamma 2.2; PQ maps to the PQ type but nothing tone-maps; nothing stated means BT.2020 limited, what we ask for) and writes `RGB_FULL_G22_NONE_P709` into the existing 8-bit BGRA swap chain; it first checks `CheckVideoProcessorFormatConversion` and fails with a message if the GPU cannot. 8-bit streams keep the old bit-field colour calls. In a 10-bit session EVERY picture goes through these calls (an 8-bit picture the host sent after all is converted as NV12 in the colour space the decoder reports, not left with the BT.2020 stream setting or the legacy BT.709 one); with the flag off the legacy calls stay. The decoder first asks the GPU (`CheckVideoDecoderFormat`, HEVC Main10 to P010) and refuses with "10-bit: this PC cannot decode HEVC Main10". The bench barcode read takes the high byte of the P010 luma. `play::Stats::bit_depth` says what the last picture was and `hdr` what the host's 0x010e said (the CLI prints it).
- The Main10 decode tests (`main10_clip_decodes_to_p010_textures`, `a_ten_bit_decoder_given_an_8bit_stream_...`) print why and PASS WITHOUT TESTING anything where this PC has no Main10 hardware decode; they prove something only with `SOLCLIENT_REQUIRE_HW=1`, which turns that skip into a failure.
- **Never ran**: the live run (`ten_bit_live` in tests/lab.rs, `#[ignore]`: 8 s on the secondary monitor through `slot::play_session`). It is the first 10-bit session of the lab host, and the host's display-HDR code runs in the session path (its log prints "HDR reverted for display" at every teardown), so it is an owner item, with the owner watching: nobody knows what the host does to the display's HDR state in a 10-bit session. If the display is in HDR the host sends PQ and the conversion to the 8-bit window may be refused or look un-tone-mapped (the test asserts the host's 0x010e says HDR is off). What to look at: the Windows HDR setting before and after (unchanged), the printed `TEN-BIT host HDR message` line, and the colours of the pattern (the test cannot judge them). Whether the host encodes 10-bit on this SDR PC is expected from SPEC and never observed here; the mask in the recorded serverinfo fixture (2032385 = 0x1F0301) has the Main10 bit. The colour the host really writes into the VUI for a 10-bit SDR stream is unknown, and so is whether the video processor converts the P010 picture well on other GPUs. The P010 to 8-bit blit has only been compile-checked; the P010 decode and everything before it ran.
- Not built: D (HDR swap chain, display detection, `hdrMode=1`), E (overlay on HDR), exclusive fullscreen (see `DESIGN-HDR.md`: not to be built).

## AV1

`play --codec av1` (`slot::CodecChoice::Av1`, `StreamConfig::av1`). Asked only when chosen: `auto` still means HEVC or H.264, never AV1. 8-bit 4:2:0 only; `--10bit` with AV1 is refused by `slot::check`.
- Host side: `session::start` needs serverinfo bit 0x10000 (AV1 Main 8-bit, `serverinfo::AV1_MAIN8`), the handshake needs "AV1/90000" in DESCRIBE, then ANNOUNCE says `bitStreamFormat:2`. Either missing is a clear error before the ANNOUNCE (`tests/rtsp_replay.rs`).
- Frames: the depacketizer already works for AV1 (it cuts the last packet at the stated length, frame type 2 = key frame); `src/av1.rs` reads OBU headers (`obus`, `is_key_start`: a sequence header OBU starts a key frame). `play` only uses it to print a warning when an IDR frame has no sequence header OBU.
- Decode: the Media Foundation AV1 decoder from the "AV1 Video Extension" (found by enumeration, D3D11 aware, same low-latency setting and NV12 output as HEVC). No decoder: the error says to install the AV1 Video Extension; `Player::use_codec` makes it fail before the host starts a session. Offline test `av1_clip_decodes_to_nv12_textures` (fixture `testsrc2.obu`, libaom) ran on this PC's GPU path: D3D11 NV12 texture 320x192, visible 320x180, 8 pictures for 8 temporal units; like the other decode tests it passes without testing where there is no decoder (`SOLCLIENT_REQUIRE_HW=1` makes that a failure).
- Never ran: the live session (`av1_live` in tests/lab.rs, `#[ignore]`). Not known from SPEC.md: whether the host's key frames carry a temporal delimiter and a sequence header OBU every time, whether its OBUs have size fields, and what `clientSupportHevc` should say for AV1 (we send 0). The decoder is given the host's bytes unchanged, so a host layout unlike the fixture's (size-delimited OBUs, sequence header in key frames) may be refused; the warning above shows a missing header.

## Surround

- `play --audio stereo|5.1|7.1` / `Config::audio` (`surround::Surround`, default stereo = the old behaviour: the stereo ANNOUNCE text, the 196610 launch value and the 2-channel WASAPI format are unchanged). The launch sends `surroundAudioInfo` = mask << 16 | count (5.1: 0x3F0006, 7.1: 0x63F0008); the ANNOUNCE sends numChannels, channelMask (63 and 1599, decimal like every ANNOUNCE value), enable 1, AudioQuality 0. A replay test on the real DESCRIBE fixture (`tests/rtsp_replay.rs`) checks that the 5.1 and 7.1 ANNOUNCE differ from the stereo one in exactly those three lines.
- ALWAYS normal quality, never high quality (SPEC's conditions are not tried): high quality would need 15000+ kbit/s, a second DESCRIBE line and a decoder with 6 or 8 mono streams; packet duration stays 5 ms. Normal-quality surround packets are smaller than the stereo ones we already get (stereo is high quality, 512 kbit/s = 320 bytes per 5 ms; 5.1 normal is 256 kbit/s, 7.1 normal 450 kbit/s), so no new size or FEC concern is expected; not seen live.
- Layout (`surround::Layout`, in `Negotiated::layout`): from the first `a=fmtp:97 surround-params=` DESCRIBE line that starts with the channel digit. Streams and coupled counts are the line's (642 for 5.1, 853 for 7.1; validated: streams + coupled = channels). The MAPPING is the identity, not the line's digits: SPEC says the host's normal-quality digits (012453, 01245367) are rotated for the reference client's compensating swap and advises a new client to use the identity. No line: the fixed 5.1 of SPEC (4 streams, 2 coupled, 0,4,1,5,2,3), an error for 7.1. UNVERIFIED: that the identity is what the host's encoder really uses; a wrong one puts channels in the wrong speakers (centre, LFE and rears swapped), which only listening to one tone per speaker on a live host can show.
- Packet split (`opusms::split`, pure): the host's packet is the streams one after another, all but the last self-delimited (RFC 6716 appendix B). Each is re-framed as a normal packet (codes 0 to 3, CBR and VBR, padding, 1 and 2 byte lengths); malformed input is an Err, no panic. It returns owned `Vec<u8>`s, not ranges: dropping the explicit last-frame length leaves a gap in the middle of the bytes.
- Decode (`win::opus::Multi`): one `OpusDecoder::with_channels(1 or 2)` per stream (the first `coupled` stereo, the rest mono), results placed by `Layout::mix` in the device order. The MF Opus decoder takes mono. Every stream must decode to the same number of frames, else `mix` is an Err (nothing is cut). The first 20 ms packet of a stream comes out 840 frames (960 less the 120-sample pre-skip), asserted exactly for mono, stereo and 5.1 in `win_audio` (no device opened). A packet that does not split into the streams is played as one gap (silence, counted in `Stats::audio_malformed`); a decoder error stops the audio, as before. A gap is silence in every stream (no loss concealment, as for stereo).
- Speaker order, offline and silent: `tests/fixtures/surround/{51,71}.opus` (synthetic, one sine per channel, made with the ffmpeg command in `tests/fixtures/README.md`) are read by a small Ogg reader in `win_audio.rs`, their OpusHead (family 1, Vorbis order) is translated to the Windows order in the test, and every packet goes through `Multi::decode` as the player does it; a Goertzel measure shows each output slot holds its own tone and every other tone is under 1 % of the power (20 dB). It proves split, per-stream decode and placement for a KNOWN mapping, not what the host's mapping is.
- Output (`audio_out`): shared mode, a WAVEFORMATEXTENSIBLE (PCM, 16 bit, mask 0x3F or 0x63F: sample order FL FR FC LFE BL BR (SL SR), which is the host's order) for 6 and 8 channels, the old WAVEFORMATEX for stereo. The flags are unchanged: AUTOCONVERTPCM makes Windows insert a channel matrixer (Microsoft, AUDCLNT_STREAMFLAGS_XXX), so a stereo or headphone device gets Windows' own mix-down; we wrote no downmix. Mute and volume code is untouched (session volume 0 and mute are set before the first sample, for every layout). The channel count is process-wide (`audio_out::set_surround`, like the session volume): `play_session` sets it, the player's audio thread reads it once at its start, and `play_session` puts stereo back right after the player is built, so a later player does not inherit 5.1. `AudioOut::new(muted)` is stereo; `with_channels` is the rest (the test rules only see `new`).
- The audio thread starts with the default layout of the chosen channel count and switches to the one in `Negotiated` when the stream is up (a different channel count than opened is an error). `slot::Stats` has `audio_played`, `audio_channels` (opened with; 0 = no audio) and `audio_error` (also why the audio did not start, e.g. no Opus decoder or output).
- Live test `surround_live` (`#[ignore]`, muted, volume 0, secondary monitor, view-only, 5 s, 5.1, `lab_slot_config`): asserts no audio error, the output opened with 6 channels and a picture presented; it only prints the audio packets played (a silent host sends none, SPEC audio 10). It proves negotiation and the opened format, not sound. NOT RUN.
- Not checked: everything by ear (speaker placement, 7.1, the mix-down on a stereo device), any live host (the layout line, the identity mapping, that Apollo accepts 5.1 with this ANNOUNCE and the decimal mask).

## Rules the tests enforce

The gate (`gate.py rules`, `.agents/pipeline/rules.json`) refuses these in `client/tests/**` and `client/examples/**` (the window rule: tests only); the owner sent each one back once. The rules read one line at a time.
- Silent runs: lab and test runs must not make sound (the lab host captures the PC's own output, so volume 0.15 came back as a delayed echo). Rules: `lab-config-muted` (a `Config { .. }` literal has `muted: true` on its line; a `..cfg` copy is fine), `lab-config-one-line` (the literal is on one line), `lab-no-default-config` (no bare `Config::default()`, only `..Config::default()` after `muted: true, volume: Some(0.0)`), `lab-no-unmute` (no `muted: false`, no `.volume =` / `.muted =`), `lab-volume-zero` (`volume: Some(0.0)` only), `lab-cli-volume-zero` and `lab-play-silent` (a spawned `"play"` line has `"--mute", "--volume", "0"`), `lab-session-volume-zero` (`set_session_volume(0.0)` only: process-wide, the test process ends, nothing is restored), `lab-player-muted` (every `Player::..(` and `AudioOut::new(` takes `true` first).
- Hidden test windows (`test-window-hidden`): a test builds a window only with `hidden: true` (`PresentOpts { hidden: true, .. }` through `Window::with_options`); `hidden` skips `ShowWindow`, and leaving fullscreen keeps a hidden window hidden. The unit test checks `IsWindowVisible` is false. A live (`#[ignore]`) test that needs a visible window goes through slot/Player on the secondary monitor and calls `guard_monitor`.
- Primary-monitor live tests (`pair_with_lab_host`, `bench_live`, `bench_compare`, `bench_short`) refuse to run unless `SOLCLIENT_LAB_PRIMARY=1` (the owner's opt-in) and the lab conf has no `output_name`. bench_compare and bench_short start Moonlight, which is NOT muted from its first sample (bench_grab mutes it by polling about every 500 ms), so they can leak sound.
- The 440 Hz tone is no longer played; `SOLCLIENT_LAB_TONE` is refused at the start of the tests that used it. Stopped checks: the live audio checks (encrypted and plain `check_audio`, the live audio FEC cross-check, the relay audio columns) and refreshing the audio fixture with `SOLCLIENT_RECORD`. Still running: `audio_replay.rs` against the committed fixture and `win_audio.rs` (muted).
- Listening to sound is only on the owner's checklist; no test checks it.

## discover, wake, boxart
- `solclient discover [seconds]` (default 3, at most 60): one PTR query for `_nvstream._tcp.local` (`mdns.rs`, pure) sent to 224.0.0.251:5353 from an ordinary UDP socket on an ephemeral port. A query from a source port other than 5353 is answered by unicast (RFC 6762 6.7), so it never binds 5353 (Windows' own mDNS service holds it) and joins no group; only answers from port 5353 are kept. Prints name, address, port per line (names printed escaped). Limits: one network interface only (the default route), IPv4 only, and Windows Firewall lets the unicast answers in for about 3 s, so a longer scan gains nothing. The parser follows compressed names backwards only, caps a name at 255 bytes, refuses names with control characters, and drops a packet that is truncated or not a response. TXT records are skipped, not read. A host that answers only multicast queries on 5353 would not be found.
- `solclient wake <mac|host> [broadcast]` (`wake.rs`): 6 x 0xFF then the MAC 16 times, UDP port 9, to 255.255.255.255 or the given IPv4 address. Zero and group (multicast, broadcast) MACs are refused. A name or IPv4 address (not IPv6) works after `info` (only if the host is paired, so the pinned HTTPS answer can be read) or `pair` has talked to that host once: the MAC is only in the HTTPS server info (plain HTTP reports zeros, SPEC.md server info table), and is kept in `hosts/<name>.mac` next to the host certificates, named as typed on the command line.
- `solclient boxart <host> <app> <out.png>`: `/appasset` over the paired HTTPS client; the body is written only if it starts with the PNG signature, an existing file is never overwritten, and a failed write removes the partial file.
- Untested: all sockets (`discover`, `wake`, no packet was sent by any test), the MAC saving in `info`/`pair` and the host form of `wake` end to end, and `boxart` against a host (the `#[ignore]`d `box_art_from_lab_host` exists, not run). Unit tests cover the packets, the parsers and the PNG check.
## macOS backend (never run)

Written on Windows, type-checked only (`cargo check` and `clippy -D warnings` for aarch64-apple-darwin and x86_64-apple-darwin, `--offline`). Nobody has linked it, started it or seen a picture. `solclient play` on macOS is `mac/play.rs`; `info pair apps quit launch handshake record` are the platform-neutral code. Without `SOLCLIENT_HOME` the state folder is `~/Library/Application Support/solclient` on a Mac (`identity::home()`).

Built (`client/src/mac/`, behind `cfg(target_os = "macos")`):
- `sys.rs`: our own `extern "C"` declarations and `#[link(.. kind = "framework")]` for what is used from CoreFoundation, CoreMedia, CoreVideo, VideoToolbox, AudioToolbox, plus one CoreGraphics call and the GameController link.
- `decode.rs`: VTDecompressionSession, H.264 and HEVC, hardware decoder required, synchronous decode, IOSurface backed '420v' (or 'x420' when asked, but `play` never asks).
- `present.rs`: NSWindow (titled, resizable) with a layer-backed NSView; a picture is the CALayer's `contents` (its IOSurface) inside a CATransaction with actions off; `contentsGravity` resizeAspect is the letterbox.
- `opus.rs`, `audio_out.rs`: Opus through an AudioConverter (float out, converted to i16), played by an AudioQueue pulling from a ring, paced by `audio::Pacer`.
- `pads.rs`: GameController through `msg_send!`, as a `pads::Source`. `capture.rs`: NSEvent to `macinput::Ev`. `play.rs`: the loop and the `play` command.
- Pure and unit-tested on Windows, compiled everywhere: `annexb.rs` (start codes to length prefixes, parameter set split, rebuild-or-submit decision), `mackeys.rs` (macOS key code to Windows VK, modifier side bits), `macinput.rs` (the whole key/mouse capture state machine and the letterboxed mouse mapping, over a plain `Ev`), `macpads.rs` (GameController values to `pads::Raw`, packet numbers), `audioring.rs` (the queued-milliseconds arithmetic the pacer reads), `playargs.rs` (the `play` options).

Design choices, one line each:
- One thread, the main one, like the Windows loop: AppKit needs the main thread, so the stream, the decoder, the audio feed and the window all live there; only the AudioQueue callback runs elsewhere (on the audio thread, touching a `Mutex<Ring>` only).
- `Cargo.toml`: objc2 0.6, objc2-app-kit, objc2-foundation, objc2-core-foundation, block2 and objc2-quartz-core with default features off (`CALayer`, `CATransaction` only: its default features pull objc2-metal, which is not in the offline cache). `Cargo.lock` grew by the objc2 crates. The CoreFoundation family is our own `sys.rs`, not objc2-core-foundation's types.
- Layer contents, not Metal: no Metal in this slice (objc2-metal is not cached). Core Animation converts the YCbCr surface; colour range and matrix are whatever it picks.
- Fullscreen is AppKit's `toggleFullScreen` (its own space), not a borderless window covering the screen, which could not become the key window without an NSWindow subclass. `--monitor primary|secondary` places the window on screen 0 or 1.
- Key events are not given to `sendEvent`: nothing in the view takes them and AppKit would beep for each. Esc ends the player (without `--send-input`; see "Leaving the stream" below). No main menu: Cmd+Q is a key event, and without `--send-input` it leaves like Esc (`Ev::Key` carries the modifierFlags; the chords also read them).
- Command is the Windows key and Option is Alt, each side kept; Ctrl+Alt+G is Control+Option+G. Caps Lock and Fn are not sent. No text/IME packets (only keys).
- Mouse capture hides the cursor and freezes it with `CGAssociateMouseAndMouseCursorPosition(0)`; motion then comes from the events' deltas into `mousecap`.
- Scroll: a wheel notch (line) is 120, a trackpad point is 3 (units are a guess).
- Rumble is not built: the poller is told `rumble = false`, so the arrival does not claim it and the host's rumble messages are drained and ignored.
- Sony pads (DualSense, DualShock 4, by `productCategory`) take the raw route, which sends the PS button; every other extended gamepad takes an XInput style slot, where Home is masked out by the poller. Touchpad and mic buttons are not read.
- Audio: muted opens nothing (no decoder, no queue). Three 5 ms AudioQueue buffers; the pacer sees only the ring, not the queue's own buffers, so it may prime silence a little more often than on Windows.
- Decoder decisions: new parameter sets rebuild the session, no sets yet skips the frame, an empty unit submits nothing, `kVTInvalidSessionErr` drops the session and waits for the next sets. Parameter sets and AUDs are removed from the sample; the format description carries them.
- `play` options that cannot work fail with "not supported on macOS yet: <why>": `--shot --bench --desktop --csv --display-stats --no-tearing --no-waitable --system-keys --10bit`. `--no-rumble` is accepted (nothing to turn off). `--vsync` is accepted and changes nothing: on macOS the system already shows a window's pictures in step with the display.
- `--reconnect` / `--no-reconnect` (off by default, as on Windows): a lost network keeps the window with its last picture and one overlay line ("connection lost: reconnecting (try N, giving up in S s)", redrawn 4 times a second), and the app is resumed (rules and limits: "Reconnect and automatic bitrate"). During the outage `outage` in `play.rs` pumps the window, drops what is typed or moved (Esc, Cmd+Q without `--send-input`, the leave chord, the window's close button and `--seconds` still end it at once), keeps the mouse free (`Capture::hold_mouse_off`) and runs the tries on a thread of their own. On success the new stream replaces the old one in place (video and audio totals are summed), the Opus decoder and the audio queue are made again (the output opened as muted as before), a new pad `Poller` replaces the old, the VideoToolbox decoder stays (a new stream's parameter sets rebuild its session anyway; replaced only when the codec changed) and the window focus is told again. The summary line gains `reconnects N (S s lost)`.

Known limits: dragging or resizing the window blocks the loop (AppKit runs its own tracking loop; the control pings stop for that time; the same single-thread design as Windows). A binary downloaded from CI carries the quarantine attribute: `xattr -d com.apple.quarantine <file>` (the CI binary is only ad-hoc signed). The AutoreleasePool is per turn (`play.rs`) plus one around the command.

CI: `.github/workflows/solclient.yml` builds, lints, tests and uploads the Mac (arm64, x86_64) and Windows binaries; `client/tests/mac_smoke.rs` (macOS only, no screen, host or sound) checks the struct layouts, a format description, block and sample buffers, VideoToolbox decode of the committed H.264 and HEVC clips (hardware first; on a virtual machine it prints "SKIPPED THE HARDWARE PATH" and decodes without requiring hardware), the Opus AudioConverter on the recorded packets (no AudioQueue, no device) and the GameController class. `tests/lab.rs`'s `moonlight_run` got `#[cfg(windows)]` so the test crate builds on a Mac.

Unverified until a real Mac build (most doubtful first; the smoke tests settle the first four once CI has run):
- THE BIGGEST RISK FOR SOUND: whether the system Opus AudioConverter accepts raw 5 ms packets this way (`mFramesPerPacket = 240`, the OpusHead cookie), see the list below.
- Every FFI signature in `sys.rs` and the by-value `CMTime` (4-byte packed, 24 bytes) in the output callback and in `CMSampleTimingInfo`; the linking of every framework; the `static` key symbols (`kVT...`, `kCV...`, `kCF...`).
- The Opus AudioConverter: whether the system decoder accepts raw 5 ms packets with `mFramesPerPacket = 240` and an OpusHead as the "decompression magic cookie" (its refusal is ignored), whether it gives 240 frames per packet, and the input proc's end-of-input status.
- Whether VideoToolbox gives a picture at once for every frame of a stream with no reordering; `VTDecompressionSessionFinishDelayedFrames` is called when a frame gave none, which may be wrong or unnecessary. No reorder-delay property is set.
- Whether a '420v' IOSurface set as `CALayer.contents` shows correctly (colour, range), and whether the held `CVPixelBuffer` is enough to keep VideoToolbox from reusing the surface.
- Threading and the run loop: `nextEventMatchingMask:` with a past date as a poll, `finishLaunching` and `activateIgnoringOtherApps` for an unbundled binary, key focus of the window, `isVisible || isMiniaturized` as "not closed", fullscreen transitions while the loop keeps pumping, event delivery to a program started from a terminal.
- Selectors used by name: `GCController` `controllers`, `extendedGamepad`, `productCategory` (macOS 10.15), `buttonMenu` / `buttonOptions` (10.15), `buttonHome` (11.0), thumbstick buttons (10.14.1); the newer ones are called only after `respondsToSelector:`. The `isPressed` / `value` / `xAxis` / `yAxis` replies and `leftTrigger` as a button are assumed; controllers only report while the app is in front; wireless discovery is not started; GameController may need an entitlement or Info.plist entry in a bundled app.
- Device dependent modifier bits (NX_DEVICE*KEYMASK) in `modifierFlags`; scroll direction under "natural scrolling"; `deltaY` sign; `buttonNumber` 3 and 4 for back and forward; the ISO key at code 0x0A (ISO keyboards swap it with 0x32).
- The mouse mapping uses the view's size in points and `locationInWindow`; Retina scale, a title bar and fullscreen are not looked at.
- Signing, entitlements, hardened runtime, microphone-free audio permission (output needs none), local network permission for the stream on recent macOS, App Sandbox: nothing was set up or tried.
- Absent on purpose: Metal, HDR and 10-bit output (`--10bit` is refused), rumble, text input, the stats overlay, screenshots, system-key capture.

## Test host
- `E:\solinear-lab-host` (outside the repo): portable Apollo on port base 63989, started and stopped by
  `run.ps1`. It binds all interfaces and announces itself by mDNS while running; tests use 127.0.0.1 only.
- The live test is `cargo test --test lab -- --ignored`; add `SOLCLIENT_RECORD=1` to re-record fixtures.

## Not checked against stock Sunshine
Everything was built and tested against Apollo v0.4.6 only.

## Before this branch is pushed or merged
- The history of the working branch `lab/own-client` holds an old video fixture in two early commits, a blurred recording of the lab PC's screen (the fixture in the tree is synthetic); a branch made for publishing is a squash of the tree (`lab/own-client-clean`), never that history, or the recording goes along.
- With the host recording gone, the host's last-payload-length field is no longer checked by any committed fixture.

## Clipboard and one-step pairing

Two things Moonlight does not have. Both are built from SPEC only (11 clipboard actions, 6.4 one-time-password pairing).
- **Clipboard text sync** (`play --clipboard`, `Config::clipboard`, OFF by default: it sends the PC's clipboard text to the host). `clip.rs` holds the decisions and the host calls; `win/clipboard.rs` holds the Windows clipboard (`GetClipboardSequenceNumber`, CF_UNICODETEXT) and a thread per stream. The thread has its own paired HTTPS connection (`Net::paired`), reads serverinfo over HTTPS for the permission mask and polls `GetForegroundWindow` every 100 ms, so neither the input nor the present thread ever waits for the host. Rules: the window gains focus and the clipboard sequence number differs from the one we last accounted for, so we POST its text (`/actions/clipboard?type=text`, body = the text, plus the usual uniqueid/uuid) unless it equals the text the host is known to have; the window loses focus, so we GET the host text and set the local clipboard when it differs from the last value we know, unless the local clipboard changed meanwhile (the user's own copy wins and is pushed at the next focus). After setting the clipboard we remember its new sequence number, so the text just pulled is not pushed back. Text only, at most 1 MiB (1048576 bytes of UTF-8, `clip::MAX_BYTES`) each way: more is refused, counted as a failure and not tried again until the clipboard changes. Host without the permission (SPEC 11: view or launch, plus 0x00010000 set to push, 0x00020000 read to pull; one direction is enough): the feature is off with one stderr line. The text is never printed or logged, errors carry lengths; failures are counted and the first is printed, never fatal. The 0x3001 control message is a stub on the host (SPEC), so only the HTTPS actions are used. `Transport` got a `post` (default: error) and `Net` implements it with a 7 s read timeout.
  - Tested: the decision logic with fakes (`clip.rs` unit tests: permission bits, no change = no call, echo, oversize, empty, local change wins, failures counted and retried, one direction, the host calls' paths) and the POST wire format. NEVER run: the Windows clipboard code (`WinClip`; no test touches the real clipboard) and the thread, and nothing was tried against a host: the clipboard actions of Apollo are from SPEC only (the HTTP status of a GET with an empty host clipboard, whether POST wants a Content-Type, whether the host needs a session started by this very client are not in SPEC). `OpenClipboard` is given the stream window's handle from the sync thread, which is not the window's thread: expected to work, unobserved. Windows' clipboard history/cloud sync is outside this. Private text: a clipboard whose owner set ExcludeClipboardContentFromMonitorProcessing, or a DWORD 0 for CanUploadToCloudClipboard or CanIncludeInClipboardHistory, counts as no text and is never pushed (`clip::private`, as Microsoft's "Cloud Clipboard and Clipboard History Formats" describes them; password managers set these). The first focus pushes whatever was copied BEFORE the stream started. When nothing is pushed (no text, oversize, or no set permission) the host's text at that moment is remembered, so a focus-out only takes host text that changed during the stream; a pull happens only when the local clipboard is unchanged since our last sync (a failed push never lets old host text overwrite unsent local text). A busy clipboard is an error retried at the next focus, host text is cut at its first NUL, and a host text refused for size is reported once per length. The sync thread ends when the stream ends (guard dropped, also on a panic) or the window is gone.
- **One-time-password pairing** (`solclient pair <host> --otp <PIN> <passphrase>`, `pair::pair_otp`, `pair::otp_digest`): phase 1 gets `otpauth` = uppercase hex of SHA-256 over PIN text, the salt text exactly as sent (uppercase hex), the passphrase; everything else is the PIN pairing (the AES key comes from the same PIN). A wrong PIN or passphrase shows up at phase 3 and is reported as `PairError::WrongOtp` ("wrong one-time PIN or passphrase"); no or an expired OTP is the host's 503 "OTP auth not available." printed as it is. Tested: the digest against Python's hashlib on the definition, and `tests/otp_replay.rs`, which replays the existing PIN pairing recording (the host derives the same key, so only phase 1 differs: the wrapper checks the digest and passes the request on without it), the wrong-OTP and the 503 cases. Whether a real Apollo accepts the digest is only known from SPEC. The otpauth digest travels over plain HTTP (SPEC requires it in phase 1), so someone sniffing the network can try PIN and passphrase offline: the PIN has only 10000 values, so only a long passphrase protects it. The passphrase on the command line is visible to other programs; Solinear should call `pair_otp` directly.
- **Live test** `tests/clip_otp.rs` (`#[ignore]`, no stream, window, sound or input; never touches the clipboard): OTP pairing against the lab host and the clipboard permission it gives the new client (a first client gets everything, so push and pull must be allowed). SPEC does not say which web API path makes an OTP, so the OTP is made by hand in the lab host's web UI and passed in `SOLCLIENT_LAB_OTP_PIN` and `SOLCLIENT_LAB_OTP_PASS` (valid 180 s, one use); without them, or without a running lab host, the test prints SKIPPED. It never starts or stops the host (starting it would kill the host holding the OTP): `run.ps1 start` first, make the OTP in the web UI, run the test within 180 s as its header comment says; it unpairs all clients at the end and leaves the host running.
## Android port (Java shell and Rust side both compile; nothing has run on a phone)
Built: `client/android/` (plain-Java Gradle app, id `com.solinear.client.solclient`, label "solclient (experimental)", minSdk 26, target 36, debug key made by the build at `E:\solinear-build\solclient-android\debug.keystore`) and the Rust side (`src/android/` behind `cfg(target_os = "android")`: `jni.rs`, `decode.rs`, `audio.rs`, session thread in `mod.rs`). The decisions are in plain, unit-tested modules: `androidkeys` (KEYCODE to VK, modifiers), `androidpads` (pad buttons and axes to arrival and state packets), `androidopts` (host parsing, options string, phone motion gate and axis remap, Opus CSD bytes).
- The library is built with `cargo rustc --lib --crate-type cdylib --target ...` (in `build.ps1`), not a `[lib]` crate-type, so the Windows build is unchanged. Gradle refuses to make an APK without `libsolclient.so` for both ABIs; `-PshellOnly` makes a Java-only `shell-only-NOT-FOR-INSTALL.apk` for compile checks.
- One shared edit: `Stream` keeps the host's motion-enable messages (0x5501) and `take_motion()` hands them out (it dropped them before).
- Input is only sent with "Send my input" on (off by default); with "Sound" off no Opus codec and no audio stream is created.
- Pads: slot 0 claims accelerometer and gyro in its arrival (kind PlayStation) so the host asks for motion; the phone's sensors go out as controller 0 only after that request, at the asked rate.
- Touch uses `touch::Touch` with the view as the picture rectangle (the view is sized to 16:9). Stream size is fixed 1920x1080 at 60 fps.
Review round: on every key frame the leading VPS/SPS/PPS NAL units (`androidnal::split`, start codes kept) are queued first as one CODEC_CONFIG buffer, then the whole frame flagged KEY_FRAME; an identical parameter set is not sent again. Added because many phone decoders need the parameter sets as config and not only in-band. Also: codec errors end the stream with their text; JNI entries catch panics; HEVC only with a hardware decoder; the 16 KB page link flag; the pairing key dir is excluded from cloud backup and device transfer (`dataExtractionRules`); keyboard arrows are keys, not a dpad (source check); every key down is released on stop and when the app goes to the background; a pad unplug calls `padGone`.
Known limits: phone motion only flows while a real pad is connected (it rides on slot 0's arrival); the screen rotation is read once at start; the build is a debug build, so `run-as` can read the client key; `surfaceDestroyed` may return while the decoder still renders (unverified).
Run so far: installed and opened on a silent x86_64 emulator (the library loads, the start screen shows); never on a phone. Not verified: everything else at run time. Doubtful, most first: Annex B frames and the separate codec-config buffer on real decoders (the biggest unverified risk); the phone-to-SDL motion axes and signs (`to_pad`), and the landscape rotation assumption; MediaCodec Opus PCM output format (assumed 16-bit stereo) and the CSD values; the `low-latency` / vendor keys; stopping the stream from `surfaceDestroyed` on a worker thread; rumble and the LED/trigger messages are ignored; pad axis mapping (right stick RX/RY else Z/RZ) is a guess; no in-stream key to leave except Back; the 16:9 view assumes a 16:9 stream; a one-frame-late IDR request after a decoder drop; no resolution picker.
Not verified (never run on a phone or emulator): everything at run time. Doubtful, most first: Annex B frames and the separate codec-config buffer on real decoders (the biggest unverified risk); the phone-to-SDL motion axes and signs (`to_pad`), and the landscape rotation assumption; MediaCodec Opus PCM output format (assumed 16-bit stereo) and the CSD values; the `low-latency` / vendor keys; stopping the stream from `surfaceDestroyed` on a worker thread; rumble and the LED/trigger messages are ignored; pad axis mapping (right stick RX/RY else Z/RZ) is a guess; no in-stream key to leave except Back; the 16:9 view assumes a 16:9 stream; a one-frame-late IDR request after a decoder drop; no resolution picker.

## Reconnect and automatic bitrate
Built from SPEC, the existing code and unit tests only: NOTHING in this section has run against a host. So `reconnect` is OFF by default
(`play --reconnect`, `slot::Config::reconnect`) until live tests 1 and 2 below have passed; `--no-reconnect` is still accepted. The three live tests are in `tests/reconnect.rs` (`#[ignore]`).
The macOS player takes the same two flags (`playargs::Args::reconnect`, off by default) and the same rules: the cause (`reconnect::cause`), the 2 s silence (`reconnect::Heard`), the schedule and limits (`reconnect::Machine`), the tries and their texts (`reconnect::Tries`, `reopener`) and the quit rules (`session::quit_at_end`) are shared code; only the window side differs (`mac/play.rs` `outage`, and the reset in `run` after it). Not run on a Mac yet, and no bitrate steps there (`--bitrate auto` is Windows only).
- Why a stream ended (`reconnect::cause`): `Stream::step` now fails with a typed `stream::Lost`, texts unchanged. `Terminated(code)` is the host's own
  termination message (SPEC control 1.9: the app exited or was quit there, the host shuts down): never a reconnect. Everything else `step` can fail with (ENet
  disconnect or timeout, a socket error, the 10 s video rules) is `Network`. Decode and window errors are neither. A host that drops us WITHOUT the message
  (SPEC: after its ping timeout, an encoder failure, a hard error) looks like `Network`; the second check then decides: the reopen asks `/serverinfo` and
  resumes only while `currentgame` is still our app. It never launches (a lost termination message must not restart a game the user quit) and, unlike
  `session::start`, a resume that is not answered (10 s) sends no quit.
- Detecting it fast (`reconnect::Heard::silent`, called by `recover::Link::watch` and the macOS loop, 6 s, `reconnect::RESUME_AFTER_MS`): the existing limits are 10 s (ENet peer timeout, no video datagram). New: the count of
  video datagrams (`Video::datagrams`) and ENet's received-bytes counter of the control peer (`Control::heard`; our 100 ms ping is acknowledged, so it moves
  ten times a second on a live link). BOTH still for 6 s = the network is away. Until then the old stream stays open and listened to (a cut that ends sooner costs nothing: the old stream carries on, as without `--reconnect`). When the resume has started, the old stream is still not disconnected: if its video comes back before the resume gave a stream, the try is cancelled (`Tries::abandon`) and the old stream goes on; when the resume wins, the old control is forgotten (`Control::forget`), because a disconnect reaching the host then ends the NEW session (measured). Video alone stopping (a host that reinitialises its display, a secure desktop)
  is not a network loss and is left to the old 10 s rule; audio is not looked at (SPEC audio: a silent host sends none). A turn of our own loop that took
  over 0.5 s (a window dragged by its title bar) restarts the clock: no ping went out meanwhile, so the missing acknowledgements say nothing.
- What happens (`win/play/recover.rs`, called from the play loop; rules in `reconnect::Machine`): keys, buttons and fingers are released locally, queued
  input is dropped (and dropped again every turn and once more before going live: nothing typed while away is replayed), the mouse capture is released (after
  a loss; a bitrate step keeps it, see "Input over a reopen"), motors stop, the audio thread ends. The window, swap chain and decoder stay; the last picture is redrawn 4 times a second with one overlay line (the stats overlay's
  text path, shown also when stats are off). Each try runs on its own thread (HTTP connect 5 s, resume answer 10 s, RTSP, ENet connect 10 s must not freeze
  the window; Esc, `stop` and `--seconds` end the loop at once, and a try that finishes after that ends its own stream). Tries start after 0, 250, 500, 1000,
  2000, 2000 ... ms; 30 s after the loss was noticed it gives up with an Err, also in the middle of a try (`connection lost and not back in 30 s`). On success: the new stream replaces the old
  one in place (video totals are summed), a new audio thread (new Opus decoder, new pacer, the output opened exactly as muted as the first), a new pad
  `Poller` (the new host session knows no pad, each arrives again), touch flag set again, decoder replaced only if the codec changed. The key frame: the
  control connect's first message is an IDR request and the host starts a new encode with one (SPEC control 1.6), and a new depacketizer asks again if needed.
  A reconnect is counted when the first picture of the new stream is presented; `lost_ms` runs from the last picture before to that one.
- Keys and pads held at the drop: SPEC input ("at session end the host releases any key still held"). The old session ends on the host when it hears our ENet
  disconnect, which the loop keeps sending on the old peer while it waits (`Control::try_disconnect`; ENet also drops everything queued on that peer), else
  by the host's own ping timeout (10 s). So a held key can stay down on the host for up to 10 s of a real outage; nothing we can do from here.
- The ENet peer: the old `Control` is kept (not reset) until the new stream is up, only to deliver that disconnect. Why it matters: SPEC says a second
  ANNOUNCE starts a second session and names "used only when no session is active" for resume; what the host answers to a `/resume` while the old session
  still lives is NOT in SPEC and not tested. If it refuses, tries fail until the disconnect lands or the host's 10 s timeout passes, well inside the 30 s.
- Automatic bitrate (`bitrate::Controller`, `play --bitrate auto`, OFF by default; a fixed bitrate takes none of this path). SPEC: no control message changes
  the bitrate of a running stream (control 1.7 table), it is only in RTSP ANNOUNCE (launch 9.2), and a resume runs RTSP again. So a step = the reopen
  above with another figure, asked for ahead of time (the old session is disconnected first, so the resume is not refused). Fed once a second with FEC repairs,
  frames lost after FEC and IDR requests of that second. Down (x0.7, to a multiple of 100) when 5 of the last 10 s lost a frame; up (x1.25) after 120 s with no
  loss at all, FEC repairs included; 240, 480 ... 960 s after a step up that had to be taken back within 60 s. At most one change per 20 s; never above the
  user's figure, never below 2000 (or the user's figure when lower); at most two steps down in a row without ten good seconds between (loss that does not
  depend on the rate, a bad radio link, must not walk the picture down to the floor). `--bitrate N --bitrate auto` = automatic with N as the ceiling.
- Statistics: `play::Stats::link` / `slot::Stats::link` (`reconnects`, `lost_ms`, `steps`, `step_ms`), `auto_kbps`; the stats overlay and `play`'s last line gain
  `reconnects 1 (3.2 s lost)` and `bitrate 7000 kbit/s (auto, 1 steps, 0.9 s)` only when there is something to say (default output unchanged).
- Limits. One stream's worth of blocking stays: swapping streams joins the old video and audio threads (up to about 0.2 s). A window closed during an outage
  that lasted over 10 s can still end with the old stream's "no video datagram" error. `--codec hevc` is not re-checked after a reopen. `quit_on_stop` still
  quits after every error exit, as before, but see "The quit at the end". HTTP and RTSP are TCP: on a dead link each try costs its connect timeout (5 s), so about 5 tries fit in
  30 s. The reconnect needs the app still running on the host; a host that restarted has nothing to resume and the stream ends.
- Unverified (all of it live): that the host accepts a resume right after a blackout and how long that takes; that a resumed session takes a new bitrate
  (NOTES "The Solinear slot" says it was never tried; test 3 checks the host's log for it); that `/api/apps/close` sends the termination message before
  the disconnect (test 2 fails with one reopen try if not); that the decoder takes the new stream's first key frame without a reset; whether the host pauses
  video AND control acknowledgements for 2 s in any normal situation; stock Sunshine.
- Tests: `reconnect.rs` and `bitrate.rs` unit tests (tables of events to actions, the classification, texts); `tests/reconnect.rs`: defaults, the relay's
  blackout switch offline (`common::Impair::blackout`, both directions), and three live ones, one at a time and never beside `--test lab` (same host and
  scratch folder): `reconnects_after_a_blackout` (control, video and audio through relays, `stream::open_via` / `slot::Extras::via`; all UDP dropped for
  3 s. TCP is NOT blacked out: HTTPS and RTSP go to the host directly, so the first resume try reaches a host that may still hold the old session; a
  real outage, where the tries themselves fail for a while, is not covered), `a_host_side_quit_ends_the_stream_without_a_reconnect`, `bitrate_auto_steps_down_under_loss` (needs `cargo build --release --examples`).
- After the review (still nothing live):
  - The quit at the end. `/cancel` ends whatever the host runs, ours or not. `play_session`'s quit is now `session::quit_ours`: `/serverinfo` first (both requests share the 4 s),
    `/cancel` only while `currentgame` is our app id; no answer = no quit, an Err. A reconnect that found the host without our app ends with the typed
    `stream::Lost::AppGone` and the quit is skipped without asking. This is on the default path too: every stream's end costs one more request. Every end of our own stream now goes through `session::quit_at_end` (Mac and Android play, `handshake`, `record`, the Windows slot path): `quit_ours`, and nothing at all when the stream ended with `Lost::Terminated` or `Lost::AppGone` (`session::host_ended`). `solclient quit <host>` still ends whatever runs (a person asking); `quit <host> --app <app>` uses `quit_ours`. A second device on the same app id cannot be told apart. A launch that timed out is quit through `quit_ours` too, a timed-out resume never is. A quit that fails (no answer, 599 or `cancel` 0 meaning we own nothing) is only a `quit: ` line on stderr: `quit_ours` treats 599 and `cancel` 0 as nothing to quit, and `quit_at_end` and the slot's `guarded` never turn a good run into an error. `record`, `handshake` and Android quit only after a launch that succeeded.
    `session::resume`'s own `/serverinfo` has a read timeout now (10 s; `serverinfo::fetch` has none).
  - Too many. `reconnect::Machine` ends the stream at the sixth loss within 5 minutes of five finished reconnects (`Action::TooMany`; bitrate steps do not
    count). A reopened stream that lived 10 s without a picture (a minimised window presents none, so no first picture ends the outage) counts as back:
    what it loses then is a new outage with its own 30 s, and the old one is counted to the moment it opened.
  - Lifetimes. One flag per `run`, set when `run_with` ends on any path (a drop guard, so `?` and a panic too). A reopen try checks it after the
    resume and after the open: a stream opened too late is finished there (disconnect sent). `Control` has a `Drop` that sends ENet's immediate
    disconnect unless one was asked or the peer is gone, so a `Stream` dropped anywhere (an error path, a result nobody reads) ends its host session.
  - A bare ENet disconnect (no termination message first). The review asked to pump 100 ms more for a late termination. Not done: it cannot arrive.
    rusty_enet 0.4.1 (`c/protocol.rs`, `enet_protocol_handle_disconnect` and the dispatch loop) empties the peer's queues the moment the disconnect command is read
    (`enet_peer_reset_queues`) and delivers queued packets only for a CONNECTED peer, so a termination that came in the same pass is dropped inside ENet. `Control::poll` marks the
    peer gone (no later wait on it). What keeps a host-side stop from becoming a resume is the `/serverinfo` check; a host that ends the SESSION but
    keeps the app running (below) is resumed.
  - Input over a reopen. Loss: keys, buttons and fingers are let go locally and the mouse capture is released; the host lets go of them when the old
    session ends. Bitrate step: the capture (and the system-key hook that lives with it) STAYS; moves made in that moment are dropped; if the reopen
    fails the capture is released like after a loss. Both: after the reopen the local "held" state is empty, so a key still physically down is sent
    again by its next auto-repeat (the key pressed last), while other held keys and mouse buttons stay up on the host until pressed again. While the
    stream is away nothing starts a capture (Ctrl+Alt+G, `Handle::set_mouse_capture(true)`, a first focus with `--capture-mouse`; `MouseCap::hold_off`);
    releasing still works. A request made then is forgotten, except an armed `--capture-mouse` that had not had its first focus yet after a step.
  - Bitrate: a step up that brings loss back within 60 s returns to the figure before it (not 0.7 x the raised one); every newly opened stream starts
    the controller's counts again, so nothing changes in the first 20 s after a reconnect. With `reconnect` off a step whose reopen fails ends the
    stream with that error (no retries). The cost of a step is "a short hitch", not measured yet.
  - Open host questions (need the live host): does Apollo rebuild its virtual display on every resume (then each reconnect and each bitrate step
    flickers the host's monitors, and the 5-in-5-minutes bound may be too loose); an app configured to quit when the client disconnects makes every
    reconnect end as `AppGone` (the disconnect we send first ends the app); a client kicked from the web UI (session ended, app left running) looks
    like a network loss unless the termination message arrives, and is resumed.

## Reference frame invalidation and colour range (offline only)

- Why: under loss the reference client skipped fewer pictures than we did (ours 102, theirs 72, at 1 percent) and we sent many IDR requests in a row. Cause found: the ANNOUNCE said `maxNumReferenceFrames:1`, and with 1 the host's encoder keeps one reference frame, so every unrecoverable loss costs a whole IDR frame (SPEC video 10). We also had no invalidation code.
- Now, OPT-IN like `--reconnect` and never run against a host: with `--rfi` (Windows and Mac `play`, `record`; Android option `rfi=1`; `StreamConfig::rfi`) and a DESCRIBE reply with `refPicInvalidation` the ANNOUNCE says 0 and a lost range of up to 3 frames (newest received minus first lost below 4) is repaired with one 0x0301 request (`Event::Invalidate`, `Control::request_rfi`). Never for AV1 for now (what an AV1 decoder's reference slots hold after discarded frames is unverified). The depacketizer then discards every frame until the host's first frame after it (frame type 5), or an IDR frame. Every other case stays the IDR path: no attribute, a longer range, a frame lost or unusable while waiting, no answer within 30 frames (`RFI_GIVE_UP`, a count and not a time so the offline tests are exact), an IDR frame not yet delivered, or the frame that shows the gap being an IDR frame itself (then no invalidation is sent; outside the RFI-eligible path, for example with RFI off, one IDR request still goes out, harmless). With RFI on, a Windows decode error no longer ends the session: an IDR frame is requested and frames are skipped until it comes. With it off, nothing differs from before except the colour range.
- The host side was read in its source (SPEC video 10 has the lines). Two things the model in `tests/loss.rs` shows and a live run must confirm: the host stretches the range to its newest frame, so on a path with a round trip of about 4 frames or more it answers an IDR frame whatever we ask (the saving is then only the client's request, not the key frame); and a request inside the last served range gets no type 5 frame at all, which the 30-frame bound covers. At 1 percent the loss model loses no frame for good (FEC rebuilds them), so the IDR against invalidation counts there are 0 and 0; at 10 percent on a short path 39 IDR requests become 40 invalidation requests and 8 percent fewer datagrams are sent (no key frames).
- Loss reasons: every IDR and invalidation request has a reason (`video::Why`: late-packet timer, next frame arrived, decoder, start of stream, recovery timeout), counted in `Stream::loss_reasons` (printed in the Android stats and the lab line) and, with `--loss-log` (Windows and Mac `play`), printed as one line to stderr with the frame, its shards got/data/parity/missing, the wait, and the time since the previous request; what is not known there is `?`. In practice a gap is always declared by the timer, since a later frame waits for an older one until `REORDER_WAIT`.
- Not verified without a live host: that the hardware decoders keep decoding across the frame-number gap of the discarded frames (H.264 has a frame counter, an HEVC or AV1 stream has none), and that the bigger reference buffer of a 0 announce does not cost the decoders latency. Without `--rfi` none of it runs.
- Colour: `--range full|limited` (Windows `play`, Mac `play`, Android option `range=`), default full. The ANNOUNCE sends `encoderCscMode` 3 (BT.709 full) or 2 (limited); 10-bit stays 4 (BT.2020 limited), because its picture path takes the range from the decoder. Windows: the video processor's stream colour space nominal range is 0-255 or 16-235 (`stream_colour_bits`; `PresentOpts::full_range`, off in the default so the recorded streams still look as they did). Mac: the decoder is asked for 420f or 420v pictures (`playargs::pixel_format`), Core Animation reads the range from that. Android: the codec is told `color-range` 1 or 2; the host's VUI already says which. A wrong range shows as washed-out or crushed blacks: the first live run must look at a black and a white area.

## Live runs of the newer features (lab host, muted, secondary monitor, view only)

- Reconnect, 3 s cut of all three UDP flows (TCP stayed direct): 1 reconnect, 1 try, 4012 ms from the last picture before to the first picture after, so about 1 s after the network returned.
- Host-side close of the app: the stream ended 11.3 s later with "host terminated the stream (code 0x80030023)", 0 reopen tries.
- `slot_start_stop`, 4 rounds, with the new quit that first asks what the host runs: stop and join 4.2 s with the quit, 0.16 s without.
- AV1 (`--codec av1`): 364 frames received, 363 decoded, 362 presented, 0 dropped, 0.24 ms average decode.
- 5.1: the host took the request and the output opened with 6 channels; the host was silent, so 0 packets were played. Speaker order is still a by-ear check (OWNER-TEST T20).
- Box art: the PNG came and checked out. The MAC over HTTPS was all zeros on this loopback-only host, so what `wake` saves is unverified.
- `reconnect` stays OFF by default until a long run shows no false reconnects. `--bitrate auto` has not run live.

## Host crash after pairing (cause proven, fixed by apollo-patches 0009)

- What it is: the lab host (Apollo v0.4.6 with our patches, `bin\apollo\sunshine.exe`; the installed Solinear ships the same file) dies with an access violation (0xc0000005, always fault offset 0x1a5c580, Windows Application log id 1000) at the end of a pairing that SUCCEEDS, about 1 s after the client's pair command starts. There is no timer: the "20 s after `POST /api/otp` / `POST /api/pin`" seen earlier was the remote client's own pairing arriving that much later. A lone web call does nothing.
- Cause (`src/nvhttp.cpp`, `clientpairingsecret`, success path): it erases the session from `map_id_sess` (lines 638-639), calls `add_authorized_client` (which saves the state file), then calls `remove_session(sess)` (line 647) on the erased entry, which hashes `sess.client.uniqueID` again. A use after erase.
- Stack, the same in all 10 crash dumps Windows kept (it keeps the last 10, from this week's crashes): `std::_Hash_bytes` (the offset) <- `unordered_map<string, pair_session_t>::erase(key)` <- `nvhttp::clientpairingsecret` <- `nvhttp::pair` <- the HTTP read handler. In every dump the string's pointer and length are the UTF-16 text `\sta` `te.j`: a piece of `E:\solinear-lab-host\state.json`, the path the save in between had just allocated in the freed entry.
- Why intermittent: it only faults when the heap hands the freed entry to that save; otherwise the stale string still hashes and nothing happens. Old binary, 20 pairings alternating PIN and OTP: 2 of 10 crashed when every pairing got a freshly started host, 3 of 10 on a host kept running (0 of 4 first pairings of a process, 3 of 6 later ones). So a fresh host is not what made the Mac fail 3 of 3; why it failed more often is not explained (too few runs to call it a different rate).
- Fix: patch 0009 deletes the early erase, so the session is erased once, at the end. In the fixed binary `clientpairingsecret` has one hashtable call, after `add_authorized_client` (the old one has three). Fixed binary: 30 of 30 pairings without a crash (15 on one host process, 15 each on a fresh one, PIN and OTP alternating), a 6 s muted view-only stream after each presented 299 to 313 pictures, no new id 1000 event, no new dump. Upstream Apollo master (`adc5c5a`) still has the bug.
- Patch 0010 fixes the same kind of bug in `pin()`: a PIN posted again for a session still waiting (in our runs: the right PIN after a wrong one) makes `getservercert` fail and erase the session, and `pin()` went on to use it. Fixed binary: 10 double posts (5 took that path, by the "Out of order call to getservercert" warning), no crash. Not tried on the old binary.
- The fixed build is in `E:\solinear-build\apollo-fix\out\` (start it with `run-fixed.ps1 start` there); `bin\apollo` and the installed Solinear still have the old one.
- Local tests live with it by retrying (`pair_with_retry`). A remote client cannot: a Mac on the LAN got its PIN accepted, the host died before the last pairing steps, the Mac saved no host certificate. 3 of 3 attempts that day; 3 of 6 pairings failed the same way in earlier head-to-head runs.
- The one-time password is made with `POST /api/otp` and a JSON body `{"passphrase":..,"deviceName":..}` on the web UI port, after `/api/login`; the answer carries the 4-digit `otp`, good for one pairing within 3 minutes. (A GET gives 404.) `pair --otp` works end to end (14 of 14 on the fixed host).
- The LAN test used our own forwarder on the PC's LAN address (TCP 63984, 63989, 64010 and UDP 63998 to 64000 to the loopback host, one allowed peer); the lab host's config and the firewall were not changed.

## Leaving the stream, first-frame line, Mac window size (Solinear's experimental mode)
- With `--send-input` Esc is an ordinary key and goes to the host (`Capture::esc_closes`, Windows `win::capture` and Mac `macinput`); without it Esc closes as before. Ctrl+Alt+Shift+Q always leaves and its Q is never sent: Windows already had it (`shortcuts::Shortcut::Quit`, left Alt only so AltGr does not trigger it), the Mac got it (`shortcuts::is_leave`, either side of each modifier; Ctrl+Option+Shift+Q; without `--send-input` Esc and Cmd+Q also leave). Everything held is released on the host first (Windows `release_all` and `release_on_exit`, Mac `release_all` and the end-of-run release). Keys are by physical position (US key positions): on an AZERTY keyboard the chord uses the key that is labelled A. A start line `leave the stream: Ctrl+left Alt+Shift+Q` (Mac: `Ctrl+Option+Shift+Q`) is printed to stdout when input is on. The close button still ends the stream, exit 0.
- The Mac player now prints `first frame after N ms` (stderr, flushed at once) when the first picture is shown, from the same `stream::first_frame_line` the Windows player uses; N counts from the stream being up.
- Mac window size: `playargs::fit_points` fits the stream's shape into the screen's visible frame less the title bar, never larger than it, filling it at the stream's aspect (a small stream is scaled up), centred; also used with `--fullscreen`, so leaving fullscreen by the green button gives a sane window.
- `tests/play_options.rs` runs the binary with the option lists Solinear sends (stops at "no client identity", before network or window) on Windows and macOS. `--vsync` is a no-op on the Mac (documented in `playargs`), all other options are honoured.
- Unverified: the Mac parts (chord, Esc, first-frame line, window size) are compiled, linted and unit-tested only; no run on a real Mac.
- Stats overlay on both systems (for demo recordings): `play --overlay` or `SOLCLIENT_OVERLAY=1` starts it on (Windows: the same as `--stats`), Ctrl+Option+Shift+S (Mac, `macinput`, via `shortcuts::is_stats`) or Ctrl+left Alt+Shift+S (Windows, `Shortcut::Stats`) toggles it, never sent to the host. One text for both: `overlay::Rolls::text` / `overlay::text`. Numbers: incoming fps and bitrate from `Stream::video.stats()` (frames and bytes, differenced once a second by `overlay::Meter`), decoded and shown fps, decode, present, receive to present and host times from the rolling windows the play loop fills per picture only while the overlay is on; lost/dropped and FEC from the same stats. The round trip is ENet's own smoothed value for the control peer (`Control::rtt_ms`, `Peer::round_trip_time`: ENet times every reliable command, the 100 ms ping included, against its acknowledgement; no new packets or threads); whole milliseconds, 500 until the first acknowledgement; not unit-tested (needs a live peer), live check pending; `rtt ?` until ENet has a first acknowledgement (its round-trip variance is still 0), `<=1 ms` for 0 or 1. The Mac `present` figure is only the hand-off to the display layer (`window.show`), and `receive to present` stops there: no composition or vsync, so neither is like-for-like with the Windows `Present()` timings or another client's overlay. Ctrl+Option+S without Shift toggles the overlay on the Mac too (as Ctrl+Alt+S on Windows). The Mac line leaves out `dec` (it always equals `shown`). lost/dropped and FEC are totals since the start. Mac drawing: a `CALayer` box with a `CATextLayer` (Menlo 13 pt) above the video layer in `mac/present.rs`, set about once a second in a CATransaction with actions off, hidden when off; the box size is estimated from the text (7.9 pt a character, 16 pt a line), the position is set at each update (a window resize shows at the next one). The Mac Cargo features `CATextLayer`, `objc2-core-foundation` and `objc2-core-graphics` (quartz-core) and `objc2-core-graphics` (app-kit) were added: that pulls in `objc2-core-graphics` and `objc2-io-surface` as transitive crates. Unverified on a real Mac (compiled, linted and unit-tested only).
