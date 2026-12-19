//! The low-level keyboard hook behind `crate::syskeys` (the decisions): installed only while the mouse is captured, removed on every way the capture ends.
//! It runs on its OWN thread with its own message loop, because the play thread blocks in decode and present and a slow hook delays every key press on the
//! whole system (Windows drops hooks that are too slow). The hook procedure only reads atomics and the foreground window, takes two locks that nobody else
//! holds for long (`try_lock`: if one is busy the key passes untouched), decides, and hands a swallowed key to the play thread through an mpsc channel
//! (a send never blocks); `Window::take_input` drains it into the ordinary key path. It looks only at the virtual-key code and flags of each event and
//! stores nothing but which of its own swallowed downs still wait for their up.
//! shortcut: not seen by the secure desktop (UAC, lock screen), and a foreground window of an elevated program may not be hooked: Windows' rule; never installed in a test.
use crate::syskeys::{Cmd, Ctx, Filter, KeyEvent, Lifecycle, Verdict};
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender};
use std::sync::Mutex;
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Off until `set_enabled(true)` (`play --system-keys`, `Config::capture_system_keys`): every path that does not ask has no hook.
static LIFE: Mutex<Lifecycle> = Mutex::new(Lifecycle::new(false));
static FILTER: Mutex<Option<Filter>> = Mutex::new(None);
static TX: Mutex<Option<Sender<KeyEvent>>> = Mutex::new(None);
/// The stream window while a hook exists, else 0.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// `now_ms()` at the play thread's last `drain`: a stalled play thread (which could not process Ctrl+Alt+G either) makes the hook inert.
static STAMP: AtomicU64 = AtomicU64::new(0);

struct Hooked {
    thread_id: u32,
    done: Receiver<()>,
    events: Receiver<KeyEvent>,
}

static HOOKED: Mutex<Option<Hooked>> = Mutex::new(None);

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `play --system-keys` (and the slot's `capture_system_keys`): off removes a hook that exists and keeps it from being installed.
pub fn set_enabled(on: bool) {
    lock(&LIFE).enabled = on;
    if !on {
        capture_ended();
    }
}

/// The mouse capture started (the cursor was hidden): the hook goes in, once.
pub fn capture_started(window: HWND) {
    // shortcut: install can block the window procedure for up to 2 s (the hook thread's answer), remove for up to 1 s; the LIFE lock is held across both so a start and an end cannot interleave.
    let mut life = lock(&LIFE);
    if life.capture_started() == Some(Cmd::Install) {
        install(window);
    }
}

/// Every end of a capture, and the window's drop (harmless when nothing is installed).
pub fn capture_ended() {
    let mut life = lock(&LIFE);
    if life.capture_ended() == Some(Cmd::Remove) {
        remove();
    }
}

/// The key events swallowed since the last call, oldest first.
pub fn drain() -> Vec<KeyEvent> {
    STAMP.store(now_ms(), Ordering::Relaxed);
    lock(&HOOKED).as_ref().map(|h| h.events.try_iter().collect()).unwrap_or_default()
}

/// A swallowed key as the window message the keyboard would have made (a system key, so the stream's key path forwards Tab and Esc too).
pub fn message(e: &KeyEvent) -> (u32, usize, isize) {
    let l = 1 | i32::from(e.scan) << 16 | i32::from(e.extended) << 24 | if e.down { 0 } else { 3 << 30 };
    (if e.down { WM_SYSKEYDOWN } else { WM_SYSKEYUP }, usize::from(e.vk), l as isize)
}

fn install(window: HWND) {
    let (tx, events) = channel();
    *lock(&TX) = Some(tx);
    *lock(&FILTER) = Some(Filter::default());
    WINDOW.store(window.0 as isize, Ordering::SeqCst);
    STAMP.store(now_ms(), Ordering::Relaxed);
    // A rendezvous: if the answer is not taken in time the hook thread sees the send fail and unhooks itself, so no hook outlives a failed install.
    let (ready_tx, ready) = sync_channel::<Option<u32>>(0);
    let (done_tx, done) = channel();
    let spawned = std::thread::Builder::new().name("solclient-keyhook".into()).spawn(move || unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc), module, 0) {
            Ok(hook) => {
                let mut m = MSG::default();
                let _ = PeekMessageW(&mut m, None, WM_USER, WM_USER, PM_NOREMOVE); // makes this thread's message queue, so a WM_QUIT posted at once is not lost
                if ready_tx.send(Some(GetCurrentThreadId())).is_err() {
                    let _ = UnhookWindowsHookEx(hook);
                    let _ = done_tx.send(());
                    return;
                }
                while GetMessageW(&mut m, None, 0, 0).0 > 0 {}
                let _ = UnhookWindowsHookEx(hook);
            }
            Err(e) => {
                eprintln!("system keys: the keyboard hook could not be installed ({e}); Win and Alt+Tab stay local");
                let _ = ready_tx.send(None);
            }
        }
        let _ = done_tx.send(());
    });
    match (spawned, ready.recv_timeout(Duration::from_secs(2))) {
        (Ok(_), Ok(Some(thread_id))) => *lock(&HOOKED) = Some(Hooked { thread_id, done, events }),
        _ => {
            WINDOW.store(0, Ordering::SeqCst);
            *lock(&TX) = None;
        }
    }
}

