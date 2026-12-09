# Plan: Lend a screen

The owner keeps using screen 1, games included. Screen 2 is lent to a guest, who streams only screen 2 and controls it. Guest input must never use SendInput, never move the real cursor, and never take foreground focus.

## Verdict

**Not viable as specified.** The probe shows that clicking and typing into mainstream apps without ever taking focus cannot be done.

- **UI Automation:** Invoke, Toggle and SetValue made the target window foreground on every trial: 10 of 10 on Edge and 10 of 10 on Explorer, driven from a background process.
- **PostMessage click + WM_CHAR:** works in Edge, but Edge became foreground in 6 of 10 trials (click and typing were not separated). Chrome showed no PostMessage steals in run 1 but was not re-tested.
- **XAML-island UI** (Win11 Notepad, the Explorer command bar and search box): it ignores posted mouse and keyboard messages completely, so only UI Automation reaches it, and that steals focus.
- **Focus-free and working:** WM_MOUSEWHEEL in Edge/Chrome, Explorer and VS Code (not Notepad), and posted clicks in VS Code (run 1 only).
- **Bigger blocker found while planning:** Apollo streams one display (`output_name` is a single global setting in apollo.rs). Lending screen 2 would also switch the owner's own remote sessions to screen 2. A real lend needs a second Apollo instance (own ports and config) bound to screen 2 for the guest. See build step 0.

The focus guard can put focus back afterwards (verified, see below), but that is cleanup after the fact, not prevention. A flip of even a few milliseconds can minimize an exclusive-fullscreen game or drop a keypress.

**Options for the owner to decide:**

- **A. Lend with guarded focus** (recommended if the feature goes ahead):
  - PostMessage first, then UI Automation as a fallback, with the focus guard snapping focus back right away.
  - While the owner's foreground window is fullscreen (a game), the guest gets view and scroll only. Clicks and typing are held until the owner leaves fullscreen, and a note on screen 2 says so.
  - When the owner is on normal desktop apps, guest clicks are allowed and may cause a short focus flicker.
- **B. View + scroll + pointer only:** this keeps the hard rule fully, but it is a much smaller feature.
- **C. Real isolation:** a second interactive session (needs Windows Server/RDS multi-session, not Pro), a VM, or a second machine. Out of scope.
- **Later option, either way:** an Interception-style filter driver for two USB keyboards. It needs a driver install and admin rights.

Phase 3 (implementation) was **not started**. It waits for this decision.

## Probe results

The probe ran on 2026-12-02 with 2 monitors, targeting DISPLAY2. The raw data is in `E:\solinear-build\probe-lend\results.md`.

Run 1 timed each app and method. Run 2 used a separate holder process and a background driver, with an EVENT_SYSTEM_FOREGROUND hook, and discarded any trial with human input.

