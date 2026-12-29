<div align="center">

<img src="app/src-tauri/icons/128x128@2x.png" width="96" alt="Solinear logo">

# Solinear

**Game-grade remote desktop for your own devices. Free, open source, and no servers of ours in the way.**

**English** · [繁體中文](README.zh-TW.md) · [solinear.stream](https://www.solinear.stream)

**[Download the latest release](../../releases/latest)** for Windows, Mac, Android and [iOS](https://github.com/WindyCityJess/iOS-Solinear)

<img src="docs/images/devices.png" width="760" alt="Solinear's device list: each PC's card shows its own wallpaper, with a Play button, the connection type and the delay">

</div>

---

### Using AweSun, DeskIn or TeamViewer?

Can't game on it? Frame rate and picture quality behind a paywall? Every session going through someone else's servers?

### Tried the open-source way instead: Moonlight, Sunshine and Tailscale?

They're great: game-streaming latency, full frame rate, your own private network. But it's three apps to install and configure: ports, pairing PINs, settings files, permissions on every machine.

### Try Solinear.

Solinear puts **Moonlight**, **Sunshine/Apollo** and **Tailscale** together into one app. Install it, sign in once, and every computer on your account shows up with a **Play** button. No port forwarding, no PINs, no config files, and no subscription.

---

## What you get

- **Game-streaming quality.** Hardware encoding and decoding, high frame rates (capped at the host screen's refresh rate, e.g. 120 Hz on a MacBook Pro) and low latency. It's the same technology people use to stream games from their PC to their TV.
- **One-click connect.** Your devices find each other through your Tailscale account. Pairing happens automatically, and only devices signed in to *your* account can connect.
- **Works anywhere.** At home, from work or on mobile data. Connections go directly device to device whenever possible.
- **Zero servers of ours.** No relay, no account database, no telemetry. The only outside service is Tailscale's coordination, under your own account.
- **Your PCs, at a glance.** Each device card shows that PC's own wallpaper (only to you), how it's connected and the delay. Light and dark themes, or follow the system.
- **An in-stream toolbar** for fullscreen, gaming mode (captured mouse for 3D games), switching between the host's screens, quality and resolution, and lock / restart / shut down / Task Manager on the host.

  <img src="docs/images/toolbar.png" width="244" alt="The in-stream toolbar: screen 1/2, fullscreen, game mode, more">

- **Mac and Windows, both ways.** Stream a Mac from a PC or a PC from a Mac. Keyboard shortcuts carry across, so on a Mac streaming a Windows PC, Cmd+C copies.
- **Android client** with a ring mouse, its own keyboard bar, and a **game pad you can edit**: move and resize controls, add buttons for any key or mouse button, hold or toggle, an 8-way stick or a mouse stick, and look around in gaming mode. Pin a PC to your home screen or Quick Settings to connect, wake, lock or sleep it in one tap.
- **Clipboard and file sending** between your devices.
- **Invite a friend.** Let someone else stream your PC as a guest: **This PC → Guests → Invite a friend** copies one message with your Tailscale share link and the PC's 9-digit code. They paste it into **Devices → Connect with a code** (desktop or Android), accept the share, and you press Allow (or give them the password). You choose what guests may do and for how long.
- **Wake sleeping PCs from anywhere** with an optional [Solinear Waker](#solinear-waker-optional): a small ESP32 stick that stays on your home network and sends Wake-on-LAN when you press **Wake**.
- **AI control (opt-in).** A built-in MCP server lets an AI agent such as Claude look at and operate your own machines. It's off by default and switched on per machine, with a separate switch for running commands.
- **Looks after itself.** Updates install themselves (signed, and never mid-stream), **Check for updates** is in Settings, and a host whose streaming server stops restarts it on its own.
- **Plays nicely with what you have.** Solinear uses its own ports and its own network node, so it doesn't clash with a Tailscale, Moonlight, Sunshine or Apollo you already run.

<p align="center">
  <img src="docs/images/this-pc.png" width="49%" alt="This PC: let my other devices stream this PC, this PC's code and guests">
  <img src="docs/images/settings.png" width="49%" alt="Settings: theme, language and help">
</p>

## How it works

```mermaid
flowchart LR
    subgraph You["Device you stream TO"]
        A["Solinear app<br/>+ Moonlight (patched)"]
    end
    subgraph Host["PC or Mac you stream FROM"]
        B["Solinear app<br/>+ Apollo / Sunshine"]
    end
    A <-- "your private Tailscale network<br/>(direct when possible)" --> B
    W["Solinear Waker<br/>(optional, ESP32)"] -. "Wake-on-LAN" .-> B
    A -. "wake request" .-> W
```

1. **Network.** A small helper embeds a Tailscale node (`tsnet`), so your devices reach each other on your private tailnet without port forwarding.
2. **Host.** On the computer you stream from, Solinear sets up and runs the streaming server: a patched [Apollo](https://github.com/ClassicOldSong/Apollo) on Windows, [Sunshine](https://github.com/LizardByte/Sunshine) on Mac. On Windows it runs as a SYSTEM service, so the sign-in screen and admin prompts stream too.
3. **Client.** On the device you stream to, a patched [Moonlight](https://github.com/moonlight-stream/moonlight-qt) plays the stream, with Solinear's toolbar on top.
4. **Pairing.** A small Solinear agent on each host does the pairing handshake over the tailnet, and only for devices on the same account.

## Install

> Solinear is early software. Builds aren't code-signed yet, so Windows SmartScreen and macOS Gatekeeper will warn the first time.

### Windows

1. Download `Solinear-windows.msi` from the [latest release](../../releases/latest) and run it. If SmartScreen warns, click **More info → Run anyway**. Later builds update themselves from the [windows-build release](../../releases/tag/windows-build) (signed; never while a stream is running), or press **Settings → Check for updates**. To get new features early, turn on **Beta updates** in Settings (also on Mac and Android).
2. Open Solinear and click **Sign in with Tailscale**.
3. On the PC you want to stream **from**, open **This PC** and turn on **Let my other devices stream this PC**.
4. On the device you want to stream **to**, click **Play** next to that PC.

### Mac

1. Download `Solinear-mac.zip` from the [latest release](../../releases/latest), unzip it and drag Solinear into Applications. It updates itself from the [mac-build release](../../releases/tag/mac-build).
2. To stream **from** this Mac, also install Sunshine: `brew install lizardbyte/homebrew/sunshine`.
3. Open Solinear, sign in, and allow **Screen Recording** and **Accessibility** when macOS asks. Solinear re-asks by itself after an update if macOS forgot them.

### Android

Download `Solinear.apk` from the [latest release](../../releases/latest) and install it. It updates itself from the [android-build release](../../releases/tag/android-build). Android is a client: it streams your PCs and Macs, it can't be streamed.

### iPhone and iPad (community)

[Solinear for iOS](https://github.com/WindyCityJess/iOS-Solinear) by [WindyCityJess](https://github.com/WindyCityJess) is a separate project built on Solinear: it streams your PCs and Macs to an iPhone or iPad (iOS 17 or later). It isn't in the App Store: you sign and install it yourself, and with a free Apple ID you have to sign it again every 7 days. Its README has the steps. We don't build or test it, so please report problems with it [there](https://github.com/WindyCityJess/iOS-Solinear/issues).

### Solinear Waker (optional)

An always-on [ESP32-S3](waker/) (built and tested on a LilyGO T-Dongle-S3) that joins your tailnet and wakes sleeping PCs on its home network, so **Wake** works from anywhere. Its screen shows each step (who asked, which PC, packets sent).

The PC to wake needs a wired network connection, Wake-on-LAN switched on in its BIOS and network-card settings, and Fast Startup turned off if you want to wake it from shutdown. See [`waker/`](waker/) to build and flash it.

## Connect an AI

An AI app on one of your computers can look at and use your **other** computers. Both need Solinear, signed in to the same account.

1. On the computer the AI will use: **This PC → AI control → Let AI agents use this computer**. Running commands is a separate switch, and **Ask my phone first** makes it wait for your OK.
2. On the computer where the AI runs: **This PC → Connect an AI**. Press **Add** for Claude Code, or **Copy setup** and paste it into another app's MCP settings.
3. Start a new AI session and ask, for example, "take a screenshot of my office PC". Keep Solinear open.

By hand, for Claude Code on Windows (on a Mac the path is `/Applications/Solinear.app/Contents/MacOS/solinear`):

```powershell
claude mcp add --scope user solinear -- "C:\Program Files\Solinear\solinear.exe" mcp
```

## Build from source

| Part | Where | Notes |
|---|---|---|
| Desktop app (Windows, Mac) | [`app/`](app/) | Tauri 2 (Rust) and plain HTML/JS. On Windows: `app\stage-windows.ps1`, then `npx @tauri-apps/cli@2 build` in `app/src-tauri`. |
| Network helper | [`app/helper/`](app/helper/) | Go, embeds Tailscale's `tsnet`. Also built as the Android library with `gomobile`. |
| Streaming server (Windows) | [`apollo-patches/`](apollo-patches/) | Patches on Apollo 0.4.6, with build steps. |
| Player | [`moonlight-patches/`](moonlight-patches/) | Patches on moonlight-qt. |
| Android | [`android-patches/`](android-patches/) | Patches on moonlight-android, plus `release.ps1`. |
| Waker | [`waker/`](waker/) | ESP-IDF 5.3 firmware using [MicroLink](https://github.com/CamM2325/microlink) (an unofficial Tailscale client for ESP32). |

The design notes are in [app/CONTRACT.md](app/CONTRACT.md).

## Privacy

- Solinear runs **no servers**. Nothing about your devices or sessions is sent to us.
- Your devices connect over your own Tailscale tailnet. Tailscale's coordination service sees which of your devices exist (as with any Tailscale setup); the stream itself is end-to-end encrypted by WireGuard and goes directly between devices whenever possible.
- Hosts only pair with devices signed in to the same account, or with a guest you invited (your share link, the PC's code, and your Allow or password).

## Status

Early and moving fast. It's used daily across Windows, macOS and Android, but expect rough edges. Bug reports and pull requests are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md).

## Contributors

- [WindyCityJess](https://github.com/WindyCityJess): [Solinear for iOS](https://github.com/WindyCityJess/iOS-Solinear) (iPhone and iPad client)

## License

Solinear is free software under the **GNU General Public License v3.0**; see [LICENSE](LICENSE).

It builds on, and ships modified versions of, these projects:

| Project | License |
|---|---|
| [Moonlight](https://github.com/moonlight-stream) (moonlight-qt, moonlight-android) | GPL-3.0 |
| [Apollo](https://github.com/ClassicOldSong/Apollo) / [Sunshine](https://github.com/LizardByte/Sunshine) | GPL-3.0 |
| [Tailscale](https://github.com/tailscale/tailscale) (`tsnet`) | BSD-3-Clause |
| [MicroLink](https://github.com/CamM2325/microlink) (Waker firmware) | MIT |
| [Potato Workspace](https://github.com/Potato-dev-inc) (Potato-dev-inc), ACP client code in `app/src-tauri/src/acp/` | MIT |

Our changes to them are in [`moonlight-patches/`](moonlight-patches/), [`apollo-patches/`](apollo-patches/) and [`android-patches/`](android-patches/).

Solinear is not affiliated with Moonlight, Sunshine, Apollo, Tailscale, or any of the commercial products named above. All trademarks belong to their owners.
