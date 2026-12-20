//! Keyboard and mouse events of the macOS window as input packets (SPEC input 2 to 4). The window glue (`mac::capture`) turns each NSEvent into an `Ev` with plain
//! numbers; nothing here touches AppKit. Same rules as `win::capture`: a held key is the host's to repeat, ups for what the host still holds, Esc is ours.
use crate::input::{self, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT};
use crate::mackeys;
use crate::mousecap::{Action, MouseCap};
use crate::shortcuts;

/// Positions are in view points with the origin at the bottom left (AppKit's), deltas as AppKit gives them (down is positive).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ev {
    /// `flags`: the event's own modifierFlags word, so the chords work when no flagsChanged came first.
    Key { code: u16, down: bool, repeat: bool, flags: u64 },
    /// flagsChanged: `code` is the modifier key that changed, `flags` the whole modifierFlags word.
    Flags { code: u16, flags: u64 },
    Move { x: f64, y: f64, dx: f64, dy: f64 },
    Button { button: u8, down: bool, x: f64, y: f64 },
    /// `precise`: a trackpad, in points; else a wheel, in lines.
    Scroll { dx: f64, dy: f64, precise: bool },
    /// The window became (or stopped being) the key window.
    Focus(bool),
}

pub struct Capture {
    /// The view's size in points, and the picture's size (the stream) that is letterboxed into it.
    pub client: (f64, f64),
    pub picture: (u32, u32),
    /// Esc or Cmd+Q went down (without input on) or the leave chord Ctrl+Option+Shift+Q: the player ends.
    pub close: bool,
    /// Esc ends the player and is not sent (no `--send-input`); with input on it goes to the host like any key.
    pub esc_closes: bool,
    /// The stats overlay is wanted: flipped by Ctrl+Option+Shift+S (its S is never sent), set to the start state by the player.
    pub overlay: bool,
    keys: [bool; 256],
    buttons: u8,
    phys: [bool; 256],
    out: Vec<Vec<u8>>,
    cap: MouseCap,
    cursor: Vec<Action>,
}

const VK_ESCAPE: u8 = 0x1B;

fn merge_move(last: &mut [u8], p: &[u8]) -> bool {
    let rel = |q: &[u8]| q.len() == 12 && q[4] == input::MOUSE_REL as u8;
    if !rel(last) || !rel(p) {
        return false;
    }
    let get = |q: &[u8], i: usize| i32::from(i16::from_be_bytes([q[i], q[i + 1]]));
    let (x, y) = (get(last, 8) + get(p, 8), get(last, 10) + get(p, 10));
    let (Ok(x), Ok(y)) = (i16::try_from(x), i16::try_from(y)) else { return false };
    last[8..10].copy_from_slice(&x.to_be_bytes());
    last[10..12].copy_from_slice(&y.to_be_bytes());
    true
}

/// The host's absolute position for a point of the view, or None in the bars around the letterboxed picture. The reference size is the picture size minus one, as on Windows.
pub fn map_abs(picture: (u32, u32), client: (f64, f64), x: f64, y_up: f64) -> Option<Vec<u8>> {
    let ((pw, ph), (cw, ch)) = (picture, client);
    if pw < 2 || ph < 2 || cw <= 0.0 || ch <= 0.0 {
        return None;
    }
    let s = (cw / f64::from(pw)).min(ch / f64::from(ph));
    let (rw, rh) = (f64::from(pw) * s, f64::from(ph) * s);
    let (ox, oy, y) = ((cw - rw) / 2.0, (ch - rh) / 2.0, ch - y_up);
    if x < ox || x >= ox + rw || y < oy || y >= oy + rh {
        return None;
    }
    let at = |p: f64, len: f64, size: u32| ((p / len * f64::from(size - 1)).round() as i64).clamp(0, i64::from(size) - 1) as i16;
    Some(input::mouse_abs(at(x - ox, rw, pw), at(y - oy, rh, ph), pw.min(32767) as i16 - 1, ph.min(32767) as i16 - 1))
}

