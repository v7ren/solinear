//! Pads that XInput does not see (Sony DualShock 4, DualSense, DualSense Edge), read by `win::rawpads` through Windows.Gaming.Input's
//! RawGameController and turned here into the same `pads::Raw` an XInput pad gives. Pure: no device is read.
//!
//! NOT CHECKED AGAINST HARDWARE. The button and axis ORDER of the tables below matches SDL's zlib gamecontrollerdb Windows entries for these pads;
//! Microsoft documents the API and the hat positions, not any pad's order. Bluetooth is unverified. The owner checks every entry (NOTES "Raw pads").
//!
//! Which pad is taken is a table of vendor and product ids ([`kind_of`]). An Xbox pad is never in it (XInput has it), and an unknown HID
//! device (wheel, flight stick) or a third-party pad is not taken: it stays on XInput if it shows there, else unseen.
use crate::gamepad::buttons::*;
use crate::pads::Raw;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    DualShock4,
    /// DualSense and DualSense Edge (the Edge's extra back buttons and function keys are not mapped: their place in the report is unknown).
    DualSense,
}

const SONY: u16 = 0x054C;

/// Our own small table of known non-XInput pads; None for everything else.
pub fn kind_of(vendor: u16, product: u16) -> Option<Kind> {
    match (vendor, product) {
        (SONY, 0x0CE6 | 0x0DF2) => Some(Kind::DualSense),
        (SONY, 0x05C4 | 0x09CC) => Some(Kind::DualShock4),
        _ => None,
    }
}

/// Button index (gamecontrollerdb order) to our bit. 0 = no bit: L2 and R2 are read from the axes; the Create/Share button is Back, Options is Start.
/// Order: Square, Cross, Circle, Triangle, L1, R1, L2, R2, Create/Share, Options, L3, R3, PS, touchpad click, (DualSense only) Mute.
const DS4_BUTTONS: [u32; 14] = [X, A, B, Y, LEFT_BUMPER, RIGHT_BUMPER, 0, 0, BACK, START, LEFT_STICK, RIGHT_STICK, GUIDE, TOUCHPAD];
const DS_BUTTONS: [u32; 15] = [X, A, B, Y, LEFT_BUMPER, RIGHT_BUMPER, 0, 0, BACK, START, LEFT_STICK, RIGHT_STICK, GUIDE, TOUCHPAD, MISC];

impl Kind {
    fn table(self) -> &'static [u32] {
        match self {
            Kind::DualShock4 => &DS4_BUTTONS,
            Kind::DualSense => &DS_BUTTONS,
        }
    }

    /// The buttons this pad can send (the arrival's supported-buttons word, and the mask of its states).
    pub fn supported(self) -> u32 {
        self.table().iter().fold(UP | DOWN | LEFT | RIGHT, |a, b| a | b)
    }
}

/// Axes (gamecontrollerdb order): 0 left X, 1 left Y, 2 right X, 3 L2, 4 R2, 5 right Y. Each 0..1; sticks 0.5 centred, Y 1 = down; triggers 0 at rest.
/// A pad that does not have the layout the tables describe is not taken (never guess): 6 axes, 13 buttons (the PS button is the 13th), a hat.
pub fn layout_ok(buttons: usize, axes: usize, switches: usize) -> bool {
    axes >= 6 && buttons >= 13 && switches >= 1
}

/// A missing axis reads as released / centred.
fn axis(axes: &[f64], i: usize, centre: f64) -> f64 {
    axes.get(i).copied().filter(|a| a.is_finite()).unwrap_or(centre).clamp(0.0, 1.0)
}

fn stick(a: f64) -> i16 {
    ((a * 2.0 - 1.0) * 32767.0).round() as i16
}

/// `switches[0]` is a GameControllerSwitchPosition as its number: 0 centre, then clockwise from 1 up: up, up-right, right, down-right, down, down-left, left, up-left.
fn dpad(switches: &[i32]) -> u32 {
    match switches.first() {
        Some(1) => UP,
        Some(2) => UP | RIGHT,
        Some(3) => RIGHT,
        Some(4) => DOWN | RIGHT,
        Some(5) => DOWN,
        Some(6) => DOWN | LEFT,
        Some(7) => LEFT,
        Some(8) => UP | LEFT,
        _ => 0,
    }
}