fn remove() {
    WINDOW.store(0, Ordering::SeqCst); // the hook stops swallowing at once, before it is gone
    if let Some(h) = lock(&HOOKED).take() {
        unsafe {
            if let Err(e) = PostThreadMessageW(h.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) {
                eprintln!("system keys: the hook thread could not be told to stop: {e}");
            }
        }
        // shortcut: waits at most 1 s for the thread; a stuck one is left to end by itself (its hook is already inert: WINDOW is 0)
        let _ = h.done.recv_timeout(Duration::from_secs(1));
    }
    *lock(&TX) = None;
}

unsafe extern "system" fn proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && swallow(w, l) {
        return LRESULT(1);
    }
    CallNextHookEx(None, code, w, l)
}

unsafe fn swallow(w: WPARAM, l: LPARAM) -> bool {
    let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
    let down = match w.0 as u32 {
        WM_KEYDOWN | WM_SYSKEYDOWN => true,
        WM_KEYUP | WM_SYSKEYUP => false,
        _ => return false,
    };
    let Ok(vk) = u8::try_from(k.vkCode) else { return false };
    let window = WINDOW.load(Ordering::SeqCst);
    let ctx = Ctx {
        active: window != 0 && GetForegroundWindow().0 as isize == window,
        age_ms: now_ms().saturating_sub(STAMP.load(Ordering::Relaxed)),
        shift: GetAsyncKeyState(VK_SHIFT.0 as i32) < 0,
        held: down && GetAsyncKeyState(i32::from(vk)) < 0, // the hook runs before the async state learns of this event
        injected: k.flags.0 & LLKHF_INJECTED.0 != 0,
        alt: k.flags.0 & LLKHF_ALTDOWN.0 != 0,
        ctrl: GetAsyncKeyState(VK_CONTROL.0 as i32) < 0,
    };
    let (Ok(mut filter), Ok(tx)) = (FILTER.try_lock(), TX.try_lock()) else { return false };
    let (Some(filter), Some(tx)) = (filter.as_mut(), tx.as_ref()) else { return false };
    if filter.decide(vk, down, &ctx) == Verdict::Pass {
        return false;
    }
    let _ = tx.send(KeyEvent { vk, scan: k.scanCode as u8, extended: k.flags.0 & LLKHF_EXTENDED.0 != 0, down });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::capture::Capture;

    /// The swallowed keys reach the stream's key path as keys (no hook is installed here).
    #[test]
    fn a_swallowed_key_becomes_an_ordinary_key_packet_and_its_up_follows() {
        let mut c = Capture::new((640, 480), (640, 480));
        for (vk, down) in [(0x5B, true), (0x09, true), (0x09, false), (0x5B, false)] {
            let (msg, w, l) = message(&KeyEvent { vk, scan: 0x5B, extended: vk == 0x5B, down });
            assert_eq!(msg, if down { WM_SYSKEYDOWN } else { WM_SYSKEYUP });
            c.message(msg, w, l);
        }
        assert_eq!(c.take().len(), 4, "Win down, Tab down, Tab up, Win up");
        let (msg, w, l) = message(&KeyEvent { vk: 0x1B, scan: 1, extended: false, down: true });
        c.message(msg, w, l);
        assert_eq!(c.take().len(), 1, "Alt+Esc / Ctrl+Esc reach the host (a plain Esc would close our window instead)");
        c.release_all();
        assert_eq!(c.take().len(), 1, "the Esc still down is let go");
    }

    /// Win+E: the hook's Win goes into the capture before the window's E, so the host sees Win first and E carries the Meta modifier.
    #[test]
    fn a_hook_key_queued_before_a_window_key_comes_out_first_and_modifies_it() {
        let mut c = Capture::new((640, 480), (640, 480));
        let (msg, w, l) = message(&KeyEvent { vk: 0x5B, scan: 0x5B, extended: true, down: true });
        c.message(msg, w, l);
        c.message(WM_KEYDOWN, 0x45, 0x12_0001);
        let got = c.take();
        let want = vec![crate::input::key(0x5B, true, 0, crate::input::MOD_META), crate::input::key(0x45, true, 0, crate::input::MOD_META)];
        assert_eq!(got, want);
    }
}
