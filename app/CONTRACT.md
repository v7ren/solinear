# Solinear Rust app: contract between the pieces

Rewrite of the Python app (`solinear/*.py`, still the reference for behaviour) as a Tauri 2 app.
The Python app keeps working until this one replaces it; never change `solinear/`.

```
app/
  ui/                 plain HTML/CSS/JS, no bundler, no npm. Tauri `withGlobalTauri: true`.
    index.html        main window (dark game-launcher look)
    toolbar.html      stream toolbar pill (transparent, always on top)
    style.css, app.js, toolbar.js, icons/*.svg
  src-tauri/          Rust crate `solinear`
    src/main.rs       Tauri setup, window creation, command registration
    src/store.rs      config.json in %APPDATA%\Solinear (Mac: ~/Library/Application Support/Solinear)
    src/quality.rs    port of quality.py (bitrate_kbps, fit, flags)
    src/keys.rs       KEYMAPS / keymap(client_os, host_is_mac)
    src/apollo.rs     sunshine.conf text, --creds, state.json repair + uniqueid pin, start/restart, watchdog
    src/agent.rs      host agent HTTP: /info /pair /cancel /action /keys /screen (validation is pure + tested)
    src/moonlight.rs  pair/list/stream argv building and process control
    src/net.rs        talks to the network helper (see below); trait so it can be faked in tests
    src/commands.rs   the Tauri commands below
  helper/             Go module `solinear-net` (tsnet), built separately to solinear-net(.exe)
```

## Tauri commands (UI -> Rust). All async, all return JSON.

| command | args | returns |
|---|---|---|
| `state` | - | `{signed_in, account, device_name, is_host, can_host, mac, missing: [str], error: str|null}` |
| `sign_in` | - | `{url}` (UI opens nothing itself; Rust opens the browser) |
| `switch_account` | - | `{url}`: logs the helper out and starts a new login |
| `set_hosting` | `{enabled: bool}` | state |
| `hosts` | - | `[{name, ip, os: "windows"|"mac", online, direct: bool, ms: num|null, screens: [{id, name, w, h, primary, x, y}], ai_control: bool}]` |
| `set_theme` | `{theme: ""|"light"|"dark"}` | settings (`theme`; `""` follows the system) |
| `settings` | - | `{quality: "auto"|"smoother"|"sharper", display_mode: "borderless"|"fullscreen"|"windowed", reverse_scroll, match_keys, ai_control, ai_shell}` |
| `save_settings` | same object | settings |
| `set_ai` | `{control: bool, shell: bool}` | settings (shell is only on with control) |
| `choose_inbox` | - | settings (`inbox`: where received files go; a folder picker) |
| `send_files` | `{ip, name, paths: [str]}` | `{ok, files}`; sends in the background (`transfer` events `{ip, done, total}`, toasts) |
| `pick_and_send` | `{ip, name, folder: bool}` | the OS picker, then send_files (`{ok: false}` if cancelled) |
| `activity` | - | this PC's last 50 activity entries `[{t, kind, who, detail}]`, newest first |
| `play` | `{ip, name, screen: str|null}` | `{ok, error: str|null}` |

Events Rust -> UI: `toast` (string), `state-changed` (no payload: call `state` again).

Toolbar window (`toolbar.html`, label `toolbar`), commands:

| command | args | effect |
|---|---|---|
| `toolbar_info` | - | `{name, ip, os, screens, current_screen, opts: {quality, size, fps, hdr, display_mode}}` |
| `toolbar_combo` | `{key: "x"|"m"|"s"|"q"}` | presses Ctrl+Alt+Shift+key (Mac: Ctrl+Option+Shift) into the stream window |
| `toolbar_switch_screen` | `{id}` | host captures that screen (reconnects if needed) |
| `toolbar_reconnect` | `{quality?, size?, fps?, hdr?, display_mode?}` | restarts the stream with new options |
| `toolbar_action` | `{name: lock|signout|restart|shutdown|explorer|taskmgr|control}` | host action via agent |
| `toolbar_end` | - | ends the stream |
| `toolbar_drag_end` | `{x, y}` | remember position |

Event Rust -> toolbar: `gaming-mode` (bool) so the button state follows Ctrl+Alt+Shift+M.

## Host agent HTTP (unchanged from Python except /screen)

Same JSON bodies and status codes as `solinear/host.py` `make_handler` (400 bad input, 403 not owner).
New: `POST /screen {"id": "\\\\.\\DISPLAY2"}` -> sets `output_name` in sunshine.conf and restarts Apollo if it
changed -> `{"status": true, "restarted": bool}`. `/info.screens[].id` is the Apollo `output_name`
(Windows `\\.\DISPLAYn` as printed by `bin/apollo/tools/dxgi-info.exe`; Mac: CGDirectDisplayID).
On Windows the host writes that screen's device_id GUID (from the last display list in apollo.log) as
`output_name` in sunshine.conf, because Apollo matches the GUID, not the name; no GUID known: the name.

