//! XInput (xinput1_4) for `crate::pads`: `read` is `XInputGetState`; `set_vibration` is the ONLY place that calls the vibration function, and only
//! with what the pure `Poller` queued (a test in `pads.rs` checks no other file names it).
use crate::pads::{Raw, Vibe};
use windows::Win32::UI::Input::XboxController::{XInputGetState, XInputSetState, XINPUT_STATE, XINPUT_VIBRATION};

/// One read of slot `n` (0..4); None when no pad is there (or the read failed).
pub fn read(n: usize) -> Option<Raw> {
    let mut s = XINPUT_STATE::default();
    if unsafe { XInputGetState(n as u32, &mut s) } != 0 {
        return None;
    }
    let g = s.Gamepad;
    Some(Raw { packet: s.dwPacketNumber, buttons: u32::from(g.wButtons.0), left_trigger: g.bLeftTrigger, right_trigger: g.bRightTrigger, left_x: g.sThumbLX, left_y: g.sThumbLY, right_x: g.sThumbRX, right_y: g.sThumbRY })
}

/// Sets the motors of one pad; false when the call failed (no pad, or it went away). The caller marks nothing as on then.
pub fn set_vibration(v: Vibe) -> bool {
    let x = XINPUT_VIBRATION { wLeftMotorSpeed: v.low, wRightMotorSpeed: v.high };
    unsafe { XInputSetState(v.slot as u32, &x) == 0 }
}
