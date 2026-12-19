//! Window messages to input packets (SPEC input 2 to 4), by the slice 8 encoders. No window needed: the window
//! procedure feeds `message`, tests feed it plain numbers. Nothing here sends; `take` hands the packets to a sink.
use super::present::letterbox;
use crate::input::{self, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT};
use crate::mousecap::{Action, MouseCap};
use crate::shortcuts::{Shortcut, Shortcuts, Verdict};
use crate::text::{self, Utf16};
use crate::touch::{Pointer, Touch};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct Capture {
    /// The client area in pixels, and the picture's size (the stream) that is letterboxed into it.
    pub client: (u32, u32),
    pub picture: (u32, u32),
    /// Keys whose down was forwarded (by the virtual-key code we sent), and mouse buttons (bit n = button n).
    keys: [bool; 256],
    buttons: u8,
    /// Modifiers physically down (for the toggle only; `keys` is what the host was sent and is emptied by the toggle).
    phys: [bool; 256],
    out: Vec<Vec<u8>>,
    /// Mouse capture (Ctrl+Alt+G): the state machine, and the cursor actions the window must carry out (`mouse_actions`).
    cap: MouseCap,
    cursor: Vec<Action>,
    /// Text (see `message`): the last key down was VK_PACKET, so the WM_CHAR that follows is Unicode text and not a key's letter.
    packet: bool,
    chars: Utf16,
    /// Ctrl+Alt+Shift+letter, handled here and never forwarded (`shortcuts`).
    sc: Shortcuts,
    /// `--reverse-scroll` (vertical wheel only) and `--swap-mouse-buttons`; the mouse mode (`--mouse absolute`) lives in `cap`.
    reverse_scroll: bool,
    swap_buttons: bool,
    /// Scan code (0xE000 | scan when extended) to the left/right-specific virtual key, 0 if none. Windows by default; tests put in their own (the real one depends on the layout).
    pub scan_vk: fn(u32) -> u8,
    /// Whether Windows itself says this virtual key is down now; a shortcut runs only when it agrees with our own modifier bits. Tests put in their own.
    pub key_down: fn(u8) -> bool,
    /// Touch and pen (`touch.rs`); `touch.on` is the host's announcement.
    pub touch: Touch,
    /// Esc closes the player and is not sent (no `--send-input`). With input on it goes to the host like any key; Ctrl+Alt+Shift+Q is the way out.
    pub esc_closes: bool,
}

/// Adds the relative move `p` to `last` when both are relative moves and the sums fit in i16.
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

fn hi(w: usize) -> i16 {
    (w >> 16) as u16 as i16
}

/// A key up that arrives as VK_PROCESSKEY has lost its key: the scan code still says which one.
fn scan_to_vk(code: u32) -> u8 {
    // SAFETY: a plain lookup, no pointers.
    unsafe { MapVirtualKeyW(code, MAPVK_VSC_TO_VK_EX) as u8 }
}

fn os_key_down(vk: u8) -> bool {
    // SAFETY: a plain lookup, no pointers.
    unsafe { GetKeyState(i32::from(vk)) < 0 }
}

impl Capture {
    pub const fn new(client: (u32, u32), picture: (u32, u32)) -> Capture {
        Capture { client, picture, keys: [false; 256], buttons: 0, phys: [false; 256], out: Vec::new(), cap: MouseCap::new(), cursor: Vec::new(), packet: false, chars: Utf16::new(), sc: Shortcuts::new(), reverse_scroll: false, swap_buttons: false, scan_vk: scan_to_vk, key_down: os_key_down, touch: Touch::new(), esc_closes: true }
    }

