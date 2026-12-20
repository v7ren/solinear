//! Input packets, SPEC.md "Input" sections 2 to 4. Pure encoders: nothing here touches a socket or a device.
//! Each returns one whole packet (8-byte header included); `Control::send_input` carries it as control type 0x0206.

pub const KEY_DOWN: u32 = 0x03;
pub const KEY_UP: u32 = 0x04;
pub const MOUSE_ABS: u32 = 0x05;
pub const MOUSE_REL: u32 = 0x07;
pub const BUTTON_DOWN: u32 = 0x08;
pub const BUTTON_UP: u32 = 0x09;
pub const SCROLL: u32 = 0x0A;
pub const MULTI_CONTROLLER: u32 = 0x0C;
pub const TEXT: u32 = 0x17;
pub const HSCROLL: u32 = 0x5500_0001;
pub const TOUCH: u32 = 0x5500_0002;
pub const PEN: u32 = 0x5500_0003;
pub const CONTROLLER_ARRIVAL: u32 = 0x5500_0004;
pub const CONTROLLER_TOUCH: u32 = 0x5500_0005;
pub const CONTROLLER_MOTION: u32 = 0x5500_0006;
pub const CONTROLLER_BATTERY: u32 = 0x5500_0007;

pub const LEFT: u8 = 1;
pub const MIDDLE: u8 = 2;
pub const RIGHT: u8 = 3;
pub const BACK: u8 = 4;
pub const FORWARD: u8 = 5;

pub const MOD_SHIFT: u8 = 0x01;
pub const MOD_CTRL: u8 = 0x02;
pub const MOD_ALT: u8 = 0x04;
pub const MOD_META: u8 = 0x08;
/// Key flag: the key code is not normalised to a US layout.
pub const KEY_RAW: u8 = 0x01;

/// SPEC 2: size (BE) counts everything after itself, the type (LE) included.
pub fn packet(ty: u32, body: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(8 + body.len());
    p.extend((4 + body.len() as u32).to_be_bytes());
    p.extend(ty.to_le_bytes());
    p.extend(body);
    p
}

pub fn mouse_move(dx: i16, dy: i16) -> Vec<u8> {
    packet(MOUSE_REL, &[dx.to_be_bytes(), dy.to_be_bytes()].concat())
}

/// x, y and the reference size are all big-endian i16; the host rejects a zero reference size.
pub fn mouse_abs(x: i16, y: i16, ref_w: i16, ref_h: i16) -> Vec<u8> {
    packet(MOUSE_ABS, &[x.to_be_bytes(), y.to_be_bytes(), [0, 0], ref_w.to_be_bytes(), ref_h.to_be_bytes()].concat())
}

/// `button` is LEFT..FORWARD.
pub fn mouse_button(button: u8, down: bool) -> Vec<u8> {
    packet(if down { BUTTON_DOWN } else { BUTTON_UP }, &[button])
}

/// `--reverse-scroll`: the wheel amount with its direction flipped (i16::MIN has no negation: it saturates).
pub fn wheel(reverse: bool, amount: i16) -> i16 {
    if reverse { amount.saturating_neg() } else { amount }
}

/// `--swap-mouse-buttons`: left and right exchanged, the others kept.
pub fn swap_buttons(swap: bool, button: u8) -> u8 {
    match (swap, button) {
        (true, LEFT) => RIGHT,
        (true, RIGHT) => LEFT,
        _ => button,
    }
}

/// 120 per wheel notch, positive = up.
pub fn scroll(amount: i16) -> Vec<u8> {
    packet(SCROLL, &[amount.to_be_bytes(), amount.to_be_bytes(), [0, 0]].concat())
}

/// 120 per wheel notch, positive = right.
pub fn hscroll(amount: i16) -> Vec<u8> {
    packet(HSCROLL, &amount.to_be_bytes())
}

/// `vk` is a Windows virtual-key code, `flags` is 0 or KEY_RAW, `modifiers` the MOD_* held. The 0x80 high byte
/// is the reference client's convention for every key; the host masks it off.
pub fn key(vk: u8, down: bool, flags: u8, modifiers: u8) -> Vec<u8> {
    packet(if down { KEY_DOWN } else { KEY_UP }, &[flags, vk, 0x80, modifiers, 0, 0])
}

