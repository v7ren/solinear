//! Game controllers on Android without Android in it: the Java side reports buttons and axes per device id, this makes the arrival and state packets
//! (SPEC input 6, built by `gamepad`). Up to `pads::SLOTS` devices, each in the lowest free slot. Phone motion (SPEC input 6, motion) is gated here too.
use crate::gamepad::{self, buttons, caps, kind, State};
use crate::pads::SLOTS;

/// What the Java side reads from one pad, all as Android gives it: sticks -1..1 with Y positive DOWN, triggers 0..1, hat -1/0/1.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Axes {
    pub lx: f32,
    pub ly: f32,
    pub rx: f32,
    pub ry: f32,
    pub lt: f32,
    pub rt: f32,
    pub hat_x: f32,
    pub hat_y: f32,
}

/// The SPEC button bit for an Android KEYCODE_BUTTON_* or DPAD key; None for others. L2 and R2 are triggers (`trigger_key`).
pub fn button(code: i32) -> Option<u32> {
    Some(match code {
        96 => buttons::A,
        97 => buttons::B,
        99 => buttons::X,
        100 => buttons::Y,
        102 => buttons::LEFT_BUMPER,
        103 => buttons::RIGHT_BUMPER,
        106 => buttons::LEFT_STICK,
        107 => buttons::RIGHT_STICK,
        108 => buttons::START,
        109 => buttons::BACK,
        110 => buttons::GUIDE,
        19 => buttons::UP,
        20 => buttons::DOWN,
        21 => buttons::LEFT,
        22 => buttons::RIGHT,
        _ => return None,
    })
}

/// 104 is L2, 105 is R2: pads without analog triggers send them as keys.
fn trigger_key(code: i32) -> Option<bool> {
    match code {
        104 => Some(false),
        105 => Some(true),
        _ => None,
    }
}

