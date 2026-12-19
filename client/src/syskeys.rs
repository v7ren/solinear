//! Win key and Alt+Tab (and Alt+Esc, Ctrl+Esc) while the mouse is captured: the decisions only, no Win32 in it. The low-level keyboard hook
//! (`win::syskeys`) asks `Filter::decide` for every key event it sees and swallows (does not pass to Windows) what it says; the swallowed keys become
//! ordinary key events for the stream, so `send_input` stays their only gate. `Lifecycle` says when the hook exists: from capture start to every kind of end.
use crate::mousecap::{VK_G, VK_S};

pub const VK_TAB: u8 = 0x09;
pub const VK_ESCAPE: u8 = 0x1B;
pub const VK_LWIN: u8 = 0x5B;
pub const VK_RWIN: u8 = 0x5C;
/// The hook goes inert when the play thread has not looked at the key queue for this long (it could not process Ctrl+Alt+G either).
pub const STALL_MS: u64 = 250;

/// What the hook knows about one key event.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ctx {
    /// Capture is on AND our window is the foreground window, checked again inside the hook for every event.
    pub active: bool,
    /// LLKHF_INJECTED: sent by other software (a remote-control tool, an on-screen keyboard); never captured, so nothing of ours or theirs is swallowed.
    pub injected: bool,
    /// LLKHF_ALTDOWN: Alt is down for this event.
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    /// For a down: Windows already holds this key (its async state is down): the key was pressed before capture began, so it is Windows' to finish.
    pub held: bool,
    /// Milliseconds since the play thread last drained the key queue.
    pub age_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Swallow,
    Pass,
}

/// The keys that would leave the window: Win, Alt+Tab (and with Shift), Alt+Esc, Ctrl+Esc. Never our own toggles (Ctrl+Alt+G, Ctrl+Alt+S): the
/// keyboard must always be able to release the capture.
fn wanted(vk: u8, c: &Ctx) -> bool {
    if (vk == VK_G || vk == VK_S) && c.ctrl && c.alt {
        return false;
    }
    match vk {
        VK_LWIN | VK_RWIN => true,
        VK_TAB => c.alt,
        VK_ESCAPE => (c.alt || c.ctrl) && !c.shift, // Ctrl+Shift+Esc (Task Manager) always works
        _ => false,
    }
}

/// Remembers which downs were swallowed, so their ups are swallowed too (an up without its down would reach Windows alone: for the Win key that
/// could open the Start menu).
pub struct Filter {
    swallowed: [bool; 256],
}

impl Default for Filter {
    fn default() -> Self {
        Filter { swallowed: [false; 256] }
    }
}

impl Filter {
    pub fn decide(&mut self, vk: u8, down: bool, c: &Ctx) -> Verdict {
        if !down {
            return if std::mem::take(&mut self.swallowed[vk as usize]) { Verdict::Swallow } else { Verdict::Pass };
        }
        if c.held {
            self.swallowed[vk as usize] = false; // Windows saw this key go down: it gets the repeats and the up too
            return Verdict::Pass;
        }
        if c.active && c.age_ms <= STALL_MS && !c.injected && wanted(vk, c) {
            self.swallowed[vk as usize] = true;
            Verdict::Swallow
        } else {
            Verdict::Pass
        }
    }
}

/// A swallowed key as the stream's key path wants it (`Capture::message`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub vk: u8,
    pub scan: u8,
    pub extended: bool,
    pub down: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Install,
    Remove,
}

/// When the hook exists: installed at capture start, removed at every end (toggle, focus or activation loss, minimise, close, the outside setter,
/// the window's drop), never twice, never when the option is off.
pub struct Lifecycle {
    pub enabled: bool,
    installed: bool,
}

impl Lifecycle {
    pub const fn new(enabled: bool) -> Lifecycle {
        Lifecycle { enabled, installed: false }
    }

    /// Capture started (the cursor was hidden).
    pub fn capture_started(&mut self) -> Option<Cmd> {
        (self.enabled && !std::mem::replace(&mut self.installed, true)).then_some(Cmd::Install)
    }

