//! Controller packets (client to host) and host feedback decoding, SPEC.md "Input" section 6 and "Control channel"
//! 1.9. Pure functions: no controller is read and nothing is sent. Controller numbers are 0..15.
use crate::input::{self, packet};

/// SPEC 6 button table; the state packet carries it as a low and a high 16-bit word.
pub mod buttons {
    pub const UP: u32 = 0x1;
    pub const DOWN: u32 = 0x2;
    pub const LEFT: u32 = 0x4;
    pub const RIGHT: u32 = 0x8;
    pub const START: u32 = 0x10;
    pub const BACK: u32 = 0x20;
    pub const LEFT_STICK: u32 = 0x40;
    pub const RIGHT_STICK: u32 = 0x80;
    pub const LEFT_BUMPER: u32 = 0x100;
    pub const RIGHT_BUMPER: u32 = 0x200;
    pub const GUIDE: u32 = 0x400;
    pub const A: u32 = 0x1000;
    pub const B: u32 = 0x2000;
    pub const X: u32 = 0x4000;
    pub const Y: u32 = 0x8000;
    pub const PADDLE1: u32 = 0x10000;
    pub const PADDLE2: u32 = 0x20000;
    pub const PADDLE3: u32 = 0x40000;
    pub const PADDLE4: u32 = 0x80000;
    pub const TOUCHPAD: u32 = 0x100000;
    pub const MISC: u32 = 0x200000;
}

/// Arrival `kind`. Apollo knows 1 and 2 only; 0, 3 and 4 get its default choice (SPEC 6).
pub mod kind {
    pub const UNKNOWN: u8 = 0;
    pub const XBOX: u8 = 1;
    pub const PLAYSTATION: u8 = 2;
    pub const NINTENDO: u8 = 3;
    pub const STEAM: u8 = 4;
}

pub mod caps {
    pub const ANALOG_TRIGGERS: u16 = 0x01;
    pub const RUMBLE: u16 = 0x02;
    pub const TRIGGER_RUMBLE: u16 = 0x04;
    pub const TOUCHPAD: u16 = 0x08;
    pub const ACCEL: u16 = 0x10;
    pub const GYRO: u16 = 0x20;
    pub const BATTERY: u16 = 0x40;
    pub const RGB_LED: u16 = 0x80;
    pub const DUAL_TOUCHPAD: u16 = 0x100;
}

pub const ACCEL: u8 = 1;
pub const GYRO: u8 = 2;

/// Touch event codes, shared with SPEC input section 5.
pub const HOVER: u8 = 0;
pub const DOWN: u8 = 1;
pub const UP: u8 = 2;
pub const MOVE: u8 = 3;
pub const CANCEL: u8 = 4;
pub const BUTTON_ONLY: u8 = 5; // pens only: Apollo's pad handler drops 0, 5 and 6 (SPEC 6)
pub const HOVER_LEAVE: u8 = 6;
pub const CANCEL_ALL: u8 = 7;

fn check(n: u8) {
    assert!(n < 16, "controller number {n} outside 0..15");
}

/// Send once when a controller appears, before its first state. Bit 0x100 implies 0x08 (SPEC).
pub fn arrival(n: u8, kind: u8, caps: u16, supported: u32) -> Vec<u8> {
    check(n);
    let caps = if caps & caps::DUAL_TOUCHPAD != 0 { caps | caps::TOUCHPAD } else { caps };
    packet(input::CONTROLLER_ARRIVAL, &[&[n, kind][..], &caps.to_le_bytes(), &supported.to_le_bytes()].concat())
}

/// `active` has bit n set for every present controller; clearing a controller's bit removes it on the host.
/// Y axes are positive = up (XInput). If bit 31 of `buttons` is set the value is taken to be a sign-extended
/// 16-bit word and only its low 16 bits are sent (SPEC 6, same rule as the reference client).
pub struct State {
    pub number: u8,
    pub active: u16,
    pub buttons: u32,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
}

