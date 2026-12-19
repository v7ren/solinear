//! In-stream keyboard shortcuts, Ctrl+Alt+Shift plus a letter: the decision only, no Win32 in it. They are the client's own and never reach
//! the host (neither the down, the repeats nor the up of the letter); `win::capture` carries them out. Ctrl+Alt+G and Ctrl+Alt+S (no Shift) stay in `mousecap`.

pub const VK_D: u8 = 0x44;
pub const VK_M: u8 = 0x4D;
pub const VK_Q: u8 = 0x51;
pub const VK_S: u8 = 0x53;
pub const VK_X: u8 = 0x58;
pub const VK_Z: u8 = 0x5A;

/// The line printed at the start when input goes to the host (Windows: the left Alt only, AltGr is not Alt; the Mac keys are named the Mac way). Keys are by physical position, not by letter.
pub const LEAVE_HINT: &str = "leave the stream: Ctrl+left Alt+Shift+Q";
pub const LEAVE_HINT_MAC: &str = "leave the stream: Ctrl+Option+Shift+Q";

/// The leave chord with the modifiers physically down, either side each: its Q is never sent. (macOS uses this; Windows runs the same chord as `Shortcut::Quit`.)
pub fn is_leave(vk: u8, down: bool, ctrl: bool, alt: bool, shift: bool) -> bool {
    down && vk == VK_Q && ctrl && alt && shift
}

/// The stats overlay chord, same modifiers as the leave chord (macOS; Windows runs it as `Shortcut::Stats`): its S is never sent.
pub fn is_stats(vk: u8, down: bool, ctrl: bool, alt: bool, shift: bool) -> bool {
    down && vk == VK_S && ctrl && alt && shift
}

/// Esc ends the stream only when no input goes to the host (no `--send-input`); with input on it is an ordinary key.
pub const fn esc_closes(send_input: bool) -> bool {
    !send_input
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    /// Q: leave the stream, as closing the window.
    Quit,
    /// S: the stats overlay on or off.
    Stats,
    /// X: borderless fullscreen on or off.
    Fullscreen,
    /// Z: mouse capture on or off.
    Capture,
    /// M: relative or absolute mouse.
    MouseMode,
    /// D: minimise the window.
    Minimise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Not ours: the key goes the ordinary way.
    Forward,
    /// Ours and already done (a repeat, or the up of a shortcut): drop it.
    Swallow,
    Run(Shortcut),
}

fn of(vk: u8) -> Option<Shortcut> {
    Some(match vk {
        VK_Q => Shortcut::Quit,
        VK_S => Shortcut::Stats,
        VK_X => Shortcut::Fullscreen,
        VK_Z => Shortcut::Capture,
        VK_M => Shortcut::MouseMode,
        VK_D => Shortcut::Minimise,
        _ => return None,
    })
}

/// Remembers the letters whose shortcut ran and have not come up yet, so their repeats and ups are swallowed too.
pub struct Shortcuts {
    held: [bool; 256],
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self::new()
    }
}

impl Shortcuts {
    pub const fn new() -> Shortcuts {
        Shortcuts { held: [false; 256] }
    }

    /// `ctrl`, `alt` and `shift` are the modifiers physically down; all three and no less make a shortcut.
    pub fn key(&mut self, vk: u8, down: bool, ctrl: bool, alt: bool, shift: bool) -> Verdict {
        if !down {
            return if std::mem::take(&mut self.held[vk as usize]) { Verdict::Swallow } else { Verdict::Forward };
        }
        if self.held[vk as usize] {
            return Verdict::Swallow;
        }
        match of(vk) {
            Some(s) if ctrl && alt && shift => {
                self.held[vk as usize] = true;
                Verdict::Run(s)
            }
            _ => Verdict::Forward,
        }
    }

    /// Focus lost: the up may never arrive.
    pub fn reset(&mut self) {
        self.held = [false; 256];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_letter_with_all_three_modifiers_runs_its_shortcut() {
        let mut s = Shortcuts::new();
        for (vk, want) in [(VK_Q, Shortcut::Quit), (VK_S, Shortcut::Stats), (VK_X, Shortcut::Fullscreen), (VK_Z, Shortcut::Capture), (VK_M, Shortcut::MouseMode), (VK_D, Shortcut::Minimise)] {
            assert_eq!(s.key(vk, true, true, true, true), Verdict::Run(want));
            assert_eq!(s.key(vk, false, false, false, false), Verdict::Swallow);
        }
    }

    #[test]
    fn the_leave_chord_needs_all_three_and_only_its_down_counts() {
        assert!(is_leave(VK_Q, true, true, true, true));
        assert!(!is_leave(VK_Q, false, true, true, true) && !is_leave(0x41, true, true, true, true));
        for (c, a, sh) in [(false, true, true), (true, false, true), (true, true, false)] {
            assert!(!is_leave(VK_Q, true, c, a, sh));
        }
        assert!(esc_closes(false) && !esc_closes(true));
    }

    #[test]
    fn the_stats_chord_needs_all_three_and_only_its_down_counts() {
        assert!(is_stats(VK_S, true, true, true, true));
        assert!(!is_stats(VK_S, false, true, true, true) && !is_stats(VK_Q, true, true, true, true));
        for (c, a, sh) in [(false, true, true), (true, false, true), (true, true, false)] {
            assert!(!is_stats(VK_S, true, c, a, sh));
        }
    }

    #[test]
    fn a_wrong_modifier_set_is_no_shortcut_and_its_up_goes_on() {
        let mut s = Shortcuts::new();
        for (c, a, sh) in [(false, false, false), (true, false, false), (false, true, false), (false, false, true), (true, true, false), (true, false, true), (false, true, true)] {
            assert_eq!(s.key(VK_Q, true, c, a, sh), Verdict::Forward);
            assert_eq!(s.key(VK_Q, false, c, a, sh), Verdict::Forward);
        }
        assert_eq!(s.key(0x41, true, true, true, true), Verdict::Forward, "another letter with all three");
    }

    #[test]
    fn a_repeat_fires_once_and_the_up_is_swallowed_once() {
        let mut s = Shortcuts::new();
        assert_eq!(s.key(VK_S, true, true, true, true), Verdict::Run(Shortcut::Stats));
        assert_eq!(s.key(VK_S, true, true, true, true), Verdict::Swallow);
        assert_eq!(s.key(VK_S, true, false, false, false), Verdict::Swallow, "also when the modifiers went first");
        assert_eq!(s.key(VK_S, false, false, false, false), Verdict::Swallow);
        assert_eq!(s.key(VK_S, false, false, false, false), Verdict::Forward, "an up without a swallowed down");
        assert_eq!(s.key(VK_S, true, true, true, true), Verdict::Run(Shortcut::Stats), "pressed again it fires again");
    }

    #[test]
    fn losing_focus_forgets_a_letter_held() {
        let mut s = Shortcuts::new();
        s.key(VK_Z, true, true, true, true);
        s.reset();
        assert_eq!(s.key(VK_Z, false, false, false, false), Verdict::Forward);
    }
}
