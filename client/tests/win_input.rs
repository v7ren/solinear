#![cfg(windows)]
//! Window messages to input packets. The packets are compared with what the slice 8 encoders (golden-tested in
//! input_encode.rs) build, so a mapping mistake shows. Nothing is sent anywhere and no input is synthesised: the
//! window test posts messages to its own window only.
use solclient::input::*;
use solclient::win::capture::Capture;
use windows::Win32::UI::WindowsAndMessaging::*;

/// A 1280x720 picture in an 800x600 client area: bars above and below, the picture at y 75..525.
fn cap() -> Capture {
    let mut c = Capture::new((800, 600), (1280, 720));
    c.key_down = |_| true; // the real keyboard state is not asked in a test
    c
}

fn at(x: i32, y: i32) -> isize {
    (y << 16 | x & 0xFFFF) as isize
}

/// The packets `c` made for these messages (message, wparam, lparam).
fn run(c: &mut Capture, msgs: &[(u32, usize, isize)]) -> Vec<Vec<u8>> {
    for &(m, w, l) in msgs {
        c.message(m, w, l);
    }
    c.take()
}

const A: usize = 0x41;
const SHIFT: usize = 0x10;
const CTRL: usize = 0x11;
const EXT: isize = 1 << 24;

#[test]
fn keys_with_and_without_modifiers() {
    let mut c = cap();
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, A, 0), (WM_KEYUP, A, 0)]), [key(0x41, true, 0, 0), key(0x41, false, 0, 0)]);
    // left shift (scan 0x2A), then A: the modifier key reports itself held; A carries shift; releases clear it
    let got = run(&mut c, &[(WM_KEYDOWN, SHIFT, 0x2A << 16), (WM_KEYDOWN, A, 0), (WM_KEYUP, A, 0), (WM_KEYUP, SHIFT, 0x2A << 16)]);
    assert_eq!(got, [key(0xA0, true, 0, MOD_SHIFT), key(0x41, true, 0, MOD_SHIFT), key(0x41, false, 0, MOD_SHIFT), key(0xA0, false, 0, 0)]);
    // right shift has scan 0x36 and no extended bit; right ctrl is the extended one; Alt arrives as a system key
    let got = run(&mut c, &[(WM_KEYDOWN, SHIFT, 0x36 << 16), (WM_KEYDOWN, CTRL, EXT), (WM_SYSKEYDOWN, 0x12, 0), (WM_KEYDOWN, A, 0)]);
    assert_eq!(got, [key(0xA1, true, 0, 1), key(0xA3, true, 0, 1 | 2), key(0xA4, true, 0, 1 | 2 | 4), key(0x41, true, 0, 1 | 2 | 4)]);
}

#[test]
fn extended_keys_keep_their_code_and_repeats_are_the_hosts() {
    let mut c = cap();
    // the arrow keys and Delete are the same VK with or without the bit; right alt is told apart by it
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, 0x25, EXT), (WM_KEYDOWN, 0x25, EXT | 1 << 30), (WM_KEYUP, 0x25, EXT), (WM_SYSKEYDOWN, 0x12, EXT), (WM_SYSKEYUP, 0x12, EXT)]), [key(0x25, true, 0, 0), key(0x25, false, 0, 0), key(0xA5, true, 0, MOD_ALT), key(0xA5, false, 0, 0)]);
    // an up for a key that is not down makes nothing
    assert!(run(&mut c, &[(WM_KEYUP, A, 0)]).is_empty());
}