impl Capture {
    pub const fn new(client: (f64, f64), picture: (u32, u32)) -> Capture {
        Capture { client, picture, close: false, esc_closes: true, overlay: false, keys: [false; 256], buttons: 0, phys: [false; 256], out: Vec::new(), cap: MouseCap::new(), cursor: Vec::new() }
    }

    pub fn take(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.out)
    }

    /// The cursor actions (hide, show, ...) made since the last call, for the window to carry out.
    pub fn mouse_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.cursor)
    }

    /// `play --capture-mouse`.
    pub fn arm_mouse(&mut self) {
        self.cap.arm();
    }

    /// `MouseCap::hold_off`: while the stream is away nothing starts a capture.
    pub fn hold_mouse_off(&mut self, on: bool) {
        self.cap.hold_off(on);
    }

    pub fn release_mouse(&mut self) {
        self.cap.release();
        self.absorb();
    }

    pub fn event(&mut self, e: Ev) {
        match e {
            Ev::Focus(true) => self.cap.focused(),
            Ev::Focus(false) => {
                self.phys = [false; 256];
                self.release_all();
                self.cap.release();
            }
            Ev::Key { code, down, repeat, flags } => {
                if let (false, Some(vk)) = (repeat, mackeys::vk(code)) {
                    if down && vk == b'Q' && flags & 1 << 20 != 0 && self.esc_closes {
                        self.release_all(); // Cmd+Q without input: leaves like Esc; with input on it is the host's
                        self.close = true;
                        return;
                    }
                    // The flags are the truth when flagsChanged was missed (injected keys, a regained focus): bring the modifiers in line the way flagsChanged would.
                    for (bit, l, r) in [(1 << 17, 0xA0, 0xA1), (1 << 18, 0xA2, 0xA3), (1 << 19, 0xA4, 0xA5), (1 << 20, 0x5B, 0x5C)] {
                        let held = |c: &Self, s: u8| c.phys[s as usize] || c.keys[s as usize];
                        if flags & bit == 0 {
                            for s in [l, r] {
                                if held(self, s) {
                                    self.key(s, false);
                                }
                            }
                        } else if !held(self, l) && !held(self, r) {
                            self.key(l, true);
                        }
                    }
                    self.key(vk, down);
                }
            }
            Ev::Flags { code, flags } => {
                if let (Some(vk), Some(down)) = (mackeys::vk(code), mackeys::modifier_down(code, flags)) {
                    self.key(vk, down);
                }
            }
            Ev::Move { dx, dy, .. } if self.cap.captured() => self.cap.delta(dx.round() as i32, dy.round() as i32),
            Ev::Move { x, y, .. } => {
                if let Some(p) = map_abs(self.picture, self.client, x, y) {
                    if self.out.last().is_some_and(|q| q[4] == input::MOUSE_ABS as u8) {
                        self.out.pop(); // only the newest position matters
                    }
                    self.out.push(p);
                }
            }
            Ev::Button { button, down, x, y } => {
                // A press in the black bars would click at the host's old pointer position; a release is always sent.
                let held = self.buttons & 1 << button != 0;
                if held != down && !(down && !self.cap.captured() && map_abs(self.picture, self.client, x, y).is_none()) {
                    self.buttons ^= 1 << button;
                    self.out.push(input::mouse_button(button, down));
                }
            }
            Ev::Scroll { dx, dy, precise } => {
                let per = if precise { 3.0 } else { 120.0 }; // 120 per notch; a trackpad point is a small fraction of one
                let amount = |d: f64| (d * per).round().clamp(-32768.0, 32767.0) as i16;
                if amount(dy) != 0 {
                    self.out.push(input::scroll(amount(dy)));
                }
                if amount(dx) != 0 {
                    self.out.push(input::hscroll(amount(dx)));
                }
            }
        }
        self.absorb();
    }

    fn absorb(&mut self) {
        for a in self.cap.take() {
            match a {
                Action::ReleaseKeys => self.release_all(),
                Action::Send(p) => {
                    if !self.out.last_mut().is_some_and(|q| merge_move(q, &p)) {
                        self.out.push(p);
                    }
                }
                Action::Show => {
                    self.release_all();
                    self.cursor.push(a);
                }
                Action::ToggleStats => self.overlay = !self.overlay, // Ctrl+Option+S without Shift, as on Windows
                a => self.cursor.push(a),
            }
        }
    }

    /// Key up for every key and button up for every button that is down, so nothing sticks on the host.
    pub fn release_all(&mut self) {
        for vk in 0..=255u8 {
            if self.keys[vk as usize] {
                self.keys[vk as usize] = false;
                self.out.push(input::key(vk, false, 0, self.mods()));
            }
        }
        for b in input::LEFT..=input::FORWARD {
            if self.buttons & 1 << b != 0 {
                self.out.push(input::mouse_button(b, false));
            }
        }
        self.buttons = 0;
    }

    fn mods(&self) -> u8 {
        let k = |a: usize, b: usize, m| if self.keys[a] || self.keys[b] { m } else { 0 };
        k(0xA0, 0xA1, MOD_SHIFT) | k(0xA2, 0xA3, MOD_CTRL) | k(0xA4, 0xA5, MOD_ALT) | k(0x5B, 0x5C, MOD_META)
    }

    fn key(&mut self, vk: u8, down: bool) {
        if matches!(vk, 0xA0..=0xA5) {
            self.phys[vk as usize] = down;
        }
        // The leave chord (either side of each modifier): never sent; everything the host holds is let go first.
        if shortcuts::is_leave(vk, down, self.phys[0xA2] || self.phys[0xA3], self.phys[0xA4] || self.phys[0xA5], self.phys[0xA0] || self.phys[0xA1]) {
            self.release_all();
            self.close = true;
            return;
        }
        // The overlay chord: toggles once per press (key repeats never get here), and neither its S down nor its up is sent.
        if shortcuts::is_stats(vk, down, self.phys[0xA2] || self.phys[0xA3], self.phys[0xA4] || self.phys[0xA5], self.phys[0xA0] || self.phys[0xA1]) {
            self.overlay = !self.overlay;
            return;
        }
        // Ctrl+Alt+G (Control+Option+G here) toggles the mouse capture; the Option key on either side is Alt.
        if self.cap.key(vk, down, self.phys[0xA2] || self.phys[0xA3], self.phys[0xA4] || self.phys[0xA5]) {
            return;
        }
        let kept = down && vk == VK_ESCAPE && self.esc_closes;
        self.close |= kept;
        if kept || self.keys[vk as usize] == down {
            return;
        }
        self.keys[vk as usize] = down;
        self.out.push(input::key(vk, down, 0, self.mods()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap() -> Capture {
        Capture::new((1280.0, 720.0), (1280, 720))
    }

    const SHIFT: u64 = 1 << 17;
    const CTRL: u64 = 1 << 18;
    const OPT: u64 = 1 << 19;
    const CMD: u64 = 1 << 20;

    fn key(c: &mut Capture, code: u16, down: bool) {
        keyf(c, code, down, 0);
    }

    fn keyf(c: &mut Capture, code: u16, down: bool, flags: u64) {
        c.event(Ev::Key { code, down, repeat: false, flags });
    }

    #[test]
    fn a_key_is_sent_once_and_its_up_only_after_its_down() {
        let mut c = cap();
        key(&mut c, 0x00, false);
        key(&mut c, 0x00, true);
        c.event(Ev::Key { code: 0x00, down: true, repeat: true, flags: 0 });
        key(&mut c, 0x00, true);
        key(&mut c, 0x00, false);
        assert_eq!(c.take(), vec![input::key(b'A', true, 0, 0), input::key(b'A', false, 0, 0)]);
    }

    #[test]
    fn modifiers_come_from_flags_changed_and_ride_on_the_next_key() {
        let mut c = cap();
        c.event(Ev::Flags { code: 0x38, flags: 0x2 }); // left shift down
        keyf(&mut c, 0x00, true, SHIFT);
        c.event(Ev::Flags { code: 0x38, flags: 0 });
        assert_eq!(c.take(), vec![input::key(0xA0, true, 0, MOD_SHIFT), input::key(b'A', true, 0, MOD_SHIFT), input::key(0xA0, false, 0, 0)]);
    }

    #[test]
    fn esc_closes_and_is_not_sent() {
        let mut c = cap();
        key(&mut c, 0x35, true);
        key(&mut c, 0x35, false);
        assert!(c.close && c.take().is_empty());
    }

    #[test]
    fn with_input_on_esc_is_sent_and_the_chord_leaves_without_sending_its_q() {
        let mut c = cap();
        c.esc_closes = shortcuts::esc_closes(true);
        key(&mut c, 0x35, true);
        key(&mut c, 0x35, false);
        assert!(!c.close);
        assert_eq!(c.take(), vec![input::key(0x1B, true, 0, 0), input::key(0x1B, false, 0, 0)]);
        // right Control, left Option, right Shift, held keys let go first, then Q (0x0C): closes, nothing for Q
        c.event(Ev::Flags { code: 0x3E, flags: 0x2000 });
        c.event(Ev::Flags { code: 0x3A, flags: 0x2000 | 0x20 });
        c.event(Ev::Flags { code: 0x3C, flags: 0x2000 | 0x20 | 0x4 });
        keyf(&mut c, 0x00, true, CTRL | OPT | SHIFT);
        c.take();
        keyf(&mut c, 0x0C, true, CTRL | OPT | SHIFT);
        assert!(c.close);
        assert_eq!(c.take().len(), 4, "ups for A and the three modifiers, nothing for Q");
        keyf(&mut c, 0x0C, false, CTRL | OPT | SHIFT);
        assert!(c.take().is_empty(), "the up of the chord's Q is not sent either");
    }

    #[test]
    fn the_overlay_chord_toggles_once_per_press_and_is_never_sent() {
        for send in [false, true] {
            let mut c = cap();
            c.esc_closes = shortcuts::esc_closes(send);
            // left Control, left Option, left Shift, then S (0x01)
            c.event(Ev::Flags { code: 0x3B, flags: 0x1 });
            c.event(Ev::Flags { code: 0x3A, flags: 0x1 | 0x20 });
            c.event(Ev::Flags { code: 0x38, flags: 0x1 | 0x20 | 0x2 });
            c.take();
            keyf(&mut c, 0x01, true, CTRL | OPT | SHIFT);
            assert!(c.overlay && !c.close);
            c.event(Ev::Key { code: 0x01, down: true, repeat: true, flags: 0 });
            c.event(Ev::Key { code: 0x01, down: true, repeat: true, flags: 0 });
            assert!(c.overlay, "repeats do not toggle");
            keyf(&mut c, 0x01, false, CTRL | OPT | SHIFT);
            assert!(c.take().is_empty(), "neither the down, the repeats nor the up of S reach the host");
            keyf(&mut c, 0x01, true, CTRL | OPT | SHIFT);
            assert!(!c.overlay, "the next press turns it off");
            keyf(&mut c, 0x01, false, CTRL | OPT | SHIFT);
            assert!(c.take().is_empty());
        }
        // Ctrl+Option+S without Shift toggles too, once per press
        let mut c = cap();
        c.event(Ev::Flags { code: 0x3B, flags: 0x1 });
        c.event(Ev::Flags { code: 0x3A, flags: 0x1 | 0x20 });
        keyf(&mut c, 0x01, true, CTRL | OPT);
        c.event(Ev::Key { code: 0x01, down: true, repeat: true, flags: 0 });
        keyf(&mut c, 0x01, false, CTRL | OPT);
        assert!(c.overlay);
        let mut c = cap();
        key(&mut c, 0x01, true);
        assert!(!c.overlay && c.take() == vec![input::key(b'S', true, 0, 0)], "without the modifiers it is a plain S");
    }

    #[test]
    fn the_chord_works_with_the_other_sides_and_also_with_input_off() {
        let mut c = cap();
        c.event(Ev::Flags { code: 0x3B, flags: 0x1 });
        c.event(Ev::Flags { code: 0x3D, flags: 0x1 | 0x40 });
        c.event(Ev::Flags { code: 0x38, flags: 0x1 | 0x40 | 0x2 });
        keyf(&mut c, 0x0C, true, CTRL | OPT | SHIFT);
        assert!(c.close);
        let mut c = cap();
        key(&mut c, 0x0C, true);
        assert!(!c.close && c.take() == vec![input::key(b'Q', true, 0, 0)], "without the modifiers it is a plain Q");
    }

    #[test]
    fn the_chords_work_from_the_key_events_own_flags_without_flags_changed() {
        let all = CTRL | OPT | SHIFT;
        let mut c = cap();
        keyf(&mut c, 0x0C, true, all);
        assert!(c.close && c.take().len() == 6, "the leave chord must work from the Key event's modifier flags alone; three modifier downs and their ups, no Q");
        let mut c = cap();
        keyf(&mut c, 0x01, true, all);
        keyf(&mut c, 0x01, false, all);
        keyf(&mut c, 0x01, true, all);
        keyf(&mut c, 0x01, false, all);
        assert!(!c.overlay && !c.close && c.take().len() == 3, "the overlay chord toggles once per press from the flags alone; only the three modifier downs, no S");
        keyf(&mut c, 0x01, true, all);
        assert!(c.overlay);
    }

    #[test]
    fn with_input_on_a_ctrl_option_chord_from_key_flags_alone_is_never_sent() {
        for shift in [false, true] {
            let flags = if shift { CTRL | OPT | SHIFT } else { CTRL | OPT };
            let mut want = Vec::new();
            if shift {
                want.push(input::key(0xA0, true, 0, MOD_SHIFT));
            }
            want.push(input::key(0xA2, true, 0, if shift { MOD_SHIFT | MOD_CTRL } else { MOD_CTRL }));
            want.push(input::key(0xA4, true, 0, if shift { MOD_SHIFT | MOD_CTRL | MOD_ALT } else { MOD_CTRL | MOD_ALT }));
            if !shift {
                // Ctrl+Option+S lets go of what the host holds, as the mouse chords do
                want.push(input::key(0xA2, false, 0, MOD_ALT));
                want.push(input::key(0xA4, false, 0, 0));
            }
            let mut c = cap();
            c.esc_closes = shortcuts::esc_closes(true);
            keyf(&mut c, 0x01, true, flags);
            assert!(c.overlay && !c.close && c.take() == want, "a Ctrl+Option chord is ours: never sent to the host (only the modifier downs, as with a real keyboard)");
            keyf(&mut c, 0x01, false, flags);
            assert!(c.overlay && !c.close && c.take().is_empty(), "a Ctrl+Option chord is ours: never sent to the host");
        }
        let mut c = cap();
        c.esc_closes = shortcuts::esc_closes(true);
        c.event(Ev::Focus(true));
        keyf(&mut c, 0x05, true, CTRL | OPT);
        assert!(!c.mouse_actions().is_empty() && c.take() == vec![input::key(0xA2, true, 0, MOD_CTRL), input::key(0xA4, true, 0, MOD_CTRL | MOD_ALT), input::key(0xA2, false, 0, MOD_ALT), input::key(0xA4, false, 0, 0)], "a Ctrl+Option chord is ours: never sent to the host (only the modifier downs and the ups of the capture's release)");
        keyf(&mut c, 0x05, false, CTRL | OPT);
        assert!(c.take().is_empty(), "a Ctrl+Option chord is ours: never sent to the host");
    }

    #[test]
    fn a_key_event_with_clear_flags_clears_stale_modifier_state() {
        let mut c = cap();
        c.event(Ev::Flags { code: 0x3B, flags: 0x1 });
        c.event(Ev::Flags { code: 0x3A, flags: 0x1 | 0x20 });
        c.event(Ev::Flags { code: 0x38, flags: 0x1 | 0x20 | 0x2 });
        c.take();
        keyf(&mut c, 0x0C, true, 0);
        assert!(!c.close, "stale modifier state must be cleared by a Key event whose flags are clear");
        assert_eq!(c.take(), vec![input::key(0xA0, false, 0, MOD_CTRL | MOD_ALT), input::key(0xA2, false, 0, MOD_ALT), input::key(0xA4, false, 0, 0), input::key(b'Q', true, 0, 0)]);
    }

    #[test]
    fn cmd_q_leaves_with_input_off_and_is_the_hosts_with_input_on() {
        let mut c = cap();
        keyf(&mut c, 0x0C, true, CMD);
        assert!(c.close && c.take().is_empty());
        let mut c = cap();
        c.esc_closes = shortcuts::esc_closes(true);
        keyf(&mut c, 0x0C, true, CMD);
        assert!(!c.close);
        assert_eq!(c.take(), vec![input::key(0x5B, true, 0, MOD_META), input::key(b'Q', true, 0, MOD_META)]);
    }

    #[test]
    fn an_injected_ctrl_c_with_its_modifier_only_in_the_flags_reaches_the_host_with_ctrl() {
        let mut c = cap();
        c.esc_closes = shortcuts::esc_closes(true);
        keyf(&mut c, 0x08, true, CTRL);
        assert_eq!(c.take(), vec![input::key(0xA2, true, 0, MOD_CTRL), input::key(b'C', true, 0, MOD_CTRL)]);
    }

    #[test]
    fn losing_the_front_lets_go_of_everything() {
        let mut c = cap();
        key(&mut c, 0x00, true);
        c.event(Ev::Button { button: input::LEFT, down: true, x: 10.0, y: 10.0 });
        c.take();
        c.event(Ev::Focus(false));
        assert_eq!(c.take(), vec![input::key(b'A', false, 0, 0), input::mouse_button(input::LEFT, false)]);
    }

    #[test]
    fn the_picture_is_letterboxed_in_the_view() {
        // a 1280x720 picture in a 1920x1200 view: 1920x1080, bars of 60 above and below
        let c = (1920.0, 1200.0);
        let p = |x, y_up| map_abs((1280, 720), c, x, y_up);
        assert_eq!(p(0.0, 1139.9), Some(input::mouse_abs(0, 0, 1279, 719)));
        assert_eq!(p(1919.9, 60.1), Some(input::mouse_abs(1279, 719, 1279, 719)));
        assert_eq!(p(960.0, 600.0), Some(input::mouse_abs(640, 360, 1279, 719)));
        assert_eq!(p(100.0, 1190.0), None, "the top bar");
        assert_eq!(p(100.0, 30.0), None, "the bottom bar");
        assert_eq!(map_abs((1280, 720), (0.0, 0.0), 0.0, 0.0), None);
    }

    #[test]
    fn a_click_in_the_bars_is_ignored_but_its_release_is_not_needed() {
        let mut c = Capture::new((1920.0, 1200.0), (1280, 720));
        c.event(Ev::Button { button: input::LEFT, down: true, x: 100.0, y: 1190.0 });
        c.event(Ev::Button { button: input::LEFT, down: false, x: 100.0, y: 1190.0 });
        assert!(c.take().is_empty());
    }

    #[test]
    fn moves_keep_only_the_newest_position() {
        let mut c = cap();
        for x in [10.0, 20.0, 30.0] {
            c.event(Ev::Move { x, y: 100.0, dx: 1.0, dy: 0.0 });
        }
        assert_eq!(c.take().len(), 1);
    }

    #[test]
    fn control_option_g_captures_and_moves_become_relative() {
        let mut c = cap();
        c.event(Ev::Flags { code: 0x3B, flags: 0x1 });
        c.event(Ev::Flags { code: 0x3A, flags: 0x1 | 0x20 });
        c.event(Ev::Focus(true));
        keyf(&mut c, 0x05, true, CTRL | OPT);
        assert!(!c.mouse_actions().is_empty(), "the cursor is hidden");
        c.take();
        c.event(Ev::Move { x: 5.0, y: 5.0, dx: 3.0, dy: -2.0 });
        c.event(Ev::Move { x: 5.0, y: 5.0, dx: 1.0, dy: 1.0 });
        assert_eq!(c.take(), vec![input::mouse_move(4, -1)]);
    }

    #[test]
    fn wheels_and_trackpads() {
        let mut c = cap();
        c.event(Ev::Scroll { dx: 0.0, dy: 1.0, precise: false });
        c.event(Ev::Scroll { dx: -1.0, dy: 0.0, precise: true });
        c.event(Ev::Scroll { dx: 0.0, dy: 0.0, precise: true });
        assert_eq!(c.take(), vec![input::scroll(120), input::hscroll(-3)]);
    }
}
