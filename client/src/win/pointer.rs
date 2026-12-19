//! WM_POINTER* to `touch::Pointer`. NOT unit-tested (it needs a touch screen or a pen, which were never at hand): the decisions are in `touch.rs`.
//!
//! What Windows does: a touch or pen contact makes WM_POINTER* messages, and when the window procedure passes them to DefWindowProc, Windows also
//! "promotes" the contact to mouse messages (move, button down, up) for programs that know no pointer messages. A pointer message the window procedure
//! handles and does not pass on makes no promoted mouse messages. So for touch and pen this returns true (the caller returns 0, DefWindowProc is not
//! run). Microsoft documents the promotion as DefWindowProc's work; this was never seen on hardware. There is no filter
//! on mouse messages (it could only eat real mouse input). A touch must never reach the host as a touch AND as a mouse click.
//! Once touch is on, a pointer message of a touch or pen whose data cannot be read is dropped (handled), not passed on: handling some messages of a stroke and
//! passing others is undefined.
//! A mouse pointer is not touched here (false: the mouse path stays as it is), and with the host's flag clear nothing is handled (false): the promoted mouse
//! messages then still come as before, which is the only touch and pen support such a host gets in this slice.
use super::present::capture;
use crate::touch::{Phase, Pointer, Tool};
use windows::Win32::Foundation::{HWND, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::Pointer::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The pointer messages the window procedure hands to `handle`.
pub(super) fn is_pointer_message(msg: u32) -> bool {
    matches!(msg, WM_POINTERENTER | WM_POINTERUPDATE | WM_POINTERDOWN | WM_POINTERUP | WM_POINTERLEAVE | WM_POINTERCAPTURECHANGED)
}

/// True when the message was a touch or pen event that was taken (the window procedure then returns 0).
pub(super) unsafe fn handle(h: HWND, msg: u32, w: WPARAM) -> bool {
    let id = (w.0 & 0xFFFF) as u32;
    let mut c = capture();
    if !c.touch.on {
        return false;
    }
    let none = Pointer { id, tool: Tool::Touch, phase: Phase::Cancel, in_contact: false, x: 0, y: 0, pressure: 0.0, contact: None, barrel: false, tilt: None, rotation: None };
    if msg == WM_POINTERCAPTURECHANGED {
        c.pointer(&none); // another window took the contact: lift it at the host (a pointer that is not held makes nothing)
        return false;
    }
    let mut ty = POINTER_INPUT_TYPE(0);
    if GetPointerType(id, &mut ty).is_err() {
        return true; // not known as a mouse either: dropped, see above
    }
    let (info, p) = match ty {
        PT_TOUCH => {
            let mut t = POINTER_TOUCH_INFO::default();
            if GetPointerTouchInfo(id, &mut t).is_err() {
                return true;
            }
            let mut p = none;
            p.contact = (t.touchMask & TOUCH_MASK_CONTACTAREA != 0).then(|| (t.rcContact.right - t.rcContact.left, t.rcContact.bottom - t.rcContact.top));
            p.pressure = if t.touchMask & TOUCH_MASK_PRESSURE != 0 { t.pressure as f32 / 1024.0 } else { 0.0 };
            p.rotation = (t.touchMask & TOUCH_MASK_ORIENTATION != 0).then_some(t.orientation);
            (t.pointerInfo, p)
        }
        PT_PEN => {
            let mut e = POINTER_PEN_INFO::default();
            if GetPointerPenInfo(id, &mut e).is_err() {
                return true;
            }
            let mut p = none;
            p.tool = if e.penFlags & (PEN_FLAG_ERASER | PEN_FLAG_INVERTED) != 0 { Tool::Eraser } else { Tool::Pen };
            p.barrel = e.penFlags & PEN_FLAG_BARREL != 0;
            p.pressure = if e.penMask & PEN_MASK_PRESSURE != 0 { e.pressure as f32 / 1024.0 } else { 0.0 };
            p.rotation = (e.penMask & PEN_MASK_ROTATION != 0).then_some(e.rotation);
            p.tilt = (e.penMask & (PEN_MASK_TILT_X | PEN_MASK_TILT_Y) != 0).then_some((e.tiltX, e.tiltY));
            (e.pointerInfo, p)
        }
        _ => return false, // a mouse (or touchpad) pointer: the mouse messages carry it
    };
    let flags = info.pointerFlags.0;
    let mut at = POINT { x: info.ptPixelLocation.x, y: info.ptPixelLocation.y };
    let _ = ScreenToClient(h, &mut at);
    let canceled = flags & POINTER_FLAG_CANCELED.0 != 0;
    let phase = match msg {
        WM_POINTERDOWN => Phase::Down,
        WM_POINTERUP if canceled => Phase::Cancel,
        WM_POINTERUP => Phase::Up,
        WM_POINTERLEAVE => Phase::Leave,
        _ => Phase::Update,
    };
    c.pointer(&Pointer { phase, in_contact: flags & POINTER_FLAG_INCONTACT.0 != 0, x: at.x, y: at.y, ..p });
    true
}