#[test]
fn the_client_keeps_alt_enter_alt_f4_and_escape() {
    let mut c = cap();
    // Alt down goes out, Alt+Enter and its releases do not (Enter was never forwarded), Alt up goes out
    let got = run(&mut c, &[(WM_SYSKEYDOWN, 0x12, 0), (WM_SYSKEYDOWN, 0x0D, 1 << 29), (WM_SYSKEYUP, 0x0D, 1 << 29), (WM_SYSKEYDOWN, 0x73, 0), (WM_KEYUP, 0x12, 0)]);
    assert_eq!(got, [key(0xA4, true, 0, MOD_ALT), key(0xA4, false, 0, 0)]);
    assert!(run(&mut c, &[(WM_KEYDOWN, 0x1B, 0), (WM_KEYUP, 0x1B, 0)]).is_empty());
    // plain Enter is forwarded
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, 0x0D, 0)]), [key(0x0D, true, 0, 0)]);
    // Enter down first, then Alt, then Enter up arrives as a system key: the up must still go out
    let mut c = cap();
    let got = run(&mut c, &[(WM_KEYDOWN, 0x0D, 0), (WM_SYSKEYDOWN, 0x12, 0), (WM_SYSKEYUP, 0x0D, 1 << 29), (WM_KEYUP, 0x12, 0)]);
    assert_eq!(got, [key(0x0D, true, 0, 0), key(0xA4, true, 0, MOD_ALT), key(0x0D, false, 0, MOD_ALT), key(0xA4, false, 0, 0)]);
    // F4 forwarded before Alt: its up (a system key up) goes out; Esc under Alt is not ours (it is not what closes the player)
    let mut c = cap();
    let got = run(&mut c, &[(WM_KEYDOWN, 0x73, 0), (WM_SYSKEYDOWN, 0x12, 0), (WM_SYSKEYUP, 0x73, 1 << 29), (WM_SYSKEYDOWN, 0x1B, 0), (WM_SYSKEYUP, 0x1B, 0)]);
    assert_eq!(got, [key(0x73, true, 0, 0), key(0xA4, true, 0, MOD_ALT), key(0x73, false, 0, MOD_ALT), key(0x1B, true, 0, MOD_ALT), key(0x1B, false, 0, MOD_ALT)]);
    // Esc down first, then Alt: its up is forwarded too
    let mut c = cap();
    let got = run(&mut c, &[(WM_SYSKEYDOWN, 0x12, 0), (WM_KEYDOWN, 0x1B, 0), (WM_KEYUP, 0x1B, 0)]);
    assert_eq!(got, [key(0xA4, true, 0, MOD_ALT)]);
}

#[test]
fn mouse_buttons() {
    let mut c = cap();
    let p = at(400, 300);
    let xb = |n: usize| n << 16;
    let got = run(&mut c, &[(WM_LBUTTONDOWN, 0, p), (WM_LBUTTONUP, 0, p), (WM_RBUTTONDOWN, 0, p), (WM_RBUTTONUP, 0, p), (WM_MBUTTONDOWN, 0, p), (WM_MBUTTONUP, 0, p)]);
    assert_eq!(got, [mouse_button(LEFT, true), mouse_button(LEFT, false), mouse_button(RIGHT, true), mouse_button(RIGHT, false), mouse_button(MIDDLE, true), mouse_button(MIDDLE, false)]);
    let got = run(&mut c, &[(WM_XBUTTONDOWN, xb(1), p), (WM_XBUTTONUP, xb(1), p), (WM_XBUTTONDOWN, xb(2), p), (WM_XBUTTONUP, xb(2), p), (WM_XBUTTONDOWN, xb(3), p)]);
    assert_eq!(got, [mouse_button(BACK, true), mouse_button(BACK, false), mouse_button(FORWARD, true), mouse_button(FORWARD, false)]);
    // a second down, or an up with nothing down, makes nothing
    assert_eq!(run(&mut c, &[(WM_LBUTTONDOWN, 0, p), (WM_LBUTTONDOWN, 0, p), (WM_LBUTTONUP, 0, p), (WM_LBUTTONUP, 0, p)]).len(), 2);
}

#[test]
fn wheel_both_axes() {
    let mut c = cap();
    let w = |d: i16| (d as u16 as usize) << 16;
    assert_eq!(run(&mut c, &[(WM_MOUSEWHEEL, w(120), 0), (WM_MOUSEWHEEL, w(-240), 0), (WM_MOUSEHWHEEL, w(120), 0), (WM_MOUSEHWHEEL, w(-30), 0)]), [scroll(120), scroll(-240), hscroll(120), hscroll(-30)]);
}

#[test]
fn moves_map_into_the_letterboxed_picture() {
    let mut c = cap();
    // reference size is the picture size minus one: 1279 x 719
    assert_eq!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(400, 300))]), [mouse_abs(640, 360, 1279, 719)]);
    // the picture's corners (the first and last pixel of the rectangle 0,75..800,525)
    assert_eq!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(0, 75))]), [mouse_abs(0, 0, 1279, 719)]);
    assert_eq!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(799, 524))]), [mouse_abs(1279, 719, 1279, 719)]);
    // only the newest of several moves in one go is kept
    assert_eq!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(10, 100)), (WM_MOUSEMOVE, 0, at(799, 524))]), [mouse_abs(1279, 719, 1279, 719)]);
    // the black bars and outside the window are ignored, not clamped
    assert!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(400, 74)), (WM_MOUSEMOVE, 0, at(400, 525)), (WM_MOUSEMOVE, 0, at(-1, 300)), (WM_MOUSEMOVE, 0, at(800, 300))]).is_empty());
    // a press in the bars is ignored; one inside is not, and its release is sent from anywhere
    let got = run(&mut c, &[(WM_LBUTTONDOWN, 0, at(400, 10)), (WM_LBUTTONDOWN, 0, at(400, 300)), (WM_LBUTTONUP, 0, at(400, 10))]);
    assert_eq!(got, [mouse_button(LEFT, true), mouse_button(LEFT, false)]);
    // bars at the sides: 1920x800 client, picture 249..1671
    let mut c = Capture::new((1920, 800), (1280, 720));
    assert!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(248, 400))]).is_empty());
    assert_eq!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(249, 0))]), [mouse_abs(0, 0, 1279, 719)]);
    // no size yet: nothing
    assert!(run(&mut Capture::new((0, 0), (1280, 720)), &[(WM_MOUSEMOVE, 0, at(1, 1))]).is_empty());
}

