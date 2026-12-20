//! GameController pads for `crate::pads::Poller`. Sony pads (DualSense, DualShock 4) go the raw route, where the PS button is sent; every other extended gamepad takes an XInput style slot.
//! Rumble is not built. The classes are used by name through `msg_send!`, so nothing here is checked by the compiler beyond the types of the results.
use crate::macpads::{self, Values};
use crate::pads::{Raw, Source, SLOTS};
use crate::rawpads::Kind;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, sel};
use objc2_foundation::{NSArray, NSString};

struct Pad {
    /// Its address names it in `raw_list`.
    id: u64,
    kind: Option<Kind>,
    gamepad: Retained<AnyObject>,
}

#[derive(Default)]
pub struct GcPads {
    /// The last reading handed to the poller per XInput style slot, for its packet numbers.
    last: [Option<Raw>; SLOTS],
    pads: Vec<Pad>,
}

fn responds(o: &AnyObject, sel: objc2::runtime::Sel) -> bool {
    unsafe { msg_send![o, respondsToSelector: sel] }
}

/// A property that older systems do not have (an unknown selector would abort the process): None there.
macro_rules! newer {
    ($o:expr, $name:ident) => {
        if responds($o, sel!($name)) {
            msg_send![$o, $name]
        } else {
            None
        }
    };
}

fn pressed(button: Option<Retained<AnyObject>>) -> bool {
    button.is_some_and(|b| unsafe { msg_send![&*b, isPressed] })
}

fn analog(button: Option<Retained<AnyObject>>) -> f32 {
    button.map_or(0.0, |b| unsafe { msg_send![&*b, value] })
}

fn axis(pad: Option<Retained<AnyObject>>, x: bool) -> f32 {
    let Some(pad) = pad else { return 0.0 };
    let a: Option<Retained<AnyObject>> = unsafe { if x { msg_send![&*pad, xAxis] } else { msg_send![&*pad, yAxis] } };
    a.map_or(0.0, |a| unsafe { msg_send![&*a, value] })
}

fn values(g: &AnyObject) -> Values {
    unsafe {
        let left: Option<Retained<AnyObject>> = msg_send![g, leftThumbstick];
        let right: Option<Retained<AnyObject>> = msg_send![g, rightThumbstick];
        let dpad: Option<Retained<AnyObject>> = msg_send![g, dpad];
        let dir = |sel: &str| -> bool {
            let Some(d) = &dpad else { return false };
            let b: Option<Retained<AnyObject>> = match sel {
                "up" => msg_send![&**d, up],
                "down" => msg_send![&**d, down],
                "left" => msg_send![&**d, left],
                _ => msg_send![&**d, right],
            };
            pressed(b)
        };
        Values {
            a: pressed(msg_send![g, buttonA]),
            b: pressed(msg_send![g, buttonB]),
            x: pressed(msg_send![g, buttonX]),
            y: pressed(msg_send![g, buttonY]),
            left_shoulder: pressed(msg_send![g, leftShoulder]),
            right_shoulder: pressed(msg_send![g, rightShoulder]),
            left_stick: pressed(newer!(g, leftThumbstickButton)),
            right_stick: pressed(newer!(g, rightThumbstickButton)),
            menu: pressed(newer!(g, buttonMenu)),
            options: pressed(newer!(g, buttonOptions)),
            home: pressed(newer!(g, buttonHome)),
            up: dir("up"),
            down: dir("down"),
            left: dir("left"),
            right: dir("right"),
            left_trigger: analog(msg_send![g, leftTrigger]),
            right_trigger: analog(msg_send![g, rightTrigger]),
            left_x: axis(left.clone(), true),
            left_y: axis(left, false),
            right_x: axis(right.clone(), true),
            right_y: axis(right, false),
        }
    }
}

impl GcPads {
    /// Reads `[GCController controllers]` again (once per turn, by the play loop); only controllers with an extended gamepad profile are kept, each retained until the next call.
    pub fn refresh(&mut self) {
        self.pads.clear();
        let Some(class) = AnyClass::get(c"GCController") else { return };
        let list: Option<Retained<NSArray<AnyObject>>> = unsafe { msg_send![class, controllers] };
        for c in list.iter().flat_map(|l| l.iter()) {
            let gamepad: Option<Retained<AnyObject>> = unsafe { msg_send![&*c, extendedGamepad] };
            let category: Option<Retained<NSString>> = unsafe { newer!(&*c, productCategory) };
            if let Some(gamepad) = gamepad {
                let kind = category.and_then(|s| macpads::kind_of(&s.to_string()));
                self.pads.push(Pad { id: Retained::as_ptr(&c) as u64, kind, gamepad });
            }
        }
    }
}

impl Source for GcPads {
    fn xinput(&mut self, n: usize) -> Option<Raw> {
        let Some(pad) = self.pads.iter().filter(|p| p.kind.is_none()).nth(n) else {
            self.last[n] = None;
            return None;
        };
        let raw = macpads::numbered(self.last[n].as_ref(), macpads::raw(&values(&pad.gamepad)));
        self.last[n] = Some(raw);
        Some(raw)
    }

    fn raw_list(&mut self) -> Vec<(u64, Kind)> {
        self.pads.iter().filter_map(|p| Some((p.id, p.kind?))).collect()
    }

    fn raw(&mut self, id: u64) -> Option<Raw> {
        let pad = self.pads.iter().find(|p| p.id == id)?;
        Some(macpads::raw(&values(&pad.gamepad)))
    }
}
