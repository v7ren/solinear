//! Golden vectors for the mouse and keyboard encoders, worked out by hand from SPEC.md "Input" (sections 2-4).
//! Every vector reads: size (BE u32), type (LE u32), then the body fields in SPEC's order. No socket is opened.
use solclient::input::*;

fn hex(p: Vec<u8>) -> String {
    hex::encode(p)
}

#[test]
fn relative_move() {
    // size 8 | type 7 | dx 0x1234 BE | dy -2 BE
    assert_eq!(hex(mouse_move(0x1234, -2)), concat!("00000008", "07000000", "1234", "fffe"));
    // dx -1, dy -300 (0xFED4)
    assert_eq!(hex(mouse_move(-1, -300)), concat!("00000008", "07000000", "ffff", "fed4"));
    // i16::MIN, i16::MAX
    assert_eq!(hex(mouse_move(i16::MIN, i16::MAX)), concat!("00000008", "07000000", "8000", "7fff"));
    assert_eq!(hex(mouse_move(0, 0)), concat!("00000008", "07000000", "0000", "0000"));
}

#[test]
fn absolute_position() {
    // size 14 | type 5 | x 1234 (04d2) | y 567 (0237) | zero | width 1919 (077f) | height 1079 (0437)
    assert_eq!(hex(mouse_abs(1234, 567, 1919, 1079)), concat!("0000000e", "05000000", "04d2", "0237", "0000", "077f", "0437"));
    // x i16::MIN, y i16::MAX, reference 32767 x 1
    assert_eq!(hex(mouse_abs(i16::MIN, i16::MAX, i16::MAX, 1)), concat!("0000000e", "05000000", "8000", "7fff", "0000", "7fff", "0001"));
}

#[test]
fn buttons() {
    // size 5 | type 8 (down) / 9 (up) | button
    assert_eq!(hex(mouse_button(LEFT, true)), concat!("00000005", "08000000", "01"));
    assert_eq!(hex(mouse_button(RIGHT, false)), concat!("00000005", "09000000", "03"));
    assert_eq!(hex(mouse_button(FORWARD, true)), concat!("00000005", "08000000", "05"));
    assert_eq!(hex(mouse_button(MIDDLE, false)), concat!("00000005", "09000000", "02"));
    assert_eq!(hex(mouse_button(BACK, true)), concat!("00000005", "08000000", "04"));
}

#[test]
fn scrolling() {
    // vertical: size 10 | type 0x0a | amount BE | amount again | zero
    assert_eq!(hex(scroll(120)), concat!("0000000a", "0a000000", "0078", "0078", "0000"));
    assert_eq!(hex(scroll(-120)), concat!("0000000a", "0a000000", "ff88", "ff88", "0000"));
    assert_eq!(hex(scroll(0x1234)), concat!("0000000a", "0a000000", "1234", "1234", "0000"));
    assert_eq!(hex(scroll(i16::MIN)), concat!("0000000a", "0a000000", "8000", "8000", "0000"));
    // horizontal: size 6 | type 0x55000001 LE (01 00 00 55) | amount BE
    assert_eq!(hex(hscroll(120)), concat!("00000006", "01000055", "0078"));
    assert_eq!(hex(hscroll(-120)), concat!("00000006", "01000055", "ff88"));
    assert_eq!(hex(hscroll(0x1234)), concat!("00000006", "01000055", "1234"));
    assert_eq!(hex(hscroll(i16::MAX)), concat!("00000006", "01000055", "7fff"));
}

#[test]
fn keys() {
    // size 10 | type 3 down / 4 up | flags | code LE (vk, then 0x80) | modifiers | zero
    assert_eq!(hex(key(0x41, true, 0, MOD_SHIFT)), concat!("0000000a", "03000000", "00", "4180", "01", "0000"));
    assert_eq!(hex(key(0x0D, false, KEY_RAW, MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_META)), concat!("0000000a", "04000000", "01", "0d80", "0f", "0000"));
    assert_eq!(hex(key(0xA2, true, 0, MOD_CTRL)), concat!("0000000a", "03000000", "00", "a280", "02", "0000"));
    assert_eq!(hex(key(0x87, true, 0, 0)), concat!("0000000a", "03000000", "00", "8780", "00", "0000"));
    assert_eq!(hex(key(0xFF, false, 0, MOD_ALT)), concat!("0000000a", "04000000", "00", "ff80", "04", "0000"));
}

#[test]
fn text_is_one_packet_per_code_point() {
    let hexes = |s| text(s).into_iter().map(hex).collect::<Vec<_>>();
    // size 4+n | type 0x17 | utf-8
    assert_eq!(hexes("A"), [concat!("00000005", "17000000", "41")]);
    // e acute c3 a9 (2 bytes, size 6); euro e2 82 ac (3, size 7); U+1F600 f0 9f 98 80 (4, size 8)
    assert_eq!(hexes("é"), [concat!("00000006", "17000000", "c3a9")]);
    assert_eq!(hexes("€"), [concat!("00000007", "17000000", "e282ac")]);
    assert_eq!(hexes("😀"), [concat!("00000008", "17000000", "f09f9880")]);
    // a string splits per character, in order, so no character straddles packets
    assert_eq!(
        hexes("aé😀"),
        [concat!("00000005", "17000000", "61"), concat!("00000006", "17000000", "c3a9"), concat!("00000008", "17000000", "f09f9880")]
    );
    assert!(text("").is_empty());
}

#[test]
fn size_field_counts_everything_after_itself() {
    let all = [mouse_move(1, 2), mouse_abs(1, 2, 3, 4), mouse_button(LEFT, true), scroll(1), hscroll(1), key(0x41, true, 0, 0), text("é").remove(0)];
    for p in &all {
        assert_eq!(u32::from_be_bytes(p[..4].try_into().unwrap()) as usize, p.len() - 4);
    }
    // SPEC input section 7: total bytes per packet
    assert_eq!(all.iter().map(Vec::len).collect::<Vec<_>>(), [12, 18, 9, 14, 10, 14, 10]);
}

#[test]
fn channels_follow_spec() {
    assert_eq!(channel(&key(0x41, true, 0, 0)), 2);
    for p in [mouse_move(1, 1), mouse_abs(1, 1, 2, 2), mouse_button(LEFT, false), scroll(1), hscroll(1)] {
        assert_eq!(channel(&p), 3);
    }
    assert_eq!(channel(&text("x")[0]), 6);
    assert_eq!(channel(&[1, 2, 3]), 0);
}