#[test]
fn losing_focus_releases_everything_that_is_down() {
    let mut c = cap();
    let p = at(400, 300);
    run(&mut c, &[(WM_KEYDOWN, SHIFT, 0x2A << 16), (WM_KEYDOWN, A, 0), (WM_LBUTTONDOWN, 0, p), (WM_XBUTTONDOWN, 2 << 16, p)]);
    // keys by code (A before shift, so shift still counts as held for A), then buttons
    assert_eq!(run(&mut c, &[(WM_KILLFOCUS, 0, 0)]), [key(0x41, false, 0, MOD_SHIFT), key(0xA0, false, 0, 0), mouse_button(LEFT, false), mouse_button(FORWARD, false)]);
    // nothing left to release
    assert!(run(&mut c, &[(WM_KILLFOCUS, 0, 0)]).is_empty());
    assert!(run(&mut c, &[(WM_KEYUP, A, 0), (WM_LBUTTONUP, 0, p)]).is_empty());
}

/// The real window, never shown (`hidden`), gets a few messages posted to its own handle. Machines without hardware
/// decode (CI) print why and pass, as in win_decode.rs.
#[test]
fn the_window_turns_posted_messages_into_packets() {
    use solclient::video::Codec;
    use solclient::win::decode::Decoder;
    use solclient::win::present::{PresentOpts, Window, HEIGHT, WIDTH};
    let dec = match Decoder::new(Codec::H264, WIDTH, HEIGHT) {
        Ok(d) => d,
        Err(e) if std::env::var_os("SOLCLIENT_REQUIRE_HW").is_none() => return eprintln!("skipped, no hardware decode here: {e}"),
        Err(e) => panic!("SOLCLIENT_REQUIRE_HW is set but hardware decode failed: {e}"),
    };
    let mut w = Window::with_options(&dec, WIDTH, HEIGHT, PresentOpts { hidden: true, ..Default::default() }).unwrap();
    w.post_message(WM_KEYDOWN, A, 0);
    w.post_message(WM_KEYUP, A, 0);
    w.post_message(WM_MOUSEWHEEL, 120 << 16, 0);
    assert!(w.pump());
    assert!(!unsafe { IsWindowVisible(windows::Win32::Foundation::HWND(w.hwnd() as *mut _)) }.as_bool(), "the test window must stay hidden");
    // a real pointer resting over the window may add moves of its own; they are not what is checked here
    let got: Vec<_> = w.take_input().into_iter().filter(|p| p[4] != MOUSE_ABS as u8).collect();
    assert_eq!(got, [key(0x41, true, 0, 0), key(0x41, false, 0, 0), scroll(120)]);
    // a lost focus with a key down
    w.post_message(WM_KEYDOWN, A, 0);
    w.post_message(WM_KILLFOCUS, 0, 0);
    assert!(w.pump());
    let got: Vec<_> = w.take_input().into_iter().filter(|p| p[4] != MOUSE_ABS as u8).collect();
    assert_eq!(got, [key(0x41, true, 0, 0), key(0x41, false, 0, 0)]);
}