    /// Any capture end, or the window's drop (run again harmlessly).
    pub fn capture_ended(&mut self) -> Option<Cmd> {
        std::mem::take(&mut self.installed).then_some(Cmd::Remove)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> Ctx {
        Ctx { active: true, ..Ctx::default() }
    }

    fn down(vk: u8, c: Ctx) -> Verdict {
        Filter::default().decide(vk, true, &c)
    }

    #[test]
    fn win_alt_tab_alt_esc_and_ctrl_esc_are_swallowed_while_active() {
        assert_eq!((down(VK_LWIN, on()), down(VK_RWIN, on())), (Verdict::Swallow, Verdict::Swallow));
        assert_eq!(down(VK_TAB, Ctx { alt: true, ..on() }), Verdict::Swallow);
        assert_eq!(down(VK_TAB, Ctx { alt: true, ctrl: true, ..on() }), Verdict::Swallow);
        assert_eq!(down(VK_ESCAPE, Ctx { alt: true, ..on() }), Verdict::Swallow);
        assert_eq!(down(VK_ESCAPE, Ctx { ctrl: true, ..on() }), Verdict::Swallow);
    }

    #[test]
    fn everything_else_passes() {
        assert_eq!(down(VK_TAB, on()), Verdict::Pass, "Tab alone");
        assert_eq!(down(VK_ESCAPE, on()), Verdict::Pass, "Esc alone closes our window the normal way");
        for vk in [0x41, 0x0D, 0x70, 0xA4, 0xA2, 0x20] {
            assert_eq!(down(vk, Ctx { alt: true, ctrl: true, ..on() }), Verdict::Pass, "vk {vk:#x}");
        }
    }

    #[test]
    fn our_own_toggles_are_never_swallowed() {
        let both = Ctx { alt: true, ctrl: true, ..on() };
        assert_eq!((down(VK_G, both), down(VK_S, both)), (Verdict::Pass, Verdict::Pass));
        // even if a later table change listed them
        assert!(!wanted(VK_G, &both) && !wanted(VK_S, &both));
    }

    #[test]
    fn nothing_is_swallowed_when_capture_is_off_the_window_is_not_in_front_or_the_event_is_injected() {
        for c in [Ctx::default(), Ctx { active: false, alt: true, ..Ctx::default() }, Ctx { injected: true, ..on() }] {
            assert_eq!(down(VK_LWIN, c), Verdict::Pass);
            assert_eq!(down(VK_TAB, Ctx { alt: true, ..c }), Verdict::Pass);
            assert_eq!(down(VK_ESCAPE, Ctx { ctrl: true, ..c }), Verdict::Pass);
        }
    }

    #[test]
    fn a_stalled_play_thread_makes_the_hook_inert_and_task_manager_always_works() {
        assert_eq!(down(VK_LWIN, Ctx { age_ms: STALL_MS, ..on() }), Verdict::Swallow);
        assert_eq!(down(VK_LWIN, Ctx { age_ms: STALL_MS + 1, ..on() }), Verdict::Pass);
        assert_eq!(down(VK_TAB, Ctx { alt: true, age_ms: 5000, ..on() }), Verdict::Pass);
        assert_eq!(down(VK_ESCAPE, Ctx { ctrl: true, shift: true, ..on() }), Verdict::Pass, "Ctrl+Shift+Esc");
        assert_eq!(down(VK_ESCAPE, Ctx { alt: true, shift: true, ..on() }), Verdict::Pass);
    }

    #[test]
    fn a_key_held_before_capture_began_is_left_to_windows_repeats_and_up() {
        let mut f = Filter::default();
        let held = Ctx { held: true, ..on() };
        assert_eq!(f.decide(VK_LWIN, true, &held), Verdict::Pass, "auto-repeat of a Win pressed before capture");
        assert_eq!(f.decide(VK_LWIN, true, &held), Verdict::Pass);
        assert_eq!(f.decide(VK_LWIN, false, &on()), Verdict::Pass, "and its up");
        // a stale swallowed mark does not survive Windows holding the key
        assert_eq!(f.decide(VK_LWIN, true, &on()), Verdict::Swallow);
        assert_eq!(f.decide(VK_LWIN, true, &held), Verdict::Pass);
        assert_eq!(f.decide(VK_LWIN, false, &on()), Verdict::Pass);
    }

    #[test]
    fn an_up_follows_its_swallowed_down_and_only_that() {
        let mut f = Filter::default();
        assert_eq!(f.decide(VK_LWIN, false, &on()), Verdict::Pass, "an up whose down Windows saw is Windows'");
        assert_eq!(f.decide(VK_LWIN, true, &on()), Verdict::Swallow);
        assert_eq!(f.decide(VK_LWIN, true, &on()), Verdict::Swallow, "auto-repeat");
        assert_eq!(f.decide(VK_LWIN, false, &Ctx::default()), Verdict::Swallow, "even if capture ended meanwhile");
        assert_eq!(f.decide(VK_LWIN, false, &on()), Verdict::Pass, "only once");
        // Alt stays Windows' own: it is not in the list
        assert_eq!(f.decide(0xA4, true, &Ctx { alt: true, ..on() }), Verdict::Pass);
    }

    #[test]
    fn the_hook_is_installed_once_per_capture_and_removed_on_every_end() {
        let mut l = Lifecycle::new(true);
        assert_eq!(l.capture_ended(), None, "nothing to remove");
        assert_eq!(l.capture_started(), Some(Cmd::Install));
        assert_eq!(l.capture_started(), None, "no double install");
        assert_eq!(l.capture_ended(), Some(Cmd::Remove));
        assert_eq!(l.capture_ended(), None, "no double remove (the window's drop after a release)");
        assert_eq!(l.capture_started(), Some(Cmd::Install), "and again for the next capture");
        assert_eq!(l.capture_ended(), Some(Cmd::Remove));
    }

    #[test]
    fn with_the_option_off_it_is_never_installed() {
        let mut l = Lifecycle::new(false);
        assert_eq!((l.capture_started(), l.capture_ended()), (None, None));
    }
}
