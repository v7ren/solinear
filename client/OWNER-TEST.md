# Owner test list for solclient (our own streaming client)

Everything here is something our automated work could not do: it needs your eyes, ears, hands or hardware.
Do the checks in any order. Each has a number (T1, T2, ...) so you can refer to it.
Every command goes in PowerShell. Lines in `<angle brackets>` are for you to fill in.

## T0. Before you start

Build the client once (a few minutes the first time):

```powershell
$env:CARGO_TARGET_DIR='E:\solinear-build\target-solinear-lab'; cd E:\solinear-lab\client; cargo build --release
```

The program is then `E:\solinear-build\target-solinear-lab\release\solclient.exe`. Save its path for the checks below:

```powershell
$sc = 'E:\solinear-build\target-solinear-lab\release\solclient.exe'
```

The host is a PC running Sunshine or Apollo, best a second PC (solclient uses port 47989 unless you add `:port`; for a Solinear host's built-in Apollo write `<host>:57989`).
Wherever you see `<host>`, write that PC's name or IP. Pair once; it prints a 4-digit PIN, and you type that PIN into the host's web page (its Pin tab):

```powershell
& $sc pair <host>
```

Pass looks like: it prints `Paired with <name>`. Pairing adds a client named solclient to that host; remove it in the host's web page when you are done testing. Check the list works:

```powershell
& $sc apps <host>
```

Pass looks like: a list with `Desktop` in it. If this fails, stop and tell us (T0 failed, with the last lines).

Warnings, read before you go on:
- **INPUT** checks send your keyboard, mouse and game pad to the host PC. Use a host where that is safe (a notepad open, nothing important). The host must be a SECOND PC for these: if the host is this same PC, every key is typed twice and the Windows key comes straight back to you.
- **SOUND** checks play the stream's sound on this PC (T1, T20, and the sound steps of T23 and T24). Use `--mute` on every other check if you want silence.
- While the mouse is captured, **Ctrl+Alt+G** gives it back (press it again to capture). Esc closes the stream window, but only without `--send-input` (with input on Esc goes to the host; leave with Ctrl+Alt+Shift+Q, which is never sent). Alt+Enter toggles fullscreen. Ctrl+Alt+S toggles the stats box.
- Never type secrets while a stream is up: your keystrokes go to the host.

## View and sound

### T1. Picture and sound (SOUND)

```powershell
& $sc play <host> Desktop --monitor secondary --seconds 60
```

Pass looks like: a sharp picture with no tear lines (a thin horizontal break in moving things), sound in step with the picture and not crackling. Use a video or something moving on the host. Leave out `--monitor secondary` if you have one screen.
If it fails tell us: what looked or sounded wrong, and whether it was always or only sometimes.

### T2. Stats box and fullscreen

```powershell
& $sc play <host> Desktop --stats --fullscreen --mute --seconds 30
```

Pass looks like: a borderless full screen picture with a small black box at the top-left that you can read (size, codec, fps, lost). Alt+Enter leaves fullscreen and Ctrl+Alt+S hides the box.
If it fails tell us: what the box looked like (cut off, tiny, wrong place).

For comparison only, V-sync on (slower but never tears):

```powershell
& $sc play <host> Desktop --vsync --mute --seconds 20
```

## Keyboard and mouse (INPUT)

### T3. Typing, mouse, scroll

Open a text editor and a long web page on the host first.

```powershell
& $sc play <host> Desktop --send-input --mute
```

Pass looks like: typing shows once per key on the host; the mouse pointer follows yours and clicks work; the wheel scrolls. Ctrl+Alt+G captures the mouse (pointer hidden and stuck inside the window; in a game or a 3D view it turns the view); pressing Ctrl+Alt+G again, or Alt+Tab to another window, gives it back at once.
If it fails tell us: which of typing, pointer, click, scroll or capture/release, and what happened.

### T4. System keys (INPUT)

Save your work on THIS PC first: the last step may lock it.

```powershell
& $sc play <host> Desktop --send-input --system-keys --mute
```

Click in the window, press Ctrl+Alt+G to capture, then press Alt+Tab and the Windows key.
Pass looks like: Alt+Tab and the Windows key act on the HOST (its Start menu opens, not yours). Ctrl+Alt+G still gives everything back. After release, Alt+Tab and Win act on this PC again. Last, release the mouse and press Win+L: it must lock THIS PC (sign back in to carry on).
If it fails tell us: which key went to the wrong PC, whether you got stuck, and whether security software warned about solclient.exe (it uses a keyboard hook while captured).

## Game pads (INPUT)

### T5. Xbox pad

Open an online gamepad tester on the host.

```powershell
& $sc play <host> Desktop --send-input --mute
```

Pass looks like: every button, both sticks and both triggers react in the tester. Unplug the pad: it disappears on the host within about a second; plug it back: it returns. Alt+Tab away: the tester shows all released.
If it fails tell us: which control, and what the tester showed.

### T6. Rumble (INPUT)

Start something on the host that makes the pad vibrate (a game or a vibration test).

```powershell
& $sc play <host> Desktop --send-input --mute
```

Pass looks like: the pad vibrates; it stops when you Alt+Tab away and does NOT restart when you come back until the host asks again; it stops when you press Esc (stream ends); it stops when you unplug it and does not buzz after you plug it back. Rumble works for Xbox (XInput) pads only.
If it fails tell us: which of these did not stop or never started.

Then check the off switch (pad must not vibrate at all):

```powershell
& $sc play <host> Desktop --send-input --no-rumble --mute
```

### T7. Sony pad: DualSense or DualShock 4 (INPUT)

First a read-only listing. It starts no host and sends nothing. Connect the pad by USB, then run:

```powershell
$env:CARGO_TARGET_DIR='E:\solinear-build\target-solinear-lab'; cd E:\solinear-lab\client; cargo test --release --test lab pads_listing -- --ignored --nocapture
```

Please send us its full output (the lines starting `PADS` and `RAWPADS`). Do it again on Bluetooth.

Then try it on the host with the tester open, first USB then Bluetooth:

```powershell
& $sc play <host> Desktop --send-input --mute
```

Pass looks like: every button lights the right control (Cross/Circle/Square/Triangle = A/B/X/Y, L1/R1, L3/R3, Create = Back, Options = Start, d-pad with diagonals, touchpad click, Mute on DualSense); the PS button shows as Guide; both sticks reach full range and up is up; triggers go from 0 to full. With an Xbox pad plugged in as well, each pad shows once. If DS4Windows or DSX is running you will see two pads: that is expected.
If it fails tell us: USB or Bluetooth, which button or axis was wrong and what it did instead. Sony pads get no rumble (known).

Switch controllers off entirely (nothing may be read or sent):

```powershell
& $sc play <host> Desktop --send-input --no-gamepad --mute
```

## Text (INPUT)

### T8. Text input

Focus a text editor on the host. Turn on a Japanese or Chinese IME on this PC.

```powershell
& $sc play <host> Desktop --send-input --mute
```

Pass looks like, each step: IME text appears once; Korean words with spaces and punctuation arrive whole; the emoji panel (Win+.) inserts an emoji once; plain typing appears once; a dead key (´ then e) gives one é; Alt+0233 on the numpad gives one é; tapping Shift with the Japanese IME on and then typing leaves no stuck Shift.
Known limit, not a failure: Enter pressed right after an IME commit may land before the text.
If it fails tell us: the language or step, what you typed and what the host showed (doubled, missing, wrong order).

## Touch and pen (INPUT)

### T9. Touch screen or pen (only if THIS PC has one)

The host must have pen/touch enabled.

```powershell
& $sc play <host> Desktop --send-input --mute
```

Pass looks like: a tap is one tap with no extra click; a drag scrolls a page; a two-finger pinch zooms a map; pen pressure draws a variable line, the eraser end erases, the barrel button acts as right-click; touching the black bars does nothing; with a finger down, Alt+Tab lifts it on the host; the touchpad and mouse still move and click.
If it fails tell us: which of these, and whether a stray mouse click appeared.

## Colour depth

### T10. 10-bit picture (watch it)

First note the Windows HDR setting (Settings, System, Display, HDR) for each screen, on this PC and on the host. Do not change it. Nobody has run a 10-bit stream yet, and we do not know whether the host touches its display's HDR setting when asked for one: that is why you watch.

```powershell
& $sc play <host> Desktop --10bit --mute --seconds 10
```

Pass looks like: the picture colours look right (same as normal, not washed out or tinted); the last line printed contains `10 bit pictures, host HDR message` followed by what the host said, which must not say HDR is enabled (if the host sent no such message, that part is missing: tell us); afterwards the Windows HDR setting is unchanged, on this PC and on the host. A message that this PC or the host cannot do 10-bit is an honest "not supported" answer: tell us, it is not a crash.
If it fails tell us: the colours you saw, the last line printed, and the HDR setting before and after.

Only if you also have our lab host set up (`E:\solinear-lab-host`; it uses the secondary monitor, muted, view-only), this is the scripted version:

```powershell
$env:CARGO_TARGET_DIR='E:\solinear-build\target-solinear-lab'; cd E:\solinear-lab\client; cargo build --release --example bench_pattern; cargo test --release --test lab ten_bit_live -- --ignored --nocapture
```

Pass looks like: the test passes and prints a `TEN-BIT host HDR message` line.

## Network

### T11. Bitrate and resume (another PC or Wi-Fi if possible)

Bitrate 150 Mbit/s; watch the stats box for lost frames:

```powershell
& $sc play <host> Desktop --bitrate 150000 --stats --mute --seconds 60
```

Pass looks like: smooth picture, "lost/dropped" stays near 0. On a weak link, some loss is normal: try `--bitrate 20000` and tell us both.

Careful: `quit` ends whatever session is running on that host, also somebody else's. Resume (by hand, nearest we can do: the command line always ends the session on exit, so we start a session without a viewer, then play). Note the `first frame after N ms` line each time:

```powershell
& $sc quit <host>
```

```powershell
& $sc play <host> Desktop --mute --seconds 10
```

```powershell
& $sc launch <host> Desktop
```

```powershell
& $sc play <host> Desktop --mute --seconds 10
```

Pass looks like: the second `play` (after `launch`) shows a smaller `first frame after` number than the first (we measured about 0.75 s resumed against 1.3 to 2.8 s fresh). Finish with `& $sc quit <host>`.
If it fails tell us: both numbers.

## The Solinear app with the experimental client

These checks are PLAY-01, DEV-01 and UPD-02 from our feature list. They need a development build of Solinear from the branch `lab/solclient-integration`, NOT your installed Solinear.
Our lab copy in `E:\solinear-integration` cannot run the app or the staging script as it is: it has no `bin\` folder (Apollo, Moonlight) and no built network helper, and we never started the app from it. Build that branch the way you normally build and run Solinear from source, in a checkout that has those. Below, `<repo>` is that checkout.
T12 and T14 use `$sc` from T0: in a new PowerShell window set it again first.

### T12. Turn it on (and off again)

Quit Solinear completely first (the app rewrites config.json when it saves). Keep a copy so you can go back (this line never overwrites an older copy):

```powershell
if (-not (Test-Path "$env:APPDATA\Solinear\config.json.bak")) { Copy-Item "$env:APPDATA\Solinear\config.json" "$env:APPDATA\Solinear\config.json.bak" }
```

This file is shared with your installed Solinear. The installed app does not know these keys and may drop them when it saves, so keep it closed during these checks, and restore the copy when you are done.

Open the file in Notepad and add these two lines right after the opening `{` (keep the comma at the end of each; use the real path of solclient.exe with doubled backslashes). `experimental_client_input` true makes your input go through; leave it false for a view-only test. The value `bundled` works only in an installer that was staged with the client (T14):

```powershell
notepad "$env:APPDATA\Solinear\config.json"
```

    "experimental_client": "E:\\solinear-build\\target-solinear-lab\\release\\solclient.exe",
    "experimental_client_input": false,

Check the file is still valid BEFORE you start the app. A broken file makes the app start with empty settings and then save them over yours:

```powershell
Get-Content "$env:APPDATA\Solinear\config.json" -Raw | ConvertFrom-Json | Out-Null
```

Pass looks like: it prints nothing. If it prints an error, fix the file or restore the copy first.

To turn it off again, with Solinear closed:

```powershell
Copy-Item "$env:APPDATA\Solinear\config.json.bak" "$env:APPDATA\Solinear\config.json" -Force
```

Then start your development build of the branch as you normally do.

### T13. Play from the app (PLAY-01, DEV-01)

With the keys on, open the device list and press Play on a PC.
Pass looks like: the device list is as before (online marks, direct or relayed, ping, "Shared with you"); a stream opens in the solclient window and connects; the Solinear toolbar appears sitting over that window in the right place and follows it. On the toolbar, Fullscreen, Stats and the live screen switch say they are not supported; the GAME button: click it and it must flip back to its previous state (this is the "button flips back when a toggle fails" fix). The first Play may ask you to pair.
Then quit Solinear, restore the old config (T12 "turn it off"), start the app again and Play: Moonlight opens as before, and the GAME button now toggles normally and stays toggled.
If it fails tell us: which step, what the toolbar looked like, and the app's message.

### T14. Staging (UPD-02)

Run this in `<repo>` (it needs the `bin\` folder). Know what the staging script does: it deletes and refills the stage folder `app\src-tauri\target\win-stage`, and it builds the network helper with Go (which may download Go modules). It needs no key and signs or publishes nothing. Without the variable there must be no solclient in the stage:

```powershell
Remove-Item Env:SOLINEAR_STAGE_SOLCLIENT -ErrorAction SilentlyContinue; cd <repo>; .\app\stage-windows.ps1; Test-Path .\app\src-tauri\target\win-stage\bin\solclient
```

Pass looks like: the last line says `False`. Now with the variable set:

```powershell
$env:SOLINEAR_STAGE_SOLCLIENT=$sc; cd <repo>; .\app\stage-windows.ps1; Test-Path .\app\src-tauri\target\win-stage\bin\solclient\solclient.exe
```

Pass looks like: a line `staged solclient from <path>` is printed and the last line says `True`. Afterwards clear the variable:

```powershell
Remove-Item Env:SOLINEAR_STAGE_SOLCLIENT -ErrorAction SilentlyContinue
```

If PowerShell says running scripts is disabled, that is your execution policy, not a fail of this check: tell us.

### T15. Release guard (UPD-02)

Do NOT run `app\release-windows.ps1` for this check: it is the real release script, and if its guard were broken it could sign and publish. This check tests the guard function on its own and nothing else. The file it loads holds only two functions and builds, signs and publishes nothing.

With the variable set, the guard must refuse:

```powershell
$env:SOLINEAR_STAGE_SOLCLIENT='x'; . E:\solinear-integration\app\stage-solclient.ps1; Assert-SolclientReleaseOk $false
```

Pass looks like: an error that says to run `Remove-Item Env:SOLINEAR_STAGE_SOLCLIENT` or pass `-WithExperimentalClient`. Then with the variable cleared it must say nothing:

```powershell
Remove-Item Env:SOLINEAR_STAGE_SOLCLIENT -ErrorAction SilentlyContinue; . E:\solinear-integration\app\stage-solclient.ps1; Assert-SolclientReleaseOk $false
```

Pass looks like: no output. Last, that the real script calls the guard first, by reading only:

```powershell
Get-Content E:\solinear-integration\app\release-windows.ps1 -TotalCount 14
```

Pass looks like: just after the `param(...)` line (one settings line between) come `. "$PSScriptRoot\stage-solclient.ps1"` and `Assert-SolclientReleaseOk $WithExperimentalClient`, before any line that builds, signs or publishes.
If it fails tell us: which of the three, and what was printed.

## Newer features (T17 to T24)

These were built after T1 to T16. Every one is compile-checked or unit-tested only; none has had a live run unless it says so. All keep the rules above: `--mute` (or `--volume 0`) unless the check is about sound (T21, T24 and T25 say so), the stream on a secondary monitor where you have one, and every INPUT check on a second PC. `$sc` is set in T0.

### T17. Discover, wake, box art

None of these starts a stream. Discover (about 3 seconds; the host must be running and on the same network):

```powershell
& $sc discover
```

Pass looks like: one line per host with name, address and port; your host is in it. It looks on one network card only (the one with your default route), IPv4 only. If your host is missing, say which network card each PC uses.
If it fails tell us: what it printed, and whether the host and this PC are on the same Wi-Fi or cable network.

Box art (writes one PNG; it never overwrites, so pick a new name):

```powershell
& $sc boxart <host> Desktop "$env:TEMP\desktop-art.png"
```

Pass looks like: it says it wrote the file, and the PNG opens as a picture. A host app with no picture may answer with an error: tell us which app and the message.

Wake-on-LAN needs the host's network card set up for it (BIOS and Windows). First let the client learn the host's MAC address (pair has done it, or run `& $sc info <host>` once), then put the host to sleep or shut it down, wait a minute, and run:

```powershell
& $sc wake <host>
```

Pass looks like: the host wakes up within a minute. Also try with the MAC written out: `& $sc wake <MAC address as the host's network settings show it>` (a different broadcast address can be added as a second argument). This works only inside the same network. No packet has ever been sent by any test: a failure here may be our bug or the host's settings, so say what the host's wake setting was.
If it fails tell us: which of name and MAC form you tried, and whether the host woke by another tool.

### T18. AV1 (needs a GPU that decodes AV1)

This PC needs a GPU with AV1 decode and the Microsoft "AV1 Video Extension" from the Store; the host must be able to encode AV1. Not run live yet: the first run is yours, watched.

```powershell
& $sc play <host> Desktop --codec av1 --stats --mute --seconds 20
```

Pass looks like: a normal picture; the stats box and the printed lines name the codec as AV1; fps near what you asked; lost/dropped near 0. A clear message such as "install the AV1 Video Extension" or "the host does not offer AV1" is an honest answer, not a crash: tell us the line. `--codec auto` must still pick HEVC or H.264, never AV1. `--10bit` with AV1 must be refused.
If it fails tell us: black or green picture, a warning about a missing sequence header, and the last lines printed. Also say which GPU (family only) and which host.

### T19. Mouse options and shortcuts (INPUT)

Open a text editor and a long web page on the host. Each line below is a separate run; press Esc to end it. With the mouse buttons swapped, left on this PC acts as right on the host.

```powershell
& $sc play <host> Desktop --send-input --reverse-scroll --mute
```

Pass looks like: scrolling the wheel up scrolls the host page DOWN (the reverse of T3). Horizontal scroll, if you have it, is not reversed.

```powershell
& $sc play <host> Desktop --send-input --swap-mouse-buttons --mute
```

Pass looks like: your left button opens a right-click menu on the host, your right button clicks normally.

```powershell
& $sc play <host> Desktop --send-input --mouse absolute --mute
```

Pass looks like: your pointer is never hidden or confined; the host pointer lands where yours is over the picture; moving outside the picture sticks to its edge; Ctrl+Alt+G does nothing here.

Now the shortcuts. Start a normal run and try each, while the window is in front. None of them may type anything on the host:

```powershell
& $sc play <host> Desktop --send-input --mute
```

- Ctrl+Alt+Shift+S: the stats box appears; again, it goes.
- Ctrl+Alt+Shift+X: fullscreen on, again off.
- Ctrl+Alt+Shift+Z: the mouse is captured (pointer hidden); again, released.
- Ctrl+Alt+Shift+M: switches between relative (captured) and absolute mouse.
- Ctrl+Alt+Shift+D: the window minimises.
- Ctrl+Alt+Shift+Q: the stream ends (the program exits).

Also check it cannot end by accident: press Ctrl+Alt+Q (no Shift): the stream must NOT end. With a keyboard that uses AltGr (many non-US layouts), type a character that needs AltGr: the stream must not end.
If it fails tell us: which shortcut, what happened instead, and your keyboard layout.

### T20. Surround by ear (SOUND: the one check that needs sound)

This is the only check here that needs sound. Set your system volume LOW first (about 10 to 15 percent) and keep it low while testing; a wrong channel can be loud. Nobody has heard a surround stream yet. The automated test proved the splitting and the speaker order for a made-up layout; it could not prove how the host orders its channels, so this check can.

1. On THIS PC open Windows sound settings, pick your 5.1 or 7.1 device (or headphones with virtual surround) and in its properties set the format to 5.1 or 7.1. Test the speakers with Windows' own Test button there so you know which speaker is which. With only stereo, Windows mixes down and you cannot judge channels: say so.
2. On the HOST set the sound to 5.1 (then 7.1) too: in the host's sound settings for the virtual sink that Sunshine or Apollo uses, open the speaker configuration and press its Test button, or play a public 5.1 or 7.1 channel-check video that announces each speaker.
3. Run 5.1 (no `--mute`):

```powershell
& $sc play <host> Desktop --audio 5.1 --seconds 120
```

Pass looks like: the program runs without an audio error (the end summary shows 6 channels opened); no crackle; each announced channel comes from the right speaker. Write down, in order, which speaker you hear for each announced channel. Expected order for 5.1: front left, front right, centre, LFE (the sub, a low rumble), back (surround) left, back (surround) right.
4. Run 7.1 the same way:

```powershell
& $sc play <host> Desktop --audio 7.1 --seconds 120
```

Expected order for 7.1 (the summary shows 8 channels): front left, front right, centre, LFE, back left, back right, side left, side right.
5. Finally stereo for comparison: `& $sc play <host> Desktop --seconds 30` (stereo is the default).

If two speakers are swapped, report exactly which pair (for example "the centre voice came from the back left and the back left voice from the centre"), because the channel mapping is the one thing the automated test could not prove about the host. Also tell us if the host refused the request, the sound crackled or dropped out, or the picture and sound drifted apart. Turn the system volume back down when you finish.

### T21. Clipboard sync (INPUT; Apollo hosts only)

`--clipboard` copies text between the two PCs when the stream window gains or loses focus. It is off unless you ask for it. The host must give this client the clipboard permission (a client that paired first normally has it; if the sync reports it is off with one line on the screen, that is the host's setting: tell us the line). Text only, up to 1 MiB each way. Never run before: the Windows clipboard code and the host calls are untested.

Do not copy anything private for this test other than what step 5 says. Copy something harmless on THIS PC before you start (for example the word `alpha-one`).

```powershell
& $sc play <host> Desktop --send-input --clipboard --mute
```

1. Open a text editor on the host. Click the stream window (it gains focus). Paste in the host editor (Ctrl+V). Pass looks like: `alpha-one` appears (what you copied BEFORE the stream started is sent at the first focus).
2. On the host copy `beta-two` inside the stream. Then click out of the stream window (it loses focus) and paste into a local editor on this PC. Pass looks like: `beta-two` appears.
3. Copy `gamma-three` on this PC, click the stream window, paste on the host. Pass looks like: `gamma-three` appears once, not twice.
4. Copy a very long text (more than 1 MiB, for example a big log file) on this PC and focus the stream: nothing is sent and your clipboard on the host stays as it was.
5. PRIVACY: copy a password from a password manager (use a throwaway test entry, not a real password) so it is on this PC's clipboard, then click the stream window and paste on the host. Pass looks like: the password does NOT arrive on the host (the host still pastes the earlier text). If it arrives, stop and tell us at once: that is a privacy failure. Clear this PC's clipboard afterwards.

Also run once without `--clipboard`: nothing may cross either way.
If it fails tell us: which step, what you pasted and what arrived, and any `clipboard` line printed. The text itself is never printed by the program; do not paste real secrets into your report.

### T22. One-step pairing (OTP; Apollo hosts only)

This pairs without anyone at the host to type a PIN. On a host that is already paired with this client you can remove the client in the host's web page first, so the test is real. The host makes a one-time password: in the host's web page (the Apollo admin UI) you create a one-time password by giving it a passphrase of at least 4 characters; the page shows a 4-digit PIN. It is valid 180 seconds and works once. Where exactly the host's page offers this is not in our notes (we made ours by hand in the lab host's web UI): if you cannot find it, tell us what that page shows.

```powershell
& $sc pair <host> --otp <PIN> <passphrase>
```

Pass looks like: it prints `Paired with <name>` at once with no waiting for anyone. Then `& $sc apps <host>` lists `Desktop`. Try again with a wrong passphrase on a new OTP: it must say wrong one-time PIN or passphrase, not hang. Using the same OTP a second time, or after 180 seconds, must give the host's "OTP auth not available" answer.
Note: the passphrase on the command line can be seen by other programs on this PC while it runs, and the PIN has only 10000 values: use a long passphrase and do not do this on a shared PC.
If it fails tell us: which step, and the line printed (without the passphrase).

### T23. Android app (experimental) (SOUND and INPUT in later steps)

This is a first try on a phone. What was and was not tested before you got it: the Java app and the Rust core both compile for arm64 and x86_64; NOTES says it has not been run on a phone or emulator at all, so nobody has seen a picture, heard sound or pressed a key in it. (One commit message says it was installed and opened on a silent emulator; NOTES says never run. Treat it as: at most opened, no stream.) Biggest doubts: the picture decoder (HEVC frames given to MediaCodec in a way some phones may refuse), phone motion directions, pad axes, Opus sound format. It streams 1920x1080 at 60 fps only. A bad app can crash, so use a phone you do not mind.

Get the file: `E:\solinear-build\solclient-android\solclient-experimental.apk`. It is a debug-signed build with its own app id (`com.solinear.client.solclient`) and the label "solclient (experimental)", so it installs BESIDE your normal Solinear app and does not touch it. The phone will warn about an unknown source and that the app is not from a store: that is expected for this build. Allow the install only for your file manager or browser, then turn that permission off again afterwards.

Install by a USB cable with USB debugging on (needs Android platform tools on this PC; `adb install` of that file) or copy the file to the phone and open it there. The phone must be on the same network as the host, or reach it by an address you can type.

1. Open "solclient (experimental)". Type the host address in the box (add `:port` if not 47989, for a Solinear host's Apollo `<host>:57989`). Leave "Send my input" OFF and "Sound" OFF.
2. Press Pair. The app shows a PIN: type it into the host's web page (Pin tab). Pass looks like: "Paired." with the host's name. A wrong or late PIN gives a message; try again.
3. Press Show apps. Pass looks like: a list with Desktop. Tap Desktop. Pass looks like: the picture appears, full screen, the phone's screen stays on, and a small status text with fps and so on. Back (the system Back) leaves the stream. Rotate: the screen rotation is only read at the start, so start it in landscape.
4. Run it for 5 minutes, then leave with Back. Pass looks like: smooth video, no black screen, no crash; on leaving the host session ends or stays as the app says.
5. Sound: go back, turn "Sound" ON (lower the phone volume first), tap Desktop, play something on the host. Pass looks like: sound in step with the picture, no crackle, not silent. Sound is the second doubt, so if there is none, say whether the picture still worked.
6. Input (use a host where that is safe, second PC): turn "Send my input" ON and tap Desktop. Try in this order:
   - touch: a tap, a drag, a two-finger pinch on a map (the host must have touch enabled; the picture area is the screen);
   - a keyboard (USB or Bluetooth): type in a host editor; arrows, Enter, Esc, a shortcut like Ctrl+C;
   - a controller (Bluetooth or USB pad): every button and stick in a gamepad tester on the host; unplug and re-plug it;
   - phone motion: ONLY with a controller connected (the host only asks for motion through the pad). Open a host game or tester that uses gyro and tilt the phone: tell us if the directions are right.
   There is no in-stream key to leave, only Back.
7. What to report: black screen (and whether sound still played), crash (the last thing you did, and if you can, `adb logcat` lines mentioning solclient), stutter (when, which network), wrong keys (which key gave which result, and the keyboard layout), pad axes wrong, motion wrong, picture of the wrong shape (a phone that is not 16:9 shows the picture sized to 16:9). Also say the phone model family and Android version.
8. Remove it when done: long-press the app, Uninstall (or Settings, Apps, "solclient (experimental)", Uninstall). That also removes its pairing. In the host's web page remove the client it added if you want it gone there too.

### T24. Mac (no stream on a real Mac yet; that first run is yours)

Checked so far: the CI smoke tests on an Apple-silicon runner (hardware H.264 and HEVC decode of the sample clips, Apple's Opus decoder on recorded packets, the game-controller framework found), and on a real Mac (macOS 26.5.2, arm64) the downloaded `solclient-macos-arm64` matched its hash, ran `--help` and reached a host over the LAN. NOT checked on a real Mac: pairing, a picture in a window, sound, keyboard, mouse, pads. The one attempt was blocked by the lab host crashing after each pairing step (see NOTES, "Host crash after pairing"), not by the client.

The Mac code was written on Windows and only type-checked; the CI smoke tests are its first real run. So this may not start at all. The program comes from the CI run of the workflow "solclient (own client)" on the branch (its Actions page): the artifact `solclient-macos-arm64` (Apple Silicon) or `solclient-macos-x86_64` (Intel). Download and unzip it on the Mac; it holds `solclient` and a `README.txt`. The program is only ad-hoc signed. First read the CI run's page: the test step must be green; if it is red, send us its log instead of testing.

In Terminal on the Mac, in the folder that holds the file:

```sh
xattr -d com.apple.quarantine ./solclient
chmod +x ./solclient
./solclient pair <host>
./solclient apps <host>
```

Type the pair PIN into the host's web page (Pin tab). macOS may ask to allow local network access: allow it, or no stream works. State is kept in `~/Library/Application Support/solclient`. Then, in this order:

1. Picture only:

```sh
./solclient play <host> Desktop --mute
```

Pass looks like: a window with the host picture, right colours, smooth. Esc and Cmd+Q end it (without `--send-input`; with it Ctrl+Option+Shift+Q leaves and Esc and Cmd+Q go to the host), the window fills the screen's usable area at the stream's shape and never exceeds it (not twice the screen); leaving fullscreen by the green button gives that window, and the line `first frame after N ms` appears on stderr once the first picture shows. Alt-style keys are Option, the Windows key is Command; Ctrl+Option+G captures the mouse. Dragging or resizing the window may freeze the stream for that moment: known.
2. Sound (set the Mac volume LOW first):

```sh
./solclient play <host> Desktop --seconds 60
```

Pass looks like: sound in step, no crackle. Sound is the biggest doubt on the Mac (whether the system Opus decoder takes our packets).
3. Keyboard, mouse and a pad (INPUT: second PC as the host, not this Mac):

```sh
./solclient play <host> Desktop --send-input --mute
```

Pass looks like: typing, pointer, clicks and wheel (check the scroll direction with natural scrolling on and off) work; a connected pad's buttons and sticks show in a tester on the host; the PS button of a Sony pad shows as Guide. Not built on the Mac: 10-bit, rumble, text input and IME, the stats box (a summary prints at exit), system keys, Alt+Enter fullscreen (fullscreen there is the system's own, use the green window button; tell us if it works).
4. The on-screen stats (unverified on a real Mac; a demo recording shows it): `./solclient play <host> Desktop --mute --overlay` (or `SOLCLIENT_OVERLAY=1`). Pass looks like: a small dark rounded box at the top left of the window with about 8 lines of white monospaced text (resolution and codec, fps in / dec / shown, rtt and host, decode, present, receive to present, lost/dropped, bitrate), changing about once a second, readable in a recording, no stutter added. `rtt` is ENet's round trip in whole ms (`<=1 ms` on a LAN, `?` for the first moments). Ctrl+Option+Shift+S hides it and shows it again (once per press, also without `--send-input`; with it the host must not see an S). Report: the box missing, text cut off or too narrow or wide (the box size is estimated for Menlo 13 pt), blurry text, the box in the wrong corner after resizing or fullscreen.
5. Leave one run going for 10 minutes with Activity Monitor open and look at the memory of `solclient`.
6. Reconnect (the host PC on a cable you can pull, or its Wi-Fi switched off for 5 seconds): `./solclient play <host> Desktop --mute --reconnect`. Pass looks like: when the network goes away the window stays with its last picture and a line "connection lost: reconnecting (try N, giving up in S s)"; when it is back (within 30 s) the picture goes on, and the last line of the run says `reconnects 1 (N s lost)`. Quitting the app on the host during a run (not a network cut) must end the player, not reconnect; Esc during the outage closes the window at once; away for over 30 s ends it with "not back in 30 s". Report what the window showed meanwhile, how long it took to come back, and any picture or sound that stayed wrong afterwards.

What to report: no picture or no window; wrong colours (washed out, tinted); no sound; crackle; keys wrong (which key gave what, keyboard layout); pad buttons wrong; memory growing in Activity Monitor over 10 minutes (write the start and end numbers); a crash or the program's last line; the Mac model family and macOS version; and whether you used arm64 or x86_64.

## Optional

### T16. Old Moonlight comparison benchmarks (not needed)

These were used to measure our client against Moonlight. They use the PRIMARY monitor, start Moonlight (with sound for the first moments) and need our lab host set up with no `output_name` line in its conf. Skip them unless we ask. They refuse to run without `SOLCLIENT_LAB_PRIMARY=1`:

```powershell
$env:SOLCLIENT_LAB_PRIMARY='1'; $env:CARGO_TARGET_DIR='E:\solinear-build\target-solinear-lab'; cd E:\solinear-lab\client; cargo build --release --examples; cargo test --release --test lab bench_short -- --ignored --nocapture
```

Do not touch the keyboard or mouse while it runs. Clear it afterwards: `Remove-Item Env:SOLCLIENT_LAB_PRIMARY`.

## What to send back

For each check that did not pass, send: the T-number, what you saw (or heard) in plain words, and the last lines the command printed (copy them from the window). For T7 also send the pad listing output even if everything passed. For T20 always send the speaker order you heard, even if all was right. For T23 and T24 send what you saw at each numbered step. For passes, one line "T1 pass" is enough.