/// One packet per code point, as SPEC 4 says the reference client does (one packet never straddles a character).
/// The 50 ms drain before text is the sender's business.
pub fn text(s: &str) -> Vec<Vec<u8>> {
    s.chars().map(|c| packet(TEXT, c.encode_utf8(&mut [0; 4]).as_bytes())).collect()
}

/// SPEC input 5: rotation 0xFFFF and pen tilt 0xFF are "unknown"; 0 area or pressure is "unknown" too.
pub const ROTATION_UNKNOWN: u16 = 0xFFFF;
pub const TILT_UNKNOWN: u8 = 0xFF;

/// The fields touch and pen share: x and y normalised over the video (0..1), pressure (or hover distance), contact ellipse.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Contact {
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
    pub major: f32,
    pub minor: f32,
}

fn floats(c: &Contact) -> [[u8; 4]; 3] {
    [c.x.to_le_bytes(), c.y.to_le_bytes(), c.pressure.to_le_bytes()]
}

/// SPEC input 5 touch, 36 bytes. `event` is a `gamepad` event code (DOWN, MOVE ...).
pub fn touch(event: u8, rotation: u16, id: u32, c: &Contact) -> Vec<u8> {
    let [x, y, pr] = floats(c);
    packet(TOUCH, &[&[event, 0][..], &rotation.to_le_bytes(), &id.to_le_bytes(), &x, &y, &pr, &c.major.to_le_bytes(), &c.minor.to_le_bytes()].concat())
}

/// SPEC input 5 pen, 36 bytes: `tool` 0 unknown, 1 pen, 2 eraser; `buttons` bit 0 primary, 1 secondary, 2 tertiary.
pub fn pen(event: u8, tool: u8, buttons: u8, rotation: u16, tilt: u8, c: &Contact) -> Vec<u8> {
    let [x, y, pr] = floats(c);
    packet(PEN, &[&[event, tool, buttons, 0][..], &x, &y, &pr, &rotation.to_le_bytes(), &[tilt, 0], &c.major.to_le_bytes(), &c.minor.to_le_bytes()].concat())
}

/// The control channel for a packet, SPEC input 1.4. The host ignores it; it only keeps related events in one lane.
pub fn channel(pkt: &[u8]) -> u8 {
    if pkt.len() < 9 {
        return 0;
    }
    let first = pkt[8] & 0x0F;
    match u32::from_le_bytes(pkt[4..8].try_into().unwrap()) {
        KEY_DOWN | KEY_UP => 2,
        MOUSE_ABS | MOUSE_REL | BUTTON_DOWN | BUTTON_UP | SCROLL | HSCROLL => 3,
        PEN => 4,
        TOUCH => 5,
        TEXT => 6,
        // the state packet carries the number as a u16 at offset 10, the others as a byte at 8
        MULTI_CONTROLLER if pkt.len() > 10 => 0x10 + (pkt[10] & 0x0F),
        CONTROLLER_ARRIVAL | CONTROLLER_TOUCH | CONTROLLER_BATTERY => 0x10 + first,
        CONTROLLER_MOTION => 0x20 + first,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversed_wheel_flips_and_off_is_unchanged() {
        assert_eq!((wheel(false, 120), wheel(false, -120)), (120, -120));
        assert_eq!((wheel(true, 120), wheel(true, -120), wheel(true, 0)), (-120, 120, 0));
        assert_eq!(wheel(true, i16::MIN), i16::MAX);
    }

    #[test]
    fn swapped_buttons_exchange_left_and_right_only() {
        for b in LEFT..=FORWARD {
            assert_eq!(swap_buttons(false, b), b);
        }
        assert_eq!((swap_buttons(true, LEFT), swap_buttons(true, RIGHT)), (RIGHT, LEFT));
        assert_eq!((swap_buttons(true, MIDDLE), swap_buttons(true, BACK), swap_buttons(true, FORWARD)), (MIDDLE, BACK, FORWARD));
    }
}