The owner check: the caller's Tailscale login must equal the host's own login (case-insensitive). The agent
listens on `127.0.0.1:57980` only; the helper's tailnet proxy sets `X-Solinear-Login` and `X-Solinear-Secret`, and
the login counts only when the secret matches this run's random one. The proxy also sets `X-Solinear-Device` (the caller's device name) and only lets the owner and listed guests through. Loopback alone is never trusted.

Older (Python) hosts: `/info` screens have no `id`. The app gives them `#<n>` (main screen first) and switches
those live with Ctrl+Alt+Shift+F<n+1> once Moonlight's log shows the first video packet.

Moonlight runs with its own portable folder (`<data dir>/moonlight`), `mdns=false`, and learned host
addresses cleared before each run, so it streams through the helper's `[::1]` forwarder.

Experimental, off by default (Settings, next to Beta updates): config key `experimental_solclient` (bool, in the settings object) is set with the command `set_experimental_client` `{ on }`. When on, pairing, the paired check and streaming use Solinear's own client (solclient) instead of Moonlight, with its identity in `<data dir>/solclient`; it is paired with the host as `<hostname> solclient`, so it and Moonlight do not un-pair each other.
The hidden key `experimental_client` only overrides the path of the binary (unset or `bundled` = the one shipped with the app: `bin/solclient/solclient.exe` on Windows, `Contents/MacOS/solclient` on the Mac). The hidden key `experimental_client_input` (default `true`) set to `false` starts the client view-only.
`experimental_client_args` (hidden, lab only): an array of strings appended to solclient's `play` arguments (for example `["--mute","--volume","0","--monitor","secondary"]` for muted test runs); ignored in Moonlight mode.
Fallback, per Play: binary missing, pairing failed, a non-zero exit, or no first picture within 45 s -> Moonlight for that Play, with a toast; the next Play tries solclient again. It ignores HDR, reverse scroll, the audio picks, frame pacing and the Alt+Tab remap. End, Esc and closing the window return to the device list at once (solclient prints `stream ended` once its window is closed; its host quit, ~11 s, finishes in the background); any Play waits for it, whatever the host, because the helper has one forwarder ("Ending the previous session…"). solclient also prints `session started` once the host runs its session; a fallback to Moonlight quits only then, and waits for that quit. No host API changed.
Its toolbar can't yet do fullscreen, stats, gaming mode or a live screen switch (they answer with an error).

## Ports
Apollo base 57989 (HTTPS 57984, web 57990, RTSP 58010 TCP; video 57998, control 57999, audio 58000 UDP).
Agent 57980. Use other ports in tests: a Python Solinear is live on this PC on these ports.

## UI requests (added by the UI agent)

| command | args | effect |
|---|---|---|
| `toolbar_resize` | `{w, h}` (CSS px) | resize the toolbar window to fit its content; called on load and whenever a menu opens, closes or changes view (pill only is about 245x50, with a menu about 280x220-350). Keep the top-left corner fixed. |

UI assumptions: `toolbar_reconnect.size` is `"WxH"` (e.g. `"1920x1080"`) or null for "match this screen"; `fps` is a number or null; `toolbar_info.screens[].id` / `current_screen` are the same ids as `hosts[].screens[].id`. `play.screen` is null when the host has one screen. `toolbar_drag_end` is sent with `window.screenX/Y` after a drag.

## Network helper (`helper/`, binary `solinear-net`)

Embeds Tailscale (tsnet): Solinear gets its own login and tailnet, no adapter, no admin rights, independent of
any Tailscale the user runs. Go module, one file `main.go` (+ `main_test.go`); build: `go build -ldflags="-s -w" -o solinear-net.exe .`

Flags: `--state <dir>` (required, tsnet state), `--token <secret>` (required), `--hostname <name>`,
`--control 127.0.0.1:<port>` (local API; `:0` picks one and logs it to stderr), `--login-server <url>` (Headscale),
`--port 41643` (tsnet UDP port). Logs to stderr. Exits when stdin closes (spawn it with a piped stdin and drop the pipe on exit).