#[test]
fn ctrl_alt_g_captures_the_mouse_and_nothing_sticks_or_leaks() {
    use solclient::mousecap::Action;
    let mut c = cap();
    // Ctrl and Alt are forwarded as they come; G is the toggle: not forwarded, and both modifiers get their ups at once.
    let got = run(&mut c, &[(WM_KEYDOWN, CTRL, 0x1D << 16), (WM_SYSKEYDOWN, 0x12, 0), (WM_SYSKEYDOWN, 0x47, 0)]);
    assert_eq!(got, [key(0xA2, true, 0, MOD_CTRL), key(0xA4, true, 0, MOD_CTRL | MOD_ALT), key(0xA2, false, 0, MOD_ALT), key(0xA4, false, 0, 0)]);
    assert_eq!(c.mouse_actions(), [Action::Clip, Action::Hide]);
    // captured: a cursor position is not sent, a raw delta is, the toggle's own ups and the modifiers' ups make nothing
    assert!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(400, 300)), (WM_SYSKEYUP, 0x47, 0), (WM_KEYUP, CTRL, 0x1D << 16), (WM_SYSKEYUP, 0x12, 0)]).is_empty());
    c.mouse_delta(7, -2);
    assert_eq!(c.take(), [mouse_move(7, -2)]);
    // a button press works even over the bars (the cursor is clipped to the whole window)
    assert_eq!(run(&mut c, &[(WM_LBUTTONDOWN, 0, at(400, 10))]), [mouse_button(LEFT, true)]);
    // focus lost: buttons released, the cursor given back, and a refocus does not capture again
    assert_eq!(run(&mut c, &[(WM_KILLFOCUS, 0, 0)]), [mouse_button(LEFT, false)]);
    assert_eq!(c.mouse_actions(), [Action::Unclip, Action::Show]);
    c.message(WM_SETFOCUS, 0, 0);
    c.mouse_delta(1, 1);
    assert!(c.take().is_empty() && c.mouse_actions().is_empty());
}

#[test]
fn raw_moves_are_summed_until_something_else_comes_between() {
    let mut c = cap();
    c.mouse_delta(1, 2); // not captured: nothing
    assert!(c.take().is_empty());
    run(&mut c, &[(WM_KEYDOWN, CTRL, 0x1D << 16), (WM_SYSKEYDOWN, 0x12, 0), (WM_SYSKEYDOWN, 0x47, 0)]);
    c.mouse_delta(1, 2);
    c.mouse_delta(3, -5);
    assert_eq!(c.take(), [mouse_move(4, -3)]);
    c.mouse_delta(30_000, 0);
    c.mouse_delta(30_000, 0); // 60_000 does not fit in i16: a new packet
    c.mouse_delta(10_000, 0);
    assert_eq!(c.take(), [mouse_move(30_000, 0), mouse_move(30_000, 0), mouse_move(10_000, 0)]);
    c.mouse_delta(1, 1);
    c.message(WM_LBUTTONDOWN, 0, at(400, 300));
    c.mouse_delta(1, 1);
    assert_eq!(c.take(), [mouse_move(1, 1), mouse_button(LEFT, true), mouse_move(1, 1)]);
}

#[test]
fn altgr_does_not_toggle_and_a_second_g_with_the_modifiers_still_held_toggles_back() {
    use solclient::mousecap::Action;
    let mut c = cap();
    // AltGr: Windows sends a fake left Ctrl, then the right Alt (extended)
    run(&mut c, &[(WM_KEYDOWN, CTRL, 0x1D << 16), (WM_SYSKEYDOWN, 0x12, EXT), (WM_SYSKEYDOWN, 0x47, 0)]);
    assert!(c.mouse_actions().is_empty());
    let mut c = cap();
    run(&mut c, &[(WM_KEYDOWN, CTRL, 0x1D << 16), (WM_SYSKEYDOWN, 0x12, 0), (WM_SYSKEYDOWN, 0x47, 0), (WM_SYSKEYUP, 0x47, 0)]);
    assert_eq!(c.mouse_actions(), [Action::Clip, Action::Hide]);
    // Ctrl and Alt are still down: G again toggles off and is not forwarded
    assert!(run(&mut c, &[(WM_SYSKEYDOWN, 0x47, 0)]).is_empty());
    assert_eq!(c.mouse_actions(), [Action::Unclip, Action::Show]);
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

#[test]
fn a_plain_key_is_a_key_and_its_char_is_not_sent_again() {
    let mut c = cap();
    // key 'A', then the WM_CHAR 'a' Windows makes from it: the host makes the letter, so only the key goes
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, A, 0), (WM_CHAR, 0x61, 0), (WM_KEYUP, A, 0)]), [key(0x41, true, 0, 0), key(0x41, false, 0, 0)]);
    // a dead key (its own WM_DEADCHAR, then the composed WM_CHAR) and Alt+numpad (a WM_CHAR at the end) are keys only
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, 0xDE, 0), (WM_DEADCHAR, 0xB4, 0), (WM_KEYUP, 0xDE, 0)]), [key(0xDE, true, 0, 0), key(0xDE, false, 0, 0)]);
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, 0x45, 0), (WM_CHAR, 0xE9, 0), (WM_KEYUP, 0x45, 0)]), [key(0x45, true, 0, 0), key(0x45, false, 0, 0)]);
    assert!(run(&mut c, &[(WM_KEYUP, 0x12, 0), (WM_CHAR, 0xE9, 0)]).is_empty());
}

