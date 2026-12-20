# solclient on this PC: absolute numbers (the Moonlight comparison on this PC was dropped)

Date 2026-12-19. Client commit 966c30a, harness on the lab tip 8109639 (the harness changes are uncommitted). Host: the FIXED Apollo
build (`E:\solinear-build\apollo-fix\out\sunshine.exe`, the pairing-crash fix), lab state folder `E:\solinear-lab-host`, the same host build
for every cell. Everything on the SECONDARY monitor (1920x1080, 200 Hz, so every latency number moves in steps of 5 ms of display time),
muted (`--mute --volume 0`), view-only. No input could reach the host: the client is paired without input bits and solclient is run
without `--send-input` or `--system-keys`. Raw lines: `E:/solinear-build/tmp/h2h-results.txt` (the lines after `mark-f3-*`; the direct row and the connect table come from the `mark-final-*` blocks).

## What this file is, and is not

- **There is no Moonlight comparison from this PC.** It was dropped: Moonlight's window cannot be kept off the PRIMARY monitor. In 11 of
  11 Moonlight sessions the meter logged a Moonlight window on the primary (312,185 to 1608,824). Three start methods were tried to stop
  it (SDL window-position variable, STARTUPINFO position, STARTUPINFO minimised start): two still showed it (for about 0 to 119 ms, a
  lower bound from window events), the minimised start produced no stream at all. The comparison moves to the Mac.
- **No "better than Moonlight" claim is made anywhere from this PC's data.** The round-1 Moonlight numbers and every earlier head-to-head
  table are superseded and not reused; runs with unequal settings or on a loaded PC are not comparable.
- Do not type or click while a run is going (Moonlight took the focus when it started; the note stands for the Mac).
- Limits: this is NOT a congestion test (the relay applies a fixed delay, jitter and loss; it never limits the rate or queues); jitter is
  FIFO (no reordering); the host's audio load can differ between blocks; "latency" is host frame to picture readable in the client's window
  as the DXGI meter sees it, not input-to-photon; the relayed numbers have the relay's measured added delay subtracted (shown per cell).
- **Loss cells are "before RFI":** the client sends `maxNumReferenceFrames` 1, so the host can repair loss only with IDR frames; reference-frame
  invalidation is being built elsewhere and is not in the client measured here.

## Results (solclient only, n=5 per cell, median and range; nothing discarded in these cells)

20 s per session. "Time to display" counts every host frame (a skipped picture is late until the next shown one). Relay-added delay (measured, subtracted): loopback relay 0.56 ms, good 43.97 ms, average 71.15 ms, bad Wi-Fi 105.2 ms.
Loss at the relay (video datagrams, from the counters): good about 0.1 %, average about 1 %, bad Wi-Fi about 4 %.

| Cell | time to display, every frame, median (ms) | 90th pct (ms) | first-appearance latency (ms) | skipped per 1000 (old rule, VOID) | freezes >100 ms per session | longest freeze (ms) |
|---|---|---|---|---|---|---|
| direct, no relay | 8.73 (8.65 to 9.19) | 18.55 (18.45 to 18.67) | 5.63 (5.59 to 5.96) | 0.0 (0.0 to 2.5) | 0 | 0 |
| relay, no impairment | 10.03 (9.21 to 10.15) | 18.86 (18.76 to 18.95) | 6.04 (5.91 to 6.10) | 0.0 (0.0 to 0.8) | 0 | 0 |
| good internet (40 ms, jitter 5, loss 0.1 %) | 11.64 (11.57 to 11.68) | 16.61 (16.56 to 16.66) | 7.75 (7.72 to 7.80) | 0.0 (0.0 to 1.7) | 0 | 0 |
| average (60 ms, jitter 15, loss 1 %) | 14.67 (14.61 to 14.70) | 20.43 (20.17 to 20.59) | 9.45 (9.20 to 9.60) | 133 (128 to 142) | 0 | 0 |
| bad Wi-Fi (80 ms, jitter 30, bursty loss 4 %) | 31.6 (23.9 to 81.0) | 616 (217 to 809) | 9.92 (9.83 to 10.58) | 10 (7.5 to 18) | 28 (25 to 41) | 1284 (290 to 1332) |

