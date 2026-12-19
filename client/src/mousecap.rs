//! Mouse capture for 3D games, as a state machine with no Win32 in it: the window glue feeds events and carries out the
//! returned actions (clip and hide the cursor, send packets). Ctrl+Alt+G toggles. While captured, raw relative deltas
//! become relative mouse-move packets (SPEC input 3: big-endian i16 pairs, a larger delta is split over several packets).
//! Released by the toggle, losing focus or activation, minimising, closing and drop; it is never re-captured by a focus
//! return, only by the toggle again.
use crate::input;

pub const VK_G: u8 = 0x47;
pub const VK_S: u8 = 0x53;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Confine the cursor to the client area (again after a move or resize).
    Clip,
    Unclip,
    /// One `ShowCursor(false)` / `ShowCursor(true)`; the machine emits them strictly in pairs.
    Hide,
    Show,
    /// Key ups for every key still down (the Ctrl and Alt of the toggle were already sent): no stuck modifiers on the host.
    ReleaseKeys,
    Send(Vec<u8>),
    /// Ctrl+Alt+S: the stats overlay on or off (same swallowing and modifier ups as the mouse toggle).
    ToggleStats,
    /// Ctrl+Alt+Shift+Q, X, D (`shortcuts`): the window closes, goes borderless or back, is minimised. Made by `Capture`, carried out by the window.
    Quit,
    Fullscreen,
    Minimise,
}

#[derive(Default)]
pub struct MouseCap {
    captured: bool,
    /// `play --capture-mouse`: capture when the window first gets focus.
    armed: bool,
    /// `--mouse absolute`: the pointer stays free, nothing is ever captured.
    absolute: bool,
    /// The key (G or S) of a toggle that is down, 0 = none: its repeats and its up are swallowed too.
    held: u8,
    /// Nothing starts a capture now (`hold_off`).
    held_off: bool,
    out: Vec<Action>,
}

impl MouseCap {
    pub const fn new() -> MouseCap {
        MouseCap { captured: false, armed: false, absolute: false, held: 0, held_off: false, out: Vec::new() }
    }

    pub fn arm(&mut self) {
        self.armed |= !self.held_off;
    }

    /// While on (the stream is away and being reopened), asking for a capture does nothing: not the toggle, not `arm`, not a first focus.
    /// A capture that runs stays, and every way of releasing it still works.
    pub fn hold_off(&mut self, on: bool) {
        self.held_off = on;
    }

    pub fn captured(&self) -> bool {
        self.captured
    }

    pub fn absolute(&self) -> bool {
        self.absolute
    }

    pub fn set_absolute(&mut self, on: bool) {
        self.absolute = on;
        if on && self.captured {
            self.leave();
        }
    }

    /// Ctrl+Alt+Shift+M: absolute starts by letting go of the mouse, relative captures it.
    pub fn toggle_absolute(&mut self) {
        self.set_absolute(!self.absolute);
        if !self.absolute {
            self.enter();
        }
    }

    /// Ctrl+Alt+G and Ctrl+Alt+Shift+Z.
    pub fn toggle(&mut self) {
        if self.captured {
            self.leave();
        } else {
            self.enter();
        }
    }

