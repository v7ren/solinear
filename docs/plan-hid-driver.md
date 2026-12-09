# Plan: game mouse through a virtual HID device

**Goal:** mouse aim in raw-input, anti-cheat games (Valorant first) feels the same as a mouse plugged into the PC.
**Not in scope:** keyboard (Vanguard accepts injected keys), absolute "desktop" mouse mode (keeps SendInput), Mac and Linux hosts.

## Why

The mouse audit (probe in `E:\solinear-build\probe-mouse`) found that Solinear's path is lossless: the counts match exactly and the added latency is under 1 ms. The problem is that Apollo injects with `SendInput`. Those events are flagged as injected, and GitHub reports (Apollo #1471 and #1479, Sunshine #4792) say Valorant ignores them. VirtualHere gets past this because the device looks like a real USB mouse, but sending raw USB reports over the network is what made aim feel uneven.

The fix is to keep Solinear's event stream and hand the moves to Windows as a HID mouse device, not as SendInput.

## Step 0: test before building anything

Connect with the desktop client, turn on gaming mode with Ctrl+Alt+Shift+M, and try Valorant. If aim works, stop here: the reports were about RDP and headless hosts.

## Design

```
client mouse -> Moonlight -> Apollo (patched) --IOCTL--> SolinearHid.sys (KMDF + VHF) -> Windows HID stack -> game (Raw Input)
                                   \-- driver missing or off --> SendInput (today's path)
```

### Driver: `SolinearHid.sys`
- A KMDF driver, root-enumerated as `ROOT\SolinearHid`. It uses the **Virtual HID Framework** (`VhfCreate`, `VhfReadReportSubmit`), which is in Windows 10 and later, so no USB emulation is needed.
- HID report descriptor: one mouse collection with 5 buttons, X/Y as **16-bit relative**, a wheel, and AC Pan (horizontal wheel). Nothing else.
- Control: a device interface with a single IOCTL, `{i16 dx, i16 dy, u8 buttons, i8 wheel, i8 hwheel}`. Each call becomes one input report.
- The interface ACL is `SYSTEM` + `Administrators` only (`D:P(A;;GA;;;SY)(A;;GA;;;BA)`), so a normal app cannot use it to inject. Apollo's service runs as SYSTEM.
- It keeps no state and has no timers. The driver should be about 300 lines.

### Apollo patch `0009`
- In `src/platform/windows/input.cpp`: for relative move, button and scroll, use the IOCTL when the driver handle is open, otherwise fall back to SendInput.
- Moves larger than int16 are split into chunks; Moonlight already does this.
- A new config key, `game_mouse = hid|sendinput`, sent from Solinear.

### Solinear host
- A Settings → Advanced switch: "Game mouse (driver)". It is off by default, and the text warns that some anti-cheats may object to virtual devices.
- New commands `solinear.exe driver install|remove|status`, run elevated:
  - install: `pnputil /add-driver SolinearHid.inf /install`, then create the root device with SetupAPI (`SetupDiCreateDeviceInfo`, then `UpdateDriverForPlugAndPlayDevices`);
  - remove: removes both the device and the driver package.
- The MSI uninstall runs `driver remove`.
- `/info` gets a `hid` flag, and the host UI shows whether the driver is "Active".

## Signing: the real blocker

- A kernel driver on Windows 11 with Secure Boot must be **Microsoft-signed** through Partner Center.
  - **Attestation signing** is enough for Windows 10 and 11 desktop (no hardware lab tests needed).
  - It needs an **EV code-signing certificate**. As far as I know, those are only issued to a registered business, and cost roughly US$250–600 a year. Verify both.
- **Test signing is useless for the real check:** Vanguard refuses to run while test-signing mode is on. Test signing is fine for developing the driver; testing Valorant needs the real signature.
- The unsigned work (driver, Apollo patch, host switch) can all be built and tested on a test-signing VM or PC first.

## Risks

- **Anti-cheat may block or flag the driver itself.** A new, unknown virtual mouse can look like a cheat tool, and there is no Riot whitelist for it that I know of. This could cost users more than the aim fix gains: in the worst case, an account flag. The switch stays opt-in, with a clear warning.
- Other anti-cheats (EAC, BattlEye) may treat virtual input devices differently. Test per game; don't promise.
- A kernel driver bug causes a blue screen. Keep the driver tiny and have no shared memory.

## Alternative if signing is out of reach: a USB dongle

A cheap RP2040 or ESP32-S3 board (about US$5–10) plugged into the host acts as a **real USB HID mouse**. Solinear sends it moves over USB serial and it plays them out.
- It needs no driver and no signing, and the device is real hardware.
- Downsides: the user has to buy and flash a board.
- Some cheat devices (KMBox-style) work the same way and Vanguard has gone after them by USB IDs and descriptor, so the same anti-cheat risk applies.

## Phases

1. **Step 0**, the user tests gaming mode.
2. The driver plus a test tool under `E:\solinear-build\hid`, on a test-signing PC. The existing probe confirms Raw Input sees the `ROOT\SolinearHid` device and that the counts match.
3. Apollo patch 0009 and the host switch and commands, with tests for the fallback and the config.
4. Get the EV cert, Partner Center account and attestation signing, then test Valorant for real.
5. Ship it in the MSI, off by default.

## Update: a route that avoids both the EV certificate and the dongle

**libvirtualhid** (LizardByte, the people behind Sunshine) does this with a **user-mode UMDF2 driver on Virtual HID Framework**: Raw Input-visible mice with 16-bit relative X/Y, 5 buttons, wheel and AC Pan.
- Its AMD64 release is signed with **Azure Trusted Signing**, not Microsoft driver signing. Only its ARM64 build needs Hardware Dev Center. That suggests a user-mode driver doesn't need the EV certificate and Partner Center.
- Licensing:
  - the library is MIT;
  - the driver and its broker service are "LB-SAL 1.0" (not read yet);
  - a paid licence, yearly or lifetime, is needed for Raw Input mice;
  - each licence allows 5 machine activations.
- Two ways to use this:
  1. **Buy or ship libvirtualhid**: depends on the LB-SAL terms and whether each Solinear user would have to pay.
  2. **Our own UMDF2 driver**: start from Microsoft's MIT `vhidmini2` sample and sign it with Azure Trusted Signing. Check whether Trusted Signing accepts individual developers in our country.
- They say nothing about anti-cheat. The same Vanguard risk applies.

## Pico test rig (no dongle in the product)

A Pico (RP2040/RP2350) running TinyUSB acts as a USB HID mouse plus a serial port. Apollo's mouse backend `pico` sends moves to it.
- It's only used to test "does Valorant accept a real-looking mouse, and does it feel right?" before any driver work.
- The Apollo backend switch in patch 0009 is reused by the driver later.

## Open questions

- Is there a registered business for the EV certificate? If not, the dongle or Step 0 are the only routes.
- Sunshine's docs mention a licensed "Virtual HID Driver" path. Check whether it exists and what its licence is; reusing it could skip phases 2 and 4.