#[test]
fn an_ime_composition_is_text_only() {
    let mut c = cap();
    // the keys the IME eats are VK_PROCESSKEY down (up carries the real key, whose down was never sent): no keys; then the result
    assert!(run(&mut c, &[(WM_KEYDOWN, 0xE5, 0), (WM_KEYUP, 0x4E, 0), (WM_KEYDOWN, 0xE5, 0), (WM_KEYUP, 0x20, 0)]).is_empty());
    c.ime_result(&units("日本"));
    assert_eq!(c.take(), [text("日"), text("本")].concat());
    // a result with a lone surrogate sends the rest only; an empty one sends nothing
    c.ime_result(&[0x61, 0xD83D]);
    assert_eq!(c.take(), text("a"));
    c.ime_result(&[]);
    assert!(c.take().is_empty());
    // WM_IME_CHAR and the WM_CHAR the default procedure would make are never text
    assert!(run(&mut c, &[(WM_IME_CHAR, 0x65E5, 0), (WM_CHAR, 0x65E5, 0)]).is_empty());
}

#[test]
fn vk_packet_text_is_text_only_and_pairs_are_joined() {
    let mut c = cap();
    let got = run(&mut c, &[(WM_KEYDOWN, 0xE7, 0), (WM_CHAR, 0xE9, 0), (WM_KEYUP, 0xE7, 0)]);
    assert_eq!(got, text("é"));
    // an emoji arrives as two VK_PACKET key/char pairs, high surrogate first
    let got = run(&mut c, &[(WM_KEYDOWN, 0xE7, 0), (WM_CHAR, 0xD83D, 0), (WM_KEYUP, 0xE7, 0), (WM_KEYDOWN, 0xE7, 0), (WM_CHAR, 0xDE00, 0), (WM_KEYUP, 0xE7, 0)]);
    assert_eq!(got, text("😀"));
    // a lone half sends nothing
    assert!(run(&mut c, &[(WM_KEYDOWN, 0xE7, 0), (WM_CHAR, 0xDE00, 0)]).is_empty());
    // the next key down ends the VK_PACKET run: its WM_CHAR is the key's letter, and a waiting high surrogate is forgotten
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, 0xE7, 0), (WM_KEYDOWN, A, 0), (WM_CHAR, 0x61, 0)]), [key(0x41, true, 0, 0)]);
    assert!(run(&mut c, &[(WM_KEYDOWN, 0xE7, 0), (WM_CHAR, 0xD83D, 0), (WM_KEYDOWN, 0xE7, 0), (WM_KEYDOWN, 0x42, 0), (WM_KEYDOWN, 0xE7, 0), (WM_CHAR, 0xDE00, 0)]).iter().all(|p| p[4] != TEXT as u8));
    // control characters are not text, Tab and newlines are
    let got = run(&mut c, &[(WM_KEYDOWN, 0xE7, 0), (WM_CHAR, 0, 0), (WM_KEYDOWN, 0xE7, 0), (WM_CHAR, 0x08, 0), (WM_KEYDOWN, 0xE7, 0), (WM_CHAR, 0x09, 0)]);
    assert_eq!(got, text("\t"));
    c.ime_result(&units("a\0b\r\n\x1b"));
    assert_eq!(c.take(), text("ab\r\n"));
}

#[test]
fn a_key_up_during_composition_still_releases_its_key() {
    let mut c = cap();
    // the real lookup depends on the layout: shift is scan 0x2A, A is scan 0x1E, whatever the layout says
    c.scan_vk = |code| match code {
        0x2A => 0xA0,
        0x1E => 0x41,
        _ => 0,
    };
    let sc = |s: isize| s << 16;
    // Shift tapped with the IME on: the down went out, the up comes as VK_PROCESSKEY
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, SHIFT, sc(0x2A)), (WM_KEYUP, 0xE5, sc(0x2A))]), [key(0xA0, true, 0, MOD_SHIFT), key(0xA0, false, 0, 0)]);
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, A, sc(0x1E)), (WM_KEYUP, 0xE5, sc(0x1E))]), [key(0x41, true, 0, 0), key(0x41, false, 0, 0)]);
    // an up for a key never forwarded, or one the lookup does not know, makes nothing; a second up makes nothing
    assert!(run(&mut c, &[(WM_KEYUP, 0xE5, sc(0x1E)), (WM_KEYUP, 0xE5, sc(0x7F))]).is_empty());
}