/// One reading as the poller's `Raw` (packet 0: the pad's own clock is not used, the Poller compares the whole reading). Arrays shorter than the table, or empty, read as released and centred; extra entries are ignored.
pub fn map(kind: Kind, buttons: &[bool], axes: &[f64], switches: &[i32]) -> Raw {
    let b = kind.table().iter().zip(buttons).filter(|(_, &down)| down).fold(dpad(switches), |a, (bit, _)| a | bit);
    let a = |i, centre| axis(axes, i, centre);
    Raw {
        packet: 0,
        buttons: b,
        left_trigger: (a(3, 0.0) * 255.0).round() as u8,
        right_trigger: (a(4, 0.0) * 255.0).round() as u8,
        left_x: stick(a(0, 0.5)),
        left_y: -stick(a(1, 0.5)),
        right_x: stick(a(2, 0.5)),
        right_y: -stick(a(5, 0.5)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(kind: Kind, i: usize) -> u32 {
        let mut b = vec![false; 20];
        b[i] = true;
        map(kind, &b, &[], &[]).buttons
    }

    #[test]
    fn only_our_table_of_sony_ids_is_taken() {
        for (p, k) in [(0x0CE6, Kind::DualSense), (0x0DF2, Kind::DualSense), (0x05C4, Kind::DualShock4), (0x09CC, Kind::DualShock4)] {
            assert_eq!(kind_of(0x054C, p), Some(k));
        }
        assert_eq!(kind_of(0x045E, 0x02FF), None, "an Xbox One pad");
        assert_eq!(kind_of(0x045E, 0x028E), None, "an Xbox 360 pad");
        assert_eq!(kind_of(0x054C, 0x0CE7), None, "another Sony product");
        assert_eq!(kind_of(0x046D, 0xC262), None, "a wheel");
        assert_eq!(kind_of(0x0CE6, 0x054C), None, "ids are not swapped");
        assert_eq!(kind_of(0, 0), None);
    }

    #[test]
    fn every_button_of_both_pads_sets_its_bit() {
        let want = [X, A, B, Y, LEFT_BUMPER, RIGHT_BUMPER, 0, 0, BACK, START, LEFT_STICK, RIGHT_STICK, GUIDE, TOUCHPAD, MISC];
        for (i, &w) in want.iter().enumerate() {
            assert_eq!(pressed(Kind::DualSense, i), w, "DualSense button {i}");
            assert_eq!(pressed(Kind::DualShock4, i), if i < 14 { w } else { 0 }, "DualShock 4 button {i} (it has no Mute)");
        }
        assert_eq!(pressed(Kind::DualSense, 15) | pressed(Kind::DualSense, 19), 0, "buttons past the table do nothing");
        let all = map(Kind::DualSense, &[true; 15], &[], &[]).buttons;
        assert_eq!(all, Kind::DualSense.supported() & !(UP | DOWN | LEFT | RIGHT));
        assert_eq!(all & 0x8000_0000, 0);
    }

    #[test]
    fn the_hat_makes_the_dpad_with_diagonals() {
        let want = [0, UP, UP | RIGHT, RIGHT, DOWN | RIGHT, DOWN, DOWN | LEFT, LEFT, UP | LEFT];
        for (s, w) in want.iter().enumerate() {
            assert_eq!(map(Kind::DualSense, &[], &[], &[s as i32]).buttons, *w, "position {s}");
        }
        for s in [-1, 9, 100] {
            assert_eq!(map(Kind::DualSense, &[], &[], &[s]).buttons, 0, "out of range {s}");
        }
        assert_eq!(map(Kind::DualSense, &[true, false, false, true], &[], &[3]).buttons, X | Y | RIGHT, "a hat and buttons together");
    }

    #[test]
    fn sticks_and_triggers_scale_and_y_is_up() {
        let r = map(Kind::DualSense, &[], &[0.0, 0.0, 1.0, 1.0, 0.5, 1.0], &[]);
        assert_eq!((r.left_x, r.left_y, r.right_x, r.right_y), (-32767, 32767, 32767, -32767), "stick left/up is negative X / positive Y");
        assert_eq!((r.left_trigger, r.right_trigger), (255, 128));
        let r = map(Kind::DualShock4, &[], &[0.5, 0.5, 0.5, 0.0, 0.0, 0.5], &[]);
        assert_eq!((r.left_x, r.left_y, r.right_x, r.right_y, r.left_trigger, r.right_trigger), (0, 0, 0, 0, 0, 0), "mid is zero");
    }

    #[test]
    fn short_empty_or_odd_arrays_are_neutral_and_never_panic() {
        let neutral = map(Kind::DualSense, &[], &[], &[]);
        assert_eq!((neutral.buttons, neutral.left_x, neutral.left_y, neutral.right_x, neutral.right_y, neutral.left_trigger, neutral.right_trigger), (0, 0, 0, 0, 0, 0, 0));
        let r = map(Kind::DualShock4, &[true], &[1.0, 0.0], &[]);
        assert_eq!((r.buttons, r.left_x, r.left_y, r.right_x, r.left_trigger), (X, 32767, 32767, 0, 0), "axes 2.. are missing: centred");
        let r = map(Kind::DualSense, &[], &[f64::NAN, 7.0, -3.0, 2.0, f64::NAN, f64::INFINITY], &[]);
        assert_eq!((r.left_x, r.left_y, r.right_x, r.right_y, r.left_trigger, r.right_trigger), (0, -32767, -32767, 0, 255, 0), "out of range is clamped, NaN is released");
    }

    #[test]
    fn the_same_reading_maps_to_the_same_state() {
        let (a, b) = ([true, false, true], [0.5, 0.25, 0.5, 0.0, 0.0, 0.5]);
        assert_eq!(map(Kind::DualSense, &a, &b, &[0]), map(Kind::DualSense, &a, &b, &[0]));
        assert_ne!(map(Kind::DualSense, &a, &b, &[0]), map(Kind::DualSense, &a, &[0.5, 0.26, 0.5, 0.0, 0.0, 0.5], &[0]));
    }

    #[test]
    fn a_pad_without_the_expected_layout_is_not_taken() {
        assert!(layout_ok(15, 6, 1) && layout_ok(13, 6, 1) && layout_ok(14, 8, 2));
        assert!(!layout_ok(12, 6, 1) && !layout_ok(15, 5, 1) && !layout_ok(15, 6, 0) && !layout_ok(0, 0, 0));
    }

    #[test]
    fn mute_needs_a_15th_button() {
        let mut b = vec![false; 14];
        b.push(true);
        assert_eq!(map(Kind::DualSense, &b, &[], &[]).buttons, MISC);
        assert_eq!(map(Kind::DualSense, &b[..14], &[], &[]).buttons, 0);
    }

    #[test]
    fn the_supported_word_is_the_table_plus_the_dpad() {
        assert_eq!(Kind::DualShock4.supported() & MISC, 0);
        assert_ne!(Kind::DualSense.supported() & MISC, 0);
        assert_ne!(Kind::DualSense.supported() & (GUIDE | UP | DOWN | LEFT | RIGHT), 0);
    }
}