pub fn state(s: &State) -> Vec<u8> {
    check(s.number);
    let b = if s.buttons & 0x8000_0000 != 0 { s.buttons & 0xFFFF } else { s.buttons };
    let mut body = Vec::with_capacity(26);
    body.extend(0x001Au16.to_le_bytes()); // fixed markers A-D are unchecked by the host but sent per SPEC
    body.extend(u16::from(s.number).to_le_bytes());
    body.extend(s.active.to_le_bytes());
    body.extend(0x0014u16.to_le_bytes());
    body.extend((b as u16).to_le_bytes());
    body.extend([s.left_trigger, s.right_trigger]);
    for v in [s.left_x, s.left_y, s.right_x, s.right_y] {
        body.extend(v.to_le_bytes());
    }
    body.extend(0x009Cu16.to_le_bytes());
    body.extend(((b >> 16) as u16).to_le_bytes());
    body.extend(0x0055u16.to_le_bytes());
    packet(input::MULTI_CONTROLLER, &body)
}

/// x, y, pressure are 0..1 floats. `pad` is 0, or 1 on dual-touchpad controllers (Apollo ignores it).
/// Apollo acts on DOWN, MOVE, UP, CANCEL and CANCEL_ALL only, and only for a DualShock 4 virtual pad.
pub fn touch(n: u8, event: u8, pad: u8, pointer: u32, x: f32, y: f32, pressure: f32) -> Vec<u8> {
    check(n);
    let body = [&[n, event, 0, pad][..], &pointer.to_le_bytes(), &x.to_le_bytes(), &y.to_le_bytes(), &pressure.to_le_bytes()].concat();
    packet(input::CONTROLLER_TOUCH, &body)
}

/// `sensor` is ACCEL (m/s^2 with gravity) or GYRO (deg/s), axes as SDL defines them (flat at rest: accel 0, +g, 0).
pub fn motion(n: u8, sensor: u8, x: f32, y: f32, z: f32) -> Vec<u8> {
    check(n);
    let body = [&[n, sensor, 0, 0][..], &x.to_le_bytes(), &y.to_le_bytes(), &z.to_le_bytes()].concat();
    packet(input::CONTROLLER_MOTION, &body)
}

/// `state`: 0 unknown, 1 not present, 2 discharging, 3 charging, 4 connected not charging, 5 full.
/// `percent`: 0..100, 0xFF unknown.
pub fn battery(n: u8, state: u8, percent: u8) -> Vec<u8> {
    check(n);
    packet(input::CONTROLLER_BATTERY, &[n, state, percent, 0])
}

/// Host-to-client feedback that control.rs does not decode (it has rumble, HDR and termination). Control hands
/// these over as `HostMessage::Other { ty, data }`; pass both to `decode_feedback`.
#[derive(Debug, PartialEq)]
pub enum Feedback {
    TriggerRumble { controller: u16, left: u16, right: u16 },
    /// `rate_hz` 0 means stop sending that sensor.
    MotionEnable { controller: u16, rate_hz: u16, sensor: u8 },
    Led { controller: u16, rgb: [u8; 3] },
    /// The two 10-byte effect blocks are opaque (SPEC: DualSense-style, layout not defined).
    AdaptiveTriggers { controller: u16, flags: u8, left_type: u8, right_type: u8, left: [u8; 10], right: [u8; 10] },
}

pub const TRIGGER_RUMBLE: u16 = 0x5500;
pub const MOTION_ENABLE: u16 = 0x5501;
pub const LED: u16 = 0x5502;
pub const ADAPTIVE_TRIGGERS: u16 = 0x5503;

/// None for another type or a payload shorter than SPEC's length; extra trailing bytes are ignored.
pub fn decode_feedback(ty: u16, p: &[u8]) -> Option<Feedback> {
    let u16_at = |i: usize| u16::from_le_bytes([p[i], p[i + 1]]);
    Some(match ty {
        TRIGGER_RUMBLE if p.len() >= 6 => Feedback::TriggerRumble { controller: u16_at(0), left: u16_at(2), right: u16_at(4) },
        MOTION_ENABLE if p.len() >= 5 => Feedback::MotionEnable { controller: u16_at(0), rate_hz: u16_at(2), sensor: p[4] },
        LED if p.len() >= 5 => Feedback::Led { controller: u16_at(0), rgb: [p[2], p[3], p[4]] },
        ADAPTIVE_TRIGGERS if p.len() >= 25 => Feedback::AdaptiveTriggers {
            controller: u16_at(0),
            flags: p[2],
            left_type: p[3],
            right_type: p[4],
            left: p[5..15].try_into().unwrap(),
            right: p[15..25].try_into().unwrap(),
        },
        _ => return None,
    })
}