Reading it: relayed with no impairment the median is 10.03 ms against 8.73 ms direct, a gap of 1.3 ms. At bad Wi-Fi the picture is late and
stalls: about 28 freezes over 100 ms per 20 s session, the longest 0.3 to 1.3 s, the picture frozen 54 % of the time and about 596 of 1200
pictures shown, and the host sends about twice the datagrams (about 21 000 against 10 500: repair frames). Unshaped health sessions before
every block were fine. Echo checksum reads that failed ("echo bad") were 0 % where measured, except sessions that had an outage with the overlay up (below).

**The skipped column is void.** It was measured with the old skip rule, which counted a jump of the pattern time between two readable
pictures even when pictures that could not be read lay between them. The client's own counters contradict the 133 per 1000 on the average
profile: in the 20 minute soak 72 659 pictures were presented of 72 669 received, and 1200 of 1200 pictures were shown per 20 s. The rule is
fixed (`skipped_count` in `tests/h2h.rs`, unit-tested); the cells have not been rerun, so there is no valid skipped figure yet.

Connect time, process start to first readable picture, n=5 each, direct (no relay):

| Case | median (ms) | range (ms) |
|---|---|---|
| fresh launch | 1406 | 1403 to 3063 (the first of the batch is the slow one) |
| launch right after a quit (the first client quits at its end; not a resume of a cut stream) | 6218 | 5903 to 6298 |

(Through the relay, a resume took 439 to 476 ms in the 5-run proof (3 resumes: 456, 439, 476 ms). The 6218 ms is a different case, a
launch right after a quit; it was measured once as a batch and is reported as measured, not explained.)

Cuts of the whole path (both directions, all three UDP flows), average profile, time from the end of the cut to the first new picture. Numbers
after the change "keep the old stream open on silence" (`reconnect::RESUME_AFTER_MS` 6 s; the first version of this table, 2 s, is replaced), solclient
only, n=5 each (median, range). One session holds four cuts of 1, 3, 5 and 10 s, the first at 8 s of the first picture, each next 15 s after the one
before ended (`H2H_CUTS=1,3,5,10`); raw lines: `E:/solinear-build/tmp/h2h-rcwait.txt`.

| Cut | with `--reconnect` | without `--reconnect` |
|---|---|---|
| 1 s | 242 ms (231 to 254), 5 of 5 | 240 ms (228 to 250), 5 of 5 |
| 3 s | 249 ms (248 to 260), 5 of 5 | 242 ms (230 to 258), 5 of 5 |
| 5 s | 238 ms (233 to 263), 5 of 5 | 250 ms (245 to 254), 4 of 5 (one session ended 10 s after the cut with "no complete video frame for 10 seconds while datagrams arrive") |
| 10 s | 4314 ms (4269 to 4754), 5 of 5 | never: 0 of 5, the client exits with "no video datagram" (3 of 5 exit 63.7 to 64.2 s after the start of the session, one at 78.0 s; the fifth never reached the 10 s cut, it ended at 58.1 s with "no complete video frame") |

Cuts of 7, 8 and 9 s with `--reconnect` (n=5 each, one session of three cuts, `H2H_CUTS=7,8,9`): medians 1317 ms (1307 to 1548), 2410 ms (2262 to 2609)
and 1440 ms (1260 to 1585), 5 of 5 recovered each; the resume won all 15 times. The path "the old stream returns and the resume is cancelled"
never ran live: the harness resume goes over unshaped TCP, so the host has already replaced the old session at 6 s and the old video stops; a real cut
stops TCP too, so that path is covered by unit tests only.

Before this change the 3 s cut with `--reconnect` took 1589 ms (1525 to 1604) against 247 ms without, and the 10 s cut 3639 ms; now `--reconnect` is
no slower than plain on cuts under 6 s (the old stream simply carries on, no new session) and is the only one that survives a 10 s cut. The 10 s
cut costs about 0.7 s more than before because the resume now starts 6 s into the cut, not 2 s, and its control connection is only answered
after the path returns. Longest freeze with `--reconnect`: about 14.2 to 14.7 s (the 10 s cut plus the time to the first picture), without: to
the end of the run.