    /// The packets made since the last call.
    pub fn take(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.out)
    }

    /// The cursor actions (clip, hide, ...) made since the last call, for the window to carry out.
    pub fn mouse_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.cursor)
    }

    /// `play --capture-mouse`: capture when the window first gets focus (it never takes focus for it).
    pub fn arm_mouse(&mut self) {
        self.cap.arm();
    }

    /// The mouse options of `play` (`slot::Config`); the defaults are what `new` has.
    pub fn configure(&mut self, reverse_scroll: bool, swap_buttons: bool, absolute: bool) {
        (self.reverse_scroll, self.swap_buttons) = (reverse_scroll, swap_buttons);
        self.cap.set_absolute(absolute);
        self.absorb();
    }

    /// `MouseCap::hold_off`: while the stream is away nothing starts a capture.
    pub fn hold_mouse_off(&mut self, on: bool) {
        self.cap.hold_off(on);
    }

    /// Releases a capture (the window is closing or dropped).
    pub fn release_mouse(&mut self) {
        self.cap.release();
        self.absorb();
    }

    /// One touch or pen event (`win::pointer`), mapped over the picture inside the window like the mouse is.
    pub fn pointer(&mut self, p: &Pointer) {
        let ok = self.picture.0 >= 2 && self.picture.1 >= 2 && self.client.0 > 0 && self.client.1 > 0;
        let r = if ok { letterbox(self.picture, self.client) } else { windows::Win32::Foundation::RECT::default() };
        self.touch.pointer(p, (r.left, r.top, r.right, r.bottom), &mut self.out);
    }

    /// A raw relative mouse delta (WM_INPUT).
    pub fn mouse_delta(&mut self, dx: i32, dy: i32) {
        self.cap.delta(dx, dy);
        self.absorb();
    }

    fn absorb(&mut self) {
        for a in self.cap.take() {
            match a {
                Action::ReleaseKeys => self.release_all(),
                // Relative moves are summed into the one before (order against buttons is kept): 8 kHz mice would be 8000 reliable packets/s.
                Action::Send(p) => {
                    if !self.out.last_mut().is_some_and(|q| merge_move(q, &p)) {
                        self.out.push(p);
                    }
                }
                // Every end of a capture lets go of the keys the stream still holds (Win and Alt+Tab were forwarded by the hook, whose ups may never come).
                Action::Show => {
                    self.release_all();
                    self.cursor.push(a);
                }
                a => self.cursor.push(a),
            }
        }
    }

    /// Text the IME composed (WM_IME_COMPOSITION, GCS_RESULTSTR): one UTF-8 text packet per character.
    pub fn ime_result(&mut self, units: &[u16]) {
        self.text(&text::decode(units));
    }

    /// One packet per character; NUL and the other control characters are not text (Tab, Enter as text and a line feed stay).
    fn text(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r')).collect();
        self.out.extend(input::text(&s));
    }

    /// One window message; messages that are not input, or that the client keeps for itself, make nothing.
    ///
    /// Text reaches the host by exactly two ways, so a character is never sent twice: the IME result (`ime_result`, fed by the
    /// window from WM_IME_COMPOSITION) and Unicode injected as VK_PACKET (touch keyboard, emoji panel), whose WM_CHAR follows
    /// its key down. Every other WM_CHAR (a letter, a dead-key or Alt+numpad result) comes from keys that went to the host as
    /// keys, and the host makes the character itself: sending it as text too would type it twice. The keys an IME consumes
    /// arrive as VK_PROCESSKEY (0xE5) and are not forwarded either (`key`).
    pub fn message(&mut self, msg: u32, w: usize, l: isize) {
        self.message_inner(msg, w, l);
        self.absorb();
    }

    fn message_inner(&mut self, msg: u32, w: usize, l: isize) {
        match msg {
            WM_SETFOCUS => self.cap.focused(),
            // Lost focus or activation, minimised, closing: the capture ends and only the toggle starts it again.
            WM_ACTIVATE if w & 0xFFFF == 0 => self.cap.release(),
            WM_ACTIVATEAPP if w == 0 => self.cap.release(),
            WM_SIZE if w == SIZE_MINIMIZED as usize => self.cap.release(),
            WM_CLOSE | WM_DESTROY => self.cap.release(),
            WM_SIZE | WM_MOVE => self.cap.moved(),
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                // Any other key down ends the VK_PACKET run, and a half surrogate waiting from it.
                self.packet = msg == WM_KEYDOWN && w == usize::from(VK_PACKET.0);
                if !self.packet {
                    self.chars = Utf16::new();
                }
                self.key(w, l, true, msg == WM_SYSKEYDOWN)
            }
            WM_CHAR if self.packet => {
                self.packet = false;
                if let Some(c) = self.chars.push(w as u16) {
                    self.text(c.encode_utf8(&mut [0; 4]));
                }
            }
            WM_KEYUP | WM_SYSKEYUP => self.key(w, l, false, msg == WM_SYSKEYUP),
            WM_MOUSEMOVE if self.cap.captured() => {} // relative deltas come from raw input instead
            WM_MOUSEMOVE => {
                if let Some(p) = self.map(l, self.cap.absolute()) {
                    // Only the newest position matters (the host would drop the older ones too).
                    if self.out.last().is_some_and(|q| q[4] == input::MOUSE_ABS as u8) {
                        self.out.pop();
                    }
                    self.out.push(p);
                }
            }
            WM_LBUTTONDOWN => self.button(input::LEFT, true, l),
            WM_LBUTTONUP => self.button(input::LEFT, false, l),
            WM_MBUTTONDOWN => self.button(input::MIDDLE, true, l),
            WM_MBUTTONUP => self.button(input::MIDDLE, false, l),
            WM_RBUTTONDOWN => self.button(input::RIGHT, true, l),
            WM_RBUTTONUP => self.button(input::RIGHT, false, l),
            WM_XBUTTONDOWN | WM_XBUTTONUP => match hi(w) {
                1 => self.button(input::BACK, msg == WM_XBUTTONDOWN, l),
                2 => self.button(input::FORWARD, msg == WM_XBUTTONDOWN, l),
                _ => {}
            },
            // 120 per notch, positive = away from the user / right, as the packets want. The position is in screen
            // coordinates and is not checked: a wheel over the black bars scrolls at the host's pointer.
            WM_MOUSEWHEEL => self.out.push(input::scroll(input::wheel(self.reverse_scroll, hi(w)))),
            WM_MOUSEHWHEEL => self.out.push(input::hscroll(hi(w))),
            WM_KILLFOCUS => {
                (self.packet, self.chars) = (false, Utf16::new());
                self.phys = [false; 256];
                self.sc.reset();
                self.release_all();
                self.cap.release();
            }
            _ => {}
        }
    }

    pub fn buttons_down(&self) -> bool {
        self.buttons != 0
    }

    /// Key up for every key and button up for every button that is down (and a cancel for every finger and pen), so nothing sticks on the host.
    pub fn release_all(&mut self) {
        self.touch.cancel_all(&mut self.out);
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

    /// The modifiers held, from the key events themselves.
    fn mods(&self) -> u8 {
        let k = |a: usize, b: usize, m| if self.keys[a] || self.keys[b] { m } else { 0 };
        k(0xA0, 0xA1, MOD_SHIFT) | k(0xA2, 0xA3, MOD_CTRL) | k(0xA4, 0xA5, MOD_ALT) | k(0x5B, 0x5C, MOD_META)
    }

    fn key(&mut self, w: usize, l: isize, down: bool, system: bool) {
        let (ext, scan) = (l & 1 << 24 != 0, l >> 16 & 0xFF);
        // Windows reports one VK_SHIFT/CONTROL/MENU; the scan code and the extended bit say which side.
        // An up during an IME composition is VK_PROCESSKEY too: find its key, or a key whose down went out would stick.
        let w = if w == 0xE5 && !down { usize::from((self.scan_vk)(scan as u32 | if ext { 0xE000 } else { 0 })) } else { w };
        let vk = match w {
            0 | 0xE5 | 0xE7 | 256.. => return, // none, VK_PROCESSKEY (the IME has the key), VK_PACKET (text, see `message`)
            0x10 => if scan == 0x36 { 0xA1 } else { 0xA0 },
            0x11 => if ext { 0xA3 } else { 0xA2 },
            0x12 => if ext { 0xA5 } else { 0xA4 },
            v => v as u8,
        };
        if matches!(vk, 0xA0..=0xA5) {
            self.phys[vk as usize] = down;
        }
        let held = |a: usize, b: usize| self.phys[a] || self.phys[b];
        // Left Alt only, as for the capture toggle below.
        match self.sc.key(vk, down, held(0xA2, 0xA3), self.phys[0xA4], held(0xA0, 0xA1)) {
            Verdict::Forward => {}
            Verdict::Swallow => return,
            Verdict::Run(_) if !(self.key_down)(0xA4) || !(self.key_down)(0x11) || !(self.key_down)(0x10) => {
                // A modifier bit of ours is stale (its up never came): forget it, run nothing, send nothing.
                for v in 0xA0..=0xA5 {
                    self.phys[v] = false;
                }
                return;
            }
            Verdict::Run(s) => {
                self.release_all();
                self.run(s);
                return;
            }
        }
        // Left Alt only: AltGr is a fake left Ctrl plus right Alt and must not toggle.
        if self.cap.key(vk, down, self.phys[0xA2] || self.phys[0xA3], self.phys[0xA4]) {
            return;
        }
        // Ours: Esc closes the player, Alt+Enter is fullscreen, Alt+F4 closes the window. Only their downs are kept; an
        // up is dropped below unless its down was forwarded, so an Enter forwarded before Alt still gets its up.
        let kept = down && if system { vk == VK_RETURN.0 as u8 || vk == VK_F4.0 as u8 } else { vk == VK_ESCAPE.0 as u8 && self.esc_closes };
        // A held key is the host's to repeat (SPEC input 4): no down for a key already down, no up for one not down.
        if kept || self.keys[vk as usize] == down {
            return;
        }
        self.keys[vk as usize] = down;
        self.out.push(input::key(vk, down, 0, self.mods()));
    }

    fn run(&mut self, s: Shortcut) {
        match s {
            Shortcut::Quit => {
                // As the close button: the cursor and the hook are given back first.
                self.cap.release();
                self.absorb();
                self.cursor.push(Action::Quit);
            }
            Shortcut::Stats => self.cursor.push(Action::ToggleStats),
            Shortcut::Fullscreen => self.cursor.push(Action::Fullscreen),
            Shortcut::Minimise => self.cursor.push(Action::Minimise),
            Shortcut::Capture => self.cap.toggle(),
            Shortcut::MouseMode => self.cap.toggle_absolute(),
        }
    }

    fn button(&mut self, b: u8, down: bool, l: isize) {
        let b = input::swap_buttons(self.swap_buttons, b);
        // A press in the black bars would click at the host's old pointer position; a release is always sent.
        let held = self.buttons & 1 << b != 0;
        if held == down || down && !self.cap.captured() && self.map(l, false).is_none() {
            return;
        }
        self.buttons ^= 1 << b;
        self.out.push(input::mouse_button(b, down));
    }

    /// An absolute-position packet for client coordinates in `l`, or None in the bars around the picture (moves
    /// there are ignored; with `clamp` (`--mouse absolute`) they go to the picture's edge, as a touch does). The reference size is the picture size minus one, the combination SPEC calls proven.
    fn map(&self, l: isize, clamp: bool) -> Option<Vec<u8>> {
        let (x, y) = (i32::from(l as u16 as i16), i32::from((l >> 16) as u16 as i16));
        let (pw, ph) = self.picture;
        if pw < 2 || ph < 2 || self.client.0 == 0 || self.client.1 == 0 {
            return None;
        }
        let r = letterbox(self.picture, self.client);
        if !clamp && (x < r.left || x >= r.right || y < r.top || y >= r.bottom) {
            return None;
        }
        let (x, y) = (x.clamp(r.left, (r.right - 1).max(r.left)), y.clamp(r.top, (r.bottom - 1).max(r.top)));
        // 0..rw-1 onto 0..pw-1, rounded
        let scale = |p: i32, len: i32, size: u32| if len > 1 { ((i64::from(p) * i64::from(size - 1) + i64::from(len - 1) / 2) / i64::from(len - 1)) as i16 } else { 0 };
        let (rw, rh) = (pw.min(32767) as i16 - 1, ph.min(32767) as i16 - 1);
        Some(input::mouse_abs(scale(x - r.left, r.right - r.left, pw), scale(y - r.top, r.bottom - r.top, ph), rw, rh))
    }
}
