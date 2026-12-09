# Plan: F4 "Made-to-fit screen" (virtual display at the phone's size)

Read-only check, 2026-12-09. Nothing was changed except this file.

## Verdict

The driver ships with our Apollo and Apollo already builds a virtual display at the client's requested size. Nothing in Solinear installs the driver, so it is not on this PC. Smallest version: about 2 days.

## 1. Does our Apollo ship the driver?

Yes, files only.
- `app/stage-windows.ps1:11` robocopies all of `bin\apollo` into the stage, with no exclusion of `drivers\`.
- `win-stage\bin\apollo\drivers\sudovda\` holds `SudoVDA.inf`, `sudovda.cat`, `SudoVDA.dll`, `sudovda.cer`, `nefconc.exe`, `install.bat` and `uninstall.bat`.
- `install.bat` does the following, so it needs admin:
  - `certutil -addstore` of `sudovda.cer` into both Root and TrustedPublisher.
  - `nefconc --create-device-node` with hardware id `root\sudomaker\sudovda`, class Display.
  - `nefconc --install-driver --inf-path SudoVDA.inf`.
- `apollo.rs` and the rest of `src-tauri/src` never mention sudovda, install.bat or nefcon (grep). The Windows installer config does not either (not read in detail). So nothing installs it.
- The stage also has `scripts\vigembus_installer.exe`, `install-gamepad.ps1` and `install-service.bat`. The gamepad script is the model to copy.

## 2. Installed on this PC?

No.
- `Get-PnpDevice -Class Display`:
  - "Virtual Display Driver" (MikeTheTech, `oem76.inf`, `ROOT\DISPLAY\0000`)
  - "OrayIddDriver Device" (`oem52.inf`)
  - AMD Radeon
  - NVIDIA RTX 5070
- `pnputil /enum-drivers` Display-class entries are `mttvdd.inf` (MikeTheTech), `orayidddriver.inf`, `asklinkidddriver.inf` and `razervisualmonitoridddriver.inf`. There is no SudoVDA or SudoMaker anywhere (also checked `Win32_PnPSignedDriver`).
- A running "Program Files\Sunshine" install exists. I did not touch the service or port 47989.
- Apollo's virtual display needs SudoVDA specifically. The web UI text says "make sure the SudoVDA driver is installed" (`bin/apollo/assets/web/assets/locale/en.json:121`). The MikeTheTech driver is a different IDD and Apollo will not use it.
- This PC cannot test F4 until SudoVDA is installed. That is the 30-minute spike.

## 3. How the resolution is chosen

The client's request is used. Android only has to ask for its exact size.
- Android sends `&mode=WxHxFPS` in the launch URL (`nvstream/http/NvHTTP.java:782`), taken from `StreamConfiguration.setResolution(prefConfig.width, prefConfig.height)` (`Game.java:470`).
- Apollo's web UI text for `dd_resolution_option_vdisplay_desc` (en.json:244) says a virtual display uses the built-in modes plus the client-requested resolution and refresh rate.
- We already write `dd_resolution_option = auto` and `dd_refresh_rate_option = auto` (`apollo.rs:101-102`). Auto means "use the client's".
- Virtual display is chosen per client by `always_use_virtual_display` in `state.json` `named_devices`. `apollo.rs:672` and `:740` already handle that field (they only restore it to a bool). Per app there is "Always create Virtual Display" (en.json:120). Apollo also creates one when the client requests it (en.json:123 says so).
- Android resolution preference: `PreferenceConfiguration.java:72` defaults to `1280x720`. A "Native" option exists (`RES_NATIVE`, line 123), filled by `StreamSettings.java` around lines 380-520 via `getRealMetrics`. It is always normalised to landscape (`max`, `min`, line 380-381), so portrait is not offered.
- Android also locks orientation only for "squarish" screens (`Game.java:565`). Phones use the normal rotation path.
- Not verified: whether Apollo accepts a portrait `mode` such as 1080x2340 and honours odd aspect ratios (needs a real run). Android width and height may need rounding to even numbers.

## 4. Smallest F4

Goal: phone "Fit screen" toggle gives a virtual display at the phone's exact portrait or landscape size.

Changes, rough effort:
1. **Installer (about 0.5 day, `app/src-tauri/src/apollo.rs` plus a small `driver.rs` or function).** Add `ensure_sudovda()`, elevated only, modelled on the gamepad install. It runs the bundled `install.bat` equivalent once (cert import plus nefconc), then records a "driver installed" flag. Skip it if `pnputil` already lists SudoVDA. Add an uninstall.
2. **Settings (about 0.5 day, `apollo.rs conf_text`).** Per-device flag `always_use_virtual_display = true` in `state.json` for phones that opt in, plus a UI toggle. Keep `dd_resolution_option = auto`.
3. **Android (about 0.5 day, `E:\solinear-android\moonlight-android`).** Add a "Fit this screen" option that sets `prefConfig.width/height` to `getRealMetrics` as given (portrait allowed, rounded to even, capped by a bitrate/decoder limit). Edit `StreamSettings.java` (~380, 518) and `PreferenceConfiguration.java`.
4. **Test (about 0.5 day).** Real device, 3 orientations, reconnect, kill the app mid-stream.

Total about 2 days after the spike. Windows hosts only. Mac is out.

## Risks

- **Driver signing and trust.** `install.bat` adds the SudoVDA cert to Root and TrustedPublisher. That is a machine-wide trust change and AV tools may flag it, so it needs a clear, explicit confirm. The `.cat` is signed with that private cert, not by Microsoft (not independently verified here). Test on Secure Boot or HVCI machines.
- **Admin needed.** Installing needs elevation. Only do it on explicit user action, not silently at login. `apollo.rs:243-248` already has an `is_admin()` path to reuse.
- **Windows moving to a display that vanishes.** The virtual display is destroyed when the session ends. Apollo can set it primary (en.json:123), which is marked "Broken on Windows 11 24H2". Windows that were moved there may land off-screen or on the wrong monitor. Mitigate by leaving "primary" off, or by testing the revert delay (`dd_config_revert_delay`, en.json:211). Also test unplug and crash cases.
- **One display per stream.** Apollo streams one display at a time (see `docs/plan-lend-screen.md`), so F4 replaces the normal stream rather than adding a second screen.
- **Coexistence.** This PC already has MikeTheTech and Oray IDDs. They may fight for the same GPU outputs.
- **Odd resolutions.** Portrait or notched sizes might be rejected by encoder or driver.

## Next step

Spike on this PC (needs the owner's go-ahead, since it installs a driver and a root certificate): run `drivers\sudovda\install.bat` as admin, set `always_use_virtual_display` for one test device, then launch from the phone at 1080x2340.