    pub fn take(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.out)
    }

    /// A key event; true when the machine consumed it (the toggle key is never forwarded to the host).
    pub fn key(&mut self, vk: u8, down: bool, ctrl: bool, alt: bool) -> bool {
        if vk != VK_G && vk != VK_S {
            return false;
        }
        if !down {
            return std::mem::take(&mut self.held) == vk;
        }
        if self.held == vk {
            return true;
        }
        if !(ctrl && alt) {
            return false;
        }
        self.held = vk;
        self.out.push(Action::ReleaseKeys);
        if vk == VK_S {
            self.out.push(Action::ToggleStats);
        } else {
            self.toggle();
        }
        true
    }

    /// The window got focus: the first time, an armed capture starts.
    pub fn focused(&mut self) {
        if !self.held_off && std::mem::take(&mut self.armed) && !self.captured {
            self.enter();
        }
    }

    /// Focus or activation lost, minimised, closing, drop: release; nothing captures again by itself.
    pub fn release(&mut self) {
        self.armed = false;
        self.held = 0; // the up may never arrive here
        if self.captured {
            self.leave();
        }
    }

    /// The window moved or changed size: the clip rectangle must follow.
    pub fn moved(&mut self) {
        if self.captured {
            self.out.push(Action::Clip);
        }
    }

    /// A raw relative delta; ignored when not captured.
    pub fn delta(&mut self, mut dx: i32, mut dy: i32) {
        if !self.captured {
            return;
        }
        while dx != 0 || dy != 0 {
            let (sx, sy) = (dx.clamp(-32767, 32767), dy.clamp(-32767, 32767));
            self.out.push(Action::Send(input::mouse_move(sx as i16, sy as i16)));
            (dx, dy) = (dx - sx, dy - sy);
        }
    }

    fn enter(&mut self) {
        if self.held_off || self.absolute || self.captured {
            return;
        }
        self.captured = true;
        self.out.extend([Action::Clip, Action::Hide]);
    }

    fn leave(&mut self) {
        self.captured = false;
        self.out.extend([Action::Unclip, Action::Show]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toggle(m: &mut MouseCap) -> Vec<Action> {
        assert!(m.key(VK_G, true, true, true));
        assert!(m.key(VK_G, false, false, false));
        m.take()
    }

    /// Hides minus shows over a list of actions.
    fn hidden(a: &[Action]) -> i32 {
        a.iter().map(|x| i32::from(*x == Action::Hide) - i32::from(*x == Action::Show)).sum()
    }

    #[test]
    fn asking_for_capture_without_focus_changes_nothing_until_focus_and_asking_again_while_captured_is_a_no_op() {
        let mut m = MouseCap::default();
        m.arm(); // `set_mouse_capture(true)` while the window has no focus
        assert!(m.take().is_empty() && !m.captured(), "no clip, no hide without focus");
        m.focused();
        assert_eq!(m.take(), [Action::Clip, Action::Hide]);
        m.arm(); // asked again while captured
        m.focused();
        assert!(m.take().is_empty() && m.captured());
        m.release(); // `set_mouse_capture(false)`
        assert_eq!(m.take(), [Action::Unclip, Action::Show]);
        m.release();
        assert!(m.take().is_empty(), "releasing when not captured does nothing");
        m.arm();
        m.release(); // off cancels an arming that never got focus
        m.focused();
        assert!(m.take().is_empty() && !m.captured());
    }

    #[test]
    fn toggle_on_and_off_releases_keys_and_balances_the_cursor() {
        let mut m = MouseCap::default();
        assert_eq!(toggle(&mut m), [Action::ReleaseKeys, Action::Clip, Action::Hide]);
        assert!(m.captured());
        assert_eq!(toggle(&mut m), [Action::ReleaseKeys, Action::Unclip, Action::Show]);
        assert!(!m.captured());
    }

    #[test]
    fn the_toggle_key_is_not_forwarded_but_other_g_presses_are() {
        let mut m = MouseCap::default();
        assert!(!m.key(VK_G, true, false, false) && !m.key(VK_G, true, true, false) && !m.key(VK_G, true, false, true));
        assert!(!m.key(VK_G, false, false, false));
        assert!(!m.key(0x41, true, true, true));
        assert!(m.key(VK_G, true, true, true));
        assert!(m.key(VK_G, true, true, true), "auto-repeat is swallowed and does not toggle back");
        assert!(m.captured());
        assert!(m.key(VK_G, false, false, false));
        assert!(!m.key(VK_G, false, false, false), "an up without a swallowed down is forwarded");
    }

    #[test]
    fn focus_loss_releases_and_a_focus_return_does_not_capture_again() {
        let mut m = MouseCap::default();
        toggle(&mut m);
        m.release();
        assert_eq!(m.take(), [Action::Unclip, Action::Show]);
        m.focused();
        m.moved();
        m.delta(1, 1);
        assert!(m.take().is_empty() && !m.captured());
        m.release();
        assert!(m.take().is_empty(), "releasing twice emits nothing twice");
    }

    #[test]
    fn focus_lost_while_g_is_held_does_not_break_the_next_toggle() {
        let mut m = MouseCap::default();
        assert!(m.key(VK_G, true, true, true));
        m.release();
        m.take();
        assert_eq!(toggle(&mut m), [Action::ReleaseKeys, Action::Clip, Action::Hide]);
    }

    #[test]
    fn ctrl_alt_s_toggles_the_stats_without_touching_the_mouse() {
        let mut m = MouseCap::default();
        assert!(!m.key(VK_S, true, false, false) && !m.key(VK_S, true, true, false));
        assert!(m.key(VK_S, true, true, true));
        assert!(m.key(VK_S, true, true, true), "the repeat is swallowed");
        assert!(m.key(VK_S, false, false, false));
        assert!(!m.key(VK_S, false, false, false));
        assert_eq!(m.take(), [Action::ReleaseKeys, Action::ToggleStats]);
        assert!(!m.captured());
    }

    #[test]
    fn absolute_mode_never_captures_and_switching_lets_go_or_takes_hold() {
        let mut m = MouseCap::default();
        m.set_absolute(true);
        m.arm();
        m.focused();
        m.toggle();
        assert!(m.take().is_empty() && !m.captured() && m.absolute());
        m.toggle_absolute(); // to relative: captures
        assert_eq!(m.take(), [Action::Clip, Action::Hide]);
        m.toggle();
        assert_eq!(m.take(), [Action::Unclip, Action::Show]);
        m.toggle();
        m.take();
        m.toggle_absolute(); // to absolute: lets go
        assert_eq!(m.take(), [Action::Unclip, Action::Show]);
        assert!(!m.captured() && m.absolute());
        for _ in 0..4 {
            m.toggle_absolute();
        }
        let all = m.take();
        assert_eq!(hidden(&all), 0, "hide and show stay paired: {all:?}");
    }

    #[test]
    fn while_held_off_nothing_starts_a_capture_and_a_running_one_can_still_be_released() {
        let mut m = MouseCap::default();
        m.hold_off(true);
        assert_eq!(toggle(&mut m), [Action::ReleaseKeys], "the toggle is swallowed as always, and captures nothing");
        m.arm();
        m.focused();
        assert!(m.take().is_empty() && !m.captured());
        m.hold_off(false);
        m.focused();
        assert!(m.take().is_empty(), "what was asked meanwhile is forgotten");
        // armed before, focused meanwhile: the capture waits for the next focus
        m.arm();
        m.hold_off(true);
        m.focused();
        assert!(!m.captured());
        m.hold_off(false);
        m.focused();
        assert_eq!(m.take(), [Action::Clip, Action::Hide]);
        // captured before: it stays, and the toggle releases it
        m.hold_off(true);
        assert!(m.captured());
        assert_eq!(toggle(&mut m), [Action::ReleaseKeys, Action::Unclip, Action::Show]);
        assert_eq!(toggle(&mut m), [Action::ReleaseKeys]);
    }

    #[test]
    fn armed_capture_starts_on_the_first_focus_only() {
        let mut m = MouseCap::default();
        m.arm();
        m.focused();
        assert_eq!(m.take(), [Action::Clip, Action::Hide]);
        m.release();
        m.take();
        m.focused();
        assert!(m.take().is_empty() && !m.captured());
        let mut m = MouseCap::default();
        m.arm();
        m.release(); // lost before it ever had focus: no capture later
        m.focused();
        assert!(m.take().is_empty());
    }

    #[test]
    fn deltas_become_relative_packets_only_while_captured() {
        let mut m = MouseCap::default();
        m.delta(5, -3);
        assert!(m.take().is_empty());
        toggle(&mut m);
        m.delta(5, -3);
        // size 8 (BE), type 7 (LE), dx 5 and dy -3 (BE): SPEC input 3, 12 bytes
        assert_eq!(m.take(), [Action::Send(vec![0, 0, 0, 8, 7, 0, 0, 0, 0, 5, 0xFF, 0xFD])]);
        m.delta(0, 0);
        assert!(m.take().is_empty());
    }

    #[test]
    fn a_delta_beyond_i16_is_split_without_losing_any_of_it() {
        let mut m = MouseCap::default();
        toggle(&mut m);
        m.delta(70_000, -40_000);
        let sum = m.take().iter().fold((0i32, 0i32), |(x, y), a| match a {
            Action::Send(p) => (x + i32::from(i16::from_be_bytes([p[8], p[9]])), y + i32::from(i16::from_be_bytes([p[10], p[11]]))),
            other => panic!("{other:?}"),
        });
        assert_eq!(sum, (70_000, -40_000));
    }

    #[test]
    fn clip_follows_moves_only_while_captured() {
        let mut m = MouseCap::default();
        m.moved();
        assert!(m.take().is_empty());
        toggle(&mut m);
        m.moved();
        assert_eq!(m.take(), [Action::Clip]);
    }

    #[test]
    fn hide_and_show_stay_balanced_over_any_sequence() {
        let mut m = MouseCap::default();
        let mut all = Vec::new();
        m.arm();
        for step in 0..60u32 {
            match step % 6 {
                0 => m.focused(),
                1 => {
                    m.key(VK_G, true, true, true);
                }
                2 => {
                    m.key(VK_G, false, false, false);
                }
                3 => m.release(),
                4 => m.moved(),
                _ => m.delta(3, 3),
            }
            all.extend(m.take());
            assert_eq!(hidden(&all), i32::from(m.captured()));
        }
        m.release();
        all.extend(m.take());
        assert_eq!(hidden(&all), 0);
    }
}
