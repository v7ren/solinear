//! GameController readings (the extended gamepad's values) as the poller's `pads::Raw`. Pure: nothing is read here.
use crate::gamepad::buttons::*;
use crate::pads::Raw;
use crate::rawpads::Kind;

/// One reading of `GCExtendedGamepad`: sticks -1..1 with up positive, triggers 0..1.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Values {
    pub a: bool,
    pub b: bool,
    pub x: bool,
    pub y: bool,
    pub left_shoulder: bool,
    pub right_shoulder: bool,
    pub left_stick: bool,
    pub right_stick: bool,
    /// The Menu button (Start on an Xbox pad, Options on a Sony pad) and the Options button (View / Share).
    pub menu: bool,
    pub options: bool,
    /// The Home button (Xbox button, PS button).
    pub home: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub left_trigger: f32,
    pub right_trigger: f32,
    pub left_x: f32,
    pub left_y: f32,
    pub right_x: f32,
    pub right_y: f32,
}

fn stick(v: f32) -> i16 {
    (v.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

fn trigger(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The reading as SPEC button bits. `packet` is left 0: see `numbered`.
pub fn raw(v: &Values) -> Raw {
    let bits = [(v.a, A), (v.b, B), (v.x, X), (v.y, Y), (v.left_shoulder, LEFT_BUMPER), (v.right_shoulder, RIGHT_BUMPER), (v.left_stick, LEFT_STICK), (v.right_stick, RIGHT_STICK), (v.menu, START), (v.options, BACK), (v.home, GUIDE), (v.up, UP), (v.down, DOWN), (v.left, LEFT), (v.right, RIGHT)];
    Raw { packet: 0, buttons: bits.iter().filter(|b| b.0).fold(0, |a, b| a | b.1), left_trigger: trigger(v.left_trigger), right_trigger: trigger(v.right_trigger), left_x: stick(v.left_x), left_y: stick(v.left_y), right_x: stick(v.right_x), right_y: stick(v.right_y) }
}

/// The poller's XInput path compares `packet` numbers only: a changed reading gets the next number, an unchanged one keeps its own.
pub fn numbered(prev: Option<&Raw>, mut now: Raw) -> Raw {
    now.packet = prev.map_or(1, |p| if (Raw { packet: 0, ..*p }) == now { p.packet } else { p.packet.wrapping_add(1) });
    now
}

/// The controller's `productCategory`: Sony pads go the raw route (the PS button is sent there), everything else is an Xbox style pad.
pub fn kind_of(category: &str) -> Option<Kind> {
    match category {
        "DualSense" => Some(Kind::DualSense),
        "DualShock 4" => Some(Kind::DualShock4),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_sticks_and_triggers_scale_like_xinput() {
        let v = Values { a: true, home: true, up: true, menu: true, left_trigger: 1.0, right_trigger: 0.5, left_x: 1.0, left_y: -1.0, right_x: 2.0, right_y: 0.0, ..Default::default() };
        let r = raw(&v);
        assert_eq!(r.buttons, A | GUIDE | UP | START);
        assert_eq!((r.left_trigger, r.right_trigger), (255, 128));
        assert_eq!((r.left_x, r.left_y, r.right_x, r.right_y), (32767, -32767, 32767, 0));
        assert_eq!(raw(&Values::default()).buttons, 0);
    }

    #[test]
    fn menu_is_start_and_options_is_back() {
        assert_eq!(raw(&Values { menu: true, ..Default::default() }).buttons, START);
        assert_eq!(raw(&Values { options: true, ..Default::default() }).buttons, BACK);
    }

    #[test]
    fn a_packet_number_moves_only_when_the_reading_does() {
        let a = numbered(None, raw(&Values::default()));
        assert_eq!(a.packet, 1);
        assert_eq!(numbered(Some(&a), raw(&Values::default())).packet, 1);
        let b = numbered(Some(&a), raw(&Values { x: true, ..Default::default() }));
        assert_eq!(b.packet, 2);
        assert_eq!(numbered(Some(&b), raw(&Values { x: true, ..Default::default() })).packet, 2);
    }

    #[test]
    fn only_sony_categories_take_the_raw_route() {
        assert_eq!(kind_of("DualSense"), Some(Kind::DualSense));
        assert_eq!(kind_of("DualShock 4"), Some(Kind::DualShock4));
        assert_eq!((kind_of("Xbox One"), kind_of("Extended Gamepad"), kind_of("")), (None, None, None));
    }
}