| App | Click button/link | Type text | Scroll | ElementFromPoint + act |
|---|---|---|---|---|
| Edge | UIA works, **steals 10/10**; PostMessage works | UIA SetValue works, steals 10/10; posted click + WM_CHAR works, **steals 6/10** | UIA steals; **WM_MOUSEWHEEL works, 0/10** | UIA works, steals |
| Chrome (run 1 only) | same as Edge; UIA steals every time; PostMessage no steal seen | same | same | same |
| Notepad (Win11, XAML) | UIA works, steals; PostMessage **fails** | UIA works, steals; WM_CHAR/WM_SETTEXT **fail** | all fail (no ScrollPattern, wheel ignored) | partial, steals |
| Explorer | UIA works, **steals 10/10**; PostMessage **fails** | UIA works (search box), steals 10/10; PostMessage fails | UIA steals; **WM_MOUSEWHEEL on DirectUIHWND works, no steal** | works after descending, steals |
| VS Code (Electron) | UIA Toggle works, steals; **PostMessage works, no steal** | PostMessage click + WM_CHAR works, steals 2/4; UIA SetValue fails | **WM_MOUSEWHEEL works, no steal**; UIA fails | works after walking up, steals |
| Word, Discord | not tested (the user's own instances were running) | | | |

Notes:
- Only Edge and Explorer were re-tested with a separate holder process and background driver. Chrome, Notepad and VS Code rows are from run 1, where the driver process owned the foreground (focus results there are less reliable). WM_VSCROLL never worked anywhere. The cursor never moved.
Not probed: modifier combos (posted key messages don't update key state, so Ctrl+C etc. likely fail), drag, right-click, hover and popup menus. Every valid trial had the owner idle; with the owner typing, keystrokes during a focus flip land in the guest's window, not just get dropped.
- In Chromium the UIA tree fills in 1 to 3 s after the first query, so a lookup needs a retry.
- **ElementFromPoint:** on XAML islands it returns a bridge pane, so a lookup must descend to the smallest actionable element. On Chromium and VS Code it returns glyph children, so a lookup must walk up to the first actionable ancestor.
- Calling SetValue on an Explorer list item renamed a file. Lend mode must never call SetValue on list items.
- **Restoring focus:** a background process got focus back to the holder with SetForegroundWindow 45 of 45 times after a steal by the target. When some unrelated window was in front, restore only worked after the holder process called `AllowSetForegroundWindow(ASFW_ANY)`. In the real feature the owner's game is that holder and will not call it. So restoring focus to a game the owner switched to by hand is not guaranteed. Restoring right after our own steal was reliable.

## Architecture (option A; B is a subset)

### New module `lend.rs` (host)
- **`Lend { guest: String, screen: String }`** is one active lend, persisted in config next to the guests list. Exactly one at a time.
- **`LendInjector`** implements the existing `input::Injector` trait:
  - `In::Move` comes in as relative pixels, as now. It updates a virtual pointer clamped to the lent monitor's rect from `screens.rs`. The real cursor is never touched.
  - Button events hit-test at the virtual pointer and then:
    1. post `WM_LBUTTONDOWN/UP` to the deepest child HWND under that point (`WindowFromPoint`-style lookup that skips the overlay window);
    2. if the window class is a known XAML or DirectUI host, use the UIA pattern on the element under the point instead (option A only, never while the owner is fullscreen).
  - `In::Scroll` posts `WM_MOUSEWHEEL` with screen coordinates in lParam.
  - `In::Key` posts `WM_KEYDOWN/UP`, plus `WM_CHAR` for printable keys, to the window last clicked on screen 2.
  - **Banned calls:** SendInput, SetCursorPos, SetForegroundWindow, SetFocus, and UIA SetValue on list items. A unit test greps `lend.rs` for these names. The focus guard must call SetForegroundWindow to restore the owner's window, so it lives in its own file, `lend_guard.rs`.
- **Fail closed:** if a point is off the lent monitor, the screen can't be resolved, or there is no target HWND, the event is dropped. It never falls back to the owner's SendInput path. `control::target()` falls back to the primary screen, so lend must not use it. It uses a strict lookup that returns `None` instead.

### Routing (`input.rs`, `agent.rs`, `guests.rs`)
- Today `/input` is owner-only.
- With a lend set, `/input` from that guest is allowed and goes to a second `Input` instance built on `LendInjector`. It has its own sid/seq state, so the owner's batches and the guest's batches never mix.
- `/input` from any other guest stays 403.
- The guest's Apollo permission bits stay **view-only** (`perm_bits` with input off). Moonlight's native input from the guest is then dropped by Apollo, because it would use SendInput.
- The guest's screen cannot be pinned per guest today: `/screen` is already denied to guests (guests.rs gate) and `output_name` is global. Pinning needs the second Apollo instance (step 0); the guest is paired only with that instance, so it cannot reach screen 1. Every AI, command and agent endpoint stays denied.
- The guest's ask-on-connect (`/session` in agent.rs) still runs first. `approve.rs` (ask-my-phone for AI ops) is unchanged; lend never opens AI ops. Only the owner can set a lend. `/session` would reply `lent: true` (assumption: the reply is free-form JSON, as the tests suggest).

### Focus guard (in `lend.rs`)
- A thread with `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` remembers the last foreground window that is not on screen 2. That is the owner's window.
- When a window whose rect is mostly on the lent monitor becomes foreground, it calls `SetForegroundWindow(owner_last)` within one hook callback, and shows "focus returned to screen 1" in the overlay for 2 s.
- The decision is a pure function, `fn on_foreground(new: Win, owner_last: Option<Win>, lent: Rect) -> Action`, with unit tests.
- The fullscreen check is a pure function too: the foreground window rect covers its monitor and is not on screen 2. It gates option A's clicks and typing.

### Overlay cursor (in `lend.rs`)
- One layered window per lend, owned by the host process, with `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`, about 32x32.
- It is moved with `SetWindowPos(SWP_NOACTIVATE)` to the virtual pointer and shows the note text.
- It is not excluded from capture (no `WDA_EXCLUDEFROMCAPTURE`), so Apollo streams it to the guest.

### Snap-back
- The same hook thread also listens for `EVENT_SYSTEM_MOVESIZEEND`. If a window that started on screen 2 ends up mostly on screen 1, it is moved back to its previous rect with `SetWindowPos(SWP_NOACTIVATE)`.
- The decision is a pure function, `fn snap_back(before: Rect, after: Rect, lent: Rect, owner: Rect) -> Option<Rect>`.

## Host UI
- In the Guests panel, each guest gets a "Lend a screen" picker, filled from `screens.rs`. The primary monitor is shown but disabled.
- While a lend is active, a banner shows "Screen 2 lent to friend@... — Stop".
- Stopping the lend, or the guest expiring or disconnecting, clears the lend and destroys the overlay.

## Clients
- **Android:**
  - In lend mode the stream view sends mouse, touch and keyboard to `/input` (the existing trackpad sender, with sid/seq) instead of Moonlight's input channel. Apollo would drop the Moonlight input anyway, because the guest is view-only.
  - OTG keyboard and mouse events go the same way.
  - The client learns that it is in lend mode from the `/session` reply, as `lent: true`.
- **Desktop client:** the same switch, in a later phase.

## Security rules
- A lent guest gets exactly one screen and only the cursor-free injector.
- They never get SendInput, AI tools, commands, the agent, or other screens. Clipboard and files stay governed by the existing perms.
- Lend input is dropped while no lend is set, and outside the lent rect.
- Only the owner can set a lend, through a host UI command, not through HTTP.

## Tests
- **lend routing:** a guest without a lend gets 403 on `/input`; with a lend the input goes to `LendInjector`, never to the owner's injector; the owner's input is unaffected; points off the screen are dropped.
- **Pointer:** the virtual pointer is clamped to the lent rect; relative moves accumulate; the real cursor API is never called. A fake hit-tester and a fake poster record what was posted.
- **Guard:** the `on_foreground` decisions are table-driven, the fullscreen check gates clicks, and `snap_back` is covered.
- **Banned API grep test** on `lend.rs`.
- **Manual:** the probe scripts in `E:\solinear-build\probe-lend` double as a smoke test on a two-monitor PC.

## Build order
0. Decide A/B/C. Then two short checks: (a) probe click-only vs WM_CHAR-only on Edge and Chrome with the separate-holder setup, to see if a flicker-free PostMessage tier exists for Chromium; (b) prove a second Apollo instance can run bound to screen 2 next to the main one, without touching the user's SunshineService.
1. `lend.rs` pure logic: the virtual pointer, `on_foreground`, `snap_back`, the fullscreen check, and their tests.
2. The routing: a second `Input` with `LendInjector`, the guest gate in `agent.rs`/`guests.rs`, view-only Apollo perms, and the guest pairing with the second Apollo instance. Plus tests.
3. The Win32 backends: the hit test, PostMessage, the UIA fallback (option A), the hook thread, and the overlay window.
4. The host UI picker and banner.
5. Android lend mode (`/input` routing, OTG).
6. The desktop client lend mode.
7. Later options: a filter driver for real two-keyboard input, and session or VM isolation.