/// -1..1 to i16, clamped; `up` flips the sign (Android's Y is positive down, SPEC's positive up).
fn stick(v: f32, flip: bool) -> i16 {
    let v = if flip { -v } else { v };
    (v.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

fn trigger(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[derive(Clone, Copy, Default)]
struct Pad {
    device: i32,
    keys: u32,
    trigger_keys: [bool; 2],
    axes: Axes,
}

impl Pad {
    fn state(&self, number: u8, active: u16) -> State {
        let hat = |v: f32, neg: u32, pos: u32| if v <= -0.5 { neg } else if v >= 0.5 { pos } else { 0 };
        let trig = |v: f32, key: bool| if key { 255 } else { trigger(v) };
        State {
            number,
            active,
            buttons: self.keys | hat(self.axes.hat_x, buttons::LEFT, buttons::RIGHT) | hat(self.axes.hat_y, buttons::UP, buttons::DOWN),
            left_trigger: trig(self.axes.lt, self.trigger_keys[0]),
            right_trigger: trig(self.axes.rt, self.trigger_keys[1]),
            left_x: stick(self.axes.lx, false),
            left_y: stick(self.axes.ly, true),
            right_x: stick(self.axes.rx, false),
            right_y: stick(self.axes.ry, true),
        }
    }
}

/// Supported-buttons mask sent in the arrival: everything `button` can make.
const SUPPORTED: u32 = buttons::A | buttons::B | buttons::X | buttons::Y | buttons::UP | buttons::DOWN | buttons::LEFT | buttons::RIGHT | buttons::START | buttons::BACK | buttons::LEFT_STICK | buttons::RIGHT_STICK | buttons::LEFT_BUMPER | buttons::RIGHT_BUMPER | buttons::GUIDE;

#[derive(Default)]
pub struct Pads {
    slots: [Option<Pad>; SLOTS],
    /// Slot 0 claims accelerometer and gyro in its arrival, so the host asks for the phone's motion (SPEC: 0x5501 only comes for a pad that has the sensors).
    pub phone_motion: bool,
}

impl Pads {
    pub fn with_phone_motion() -> Pads {
        Pads { phone_motion: true, ..Pads::default() }
    }

    fn mask(&self) -> u16 {
        self.slots.iter().enumerate().map(|(i, s)| u16::from(s.is_some()) << i).sum()
    }

    /// The slot of `device`, taking the lowest free one (with its arrival packet in `out`); None when all are taken.
    fn slot(&mut self, device: i32, out: &mut Vec<Vec<u8>>) -> Option<usize> {
        if let Some(i) = self.slots.iter().position(|s| s.is_some_and(|p| p.device == device)) {
            return Some(i);
        }
        let i = self.slots.iter().position(Option::is_none)?;
        self.slots[i] = Some(Pad { device, ..Pad::default() });
        let motion = i == 0 && self.phone_motion;
        let (k, c) = if motion { (kind::PLAYSTATION, caps::ACCEL | caps::GYRO) } else { (kind::XBOX, 0) };
        out.push(gamepad::arrival(i as u8, k, caps::ANALOG_TRIGGERS | c, SUPPORTED));
        Some(i)
    }

    fn change(&mut self, device: i32, f: impl FnOnce(&mut Pad)) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let Some(i) = self.slot(device, &mut out) else { return out };
        let before = self.slots[i].unwrap().state(i as u8, 0);
        f(self.slots[i].as_mut().unwrap());
        let mut after = self.slots[i].unwrap().state(i as u8, self.mask());
        // A new pad always sends its first state; a known one only a changed state.
        if !out.is_empty() || before_differs(&before, &after) {
            after.active = self.mask();
            out.push(gamepad::state(&after));
        }
        out
    }

    /// A button key; false when it is none of ours (the caller then handles it as a normal key). Only events whose source is a gamepad or joystick
    /// (`from_pad`) are pad buttons: a keyboard's arrow keys are the same codes as a pad's dpad.
    pub fn key(&mut self, device: i32, code: i32, down: bool, from_pad: bool) -> (bool, Vec<Vec<u8>>) {
        if !from_pad {
            return (false, Vec::new());
        }
        if let Some(b) = button(code) {
            return (true, self.change(device, |p| if down { p.keys |= b } else { p.keys &= !b }));
        }
        match trigger_key(code) {
            Some(right) => (true, self.change(device, |p| p.trigger_keys[usize::from(right)] = down)),
            None => (false, Vec::new()),
        }
    }

    pub fn axes(&mut self, device: i32, a: Axes) -> Vec<Vec<u8>> {
        self.change(device, |p| p.axes = a)
    }

    /// The device went away: its bit leaves the mask, so the host removes the pad.
    pub fn remove(&mut self, device: i32) -> Vec<Vec<u8>> {
        let Some(i) = self.slots.iter().position(|s| s.is_some_and(|p| p.device == device)) else { return Vec::new() };
        self.slots[i] = None;
        vec![gamepad::state(&State { number: i as u8, active: self.mask(), buttons: 0, left_trigger: 0, right_trigger: 0, left_x: 0, left_y: 0, right_x: 0, right_y: 0 })]
    }

    /// Every pad goes (the stream is leaving).
    pub fn remove_all(&mut self) -> Vec<Vec<u8>> {
        let devices: Vec<i32> = self.slots.iter().flatten().map(|p| p.device).collect();
        devices.into_iter().flat_map(|d| self.remove(d)).collect()
    }
}

fn before_differs(a: &State, b: &State) -> bool {
    (a.buttons, a.left_trigger, a.right_trigger, a.left_x, a.left_y, a.right_x, a.right_y) != (b.buttons, b.left_trigger, b.right_trigger, b.left_x, b.left_y, b.right_x, b.right_y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::CONTROLLER_ARRIVAL;

    fn ty(p: &[u8]) -> u32 {
        u32::from_le_bytes(p[4..8].try_into().unwrap())
    }

    #[test]
    fn a_stick_pushed_up_is_positive_and_down_is_negative() {
        assert_eq!(stick(-1.0, true), 32767, "Android Y -1 is up");
        assert_eq!(stick(1.0, true), -32767);
        assert_eq!(stick(1.0, false), 32767);
        assert_eq!(stick(5.0, false), 32767, "clamped");
        assert_eq!(trigger(1.0), 255);
        assert_eq!(trigger(-1.0), 0);
    }

    #[test]
    fn the_first_event_of_a_device_makes_an_arrival_then_a_state_and_repeats_make_nothing() {
        let mut p = Pads::default();
        let (mine, out) = p.key(7, 96, true, true);
        assert!(mine);
        assert_eq!(out.len(), 2);
        assert_eq!(ty(&out[0]), CONTROLLER_ARRIVAL);
        assert_eq!(out[1], gamepad::state(&State { number: 0, active: 1, buttons: buttons::A, left_trigger: 0, right_trigger: 0, left_x: 0, left_y: 0, right_x: 0, right_y: 0 }));
        assert!(p.key(7, 96, true, true).1.is_empty(), "no change");
        assert_eq!(p.key(7, 96, false, true).1.len(), 1);
        assert!(!p.key(7, 4, true, true).0, "Back is not ours");
    }

    #[test]
    fn a_keyboards_arrow_keys_are_not_dpad_presses() {
        let mut p = Pads::default();
        assert_eq!(p.key(3, 19, true, false), (false, Vec::new()), "keyboard up arrow: a key for the host, no pad appears");
        assert!(p.key(3, 19, true, true).0, "the same code from a pad is the dpad");
    }

    #[test]
    fn devices_take_slots_in_order_and_the_fifth_is_ignored() {
        let mut p = Pads::default();
        for d in 0..4 {
            p.key(10 + d, 96, true, true);
        }
        assert!(p.key(99, 96, true, true).1.is_empty());
        let out = p.remove(11);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0][12..14], [0b1101, 0], "state packet: the active mask of slots 0, 2 and 3");
        assert_eq!(out[0][10], 1, "for the removed slot 1");
        let (_, again) = p.key(55, 97, true, true);
        assert_eq!(ty(&again[0]), CONTROLLER_ARRIVAL);
        assert_eq!(again[0][8], 1, "takes the freed slot 1");
    }

    #[test]
    fn hat_and_digital_triggers_and_motion_caps() {
        let mut p = Pads { phone_motion: true, ..Pads::default() };
        let out = p.axes(1, Axes { hat_y: -1.0, ..Axes::default() });
        // arrival caps at body offset 2..4: analog triggers | accel | gyro; kind PLAYSTATION
        assert_eq!(out[0][8 + 1], kind::PLAYSTATION);
        assert_eq!(u16::from_le_bytes([out[0][8 + 2], out[0][8 + 3]]), caps::ANALOG_TRIGGERS | caps::ACCEL | caps::GYRO);
        // state: low button word at body offset 8
        assert_eq!(u16::from_le_bytes([out[1][8 + 8], out[1][8 + 9]]) as u32, buttons::UP);
        let (_, t) = p.key(1, 105, true, true);
        assert_eq!(t[0][8 + 11], 255, "right trigger byte");
        let mut q = Pads { phone_motion: true, ..Pads::default() };
        q.key(1, 96, true, true);
        let second = q.key(2, 96, true, true).1;
        assert_eq!(second[0][8 + 1], kind::XBOX, "only slot 0 claims the phone's sensors");
    }
}