#[test]
fn text_is_counted_and_only_sent_with_send_input() {
    let mut c = cap();
    c.ime_result(&units("日"));
    let packets = c.take();
    for (on, sent) in [(false, 0), (true, 1)] {
        let (mut captured, mut wire) = (0, Vec::new());
        solclient::pads::deliver(packets.clone(), &mut captured, on, |p| {
            wire.push(p.to_vec());
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!((captured, wire.len()), (1, sent));
    }
}

// ---- touch and pen (pure: no touch screen, no host, nothing injected) ----

use solclient::touch::{Phase, Pointer, Tool};

fn finger(id: u32, phase: Phase, x: i32, y: i32) -> Pointer {
    Pointer { id, tool: Tool::Touch, phase, in_contact: true, x, y, pressure: 0.0, contact: None, barrel: false, tilt: None, rotation: None }
}

fn xy(p: &[u8]) -> (f32, f32) {
    (f32::from_le_bytes(p[16..20].try_into().unwrap()), f32::from_le_bytes(p[20..24].try_into().unwrap()))
}

fn touching(c: &mut Capture, ps: &[Pointer]) -> Vec<Vec<u8>> {
    ps.iter().flat_map(|p| {
        c.pointer(p);
        c.take() // one at a time: consecutive moves of one finger would merge
    }).collect()
}

/// 16:9 picture in the 4:3 window of `cap()` (800x600): the picture is x 0..800, y 75..525.
#[test]
fn touch_is_mapped_over_the_picture_not_the_window() {
    let mut c = cap();
    c.touch.on = true;
    let got = touching(&mut c, &[finger(1, Phase::Down, 400, 300), finger(1, Phase::Update, 0, 75), finger(1, Phase::Update, 799, 524), finger(1, Phase::Update, 400, 0), finger(1, Phase::Up, 400, 599)]);
    let at: Vec<_> = got.iter().map(|p| (p[8], xy(p))).collect();
    assert_eq!(at[0], (1, (400.0 / 799.0, 225.0 / 449.0)), "the centre");
    assert_eq!(at[1], (3, (0.0, 0.0)), "the top left corner of the picture");
    assert_eq!(at[2], (3, (1.0, 1.0)), "the bottom right corner");
    assert_eq!(at[3], (3, (400.0 / 799.0, 0.0)), "above the picture: clamped to its top edge");
    assert_eq!(at[4], (2, (400.0 / 799.0, 1.0)), "the up in the bottom bar: clamped");
    assert!(touching(&mut c, &[finger(2, Phase::Down, 400, 74), finger(2, Phase::Update, 400, 300), finger(2, Phase::Up, 400, 300)]).is_empty(), "a down in the bar ignores the stroke");
    assert!(touching(&mut Capture::new((0, 0), (1280, 720)), &[finger(1, Phase::Down, 1, 1)]).is_empty());
}

#[test]
fn losing_focus_lifts_every_finger_and_a_touch_is_no_mouse_packet() {
    let mut c = cap();
    c.touch.on = true;
    let got = touching(&mut c, &[finger(1, Phase::Down, 100, 100), finger(2, Phase::Down, 200, 200)]);
    assert!(got.iter().all(|p| p[4] == 2 && p[5..8] == [0, 0, 0x55]), "touch packets only: no button, no absolute move");
    let got = run(&mut c, &[(WM_KILLFOCUS, 0, 0)]);
    assert_eq!(got.iter().map(|p| (p[4], p[8], p[12])).collect::<Vec<_>>(), [(2, 4, 1), (2, 4, 2)], "one cancel each");
    assert!(run(&mut c, &[(WM_KILLFOCUS, 0, 0)]).is_empty(), "once");
    c.touch.on = false;
    assert!(touching(&mut c, &[finger(1, Phase::Down, 100, 100)]).is_empty(), "the host did not announce touch: nothing");
}

/// Ctrl, Shift and Alt down (left, as the keys come), so each is forwarded to the host.
const MODS: [(u32, usize, isize); 3] = [(WM_KEYDOWN, CTRL, 0x1D << 16), (WM_KEYDOWN, SHIFT, 0x2A << 16), (WM_SYSKEYDOWN, 0x12, 0)];

#[test]
fn reversed_scroll_and_swapped_buttons_only_when_asked() {
    let mut c = cap();
    let w = |d: i16| (d as u16 as usize) << 16;
    let p = at(400, 300);
    c.configure(true, true, false);
    assert_eq!(run(&mut c, &[(WM_MOUSEWHEEL, w(120), 0), (WM_MOUSEWHEEL, w(-240), 0), (WM_MOUSEHWHEEL, w(120), 0), (WM_MOUSEHWHEEL, w(-30), 0)]), [scroll(-120), scroll(240), hscroll(120), hscroll(-30)], "vertical only");
    let got = run(&mut c, &[(WM_LBUTTONDOWN, 0, p), (WM_LBUTTONUP, 0, p), (WM_RBUTTONDOWN, 0, p), (WM_RBUTTONUP, 0, p), (WM_MBUTTONDOWN, 0, p), (WM_MBUTTONUP, 0, p)]);
    assert_eq!(got, [mouse_button(RIGHT, true), mouse_button(RIGHT, false), mouse_button(LEFT, true), mouse_button(LEFT, false), mouse_button(MIDDLE, true), mouse_button(MIDDLE, false)]);
    // a swapped button held at focus loss is let go as the same button
    run(&mut c, &[(WM_LBUTTONDOWN, 0, p)]);
    assert_eq!(run(&mut c, &[(WM_KILLFOCUS, 0, 0)]), [mouse_button(RIGHT, false)]);
}

#[test]
fn absolute_mouse_clamps_outside_the_picture_never_captures_and_buttons_still_ignore_the_bars() {
    let mut c = cap();
    c.configure(false, false, true);
    assert_eq!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(400, 300))]), [mouse_abs(640, 360, 1279, 719)]);
    assert_eq!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(400, 10))]), [mouse_abs(640, 0, 1279, 719)]);
    assert_eq!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(-50, 599))]), [mouse_abs(0, 719, 1279, 719)]);
    assert_eq!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(5000, 300))]), [mouse_abs(1279, 360, 1279, 719)]);
    assert!(run(&mut c, &[(WM_LBUTTONDOWN, 0, at(400, 10))]).is_empty());
    // Ctrl+Alt+G does not capture
    run(&mut c, &[(WM_KEYDOWN, CTRL, 0x1D << 16), (WM_SYSKEYDOWN, 0x12, 0), (WM_SYSKEYDOWN, 0x47, 0)]);
    assert!(c.mouse_actions().is_empty());
    assert_eq!(run(&mut c, &[(WM_MOUSEMOVE, 0, at(400, 300))]).len(), 1);
}

