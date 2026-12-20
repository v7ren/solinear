//! NSEvents to `macinput::Ev`, and the cursor actions of the mouse capture carried out. The decisions are in `crate::macinput`.
use super::sys::CGAssociateMouseAndMouseCursorPosition;
use crate::input;
use crate::macinput::Ev;
use crate::mousecap::Action;
use objc2_app_kit::{NSCursor, NSEvent, NSEventType};

/// The event as an `Ev`, None for events input does not use (the pump gives it to AppKit anyway).
pub fn convert(e: &NSEvent) -> Option<Ev> {
    use NSEventType as T;
    // Each accessor is only called for the event types it is documented for.
    let (p, button) = (e.locationInWindow(), |n: isize| match n {
        0 => Some(input::LEFT),
        1 => Some(input::RIGHT),
        2 => Some(input::MIDDLE),
        3 => Some(input::BACK),
        4 => Some(input::FORWARD),
        _ => None,
    });
    Some(match e.r#type() {
        T::KeyDown | T::KeyUp => Ev::Key { code: e.keyCode(), down: e.r#type() == T::KeyDown, repeat: e.isARepeat(), flags: e.modifierFlags().bits() as u64 },
        T::FlagsChanged => Ev::Flags { code: e.keyCode(), flags: e.modifierFlags().bits() as u64 },
        T::MouseMoved | T::LeftMouseDragged | T::RightMouseDragged | T::OtherMouseDragged => Ev::Move { x: p.x, y: p.y, dx: e.deltaX(), dy: e.deltaY() },
        T::LeftMouseDown | T::RightMouseDown | T::OtherMouseDown => Ev::Button { button: button(if e.r#type() == T::LeftMouseDown { 0 } else if e.r#type() == T::RightMouseDown { 1 } else { e.buttonNumber() })?, down: true, x: p.x, y: p.y },
        T::LeftMouseUp | T::RightMouseUp | T::OtherMouseUp => Ev::Button { button: button(if e.r#type() == T::LeftMouseUp { 0 } else if e.r#type() == T::RightMouseUp { 1 } else { e.buttonNumber() })?, down: false, x: p.x, y: p.y },
        T::ScrollWheel => Ev::Scroll { dx: e.scrollingDeltaX(), dy: e.scrollingDeltaY(), precise: e.hasPreciseScrollingDeltas() },
        _ => return None,
    })
}

/// Hide and Show come in pairs (see `mousecap`): the cursor is hidden and frozen while captured, and its motion arrives as deltas.
pub fn apply(actions: Vec<Action>) {
    for a in actions {
        unsafe {
            match a {
                Action::Hide => {
                    CGAssociateMouseAndMouseCursorPosition(0);
                    NSCursor::hide();
                }
                Action::Show => {
                    CGAssociateMouseAndMouseCursorPosition(1);
                    NSCursor::unhide();
                }
                _ => {} // Clip and Unclip: a frozen cursor cannot leave the window; ToggleStats is taken by `Capture` (the overlay) and never gets here
            }
        }
    }
}