Service mode, `--service <dir>` (Windows, `docs/plan-always-reachable.md`): state in `<dir>\state`, control port and
a fresh token in `<dir>\attach\attach.json` (`{control, token}`), hosting remembered across restarts. Two extra
requests: `GET /attach` (never ends; while open, tailnet agent requests go to the app, else a standby agent answers)
and `POST /standby {info}` (the standby agent's `/info`; 409 when not hosting). Run from a console it exits when
stdin closes.

Every control request needs `Authorization: Bearer <token>`, else 401. Errors: `{"error": str}` with 4xx/5xx.

| request | response |
|---|---|
| `GET /status` | `{state: "NeedsLogin"\|"Starting"\|"Running", auth_url: str\|null, self: {name, ip, login}\|null, peers: [{name, ip, online, os, shared: bool, owner?: str, direct: bool, relay: str\|null, relay_name: str\|null}]}` (`relay` = DERP region code and `relay_name` its long name, e.g. "hkg" / "Hong Kong", only while the path is relayed; a client must accept helpers without these three) (`shared: true, owner: <login>` = another account's machine shared into this one, shown to a guest as "Shared with you"; `self` only when Running; `ip` = first 100.x IPv4; peers sorted by name) |
| `POST /login` | `{auth_url}`: starts interactive login if not Running (waits up to ~10s for the URL); `null` if already Running |
| `POST /logout` | `{ok: true}`; also stops host and connect forwarding. Call `/login` afterwards for another account |
| `GET /whois?ip=` | `{login: str\|null}` |
| `GET /ping?ip=` | `{direct: bool, ms: num\|null, relay: str\|null, relay_name: str\|null}` (disco ping, 5s timeout; failure gives `false, null, null, null`; `relay`/`relay_name` as in `/status`, set only when relayed; older helpers omit them) |
| `POST /host {enabled, owner, agent, secret}` | `{ok: true}`. Enabled: listens on the tailnet on TCP 57984/57989/57990/58010 and UDP 57998/57999/58000/58002, forwarding each to `127.0.0.1:<same port>`; peers whose login is not `owner` (case-insensitive; whois cached 60s per IP) are dropped. Also tailnet TCP 57980 = reverse proxy to `agent` (`host:port`) that deletes incoming `X-Solinear-*` headers and sets `X-Solinear-Login` (caller login, or empty) and `X-Solinear-Secret`. Non-owners are NOT blocked there: the agent decides (403). UDP: one local socket per remote ip:port, 60s idle timeout. `enabled:false` closes everything. Fails (500) if not on the tailnet yet or a port is taken |
| `POST /guests {guests: [{login, expires, admit}]}` | `{ok: true}`: who from other accounts may reach this host (replaces the list; also kept across `/host`). The agent gate (`policy.allowCall`) lets the owner and these guests reach the agent; any other signed-in account gets 403, except exactly `POST /pair-code` (a pairing-code try, see Guests), which is passed on for the host app to judge. `expires` unix s (0 = never); `admit` unix s until which the guest may reach the streaming ports (0 = not now). A listed, unexpired guest may reach the agent (TCP 57980); the streaming ports (TCP 57984/57989/58010, UDP) only while `admit` is in the future; never TCP 57990 (the server's settings page, owner only). Everyone else from another account is dropped as before (agent port: 403) |
| `POST /connect {ip}` | `{ok: true, id: num}`: client side. Listens on `[::1]` (IPv6 only, so a local Apollo holding the IPv4 ports does not clash) on the same TCP/UDP ports and forwards over the tailnet to `<ip>:<same port>`. Replaces the previous target. Point Moonlight at `[::1]:57989` |
| `POST /disconnect {id?}` | `{ok: true}`; with `id` (from `/connect`) only if that is still the current one |
| `POST /netchange {rebind: bool}` | `{ok: true}`: look at the network and for paths again now; `rebind` when the phone moved to another network, not for a new address on the same one |
| `ANY /peer/<ip>/agent/<path...>` | proxies method, query, body and Content-Type to `http://<ip>:57980/<path>` through tsnet, 75s timeout (a guest's first call waits up to 60 s for the owner) (a host restarting its server takes up to 20s); returns the agent's status and body (502 `{error}` if unreachable) |

## AI control

A host whose owner turned on This PC → AI control answers `POST /ai/screenshot`, `/ai/act` and (with "also run
commands") `/ai/run` on its agent, to the owner's account only (agent.rs; the work is in control.rs). On the
controlling device, `solinear mcp` is an MCP server over stdio with the tools `list_hosts`, `screenshot`, `act` and
`run`, plus the tools below; it reaches hosts through the running Solinear (control.json in its data folder). This PC → Connect an AI adds it to Claude Code:
`claude mcp add --scope user solinear -- "C:\Program Files\Solinear\solinear.exe" mcp` (on a Mac:
`/Applications/Solinear.app/Contents/MacOS/solinear`).

Host endpoints added (all `POST /ai/<op>`, owner only, behind `ai_control`; the three marked * also need `ai_shell`):
`zoom {x,y,w,h}` (screenshot pixels) -> a crop like `screenshot`; `job/start {command, timeout_s <= 1800}`* -> `{id}`;
`job/poll {id}`* -> `{done, exit_code, stdout_tail, stderr_tail, timed_out}` (jobs live in memory, output capped like `run`;
an id the app doesn't know, e.g. after a restart, gives `{done: true, lost: true}`); `run`*; `ui/tree {max_depth?, window?}` ->
`{count, elements: [{id, role, name, x, y, w, h}]}` (front window's accessibility tree: Windows UI Automation, Mac System
Events; bounds in screenshot pixels; ids are the walk order, good until the window changes); `ui/find {text, window?}` ->
`{count, matches}`; `ui/click {id | name, role?, window?}` and `ui/type {id | name, role?, text, window?}` click the
element's middle (then type). `screenshot` also returns `scale` (screen pixels per screenshot pixel), `screen_width`,
`screen_height`. `ai_hosts` (app control endpoint) now lists every known host with `online`; the MCP side skips the offline
and AI-off ones with a reason. `agent.rs` AI_OPS / SHELL_OPS and `ai_call` hold the allowlist.

MCP tools added: `run` takes `hosts` (names or `"all"`) and fans out in parallel; `run_all {command, hosts?, timeout_s?}`
(jobs, waits ~50 s); `job_status {host, id}`; `find_file {name, hosts?}` (fixed per-OS search); `ui_tree`, `ui_click`,
`ui_type`, `ui_find`, `wait_for {text, timeout_s}`, `zoom`. Fleet calls return `{summary, results: [{host, ip, status:
ok|failed|running|lost|skipped, exit_code, stdout, stderr, error|reason, job_id}]}`. Approval (item 20) is enforced on the host; see "Ask my phone first" below. Mac accessibility tree is not compiled or run yet.

## Remote input (item 18)

`POST /input {events: [...]}` on the host agent: owner only (same login check), not behind the AI switch. At most 256
events, applied in order: `{"t":"move","dx","dy"}` (relative px, |v| <= 5000), `{"t":"button","b":"left|right|middle","down"}`,
`{"t":"scroll","dy"}` (notches, + = up, |v| <= 100), `{"t":"key","vk","down"}` (Windows virtual key 8..254). Reply `200 {ok:true}`
or `400 {error}`. Keys and buttons still held 2 s after the last request are released by the host (input.rs); an empty
`events` list is a keepalive. Windows sends scan codes (+ extended flag); a Mac host maps VK to Mac keycodes (Win = Command,
Win+Space = Ctrl+Space) and posts CoreGraphics events (control.rs, uncompiled until a Mac builds it; AI `act` uses it too).
`/info` says `"input": 1`.

Smooth, ordered input: a request may add `sid` (string, at most 64 chars, random per pad session) and `seq` (integer, 1, 2, 3...
per session). The phone keeps up to 3 requests in flight and sends every ~8 ms while there is input. The host applies a
session's batches in seq order: an early batch waits up to 50 ms for the missing one, then is applied anyway; a batch with
`seq` at or below the last applied one is dropped (still answered `200`). A bad `seq`/`sid` is `400`. Requests without `seq`
(older phones) are applied in arrival order. The reply comes once the events are queued; a worker thread injects them. A
move bigger than 3 px is split into 4 sub-moves 3 ms apart (the parts add up exactly), and a key, button or scroll after a
move waits until that move's last part is applied. The helper keeps 8 idle connections per host on the phone-to-host path
(phone helper -> host helper -> agent loopback), so 3 parallel requests reuse connections.

## Clipboard and files

Every host agent also answers its owner's other devices on `POST /clip/get` (`{text}`), `/clip/set` (`{text}`) and
`/file/put` (one chunk of a file: `{id, path, offset, data (base64, at most 512 KB), last}`; the last chunk of a
batch adds `from` and `batch_done`). `/info` says `"share": 1`. Files land in the receiver's Settings → Files
folder, under the sender's relative path, never outside it and never over an existing file (files.rs). While
streaming, the client keeps both clipboards' text the same (commands.rs: clip_loop).

`POST /open` (`{url}`, owner only, never a guest) is the phone's "Send to my PC" for a link: an http(s) address,
opened in the default browser only if "Open links sent from my phone" is on (default off). Answers `{opened: bool}`;
the phone puts the link on the clipboard with `/clip/set` first.

`GET /peek` (owner only: guests get 403; not behind the AI-control switch) is the phone's "Peek": one still picture of
the screen being streamed (else the main screen) without starting a stream. Answers `{image (base64 JPEG), mime:
"image/jpeg", width, height}`, at most 1280 px wide, quality 70 (about 100 KB, under the helper's 1 MB relay limit);
409 `{error: "locked"}` if the capture fails (a locked screen or secure desktop; on a Mac, missing Screen Recording permission); 500 `{error}` otherwise. Nothing is stored. No privacy setting forbids it (blackout and lock only apply to
streams).

`GET /wallpaper` (owner only: a guest, another account or an unknown caller gets 403, from the helper's gate
(`policy.allowCall` in helper/node/node.go) and again from the agent) is this computer's desktop wallpaper for the
device cards of the owner's other devices (desktop app and phone). Answers `200`, `Content-Type: image/jpeg`, header
`X-Wallpaper-Id: <16 hex chars>` (a hash of the JPEG: a new id means a new picture) and the JPEG as the body: at most
480 px wide, quality 70, about 10 to 40 KB. `404 {error}` if there is none (a plain colour, a picture that can't be
read, or the host has not looked yet: it first looks when first asked, in the background). No query, no other
method. The helper's `GET /peer/<ip>/agent/wallpaper` hands the body, `Content-Type` and `X-Wallpaper-Id` through.
The host reads the picture from Windows (the wallpaper's path, else its `TranscodedWallpaper` copy; decoded with WIC)
or macOS (System Events' desktop picture, scaled with `sips`), keeps the JPEG in memory and looks at the source file
again at most every 3 minutes (wallpaper.rs). Nothing is logged and nobody is told: it is not the screen.
To fetch only when it changed: for the owner's devices (never a guest) `GET /info` also carries `"wallpaper"`: the
same id, `""` when the host knows it has none, absent while it has not looked or on an older build. The desktop
client keeps each own PC's last copy in `<data dir>/wallpapers/<ip>.jpg` (+ `.id`), so a PC that is asleep still
shows it; `hosts[].wallpaper` is the id of that copy (null: none) and the Tauri command `wallpaper {ip}` answers
`{id, url}` (a `data:` URL) or null. A PC shared by another account never gets one.

`GET /activity?since=<unix ms>&limit=<n>` (owner only: guests get 403) answers this PC's activity log (activity.rs) as a JSON
array of `{t (unix ms), kind, who, detail}`, newest first, only entries with `t > since` (default 0), at most `limit` (default 50, max 500). Kinds:
stream_start, stream_end (who = device, detail "owner" or "guest <login>"), guest_allow, guest_deny, guest_end,
file, link (scheme and host only), peek, agent, ai (the op only, never the command; not screenshots or polling), wake. Kept in `activity.jsonl`
in the app's data folder, at most 2000 lines (the oldest are dropped). The MCP tool `activity_since {host?, since?}`
reads it; the Tauri command `activity` (no args) gives the UI the last 50, newest first.

## Stream presence, privacy, Waker heartbeat (presence.rs, privacy.rs)

A hosting Solinear watches the streaming server's log (`apollo/apollo.log`, both Apollo and Sunshine) for
`CLIENT CONNECTED` / `CLIENT DISCONNECTED`: one stream starts at the first connection and ends 10 s after the
last disconnect (a restart of the server for a screen switch is not an end). Prep-command do/undo hooks were
not used: their undo only runs when the app is terminated, not when the client closes the stream, and Sunshine
passes no client name. The login is always the owner's (other accounts never reach the server); the device name
is `client` of `POST /session` ("A device" if the client never sent one).

`POST /session {blackout?: bool, lock?: bool, client?: str}` (owner only, answers `{status: true}`): call it just
before streaming. Applies to the next stream that starts within 5 min. Effective setting = the host's
`privacy_blackout` / `privacy_lock` OR the request. `POST /action {action: "sleep"}` is new (Windows
`SetSuspendState`, Mac `pmset sleepnow`). `/info` adds `"sleep": 1, "session": 1`.

On start: a system notification (and in-app toast) "<device> (<login>) is now streaming this PC|Mac" unless config
`notify_connect` is false (default true), the tray tooltip names the device, and with blackout every monitor is
covered by a black, click-through, always-on-top window excluded from capture (the stream still shows the real
desktop; the UAC/secure desktop and the lock screen are not covered). On end: covers removed, then the `lock`
action if lock is on (Windows LockWorkStation; Mac `pmset displaysleepnow`, which locks when "require password after
sleep" is on). A file received also raises the notification.

Waker heartbeat: while hosting, every 60 s (and at each stream start/end) `here <lan-ip> <host-name> [<client>]` goes to every
online tailnet peer named `solinear-waker*` (UDP 9); the LAN IP is the interface with the default route.
`bye sleep` (action `sleep`) or `bye off` (`shutdown`, `restart`) is sent first, waiting at most 4 s. Not sent:
a sleep or shutdown started on the PC itself (the Waker's ARP check covers it).

## Updates (updater.rs, release-windows.ps1, mac.yml)

Every desktop build has a build number: CI's run number on the Mac, `release-windows.ps1` (newest published build + 1) on
Windows, both as env `SOLINEAR_BUILD` at compile time. A build without one never updates itself. Releases are
pre-releases titled "Solinear for Mac|Windows · build N" (tags `mac-build`, `windows-build`; the notes are "What's
new"), assets `Solinear-mac.zip` / `Solinear-windows.msi`, each with `<name>.sig`: base64 ed25519 over the file's
bytes. The public key is the first non-`#` line of `src-tauri/update-key.pub` (compiled in; it ships as a
PLACEHOLDER that verifies nothing). Make a pair with `solinear sign --new <key file>`; sign with
`solinear sign <key file> <file>` (writes `<file>.sig`; the private key never goes in the repo, the Mac's CI signs
with the secret `UPDATE_SIGNING_KEY` and skips the `.sig` without it). A release without the `.sig`, a lower or equal
build, or a non-github.com URL is not offered; a download whose signature fails is deleted, not installed.

Beta channel: Settings > "Beta updates" (config `beta_updates`, off by default; command `set_beta_updates {enabled}` ->
settings). Beta releases are tags `mac-beta` / `windows-beta` (Android: `android-beta`), titled "Solinear for
Mac|Windows · beta · build N", same assets, same key. Both channels share one build-number sequence per platform:
`release-windows.ps1 -Beta` and `android-patches/release.ps1 -Beta` take max(regular, beta) + 1 (so does a regular
release), and the Mac's CI publishes `mac-beta` from pushes to the `beta` branch (same run number; a run never
publishes when either tag already has a newer build). With the switch off the app reads only the regular tag; with it
on it reads both and offers the higher build (the regular one on a tie; a missing or unusable beta release is skipped).
Turning it off keeps the installed build until a regular build is above it.

Commands: `update_check` -> `{current, available, beta (the available build is a beta), notes}`; `update_install` downloads, verifies, stops the streaming
server (Windows: the SolinearStream service too), starts the installer and quits (errors: streaming now, someone
streaming this host, bad signature, already updating); `update_progress` -> `{stage: "downloading"|"installing"|null,
done, total}`. Never mid-stream: refused while this app plays a stream (`session`) or presence.rs says someone streams
this host. The download goes to the app's own drive and is deleted afterwards. Windows: a hidden PowerShell waits for
Solinear to quit, runs `msiexec /i <msi> /passive /norestart` (the MSI upgrades in place), removes the download and
starts Solinear again (also when msiexec fails). Mac: the existing swap script, which also removes the download.

Host agent: `/info` adds `"build": N|null, "update": 1`; `POST /action {action: "update"}` (owner only) starts the
host's own updater with the same rules and answers `{status: true}` at once (409 `{error}` if streaming or already
current; a later failure shows as a toast on the host). The device list shows an amber build badge on a host behind
this app's newest known build and "Update this PC" in its menu.

## Ask my phone first (approve.rs, TODO item 20)

Host-side switch (`approve_ask` in config.json; `/info` has `"approve": 1` while on) and one enrolled approver
phone (`approver: {pubkey, device}`), changed only by Tauri commands in the Solinear window: `approve_state` ->
`{ask, approver: {device, fingerprint}|null, enrol: {device, fingerprint}|null, pending: [{id, kind, summary, from, expires_in}]}`,
`approve_set {ask}`, `approve_enrol {accept}` (the person at the PC accepts the phone that asked to enrol),
`approve_remove`, `approve_decide {id, allow}` (answer at the PC, no signature). Each returns the same state.

With the switch on, `/ai/run`, `/ai/job/start`, and the first AI op after 10 idle minutes (`kind: "session"`; `job/poll`
is never asked) are not run: the agent stores `{id, nonce, kind, op, body, summary, from}` for 60 s and answers
`202 {pending: id}` (429 with 16 waiting). Allow runs exactly the stored op and body, never anything re-sent. Expired = denied.
Agent endpoints (owner login, like all others):
- `POST /approve/enroll {pubkey, device}`: pubkey = base64 X.509 SubjectPublicKeyInfo DER of an EC P-256 key. `{waiting: true}` until
  the person at the PC confirms, then `{enrolled: true}`; poll it. The PC dialog shows the key's fingerprint (sha256 of the base64
  text, first 4 bytes as `AB12-CD34`); the phone shows the same.
- `GET /approve/wait?seen=id,id`: long poll (25 s) -> `{pending: [{id, nonce, kind, summary, from, expires_in}]}` of requests not in `seen`.
- `POST /approve/answer {id, allow, sig}`: sig = base64 DER ECDSA-SHA256 over the text `id|nonce|true` or `id|nonce|false` by the
  approver's key. 403 bad signature / no approver, 404 unknown, 409 already answered, 410 expired.
- `POST /approve/status {id}` -> `{state: pending|running|denied|expired|done, status?, result?}` (a finished result is handed over once).
MCP: `ai_op` sees `{pending}` and polls `approve_status` (control endpoint, every 2 s, up to 150 s), then returns the result or
"Denied" / "not approved in 60 s". A fleet call asks once per host (each host holds its own request). `ai_call` adds `from` (this device's name).

## Guests (item 4; guests.rs, paircode.rs, agent.rs, apollo.rs, presence.rs)

The owner shares the host machine with a friend's Tailscale account in Tailscale's own admin console (device
sharing; Solinear runs no server). Everything else is decided on the host. Config `guests: [{login (lower case),
name, perms: {view: true, input, clipboard, files}, expires (unix s | null), ask (default true)}]`; the host page
(This PC -> Guests) lists, adds (login, limits, 1 hour / 1 day / 1 week / no limit) and removes them, with a how-to
and a link to https://login.tailscale.com/admin/machines (`open_link`, that URL only). On a Mac host Sunshine has
no per-device limits: a guest always has full control and the UI says so.

Roles in the agent (`Agent::handle`): owner (login = the host's) does everything as before; a guest (listed and not
expired, `Hooks::guest`) may call only `guests::allowed`: `POST /pair`, `/cancel`, `/session`, and `/clip/get`,
`/clip/set` (perm clipboard), `/file/put` (perm files); `GET /info` is open. Everything else is 403 "Guests can't
do that": `/ai/*` (even with AI control on), run/jobs, `/input` (phone controller), `/action` (lock, sign out,
restart, shutdown, sleep, update, ...), `/keys`, `/screen`, hot corners. Anyone else: 403 as before (except `POST /pair-code`, below). A guest's
`/session` ignores `blackout` and `lock` (the host's own settings apply). `/pair` names the device
`guest:<login> / <device>` (device = `X-Solinear-Device`, cut to 40 characters), plus ` solclient` when the body's `name` ends with ` solclient` (solclient's pairing name, so its pairing and Moonlight's are two certificates). Only that suffix is taken from the body; login and device are the host's own. That name is the server's certificate name and carries the guest's
permissions. A guest's `/cancel` restarts the Windows server only when nobody is streaming.

Ask on connect: a guest's `POST /session` is the first call of every connection (the client sends it before
touching the streaming ports; `/pair` before it answers 403 "Ask to connect first"). With `ask` on it creates a
pending request (host: system notification, window to the front, dialog "<login> wants to stream this PC" Allow /
Deny, event `guest-request`, commands `guests` / `guest_answer`); no answer in 60 s (`ASK_WAIT`) is Deny (403).
Allowed = admitted for `ADMIT_SECS` (1 hour, never past `expires`); the host pushes the list to the helper
(`POST /guests`) before answering, so the ports open for them. With `ask` off the admission is immediate. The
admission ends with the stream (presence End) and guests ask again. The client calls `/session` a second time
after pairing: that applies the guest's permissions (below). Wait up to 75 s for this first call.

Limits (Windows, Apollo): `apollo::grant_all_perms` (runs on every owner `/keys`, at hosting start and on a
guest's `/session`) gives owner devices every permission and a `guest:` device only list+view+launch
(0x07000000) plus input (0x1F00) / clipboard (0x30000) / files (0xC0000) as allowed, never `server_cmd`; a
`guest:` certificate whose guest is gone is unpaired. Mac (Sunshine): no limits.

Expiry / Remove / End: every 2 s while hosting `guests_tick` drops expired guests (removed from config and the
helper, certificate unpaired, stream ended). `guest_remove(login)` does the same at once. The "now streaming"
popup names the guest ("<device> (guest <login>) is now streaming this PC"); the host window shows a bar with
End (`guest_end`: Windows `/api/clients/disconnect`, Mac unpair; admission revoked). Events: `guest-request`,
`guests-changed`, `guest-stream` ({login, client} | null).

Pairing code (paircode.rs; This PC -> Guests -> "Pairing code", Devices -> "Connect with a code"): instead of the
owner typing the friend's login, the friend types this PC's 9-digit code (shown "482 913 076") and the owner's password. The machine
must still be shared with their account in Tailscale first (the "Share…" button opens the machines page). Config
`pair_code: {on (default false), mode ("ask" default | "password"), code, link, salt, hash, rounds, perms: {input, clipboard, files}, expires_in (s | null,
default 1 day)}`: the password itself is never stored, only a random salt and SHA-256 iterated `rounds` (100 000)
times; a saved `code` that is not 9 digits (the 6-digit ones of older versions) is dropped on load and `guests` makes a new one;
`guests` answers `pair: {on, ask, code, link, has_password, perms, expires_in}` (never salt or hash). Commands:
`pair_code_set(on, ask, input, clipboard, files, expires_in)` (password mode without a password stays off; the UI
disables the switch until one is saved), `pair_code_password(password)` (6 to 128 characters), `pair_code_new()` (new random
code; the old one stops working, guests who joined stay, the wrong-try count starts over),
`pair_code_link(link)` (the owner's one reusable Tailscale share link, "" clears it).

Invite a friend: a share link is `https://login.tailscale.com/<path>`, exactly that scheme and host, at most 300
characters, path of `A-Z a-z 0-9 / - _ . ~ ? = & % +` (`paircode::invite_link`; checked when saved, loaded, parsed
and opened). With the switch on and a link saved, "Invite a friend" copies (in the UI's language):
`Stream my PC with Solinear:\n1. Open {link} and accept\n2. In Solinear: Devices → Connect with a code → {code}`
plus the line `I'll tell you the password.` in password mode. `pair_invite(text | null)` (null = the clipboard)
answers `{code, link}` (each may be null) from such a message, a bare code or a bare link: the first valid share
link, and 9 digits on one line (spaces allowed) outside any URL. `open_link` also opens a valid share link, nothing
else from a pasted text.

`POST /pair-code {code, password?}` on the host agent: the one call open to an account that is neither owner nor
guest (the helper's gate lets only this path through). The owner's login and callers without a login get 403.
Answers: 404 `{error: "no match"}` when the switch is off, no password is set (password mode) or the code is wrong
(one answer for all three, so nothing about this PC leaks); without `password`, 200 `{match: true, ask}` if the
code is this PC's; with it (any string in ask mode), 200 `{status: true}` = joined, 401 `{error: "wrong password",
left}`, 403 `{error: "denied"}`, 429 `{error: "locked", minutes, fresh}`. Mode "ask" ("Ask me each time"): no
password; the call waits on the same prompt as a guest's connect (`Gate::ask`, `guest-request`, `guest_answer`,
60 s, no answer = Deny); Allow joins them with `ask: true` (already admitted for this connection, later ones ask
again), Deny or no answer is 403 and counts like a wrong password, so prompts can't be spammed. 5 wrong passwords
or refusals (per code, all callers together, in memory) lock the code for 15 minutes; while locked a
matching code gets 429 and the password is not looked at. Wrong codes are not password failures, but after 20 of
them in 15 minutes every code is "no match" for the rest of that time. Hashes are compared in constant time.
Joined = the caller's login is saved as a guest (replacing an entry for the same login) with the defaults
(`perms`, full on a Mac; `expires` = now + `expires_in`) and `ask: false` (password mode), and pushed to the helper
before the answer. Activity log: `pair_ok`, `pair_fail` (wrong password), `pair_deny`, `pair_lock`; never the password, never wrong codes.

Guest side: `pair_connect(code, password, skip)` asks every online `shared` peer (never the user's own tailnet) through
`/peer/<ip>/agent/pair-code`: first the code alone, then code + password only to the PC that answered `match` (an empty password, waiting up
to 75 s, if it answered `ask`).
`{ok: true, ip, name}` (the UI then starts a normal guest `play`), or `{ok: false, error, n}` with `error` =
`digits`, `none` (some PC said no match, or nothing is shared), `closed` (shared PCs exist but none gave a
pairing-code answer: older Solinear, nobody signed in, unreachable), `password` (that PC needs one and none was
typed), `wrong` (n tries left), `denied`, `locked`, `wait` (n minutes). `none` and `closed` carry `no`: the IPs that
said "no match". With a link from an invite and `none` / `closed`, the dialog opens the link once ("Accept the
share in your browser, then come back."), then calls again every 3 s for up to 3 minutes with `skip` = that `no`
(a PC is asked a wrong code once, not 60 times: 20 wrong codes silence its code), and goes on as usual as soon as
a PC matches; any other answer, or Cancel, stops it. The phone does the same (PairCode.java, DevicesActivity).

Client side: `hosts` marks `shared: true, owner` and sets `ai_control: false` for machines shared in (so MCP and
the fleet tools skip them) and lists no sleeping shared PCs; the Devices page has a "Shared with you" section
(no power menu); `play` asks first (see above), skips `/screen` and `/keys`; the toolbar hides host actions and
screen switching (`toolbar_info.shared`); `host_action` / `toolbar_action` refuse locally.

## Agent mode (item 22, `src/acp/`)

Host Settings -> "Agent mode" (config `agent_mode`, off by default, separate from the AI switches; only the host's own
window changes it: Tauri command `set_agent_mode {enabled}`, `settings.agent_mode`, `settings.agents` = labels found here;
`save_settings` never touches it, switching off stops a running task). With it on, `/info` has `"agents": [{id, label}]`
(`claude`, `codex`, `gemini`; the key is absent when off). The host runs the user's own agent CLI as a child of the app (the
signed-in user's session, never the SYSTEM service) over ACP v1 (JSON-RPC lines on stdio: `initialize`, `session/new` with
Solinear's MCP, `session/prompt`, `session/update`, `session/request_permission`, `session/cancel`). Launch: `claude-agent-acp`
or `npx -y @agentclientprotocol/claude-agent-acp@0.74.0` (when `claude` and `npx` exist); `codex-acp` or `npx -y
@agentclientprotocol/codex-acp@1.1.4` (`codex` + `npx`), started read-only; `gemini --acp`. The MCP handed over is
`solinear mcp --self`: the same tools, only this computer (host ip `"self"`, answered by the app with no network;
screenshot/ui/act need Agent mode, `run` and jobs also need AI control + commands).
Its calls go through the same "Ask my phone first" gate as `/ai/*` (`approvals.gate`): with the switch on, `run`, `job/start` and
the first op of a session answer `{pending: id}`, which `mcp.rs` polls via `approve_status` (ip `"self"` = this app's own approvals);
clicks and typing are refused while a request waits. Guests never reach `/agent/*` (`guests::allowed`).

Endpoints on the host agent, owner only (403 for anyone else and 403 while Agent mode is off), one running task per host (409):
`POST /agent/start {agent, prompt, device?}` -> `{id}`; `GET /agent/events?id=&since=&wait_s=` (or `POST` with the same body)
long poll, at most 25 s -> array of `{seq, kind, ...}` with seq 1, 2, 3...; `POST /agent/reply {id, prompt}` (409 while a
turn runs); `POST /agent/permission {id, request_id, allow}`; `POST /agent/cancel {id}`. Event kinds: `text {text}`
(chunks, append), `tool {id, title?, status}` (same id = update the row), `screenshot {mime: "image/png", data (base64, <= 360 px
wide), w, h}` (only when the agent takes one through our MCP; older ones keep an empty `data`), `permission {request_id,
title, options: [{id, name, kind}]}` (answer once; Deny rejects, never auto-approved), `done {stop_reason}` (turn ended, the
task stays open for `reply` for 15 min), `error {message}` (turn ended; the agent may have stopped). The phone-approval
feature (item 20) hooks in at `acp/task.rs` `on_permission` (TODO there). Prompts are at most 8000 characters.