#[test]
fn a_shortcut_is_never_forwarded_releases_the_modifiers_and_does_nothing_in_the_host_packets() {
    use solclient::mousecap::Action;
    let mut c = cap();
    let got = run(&mut c, &MODS);
    assert_eq!(got.len(), 3);
    // Q down: the three modifiers the host got are let go, nothing for Q; the repeat and the up make nothing; the modifier ups make nothing
    let got = run(&mut c, &[(WM_SYSKEYDOWN, 0x51, 0)]);
    assert_eq!(got, [key(0xA0, false, 0, MOD_CTRL | MOD_ALT), key(0xA2, false, 0, MOD_ALT), key(0xA4, false, 0, 0)]);
    assert_eq!(c.mouse_actions(), [Action::Quit]); // not captured: nothing to give back
    assert!(run(&mut c, &[(WM_SYSKEYDOWN, 0x51, 1 << 30), (WM_SYSKEYUP, 0x51, 0), (WM_KEYUP, SHIFT, 0x2A << 16), (WM_KEYUP, CTRL, 0x1D << 16), (WM_SYSKEYUP, 0x12, 0)]).is_empty());
    assert!(c.mouse_actions().is_empty(), "the repeat did not fire again");
    // without Shift it is an ordinary Q
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, CTRL, 0x1D << 16), (WM_SYSKEYDOWN, 0x12, 0), (WM_SYSKEYDOWN, 0x51, 0)]).len(), 3);
    assert!(c.mouse_actions().is_empty());
}

