# Always reachable (F1 step 1): Windows PC stays on the list after a restart

## Problem
The app starts at logon (`autostart.rs`) and spawns `solinear-net` in the user's session (`net.rs`). After a restart
nobody is logged on, so there is no tailnet node, no agent and no stream.

## Design

### What runs before logon
| Piece | Today | With "always reachable" |
|---|---|---|
| Tailnet node, port forwards | child of the app | service `SolinearNet` = `solinear-net.exe --service <dir>`, auto start |
| Agent | in the app | in the app when it is attached; a small **standby agent** in the helper otherwise |
| Streaming server | service `SolinearStream` (SYSTEM, demand start) | same service, **auto** start |

The Tauri app does not run as a service. Only the Go helper does, so no webview, no AI control, no file or clipboard
code runs before logon.

### Account
`NT SERVICE\SolinearNet` (a virtual service account), **not SYSTEM**. It needs only the network and its own folder.
The standby agent does nothing that needs privileges.

### Files: `%ProgramData%\SolinearNet\`
| Path | Content | Access |
|---|---|---|
| `state\` | tsnet state (node key), `host.json` (owner + `/info` body), `net.log` | SYSTEM, Administrators, service |
| `attach\attach.json` | control API port and token, rewritten each service start | the above, plus **read** for the one user who enabled it |

Enabling deletes any folder already there first (ProgramData lets any user create folders, so one could be planted),
creates it fresh and removes inherited access.

The tsnet state is **copied** from `%APPDATA%\Solinear\net`, so the PC keeps its name and tailnet IP with no new
sign-in. The old copy stays for the fallback. Disabling copies the service's newer state back.

### Standby agent (nobody signed in)
Owner only; guests wait until the app runs.

| Request | Answer |
|---|---|
| `GET /info` | the body the app last saved, plus `standby: true` and a live `stream` flag |
| `POST /keys`, `/session`, `/cancel` | ok, nothing changes |
| everything else (`/pair`, `/action`, `/ai/*`, files, clipboard, input) | 503 "Nobody is signed in on this computer yet." |

A device must have paired once while the PC was signed in. Signing in happens through the stream itself: Apollo
runs as SYSTEM and can type on the sign-in screen (existing behaviour of `SolinearStream`, not re-verified here).

### How the app attaches
1. Start: if `attach.json` is readable and its control API answers, use it. No child helper.
2. It holds `GET /attach` open. While it is open, the service sends agent requests to the app. When the app quits,
   crashes or the user signs out, the connection drops and the standby agent takes over. This also stops a later
   process that grabs port 57980 from receiving the owner's requests.
3. No service registered: spawn the helper as a child, exactly as today. The same for another Windows user who
   may not read `attach.json` (they have an identity of their own).
   Registered but not answering: wait 3 s (starting it if the app is admin), then spawn the child so the app still
   works, and keep looking. When the service answers, the child is stopped and the app switches to it. Known limit:
   a service that is running but answers late leaves two nodes on one key for those seconds, and a service that
   stays running with a dead control API leaves them until a restart.
4. Service restarted (update, crash): the app re-reads `attach.json` and carries on.

The stream ports stay open across the hand-over, so signing in from a phone does not drop that stream.
Quitting the app leaves `SolinearStream` running. Turning hosting off still stops and removes it, and clears
`host.json`.

### Turning it on and off
No UI yet (`app/ui` belongs to another session). From an **administrator** prompt, with Solinear quit:

    solinear.exe always-reachable on | off | status | Out-Host

(`Out-Host` makes PowerShell wait and show the answer; the app is a windowed program.)

`on` requires: installed under Program Files (a service must not run an exe a normal user can overwrite), hosting
on, and a signed-in node.

### MSI (`app/src-tauri/windows/services.wxs`)
The app registers the services; the MSI only looks after them.

| MSI action | What happens |
|---|---|
| install | nothing is registered |
| upgrade | both services are stopped before files are replaced; `SolinearNet`, and `SolinearStream` if auto start, are started again; registration and ProgramData stay |
| uninstall | both services stopped and deleted, `%ProgramData%\SolinearNet` (node key) removed |

The app refreshes the standby `/info` on its hosting heartbeat. Known limits: changes made while the app is closed
are not seen, and network card addresses are read once per app run.

## Security surface
- **New at boot:** the tailnet node and stream forwards are up with nobody signed in. Access is by tailnet identity,
  as today (owner only before logon).
- **Control API** (login, logout, host, peer calls): loopback only, random token, readable by one user and admins.
  Malware running as that user could already read today's node state in `%APPDATA%`.
- **Sign-in screen exposed to the owner's devices:** anyone holding an unlocked, paired owner device reaches the
  Windows password prompt. That is what Parsec and RustDesk do too.
- **Already true, more visible now:** `SolinearStream` runs as SYSTEM and reads `sunshine.conf` from the user's
  `%APPDATA%`, so a non-elevated program of that user can make SYSTEM run commands (`global_prep_cmd`). This change
  does not add it, but auto start makes it apply from boot. Follow-up: move Apollo's config to ProgramData with the
  same ACL.

## Not in this step
Fingerprint unlock, macOS, a settings toggle, pairing or power actions before logon, firewall rule creation.

## Testing
**Without admin:** Rust and Go unit tests (attach and fallback, standby routes, lease hand-over, command lines,
ACL arguments); `candle`/`light` compile of the WiX fragment.

**Needs you at the PC** (nothing here has been installed or started):

1. Build and install the MSI (`app\release-windows.ps1`). Check hosting and one stream work as before.
2. Quit Solinear. Admin PowerShell: `& "C:\Program Files\Solinear\solinear.exe" always-reachable on | Out-Host`
3. `sc.exe qc SolinearNet` shows account `NT SERVICE\SolinearNet`, `AUTO_START`; `sc.exe qc SolinearStream` shows
   `AUTO_START` (it exists only while hosting is on).
4. `icacls C:\ProgramData\SolinearNet /T`: no `Users` or `Everyone`; your account only on `attach`.
5. Required before the restart test (the service learns whom to host for only when the app attaches).
   Open Solinear: still signed in, same device name and IP, no second `solinear-net.exe` in Task Manager. Stream once.
6. Restart the PC, **do not sign in**. From the phone: the PC is online; connect, see the sign-in screen, type the password.
7. During that stream, sign in: the stream must not drop when Solinear starts.
8. Sign out (not restart): still reachable. Quit Solinear from the tray: still reachable.
9. In the app (signed in): switch hosting off, restart: the PC must refuse connections. Switch it on again.
10. Check the path from the phone before logon is "direct"; if relayed, add an inbound UDP firewall rule for
    `solinear-net.exe`.
11. Quit Solinear, install a newer MSI over it by hand and do **not** open the app: `sc.exe query SolinearNet` and
    `sc.exe query SolinearStream` both say `RUNNING`, and the phone can still stream. Settings are kept.
    Then the fallback: quit Solinear, `sc.exe config SolinearNet start= disabled`, `sc.exe stop SolinearNet`, open
    Solinear: the window appears within a few seconds, signed in. `sc.exe config SolinearNet start= auto`,
    `sc.exe start SolinearNet`: the app switches over (one `solinear-net.exe` left).
12. `always-reachable off` (same way as `on`): service gone, ProgramData folder gone, app still signed in.
13. Uninstall: `sc.exe query SolinearNet` and `SolinearStream` both report "does not exist".
14. Check your own `SunshineService` (port 47989) is untouched throughout.