"Echo bad" (the meter's share of echo barcode reads whose checksum failed): 0.28 in the old `--reconnect` cut sessions, now 0.09 to 0.10 with
`--reconnect` and 0.00 without. It is not corrupt pictures after a resume: the meter reads the barcode strip at the top of the window, and while
the stream is away the player draws its "connection lost: reconnecting" overlay over the last picture, which covers the strip. The share equals
the time the overlay is up (the outage, from the 6 s silence to the first new picture, about 8 s of an 87 s session) and is 0 in every session
that had no outage. A harness artifact, not a picture error.

20 minute soak (solclient `--reconnect`, average profile, one session): 71 998 pictures shown, 3599 to 3601 new pictures every minute,
0 freezes over 100 ms, client frames received 72 669, dropped 0, decoded 72 660, presented 72 659, FEC recovered 2550. First-appearance
latency 80.7 ms mean including the relay's 71 ms. The sampled client memory
column (8 to 996 KB per sample) shows no growth trend but its unit is unclear, so no memory claim is made. A 20 minute soak is one session;
a longer one would take 20 minutes per session more.

The relay's own cost (zero-impairment proof, 60 s each, direct against relayed, n=2 each; it predates the load check): time to display
8.8 ms direct, 8.96 to 9.95 ms relayed; no freezes (its skipped figures used the old rule and are void). The current gap, from the cells
above, is 1.3 ms (10.03 against 8.73 ms). Release lateness median 0.58 ms, 99th percentile 1.1 ms.

## Failures, discards, what was not run

- **The relayed sessions failed earlier in the day** ("control connect timed out", 10 sessions NO DATA). The cause was the relay's address
  layout (it bound 127.0.0.1 next to the host's own sockets); with the relays on 127.0.0.2 and the host at 127.0.0.1 a 5-run proof
  (fresh and resume) and all cells above passed. The old "not reproduced" wording is replaced by this. The sessions of that failed try
  stay in the raw file and are not in the tables.
- LOADED: one false alarm (two idle python processes matched the process list; the rule was changed and the block rerun). In the cells above:
  0 LOADED, 0 primary-monitor rectangles, 0 NO DATA. Quiet CPU: mean 17 to 20 %, highest 5 s average up to 29 %; the 50 % limit is kept.
- Not run: any Moonlight cell; loss cells with refs 0 / RFI (after RFI); reordering jitter; a rate-limited (congested) path.

## Mac run (`h2h_lan`): solclient and Moonlight on a Mac through this PC's relay

The PC side of the Mac script's plan. The Mac is the client; this PC only shapes the path and counts. Moonlight on the Mac gets the same path, seeds and start times as solclient. The two are compared on the same counted window (below), not on whole-slot totals: solclient ends itself at `secs`, Moonlight is stopped by the script at `secs + 10`, so their whole-slot bytes differ by construction.

**Path.** The Mac goes to `<pc-lan-ip>`. The only LAN listener is the Python forwarder `lanfwd.py <pc-lan-ip> <mac-ip> 127.0.0.2`, which has an existing firewall rule: no firewall change, this test binds nothing on the LAN. It listens only on TCP 63984, 63989, 64010 and UDP 63998, 63999, 64000, for the one allowed peer, and no other port (the web UI 63990 is not among them). Its TCP goes to the lab host at 127.0.0.1 (not shaped). Its UDP goes to 127.0.0.2, where this test's three `ShapedRelay`s listen; they send to the host at 127.0.0.1 and the host's replies take the same way back. The relays are on 127.0.0.2 only (the test refuses any other address): the host keeps its wildcard UDP sockets and the relays bind the same port numbers on one specific address, which wins the datagram; relays on 127.0.0.1 with the host reached at 127.0.0.2 is the layout that fails. Both directions of all three flows are shaped, one relay set per slot. The forwarder is started once, before the driver, and stopped by its pid after.

**Host config.** None to change if the lab host holds its UDP ports on the wildcard address, as it did in the loopback try (check with `netstat -ano -p UDP` while a session streams: video, control and audio ports on `0.0.0.0`).

**Run.**
1. Build once: `cargo test --release --test h2h --no-run` in `client/`; note the exe path it prints.
2. Start the lab host (`run-fixed.ps1 start`), set the paired Mac clients view-only, start the moving picture on the secondary monitor, then the forwarder: `python -I lanfwd.py <pc-lan-ip> <mac-ip> 127.0.0.2` (in the background; its `forwarding ...` line says what it listens on, and it prints a `udp flow` line per client flow).
3. On the Mac: `h2h-mac.sh <pc-lan-ip> --dry-run --t0 <epoch> [--clients ...] [--cells ...]`; save the plan lines on this PC as `plan.csv` (header and `#` lines may stay). `t0` is unix seconds about 3 minutes ahead; the PC and Mac clocks must agree within about 2 s.
4. Check the schedule without touching anything: `H2H_LAN_PLAN=<plan.csv> H2H_LAN_DRY=1 <exe> h2h_lan --ignored --exact --nocapture`.
5. Start the driver: `H2H_LAN_PLAN=<plan.csv> <exe> h2h_lan --ignored --exact --nocapture` (`H2H_LAN_BIND` defaults to, and may only be, 127.0.0.2; it tries the three UDP ports once before anything starts, so a port held by an old run fails at once). It waits for each slot's time.
6. On the Mac: the same `h2h-mac.sh` line without `--dry-run`, same `--t0`, before the first slot's prepare time (start minus `pre_s`).

Per slot the driver, on the shared unix clock: at `start - pre_s` restarts the host if `fresh=1` (`run-fixed.ps1 stop`, `start`, waits for TCP 63989), logs in and closes the app; at `start - 3` logs the UDP ports the host holds (must be none) and starts the relays with the row's profile and `seed + flow index`; cuts the path `cut_at` seconds after the first host video datagram it saw, for `cut_len` seconds; at `start + secs + 20` stops the relays and appends two lines to `E:/solinear-build/tmp/h2h-lan-results.txt`. A slot more than 2 s late is skipped, as on the Mac. `relay_ok=NO` or `LOADED` makes that slot's run invalid for both clients. The driver closes the app at the end and leaves the host running; stop it with `run-fixed.ps1 stop`.

**The counted window.** `LAN WINDOW`: the figures to compare the clients by. The window starts at the slot's first host-to-client video datagram (the stand-in for the first picture) and lasts `LAN_WINDOW_S` = 40 s (`H2H_LAN_WINDOW_S` overrides it; a row whose `secs` is under 42 gets `secs - 2`, so a 35 s cell has a 33 s window, the same for both clients). Per flow (video, control, audio) it gives per-second rates: datagrams per second each way, loss percent each way (lost over arrived at the relay), bytes per second down, and `span_s`, the time between the start and end samples. The window is taken from the plan row, `min(LAN_WINDOW_S, secs - 2)` (solclient's timer starts a moment before the first video datagram, so `secs` itself would end it inside the window), never from how long a stream ran, so both clients get the same window (a client that stops early shows low rates). Samples are 250 ms apart: the end sample can be up to about 250 ms early, so rates divide by the real time between the two samples, and a window with no sample near its end gives no figure. The cut is timed from the same first datagram (`cut_at` seconds after it, `cut_len` long) and must end inside the window: the driver refuses a plan whose cut ends after the window. `LAN TOTALS` is the whole slot (counts, bytes, mean added delay, frames seen, video datagrams from the client after the cut ended); it is labelled as not comparable between clients and is there for checks only.

Loopback proof of the exact path (no LAN, no Mac): start `python -I lanfwd.py 127.0.0.3 127.0.0.1 127.0.0.2` and run the driver with `H2H_LAN_LOCAL=127.0.0.3` (or `1` for the relays directly at 127.0.0.2): the test starts the lab host, pairs a view-only `solclient-test`, and runs a muted local solclient (`--mute --volume 0 --monitor secondary`, no input) at that address for every `sol` row; the host is stopped at the end.