#[test]
fn the_shortcut_letters_make_their_actions_also_in_view_only_mode() {
    use solclient::mousecap::Action;
    let mut c = cap();
    c.message(WM_KEYDOWN, CTRL, 0x1D << 16);
    c.message(WM_KEYDOWN, SHIFT, 0x2A << 16);
    c.message(WM_SYSKEYDOWN, 0x12, 0);
    c.take();
    let fire = |c: &mut Capture, vk: usize| {
        c.message(WM_SYSKEYDOWN, vk, 0);
        c.message(WM_SYSKEYUP, vk, 0);
        c.mouse_actions()
    };
    assert_eq!(fire(&mut c, 0x53), [Action::ToggleStats]);
    assert_eq!(fire(&mut c, 0x58), [Action::Fullscreen]);
    assert_eq!(fire(&mut c, 0x44), [Action::Minimise]);
    assert_eq!(fire(&mut c, 0x5A), [Action::Clip, Action::Hide]);
    assert_eq!(fire(&mut c, 0x5A), [Action::Unclip, Action::Show]);
    assert!(fire(&mut c, 0x4D).is_empty(), "M: relative (not captured) to absolute: nothing to let go");
    assert!(fire(&mut c, 0x5A).is_empty(), "Z does nothing in absolute mode");
    assert_eq!(fire(&mut c, 0x4D), [Action::Clip, Action::Hide], "M: back to relative captures");
    assert_eq!(fire(&mut c, 0x4D), [Action::Unclip, Action::Show], "M: to absolute lets go");
}

#[test]
fn quit_while_captured_gives_the_cursor_back_before_it_closes() {
    use solclient::mousecap::Action;
    let mut c = cap();
    run(&mut c, &[(WM_KEYDOWN, CTRL, 0x1D << 16), (WM_SYSKEYDOWN, 0x12, 0), (WM_SYSKEYDOWN, 0x47, 0)]);
    c.mouse_actions();
    run(&mut c, &MODS);
    run(&mut c, &[(WM_SYSKEYDOWN, 0x51, 0)]);
    assert_eq!(c.mouse_actions(), [Action::Unclip, Action::Show, Action::Quit]);
}

#[test]
fn altgr_is_no_shortcut_and_right_ctrl_right_shift_left_alt_is() {
    use solclient::mousecap::Action;
    let mut c = cap();
    // AltGr: a fake left Ctrl (scan 0x1D) and the RIGHT Alt (extended), with Shift: Q is an ordinary key
    let got = run(&mut c, &[(WM_KEYDOWN, CTRL, 0x1D << 16), (WM_SYSKEYDOWN, 0x12, EXT), (WM_KEYDOWN, SHIFT, 0x2A << 16), (WM_SYSKEYDOWN, 0x51, 0)]);
    assert_eq!(got.last(), Some(&key(0x51, true, 0, MOD_CTRL | MOD_ALT | MOD_SHIFT)));
    assert!(c.mouse_actions().is_empty());
    run(&mut c, &[(WM_KILLFOCUS, 0, 0)]);
    c.mouse_actions();
    // right Ctrl (extended), right Shift (scan 0x36), left Alt
    run(&mut c, &[(WM_KEYDOWN, CTRL, EXT), (WM_KEYDOWN, SHIFT, 0x36 << 16), (WM_SYSKEYDOWN, 0x12, 0)]);
    c.take();
    assert!(!run(&mut c, &[(WM_SYSKEYDOWN, 0x51, 0)]).iter().any(|p| p == &key(0x51, true, 0, 7)));
    assert_eq!(c.mouse_actions(), [Action::Quit]);
}

#[test]
fn a_stale_modifier_bit_runs_nothing_and_sends_nothing() {
    let mut c = cap();
    run(&mut c, &MODS);
    c.key_down = |vk| vk != 0x10; // Windows says Shift is up: its up was lost
    assert!(run(&mut c, &[(WM_SYSKEYDOWN, 0x51, 0), (WM_SYSKEYUP, 0x51, 0)]).is_empty());
    assert!(c.mouse_actions().is_empty());
    // the stale bits are gone: with the modifiers pressed again for real, it works
    c.key_down = |_| true;
    run(&mut c, &MODS);
    c.take();
    run(&mut c, &[(WM_SYSKEYDOWN, 0x51, 0)]);
    assert_eq!(c.mouse_actions(), [solclient::mousecap::Action::Quit]);
}

#[test]
fn with_input_on_esc_goes_to_the_host_and_the_chord_still_leaves() {
    use solclient::mousecap::Action;
    let mut c = cap();
    c.esc_closes = false;
    assert_eq!(run(&mut c, &[(WM_KEYDOWN, 0x1B, 0), (WM_KEYUP, 0x1B, 0)]), [key(0x1B, true, 0, 0), key(0x1B, false, 0, 0)]);
    run(&mut c, &MODS);
    c.take();
    assert!(!run(&mut c, &[(WM_SYSKEYDOWN, 0x51, 0)]).iter().any(|p| p == &key(0x51, true, 0, 7)));
    assert_eq!(c.mouse_actions(), [Action::Quit]);
}
